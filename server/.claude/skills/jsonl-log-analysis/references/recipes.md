# jq/rg 配方速查

脚本未覆盖的边角场景，可用以下原语临时手拼。**所有配方都应配合 `| head` 与 body 截断使用。**

## 基础

```bash
# 按级别抽行（流式）
jq -c 'select(.level=="ERROR")' app.log

# 统计 message 频次（gsub 折叠多行 message，否则按物理行统计会出垃圾）
jq -r '.fields.message | gsub("\n";" ")' app.log | sort | uniq -c | sort -rn | head

# 时间区间过滤
jq -c 'select(.timestamp >= "2026-06-24T18:00" and .timestamp < "2026-06-24T18:05")' app.log
```

## body 截断（不灌入大正文）

```bash
# 截断所有 body 到 200 字符后输出
jq -c '(.fields.body // "") |= (if length>200 then .[0:200]+"...[truncated]" else . end)' app.log
```

## fromjson 钻取 body 内层字段

```bash
# 取所有请求的 model 名（去重）
jq -r 'select(.fields.message=="LLM chat request body")
       | (.fields.body | fromjson).model' app.log | sort -u

# 统计每次请求的 token 上限
jq -r 'select(.fields.message=="LLM chat request body")
       | (.fields.body | fromjson).max_tokens' app.log
```

## 两段式过滤（rg 粗筛 → jq 精校）

```bash
# rg 先定位含 chapter_id 3 的行，jq 精确校验
rg -F '"chapter_id":3' app.log | jq -c 'select(.fields.chapter_id==3)'

# 防假阳性：rg 命中后必须 jq select 二次确认（值类型要对）
rg -F '"segment_idx":2' app.log | jq -c 'select(.fields.segment_idx==2) | {message:.fields.message, target}'
```

## 注意

- `fromjson` 失败会报错；生产用 `try (fromjson) catch null`。
- `rg -F` 用固定字符串，避免值中的正则元字符误匹配。
- 任何输出先 `| head -n 50` 限制行数，再看是否需要深入。
