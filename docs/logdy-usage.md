# logdy 使用指南

> logdy 是本地 JSON 日志的图形化查看工具，单二进制，浏览器 UI，适合交互式排查单次运行结果。
>
> 官网：https://logdy.dev

---

## 启动

```bash
# 读取已有文件（--full-read 加载全部内容，不加只监听新追加的行）
logdy follow --full-read server/logs/premium-example-20260624-125955.log

# 实时跟踪（不加 --full-read，类似 tail -f）
logdy follow server/logs/premium-example-20260624-125955.log

# 管道方式
tail -n +1 -f server/logs/app.log | logdy
```

启动后浏览器打开 `http://127.0.0.1:8080`。

---

## 列配置（Columns）

### 自动生成列（Auto generate columns）

logdy 可以扫描已加载的日志行，自动检测 JSON 字段并一键生成表格列。

**操作**：右上角 **Settings（齿轮图标）** → **Columns** → **"Auto generate columns"** 按钮

生成的列可以：
- 修改列名（Name）
- 隐藏列（Column hidden）—— 隐藏后仍在 log drawer 里可见
- 调整列宽（Column width）
- 开启 **Faceted**（自动生成左侧边栏过滤项，见下文）

### 手动定义列值（TypeScript）

每列的值由一段 TypeScript 代码提供：

```ts
(line: Message): CellHandler => {
  return { text: line.json_content.level }
}
```

### 点击行展开详情（Log drawer）

点击任意日志行，右侧弹出 drawer，展示：
- 所有列的值
- 原始 JSON（自动格式化高亮，完整展示，不截断）

**这是查看完整大 JSON 字段的主要方式。**

---

## Middleware（中间件）

Middleware 是一段在浏览器里运行的 TypeScript，**每条日志进来都会过一遍**，用于：
- 解析嵌套字段
- 过滤/丢弃行
- 修改字段值
- 设置时间戳、关联 ID

**入口**：Settings → Middlewares → Add middleware → 粘贴代码 → Save

### 基本结构

```ts
(line: Message): Message | void => {
  // 返回 line：保留这条日志
  // 返回 void / 不返回：丢弃这条日志
  return line;
}
```

`line` 的常用属性：

| 属性 | 说明 |
|------|------|
| `line.content` | 原始字符串 |
| `line.json_content` | 解析后的 JSON 对象（自动解析顶层 JSON） |
| `line.ts` | 时间戳（Unix 毫秒），用于时间范围过滤 |
| `line.correlation_id` | 关联 ID，用于过滤同一请求的所有日志行 |

### 场景一：解析嵌套 JSON 字符串

elab-rs 的日志结构中，`fields.body` 是一个字符串形式的内嵌 JSON，需要手动解析：

```ts
(line: Message): Message | void => {
  const body = line.json_content?.fields?.body;
  if (body && typeof body === 'string') {
    try {
      line.json_content.fields.body = JSON.parse(body);
    } catch(e) {}
  }
  return line;
}
```

加了之后，log drawer 里的 `fields.body` 会变成可展开的 JSON 树。

### 场景二：修正时间戳（让时间范围过滤按日志时间而非加载时间工作）

```ts
(line: Message): Message | void => {
  // 日志格式：{ "timestamp": "2026-06-24T12:59:55.818906Z", ... }
  if (line.json_content?.timestamp) {
    line.ts = new Date(line.json_content.timestamp).getTime();
  }
  return line;
}
```

### 场景三：只保留特定日志行

```ts
(line: Message): Message | void => {
  // 只保留 LLM 相关的行
  if (!line.content.includes('LLM')) return;
  return line;
}
```

### 场景四：设置关联 ID（按请求追踪所有日志）

```ts
(line: Message): Message | void => {
  line.correlation_id = line.json_content?.fields?.request_id;
  return line;
}
```

设置后，打开某条日志的 drawer，点击 **"Display correlated lines"** 即可过滤出同一请求的所有日志。

---

## 过滤（Breser 语法）

logdy 的搜索栏使用自研过滤语言 **Breser**（WebAssembly 编译内嵌），支持语义查询。

过滤逻辑：`(Facets 侧边栏) AND (搜索栏查询) AND (时间范围)`，三者叠加。

### 可用变量

| 变量 | 说明 |
|------|------|
| `raw` | 原始日志行字符串 |
| `data` | 解析后的 JSON 对象，支持嵌套字段 |
| `ts` | Unix 毫秒时间戳 |
| `origin.file` | 来源文件路径 |

### 操作符速查

| 操作 | 语法 | 示例 |
|------|------|------|
| 全文模糊搜索 | `raw includes "关键词"` | `raw includes "LLM"` |
| 字段包含子串 | `data.x contains "子串"` | `data.fields.message contains "request"` |
| 精确匹配 | `data.x == "值"` | `data.level == "ERROR"` |
| 不等于 | `data.x != "值"` | `data.level != "TRACE"` |
| 前缀匹配 | `data.x starts "前缀"` | `data.target starts "elab_server"` |
| 后缀匹配 | `data.x ends "后缀"` | `data.target ends "translation"` |
| 正则匹配 | `raw match "regex"` | `raw match "finish_reason.*length"` |
| 数值比较 | `data.x > 值` | `ts > 1719230400000` |
| 枚举匹配 | `data.x in ("a", "b")` | `data.level in ("ERROR", "WARN")` |
| 逻辑与 | `A and B` | `data.level == "ERROR" and raw includes "LLM"` |
| 逻辑或 | `A or B` | `data.level == "ERROR" or data.level == "WARN"` |
| 分组 | `(A or B) and C` | `(data.level in ("ERROR","WARN")) and raw includes "LLM"` |

### elab-rs 常用查询示例

```js
// 只看 LLM 请求行
data.fields.message == "LLM chat request body"

// 只看 LLM 响应行
data.fields.message == "LLM chat response received"

// 找截断响应（需先用 Middleware 解析 fields.body）
data.fields.message == "LLM chat response received" and data.fields.body.choices[0].finish_reason == "length"

// 只看错误
data.level == "ERROR"

// 只看翻译模块的日志
data.target contains "translation"

// 全文搜索截断相关
raw includes "truncated"

// 排除 TRACE 级噪声
data.level != "TRACE"
```

### Facets 侧边栏过滤

在 Columns 设置里，给某列开启 **"Faceted"** 选项，左侧边栏会自动出现该字段所有值的快速点选过滤。

推荐给以下列开启 Faceted：
- `data.level`（日志级别）
- `data.fields.message`（日志消息类型）
- `data.target`（模块路径）

---

## 保存配置（v0.17.0+）

Settings → Import/Export → **"Save to logdy.config.json"**

保存后，在同目录启动 logdy 会自动加载，列配置、Middleware、过滤设置都会保留，适合提交到代码仓库复用。

---

## 局限性

| 限制 | 说明 |
|------|------|
| 不支持批量复制字段值 | 右键只能复制单个 cell，批量提取用 `jq` |
| 不支持单独查看某列 | Log drawer 展示所有字段，无法只看一列 |
| 超大 JSON 行 | `fields.body` 等大字段需先用 Middleware 解析才能在 drawer 正常展示 |
| 时间过滤默认按加载时间 | 需加 Middleware 修正 `line.ts` 才能按日志本身时间过滤 |

---

## vs 其他工具

| 工具 | 适合场景 |
|------|---------|
| **logdy** | 交互式过滤、浏览结构化日志，图形界面 |
| `jq` | 命令行批量提取字段、脚本化处理 |
| `fx` | 交互式查看单条大 JSON（TUI） |
| `lnav` | 多文件合并时间线、SQL 查询（但大行截断） |
