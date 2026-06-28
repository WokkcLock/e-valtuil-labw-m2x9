# lib.jq — jsonl-log-analysis 共享 jq 函数库
# 由各脚本通过文本拼接到 jq 程序前部加载（见各脚本的 JQLIB 用法）。
#
# spec §4.1 API 契约说明：
#   - drill(path) / compact(max)：未单独导出。drill 能力由 body-drill.sh 内联实现
#     （fromjson + 动态路径投影）；compact 能力由 trunc(max) 覆盖。故此处不保留死代码。

# 安全 fromjson：解析失败返回 null，不抛错
def safe_fromjson:
  (try (fromjson) catch null);

# 截断长字符串：超过 $max 追加 "...[truncated N chars]"
def trunc($max):
  if (type == "string") and (length > $max)
  then .[0:$max] + "...[truncated \(length - $max) chars]"
  else . end;

# 截断 .fields.body（若存在）
def trunc_body($max):
  if (.fields.body // null) != null
  then .fields.body |= trunc($max)
  else . end;

# 轻量投影：丢弃 body，提升 message 到顶层（fields 内不再重复保留 message/body）
def project:
  { timestamp, level, target,
    message: .fields.message,
    fields: (.fields | del(.body, .message)) };

# 带截断 body 的投影（用于显式 --with-body）；fields 内不重复保留 message
def project_with_body($max):
  (.fields.body // null) as $b
  | { timestamp, level, target,
      message: .fields.message,
      fields: ((.fields | del(.body, .message)) + (if $b == null then {} else {body: ($b | trunc($max))} end)) };
