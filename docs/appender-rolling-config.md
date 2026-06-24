# tracing-appender 文件命名与轮转配置

> 面向 elab-rs 后端（Rust + tracing-appender）。讲清 rolling 的命名方式，以及「每次运行产生新 log 文件」的配置。

---

## rolling 的命名方式

`tracing_appender::rolling` 有 4 种轮转策略，文件名格式 = `{prefix}.{日期后缀}`：

| API | 文件名格式 | 轮转时机 | 适用 |
|-----|-----------|---------|------|
| `rolling::daily(dir, prefix)` | `prefix.2026-06-24` | 每天换新文件 | 日常生产（按天归档）|
| `rolling::hourly(dir, prefix)` | `prefix.2026-06-24-14` | 每小时换新文件 | 高频日志 |
| `rolling::minutely(dir, prefix)` | `prefix.2026-06-24-14-30` | 每分钟 | 调试密集场景 |
| `rolling::never(dir, prefix)` | `prefix`（无后缀）| **不轮转**，一直追加到同名文件 | 需要自定义唯一文件名 |

> 注意：daily/hourly 是**按时间轮转**（同一天/小时运行的多次会追加到**同一个**文件）。这**不是**「每次运行一个新文件」。

---

## 每次运行产生新文件：`never` + 时间戳 prefix

trick 在 `never`（不轮转，文件名就是 prefix）+ **每次运行用时间戳生成唯一 prefix**：

```rust
// 每次运行，文件名含启动时间戳 → 唯一新文件
let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");  // 20260624-143025
let file_appender = tracing_appender::rolling::never("logs", &format!("premium-{}", ts));
// → 文件：logs/premium-20260624-143025（每次运行新文件，互不覆盖）
```

---

## 完整配置参考

```rust
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

// ── 每次运行新 log 文件（时间戳 prefix + never rolling）──
let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
let file_appender = tracing_appender::rolling::never("logs", &format!("premium-{}", ts));
let (file_writer, _log_guard) = tracing_appender::non_blocking(file_appender);
// ⚠️ _log_guard 必须保活到程序结束（drop 时 flush + 关闭后台线程）

// ── 双 layer：文件 JSON（jq 查）+ console 人类可读 ──
tracing_subscriber::registry()
    .with(EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "elab_server=debug,premium=info".into()))
    .with(
        tracing_subscriber::fmt::layer()
            .json()                        // 文件：JSON（结构化，jq 可查）
            .with_writer(file_writer)
    )
    .with(
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)  // console：人类可读
    )
    .init();

// ⚠️ main 结束前不要 drop _log_guard（否则后台 writer 可能丢未 flush 的日志）
```

**运行后产物**：
```
logs/
├── premium-20260624-143025     ← 第 1 次运行
├── premium-20260624-150811     ← 第 2 次运行
└── premium-20260624-162030     ← 第 3 次运行
```

每次运行独立文件，`jq` / `lnav` / `rg` 针对单文件或 `logs/*` 通配查询。

---

## 查询示例

```bash
# 看最近一次运行的 LLM 请求体
jq 'select(.fields.body != null) | .fields.body' logs/premium-20260624-162030

# 所有运行里找「截断续写」事件
jq 'select(.fields.message | contains("truncated"))' logs/premium-*

# 按时间戳过滤
jq 'select(.timestamp >= "2026-06-24T14:00:00")' logs/premium-20260624-*
```

---

## 对比：何时用 daily vs never+timestamp

| 需求 | 用哪个 |
|---------|--------|
| 生产长期运行，按天归档（同一天追加同一文件）| `rolling::daily("logs", "premium.log")` → `premium.log.2026-06-24` |
| **每次跑 example/测试一个独立文件** | `rolling::never("logs", &format!("premium-{}", ts))` |

> 「跑一次出一份报告」的场景（如 example / 测试），**`never` + 时间戳**最合适 —— 每次运行的日志独立、不混淆、方便对比「这次跑 vs 上次跑」。daily 是给长期服务按天归档的。
