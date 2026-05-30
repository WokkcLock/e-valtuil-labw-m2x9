use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;
use tokio::sync::Mutex;

use crate::state::AppState;

/// Rate limit groups matching sensitive API endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RateLimitGroup {
    Auth,
    Upload,
    Translate,
}

/// Token bucket state for a single (IP, group) pair.
#[derive(Debug)]
struct TokenBucket {
    tokens: u32,
    max_tokens: u32,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(max_tokens: u32, per_minute: u32) -> Self {
        Self {
            tokens: max_tokens,
            max_tokens,
            refill_per_sec: per_minute as f64 / 60.0,
            last_refill: Instant::now(),
        }
    }

    fn try_consume(&mut self) -> bool {
        self.refill();
        if self.tokens > 0 {
            self.tokens -= 1;
            true
        } else {
            false
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            let added = (elapsed * self.refill_per_sec) as u32;
            if added > 0 {
                self.tokens = (self.tokens + added).min(self.max_tokens);
                self.last_refill = now;
            }
        }
    }
}

/// Per-IP, per-group rate limiter using token buckets.
#[derive(Debug)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<(String, RateLimitGroup), TokenBucket>>,
    limits: HashMap<RateLimitGroup, u32>,
}

impl RateLimiter {
    pub fn new(login_per_min: u32, upload_per_min: u32, translate_per_min: u32) -> Self {
        let mut limits = HashMap::new();
        limits.insert(RateLimitGroup::Auth, login_per_min.max(1));
        limits.insert(RateLimitGroup::Upload, upload_per_min.max(1));
        limits.insert(RateLimitGroup::Translate, translate_per_min.max(1));

        Self {
            buckets: Mutex::new(HashMap::new()),
            limits,
        }
    }

    /// Check whether the given IP is allowed to make a request in the given group.
    /// Returns `true` if allowed, `false` if rate limited.
    pub async fn check(&self, ip: &str, group: RateLimitGroup) -> bool {
        let per_min = match self.limits.get(&group) {
            Some(&v) => v,
            None => return true,
        };
        let key = (ip.to_string(), group);
        let mut buckets = self.buckets.lock().await;

        let bucket = buckets
            .entry(key)
            .or_insert_with(|| TokenBucket::new(per_min, per_min));

        bucket.try_consume()
    }
}

/// Classify a request path into a rate limit group, if applicable.
pub fn classify_path(path: &str) -> Option<RateLimitGroup> {
    // Normalize: strip trailing slash and query string
    let path = path.split('?').next().unwrap_or(path);
    let path = path.strip_suffix('/').unwrap_or(path);

    if path.ends_with("/auth/login") || path.ends_with("/auth/register") {
        return Some(RateLimitGroup::Auth);
    }
    if path.contains("/novels/") && path.ends_with("/upload") {
        return Some(RateLimitGroup::Upload);
    }
    if path.contains("/translation") {
        return Some(RateLimitGroup::Translate);
    }
    None
}

/// Extract the client IP from proxy headers, falling back to "unknown".
pub fn extract_client_ip(headers: &HeaderMap) -> String {
    // x-forwarded-for: client, proxy1, proxy2 — take the first entry
    if let Some(val) = headers.get("x-forwarded-for") {
        if let Ok(s) = val.to_str() {
            if let Some(ip) = s.split(',').next() {
                let ip = ip.trim();
                if !ip.is_empty() {
                    return ip.to_string();
                }
            }
        }
    }
    // x-real-ip
    if let Some(val) = headers.get("x-real-ip") {
        if let Ok(s) = val.to_str() {
            let ip = s.trim();
            if !ip.is_empty() {
                return ip.to_string();
            }
        }
    }
    "unknown".to_string()
}

/// Axum middleware function for rate limiting.
pub async fn rate_limit_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();

    if let Some(group) = classify_path(&path) {
        let ip = extract_client_ip(req.headers());

        let allowed = state.rate_limiter.check(&ip, group).await;

        if !allowed {
            let body = json!({
                "code": 42900,
                "message": "rate_limit_exceeded",
                "data": null,
            });
            return (StatusCode::TOO_MANY_REQUESTS, axum::Json(body)).into_response();
        }
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_path_auth() {
        assert_eq!(
            classify_path("/api/v1/auth/login"),
            Some(RateLimitGroup::Auth)
        );
        assert_eq!(
            classify_path("/api/v1/auth/register"),
            Some(RateLimitGroup::Auth)
        );
        assert_eq!(
            classify_path("/api/v1/auth/login/"),
            Some(RateLimitGroup::Auth)
        );
    }

    #[test]
    fn test_classify_path_upload() {
        assert_eq!(
            classify_path("/api/v1/novels/42/upload"),
            Some(RateLimitGroup::Upload)
        );
        assert_eq!(
            classify_path("/api/v1/novels/abc-123/upload"),
            Some(RateLimitGroup::Upload)
        );
    }

    #[test]
    fn test_classify_path_translate() {
        assert_eq!(
            classify_path("/api/v1/translation/start"),
            Some(RateLimitGroup::Translate)
        );
        assert_eq!(
            classify_path("/api/v1/translation/sections/status"),
            Some(RateLimitGroup::Translate)
        );
    }

    #[test]
    fn test_classify_path_other() {
        assert_eq!(classify_path("/api/v1/health"), None);
        assert_eq!(classify_path("/api/v1/novels"), None);
        assert_eq!(classify_path("/api/v1/novels/42"), None);
    }

    #[tokio::test]
    async fn test_rate_limiter_allows_up_to_limit() {
        let limiter = RateLimiter::new(3, 20, 60);
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        // 4th request should be denied
        assert!(!limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
    }

    #[tokio::test]
    async fn test_rate_limiter_independent_ips() {
        let limiter = RateLimiter::new(1, 20, 60);
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        assert!(!limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        // Different IP should have its own bucket
        assert!(limiter.check("5.6.7.8", RateLimitGroup::Auth).await);
    }

    #[tokio::test]
    async fn test_rate_limiter_independent_groups() {
        let limiter = RateLimiter::new(1, 1, 1);
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        assert!(!limiter.check("1.2.3.4", RateLimitGroup::Auth).await);
        // Same IP, different group should have its own bucket
        assert!(limiter.check("1.2.3.4", RateLimitGroup::Upload).await);
    }

    #[test]
    fn test_extract_client_ip_forwarded() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.2.3.4, 10.0.0.1".parse().unwrap());
        assert_eq!(extract_client_ip(&headers), "1.2.3.4");
    }

    #[test]
    fn test_extract_client_ip_real_ip() {
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", "5.6.7.8".parse().unwrap());
        assert_eq!(extract_client_ip(&headers), "5.6.7.8");
    }

    #[test]
    fn test_extract_client_ip_fallback() {
        let headers = HeaderMap::new();
        assert_eq!(extract_client_ip(&headers), "unknown");
    }
}
