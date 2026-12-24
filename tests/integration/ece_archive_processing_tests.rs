use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

const PLATFORM: &str = "elastic-cloud-enterprise";

const ECE_STREAMS: [(&str, usize); 5] = [
    ("metrics-ece.platform-esdiag", 1),
    ("metrics-ece.allocator.hardware-esdiag", 3),
    ("metrics-ece.allocator.capacity-esdiag", 3),
    ("metrics-ece.instance-esdiag", 9),
    ("metrics-ece.runner-esdiag", 3),
];

const SENTINELS: [&str; 6] = [
    "platform-secret-sentinel",
    "allocator-settings-sentinel",
    "allocator-secret-sentinel",
    "external-link-sentinel",
    "runner-secret-sentinel",
    "deployment-secret-sentinel",
];

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/archives").join(name)
}

fn process_with_env(bundle: &Path, output: &Path, home: &Path, envs: &[(&str, &str)]) -> Value {
    fs::create_dir_all(output).expect("create output dir");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_esdiag"));
    cmd.args([
        "process",
        bundle.to_str().expect("bundle path"),
        output.to_str().expect("output path"),
        "--format",
        "json",
    ])
    .env("HOME", home)
    .env("USERPROFILE", home);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let output_res = cmd.output().expect("run esdiag process");
    assert!(
        output_res.status.success(),
        "process failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output_res.stdout),
        String::from_utf8_lossy(&output_res.stderr)
    );
    let result: Value = serde_json::from_slice(&output_res.stdout).expect("process result");
    assert_eq!(result["diagnostic"]["outcome"], "complete", "{result}");
    assert_eq!(result["diagnostic"]["documents_failed"], 0, "{result}");
    result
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

fn find<'a>(docs: &'a [Value], pointer: &str, value: &str) -> &'a Value {
    docs.iter()
        .find(|doc| doc.pointer(pointer).and_then(Value::as_str) == Some(value))
        .unwrap_or_else(|| panic!("no document with {pointer}={value}"))
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn ece_baseline_bundle_emits_platform_streams_and_allowlists_fields() {
    let fixture = fixture_dir("ece-diagnostics-synthetic");
    let raw_fixture: String = walk(&fixture)
        .iter()
        .map(|path| fs::read_to_string(path).unwrap_or_default())
        .collect();
    for sentinel in SENTINELS {
        assert!(raw_fixture.contains(sentinel), "fixture missing sentinel {sentinel}");
    }

    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let output = root.path().join("out");

    let result = process_with_env(&fixture, &output, &home, &[]);
    let diag_id = result["diagnostic"]["id"].as_str().expect("diagnostic id");

    let mut streams: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for (stream, expected) in ECE_STREAMS {
        let docs = read_stream(&output, stream);
        assert_eq!(docs.len(), expected, "{stream} document count");
        let (class, dataset) = stream
            .strip_suffix("-esdiag")
            .and_then(|name| name.split_once('-'))
            .unwrap();
        for doc in &docs {
            assert_eq!(doc["data_stream"]["type"], class, "{stream}");
            assert_eq!(doc["data_stream"]["dataset"], dataset, "{stream}");
            assert_eq!(doc["diagnostic"]["id"], diag_id, "{stream}");
            assert_eq!(doc["diagnostic"]["platform"], PLATFORM, "{stream}");
            assert!(doc["diagnostic"].get("application").is_none(), "{stream}");
            assert_eq!(doc["ece"]["platform"]["id"], "ece-region-alpha", "{stream}");
            assert_eq!(doc["ece"]["region"]["id"], "ece-region-alpha", "{stream}");
            assert_eq!(doc["@timestamp"], 1_769_940_000_000u64, "{stream}");
        }
        streams.insert(stream, docs);
    }

    // Hardware per allocator & zone with joined runner roles
    let hardware = &streams["metrics-ece.allocator.hardware-esdiag"];
    let alloc1_hw = find(hardware, "/ece/allocator/id", "198.51.100.11");
    assert_eq!(alloc1_hw["ece"]["zone"]["id"], "zone-1");
    assert_eq!(
        alloc1_hw["ece"]["allocator"]["public_hostname"],
        "alloc-z1.example.test"
    );
    assert_eq!(alloc1_hw["hardware"]["memory"]["total_mb"], 26000);
    assert_eq!(alloc1_hw["hardware"]["memory"]["total_bytes"], 26000u64 * 1_048_576);
    assert_eq!(alloc1_hw["hardware"]["storage"]["total_mb"], 142250);
    assert_eq!(alloc1_hw["hardware"]["cpu"]["available_cpus"], 8.0);
    assert_eq!(alloc1_hw["status"]["healthy"], true);
    assert_eq!(alloc1_hw["runner"]["container_count"], 4);
    assert_eq!(alloc1_hw["ece"]["allocator"]["metadata"]["tier"], "hot");

    // Capacity, consumption, pressure & default threshold flags
    let capacity = &streams["metrics-ece.allocator.capacity-esdiag"];
    let alloc1_cap = find(capacity, "/ece/allocator/id", "198.51.100.11");
    assert_eq!(alloc1_cap["memory"]["total_mb"], 26000);
    assert_eq!(alloc1_cap["memory"]["used_mb"], 13312);
    assert_eq!(alloc1_cap["memory"]["available_mb"], 12688);
    assert_eq!(alloc1_cap["memory_used_pct"], 51.2);
    assert_eq!(alloc1_cap["utilization"]["status"], "normal");
    assert_eq!(alloc1_cap["utilization"]["over_consumed"], false);
    assert_eq!(alloc1_cap["utilization"]["under_consumed"], false);
    assert_eq!(alloc1_cap["utilization"]["over_threshold_pct"], 80.0);
    assert_eq!(alloc1_cap["utilization"]["under_threshold_pct"], 20.0);
    assert_eq!(alloc1_cap["storage"]["estimated"], true);
    assert_eq!(alloc1_cap["storage"]["quota_committed_mb"], 90112.0);
    assert!(alloc1_cap["storage"].get("used_mb").is_none());
    assert!(alloc1_cap["storage"].get("available_mb").is_none());
    assert!(alloc1_cap["storage"].get("used_bytes").is_none());
    assert!(alloc1_cap["storage"].get("available_bytes").is_none());
    assert_eq!(alloc1_cap["storage_quota_committed_pct"], 63.35);
    assert!(alloc1_cap.get("storage_used_pct").is_none());
    assert_eq!(alloc1_cap["cpu"]["estimated"], true);
    assert_eq!(alloc1_cap["cpu"]["allocated_cpus"], 4.1);
    assert_eq!(alloc1_cap["cpu_used_pct"], 51.2);
    assert_eq!(alloc1_cap["instances"]["total"], 4);
    assert_eq!(alloc1_cap["deployments"]["count"], 3);

    for cap in capacity {
        assert!(
            cap["cpu_used_pct"].as_f64().is_some(),
            "cpu_used_pct must be non-null: {cap}"
        );
        assert!(
            cap["storage_quota_committed_pct"].as_f64().is_some(),
            "storage_quota_committed_pct must be non-null: {cap}"
        );
        assert_eq!(cap["cpu"]["estimated"], true, "{cap}");
        assert_eq!(cap["storage"]["estimated"], true, "{cap}");
    }

    let alloc2_cap = find(capacity, "/ece/allocator/id", "198.51.100.12");
    assert_eq!(alloc2_cap["utilization"]["status"], "under");
    assert_eq!(alloc2_cap["utilization"]["under_consumed"], true);
    assert_eq!(alloc2_cap["utilization"]["over_consumed"], false);
    assert!(alloc2_cap["pressure"]["imbalance_vs_platform_pct"].as_f64().unwrap() < 0.0);

    let alloc3_cap = find(capacity, "/ece/allocator/id", "198.51.100.13");
    assert_eq!(alloc3_cap["instances"]["unhealthy"], 1);

    // Instance placement with deployment enrichment
    let instances = &streams["metrics-ece.instance-esdiag"];
    let unhealthy = instances
        .iter()
        .find(|doc| doc["instance"]["healthy"] == false)
        .expect("unhealthy instance");
    assert_eq!(unhealthy["ece"]["allocator"]["id"], "198.51.100.13");
    assert_eq!(unhealthy["ece"]["zone"]["id"], "zone-3");
    assert_eq!(unhealthy["ece"]["deployment"]["id"], "dep-alpha-0004");
    assert_eq!(unhealthy["ece"]["deployment"]["name"], "Analytics Staging");
    assert_eq!(unhealthy["instance"]["memory_mb"], 1024);
    assert_eq!(unhealthy["instance"]["storage_quota_committed_mb"], 2048.0);
    assert!(unhealthy["instance"].get("estimated_storage_mb").is_none());
    assert_eq!(unhealthy["instance"]["estimated_cpus"], 0.32);

    // Platform summary
    let platform = &streams["metrics-ece.platform-esdiag"][0];
    assert_eq!(platform["ece"]["version"], "4.2.2");
    assert_eq!(platform["ece"]["platform"]["allocators"]["total"], 3);
    assert_eq!(platform["ece"]["platform"]["runners"]["total"], 3);
    assert_eq!(platform["ece"]["platform"]["capacity"]["allocated_cpus"], 6.62);
    assert_eq!(
        platform["ece"]["platform"]["capacity"]["storage"]["quota_committed_mb"],
        136192.0
    );
    assert_eq!(platform["ece"]["platform"]["capacity"]["storage"]["estimated"], true);
    assert!(
        platform["ece"]["platform"]["capacity"]["storage"]
            .get("used_mb")
            .is_none()
    );
    assert!(
        platform["ece"]["platform"]["capacity"]["storage"]
            .get("available_mb")
            .is_none()
    );
    assert_eq!(
        platform["ece"]["platform"]["utilization"]["over_consumed_allocators"],
        0
    );
    assert_eq!(
        platform["ece"]["platform"]["utilization"]["under_consumed_allocators"],
        1
    );
    assert_eq!(platform["ece"]["platform"]["utilization"]["normal_allocators"], 2);

    // Allowlist check: no sentinel leaked into any emitted document
    for path in walk(&output) {
        let contents = fs::read_to_string(&path).unwrap();
        for sentinel in SENTINELS.iter().chain(&["sentinel"]) {
            assert!(!contents.contains(sentinel), "{} leaked {sentinel}", path.display());
        }
    }
}

#[test]
fn ece_two_bundles_consolidate_on_platform_id_and_surface_skewed_load_and_flags() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let out_base = root.path().join("out-base");
    let out_skew = root.path().join("out-skew");
    let base_res = process_with_env(&fixture_dir("ece-diagnostics-synthetic"), &out_base, &home, &[]);
    let skew_res = process_with_env(&fixture_dir("ece-diagnostics-synthetic-skewed"), &out_skew, &home, &[]);

    let base_id = base_res["diagnostic"]["id"].as_str().unwrap();
    let skew_id = skew_res["diagnostic"]["id"].as_str().unwrap();
    assert_ne!(base_id, skew_id);

    let base_platform = &read_stream(&out_base, "metrics-ece.platform-esdiag")[0];
    let skew_platform = &read_stream(&out_skew, "metrics-ece.platform-esdiag")[0];
    assert_eq!(
        base_platform["ece"]["platform"]["id"],
        skew_platform["ece"]["platform"]["id"]
    );
    assert!(
        skew_platform["@timestamp"].as_u64().unwrap() > base_platform["@timestamp"].as_u64().unwrap(),
        "skewed collection date must be later than baseline for time comparison"
    );
    assert!(
        skew_platform["memory_used_pct"].as_f64().unwrap() > base_platform["memory_used_pct"].as_f64().unwrap(),
        "platform memory consumption increased in skewed bundle"
    );
    assert!(
        skew_platform["ece"]["platform"]["memory_imbalance"]["spread_pct"]
            .as_f64()
            .unwrap()
            > base_platform["ece"]["platform"]["memory_imbalance"]["spread_pct"]
                .as_f64()
                .unwrap()
    );
    assert_eq!(
        skew_platform["ece"]["platform"]["utilization"]["over_consumed_allocators"],
        1
    );
    assert_eq!(
        skew_platform["ece"]["platform"]["utilization"]["under_consumed_allocators"],
        1
    );
    assert_eq!(skew_platform["ece"]["platform"]["utilization"]["normal_allocators"], 1);
    assert_eq!(skew_platform["ece"]["platform"]["runners"]["healthy"], false);
    assert_eq!(skew_platform["ece"]["platform"]["capacity"]["allocated_cpus"], 11.34);

    let base_caps = read_stream(&out_base, "metrics-ece.allocator.capacity-esdiag");
    for cap in &base_caps {
        assert!(
            cap["cpu_used_pct"].as_f64().is_some(),
            "baseline cpu_used_pct null: {cap}"
        );
        assert!(
            cap["storage_quota_committed_pct"].as_f64().is_some(),
            "baseline storage_quota_committed_pct null: {cap}"
        );
    }

    let skew_caps = read_stream(&out_skew, "metrics-ece.allocator.capacity-esdiag");
    for cap in &skew_caps {
        assert!(
            cap["cpu_used_pct"].as_f64().is_some(),
            "skewed cpu_used_pct null: {cap}"
        );
        assert!(
            cap["storage_quota_committed_pct"].as_f64().is_some(),
            "skewed storage_quota_committed_pct null: {cap}"
        );
    }
    let over = find(&skew_caps, "/ece/allocator/id", "198.51.100.11");
    assert_eq!(over["utilization"]["status"], "over");
    assert_eq!(over["utilization"]["over_consumed"], true);
    assert_eq!(over["utilization"]["under_consumed"], false);
    assert!(over["memory_used_pct"].as_f64().unwrap() >= 80.0);
    assert!(over["pressure"]["imbalance_vs_platform_pct"].as_f64().unwrap() > 0.0);
    // Disk quota committed (147456 MiB) exceeds physical storage (142250 MiB) -> 103.66% (>100%)
    assert_eq!(over["storage"]["quota_committed_mb"], 147456.0);
    assert_eq!(over["storage"]["estimated"], true);
    assert_eq!(over["storage_quota_committed_pct"], 103.66);
    assert_eq!(over["cpu"]["estimated"], true);
    assert_eq!(over["cpu"]["allocated_cpus"], 6.93);
    assert_eq!(over["cpu_used_pct"], 86.65);

    let under = find(&skew_caps, "/ece/allocator/id", "198.51.100.12");
    assert_eq!(under["utilization"]["status"], "under");
    assert_eq!(under["utilization"]["under_consumed"], true);
    assert!(under["memory_used_pct"].as_f64().unwrap() < 20.0);

    // deployments.json in skewed fixture is an API error envelope; instances still export without deployment name
    let skew_instances = read_stream(&out_skew, "metrics-ece.instance-esdiag");
    assert_eq!(skew_instances.len(), 9);
    assert!(skew_instances[0]["ece"]["deployment"].get("name").is_none());
    for inst in &skew_instances {
        assert!(
            inst["instance"]["estimated_cpus"].as_f64().is_some(),
            "skewed instance estimated_cpus null: {inst}"
        );
        assert!(
            inst["instance"]["storage_quota_committed_mb"].as_f64().is_some(),
            "skewed instance storage_quota_committed_mb null: {inst}"
        );
    }
}

#[test]
fn ece_utilization_thresholds_are_configurable_via_env() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let output = root.path().join("out-custom-thresholds");

    process_with_env(
        &fixture_dir("ece-diagnostics-synthetic"),
        &output,
        &home,
        &[
            ("ESDIAG_ECE_MEMORY_OVER_PCT", "50"),
            ("ESDIAG_ECE_MEMORY_UNDER_PCT", "25"),
        ],
    );

    let capacity = read_stream(&output, "metrics-ece.allocator.capacity-esdiag");
    let alloc1 = find(&capacity, "/ece/allocator/id", "198.51.100.11");
    assert_eq!(alloc1["utilization"]["status"], "over");
    assert_eq!(alloc1["utilization"]["over_consumed"], true);
    assert_eq!(alloc1["utilization"]["over_threshold_pct"], 50.0);
    assert_eq!(alloc1["utilization"]["under_threshold_pct"], 25.0);

    let alloc3 = find(&capacity, "/ece/allocator/id", "198.51.100.13");
    assert_eq!(alloc3["utilization"]["status"], "under");
    assert_eq!(alloc3["utilization"]["under_consumed"], true);
}

#[test]
fn ece_empty_bundle_without_snapshot_files_remains_unsupported() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let bundle = root.path().join("empty-ece");
    let output = root.path().join("out-empty");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bundle).unwrap();
    fs::create_dir_all(&output).unwrap();
    fs::write(
        bundle.join("manifest.json"),
        r#"{"product":"ece","runner":"ece","collectionDate":"2026-02-01T10:00:00.000Z"}"#,
    )
    .unwrap();

    let res = Command::new(env!("CARGO_BIN_EXE_esdiag"))
        .args([
            "process",
            bundle.to_str().unwrap(),
            output.to_str().unwrap(),
            "--format",
            "json",
        ])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .expect("run esdiag process");

    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(!res.status.success(), "empty ECE bundle should not succeed");
    let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("parse json {stdout}: {e}"));
    assert_eq!(parsed["result"], "command_failed", "{stdout}");
    assert!(
        stderr.contains("Unsupported product or diagnostic bundle")
            || stdout.contains("Unsupported product or diagnostic bundle"),
        "empty ECE bundle must stay on unsupported fallback.\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn ece_zip_archive_with_nested_api_paths_is_processed() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let archive_path = root.path().join("ece-nested.zip");
    let output = root.path().join("out-zip");
    let src = fixture_dir("ece-diagnostics-synthetic");

    let file = fs::File::create(&archive_path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    for (zip_entry, src_rel) in [
        ("ece-bundle/manifest.json", "manifest.json"),
        ("ece-bundle/platform/platform.json", "platform.json"),
        (
            "ece-bundle/platform/infrastructure/allocators.json",
            "platform_infrastructure_allocators.json",
        ),
        (
            "ece-bundle/platform/infrastructure/runners.json",
            "platform_infrastructure_runners.json",
        ),
    ] {
        zip.start_file(zip_entry, opts).unwrap();
        zip.write_all(&fs::read(src.join(src_rel)).unwrap()).unwrap();
    }
    zip.finish().unwrap();

    process_with_env(&archive_path, &output, &home, &[]);
    for (stream, expected) in ECE_STREAMS {
        assert_eq!(read_stream(&output, stream).len(), expected, "{stream}");
    }

    // Without instances.json, quota-share CPU is still computed while estimated storage quota stays absent.
    let zip_caps = read_stream(&output, "metrics-ece.allocator.capacity-esdiag");
    let alloc1 = find(&zip_caps, "/ece/allocator/id", "198.51.100.11");
    assert_eq!(alloc1["cpu"]["estimated"], true);
    assert_eq!(alloc1["cpu"]["allocated_cpus"], 4.1);
    assert_eq!(alloc1["cpu_used_pct"], 51.2);
    assert_eq!(alloc1["storage"]["estimated"], false);
    assert!(alloc1["storage"].get("quota_committed_mb").is_none());
    assert!(alloc1.get("storage_quota_committed_pct").is_none());
}

#[test]
fn ece_overcommitted_storage_quota_exceeds_100_pct_without_affecting_utilization_flags() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let bundle = root.path().join("overcommitted-storage");
    let output = root.path().join("out");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(bundle.join("platform/configuration")).unwrap();

    fs::write(
        bundle.join("manifest.json"),
        r#"{"diagType":"ece-diagnostics","product":"ece","runner":"ece","collectionDate":"2026-03-01T10:00:00.000Z"}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform.json"),
        r#"{"version":"4.2.2","regions":[{"region_id":"ece-overcommit"}]}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform_infrastructure_allocators.json"),
        r#"{
            "zones": [{
                "zone_id": "zone-1",
                "allocators": [{
                    "allocator_id": "198.51.100.21",
                    "zone_id": "zone-1",
                    "capacity": {
                        "memory": { "total": 32768, "used": 12288 },
                        "storage": { "total": 142250 },
                        "available_cpus": 16
                    },
                    "instances": [
                        {
                            "cluster_type": "elasticsearch",
                            "cluster_id": "cls-1",
                            "cluster_name": "hot-storage",
                            "instance_name": "instance-0000000000",
                            "node_memory": 12288,
                            "healthy": true,
                            "instance_configuration_id": "data.highstorage",
                            "deployment_id": "dep-1"
                        }
                    ]
                }]
            }]
        }"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform/configuration/instances.json"),
        r#"[{"id":"data.highstorage","name":"High Storage","instance_type":"elasticsearch","storage_multiplier":30.0}]"#,
    )
    .unwrap();

    process_with_env(&bundle, &output, &home, &[]);
    let caps = read_stream(&output, "metrics-ece.allocator.capacity-esdiag");
    assert_eq!(caps.len(), 1);
    let cap = &caps[0];

    // 12288 * 30 = 368640 MiB on 142250 MiB physical disk => 259.15% committed quota
    assert_eq!(cap["storage"]["quota_committed_mb"], 368640.0);
    assert_eq!(cap["storage"]["estimated"], true);
    assert_eq!(cap["storage_quota_committed_pct"], 259.15);
    assert!(cap["storage"].get("used_mb").is_none());
    assert!(cap["storage"].get("available_mb").is_none());
    assert!(cap.get("storage_used_pct").is_none());

    // Memory is 37.5% -> utilization must remain "normal" regardless of 259% storage commitment
    assert_eq!(cap["memory_used_pct"], 37.5);
    assert_eq!(cap["utilization"]["status"], "normal");
    assert_eq!(cap["utilization"]["over_consumed"], false);
    assert_eq!(cap["utilization"]["under_consumed"], false);
}

#[test]
fn ece_zero_and_missing_memory_capacity_allocators_are_unknown_and_excluded_from_imbalance() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let bundle = root.path().join("disconnected-allocator");
    let output = root.path().join("out");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bundle).unwrap();

    fs::write(
        bundle.join("manifest.json"),
        r#"{"diagType":"ece-diagnostics","product":"ece","runner":"ece","collectionDate":"2026-03-10T10:00:00.000Z"}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform.json"),
        r#"{
            "version": "4.2.2",
            "regions": [{
                "region_id": "ece-region-alpha",
                "allocators": {
                    "healthy": false,
                    "zone_summaries": [
                        { "zone_id": "zone-1", "total_allocators": 1, "healthy_allocators": 1, "connected_allocators": 1, "disconnected_allocators": 0, "in_maintenance_allocators": 0 },
                        { "zone_id": "zone-2", "total_allocators": 1, "healthy_allocators": 1, "connected_allocators": 1, "disconnected_allocators": 0, "in_maintenance_allocators": 0 },
                        { "zone_id": "zone-3", "total_allocators": 2, "healthy_allocators": 0, "connected_allocators": 0, "disconnected_allocators": 2, "in_maintenance_allocators": 0 }
                    ]
                }
            }]
        }"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform_infrastructure_allocators.json"),
        r#"{
            "zones": [
                {
                    "zone_id": "zone-1",
                    "allocators": [{
                        "allocator_id": "198.51.100.31",
                        "zone_id": "zone-1",
                        "status": { "connected": true, "healthy": true, "maintenance_mode": false },
                        "capacity": {
                            "memory": { "total": 20000, "used": 17000 },
                            "storage": { "total": 100000 },
                            "available_cpus": 8
                        },
                        "instances": []
                    }]
                },
                {
                    "zone_id": "zone-2",
                    "allocators": [{
                        "allocator_id": "198.51.100.32",
                        "zone_id": "zone-2",
                        "status": { "connected": true, "healthy": true, "maintenance_mode": false },
                        "capacity": {
                            "memory": { "total": 20000, "used": 10000 },
                            "storage": { "total": 100000 },
                            "available_cpus": 8
                        },
                        "instances": []
                    }]
                },
                {
                    "zone_id": "zone-3",
                    "allocators": [
                        {
                            "allocator_id": "198.51.100.33",
                            "zone_id": "zone-3",
                            "status": { "connected": false, "healthy": false, "maintenance_mode": false },
                            "capacity": {
                                "memory": { "total": 0, "used": 0 },
                                "storage": { "total": 0 },
                                "available_cpus": 0
                            },
                            "instances": []
                        },
                        {
                            "allocator_id": "198.51.100.34",
                            "zone_id": "zone-3",
                            "status": { "connected": false, "healthy": false, "maintenance_mode": false },
                            "capacity": {},
                            "instances": []
                        }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();

    process_with_env(&bundle, &output, &home, &[]);

    let caps = read_stream(&output, "metrics-ece.allocator.capacity-esdiag");
    assert_eq!(caps.len(), 4);

    let alloc_over = find(&caps, "/ece/allocator/id", "198.51.100.31");
    assert_eq!(alloc_over["memory_used_pct"], 85.0);
    assert_eq!(alloc_over["utilization"]["status"], "over");
    assert_eq!(alloc_over["utilization"]["over_consumed"], true);
    assert_eq!(alloc_over["utilization"]["under_consumed"], false);
    assert_eq!(alloc_over["pressure"]["platform_spread_pct"], 35.0);

    let alloc_normal = find(&caps, "/ece/allocator/id", "198.51.100.32");
    assert_eq!(alloc_normal["memory_used_pct"], 50.0);
    assert_eq!(alloc_normal["utilization"]["status"], "normal");

    for disconnected_id in ["198.51.100.33", "198.51.100.34"] {
        let alloc = find(&caps, "/ece/allocator/id", disconnected_id);
        assert_eq!(alloc["utilization"]["status"], "unknown", "{disconnected_id}: {alloc}");
        assert_eq!(alloc["utilization"]["over_consumed"], false, "{disconnected_id}");
        assert_eq!(alloc["utilization"]["under_consumed"], false, "{disconnected_id}");
        assert!(
            alloc.get("memory_used_pct").is_none(),
            "{disconnected_id} should omit memory_used_pct: {alloc}"
        );
        assert!(
            alloc["pressure"].get("imbalance_vs_platform_pct").is_none(),
            "{disconnected_id} should omit imbalance_vs_platform_pct: {alloc}"
        );
        assert!(
            alloc["pressure"].get("imbalance_vs_zone_pct").is_none(),
            "{disconnected_id} should omit imbalance_vs_zone_pct: {alloc}"
        );
    }

    let platforms = read_stream(&output, "metrics-ece.platform-esdiag");
    assert_eq!(platforms.len(), 1);
    let platform = &platforms[0];
    assert_eq!(platform["memory_used_pct"], 67.5);
    assert_eq!(platform["ece"]["platform"]["memory_imbalance"]["min_used_pct"], 50.0);
    assert_eq!(platform["ece"]["platform"]["memory_imbalance"]["max_used_pct"], 85.0);
    assert_eq!(platform["ece"]["platform"]["memory_imbalance"]["spread_pct"], 35.0);
    assert_eq!(platform["ece"]["platform"]["memory_imbalance"]["zone_spread_pct"], 35.0);
    assert_eq!(
        platform["ece"]["platform"]["utilization"]["over_consumed_allocators"],
        1
    );
    assert_eq!(platform["ece"]["platform"]["utilization"]["normal_allocators"], 1);
    assert_eq!(
        platform["ece"]["platform"]["utilization"]["under_consumed_allocators"],
        0
    );
    assert_eq!(platform["ece"]["platform"]["utilization"]["unknown_allocators"], 2);
}

#[test]
fn ece_multi_region_platform_rollups_scope_to_each_region_without_double_counting() {
    let root = tempdir().expect("tempdir");
    let home = root.path().join("home");
    let bundle = root.path().join("multi-region");
    let output = root.path().join("out");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(bundle.join("platform/configuration")).unwrap();

    fs::write(
        bundle.join("manifest.json"),
        r#"{"diagType":"ece-diagnostics","product":"ece","runner":"ece","collectionDate":"2026-03-15T10:00:00.000Z"}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform.json"),
        r#"{
            "platform_id": "ece-global-prod",
            "version": "4.2.2",
            "regions": [
                {
                    "region_id": "ece-region-west",
                    "allocators": {
                        "healthy": true,
                        "zone_summaries": [
                            { "zone_id": "west-zone-1", "total_allocators": 1, "healthy_allocators": 1, "connected_allocators": 1, "disconnected_allocators": 0, "in_maintenance_allocators": 0 },
                            { "zone_id": "west-zone-2", "total_allocators": 1, "healthy_allocators": 1, "connected_allocators": 1, "disconnected_allocators": 0, "in_maintenance_allocators": 0 }
                        ]
                    },
                    "runners": {
                        "healthy": true,
                        "total_runners": 2,
                        "healthy_runners": 2,
                        "connected_runners": 2,
                        "containers_count": 10
                    }
                },
                {
                    "region_id": "ece-region-east",
                    "allocators": {
                        "healthy": true,
                        "zone_summaries": [
                            { "zone_id": "east-zone-1", "total_allocators": 1, "healthy_allocators": 1, "connected_allocators": 1, "disconnected_allocators": 0, "in_maintenance_allocators": 0 }
                        ]
                    },
                    "runners": {
                        "healthy": true,
                        "total_runners": 1,
                        "healthy_runners": 1,
                        "connected_runners": 1,
                        "containers_count": 5
                    }
                }
            ]
        }"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform_infrastructure_allocators.json"),
        r#"{
            "zones": [
                {
                    "zone_id": "west-zone-1",
                    "allocators": [{
                        "allocator_id": "198.51.100.101",
                        "zone_id": "west-zone-1",
                        "capacity": {
                            "memory": { "total": 20000, "used": 16000 },
                            "storage": { "total": 100000 },
                            "available_cpus": 8
                        },
                        "instances": [
                            { "node_memory": 8000, "instance_configuration_id": "data.default", "deployment_id": "dep-west-1", "healthy": true },
                            { "node_memory": 8000, "instance_configuration_id": "data.default", "deployment_id": "dep-west-2", "healthy": true }
                        ]
                    }]
                },
                {
                    "zone_id": "west-zone-2",
                    "allocators": [{
                        "allocator_id": "198.51.100.102",
                        "zone_id": "west-zone-2",
                        "capacity": {
                            "memory": { "total": 20000, "used": 4000 },
                            "storage": { "total": 100000 },
                            "available_cpus": 8
                        },
                        "instances": [
                            { "node_memory": 4000, "instance_configuration_id": "data.default", "deployment_id": "dep-west-1", "healthy": true }
                        ]
                    }]
                },
                {
                    "zone_id": "east-zone-1",
                    "allocators": [{
                        "allocator_id": "198.51.100.201",
                        "zone_id": "east-zone-1",
                        "capacity": {
                            "memory": { "total": 10000, "used": 1000 },
                            "storage": { "total": 50000 },
                            "available_cpus": 4
                        },
                        "instances": [
                            { "node_memory": 1000, "instance_configuration_id": "data.default", "deployment_id": "dep-east-1", "healthy": true }
                        ]
                    }]
                },
                {
                    "zone_id": "orphan-zone",
                    "allocators": [{
                        "allocator_id": "198.51.100.250",
                        "zone_id": "orphan-zone",
                        "capacity": {
                            "memory": { "total": 8000, "used": 4000 },
                            "storage": { "total": 40000 },
                            "available_cpus": 4
                        },
                        "instances": [
                            { "node_memory": 4000, "instance_configuration_id": "data.default", "deployment_id": "dep-orphan-1", "healthy": true }
                        ]
                    }]
                }
            ]
        }"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform_infrastructure_runners.json"),
        r#"{
            "runners": [
                { "runner_id": "198.51.100.101", "zone": "west-zone-1", "containers": [{ "container_name": "a" }] },
                { "runner_id": "198.51.100.102", "zone": "west-zone-2", "containers": [{ "container_name": "b" }] },
                { "runner_id": "198.51.100.201", "zone": "east-zone-1", "containers": [{ "container_name": "c" }] },
                { "runner_id": "198.51.100.250", "zone": "orphan-zone", "containers": [{ "container_name": "d" }, { "container_name": "e" }] }
            ]
        }"#,
    )
    .unwrap();
    fs::write(
        bundle.join("platform/configuration/instances.json"),
        r#"[{"id":"data.default","storage_multiplier":4.0}]"#,
    )
    .unwrap();

    process_with_env(&bundle, &output, &home, &[]);

    let platforms = read_stream(&output, "metrics-ece.platform-esdiag");
    assert_eq!(
        platforms.len(),
        3,
        "expected west, east, and single unknown region summary docs"
    );

    let west = find(&platforms, "/ece/region/id", "ece-region-west");
    assert_eq!(west["ece"]["platform"]["id"], "ece-global-prod");
    assert_eq!(west["ece"]["platform"]["capacity"]["memory"]["total_mb"], 40000);
    assert_eq!(west["ece"]["platform"]["capacity"]["memory"]["used_mb"], 20000);
    assert_eq!(west["ece"]["platform"]["capacity"]["memory"]["available_mb"], 20000);
    assert_eq!(west["memory_used_pct"], 50.0);
    assert_eq!(west["ece"]["platform"]["capacity"]["storage"]["total_mb"], 200000);
    assert_eq!(
        west["ece"]["platform"]["capacity"]["storage"]["quota_committed_mb"],
        80000.0
    );
    assert_eq!(west["ece"]["platform"]["capacity"]["available_cpus"], 16.0);
    assert_eq!(west["ece"]["platform"]["capacity"]["allocated_cpus"], 8.0);
    assert_eq!(west["ece"]["platform"]["instances"]["total"], 3);
    assert_eq!(west["ece"]["platform"]["deployments"]["total"], 2);
    assert_eq!(west["ece"]["platform"]["memory_imbalance"]["min_used_pct"], 20.0);
    assert_eq!(west["ece"]["platform"]["memory_imbalance"]["max_used_pct"], 80.0);
    assert_eq!(west["ece"]["platform"]["memory_imbalance"]["spread_pct"], 60.0);
    assert_eq!(west["ece"]["platform"]["memory_imbalance"]["zone_spread_pct"], 60.0);
    assert_eq!(west["ece"]["platform"]["utilization"]["over_consumed_allocators"], 1);
    assert_eq!(west["ece"]["platform"]["utilization"]["normal_allocators"], 1);
    assert_eq!(west["ece"]["platform"]["utilization"]["under_consumed_allocators"], 0);
    assert_eq!(west["ece"]["platform"]["utilization"]["unknown_allocators"], 0);

    let east = find(&platforms, "/ece/region/id", "ece-region-east");
    assert_eq!(east["ece"]["platform"]["capacity"]["memory"]["total_mb"], 10000);
    assert_eq!(east["ece"]["platform"]["capacity"]["memory"]["used_mb"], 1000);
    assert_eq!(east["memory_used_pct"], 10.0);
    assert_eq!(east["ece"]["platform"]["capacity"]["storage"]["total_mb"], 50000);
    assert_eq!(
        east["ece"]["platform"]["capacity"]["storage"]["quota_committed_mb"],
        4000.0
    );
    assert_eq!(east["ece"]["platform"]["capacity"]["available_cpus"], 4.0);
    assert_eq!(east["ece"]["platform"]["capacity"]["allocated_cpus"], 0.4);
    assert_eq!(east["ece"]["platform"]["instances"]["total"], 1);
    assert_eq!(east["ece"]["platform"]["deployments"]["total"], 1);
    assert_eq!(east["ece"]["platform"]["memory_imbalance"]["min_used_pct"], 10.0);
    assert_eq!(east["ece"]["platform"]["memory_imbalance"]["max_used_pct"], 10.0);
    assert_eq!(east["ece"]["platform"]["memory_imbalance"]["spread_pct"], 0.0);
    assert_eq!(east["ece"]["platform"]["utilization"]["over_consumed_allocators"], 0);
    assert_eq!(east["ece"]["platform"]["utilization"]["normal_allocators"], 0);
    assert_eq!(east["ece"]["platform"]["utilization"]["under_consumed_allocators"], 1);

    let unknown = find(&platforms, "/ece/region/id", "unknown");
    assert_eq!(unknown["ece"]["platform"]["allocators"]["total"], 1);
    assert_eq!(unknown["ece"]["platform"]["runners"]["total"], 1);
    assert_eq!(unknown["ece"]["platform"]["runners"]["containers_count"], 2);
    assert_eq!(unknown["ece"]["platform"]["capacity"]["memory"]["total_mb"], 8000);
    assert_eq!(unknown["ece"]["platform"]["capacity"]["memory"]["used_mb"], 4000);
    assert_eq!(unknown["memory_used_pct"], 50.0);
    assert_eq!(unknown["ece"]["platform"]["capacity"]["storage"]["total_mb"], 40000);
    assert_eq!(
        unknown["ece"]["platform"]["capacity"]["storage"]["quota_committed_mb"],
        16000.0
    );
    assert_eq!(unknown["ece"]["platform"]["capacity"]["available_cpus"], 4.0);
    assert_eq!(unknown["ece"]["platform"]["capacity"]["allocated_cpus"], 2.0);
    assert_eq!(unknown["ece"]["platform"]["instances"]["total"], 1);
    assert_eq!(unknown["ece"]["platform"]["deployments"]["total"], 1);
    assert_eq!(unknown["ece"]["platform"]["utilization"]["normal_allocators"], 1);

    // Sums across all emitted region docs equal the exact platform totals (no 2x/3x double-counting).
    let sum_u64 = |ptr: &str| -> u64 {
        platforms
            .iter()
            .map(|d| d.pointer(ptr).and_then(Value::as_u64).unwrap_or(0))
            .sum()
    };
    let sum_f64 = |ptr: &str| -> f64 {
        platforms
            .iter()
            .map(|d| d.pointer(ptr).and_then(Value::as_f64).unwrap_or(0.0))
            .sum()
    };
    assert_eq!(sum_u64("/ece/platform/capacity/memory/total_mb"), 58000);
    assert_eq!(sum_u64("/ece/platform/capacity/memory/used_mb"), 25000);
    assert_eq!(sum_u64("/ece/platform/capacity/storage/total_mb"), 290000);
    assert_eq!(
        (sum_f64("/ece/platform/capacity/storage/quota_committed_mb") * 100.0).round() / 100.0,
        100000.0
    );
    assert_eq!(
        (sum_f64("/ece/platform/capacity/available_cpus") * 100.0).round() / 100.0,
        24.0
    );
    assert_eq!(
        (sum_f64("/ece/platform/capacity/allocated_cpus") * 100.0).round() / 100.0,
        10.4
    );
    assert_eq!(sum_u64("/ece/platform/instances/total"), 5);
    assert_eq!(sum_u64("/ece/platform/deployments/total"), 4);
    assert_eq!(sum_u64("/ece/platform/utilization/over_consumed_allocators"), 1);
    assert_eq!(sum_u64("/ece/platform/utilization/normal_allocators"), 2);
    assert_eq!(sum_u64("/ece/platform/utilization/under_consumed_allocators"), 1);

    // Per-allocator, per-instance, and per-runner docs also carry their resolved region ID.
    let caps = read_stream(&output, "metrics-ece.allocator.capacity-esdiag");
    assert_eq!(
        find(&caps, "/ece/allocator/id", "198.51.100.101")["ece"]["region"]["id"],
        "ece-region-west"
    );
    assert_eq!(
        find(&caps, "/ece/allocator/id", "198.51.100.201")["ece"]["region"]["id"],
        "ece-region-east"
    );
    assert_eq!(
        find(&caps, "/ece/allocator/id", "198.51.100.250")["ece"]["region"]["id"],
        "unknown"
    );
    let runners = read_stream(&output, "metrics-ece.runner-esdiag");
    assert_eq!(
        find(&runners, "/ece/runner/id", "198.51.100.201")["ece"]["region"]["id"],
        "ece-region-east"
    );
    assert_eq!(
        find(&runners, "/ece/runner/id", "198.51.100.250")["ece"]["region"]["id"],
        "unknown"
    );
    let instances = read_stream(&output, "metrics-ece.instance-esdiag");
    assert_eq!(
        find(&instances, "/ece/deployment/id", "dep-east-1")["ece"]["region"]["id"],
        "ece-region-east"
    );
    assert_eq!(
        find(&instances, "/ece/deployment/id", "dep-orphan-1")["ece"]["region"]["id"],
        "unknown"
    );
}

#[test]
fn ece_dashboards_store_a_time_range_and_pin_by_diagnostic() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/kibana/esdiag/objects/dashboard");
    for name in [
        "ECE Hardware Overview",
        "ECE Consumption Trend",
        "ECE Memory Pressure",
        "ECE Over-Under Utilisation",
    ] {
        let text = fs::read_to_string(dir.join(format!("{name}.json"))).expect("dashboard asset");
        let doc: Value = serde_json::from_str(&text).expect("dashboard is valid JSON");
        let attrs = &doc["attributes"];
        assert_eq!(attrs["timeRestore"], true, "{name} must store its time range");
        assert!(
            attrs["timeFrom"].is_string() && attrs["timeTo"].is_string(),
            "{name} needs timeFrom/timeTo"
        );
        let controls = attrs["controlGroupInput"]["panelsJSON"].as_object().expect("controls");
        assert!(
            controls
                .values()
                .any(|c| c["explicitInput"]["fieldName"] == "diagnostic.id"),
            "{name} must offer a diagnostic.id control"
        );
        assert!(
            controls.values().all(|c| !matches!(
                c["explicitInput"]["fieldName"].as_str(),
                Some("ece.zone.id" | "ece.allocator.id" | "utilization.status")
            )),
            "{name} must not offer controls that blank platform-summary panels"
        );
    }
    let list = fs::read_to_string(dir.join("Diagnostic List.json")).expect("diagnostic list");
    assert!(
        list.contains("ECE Hardware Overview"),
        "Diagnostic List must drill down to ECE Hardware Overview"
    );
}
