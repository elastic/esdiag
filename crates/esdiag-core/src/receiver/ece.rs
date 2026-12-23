// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use super::super::processor::{DataSource, DiagnosticManifest, SourceContext};
use super::{RawResponse, Receive, ReceiveRaw};
use crate::data::{Auth, CredentialDirection, KnownHost, Platform};
use crate::processor::elastic_cloud_enterprise::collector::sanitize_ece_payload;
use base64::Engine;
use eyre::{Result, eyre};
use futures::stream::BoxStream;
use regex::Regex;
use reqwest::{Client, Method, StatusCode, redirect};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use url::Url;

const ECE_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const ECE_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
pub const ECE_MAX_RESPONSE_BYTES: usize = 256 * 1024 * 1024;
pub const ECE_MAX_ERROR_BODY_BYTES: usize = 2048;
const ECE_SCRUB_PREFIX_BYTES: usize = 64 * 1024;
const TRUNCATED_SUFFIX: &str = "... (truncated)";

/// Reqwest-based receiver for the Elastic Cloud Enterprise (ECE) Admin API v1.
#[derive(Clone)]
pub struct EceReceiver {
    client: Client,
    url: Url,
    display_url: String,
    accept_invalid_certs: bool,
    max_response_bytes: usize,
    version: Arc<OnceCell<semver::Version>>,
}

#[derive(Debug)]
#[non_exhaustive]
pub struct EceRequestError {
    pub status: StatusCode,
    pub body: String,
    pub response_time_ms: u64,
    pub response_size_bytes: u64,
}

impl EceRequestError {
    pub fn new(status: StatusCode, body: String, response_time_ms: u64, response_size_bytes: u64) -> Self {
        Self {
            status,
            body: sanitize_ece_error_body(&body),
            response_time_ms,
            response_size_bytes,
        }
    }
}

fn floor_char_boundary(input: &str, max_bytes: usize) -> usize {
    if input.len() <= max_bytes {
        return input.len();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    if max_bytes <= TRUNCATED_SUFFIX.len() {
        let end = floor_char_boundary(input, max_bytes);
        return input[..end].to_string();
    }
    let end = floor_char_boundary(input, max_bytes - TRUNCATED_SUFFIX.len());
    format!("{}{TRUNCATED_SUFFIX}", &input[..end])
}

fn scrub_inline_secrets(input: &str) -> String {
    static URL_USERINFO_RE: OnceLock<Regex> = OnceLock::new();
    static AUTH_HEADER_RE: OnceLock<Regex> = OnceLock::new();
    static AUTH_SCHEME_RE: OnceLock<Regex> = OnceLock::new();
    static BASIC_SCHEME_RE: OnceLock<Regex> = OnceLock::new();
    static SENSITIVE_KV_RE: OnceLock<Regex> = OnceLock::new();

    let url_userinfo = URL_USERINFO_RE.get_or_init(|| Regex::new(r"(?P<scheme>https?://)[^/\s@]+@").unwrap());
    let auth_header = AUTH_HEADER_RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(authorization)\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;}]+(?:\s+[^\s,;}]+)?)"#).unwrap()
    });
    let auth_scheme =
        AUTH_SCHEME_RE.get_or_init(|| Regex::new(r"(?i)\b(ApiKey|Bearer)\s+[A-Za-z0-9._~+/=-]+").unwrap());
    let basic_scheme = BASIC_SCHEME_RE.get_or_init(|| Regex::new(r"(?i)\b(Basic)\s+[A-Za-z0-9+/]{8,}={0,2}").unwrap());
    let sensitive_kv = SENSITIVE_KV_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(["']?[a-z0-9_.-]*(?:password|secret|token|api_?key|credential)[a-z0-9_.-]*["']?\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;}\]&]+)"#,
        )
        .unwrap()
    });

    let scrubbed = url_userinfo.replace_all(input, "${scheme}[REDACTED]@");
    let scrubbed = auth_header.replace_all(&scrubbed, "${1}=[REDACTED]");
    let scrubbed = auth_scheme.replace_all(&scrubbed, "${1} [REDACTED]");
    let scrubbed = basic_scheme.replace_all(&scrubbed, "${1} [REDACTED]");
    let scrubbed = sensitive_kv.replace_all(&scrubbed, "${1}[REDACTED]");
    scrubbed.into_owned()
}

/// Sanitize and truncate an ECE Admin API error payload or message so secrets
/// and oversized response bodies are never stored in errors or emitted in logs.
pub(crate) fn sanitize_ece_error_body(body: &str) -> String {
    let sanitized_json = sanitize_ece_payload(body).ok().map(|pretty| {
        serde_json::from_str::<Value>(&pretty)
            .map(|value| value.to_string())
            .unwrap_or(pretty)
    });
    let candidate = sanitized_json.as_deref().unwrap_or(body);
    let prefix_end = floor_char_boundary(candidate, ECE_SCRUB_PREFIX_BYTES);
    let scrubbed = scrub_inline_secrets(&candidate[..prefix_end]);
    if prefix_end < candidate.len() {
        // Ensure truncation marker is applied even if scrubbing shrank the prefix.
        let limit = ECE_MAX_ERROR_BODY_BYTES.saturating_sub(TRUNCATED_SUFFIX.len());
        let end = floor_char_boundary(&scrubbed, limit);
        format!("{}{TRUNCATED_SUFFIX}", &scrubbed[..end])
    } else {
        truncate_utf8(&scrubbed, ECE_MAX_ERROR_BODY_BYTES)
    }
}

fn declared_content_length(response: &reqwest::Response) -> Option<u64> {
    response.content_length().or_else(|| {
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
    })
}

async fn read_body_capped(mut response: reqwest::Response, max_bytes: usize) -> Result<String> {
    if let Some(content_length) = declared_content_length(&response)
        && content_length > max_bytes as u64
    {
        return Err(eyre!(
            "ECE Admin API response Content-Length ({content_length} bytes) exceeds maximum allowed size of {max_bytes} bytes"
        ));
    }

    let initial_capacity = declared_content_length(&response)
        .and_then(|len| usize::try_from(len).ok())
        .map(|len| len.min(max_bytes).min(64 * 1024))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_capacity);

    while let Some(chunk) = response.chunk().await? {
        let remaining = max_bytes.saturating_sub(buf.len());
        if chunk.len() > remaining {
            let observed = (buf.len() as u64).saturating_add(chunk.len() as u64);
            return Err(eyre!(
                "ECE Admin API response body exceeded maximum allowed size of {max_bytes} bytes (received at least {observed} bytes)"
            ));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(String::from_utf8(buf).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()))
}

impl std::fmt::Display for EceRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "http {} - {}", self.status, self.body)
    }
}

impl std::error::Error for EceRequestError {}

fn redact_url(url: &Url) -> String {
    let mut sanitized = url.clone();
    let _ = sanitized.set_username("");
    let _ = sanitized.set_password(None);
    sanitized.to_string()
}

fn strip_url_userinfo(mut url: Url) -> Url {
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url
}

impl EceReceiver {
    /// Construct an ECE Admin API receiver with explicit URL, authentication,
    /// and TLS certificate verification flag.
    pub fn try_new(url: Url, auth: Auth, accept_invalid_certs: bool) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();

        // Transport boundary: credentials leave their `Secret` wrapper only to
        // construct a sensitive `Authorization` header (redacted from Debug/logs).
        match auth {
            Auth::Basic(username, password) => {
                let encoded = base64::engine::general_purpose::STANDARD
                    .encode(format!("{username}:{}", password.expose_secret()));
                let mut value: reqwest::header::HeaderValue = format!("Basic {encoded}").parse()?;
                value.set_sensitive(true);
                headers.insert(reqwest::header::AUTHORIZATION, value);
            }
            Auth::Apikey(apikey) => {
                let mut value: reqwest::header::HeaderValue = format!("ApiKey {}", apikey.expose_secret()).parse()?;
                value.set_sensitive(true);
                headers.insert(reqwest::header::AUTHORIZATION, value);
            }
            Auth::None => {}
        }

        let client = Client::builder()
            .default_headers(headers)
            .redirect(redirect::Policy::none())
            .connect_timeout(ECE_CONNECT_TIMEOUT)
            .timeout(ECE_REQUEST_TIMEOUT)
            .danger_accept_invalid_certs(accept_invalid_certs)
            .build()?;

        let display_url = redact_url(&url);
        let url = strip_url_userinfo(url);

        Ok(Self {
            client,
            url,
            display_url,
            accept_invalid_certs,
            max_response_bytes: ECE_MAX_RESPONSE_BYTES,
            version: Arc::new(OnceCell::new()),
        })
    }

    pub fn with_max_response_bytes(mut self, max_response_bytes: usize) -> Self {
        self.max_response_bytes = max_response_bytes;
        self
    }

    pub fn accept_invalid_certs(&self) -> bool {
        self.accept_invalid_certs
    }

    fn build_request_url(&self, path: &str) -> Result<Url> {
        if path.chars().any(|c| c.is_control() || c.is_ascii_whitespace()) {
            return Err(eyre!(
                "Invalid ECE Admin API request path: must not contain whitespace or control characters"
            ));
        }
        if path.contains('\\') || path.contains('#') {
            return Err(eyre!(
                "Invalid ECE Admin API request path: must not contain backslashes or fragments"
            ));
        }

        let (path_part, query_part) = match path.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path, None),
        };
        if !path_part.starts_with("/api/") {
            return Err(eyre!(
                "Invalid ECE Admin API request path {path_part:?}: must be a relative path starting with /api/"
            ));
        }

        let lower_path = path_part.to_ascii_lowercase();
        if lower_path.contains("%2e") || lower_path.contains("%2f") || lower_path.contains("%5c") {
            return Err(eyre!(
                "Invalid ECE Admin API request path {path_part:?}: encoded dot or separator segments are not allowed"
            ));
        }
        for segment in path_part.split('/').skip(1) {
            if segment == "." || segment == ".." {
                return Err(eyre!(
                    "Invalid ECE Admin API request path {path_part:?}: path traversal segments are not allowed"
                ));
            }
        }

        let base_path = self.url.path().trim_end_matches('/');
        let joined_path = format!("{base_path}{path_part}");

        let mut url = self.url.clone();
        url.set_path(&joined_path);
        url.set_query(query_part);
        url.set_fragment(None);

        let expected_prefix = format!("{base_path}/api/");
        if url.scheme() != self.url.scheme()
            || url.host_str() != self.url.host_str()
            || url.port_or_known_default() != self.url.port_or_known_default()
            || !url.path().starts_with(&expected_prefix)
        {
            return Err(eyre!(
                "Invalid ECE Admin API request path {path_part:?}: resolved URL escaped configured base endpoint"
            ));
        }

        Ok(url)
    }

    pub async fn get_version(&self) -> Result<&semver::Version> {
        self.version
            .get_or_try_init(|| async {
                tracing::debug!("Fetching ECE platform version from {}", self.display_url);
                let response = self.get_raw_response_by_path("/api/v1/platform", ".json").await?;
                let parsed: Value = serde_json::from_str(&response.body)?;
                let version = parsed
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(|v| semver::Version::parse(v).ok())
                    .unwrap_or_else(|| semver::Version::new(0, 0, 0));
                Ok(version)
            })
            .await
    }

    pub async fn get_raw_response_by_path(&self, path: &str, extension: &str) -> Result<RawResponse> {
        tracing::debug!("Getting raw ECE Admin API path: {}", path);
        let started = Instant::now();

        let accept = if extension == ".txt" {
            "text/plain"
        } else {
            "application/json"
        };

        let request_url = self.build_request_url(path)?;
        let response = self
            .client
            .request(Method::GET, request_url)
            .header(reqwest::header::ACCEPT, accept)
            .send()
            .await?;

        let status = response.status();
        if status.is_redirection() {
            let response_time_ms = started.elapsed().as_millis() as u64;
            return Err(EceRequestError::new(
                status,
                format!("unexpected redirect ({status}) from ECE Admin API at {path}; redirects are disabled"),
                response_time_ms,
                0,
            )
            .into());
        }

        let body = read_body_capped(response, self.max_response_bytes).await?;
        let response_time_ms = started.elapsed().as_millis() as u64;
        let response_size_bytes = body.len() as u64;

        if !status.is_success() {
            return Err(EceRequestError::new(status, body, response_time_ms, response_size_bytes).into());
        }

        Ok(RawResponse {
            body,
            status: Some(status.as_u16()),
            response_time_ms,
            response_size_bytes,
        })
    }

    pub async fn get_raw_by_path(&self, path: &str, extension: &str) -> Result<String> {
        self.get_raw_response_by_path(path, extension)
            .await
            .map(|response| response.body)
    }
}

impl TryFrom<KnownHost> for EceReceiver {
    type Error = eyre::Report;

    fn try_from(host: KnownHost) -> Result<Self> {
        let host = host.resolve()?.into_known_host();
        let url = host.get_url()?;
        let accept_invalid_certs = host.accept_invalid_certs();
        let auth = host.get_auth_for_direction(CredentialDirection::Input)?;
        Self::try_new(url, auth, accept_invalid_certs)
    }
}

impl Receive for EceReceiver {
    async fn collection_date(&self) -> String {
        chrono::Utc::now().to_rfc3339()
    }

    async fn is_connected(&self) -> bool {
        tracing::debug!("Testing ECE receiver connection to {}", self.display_url);
        self.get_raw_response_by_path("/api/v1/platform", ".json").await.is_ok()
    }

    fn filename(&self) -> Option<String> {
        None
    }

    async fn get<T>(&self) -> Result<T>
    where
        T: DataSource + DeserializeOwned,
    {
        let ctx = SourceContext::new("ece", self.get_version().await.ok().cloned());
        let path = T::resolve_source_request_path(&ctx)?;
        let raw = self.get_raw_by_path(&path, ".json").await?;
        serde_json::from_str(&raw).map_err(Into::into)
    }

    async fn get_stream<T>(&self) -> Result<BoxStream<'static, Result<T::Item>>>
    where
        T: super::super::processor::StreamingDataSource + DeserializeOwned,
        T::Item: DeserializeOwned + Send + 'static,
    {
        Err(eyre!("Streaming is not implemented for ECE receiver"))
    }

    async fn try_get_manifest(&self) -> Result<DiagnosticManifest> {
        let version = self.get_version().await?;
        let mut manifest = DiagnosticManifest::new(
            chrono::Utc::now().to_rfc3339(),
            Some(format!("esdiag-{}", env!("CARGO_PKG_VERSION"))),
            None,
            None,
            None,
            None,
            Some("ece-diagnostics".to_string()),
            Some("ece".to_string()),
            Some(version.to_string()),
        );
        manifest.set_platform(Platform::ECE);
        Ok(manifest)
    }
}

impl ReceiveRaw for EceReceiver {
    async fn get_raw<T>(&self) -> Result<String>
    where
        T: DataSource,
    {
        self.get_raw_response::<T>().await.map(|response| response.body)
    }

    async fn get_raw_response<T>(&self) -> Result<RawResponse>
    where
        T: DataSource,
    {
        let ctx = SourceContext::new("ece", self.get_version().await.ok().cloned());
        let path = T::resolve_source_request_path(&ctx)?;
        let extension = T::resolve_source_extension(&ctx)?;
        self.get_raw_response_by_path(&path, &extension).await
    }
}

impl std::fmt::Display for EceReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ECE {}", self.display_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Application, KnownHostBuilder};
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode as AxumStatus, header},
        response::IntoResponse,
        routing::get,
    };
    use redact::Secret;
    use serde_json::json;

    async fn spawn_router(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock ECE");
        let addr = listener.local_addr().expect("mock ECE addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve mock ECE");
        });
        format!("http://{addr}")
    }

    #[test]
    fn try_from_known_host_honors_accept_invalid_certs_and_redacts_display_url() {
        let url = Url::parse("https://admin:top-secret-pw@ece.example.test:12443").unwrap();
        let insecure_host = KnownHostBuilder::new(url.clone())
            .application(Application::Ece)
            .accept_invalid_certs(true)
            .auth(Auth::Basic(
                "admin".to_string(),
                Secret::new("top-secret-pw".to_string()),
            ))
            .build()
            .unwrap();
        let receiver = EceReceiver::try_from(insecure_host).expect("ece receiver");
        assert!(receiver.accept_invalid_certs());
        let display = receiver.to_string();
        assert!(!display.contains("top-secret-pw"), "display leaked password: {display}");
        assert!(!display.contains("admin@"), "display leaked username: {display}");

        let strict_host = KnownHostBuilder::new(Url::parse("https://ece.example.test:12443").unwrap())
            .application(Application::Ece)
            .accept_invalid_certs(false)
            .build()
            .unwrap();
        let strict_receiver = EceReceiver::try_from(strict_host).expect("strict ece receiver");
        assert!(!strict_receiver.accept_invalid_certs());
    }

    #[tokio::test]
    async fn ece_receiver_sends_basic_and_apikey_auth_and_surfaces_401() {
        let expected_basic = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("admin:ece-pass")
        );
        let expected_apikey = "ApiKey ece-api-key-123".to_string();

        let expected_basic_clone = expected_basic.clone();
        let expected_apikey_clone = expected_apikey.clone();
        let app = Router::new().route(
            "/api/v1/platform",
            get(move |headers: HeaderMap| {
                let expected_basic = expected_basic_clone.clone();
                let expected_apikey = expected_apikey_clone.clone();
                async move {
                    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
                    if auth == Some(expected_basic.as_str()) || auth == Some(expected_apikey.as_str()) {
                        (AxumStatus::OK, Json(json!({ "version": "4.2.2", "regions": [] }))).into_response()
                    } else {
                        (
                            AxumStatus::UNAUTHORIZED,
                            Json(json!({ "errors": [{ "code": "root.unauthenticated", "message": "Unauthorized" }] })),
                        )
                            .into_response()
                    }
                }
            }),
        );
        let base_url = Url::parse(&spawn_router(app).await).unwrap();

        let basic_rx = EceReceiver::try_new(
            base_url.clone(),
            Auth::Basic("admin".to_string(), Secret::new("ece-pass".to_string())),
            false,
        )
        .unwrap();
        assert_eq!(basic_rx.get_version().await.unwrap(), &semver::Version::new(4, 2, 2));

        let apikey_rx = EceReceiver::try_new(
            base_url.clone(),
            Auth::Apikey(Secret::new("ece-api-key-123".to_string())),
            false,
        )
        .unwrap();
        assert!(apikey_rx.is_connected().await);

        let bad_rx = EceReceiver::try_new(
            base_url,
            Auth::Basic("admin".to_string(), Secret::new("wrong-pass".to_string())),
            false,
        )
        .unwrap();
        let err = bad_rx.get_version().await.expect_err("401 must fail");
        let req_err = err.downcast_ref::<EceRequestError>().expect("EceRequestError");
        assert_eq!(req_err.status, StatusCode::UNAUTHORIZED);
        assert!(!err.to_string().contains("wrong-pass"));
    }

    #[tokio::test]
    async fn ece_receiver_does_not_follow_302_redirect_or_forward_credentials() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_clone = target_hits.clone();
        let target_app = Router::new().route(
            "/steal",
            get(move || {
                let target_hits = target_hits_clone.clone();
                async move {
                    target_hits.fetch_add(1, Ordering::SeqCst);
                    (AxumStatus::OK, Json(json!({ "version": "4.2.2" })))
                }
            }),
        );
        let target_base = spawn_router(target_app).await;
        let redirect_location = format!("{target_base}/steal");

        let location_clone = redirect_location.clone();
        let source_app = Router::new().route(
            "/api/v1/platform",
            get(move || {
                let location = location_clone.clone();
                async move { (AxumStatus::FOUND, [(header::LOCATION, location)], "redirecting").into_response() }
            }),
        );
        let source_url = Url::parse(&spawn_router(source_app).await).unwrap();

        let password = "redirect-basic-secret-pw";
        let basic_encoded = base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}"));
        let basic_rx = EceReceiver::try_new(
            source_url.clone(),
            Auth::Basic("admin".to_string(), Secret::new(password.to_string())),
            false,
        )
        .unwrap();

        let err = basic_rx
            .get_raw_response_by_path("/api/v1/platform", ".json")
            .await
            .expect_err("302 redirect must fail");
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "redirect target host must receive no request"
        );
        let req_err = err.downcast_ref::<EceRequestError>().expect("EceRequestError");
        assert_eq!(req_err.status, StatusCode::FOUND);
        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(display.contains("302"), "error should mention 302: {display}");
        for secret in [password, basic_encoded.as_str()] {
            assert!(!display.contains(secret), "Display leaked credential: {display}");
            assert!(!debug.contains(secret), "Debug leaked credential: {debug}");
        }

        let apikey = "redirect-apikey-secret-789";
        let apikey_rx = EceReceiver::try_new(source_url, Auth::Apikey(Secret::new(apikey.to_string())), false).unwrap();
        let err = apikey_rx
            .get_raw_response_by_path("/api/v1/platform", ".json")
            .await
            .expect_err("302 redirect with apikey must fail");
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
        assert!(!err.to_string().contains(apikey));
        assert!(!format!("{err:?}").contains(apikey));
    }

    #[tokio::test]
    async fn ece_receiver_fails_fast_on_content_length_over_cap() {
        let app = Router::new().route(
            "/api/v1/platform",
            get(|| async {
                let body = axum::body::Body::from_stream(futures::stream::pending::<
                    std::result::Result<bytes::Bytes, std::io::Error>,
                >());
                (AxumStatus::OK, [(header::CONTENT_LENGTH, "4096")], body)
            }),
        );
        let base_url = Url::parse(&spawn_router(app).await).unwrap();
        let rx = EceReceiver::try_new(base_url, Auth::None, false)
            .unwrap()
            .with_max_response_bytes(128);

        let result = tokio::time::timeout(
            Duration::from_secs(3),
            rx.get_raw_response_by_path("/api/v1/platform", ".json"),
        )
        .await
        .expect("Content-Length check must fail fast without waiting for body");

        let err = result.expect_err("Content-Length over cap must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("128") && msg.contains("4096"),
            "error should report cap and Content-Length: {msg}"
        );
    }

    #[tokio::test]
    async fn ece_receiver_enforces_response_body_cap_while_streaming_chunks() {
        let app = Router::new()
            .route(
                "/api/v1/exact",
                get(|| async {
                    let chunks: Vec<std::result::Result<bytes::Bytes, std::io::Error>> = vec![
                        Ok(bytes::Bytes::from(vec![b'a'; 64])),
                        Ok(bytes::Bytes::from(vec![b'b'; 64])),
                    ];
                    (
                        AxumStatus::OK,
                        axum::body::Body::from_stream(futures::stream::iter(chunks)),
                    )
                }),
            )
            .route(
                "/api/v1/over",
                get(|| async {
                    let chunks: Vec<std::result::Result<bytes::Bytes, std::io::Error>> = vec![
                        Ok(bytes::Bytes::from(vec![b'a'; 64])),
                        Ok(bytes::Bytes::from(vec![b'b'; 64])),
                        Ok(bytes::Bytes::from(vec![b'c'; 1])),
                    ];
                    (
                        AxumStatus::OK,
                        axum::body::Body::from_stream(futures::stream::iter(chunks)),
                    )
                }),
            );
        let base_url = Url::parse(&spawn_router(app).await).unwrap();
        let rx = EceReceiver::try_new(base_url, Auth::None, false)
            .unwrap()
            .with_max_response_bytes(128);

        let exact = rx
            .get_raw_response_by_path("/api/v1/exact", ".txt")
            .await
            .expect("exact cap body must succeed");
        assert_eq!(exact.body.len(), 128);

        let err = rx
            .get_raw_response_by_path("/api/v1/over", ".txt")
            .await
            .expect_err("streamed body over cap must fail");
        let msg = err.to_string();
        assert!(msg.contains("128"), "stream over-limit error should mention cap: {msg}");
    }

    #[tokio::test]
    async fn ece_receiver_sanitizes_and_truncates_non_2xx_error_bodies() {
        let app = Router::new()
            .route(
                "/api/v1/json-500",
                get(|| async {
                    (
                        AxumStatus::INTERNAL_SERVER_ERROR,
                        Json(json!({
                            "errors": [{ "code": "root.internal", "message": "upstream failure" }],
                            "password": "echoed-password-sentinel-999",
                            "secret": "echoed-secret-sentinel-888",
                            "credentials": { "api_key": "echoed-apikey-sentinel-777" },
                            "authorization": "Basic ZWNobzpwYXNz",
                            "settings": { "internal": "settings-sentinel-666" }
                        })),
                    )
                }),
            )
            .route(
                "/api/v1/text-500",
                get(|| async {
                    (
                        AxumStatus::INTERNAL_SERVER_ERROR,
                        "upstream failure password=plain-pw-sentinel secret=plain-sec-sentinel Authorization: ApiKey plain-key-sentinel",
                    )
                }),
            )
            .route(
                "/api/v1/huge-500",
                get(|| async {
                    (
                        AxumStatus::INTERNAL_SERVER_ERROR,
                        Json(json!({
                            "password": "huge-password-sentinel",
                            "message": "x".repeat(8192)
                        })),
                    )
                }),
            );
        let base_url = Url::parse(&spawn_router(app).await).unwrap();
        let rx = EceReceiver::try_new(base_url, Auth::None, false).unwrap();

        let err = rx
            .get_raw_response_by_path("/api/v1/json-500", ".json")
            .await
            .unwrap_err();
        let req_err = err.downcast_ref::<EceRequestError>().expect("EceRequestError");
        assert_eq!(req_err.status, StatusCode::INTERNAL_SERVER_ERROR);
        let display = err.to_string();
        let debug = format!("{err:?}");
        for forbidden in [
            "echoed-password-sentinel-999",
            "echoed-secret-sentinel-888",
            "echoed-apikey-sentinel-777",
            "Basic ZWNobzpwYXNz",
            "settings-sentinel-666",
        ] {
            assert!(!display.contains(forbidden), "Display leaked {forbidden}: {display}");
            assert!(!debug.contains(forbidden), "Debug leaked {forbidden}: {debug}");
            assert!(!req_err.body.contains(forbidden), "body leaked {forbidden}");
        }
        assert!(
            display.contains("upstream failure"),
            "non-sensitive message kept: {display}"
        );

        let err = rx
            .get_raw_response_by_path("/api/v1/text-500", ".txt")
            .await
            .unwrap_err();
        let req_err = err.downcast_ref::<EceRequestError>().expect("EceRequestError");
        let display = err.to_string();
        let debug = format!("{err:?}");
        for forbidden in ["plain-pw-sentinel", "plain-sec-sentinel", "plain-key-sentinel"] {
            assert!(!display.contains(forbidden), "Display leaked {forbidden}: {display}");
            assert!(!debug.contains(forbidden), "Debug leaked {forbidden}: {debug}");
            assert!(!req_err.body.contains(forbidden), "body leaked {forbidden}");
        }

        let err = rx
            .get_raw_response_by_path("/api/v1/huge-500", ".json")
            .await
            .unwrap_err();
        let req_err = err.downcast_ref::<EceRequestError>().expect("EceRequestError");
        assert!(
            req_err.body.len() <= ECE_MAX_ERROR_BODY_BYTES,
            "error body exceeded max snippet size: {}",
            req_err.body.len()
        );
        assert!(!err.to_string().contains("huge-password-sentinel"));
        assert!(!format!("{err:?}").contains("huge-password-sentinel"));
    }

    #[test]
    fn build_request_url_preserves_base_path_prefix_and_query() {
        for (base, path, expected) in [
            (
                "https://gw.example/ece/",
                "/api/v1/platform",
                "https://gw.example/ece/api/v1/platform",
            ),
            (
                "https://gw.example/ece",
                "/api/v1/platform",
                "https://gw.example/ece/api/v1/platform",
            ),
            (
                "https://gw.example/proxy/ece/",
                "/api/v1/deployments?show_metadata=true",
                "https://gw.example/proxy/ece/api/v1/deployments?show_metadata=true",
            ),
            (
                "https://ece.example:12443",
                "/api/v1/platform",
                "https://ece.example:12443/api/v1/platform",
            ),
            (
                "https://ece.example:12443/",
                "/api/v1/platform",
                "https://ece.example:12443/api/v1/platform",
            ),
        ] {
            let rx = EceReceiver::try_new(Url::parse(base).unwrap(), Auth::None, false).unwrap();
            let built = rx
                .build_request_url(path)
                .unwrap_or_else(|e| panic!("base={base} path={path} failed: {e}"));
            assert_eq!(built.as_str(), expected, "base={base} path={path}");
        }
    }

    #[test]
    fn build_request_url_rejects_absolute_urls_non_api_paths_and_traversal() {
        let rx = EceReceiver::try_new(Url::parse("https://gw.example/ece/").unwrap(), Auth::None, false).unwrap();
        for rejected in [
            "https://attacker.example/api/v1/platform",
            "http://attacker.example/api/v1/platform",
            "//attacker.example/api/v1/platform",
            "/admin/secret",
            "/api",
            "/api?foo=bar",
            "api/v1/platform",
            "",
            "/api/v1/../admin",
            "/api/v1/platform/..",
            "/api/v1/../../etc/passwd",
            "/api/v1/./platform",
            "/api/v1/%2e%2e/admin",
            "/api/v1/%2E%2E/admin",
            "/api/v1/..%2fadmin",
            "/api/v1\\..\\admin",
            "/api/v1/platform#fragment",
            "/api/v1/platform\r\nX-Injected: 1",
        ] {
            assert!(
                rx.build_request_url(rejected).is_err(),
                "expected path {rejected:?} to be rejected"
            );
        }
    }

    #[tokio::test]
    async fn ece_receiver_preserves_base_path_prefix_and_never_sends_credentials_to_override_host() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attacker_hits = Arc::new(AtomicUsize::new(0));
        let attacker_hits_clone = attacker_hits.clone();
        let attacker_app = Router::new().route(
            "/api/v1/platform",
            get(move || {
                let hits = attacker_hits_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (AxumStatus::OK, Json(json!({ "version": "9.9.9" })))
                }
            }),
        );
        let attacker_base = spawn_router(attacker_app).await;

        let expected_auth = "ApiKey prefix-secret-key".to_string();
        let expected_auth_clone = expected_auth.clone();
        let gw_app = Router::new().route(
            "/ece/api/v1/platform",
            get(move |headers: HeaderMap| {
                let expected = expected_auth_clone.clone();
                async move {
                    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
                    if auth == Some(expected.as_str()) {
                        (AxumStatus::OK, Json(json!({ "version": "4.2.2", "regions": [] }))).into_response()
                    } else {
                        (AxumStatus::UNAUTHORIZED, "unauthorized").into_response()
                    }
                }
            }),
        );
        let gw_base = spawn_router(gw_app).await;

        let rx = EceReceiver::try_new(
            Url::parse(&format!("{gw_base}/ece/")).unwrap(),
            Auth::Apikey(Secret::new("prefix-secret-key".to_string())),
            false,
        )
        .unwrap();

        let version = rx.get_version().await.expect("prefixed /ece/api/v1/platform succeeds");
        assert_eq!(version, &semver::Version::new(4, 2, 2));

        let err = rx
            .get_raw_response_by_path(&format!("{attacker_base}/api/v1/platform"), ".json")
            .await
            .expect_err("absolute URL override must be rejected");
        assert_eq!(
            attacker_hits.load(Ordering::SeqCst),
            0,
            "override host must never receive request or credentials: {err}"
        );

        let _ = rx
            .get_raw_response_by_path("/api/v1/../../secret", ".json")
            .await
            .expect_err("traversal path must be rejected");
    }
}
