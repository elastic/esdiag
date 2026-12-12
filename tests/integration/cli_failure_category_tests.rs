// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn assert_failure(workspace: &Path, args: &[&str], category: &str, detail: &str) {
    let config_dir = workspace.join(".esdiag");
    let output = Command::new(env!("CARGO_BIN_EXE_esdiag"))
        .args(["--format", "json"])
        .args(args)
        .current_dir(workspace)
        .env("HOME", workspace)
        .env("USERPROFILE", workspace)
        .env("ESDIAG_HOME", &config_dir)
        .env("ESDIAG_HOSTS", config_dir.join("hosts.yml"))
        .env("ESDIAG_KEYSTORE", config_dir.join("secrets.yml"))
        .env("LOG_LEVEL", "error")
        .env_remove("ESDIAG_KEYSTORE_PASSWORD")
        .output()
        .expect("run esdiag");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{args:?}\n{stderr}");
    assert!(stderr.contains(detail), "{args:?}\n{stderr}");
    let failure: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("parse structured failure for {args:?}: {error}\n{stderr}"));
    assert_eq!(failure["category"], category, "{args:?}\n{failure}");
}

#[test]
fn missing_archive_reports_not_found() {
    let workspace = tempfile::tempdir().expect("working directory");
    let output = workspace.path().to_str().expect("output directory path");
    assert_failure(
        workspace.path(),
        &["process", "missing.zip", output],
        "not_found",
        "Archive input must be a file: missing.zip",
    );
}

#[test]
fn malformed_archive_remains_invalid_input() {
    let workspace = tempfile::tempdir().expect("working directory");
    let output = workspace.path().to_str().expect("output directory path");
    fs::write(workspace.path().join("malformed.zip"), "not a zip").expect("write malformed archive");
    assert_failure(
        workspace.path(),
        &["process", "malformed.zip", output],
        "invalid_input",
        "invalid Zip archive",
    );
}

#[test]
fn host_add_without_keystore_password_reports_keystore_failed() {
    let workspace = tempfile::tempdir().expect("working directory");
    assert_failure(
        workspace.path(),
        &[
            "host",
            "add",
            "example",
            "http://localhost:9200",
            "--app",
            "elasticsearch",
            "--secret",
            "example-secret",
        ],
        "keystore_failed",
        "ESDIAG_KEYSTORE_PASSWORD is not set and no interactive terminal is available.",
    );
}

#[test]
fn host_update_without_keystore_password_reports_keystore_failed() {
    let workspace = tempfile::tempdir().expect("working directory");
    let config_dir = workspace.path().join(".esdiag");
    fs::create_dir(&config_dir).expect("create config directory");
    let hosts_file = config_dir.join("hosts.yml");
    let hosts = "example:\n  auth: NoAuth\n  app: Elasticsearch\n  url: http://localhost:9200\n";
    fs::write(&hosts_file, hosts).expect("write existing host");
    assert_failure(
        workspace.path(),
        &["host", "update", "example", "--secret", "example-secret"],
        "keystore_failed",
        "ESDIAG_KEYSTORE_PASSWORD is not set and no interactive terminal is available.",
    );
    assert_eq!(fs::read_to_string(hosts_file).expect("read existing host"), hosts);
}
