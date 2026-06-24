# 日志指南：编译期/运行时等级控制 + 文件持久化

> 面向 elab-rs 后端（Rust + tracing）。解决两个问题：① 模型运行详细日志如何持久化、可查询（告别翻终端）；② trace 等级日志如何在正式运行时「压根不编译」（零开销）。
>
> **80% 用法 + 20% 原理**。

---

## 三层日志控制速查

| 层 | 机制 | 决定时机 | 粒度 | 用途 |
|----|------|---------|------|------|
| **① 编译期天花板** | `tracing/max_level_*` cargo feature | 编译时 | 全局 | release 二进制裁剪 trace/debug 代码 |
| **② 运行时开关** | `EnvFilter`（`RUST_LOG`）| 运行时 | per-module | dev/运维动态调等级 |
| **③ 输出目标** | `tracing-appender` 文件 layer | 代码配置 | per-layer | 持久化到文件，可查询 |

**实际生效 level = min(编译期天花板, 运行时 filter)**。

---

## ① 运行时等级（EnvFilter）—— 你现在用的

### 用法

代码（`examples/premium.rs`）：
```rust
tracing_subscriber::registry()
    .with(EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "elab_server=debug,premium=info".into()))
    .with(/* layers */)
    .init();
```

命令行控制（不重编译）：
```bash
RUST_LOG=elab_server=trace,premium=info cargo run --example premium   # elab_server 看 trace，premium 只 info
RUST_LOG=info cargo run --example premium                             # 全局 info
RUST_LOG=elab_server::modules::translation=trace cargo run --example premium   # 细到模块
```

### 特点
- **per-module**：`elab_server=trace,premium=info` 不同模块不同等级
- **运行时**：改 `RUST_LOG` 即生效，不重编译
- 代价：trace!/debug! **都编译进二进制**，运行时 filter 跳过（有少量 filter check 开销，非零）

---

## ② 编译期等级（`tracing/max_level_*` feature）—— 正式运行裁剪

### 用法

**Cargo.toml**（设全局天花板）：
```toml
[dependencies]
tracing = { version = "0.1", features = ["max_level_info"] }   # trace!/debug! 编译期消除
```

**或命令行临时覆盖**（不改 Cargo.toml）：
```bash
# dev 跑 example，想看 trace（全展开）
cargo run --example premium --features tracing/max_level_trace

# release 构建，裁剪掉 trace/debug（二进制没有这些代码）
cargo build --release --features tracing/max_level_info
```

### 各等级配置

| feature | 编译进二进制的宏 | 被消除的宏 |
|---------|----------------|-----------|
| `max_level_trace` | trace/debug/info/warn/error 全部 | 无 |
| `max_level_debug` | debug/info/warn/error | **trace!** |
| `max_level_info` | info/warn/error | **trace!/debug!** |
| `max_level_warn` | warn/error | trace/debug/info |

> ⚠️ 多个 `max_level_*` feature **互斥**（都设同一个编译期常量），只启用一个。

### example 里怎么用

example 继承 crate 的 features。典型工作流：
```bash
# 开发：看详细 trace（含 LLM 请求/响应、bootstrap 状态等）
cargo run --example premium --features tracing/max_level_trace
#   → trace! 展开进二进制，EnvFilter elab_server=trace 输出到文件+console

# 正式/压测：裁剪掉 trace/debug（零开销）
cargo run --release --example premium --features tracing/max_level_info
#   → trace!/debug! 编译期消除，此时即使 RUST_LOG=trace 也搜不到 trace（代码不存在）
```

### 和 EnvFilter 的区别（20% 原理）

```
tracing::trace!(...);
// 宏展开为：
if Level::TRACE <= STATIC_MAX_LEVEL {   // ← 编译期 const 比较（max_level_* feature 设定）
    Event::dispatch(...);                // 构造 + 输出（经 EnvFilter 运行时过滤）
}
```

- **`max_level_*`**：设 `STATIC_MAX_LEVEL`（编译期 const）。编译器对 `if false` 的块**死代码消除** → 二进制里没有这段代码。
- **`EnvFilter`**：在 `Event::dispatch` 内部按 `RUST_LOG` 运行时过滤。

**关系**：编译期天花板决定「宏存不存在」，运行时 filter 决定「存在的宏要不要输出」。两者叠加 = min。

---

## ③ 文件持久化（tracing-appender）—— 告别翻终端

### 用法

`Cargo.toml`：
```toml
tracing-subscriber = { version = "0.3", features = ["env-filter", "time", "local-time", "json"] }
tracing-appender = "0.2"
```

代码（多 layer：文件 JSON + console 可读）：
```rust
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

// 文件 appender：按天 rolling，写到 ./logs/premium.log.YYYY-MM-DD
let file_appender = tracing_appender::rolling::daily("logs", "premium.log");
let (file_writer, _log_guard) = tracing_appender::non_blocking(file_appender);
// ⚠️ _log_guard 必须保活到程序结束（drop 时 flush + 关闭）

tracing_subscriber::registry()
    .with(EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "elab_server=debug,premium=info".into()))
    .with(tracing_subscriber::fmt::layer().json().with_writer(file_writer))   // 文件：JSON
    .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))      // console：人类可读
    .init();
```

### 查询日志文件（轻量，无需部署服务）

日志是 JSON 行（每行一个 event），用这些工具查：

```bash
# jq：结构化查询（推荐）
jq 'select(.fields.body != null) | {ts: .timestamp, body: .fields.body}' logs/premium.log.*

# 找所有「截断续写」事件
jq 'select(.fields.message | contains("truncated"))' logs/premium.log.*

# 按时间范围（JSON 含 timestamp）
jq 'select(.timestamp >= "2026-06-24T10:00:00")' logs/premium.log.*

# ripgrep：纯文本搜索（快）
rg "finish_reason.*length" logs/

# lnav：日志 TUI（tail + 过滤 + 高亮，比翻终端强百倍）
lnav logs/
```

> 若要更强的可查询 UI：OTLP 导到 Jaeger/Loki —— 但要部署 collector + 后端，**不符合轻量**，本指南不展开。

---

## 组合用法（推荐工作流）

| 场景 | 编译期 feature | EnvFilter | 文件 layer |
|------|--------------|-----------|-----------|
| **开发调试** | `--features tracing/max_level_trace`（全展开） | `RUST_LOG=elab_server=trace` | ✅ 写文件（看 trace）|
| **日常 dev** | 默认（无 feature = TRACE）| `RUST_LOG=info` | ✅ 写文件 |
| **正式/生产** | `--features tracing/max_level_info`（裁剪 trace/debug）| `RUST_LOG=info` | ✅ 写文件（只 info+）|

**一行命令跑全流程**（开发，看详细 trace + 写文件）：
```bash
RUST_LOG=elab_server=trace cargo run --example premium --features tracing/max_level_trace
# trace! 展开 → EnvFilter 放行 → 文件 JSON + console
# 事后 jq 查 logs/premium.log.*
```

**正式构建**（裁剪）：
```bash
cargo build --release --features tracing/max_level_info
# trace!/debug! 编译期消除，二进制零开销
```

---

## 速记口诀

- **编译期 feature** = 天花板（编不编译进二进制）
- **EnvFilter** = 实时开关（编译进的要不要输出，per-module）
- **appender** = 落盘（文件 JSON，jq 查）
- 三者叠加：`min(feature, EnvFilter)` 决定输出，appender 决定去哪
