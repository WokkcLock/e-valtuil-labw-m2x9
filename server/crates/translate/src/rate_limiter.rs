use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

// ---------------------------------------------------------------------------
// TokenBucket — 令牌桶限流
// ---------------------------------------------------------------------------
// 核心思路：
//   - 桶里最多放 max_tokens 个令牌（= max_burst，初始满）
//   - 每秒按 refill_per_sec 速率匀速补充令牌，不超过上限
//   - 每次消费 1 个令牌；不够时返回需要等待的时间
//   - 调用方 sleep 后重试，令牌会在 sleep 期间自然积累
//
// 重要：当令牌不足时，**不能**清零 tokens，否则 sleep 后积累量恰好等于
// (1.0 - old_tokens)，永远到不了 1.0，形成无限饥饿循环。

/// 令牌桶：匀速补充、按个消费。
struct TokenBucket {
    /// 当前桶内令牌数（可为小数，表示部分积累）
    tokens: f64,
    /// 桶容量上限（= max_burst），令牌补充到此值后不再增长
    max_tokens: f64,
    /// 每秒补充令牌数 = per_minute / 60.0
    refill_per_sec: f64,
    /// 上次补充令牌的时间点，用于计算 elapsed
    last_refill: Instant,
}

impl TokenBucket {
    /// 创建令牌桶。
    ///
    /// - `max_burst`: 初始令牌数 = 桶容量上限，允许瞬间发出的最大请求数
    /// - `per_minute`: 每分钟允许的请求总数，匀速分摊到每秒
    fn new(max_burst: u32, per_minute: u32) -> Self {
        Self {
            tokens: max_burst as f64,
            max_tokens: max_burst as f64,
            refill_per_sec: per_minute as f64 / 60.0,
            last_refill: Instant::now(),
        }
    }

    /// 尝试消费 1 个令牌。
    ///
    /// 返回值：
    /// - `None`：消费成功
    /// - `Some(wait_duration)`：令牌不足，返回需等待的时间。调用方应 sleep 后重试。
    ///
    /// 注意：返回等待时间时**不清零 tokens**。
    /// wait 的计算保证 sleep 结束后 tokens 恰好积累到 1.0，
    /// 前提是旧值被保留、不被丢弃。
    fn try_acquire(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();

        // 按经过时间补充令牌，不超过桶容量上限
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.max_tokens);
            self.last_refill = now;
        }

        if self.tokens >= 1.0 {
            // 令牌充足，消费 1 个
            self.tokens -= 1.0;
            tracing::debug!(tokens_remaining = self.tokens, "token bucket: acquired");
            None
        } else {
            // 令牌不足：计算从当前值积累到 1.0 还需要多久
            // wait = 差额 / 补充速率 = (1.0 - tokens) / refill_per_sec
            // sleep 结束后，elapsed × refill_per_sec 恰好补齐差额
            let wait = (1.0 - self.tokens) / self.refill_per_sec;
            tracing::debug!(
                tokens = self.tokens,
                wait_ms = wait * 1000.0,
                "token bucket: waiting for refill"
            );
            // 关键：这里不能写 self.tokens = 0.0
            // 否则 sleep 后 new_tokens = 0 + wait * rate = 1.0 - old_tokens < 1.0，
            // 形成无限振荡（tokens 在两个小数间反复、永远到不了 1.0）
            Some(Duration::from_secs_f64(wait))
        }
    }
}

// ---------------------------------------------------------------------------
// LlmRateLimiter — 双层限流：并发信号量 + 令牌桶速率
// ---------------------------------------------------------------------------
// 第一层（并发）：Semaphore 限制同时进行的 LLM 请求数
// 第二层（速率）：TokenBucket 限制每分钟请求总数
//
// acquire() 流程：
//   1. 拿并发信号量（阻塞等待可用槽位）
//   2. 拿令牌桶令牌（不够则 sleep 重试）
//   3. 返回信号量 permit，drop 时释放并发槽位
//
// 注意：令牌桶的 Mutex 在 sleep 期间不持有（sleep 在 lock 作用域外），
// 所以其他并发调用者可以同时补充/消费令牌，不会因一个调用者 sleep 而阻塞全局。

/// LLM 调用专用限流器：并发上限 + 速率上限。
///
/// `acquire()` 返回 `OwnedSemaphorePermit`，drop 时释放并发槽位。
pub struct LlmRateLimiter {
    /// 令牌桶（Mutex 保护，多任务共享）
    bucket: Arc<Mutex<TokenBucket>>,
    /// 并发信号量
    concurrency: Arc<Semaphore>,
}

impl LlmRateLimiter {
    /// 创建限流器。
    ///
    /// - `max_burst`: 令牌桶初始容量，允许的瞬间突发请求数
    /// - `per_minute`: 每分钟允许的请求总数
    /// - `max_concurrency`: 同时进行的最大请求数
    pub fn new(max_burst: u32, per_minute: u32, max_concurrency: usize) -> Self {
        Self {
            bucket: Arc::new(Mutex::new(TokenBucket::new(max_burst, per_minute))),
            concurrency: Arc::new(Semaphore::new(max_concurrency.max(1))),
        }
    }

    /// 获取一个执行许可（并发槽位 + 速率令牌）。
    ///
    /// 调用流程：
    /// 1. 阻塞等待并发信号量（Semaphore），拿到槽位
    /// 2. 循环尝试从令牌桶获取令牌：
    ///    - 成功 → 返回 permit
    ///    - 令牌不足 → sleep 等待补充后重试
    ///
    /// 返回的 `OwnedSemaphorePermit` 被 drop 时自动释放并发槽位。
    /// 令牌桶的令牌不显式释放（消费型，每秒匀速补充）。
    pub async fn acquire(&self) -> OwnedSemaphorePermit {
        // 第一步：获取并发槽位
        let available = self.concurrency.available_permits();
        tracing::debug!(
            available_permits = available,
            "rate limiter: acquiring concurrency slot"
        );
        let permit = self.concurrency.clone().acquire_owned().await.unwrap();
        tracing::debug!(
            remaining_permits = self.concurrency.available_permits(),
            "rate limiter: concurrency slot acquired"
        );

        // 第二步：获取令牌桶令牌（可能需要 sleep 等待补充）
        // lock 在 await 点前释放，sleep 期间不阻塞其他调用者
        loop {
            let wait = self.bucket.lock().await.try_acquire();
            match wait {
                None => return permit,
                Some(d) => {
                    tracing::debug!(
                        wait_ms = d.as_millis(),
                        "rate limiter: sleeping for token refill"
                    );
                    tokio::time::sleep(d).await;
                }
            }
        }
    }
}

/// 限流器的共享引用类型。
///
/// 限流器本身不实现 Clone（内部状态有 Mutex），
/// 通过 Arc 共享同一个实例给所有 Worker / Service。
pub type SharedLlmRateLimiter = Arc<LlmRateLimiter>;
