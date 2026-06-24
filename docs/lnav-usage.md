# lnav 使用指南（日志查看 TUI）

> lnav = **Log File Navigator**，一个终端日志查看器。自动解析多种格式（含 JSON）、vim 风格快捷键、过滤/搜索/SQL 查询、多文件合并时间线。比翻终端 / `tail -f` 强百倍，轻量（单二进制，无需部署服务）。
>
> 面向 elab-rs 的 tracing-appender JSON 日志场景。

---

## 安装

```bash
# macOS
brew install lnav

# Linux (Debian/Ubuntu)
sudo apt install lnav

# 或从源码 / 预编译二进制：https://lnav.org
```

---

## 启动

```bash
# 单文件
lnav logs/premium-20260624-143025

# 整个目录（所有日志合并成统一时间线，跨文件按时间排序）
lnav logs/

# 通配
lnav logs/premium-*

# 实时跟踪（类似 tail -f，新写入的行自动出现）
lnav -f logs/premium-20260624-143025    # 或启动后按大写 T 切换
```

> lnav 会**自动识别日志格式**（syslog / JSON lines / CSV / 自定义 regex）。tracing-appender 的 JSON 输出（每行一个 JSON event）会被识别为 `json_log` / generic JSON 格式，自动解析字段。

---

## 界面与快捷键（vim 风格）

| 快捷键 | 作用 |
|--------|------|
| `j` / `k` | 上 / 下滚动一行 |
| `Ctrl-d` / `Ctrl-u` | 下 / 上翻半页 |
| `g` / `G` | 跳到顶 / 底 |
| `/pattern` | 向下搜索（正则）|
| `?pattern` | 向上搜索 |
| `n` / `N` | 下一个 / 上一个匹配 |
| `:` | 进入命令模式（输 lnav 命令）|
| `;` | 进入 SQL 模式（查日志表）|
| `Tab` / `Shift-Tab` | 切换面板（日志 / 直方图 / SQL 结果）|
| `1` / `2` / `3` | 切到 日志 / 直方图 / SQL 视图 |
| `m` | 标记当前行（再按取消）|
| `Shift` + `p` | 切到 **pretty-print 视图**（完整格式化 JSON）|
| `Ctrl` + `w` | 切换 **word-wrap**（长行换行完整显示）|
| `p` | 切换显示 log parser 解析的字段（隐藏/显示 fields）|
| `i` | 切到/离开 HIST（直方图）视图 |
| `q` | 退出 |

---

## 过滤（最常用）

```
:filter-in truncated              # 只显示含 "truncated" 的行
:filter-in finish_reason=length   # 只显示特定 finish_reason
:filter-out tracing::trace        # 隐藏 trace 级噪声
:filter-in elab_server            # 只看 elab_server 模块
```

- `:filter-in <regex>`：只显示匹配
- `:filter-out <regex>`：隐藏匹配
- 多个 filter 叠加（AND）
- `:disable-filter <name>` / `:enable-filter <name>`：临时开关
- `:clear-filter`：清空所有过滤

---

## 搜索

```
/truncated              # 向下搜 "truncated"
/finish_reason.*length  # 正则
n                       # 下一个匹配
N                       # 上一个
```

---

## 长行 / JSON 显示不全？展开它（常见困惑）

lnav 默认对**长日志行按屏幕宽度截断**（超长内容只显示一部分）。想看完整：

- **`Shift+p`**：切到 **pretty-print 视图**（完整格式化 JSON，多行缩进展开）→ **看完整内容的首选**
- **`Ctrl+w`**：切换 **word-wrap**（长行换行，完整显示多行）
- **水平滚动**：`Shift+h`（左十列）/ `Shift+l`（右十列），看超出屏幕宽度的部分
- **`p`**：切换显示 log parser 解析的字段（隐藏/显示 fields）

> 对 tracing-appender 的 JSON（`fields.body` 可能很长），`i` 最实用 —— 找到那条 LLM 请求，按 `i`，body 完整展开。

---

## SQL 查询（lnav 的杀手锏）

lnav 把日志当 SQL 表（`all_logs`），可用 SQL 查询。**对 tracing JSON 日志特别有用**（结构化字段当列查）。

按 `;` 进入 SQL 模式，输 SQL，再按 `;` 执行：

```sql
;-- 所有「截断续写」事件的时间
;SELECT log_time, log_body FROM all_logs WHERE log_body LIKE '%truncated%';

;-- 按日志等级统计数量
;SELECT log_level, COUNT(*) FROM all_logs GROUP BY log_level;

;-- 找所有 LLM 请求体（tracing JSON 的 fields.body）
;SELECT log_time, log_body FROM all_logs WHERE log_body LIKE '%"body"%' LIMIT 20;

;-- 时间范围过滤
;SELECT log_time, log_level FROM all_logs
;WHERE log_time > '2026-06-24T14:30:00' AND log_time < '2026-06-24T15:00:00';
```

> 结果显示在 SQL 面板（Tab 切过去看）。常用列：`log_time`（时间戳）、`log_level`（等级）、`log_body`（原始行/JSON）、`log_path`（来源文件）、`log_format`（识别的格式）。
>
> tracing JSON 的嵌套字段（`fields.message`/`fields.body` 等）解析成什么列，打开 lnav 后用 `;SELECT * FROM all_logs LIMIT 1` 看实际列名。

---

## 针对 tracing-appender JSON 日志的典型流程

**场景**：跑完一次 example（`logs/premium-<ts>`），想看 LLM 调用细节 + 排查问题。

```bash
# 1. 启动 lnav 看这次运行
lnav logs/premium-20260624-143025

# 2. 只看 LLM 请求/响应（过滤）
:filter-in LLM

# 3. 找截断续写
/truncated
# 或
:filter-in truncated

# 4. 用 SQL 看所有错误
;SELECT log_time, log_body FROM all_logs WHERE log_level = 'error';

# 5. 对比上次运行（开两个文件，合并时间线）
lnav logs/premium-20260624-143025 logs/premium-20260624-150811
```

---

## 速查（最常用的 5 个操作）

| 想做什么 | 怎么做 |
|---------|--------|
| 翻日志 | `j/k`、`Ctrl-d/u`、`g/G` |
| 只看某种行 | `:filter-in <关键词>` |
| 搜关键词 | `/关键词` + `n` 跳转 |
| 结构化查（SQL）| `;SELECT ... FROM all_logs WHERE ...` |
| 退出 | `q` |

---

## vs 其他工具

| 工具 | 特点 | 何时用 |
|------|------|--------|
| **lnav** | TUI、自动格式化、SQL、过滤、时间线 | **交互式排查**（推荐）|
| `jq` | 命令行 JSON 查询、可管道组合 | 脚本化 / 单次精确查询 |
| `ripgrep` (rg) | 极快文本搜索 | 只找关键词、不看结构 |
| `tail -f` | 实时流、无解析 | 临时盯一眼 |

> lnav 适合「坐下来排查一次运行」；jq 适合「脚本里抽字段」；rg 适合「快速 grep」。

---

## 参考

- 官网 / 文档：https://lnav.org
- 内置帮助：lnav 里按 `?` 看快捷键，`:help` 看命令文档
