//! A separate origin with a fixed upstream. Host dispatch keeps bot routes unreachable.
use super::*;
use axum::{
    body::{Body, Bytes},
    extract::OriginalUri,
    extract::Request,
    http::{Method, Uri},
    middleware::{self, Next},
    routing::any,
};
const UPSTREAM: &str = "https://krillion.io";
const MAX_BYTES: usize = 8 * 1024 * 1024;
// Shared in-flight HTTP requests, not players. Keep an explicit resource bound.
const MAX_CONCURRENT_REQUESTS: usize = 30;

pub(super) fn routes(service: Arc<KrillionService>) -> Router {
    Router::new()
        .route("/_ccc/bridge.js", get(bridge))
        .route("/_ccc/session", get(session_info))
        .route("/_ccc/complete", post(complete))
        .route("/_ccc/progress", post(progress))
        .route("/_ccc/fallback", post(ai::fallback))
        .fallback(any(forward))
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn_with_state(service.clone(), budget))
        .with_state(service)
}
// Global bounds also apply to anonymous static reads. No trust in forwarded IP headers.
pub(super) struct Limits {
    buckets: tokio::sync::Mutex<Buckets>,
    cache: tokio::sync::Mutex<std::collections::HashMap<String, Cached>>,
    permits: tokio::sync::Semaphore,
}
#[derive(Default)]
struct Buckets {
    window: i64,
    count: u32,
    tokens: std::collections::HashMap<String, (i64, u32)>,
}
#[derive(Clone)]
struct Cached {
    until: std::time::Instant,
    headers: HeaderMap,
    bytes: Bytes,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            buckets: Default::default(),
            cache: Default::default(),
            permits: tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS),
        }
    }
}
impl Buckets {
    fn allow(&mut self, now: i64, token: Option<&str>) -> bool {
        if now - self.window >= 10 {
            self.window = now;
            self.count = 0
        }
        if self.count >= 120 {
            return false;
        }
        self.count += 1;
        if let Some(token) = token {
            use sha2::{Digest, Sha256};
            let key = hex::encode(Sha256::digest(token.as_bytes()));
            self.tokens.retain(|_, (started, _)| now - *started < 60);
            if !self.tokens.contains_key(&key) && self.tokens.len() >= 1024 {
                return false;
            }
            let entry = self.tokens.entry(key).or_insert((now, 0));
            if entry.1 >= 30 {
                return false;
            }
            entry.1 += 1;
        }
        true
    }
}
async fn budget(
    State(service): State<Arc<KrillionService>>,
    request: Request,
    next: Next,
) -> Response {
    let token = if request.method() == Method::POST {
        request
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
    } else {
        None
    };
    let allowed = service
        .proxy_limits
        .buckets
        .lock()
        .await
        .allow(Utc::now().timestamp(), token);
    let permit = service.proxy_limits.permits.try_acquire();
    if !allowed || permit.is_err() {
        return secure(
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "10")],
                "Please wait before retrying.",
            )
                .into_response(),
        );
    }
    let _permit = permit.unwrap();
    next.run(request).await
}
fn cacheable(uri: &Uri) -> bool {
    uri.path().starts_with("/_next/static/")
        || uri.path().starts_with("/tiers/")
        || uri.path().starts_with("/gen/optimized/")
        || matches!(
            uri.path(),
            "/water-bg.webp" | "/icon.png" | "/apple-icon.png"
        )
}
async fn bridge() -> Response {
    secure(
        (
            [("content-type", "text/javascript")],
            include_str!("krillion_bridge.js"),
        )
            .into_response(),
    )
}
#[derive(Deserialize)]
#[allow(non_snake_case)]
struct Daily {
    date: String,
    dayNumber: u32,
    resetsAt: String,
    prompts: Vec<Value>,
}
#[allow(non_snake_case)]
pub(super) async fn today(client: &reqwest::Client) -> Result<Puzzle> {
    Ok(today_with_number(client).await?.0)
}
pub(super) async fn today_with_number(client: &reqwest::Client) -> Result<(Puzzle, u32)> {
    let response = client.get(format!("{UPSTREAM}/api/today")).send().await?;
    if !response.status().is_success() {
        return Err(Error::Config(
            "Krillion daily puzzle unavailable; upstream status rejected".into(),
        ));
    }
    let mut response = response;
    if response.content_length().is_some_and(|n| n > 65536) {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
        if bytes.len() + chunk.len() > 65536 {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk)
    }
    let daily: Daily = serde_json::from_slice(&bytes)
        .map_err(|_| Error::Config("Krillion daily puzzle schema changed".into()))?;
    let day = daily.dayNumber;
    Ok((puzzle_from_daily(daily, Utc::now().timestamp())?, day))
}
fn puzzle_from_daily(daily: Daily, now: i64) -> Result<Puzzle> {
    use chrono::TimeZone;
    let date = NaiveDate::parse_from_str(&daily.date, "%Y-%m-%d").map_err(|_| invalid())?;
    let tz = chrono_tz::America::New_York; // Verified public game date utilities; upstream resetsAt is authoritative.
    let opens = tz
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .single()
        .ok_or_else(invalid)?
        .timestamp();
    let expected = tz
        .from_local_datetime(&(date + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap())
        .single()
        .ok_or_else(invalid)?
        .timestamp();
    let closes = DateTime::parse_from_rfc3339(&daily.resetsAt)
        .map_err(|_| invalid())?
        .timestamp();
    if opens > now
        || closes <= now
        || closes != expected
        || daily.dayNumber == 0
        || daily.prompts.len() != 7
    {
        return Err(Error::Config(
            "Krillion puzzle/reset contract changed; refusing to issue daily link".into(),
        ));
    }
    Ok(Puzzle {
        key: daily.date,
        opens,
        closes,
    })
}
fn allowed(method: &Method, uri: &Uri) -> bool {
    let p = uri.path();
    if p.contains('%')
        || p.contains('\\')
        || p.contains("//")
        || p.split('/').any(|s| s == "." || s == "..")
    {
        return false;
    }
    if uri.query().is_some_and(|q| {
        q.len() > 300
            || reqwest::Url::parse(&format!("{UPSTREAM}{uri}"))
                .ok()
                .is_none_or(|u| {
                    u.query_pairs()
                        .any(|(k, _)| !matches!(k.as_ref(), "date" | "dpl" | "v" | "icon"))
                })
    }) {
        return false;
    }
    match *method {
        Method::GET => {
            p == "/"
                || matches!(
                    p,
                    "/api/today"
                        | "/api/reveal"
                        | "/api/answer-popularity"
                        | "/api/announcements/current"
                        | "/water-bg.webp"
                        | "/icon.png"
                        | "/apple-icon.png"
                )
                || p.starts_with("/_next/static/")
                || p.starts_with("/tiers/")
                || p.starts_with("/gen/optimized/")
        }
        Method::POST => matches!(p, "/api/submit" | "/api/today/complete"),
        _ => false,
    }
}
fn requested_date(method: &Method, uri: &Uri, body: &Bytes) -> Option<String> {
    if method == Method::POST {
        return serde_json::from_slice::<Value>(body).ok()?["date"]
            .as_str()
            .map(String::from);
    }
    let url = reqwest::Url::parse(&format!("{UPSTREAM}{uri}")).ok()?;
    let dates: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| k == "date")
        .map(|(_, v)| v.into_owned())
        .collect();
    if dates.len() == 1 {
        Some(dates[0].clone())
    } else {
        None
    }
}
async fn forward(
    State(service): State<Arc<KrillionService>>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !allowed(&method, &uri) {
        return secure(
            (
                StatusCode::NOT_FOUND,
                "Only the free daily dive is available here.",
            )
                .into_response(),
        );
    }
    if method == Method::POST || matches!(uri.path(), "/api/reveal" | "/api/answer-popularity") {
        let valid = async {
            let id = service.verify_link(token(&headers)?, Utc::now().timestamp())?;
            let date = requested_date(&method, &uri, &body).ok_or_else(invalid)?;
            let _guard = service.database.lock().await;
            let c = service.database.connect().await?;
            let mut rows = c
                .query(
                    "SELECT puzzle_key,closes_at FROM krillion_sessions WHERE id=?",
                    (id,),
                )
                .await?;
            let row = rows.next().await?.ok_or_else(invalid)?;
            if date != row.get::<String>(0)? || row.get::<i64>(1)? <= Utc::now().timestamp() {
                return Err(invalid());
            }
            Ok::<_, Error>(())
        }
        .await;
        if valid.is_err() {
            return secure((StatusCode::UNAUTHORIZED, "Daily session required").into_response());
        }
    }
    let cache_key = uri.to_string();
    if method == Method::POST && uri.path() == "/api/today/complete" {
        let input = match completion::Submission::parse(&body) {
            Ok(input) => input,
            Err(_) => {
                return secure(
                    (StatusCode::BAD_REQUEST, "Invalid daily completion payload").into_response(),
                );
            }
        };
        if input.record {
            let capability = match token(&headers) {
                Ok(token) => token,
                Err(_) => {
                    return secure(
                        (StatusCode::UNAUTHORIZED, "Daily session required").into_response(),
                    );
                }
            };
            return completion_forward(&service, capability, &input, || async {
                service
                    .client
                    .post(format!("{UPSTREAM}/api/today/complete"))
                    .header("content-type", "application/json")
                    .header("origin", UPSTREAM)
                    .header("referer", format!("{UPSTREAM}/"))
                    .body(body.to_vec())
                    .send()
                    .await
                    .map_err(|_| invalid())
            })
            .await;
        }
        // record=false is the game's statistics-only read; it never finalizes a result.
    }
    if method == Method::GET && cacheable(&uri) {
        let cache = service.proxy_limits.cache.lock().await;
        if let Some(cached) = cache
            .get(&cache_key)
            .filter(|c| c.until > std::time::Instant::now())
        {
            let mut response = Response::new(Body::from(cached.bytes.clone()));
            *response.headers_mut() = cached.headers.clone();
            return response;
        }
    }
    let result: Result<Response> = async {
        let mut request = service
            .client
            .request(method.clone(), format!("{UPSTREAM}{uri}"));
        // Never forward bot cookies, credentials, Authorization, Host, or caller-selected upstreams.
        if method == Method::POST {
            request = request
                .header("content-type", "application/json")
                .header("origin", UPSTREAM)
                .header("referer", format!("{UPSTREAM}/"))
                .body(body.to_vec());
        }
        let upstream = request.send().await.map_err(|_| invalid())?;
        let response = render_upstream(upstream, uri.path()).await?;
        if method == Method::GET && cacheable(&uri) {
            let (parts, body) = response.into_parts();
            let bytes = axum::body::to_bytes(body, MAX_BYTES)
                .await
                .map_err(|_| invalid())?;
            let mut cache = service.proxy_limits.cache.lock().await;
            cache.retain(|_, c| c.until > std::time::Instant::now());
            // Bound aggregate cached bytes AND entry count. Cache only successful public assets.
            if cache.len() >= 64
                || cache.values().map(|c| c.bytes.len()).sum::<usize>() + bytes.len()
                    > 32 * 1024 * 1024
            {
                cache.clear()
            }
            cache.insert(
                cache_key,
                Cached {
                    until: std::time::Instant::now() + std::time::Duration::from_secs(3600),
                    headers: parts.headers.clone(),
                    bytes: bytes.clone(),
                },
            );
            Ok(Response::from_parts(parts, Body::from(bytes)))
        } else {
            Ok(response)
        }
    }
    .await;
    match result {
        Ok(response) => response,
        Err(_) => secure(
            (
                StatusCode::BAD_GATEWAY,
                "Krillion upstream unavailable or denied this request. No redirect was followed.",
            )
                .into_response(),
        ),
    }
}
async fn render_upstream(mut upstream: reqwest::Response, path: &str) -> Result<Response> {
    if upstream.status().is_redirection() || !upstream.status().is_success() {
        return Err(invalid());
    }
    if upstream
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err(invalid());
    }
    let original = upstream.headers().clone();
    let status = upstream.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await.map_err(|_| invalid())? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk)
    }
    render_buffered(status, original, bytes, path)
}
fn render_buffered(
    status: StatusCode,
    original: HeaderMap,
    mut bytes: Vec<u8>,
    path: &str,
) -> Result<Response> {
    let csp = original
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if path == "/" {
        let html = String::from_utf8(bytes).map_err(|_| invalid())?;
        if !html.contains("<head>") {
            return Err(invalid());
        }
        bytes = html
            .replacen(
                "<head>",
                "<head><script src=\"/_ccc/bridge.js\"></script>",
                1,
            )
            .into_bytes();
    }
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    let output = response.headers_mut();
    for key in [
        "content-type",
        "strict-transport-security",
        "permissions-policy",
        "cross-origin-opener-policy",
        "cross-origin-resource-policy",
        "cross-origin-embedder-policy",
    ] {
        if let Some(value) = original.get(key) {
            output.insert(key, value.clone());
        }
    }
    for (k, v) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
    ] {
        output.insert(k, axum::http::HeaderValue::from_static(v));
    }
    let retained = csp
        .split(';')
        .filter(|d| !d.trim().starts_with("frame-ancestors"))
        .collect::<Vec<_>>()
        .join(";");
    let policy = format!(
        "{retained}; frame-ancestors 'self' https://discord.com https://*.discordsays.com; base-uri 'self'; object-src 'none'"
    );
    output.insert(
        "content-security-policy",
        policy.parse().map_err(|_| invalid())?,
    );
    Ok(response)
}

async fn completion_forward<F, Fut>(
    service: &KrillionService,
    capability: &str,
    input: &completion::Submission,
    send: F,
) -> Response
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response>>,
{
    let reservation = match service
        .reserve_completion(capability, input, Utc::now().timestamp())
        .await
    {
        Ok(reservation) => reservation,
        Err(_) => {
            return secure(
                (
                    StatusCode::CONFLICT,
                    "Invalid, expired, or conflicting daily completion",
                )
                    .into_response(),
            );
        }
    };
    let (session, hash) = match reservation {
        completion::Reservation::Replay {
            status,
            content_type,
            body,
        } => {
            let mut headers = HeaderMap::new();
            let Ok(content_type) = content_type.parse() else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            headers.insert("content-type", content_type);
            return render_buffered(status, headers, body.into_bytes(), "/api/today/complete")
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
        }
        completion::Reservation::Pending => {
            return secure((StatusCode::ACCEPTED, Json(json!({"pending":true}))).into_response());
        }
        completion::Reservation::Send { session, hash } => (session, hash),
    };
    let result = async {
        let mut upstream = send().await?;
        let status = upstream.status();
        if status.is_redirection()
            || upstream
                .content_length()
                .is_some_and(|n| n > completion::MAX_RESPONSE as u64)
        {
            return Err(invalid());
        }
        let headers = upstream.headers().clone();
        let mut bytes = Vec::new();
        while let Some(chunk) = upstream.chunk().await.map_err(|_| invalid())? {
            if bytes.len() + chunk.len() > completion::MAX_RESPONSE {
                return Err(invalid());
            }
            bytes.extend_from_slice(&chunk);
        }
        let content_type = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if service
            .finish_completion(
                &session,
                &hash,
                Some(status),
                content_type,
                &bytes,
                Utc::now().timestamp(),
            )
            .await
            .is_err()
        {
            tracing::warn!(
                "Krillion upstream completion observed but durable recording could not be confirmed"
            );
        }
        // Preserve status and complete body for the game's .ok/.json()/clone() consumers.
        render_buffered(status, headers, bytes, "/api/today/complete")
    }
    .await;
    match result {
        Ok(response) => response,
        Err(_) => {
            let _ = service
                .finish_completion(&session, &hash, None, "", &[], Utc::now().timestamp())
                .await;
            secure((StatusCode::BAD_GATEWAY,"Completion response unavailable. Confirmation remains pending; no automatic resubmission was made.").into_response())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    date: String,
    score: Option<i64>,
}
async fn complete(
    State(service): State<Arc<KrillionService>>,
    headers: HeaderMap,
    Json(input): Json<Completion>,
) -> Response {
    let result = async {
        service
            .completion_status(
                token(&headers)?,
                &input.date,
                input.score,
                Utc::now().timestamp(),
            )
            .await
    }
    .await;
    secure(match result {
        Ok(status) => Json(status).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            "Expired or conflicting daily completion",
        )
            .into_response(),
    })
}
async fn progress(
    State(service): State<Arc<KrillionService>>,
    headers: HeaderMap,
    Json(input): Json<super::game::Progress>,
) -> Response {
    let result = async {
        service
            .apply_progress(token(&headers)?, input, Utc::now().timestamp())
            .await
    }
    .await;
    secure(match result {
        Ok(changed) => Json(json!({"saved":true,"changed":changed})).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            "Invalid, expired, or conflicting daily progress",
        )
            .into_response(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_api_date_guard_rejects_missing_or_duplicate_dates() {
        assert_eq!(
            requested_date(
                &Method::GET,
                &"/api/reveal?date=2026-10-08".parse().unwrap(),
                &Bytes::new()
            ),
            Some("2026-10-08".into())
        );
        for uri in ["/api/reveal", "/api/reveal?date=2026-10-08&date=2026-10-07"] {
            assert!(requested_date(&Method::GET, &uri.parse().unwrap(), &Bytes::new()).is_none())
        }
        assert!(
            requested_date(
                &Method::POST,
                &"/api/submit".parse().unwrap(),
                &Bytes::from_static(b"{}")
            )
            .is_none()
        );
    }
    #[test]
    fn budgets_are_bounded_and_static_cache_excludes_private_or_daily_data() {
        let mut b = Buckets::default();
        for _ in 0..30 {
            assert!(b.allow(100, Some("private-capability")))
        }
        assert!(!b.allow(100, Some("private-capability")));
        assert!(b.allow(161, Some("private-capability")));
        let mut b = Buckets::default();
        for _ in 0..120 {
            assert!(b.allow(100, None))
        }
        assert!(!b.allow(100, None));
        assert!(b.allow(110, None));
        for p in ["/", "/api/today", "/api/reveal", "/_ccc/session"] {
            assert!(!cacheable(&p.parse().unwrap()))
        }
        assert!(cacheable(&"/_next/static/a.js".parse().unwrap()));
    }
    #[test]
    fn proxy_is_fixed_daily_only_and_denies_ssrf_and_paid_routes() {
        for path in [
            "/api/today",
            "/_next/static/chunks/game.js?dpl=abc",
            "/tiers/krillion.png",
            "/api/reveal?date=2026-10-08",
        ] {
            assert!(allowed(&Method::GET, &path.parse().unwrap()))
        }
        for path in [
            "/api/account/progress",
            "/api/unlock",
            "/api/today?preview=secret",
            "//evil.test/x",
            "/_next/static/%2e%2e/secrets",
            "/api/today?url=https://evil.test",
            "/archive",
            "/friends",
        ] {
            assert!(!allowed(&Method::GET, &path.parse().unwrap()))
        }
        assert!(!allowed(&Method::POST, &"/api/unlock".parse().unwrap()));
        assert!(!allowed(&Method::DELETE, &"/api/today".parse().unwrap()));
    }
    #[test]
    fn actual_reset_is_authoritative_and_dst_safe() {
        for (date, reset, hours) in [
            ("2026-10-08", "2026-10-09T04:00:00Z", 24),
            ("2026-11-01", "2026-11-02T05:00:00Z", 25),
            ("2026-03-08", "2026-03-09T04:00:00Z", 23),
        ] {
            let close = DateTime::parse_from_rfc3339(reset).unwrap().timestamp();
            let p = puzzle_from_daily(
                Daily {
                    date: date.into(),
                    dayNumber: 1,
                    resetsAt: reset.into(),
                    prompts: vec![json!({}); 7],
                },
                close - 1,
            )
            .unwrap();
            assert_eq!(p.closes - p.opens, hours * 3600);
        }
        assert!(
            puzzle_from_daily(
                Daily {
                    date: "2026-10-08".into(),
                    dayNumber: 85,
                    resetsAt: "2026-10-09T00:00:00Z".into(),
                    prompts: vec![json!({}); 7]
                },
                1791490000
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn proxy_preserves_assets_security_and_rejects_failures_redirects_and_oversize() {
        crate::install_rustls_crypto_provider();
        let app = Router::new()
            .route(
                "/",
                get(|| async {
                    (
                        [
                            ("content-type", "text/html"),
                            (
                                "content-security-policy",
                                "frame-ancestors 'self'; upgrade-insecure-requests",
                            ),
                            ("x-frame-options", "SAMEORIGIN"),
                            ("set-cookie", "upstream-secret=do-not-copy"),
                            ("permissions-policy", "camera=()"),
                        ],
                        "<html><head></head><body>game</body></html>",
                    )
                }),
            )
            .route(
                "/asset",
                get(|| async { ([("content-type", "image/png")], vec![0u8, 1, 2, 255]) }),
            )
            .route(
                "/redirect",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [("location", "https://example.invalid/")],
                    )
                }),
            )
            .route("/denied", get(|| async { StatusCode::FORBIDDEN }))
            .route("/large", get(|| async { vec![0u8; MAX_BYTES + 1] }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = render_upstream(
            client.get(format!("http://{addr}/")).send().await.unwrap(),
            "/",
        )
        .await
        .unwrap();
        assert!(response.headers().get("x-frame-options").is_none());
        assert!(response.headers().get("set-cookie").is_none());
        assert_eq!(response.headers()["permissions-policy"], "camera=()");
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(csp.contains("upgrade-insecure-requests"));
        assert!(csp.contains("https://*.discordsays.com"));
        let bytes = axum::body::to_bytes(response.into_body(), MAX_BYTES)
            .await
            .unwrap();
        assert!(
            String::from_utf8(bytes.to_vec())
                .unwrap()
                .contains("/_ccc/bridge.js")
        );
        let asset = render_upstream(
            client
                .get(format!("http://{addr}/asset"))
                .send()
                .await
                .unwrap(),
            "/asset",
        )
        .await
        .unwrap();
        assert_eq!(
            axum::body::to_bytes(asset.into_body(), 10)
                .await
                .unwrap()
                .as_ref(),
            [0, 1, 2, 255]
        );
        for path in ["/redirect", "/denied", "/large"] {
            assert!(
                render_upstream(
                    client
                        .get(format!("http://{addr}{path}"))
                        .send()
                        .await
                        .unwrap(),
                    path
                )
                .await
                .is_err()
            );
        }
        server.abort();
    }
}

#[cfg(test)]
mod completion_tests {
    use super::super::tests::{service, token_of};
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn stats() -> String {
        let mut dist = vec![0; 20];
        dist[0] = 3;
        json!({"sample":3,"betterThan":50,"dist":dist}).to_string()
    }
    async fn setup() -> (Arc<KrillionService>, String, completion::Submission) {
        let s = service(false).await;
        let now = Utc::now().timestamp();
        let p = Puzzle {
            key: "2026-10-08".into(),
            opens: now - 1,
            closes: now + 1800,
        };
        let link = s.issue("111", "222", "333", &p, now).await.unwrap();
        (
            s,
            token_of(&link).into(),
            completion::Submission {
                date: p.key,
                player_id: "fixture-player".into(),
                score: Some(60),
                record: true,
                request_hash: String::new(),
            },
        )
    }
    async fn upstream(
        status: StatusCode,
        body: String,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let count = Arc::new(AtomicUsize::new(0));
        let requests = count.clone();
        let app = Router::new().route(
            "/complete",
            post(move || {
                let body = body.clone();
                let requests = requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    (status, [("content-type", "application/json")], body)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/complete"), count, server)
    }
    async fn body(response: Response) -> Bytes {
        axum::body::to_bytes(response.into_body(), completion::MAX_RESPONSE)
            .await
            .unwrap()
    }
    #[test]
    fn response_semantics_require_full_statistics_not_just_http_success() {
        assert!(completion::accepted_stats(
            StatusCode::OK,
            "application/json; charset=utf-8",
            stats().as_bytes()
        ));
        for bad in [
            "{}",
            "{\"error\":\"failed\"}",
            "not-json",
            "{\"sample\":3,\"betterThan\":999,\"dist\":[]}",
        ] {
            assert!(!completion::accepted_stats(
                StatusCode::OK,
                "application/json",
                bad.as_bytes()
            ));
        }
        assert!(!completion::accepted_stats(
            StatusCode::OK,
            "text/html",
            stats().as_bytes()
        ));
        assert!(!completion::accepted_stats(
            StatusCode::INTERNAL_SERVER_ERROR,
            "application/json",
            stats().as_bytes()
        ));
    }
    #[tokio::test]
    async fn accepted_response_preserves_body_and_finalizes_once_without_resubmission() {
        crate::install_rustls_crypto_provider();
        let (s, cap, input) = setup().await;
        let expected = format!(" {} \n", stats());
        let (url, count, server) = upstream(StatusCode::OK, expected.clone()).await;
        let client = reqwest::Client::new();
        let response = completion_forward(&s, &cap, &input, || async {
            Ok(client.post(&url).send().await.unwrap())
        })
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(body(response).await.as_ref(), expected.as_bytes());
        let status = s
            .completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
            .await
            .unwrap();
        assert_eq!(status["saved"], true);
        let first = s.outbox().await.unwrap();
        assert_eq!(first.as_array().unwrap().len(), 1);
        assert!(
            first[0]["message"]["content"]
                .as_str()
                .unwrap()
                .contains("60/700")
        );
        let replay = completion_forward(&s, &cap, &input, || async {
            panic!("cached accepted response must not resubmit")
        })
        .await;
        assert_eq!(body(replay).await.as_ref(), expected.as_bytes());
        assert_eq!(s.outbox().await.unwrap(), first);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            s.completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
                .await
                .unwrap()["saved"],
            true
        );
        server.abort();
    }
    #[tokio::test]
    async fn rejected_error_preserves_response_without_final_score() {
        crate::install_rustls_crypto_provider();
        let (s, cap, input) = setup().await;
        let expected = "{\"error\":\"not accepted\"}";
        let (url, _, server) = upstream(StatusCode::BAD_REQUEST, expected.into()).await;
        let client = reqwest::Client::new();
        let response = completion_forward(&s, &cap, &input, || async {
            Ok(client.post(&url).send().await.unwrap())
        })
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body(response).await.as_ref(), expected.as_bytes());
        let status = s
            .completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
            .await
            .unwrap();
        assert_eq!(status["saved"], false);
        assert_eq!(status["state"], "rejected");
        assert_eq!(s.outbox().await.unwrap(), json!([]));
        server.abort();
    }
    #[tokio::test]
    async fn malformed_success_and_server_failure_remain_pending_without_retries() {
        crate::install_rustls_crypto_provider();
        for (status, raw) in [
            (StatusCode::OK, "not-json"),
            (StatusCode::INTERNAL_SERVER_ERROR, "{\"error\":\"unknown\"}"),
        ] {
            let (s, cap, input) = setup().await;
            let (url, count, server) = upstream(status, raw.into()).await;
            let client = reqwest::Client::new();
            let response = completion_forward(&s, &cap, &input, || async {
                Ok(client.post(&url).send().await.unwrap())
            })
            .await;
            assert_eq!(response.status(), status);
            assert_eq!(body(response).await.as_ref(), raw.as_bytes());
            let state = s
                .completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
                .await
                .unwrap();
            assert_eq!(state["saved"], false);
            assert_eq!(state["pending"], true);
            let retry = completion_forward(&s, &cap, &input, || async {
                panic!("uncertain acceptance must not resend")
            })
            .await;
            assert_eq!(retry.status(), StatusCode::ACCEPTED);
            assert_eq!(count.load(Ordering::SeqCst), 1);
            assert_eq!(s.outbox().await.unwrap(), json!([]));
            server.abort();
        }
    }
    #[tokio::test]
    async fn timeout_interruption_conflicting_replay_and_client_spoof_never_finalize() {
        let (s, cap, mut input) = setup().await;
        assert_eq!(
            s.completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
                .await
                .unwrap()["saved"],
            false
        );
        let response = completion_forward(&s, &cap, &input, || async { Err(invalid()) }).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        input.score = Some(61);
        let conflict = completion_forward(&s, &cap, &input, || async {
            panic!("conflicting replay must not send")
        })
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let (s, cap, input) = setup().await;
        s.reserve_completion(&cap, &input, Utc::now().timestamp())
            .await
            .unwrap();
        s.recover_completions().await.unwrap();
        assert_eq!(
            s.completion_status(&cap, &input.date, Some(60), Utc::now().timestamp())
                .await
                .unwrap()["state"],
            "uncertain"
        );
        assert_eq!(s.outbox().await.unwrap(), json!([]));
    }
    #[tokio::test]
    async fn puzzle_mismatch_and_response_after_reset_never_finalize() {
        let (s, cap, mut input) = setup().await;
        input.date = "2026-10-07".into();
        assert!(
            s.reserve_completion(&cap, &input, Utc::now().timestamp())
                .await
                .is_err()
        );
        input.date = "2026-10-08".into();
        let completion::Reservation::Send { session, hash } = s
            .reserve_completion(&cap, &input, Utc::now().timestamp())
            .await
            .unwrap()
        else {
            panic!("send")
        };
        assert!(
            !s.finish_completion(
                &session,
                &hash,
                Some(StatusCode::OK),
                "application/json",
                stats().as_bytes(),
                Utc::now().timestamp() + 2000
            )
            .await
            .unwrap()
        );
        assert_eq!(s.outbox().await.unwrap(), json!([]));
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use crate::krillion::tests::service;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    #[tokio::test]
    async fn thirty_requests_run_together_overload_is_bounded_and_slots_are_reusable() {
        let service=service(false).await;
        let entered=Arc::new(AtomicUsize::new(0));
        let gate=Arc::new(tokio::sync::Semaphore::new(0));
        let active=entered.clone();let release=gate.clone();
        let app=Router::new().fallback(any(move |request: Request| {
            let active=active.clone();let release=release.clone();
            async move {
                if request.uri().path().starts_with("/_next/static/chunks/mock") {
                    active.fetch_add(1,Ordering::SeqCst);
                    release.acquire().await.unwrap().forget();
                }
                StatusCode::OK
            }
        })).layer(middleware::from_fn_with_state(service,budget));
        let mut tasks=Vec::new();
        for i in 0..30 {
            let app=app.clone();
            tasks.push(tokio::spawn(async move {
                app.oneshot(axum::http::Request::builder().uri(format!("/_next/static/chunks/mock{i}.js")).body(Body::empty()).unwrap()).await.unwrap().status()
            }));
        }
        tokio::time::timeout(std::time::Duration::from_secs(2),async {
            while entered.load(Ordering::SeqCst)<30 { tokio::task::yield_now().await; }
        }).await.expect("all thirty requests must reach the handler concurrently");
        let response=app.clone().oneshot(axum::http::Request::builder().uri("/_ccc/session").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(),StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"],"10");
        gate.add_permits(30);
        for task in tasks {assert_eq!(task.await.unwrap(),StatusCode::OK);}
        let response=app.oneshot(axum::http::Request::builder().uri("/_ccc/session").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
    }
}
