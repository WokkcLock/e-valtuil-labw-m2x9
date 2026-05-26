use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

struct TokenBucket {
    tokens: f64,
    max_tokens: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(max_burst: u32, per_minute: u32) -> Self {
        Self {
            tokens: max_burst as f64,
            max_tokens: max_burst as f64,
            refill_per_sec: per_minute as f64 / 60.0,
            last_refill: Instant::now(),
        }
    }

    /// Try to consume one token. Returns `None` on success, or `Some(wait_duration)` if must wait.
    fn try_acquire(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.max_tokens);
            self.last_refill = now;
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            tracing::debug!(tokens_remaining = self.tokens, "token bucket: acquired");
            None
        } else {
            let wait = (1.0 - self.tokens) / self.refill_per_sec;
            tracing::debug!(tokens = self.tokens, wait_ms = wait * 1000.0, "token bucket: waiting for refill");
            self.tokens = 0.0;
            Some(Duration::from_secs_f64(wait))
        }
    }
}

/// Combined rate limiter: token-bucket rate limit + semaphore concurrency limit.
///
/// `acquire()` returns an `OwnedSemaphorePermit` that releases the concurrency slot on drop.
pub struct LlmRateLimiter {
    bucket: Arc<Mutex<TokenBucket>>,
    concurrency: Arc<Semaphore>,
}

impl LlmRateLimiter {
    pub fn new(max_burst: u32, per_minute: u32, max_concurrency: usize) -> Self {
        Self {
            bucket: Arc::new(Mutex::new(TokenBucket::new(max_burst, per_minute))),
            concurrency: Arc::new(Semaphore::new(max_concurrency.max(1))),
        }
    }

    /// Acquire a concurrency slot + rate token. Drop the returned permit to release the slot.
    pub async fn acquire(&self) -> OwnedSemaphorePermit {
        let available = self.concurrency.available_permits();
        tracing::debug!(available_permits = available, "rate limiter: acquiring concurrency slot");
        let permit = self.concurrency.clone().acquire_owned().await.unwrap();
        tracing::debug!(remaining_permits = self.concurrency.available_permits(), "rate limiter: concurrency slot acquired");
        loop {
            let wait = self.bucket.lock().await.try_acquire();
            match wait {
                None => return permit,
                Some(d) => {
                    tracing::debug!(wait_ms = d.as_millis(), "rate limiter: sleeping for token refill");
                    tokio::time::sleep(d).await;
                }
            }
        }
    }
}

// The rate limiter is already shared via Arc, no need for extra Clone overhead on the wrapper.
// But we need to pass it around — use Arc<LlmRateLimiter>.
pub type SharedLlmRateLimiter = Arc<LlmRateLimiter>;
