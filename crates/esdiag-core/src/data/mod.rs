// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

/// Elastic Stack application components (the application axis)
mod application;
/// Local non-secret workflow preferences
mod application_config;
/// Authentication methods
mod auth;
/// Where a saved host's credential comes from
mod credential;
/// Symbolic Elastic CLI context targets and resolution
mod elastic_context;
/// Names that select a saved host, template host, or Elastic CLI context
mod host_reference;
/// Encrypted secret storage
mod keystore;
/// Manage saving and loading hosts from a YAML file
mod known_host;
/// Canonical Elasticsearch and Kibana output-deployment resolution
mod output_deployment;
/// Deployment platforms (the platform axis)
mod platform;
/// Saved job configurations
pub mod saved_jobs;
/// Application Settings
pub mod settings;
/// Universal resource identifiers
mod uri;

pub use application::Application;
pub use application_config::{ApplicationConfig, JobConfig, LogsConfig, OnboardingWorkflow, OutputConfig};
pub use auth::{Auth, AuthType};
pub use credential::Credential;
pub(crate) use elastic_context::ElasticContextTarget;
pub use elastic_context::ElasticOutputContext;
pub use host_reference::HostReference;
#[cfg(all(feature = "server", feature = "keystore"))]
pub use keystore::get_active_unlock_keystore_password;
#[cfg(all(feature = "server", feature = "keystore"))]
pub use keystore::list_secret_entries;
pub use keystore::{
    BasicSecret, KeystoreLocked, SecretAlreadyExists, SecretAuth, SecretEntry, UnlockLease, UnlockStatus, add_secret,
    authenticate, clear_unlock_lease, create_keystore, default_unlock_ttl, enable_keystore_password_prompt,
    get_keystore_password, get_keystore_path, get_password_for_secret_commands, get_secret, get_unlock_path,
    get_unlock_status, keystore_exists, list_secret_names, parse_unlock_ttl, read_unlock_lease, remove_secret,
    resolve_secret_auth, rotate_keystore_password, update_secret, upsert_secret_auth,
    validate_existing_keystore_password, with_scoped_keystore_password, write_unlock_lease,
};
#[cfg(feature = "test-support")]
pub use known_host::write_hosts_yml_for_tests;
pub use known_host::{
    CredentialDirection, ElasticCloud, HostRole, HostRoute, KnownHost, KnownHostBuilder, KnownHostCliUpdate,
    ResolvedKnownHost, embeds_url_userinfo,
};
pub use output_deployment::{OutputDeployment, OutputDeploymentSource, output_auth_from, runtime_output_is_declared};
pub use platform::Platform;
pub use saved_jobs::{
    CollectMode, CollectSource, DraftTargetAvailability, Job, JobBuilder, JobDraft, JobDraftCollect, JobDraftProcess,
    JobDraftSend, JobOutput, JobProcessSelection, JobSignals, JobSignalsCollect, JobSignalsProcess, JobSignalsSend,
    NeedsAction, NeedsCollect, ProcessMode, SavedJobs, SendMode, load_saved_jobs, load_saved_jobs_async,
    save_saved_jobs, with_saved_jobs_async,
};
pub use settings::{LegacySettingsMigration, Settings};
pub use uri::Uri;

use crate::env;
use eyre::{Result, eyre};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

pub fn collect_application(app: Option<Application>) -> Result<Application> {
    match app {
        Some(
            application @ (Application::Elasticsearch | Application::Kibana | Application::Logstash | Application::Ece),
        ) => Ok(application),
        Some(Application::Agent) => Err(eyre!(
            "Collect is out of scope by design for Elastic Agent. Elastic Agent provides its own diagnostic bundle; acquire it through CLI `process` input or a Web UI submission."
        )),
        None => Err(eyre!(
            "Collect is out of scope by design for Kubernetes platform targets (ECK and KubernetesPlatform). Load the platform-generated bundle through CLI `process` input or a Web UI submission; only Elasticsearch, Kibana, Logstash, and ECE support API collection."
        )),
    }
}

pub fn is_collectable_app(app: Option<Application>) -> bool {
    matches!(
        app,
        Some(Application::Elasticsearch | Application::Kibana | Application::Logstash | Application::Ece)
    )
}

/// Default file log retention window in days.
pub const DEFAULT_LOGS_RETENTION_DAYS: u32 = 30;

/// File name of the legacy per-run log written to the `last_run` directory.
pub const RUN_LOG: &str = "esdiag.log";

/// Path of `filename` inside the `last_run` directory, creating the directory.
pub fn last_run_path(filename: &str) -> Result<PathBuf> {
    let path = env::runtime_config_dir()?.join("last_run").join(filename);
    std::fs::create_dir_all(path.parent().expect("last_run directory"))?;
    Ok(path)
}

/// Returns the default directory for opt-in daily file logs (`~/.esdiag/logs`,
/// respecting `ESDIAG_HOME`).
pub fn default_logs_dir() -> Result<PathBuf> {
    Ok(env::runtime_config_dir()?.join("logs"))
}

/// Resolves the configured file logging directory.
///
/// Precedence:
/// 1. `ESDIAG_LOGS_PATH` environment variable (empty/whitespace explicitly disables).
/// 2. `logs.path` in `~/.esdiag/esdiag.yml`.
/// 3. `None` (file logging disabled by default).
pub fn resolve_logs_dir() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("ESDIAG_LOGS_PATH") {
        let trimmed = raw.to_string_lossy();
        if trimmed.trim().is_empty() {
            return None;
        }
        return Some(PathBuf::from(raw));
    }
    ApplicationConfig::load()
        .ok()
        .and_then(|config| config.logs.path)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Resolves the configured file log retention window in days.
///
/// Precedence:
/// 1. `ESDIAG_LOGS_RETENTION_DAYS` (positive integer; invalid/zero warns and falls back).
/// 2. `logs.retention_days` in `~/.esdiag/esdiag.yml` (if positive).
/// 3. [`DEFAULT_LOGS_RETENTION_DAYS`] (30 days).
pub fn resolve_logs_retention_days() -> u32 {
    if let Ok(raw) = std::env::var("ESDIAG_LOGS_RETENTION_DAYS") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            match trimmed.parse::<u32>() {
                Ok(days) if days > 0 => return days,
                _ => {
                    eprintln!(
                        "Invalid ESDIAG_LOGS_RETENTION_DAYS value '{trimmed}'; falling back to configured or default retention"
                    );
                }
            }
        }
    }
    ApplicationConfig::load()
        .ok()
        .and_then(|config| config.logs.retention_days)
        .filter(|&days| days > 0)
        .unwrap_or(DEFAULT_LOGS_RETENTION_DAYS)
}

/// Returns the daily log filename for `date`: `esdiag-YYYY-MM-DD.log`.
pub fn daily_log_filename(date: chrono::NaiveDate) -> String {
    format!("esdiag-{}.log", date.format("%Y-%m-%d"))
}

/// Opens the daily log file `dir/esdiag-YYYY-MM-DD.log` for appending, creating
/// `dir` if needed and enforcing owner-only (`0600` on Unix) permissions.
///
/// On Unix, acquires a shared advisory lock and verifies the inode still
/// matches the pathname so concurrent processes cannot compress or unlink the
/// file while this handle is open. On Windows, open handles already coordinate
/// via OS share modes without blocking writes on the handle itself.
pub fn open_daily_log_file(dir: &Path, date: chrono::NaiveDate) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(daily_log_filename(date));
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        for _ in 0..8 {
            let mut options = OpenOptions::new();
            options.mode(0o600);
            let file = options.create(true).append(true).open(&path)?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.lock_shared()?;
            if locked_handle_matches_path(&file, &path)? {
                return Ok(file);
            }
        }
        Err(eyre::eyre!(
            "Daily log file '{}' was concurrently rotated while opening",
            path.display()
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Allow concurrent readers and writers while preventing rename/delete
        // (`FILE_SHARE_DELETE` omitted) so maintenance atomically skips active
        // daily logs via `ERROR_SHARING_VIOLATION`.
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)?;
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(file)
    }
}

#[cfg(unix)]
fn locked_handle_matches_path(file: &std::fs::File, path: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let handle_meta = file.metadata()?;
    match std::fs::metadata(path) {
        Ok(path_meta) => Ok(handle_meta.dev() == path_meta.dev() && handle_meta.ino() == path_meta.ino()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// Opens the run log for appending, optionally truncating it first. The log is
/// owner-only even when an earlier file had broader permissions.
pub fn open_run_log(truncate: bool) -> Result<std::fs::File> {
    let path = last_run_path(RUN_LOG)?;
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.create(true);
    if truncate {
        options.clone().write(true).truncate(true).open(&path)?;
    }
    let file = options.append(true).open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Save an arbitrary serializable object to a file
pub fn save_file<T: Serialize>(filename: &str, content: &T) -> Result<()> {
    let home_file = last_run_path(filename)?;
    let mut file = OpenOptions::new().create(true).append(true).open(home_file)?;
    let body = serde_json::to_string(&content)?;
    file.write_all(body.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(())
}

/// The standard deserializer from serde_json does not deserializing u64 from
/// strings. Unfortunately the _settings API frequently wraps numbers in quotes.
pub fn u64_from_string<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Value = Deserialize::deserialize(deserializer)?;

    match value {
        Value::Number(num) => Ok(num.as_u64()),
        Value::String(s) => Ok(s.parse::<u64>().ok()),
        Value::Null => Ok(None),
        _ => Err(serde::de::Error::custom(
            "expected a number or a string representing a number",
        )),
    }
}

/// The standard deserializer from serde_json does not deserializing i64 from
/// strings. Unfortunately the _settings API frequently wraps numbers in quotes.
pub fn i64_from_string<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Value = Deserialize::deserialize(deserializer)?;

    match value {
        Value::Number(num) => Ok(num.as_i64()),
        Value::String(s) => Ok(s.parse::<i64>().ok()),
        Value::Null => Ok(None),
        _ => Err(serde::de::Error::custom(
            "expected a number or a string representing a number",
        )),
    }
}

pub fn map_as_vec_entries<'de, D, T>(deserializer: D) -> Result<Vec<(String, T)>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct MapVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T> serde::de::Visitor<'de> for MapVisitor<T>
    where
        T: Deserialize<'de>,
    {
        type Value = Vec<(String, T)>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a map")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut values = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some(key) = map.next_key()? {
                let value = map.next_value()?;
                values.push((key, value));
            }
            Ok(values)
        }
    }

    deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
}

pub fn option_map_as_vec_entries<'de, D, T>(deserializer: D) -> Result<Option<Vec<(String, T)>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct OptionMapVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T> serde::de::Visitor<'de> for OptionMapVisitor<T>
    where
        T: Deserialize<'de>,
    {
        type Value = Option<Vec<(String, T)>>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("an optional map")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            map_as_vec_entries(deserializer).map(Some)
        }
    }

    deserializer.deserialize_option(OptionMapVisitor(std::marker::PhantomData))
}

#[cfg(test)]
mod tests {
    use super::{Application, collect_application};

    #[test]
    fn save_file_creates_missing_last_run_and_appends_records() {
        let mut env = crate::TestEnv::new();
        let home = env.tmp.path().join("new-runtime-home");
        env.set_path("ESDIAG_HOME", home.clone());
        super::save_file("report.json", &serde_json::json!({"id":1})).unwrap();
        super::save_file("report.json", &serde_json::json!({"id":2})).unwrap();
        let contents = std::fs::read_to_string(home.join("last_run/report.json")).unwrap();
        let records: Vec<serde_json::Value> = contents
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records, vec![serde_json::json!({"id":1}), serde_json::json!({"id":2})]);
    }

    #[cfg(unix)]
    #[test]
    fn open_run_log_tightens_existing_permissions() {
        use std::{io::Write, os::unix::fs::PermissionsExt};

        let mut env = crate::TestEnv::new();
        let home = env.tmp.path().join("run-log-home");
        env.set_path("ESDIAG_HOME", home.clone());
        let log = home.join("last_run").join(super::RUN_LOG);
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "previous run\n").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();

        super::open_run_log(false).unwrap().write_all(b"appended\n").unwrap();
        assert_eq!(std::fs::metadata(&log).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "previous run\nappended\n");

        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        super::open_run_log(true).unwrap();
        assert_eq!(std::fs::metadata(&log).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "");
    }

    #[test]
    fn collect_application_accepts_every_api_collectable_application() {
        for application in [
            Application::Elasticsearch,
            Application::Kibana,
            Application::Logstash,
            Application::Ece,
        ] {
            assert_eq!(
                collect_application(Some(application)).expect("collectable application"),
                application
            );
        }
    }

    #[test]
    fn collect_application_refuses_non_collectable_targets_as_by_design() {
        for application in [Some(Application::Agent), None] {
            let error = collect_application(application)
                .expect_err("non-collectable target must be rejected")
                .to_string();
            assert!(error.contains("out of scope by design"));
            assert!(error.contains("CLI `process` input"));
            assert!(error.contains("Web UI submission"));
            assert!(!error.contains("not yet implemented"));
        }
    }

    #[test]
    fn resolve_logs_dir_defaults_to_none_and_respects_precedence() {
        let mut env = crate::TestEnv::new();
        env.remove("ESDIAG_LOGS_PATH");
        assert_eq!(super::resolve_logs_dir(), None);

        let mut config = super::ApplicationConfig::new();
        let config_dir = env.tmp.path().join("config-logs");
        config.logs.path = Some(config_dir.clone());
        config.save().unwrap();
        assert_eq!(super::resolve_logs_dir(), Some(config_dir));

        let env_dir = env.tmp.path().join("env-logs");
        env.set_path("ESDIAG_LOGS_PATH", env_dir.clone());
        assert_eq!(super::resolve_logs_dir(), Some(env_dir));

        env.set("ESDIAG_LOGS_PATH", "");
        assert_eq!(super::resolve_logs_dir(), None);
    }

    #[test]
    fn resolve_logs_retention_days_defaults_to_30_and_respects_precedence() {
        let mut env = crate::TestEnv::new();
        env.remove("ESDIAG_LOGS_RETENTION_DAYS");
        assert_eq!(super::resolve_logs_retention_days(), 30);

        let mut config = super::ApplicationConfig::new();
        config.logs.retention_days = Some(14);
        config.save().unwrap();
        assert_eq!(super::resolve_logs_retention_days(), 14);

        env.set("ESDIAG_LOGS_RETENTION_DAYS", "7");
        assert_eq!(super::resolve_logs_retention_days(), 7);

        env.set("ESDIAG_LOGS_RETENTION_DAYS", "0");
        assert_eq!(super::resolve_logs_retention_days(), 14);

        let mut default_cfg = super::ApplicationConfig::new();
        default_cfg.logs.retention_days = None;
        default_cfg.save().unwrap();
        assert_eq!(super::resolve_logs_retention_days(), 30);
    }

    #[test]
    fn default_logs_dir_respects_esdiag_home() {
        let mut env = crate::TestEnv::new();
        let home = env.tmp.path().join("custom-home");
        env.set_path("ESDIAG_HOME", home.clone());
        assert_eq!(super::default_logs_dir().unwrap(), home.join("logs"));
    }

    #[test]
    fn open_daily_log_file_appends_through_handle_and_clone() {
        use std::io::Write;

        let env = crate::TestEnv::new();
        let dir = env.tmp.path().join("daily-logs");
        let date = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        let expected = dir.join("esdiag-2026-11-24.log");

        {
            let mut first = super::open_daily_log_file(&dir, date).unwrap();
            first.write_all(b"first\n").unwrap();
            let mut cloned = first.try_clone().unwrap();
            cloned.write_all(b"cloned\n").unwrap();
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&expected, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        super::open_daily_log_file(&dir, date)
            .unwrap()
            .write_all(b"second\n")
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&expected).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(std::fs::read_to_string(&expected).unwrap(), "first\ncloned\nsecond\n");
    }
}
