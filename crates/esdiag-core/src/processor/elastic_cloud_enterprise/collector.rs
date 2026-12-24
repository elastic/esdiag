// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! Live ECE Admin API v1 bundle collector (`Collector::Ece`).
//!
//! Writes a bundle directory or ZIP archive with a `manifest.json` (`runner:
//! "ece"`, `diagType: "ece-diagnostics"`, `product: "ece"`) that
//! `ElasticCloudEnterpriseDiagnostic` detects and processes. All collected JSON
//! responses are stripped of `settings`, `external_links`, and secret/credential
//! keys before being written to disk.

use crate::{
    exporter::ArchiveExporter,
    processor::{
        Manifest, RequestedApi,
        api::{ApiResolver, CollectConcurrencyPolicy, DiagnosticType, source_weight},
        collector::{ApiCollectOutcome, CollectOptions, CollectionResult, default_collect_archive_name},
    },
    receiver::{EceRequestError, Receiver, sanitize_ece_error_body},
};
use eyre::{Result, WrapErr, eyre};
use futures::stream::{self, StreamExt};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

pub struct EceCollector {
    receiver: Receiver,
    exporter: ArchiveExporter,
    options: CollectOptions,
}

impl EceCollector {
    pub async fn new(receiver: Receiver, exporter: ArchiveExporter, options: CollectOptions) -> Result<Self> {
        let timestamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let collection_name = options
            .identifiers
            .filename
            .as_ref()
            .and_then(|name| std::path::Path::new(name).file_stem())
            .map(|stem| stem.to_string_lossy().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| default_collect_archive_name(options.application, &timestamp));
        Ok(Self {
            receiver,
            exporter: exporter.with_archive_name(&collection_name)?,
            options,
        })
    }

    pub async fn collect(&self) -> Result<CollectionResult> {
        let collect_result: Result<CollectionResult> = async {
            let collection_date = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let diag_type = DiagnosticType::from_str(&self.options.r#type)?;
            let apis =
                ApiResolver::resolve_ece(&diag_type, self.options.include.as_ref(), self.options.exclude.as_ref())?;

            tracing::debug!("Resolved ECE APIs for collection: {:?}", apis);
            // Probe /api/v1/platform first so authentication (401) or TLS errors fail fast.
            self.probe_with_retry().await?;

            let mut result = CollectionResult {
                path: self.exporter.to_string(),
                success: 0,
                total: apis.len() + 1,
                duration_ms: 0,
            };

            let policy = CollectConcurrencyPolicy::from_env();
            let mut heavy_apis = Vec::new();
            let mut light_apis = Vec::new();

            for api in apis {
                if policy.is_sequential(source_weight("ece", &api)) {
                    heavy_apis.push(api);
                } else {
                    light_apis.push(api);
                }
            }

            let mut light_stream = stream::iter(light_apis)
                .map(|api| async move { self.save_api_with_retry(&api).await })
                .buffer_unordered(policy.concurrent_pool);

            let mut requested_apis = BTreeMap::new();
            let mut fatal_failure: Option<eyre::Report> = None;
            while let Some(res) = light_stream.next().await {
                match res {
                    Ok(outcome) => {
                        result.success += outcome.saved;
                        if let Some((name, requested_api)) = outcome.requested_api {
                            requested_apis.insert(name, requested_api);
                        }
                    }
                    Err(err) => {
                        if fatal_failure.is_none() {
                            fatal_failure = Some(err);
                        }
                    }
                }
            }
            if let Some(err) = fatal_failure {
                return Err(err);
            }

            for api in heavy_apis {
                let outcome = self.save_api_with_retry(&api).await?;
                result.success += outcome.saved;
                if let Some((name, requested_api)) = outcome.requested_api {
                    requested_apis.insert(name, requested_api);
                }
            }

            let failed_apis: Vec<&str> = requested_apis
                .iter()
                .filter(|(_, api)| !api.status.is_some_and(|status| (200..300).contains(&status)))
                .map(|(name, _)| name.as_str())
                .collect();
            if !failed_apis.is_empty() {
                tracing::warn!(
                    "ECE collection is incomplete; these APIs failed and were not saved: {}",
                    failed_apis.join(", ")
                );
            }
            if result.success == 0 {
                return Err(eyre!(
                    "ECE collection saved no API responses ({} failed: {})",
                    failed_apis.len(),
                    failed_apis.join(", ")
                ));
            }

            result.success += self.save_manifest(&collection_date, &requested_apis).await?;

            Ok(result)
        }
        .await;

        let finalize_result = self.exporter.finalize();

        match (collect_result, finalize_result) {
            (Ok(result), Ok(())) => Ok(result),
            (Err(err), Ok(())) => Err(err),
            (Ok(_), Err(finalize_err)) => Err(finalize_err),
            (Err(err), Err(finalize_err)) => Err(err).wrap_err(format!("Failed to finalize archive: {}", finalize_err)),
        }
    }

    /// Probe `/api/v1/platform` with the same transient-error policy as the data APIs.
    /// Authentication and redirect failures still abort immediately.
    async fn probe_with_retry(&self) -> Result<()> {
        let max_attempts = 5;
        let mut delay = Duration::from_secs(2);
        for attempt in 1..=max_attempts {
            match self.receiver.source_context().await {
                Ok(_) => return Ok(()),
                Err(e) if attempt < max_attempts && !is_fatal_ece_error(&e) && should_retry_ece_error(&e) => {
                    tracing::warn!(
                        "ECE version probe attempt {} failed: {}. Retrying in {:?}...",
                        attempt,
                        sanitize_ece_error_body(&e.to_string()),
                        delay
                    );
                    tokio::time::sleep(delay).await;
                    delay = std::cmp::min(delay * 2, Duration::from_secs(60));
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!("probe loop always returns")
    }

    async fn save_api_with_retry(&self, api: &str) -> Result<ApiCollectOutcome> {
        let max_duration = Duration::from_secs(300);
        let start_time = std::time::Instant::now();
        let mut attempt = 1;
        let mut delay = Duration::from_secs(2);
        let mut retries = 0;
        let mut retried_response_time_ms = 0;
        let mut retried_response_size_bytes = 0;

        loop {
            let attempt_started = std::time::Instant::now();
            match self.save_api(api).await {
                Ok(mut success) => {
                    if let Some((_, requested_api)) = success.requested_api.as_mut() {
                        requested_api.retries = retries;
                        requested_api.response_time_ms += retried_response_time_ms;
                        requested_api.response_size_bytes += retried_response_size_bytes;
                    }
                    return Ok(success);
                }
                Err(e) => {
                    if is_fatal_ece_error(&e) {
                        return Err(e);
                    }
                    let (status, response_time_ms, response_size_bytes) = request_metrics(&e);
                    let response_time_ms = if response_time_ms == 0 {
                        attempt_started.elapsed().as_millis() as u64
                    } else {
                        response_time_ms
                    };
                    retried_response_time_ms += response_time_ms;
                    retried_response_size_bytes += response_size_bytes;
                    let safe_err = sanitize_ece_error_body(&e.to_string());
                    if !should_retry_ece_error(&e) {
                        tracing::warn!("Skipping non-retriable failure for {}: {}", api, safe_err);
                        return Ok(ApiCollectOutcome::failed(
                            api,
                            status,
                            retries,
                            retried_response_time_ms,
                            retried_response_size_bytes,
                        ));
                    }
                    if start_time.elapsed() > max_duration {
                        tracing::error!(
                            "Failed to save {} after {} attempts (5 min timeout): {}",
                            api,
                            attempt,
                            safe_err
                        );
                        return Ok(ApiCollectOutcome::failed(
                            api,
                            status,
                            retries,
                            retried_response_time_ms,
                            retried_response_size_bytes,
                        ));
                    }
                    tracing::warn!(
                        "Attempt {} failed for {}: {}. Retrying in {:?}...",
                        attempt,
                        api,
                        safe_err,
                        delay
                    );
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                    retries += 1;
                    delay = std::cmp::min(delay * 2, Duration::from_secs(60));
                }
            }
        }
    }

    async fn save_api(&self, api: &str) -> Result<ApiCollectOutcome> {
        let response = self.save_raw(api).await?;

        match response {
            Some((requested_api, saved)) => Ok(ApiCollectOutcome::success(api, requested_api, 0, saved)),
            None => Ok(ApiCollectOutcome::skipped()),
        }
    }

    async fn save_raw(&self, name: &str) -> Result<Option<(RequestedApi, usize)>> {
        let source_conf = match crate::processor::diagnostic::data_source::get_source("ece", name, &[]) {
            Ok((_, conf)) => conf,
            Err(e) => {
                tracing::debug!("Skipping {} collection: {}", name, e);
                return Ok(None);
            }
        };

        let version = match &self.receiver {
            Receiver::Ece(r) => r.get_version().await?,
            _ => return Err(eyre!("EceCollector requires an ECE receiver")),
        };

        let path = match source_conf.get_url(version) {
            Ok(p) => p,
            Err(e) => {
                tracing::debug!("Skipping {} collection on version {}: {}", name, version, e);
                return Ok(None);
            }
        };

        let extension = source_conf.extension.as_deref().unwrap_or(".json");
        let response = self.receiver.get_raw_response_by_path(&path, extension).await?;

        let body = if extension == ".json" {
            sanitize_ece_payload(&response.body)?
        } else {
            response.body
        };

        let file_path = PathBuf::from(source_conf.get_file_path(name));
        let filename = format!("{}", file_path.display());

        let requested_api = RequestedApi {
            status: response.status,
            retries: 0,
            response_time_ms: response.response_time_ms,
            response_size_bytes: body.len() as u64,
        };

        match self.exporter.save(file_path, body).await {
            Ok(()) => {
                tracing::info!("Saved {filename}");
                Ok(Some((requested_api, 1)))
            }
            Err(e) => {
                let safe_err = sanitize_ece_error_body(&e.to_string());
                tracing::error!("Failed to save {filename}: {safe_err}");
                let requested_api = RequestedApi {
                    status: None,
                    response_size_bytes: 0,
                    ..requested_api
                };
                Ok(Some((requested_api, 0)))
            }
        }
    }

    async fn save_manifest(
        &self,
        collection_date: &str,
        requested_apis: &BTreeMap<String, RequestedApi>,
    ) -> Result<usize> {
        let manifest = json!({
            "diagType": "ece-diagnostics",
            "diagVersion": format!("esdiag-{}", env!("CARGO_PKG_VERSION")),
            "product": "ece",
            "runner": "ece",
            "collectionDate": collection_date,
            "requested_apis": requested_apis,
        });

        let path = PathBuf::from(Manifest::FILENAME);
        let filename = format!("{}", path.display());
        let content = serde_json::to_string_pretty(&manifest)?;
        self.exporter.save(path, content).await?;
        tracing::info!("Saved {filename}");
        Ok(1)
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower == "settings"
        || lower == "external_links"
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("credential")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("authorization")
        || lower.contains("token")
}

pub(crate) fn strip_sensitive_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            // `{"key": "registry_password", "value": "..."}` pairs hide the sensitive name in a value.
            if map.get("key").and_then(Value::as_str).is_some_and(is_sensitive_key) {
                map.remove("value");
            }
            map.retain(|key, _| !is_sensitive_key(key));
            for child in map.values_mut() {
                strip_sensitive_fields(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_sensitive_fields(item);
            }
        }
        _ => {}
    }
}

/// Remove `settings`, `external_links`, and secret/credential fields from an
/// ECE Admin API JSON payload before writing it to a diagnostic bundle.
pub(crate) fn sanitize_ece_payload(body: &str) -> Result<String> {
    let mut parsed: Value = serde_json::from_str(body)?;
    strip_sensitive_fields(&mut parsed);
    Ok(serde_json::to_string_pretty(&parsed)?)
}

fn is_fatal_ece_error(error: &eyre::Report) -> bool {
    error
        .downcast_ref::<EceRequestError>()
        .is_some_and(|err| err.status == StatusCode::UNAUTHORIZED || err.status.is_redirection())
}

fn request_metrics(error: &eyre::Report) -> (Option<u16>, u64, u64) {
    if let Some(request_error) = error.downcast_ref::<EceRequestError>() {
        return (
            Some(request_error.status.as_u16()),
            request_error.response_time_ms,
            request_error.response_size_bytes,
        );
    }
    (None, 0, 0)
}

fn should_retry_ece_error(error: &eyre::Report) -> bool {
    if let Some(request_error) = error.downcast_ref::<EceRequestError>() {
        return request_error.status.as_u16() == 408
            || request_error.status.as_u16() == 429
            || request_error.status.is_server_error();
    }
    if let Some(request_error) = error.downcast_ref::<reqwest::Error>() {
        return request_error.is_connect()
            || request_error.is_timeout()
            || request_error.is_body()
            || request_error.is_request();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_ece_payload_drops_values_of_sensitive_key_value_pairs() {
        let raw = r#"{"metadata":[{"key":"registry_password","value":"hunter2"},{"key":"rack","value":"r1"}]}"#;
        let sanitized = sanitize_ece_payload(raw).expect("sanitize payload");
        assert!(!sanitized.contains("hunter2"));
        assert!(sanitized.contains("\"r1\""));
    }

    #[test]
    fn sanitize_ece_payload_strips_settings_external_links_and_secrets_recursively() {
        let raw = r#"{
            "version": "4.2.2",
            "platform_secret": "s1",
            "zones": [{
                "zone_id": "zone-1",
                "allocators": [{
                    "allocator_id": "198.51.100.11",
                    "settings": { "internal_secret": "s2" },
                    "external_links": [{ "url": "https://internal.example.test" }],
                    "secret_token": "s3",
                    "api_key": "s4",
                    "credentials": { "password": "s5" },
                    "authorization": "Basic abc",
                    "capacity": { "memory": { "total": 26000, "used": 13312 }, "storage": { "total": 142250 } }
                }]
            }]
        }"#;

        let sanitized = sanitize_ece_payload(raw).expect("sanitize payload");
        for forbidden in [
            "settings",
            "external_links",
            "platform_secret",
            "secret_token",
            "api_key",
            "credentials",
            "password",
            "authorization",
            "s1",
            "s2",
            "s3",
            "s4",
            "s5",
            "Basic abc",
        ] {
            assert!(
                !sanitized.contains(forbidden),
                "sanitized payload leaked {forbidden}: {sanitized}"
            );
        }

        let parsed: Value = serde_json::from_str(&sanitized).unwrap();
        assert_eq!(parsed["version"], "4.2.2");
        assert_eq!(parsed["zones"][0]["allocators"][0]["allocator_id"], "198.51.100.11");
        assert_eq!(
            parsed["zones"][0]["allocators"][0]["capacity"]["memory"]["total"],
            26000
        );
    }

    #[test]
    fn retry_policy_never_retries_auth_or_not_found_and_retries_transient_errors() {
        let unauthorized = eyre::Report::from(EceRequestError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized".to_string(),
            0,
            0,
        ));
        let forbidden = eyre::Report::from(EceRequestError::new(
            StatusCode::FORBIDDEN,
            "forbidden".to_string(),
            0,
            0,
        ));
        let not_found = eyre::Report::from(EceRequestError::new(
            StatusCode::NOT_FOUND,
            "not found".to_string(),
            0,
            0,
        ));
        let rate_limited = eyre::Report::from(EceRequestError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit".to_string(),
            0,
            0,
        ));
        let server_error = eyre::Report::from(EceRequestError::new(
            StatusCode::BAD_GATEWAY,
            "bad gateway".to_string(),
            0,
            0,
        ));

        let redirect = eyre::Report::from(EceRequestError::new(
            StatusCode::FOUND,
            "unexpected redirect".to_string(),
            0,
            0,
        ));

        assert!(is_fatal_ece_error(&unauthorized));
        assert!(is_fatal_ece_error(&redirect));
        assert!(!is_fatal_ece_error(&forbidden));
        assert!(!should_retry_ece_error(&unauthorized));
        assert!(!should_retry_ece_error(&redirect));
        assert!(!should_retry_ece_error(&forbidden));
        assert!(!should_retry_ece_error(&not_found));
        assert!(should_retry_ece_error(&rate_limited));
        assert!(should_retry_ece_error(&server_error));
    }

    #[derive(Clone, Default)]
    struct LogCapture {
        messages: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    struct LogVisitor {
        buf: String,
    }

    impl tracing::field::Visit for LogVisitor {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if !self.buf.is_empty() {
                self.buf.push(' ');
            }
            self.buf.push_str(&format!("{}={:?}", field.name(), value));
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if !self.buf.is_empty() {
                self.buf.push(' ');
            }
            self.buf.push_str(&format!("{}={}", field.name(), value));
        }
    }

    impl tracing::Subscriber for LogCapture {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = LogVisitor { buf: String::new() };
            event.record(&mut visitor);
            self.messages.lock().unwrap().push(visitor.buf);
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[tokio::test]
    async fn ece_collector_treats_3xx_redirect_as_fatal_collection_error() {
        use crate::{
            data::{Application, Auth},
            processor::Identifiers,
            receiver::EceReceiver,
        };
        use axum::{
            Json, Router,
            http::{StatusCode as AxumStatus, header},
            response::IntoResponse,
            routing::get,
        };
        use redact::Secret;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tracing::instrument::WithSubscriber;
        use url::Url;

        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_clone = target_hits.clone();
        let target_app = Router::new().route(
            "/steal",
            get(move || {
                let target_hits = target_hits_clone.clone();
                async move {
                    target_hits.fetch_add(1, Ordering::SeqCst);
                    (AxumStatus::OK, Json(json!({ "deployments": [] })))
                }
            }),
        );
        let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(target_listener, target_app).await.unwrap();
        });
        let redirect_target = format!("http://{target_addr}/steal");

        let source_app = Router::new()
            .route(
                "/api/v1/platform",
                get(|| async { (AxumStatus::OK, Json(json!({ "version": "4.2.2", "regions": [] }))) }),
            )
            .route(
                "/api/v1/deployments",
                get(move || {
                    let loc = redirect_target.clone();
                    async move { (AxumStatus::FOUND, [(header::LOCATION, loc)], "redirect").into_response() }
                }),
            );
        let source_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_addr = source_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(source_listener, source_app).await.unwrap();
        });

        let secret_pw = "collector-redirect-secret-pw";
        let receiver = EceReceiver::try_new(
            Url::parse(&format!("http://{source_addr}")).unwrap(),
            Auth::Basic("admin".to_string(), Secret::new(secret_pw.to_string())),
            false,
        )
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let exporter = ArchiveExporter::zip(tmp.path().to_path_buf()).unwrap();
        let collector = EceCollector::new(
            Receiver::Ece(receiver),
            exporter,
            CollectOptions {
                application: Application::Ece,
                r#type: "standard".to_string(),
                include: Some(vec!["deployments".to_string()]),
                exclude: None,
                identifiers: Identifiers::default(),
            },
        )
        .await
        .unwrap();

        let capture = LogCapture::default();
        let err = collector
            .collect()
            .with_subscriber(capture.clone())
            .await
            .err()
            .expect("302 on secondary ECE API must fail collection");

        assert_eq!(target_hits.load(Ordering::SeqCst), 0, "redirect target must not be hit");
        assert!(err.to_string().contains("302"), "error should report 302: {err}");
        assert!(!err.to_string().contains(secret_pw));
        assert!(!format!("{err:?}").contains(secret_pw));
        let logs = capture.messages.lock().unwrap().join("\n");
        assert!(!logs.contains(secret_pw), "logs leaked password: {logs}");
    }

    #[tokio::test]
    async fn ece_collector_logs_sanitized_500_error_without_echoed_secrets() {
        use crate::{
            data::{Application, Auth},
            processor::Identifiers,
            receiver::EceReceiver,
        };
        use axum::{Json, Router, http::StatusCode as AxumStatus, response::IntoResponse, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tracing::instrument::WithSubscriber;
        use url::Url;

        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_clone = attempts.clone();
        let app = Router::new()
            .route(
                "/api/v1/platform",
                get(|| async { (AxumStatus::OK, Json(json!({ "version": "4.2.2", "regions": [] }))) }),
            )
            .route(
                "/api/v1/deployments",
                get(move || {
                    let attempts = attempts_clone.clone();
                    async move {
                        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                AxumStatus::INTERNAL_SERVER_ERROR,
                                Json(json!({
                                    "errors": [{ "code": "internal", "message": "temporary upstream failure" }],
                                    "password": "collector-echoed-password-sentinel",
                                    "secret": "collector-echoed-secret-sentinel"
                                })),
                            )
                                .into_response()
                        } else {
                            (AxumStatus::OK, Json(json!({ "deployments": [] }))).into_response()
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let receiver = EceReceiver::try_new(Url::parse(&format!("http://{addr}")).unwrap(), Auth::None, false).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let exporter = ArchiveExporter::zip(tmp.path().to_path_buf()).unwrap();
        let collector = EceCollector::new(
            Receiver::Ece(receiver),
            exporter,
            CollectOptions {
                application: Application::Ece,
                r#type: "standard".to_string(),
                include: Some(vec!["deployments".to_string()]),
                exclude: None,
                identifiers: Identifiers::default(),
            },
        )
        .await
        .unwrap();

        let capture = LogCapture::default();
        let res = collector
            .collect()
            .with_subscriber(capture.clone())
            .await
            .expect("retry succeeds on second attempt");
        assert!(res.success >= 1);

        let logs = capture.messages.lock().unwrap().join("\n");
        assert!(
            logs.contains("500") && logs.contains("temporary upstream failure"),
            "expected sanitized 500 warning log, got: {logs}"
        );
        for forbidden in ["collector-echoed-password-sentinel", "collector-echoed-secret-sentinel"] {
            assert!(!logs.contains(forbidden), "collector log leaked {forbidden}: {logs}");
        }
    }
}
