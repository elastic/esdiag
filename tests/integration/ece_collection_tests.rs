// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use zip::ZipArchive;

const KEYSTORE_PW: &str = "ece-collect-test-keystore-pw";

const SENTINELS: [&str; 6] = [
    "platform-secret-sentinel",
    "allocator-settings-sentinel",
    "allocator-secret-sentinel",
    "external-link-sentinel",
    "runner-secret-sentinel",
    "deployment-secret-sentinel",
];

#[derive(Clone)]
struct EceMock {
    expected_auth: Arc<Mutex<Option<String>>>,
    fixture_dir: PathBuf,
    requests: Arc<Mutex<Vec<String>>>,
}

impl EceMock {
    fn new(fixture_name: &str, expected_auth: &str) -> Self {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/archives")
            .join(fixture_name);
        Self {
            expected_auth: Arc::new(Mutex::new(Some(expected_auth.to_string()))),
            fixture_dir,
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn set_expected_auth(&self, value: &str) {
        *self.expected_auth.lock().unwrap() = Some(value.to_string());
    }

    fn recorded_paths(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn unauthorized_response(&self, headers: &HeaderMap, path: &str) -> Option<Response> {
        self.requests.lock().unwrap().push(path.to_string());
        let expected = self.expected_auth.lock().unwrap().clone();
        let provided = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        if expected.as_deref() == provided {
            None
        } else {
            Some(
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "errors": [{ "code": "root.unauthenticated", "message": "Authentication required" }]
                    })),
                )
                    .into_response(),
            )
        }
    }

    fn serve_fixture(&self, headers: &HeaderMap, api_path: &str, rel_file: &str) -> Response {
        if let Some(resp) = self.unauthorized_response(headers, api_path) {
            return resp;
        }
        let body = fs::read_to_string(self.fixture_dir.join(rel_file))
            .unwrap_or_else(|e| panic!("read fixture {rel_file}: {e}"));
        let parsed: Value = serde_json::from_str(&body).expect("valid fixture json");
        (StatusCode::OK, Json(parsed)).into_response()
    }

    async fn serve(&self) -> (String, tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let app = Router::new()
            .route(
                "/api/v1/platform",
                get(|State(mock): State<EceMock>, headers: HeaderMap| async move {
                    mock.serve_fixture(&headers, "/api/v1/platform", "platform.json")
                }),
            )
            .route(
                "/api/v1/platform/infrastructure/allocators",
                get(|State(mock): State<EceMock>, headers: HeaderMap| async move {
                    mock.serve_fixture(
                        &headers,
                        "/api/v1/platform/infrastructure/allocators",
                        "platform_infrastructure_allocators.json",
                    )
                }),
            )
            .route(
                "/api/v1/platform/infrastructure/runners",
                get(|State(mock): State<EceMock>, headers: HeaderMap| async move {
                    mock.serve_fixture(
                        &headers,
                        "/api/v1/platform/infrastructure/runners",
                        "platform_infrastructure_runners.json",
                    )
                }),
            )
            .route(
                "/api/v1/deployments",
                get(|State(mock): State<EceMock>, headers: HeaderMap| async move {
                    mock.serve_fixture(&headers, "/api/v1/deployments", "deployments.json")
                }),
            )
            .route(
                "/api/v1/platform/configuration/instances",
                get(|State(mock): State<EceMock>, headers: HeaderMap| async move {
                    mock.serve_fixture(
                        &headers,
                        "/api/v1/platform/configuration/instances",
                        "platform/configuration/instances.json",
                    )
                }),
            )
            .with_state(self.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock ECE server");
        let addr = listener.local_addr().expect("mock ECE local addr");
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await
                .expect("serve mock ECE server");
        });
        (format!("http://{addr}"), shutdown_tx, handle)
    }
}

fn run_esdiag(args: &[&str], home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_esdiag"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("ESDIAG_KEYSTORE_PASSWORD", KEYSTORE_PW)
        .output()
        .expect("run esdiag")
}

fn assert_ok(output: &Output, label: &str) {
    assert!(
        output.status.success(),
        "{label} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn find_ece_zip(dir: &Path) -> PathBuf {
    fs::read_dir(dir)
        .expect("read collect dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("ece-api-diagnostics-") && name.ends_with(".zip"))
        })
        .unwrap_or_else(|| panic!("no ece-api-diagnostics-*.zip found in {}", dir.display()))
}

fn read_zip_entries(zip_path: &Path) -> std::collections::BTreeMap<String, String> {
    let file = fs::File::open(zip_path).expect("open zip");
    let mut archive = ZipArchive::new(file).expect("read zip");
    let mut entries = std::collections::BTreeMap::new();
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).expect("zip entry");
        if entry.is_dir() {
            continue;
        }
        let mut content = String::new();
        entry.read_to_string(&mut content).expect("read zip entry utf-8");
        entries.insert(entry.name().expect("zip entry name").into_owned(), content);
    }
    entries
}

fn read_stream(output: &Path, stream: &str) -> Vec<Value> {
    let path = output.join(format!("{stream}.ndjson"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {} failed: {e}", path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("parse {}: {e}", path.display())))
        .collect()
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ece_collect_and_process_round_trip_with_basic_auth_and_secret_scrubbing() {
    let password = "ece-basic-secret-password-999";
    let basic_encoded = base64_encode(format!("admin:{password}").as_bytes());
    let mock = EceMock::new("ece-diagnostics-synthetic", &format!("Basic {basic_encoded}"));
    let (base_url, shutdown_tx, server) = mock.serve().await;

    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let collect_dir = root.path().join("collected");
    let process_dir = root.path().join("processed");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&collect_dir).unwrap();
    fs::create_dir_all(&process_dir).unwrap();

    // Add Basic auth secret to keystore and register ECE host via CLI.
    let secret_out = run_esdiag(
        &[
            "keystore",
            "add",
            "mock-ece-basic",
            "--user",
            "admin",
            "--password",
            password,
        ],
        &home,
    );
    assert_ok(&secret_out, "keystore add");

    let host_out = run_esdiag(
        &[
            "host",
            "add",
            "mock-ece",
            &base_url,
            "--app",
            "ece",
            "--secret",
            "mock-ece-basic",
        ],
        &home,
    );
    assert_ok(&host_out, "host add ece");

    // Collect ECE diagnostic bundle.
    let collect_out = run_esdiag(
        &[
            "collect",
            "mock-ece",
            collect_dir.to_str().unwrap(),
            "--type",
            "standard",
            "--format",
            "json",
        ],
        &home,
    );
    assert_ok(&collect_out, "esdiag collect ece");

    let collect_stdout = String::from_utf8_lossy(&collect_out.stdout);
    let collect_stderr = String::from_utf8_lossy(&collect_out.stderr);
    for secret in [password, basic_encoded.as_str()] {
        assert!(!collect_stdout.contains(secret), "collect stdout leaked credential");
        assert!(!collect_stderr.contains(secret), "collect stderr leaked credential");
    }

    let zip_path = find_ece_zip(&collect_dir);
    let entries = read_zip_entries(&zip_path);
    for expected in [
        "manifest.json",
        "platform.json",
        "platform_infrastructure_allocators.json",
        "platform_infrastructure_runners.json",
        "deployments.json",
        "platform/configuration/instances.json",
    ] {
        assert!(
            entries.contains_key(expected),
            "collected ECE bundle missing {expected}; found {:?}",
            entries.keys().collect::<Vec<_>>()
        );
    }

    // Verify manifest.json carries runner "ece" and no credentials.
    let manifest: Value = serde_json::from_str(&entries["manifest.json"]).expect("manifest json");
    assert_eq!(manifest["runner"], "ece");
    assert_eq!(manifest["product"], "ece");
    assert_eq!(manifest["diagType"], "ece-diagnostics");
    assert!(manifest["collectionDate"].as_str().is_some());

    // Verify settings, external_links, secrets, and auth credentials never landed in the bundle.
    for (entry_name, content) in &entries {
        for forbidden in
            SENTINELS
                .iter()
                .chain(&[password, basic_encoded.as_str(), "\"settings\"", "\"external_links\""])
        {
            assert!(
                !content.contains(forbidden),
                "collected bundle entry {entry_name} leaked {forbidden}"
            );
        }
    }

    // Round-trip: process the collected ZIP through `esdiag process`.
    let process_out = run_esdiag(
        &[
            "process",
            zip_path.to_str().unwrap(),
            process_dir.to_str().unwrap(),
            "--format",
            "json",
        ],
        &home,
    );
    assert_ok(&process_out, "esdiag process collected ece bundle");
    let result: Value = serde_json::from_slice(&process_out.stdout).expect("process json");
    assert_eq!(result["diagnostic"]["outcome"], "complete", "{result}");
    assert_eq!(result["diagnostic"]["documents_failed"], 0, "{result}");

    for (stream, expected_count) in [
        ("metrics-ece.platform-esdiag", 1usize),
        ("metrics-ece.allocator.hardware-esdiag", 3),
        ("metrics-ece.allocator.capacity-esdiag", 3),
        ("metrics-ece.instance-esdiag", 9),
        ("metrics-ece.runner-esdiag", 3),
    ] {
        let docs = read_stream(&process_dir, stream);
        assert_eq!(docs.len(), expected_count, "{stream} doc count");
        for doc in &docs {
            assert_eq!(doc["diagnostic"]["platform"], "elastic-cloud-enterprise");
            assert!(doc["diagnostic"].get("application").is_none());
        }
    }

    let caps = read_stream(&process_dir, "metrics-ece.allocator.capacity-esdiag");
    let alloc1 = caps
        .iter()
        .find(|d| d["ece"]["allocator"]["id"] == "198.51.100.11")
        .expect("alloc1");
    assert_eq!(alloc1["storage"]["quota_committed_mb"], 90112.0);
    assert_eq!(alloc1["storage_quota_committed_pct"], 63.35);
    assert_eq!(alloc1["storage"]["estimated"], true);

    let recorded = mock.recorded_paths();
    assert!(recorded.iter().any(|p| p == "/api/v1/platform"));
    assert!(
        recorded
            .iter()
            .any(|p| p == "/api/v1/platform/infrastructure/allocators")
    );
    assert!(recorded.iter().any(|p| p == "/api/v1/platform/infrastructure/runners"));
    assert!(recorded.iter().any(|p| p == "/api/v1/deployments"));
    assert!(recorded.iter().any(|p| p == "/api/v1/platform/configuration/instances"));

    let _ = shutdown_tx.send(());
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ece_collect_fails_on_401_unauthorized_without_leaking_credentials() {
    let initial_pw = "ece-initial-secret-pw";
    let basic_initial = base64_encode(format!("admin:{initial_pw}").as_bytes());
    let mock = EceMock::new("ece-diagnostics-synthetic", &format!("Basic {basic_initial}"));
    let (base_url, shutdown_tx, server) = mock.serve().await;

    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let collect_dir = root.path().join("collected");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&collect_dir).unwrap();

    assert_ok(
        &run_esdiag(
            &[
                "keystore",
                "add",
                "mock-ece-401",
                "--user",
                "admin",
                "--password",
                initial_pw,
            ],
            &home,
        ),
        "keystore add",
    );
    assert_ok(
        &run_esdiag(
            &[
                "host",
                "add",
                "mock-ece-401",
                &base_url,
                "--app",
                "ece",
                "--secret",
                "mock-ece-401",
            ],
            &home,
        ),
        "host add",
    );

    // Rotate expected credential on the mock server so collect receives HTTP 401.
    mock.set_expected_auth("Basic cm90YXRlZDpuZXctcGFzc3dvcmQ=");

    let collect_out = run_esdiag(
        &[
            "collect",
            "mock-ece-401",
            collect_dir.to_str().unwrap(),
            "--format",
            "json",
        ],
        &home,
    );
    assert!(!collect_out.status.success(), "401 collect must fail");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&collect_out.stdout),
        String::from_utf8_lossy(&collect_out.stderr)
    );
    assert!(
        combined.contains("401"),
        "401 failure should be reported in output: {combined}"
    );
    assert!(!combined.contains(initial_pw), "output leaked password");
    assert!(!combined.contains(&basic_initial), "output leaked basic auth header");

    let _ = shutdown_tx.send(());
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ece_collect_honors_accept_invalid_certs_flag_and_supports_apikey_auth() {
    let api_key = "ece-apikey-secret-token-777";
    let mock = EceMock::new("ece-diagnostics-synthetic", &format!("ApiKey {api_key}"));
    let (base_url, shutdown_tx, server) = mock.serve().await;

    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let collect_dir = root.path().join("collected");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&collect_dir).unwrap();

    assert_ok(
        &run_esdiag(&["keystore", "add", "mock-ece-key", "--apikey", api_key], &home),
        "keystore add apikey",
    );
    assert_ok(
        &run_esdiag(
            &[
                "host",
                "add",
                "mock-ece-insecure",
                &base_url,
                "--app",
                "ece",
                "--secret",
                "mock-ece-key",
                "--accept-invalid-certs",
                "true",
            ],
            &home,
        ),
        "host add insecure ece",
    );

    // Verify hosts.yml persisted accept_invalid_certs: true and app: ece.
    let hosts_yml = fs::read_to_string(home.join(".esdiag/hosts.yml")).expect("read hosts.yml");
    assert!(hosts_yml.contains("accept_invalid_certs: true"), "{hosts_yml}");
    assert!(hosts_yml.contains("app: ece"), "{hosts_yml}");
    assert!(!hosts_yml.contains(api_key), "hosts.yml leaked apikey");

    let collect_out = run_esdiag(
        &[
            "collect",
            "mock-ece-insecure",
            collect_dir.to_str().unwrap(),
            "--format",
            "json",
        ],
        &home,
    );
    assert_ok(&collect_out, "collect with apikey + accept_invalid_certs");

    let zip_path = find_ece_zip(&collect_dir);
    let entries = read_zip_entries(&zip_path);
    for (name, content) in &entries {
        assert!(!content.contains(api_key), "{name} leaked apikey");
    }

    let _ = shutdown_tx.send(());
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ece_collect_fails_on_302_redirect_without_following_or_leaking_credentials() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_clone = target_hits.clone();
    let target_app = Router::new().route(
        "/steal",
        get(move || {
            let target_hits = target_hits_clone.clone();
            async move {
                target_hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, Json(json!({ "version": "4.2.2" })))
            }
        }),
    );
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_addr = target_listener.local_addr().unwrap();
    let (target_tx, target_rx) = tokio::sync::oneshot::channel::<()>();
    let target_server = tokio::spawn(async move {
        axum::serve(target_listener, target_app)
            .with_graceful_shutdown(async {
                let _ = target_rx.await;
            })
            .await
            .unwrap();
    });
    let redirect_location = format!("http://{target_addr}/steal");

    let redirect_enabled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let redirect_enabled_clone = redirect_enabled.clone();
    let source_app = Router::new().route(
        "/api/v1/platform",
        get(move || {
            let loc = redirect_location.clone();
            let redirect_enabled = redirect_enabled_clone.clone();
            async move {
                if redirect_enabled.load(Ordering::SeqCst) {
                    (StatusCode::FOUND, [(header::LOCATION, loc)], "redirecting").into_response()
                } else {
                    (StatusCode::OK, Json(json!({ "version": "4.2.2", "regions": [] }))).into_response()
                }
            }
        }),
    );
    let source_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source_addr = source_listener.local_addr().unwrap();
    let (source_tx, source_rx) = tokio::sync::oneshot::channel::<()>();
    let source_server = tokio::spawn(async move {
        axum::serve(source_listener, source_app)
            .with_graceful_shutdown(async {
                let _ = source_rx.await;
            })
            .await
            .unwrap();
    });
    let base_url = format!("http://{source_addr}");

    let password = "ece-redirect-cli-secret-pw";
    let basic_encoded = base64_encode(format!("admin:{password}").as_bytes());
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let collect_dir = root.path().join("collected");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&collect_dir).unwrap();

    assert_ok(
        &run_esdiag(
            &[
                "keystore",
                "add",
                "mock-ece-302",
                "--user",
                "admin",
                "--password",
                password,
            ],
            &home,
        ),
        "keystore add",
    );
    assert_ok(
        &run_esdiag(
            &[
                "host",
                "add",
                "mock-ece-302",
                &base_url,
                "--app",
                "ece",
                "--secret",
                "mock-ece-302",
            ],
            &home,
        ),
        "host add",
    );

    redirect_enabled.store(true, Ordering::SeqCst);

    let collect_out = run_esdiag(
        &[
            "collect",
            "mock-ece-302",
            collect_dir.to_str().unwrap(),
            "--format",
            "json",
        ],
        &home,
    );
    assert!(!collect_out.status.success(), "302 redirect collect must fail");
    assert_eq!(
        target_hits.load(Ordering::SeqCst),
        0,
        "redirect target host must receive no request"
    );

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&collect_out.stdout),
        String::from_utf8_lossy(&collect_out.stderr)
    );
    assert!(
        combined.contains("302") && combined.contains("redirect"),
        "output should clearly describe redirect failure: {combined}"
    );
    for secret in [password, basic_encoded.as_str()] {
        assert!(!combined.contains(secret), "output leaked credential: {combined}");
    }

    let _ = source_tx.send(());
    let _ = target_tx.send(());
    let _ = source_server.await;
    let _ = target_server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ece_collect_sanitizes_500_error_body_in_cli_output_and_logs() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let fail_500 = Arc::new(AtomicBool::new(false));
    let fail_500_clone = fail_500.clone();
    let app = Router::new().route(
        "/api/v1/platform",
        get(move || {
            let fail_500 = fail_500_clone.clone();
            async move {
                if fail_500.load(Ordering::SeqCst) {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({
                            "errors": [{ "code": "root.internal", "message": "backend exploded" }],
                            "password": "cli-echoed-password-sentinel",
                            "secret": "cli-echoed-secret-sentinel"
                        })),
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, Json(json!({ "version": "4.2.2", "regions": [] }))).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await
            .unwrap();
    });
    let base_url = format!("http://{addr}");

    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let collect_dir = root.path().join("collected");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&collect_dir).unwrap();

    assert_ok(
        &run_esdiag(&["host", "add", "mock-ece-500", &base_url, "--app", "ece"], &home),
        "host add",
    );

    fail_500.store(true, Ordering::SeqCst);

    let collect_out = run_esdiag(
        &[
            "collect",
            "mock-ece-500",
            collect_dir.to_str().unwrap(),
            "--format",
            "json",
        ],
        &home,
    );
    assert!(!collect_out.status.success(), "500 collect must fail");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&collect_out.stdout),
        String::from_utf8_lossy(&collect_out.stderr)
    );
    assert!(
        combined.contains("500") && combined.contains("backend exploded"),
        "output should report sanitized 500 error: {combined}"
    );
    for forbidden in ["cli-echoed-password-sentinel", "cli-echoed-secret-sentinel"] {
        assert!(!combined.contains(forbidden), "output leaked {forbidden}: {combined}");
    }

    let _ = shutdown_tx.send(());
    let _ = server.await;
}
