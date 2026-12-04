use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;
use uuid::Uuid;

/// 每请求生成 trace_id（或读取上游 `X-Request-Id` header 复用），
/// 建立 tracing span，后续 handler / middleware 产出的日志会自动携带 trace_id。
/// 响应回写 `X-Request-Id`，便于客户端 / 网关 / 日志三方对齐。
pub async fn trace_id_middleware(req: Request, next: Next) -> Response {
    // 优先复用上游传入的 X-Request-Id（支持链路透传），否则生成 UUIDv7（时间有序）
    let trace_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| Uuid::now_v7().to_string());

    let span = tracing::info_span!("http_request", trace_id = %trace_id);

    // 关键：把 next.run(req) 放进 span 内执行，后续 handler 的日志自动带 trace_id。
    // 注意不能使用 span.in_scope(|| async {...}) —— in_scope 是同步的，无法跨越 .await。
    let mut resp = async move { next.run(req).await }.instrument(span).await;

    // 响应回写 X-Request-Id，便于客户端/网关关联日志
    if let Ok(hv) = HeaderValue::from_str(&trace_id) {
        resp.headers_mut().insert(
            axum::http::HeaderName::from_static("x-request-id"),
            hv,
        );
    }

    resp
}
