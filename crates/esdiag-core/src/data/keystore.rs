// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use super::{KnownHost, load_saved_jobs};
use crate::cli_output::{CategorizeFailure, CategorizedError, CliFailureCategory};
use crate::env::ESDIAG_KEYSTORE_PASSWORD;
use aes_gcm_siv::{
    Aes256GcmSiv, Nonce,
    aead::{Aead, KeyInit},
};
use base64::Engine;
use eyre::{Result, eyre};
use pbkdf2::pbkdf2_hmac;
use redact::{Secret, serde::expose_secret};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    env,
    fs::{File, OpenOptions},
    future::Future,
    io::{BufReader, BufWriter, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(not(debug_assertions))]
const KDF_ROUNDS: u32 = 100_000;
#[cfg(debug_assertions)]
const KDF_ROUNDS: u32 = 1_000;
#[cfg(not(debug_assertions))]
const MIN_KDF_ROUNDS: u32 = 100_000;
#[cfg(debug_assertions)]
const MIN_KDF_ROUNDS: u32 = 1_000;
const MAX_KDF_ROUNDS: u32 = 1_000_000;
const KDF_ALGORITHM: &str = "pbkdf2-sha256";
const KEY_SIZE: usize = 32;
const SALT_SIZE: usize = 16;
const NONCE_SIZE: usize = 12;
const ENCRYPTED_ENVELOPE_VERSION: u8 = 2;
// ADR-0011/0012 keep this as the User-mode file backend for now; OS-native
// custody is intentionally deferred to a future backend ADR.
const KEYSTORE_FILE: &str = "secrets.yml";
const UNLOCK_FILE: &str = "keystore.unlock";
const DEFAULT_UNLOCK_TTL_SECS: u64 = 24 * 60 * 60;
const MAX_UNLOCK_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const MINIMAL_UNLOCK_CONTEXT: &str = "esdiag-keystore-unlock";

tokio::task_local! {
    static SCOPED_KEYSTORE_PASSWORD: Secret<String>;
}

static KEYSTORE_PASSWORD_PROMPT_ENABLED: AtomicBool = AtomicBool::new(false);
static PROMPTED_KEYSTORE_PASSWORD: Mutex<Option<Secret<String>>> = Mutex::new(None);

/// Secret-bearing types wrap their credential material in [`Secret`], whose
/// `Debug` renders a redaction marker (ADR-0011). Serialization is opt-in per
/// field via `expose_secret`, which is what makes the write path to the
/// encrypted envelope below the only place these values leave the wrapper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecretAuth {
    ApiKey {
        #[serde(serialize_with = "expose_secret")]
        apikey: Secret<String>,
    },
    Basic {
        username: String,
        #[serde(serialize_with = "expose_secret")]
        password: Secret<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BasicSecret {
    pub username: String,
    #[serde(serialize_with = "expose_secret")]
    pub password: Secret<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SecretEntry {
    #[serde(
        rename = "ApiKey",
        skip_serializing_if = "Option::is_none",
        serialize_with = "expose_secret"
    )]
    pub apikey: Option<Secret<String>>,
    #[serde(rename = "Basic", skip_serializing_if = "Option::is_none")]
    pub basic: Option<BasicSecret>,
}

impl SecretAuth {
    /// Wraps an API key that arrived as plaintext from a CLI flag, a form
    /// field, or the decrypted keystore.
    pub fn apikey(apikey: impl Into<String>) -> Self {
        Self::ApiKey {
            apikey: Secret::new(apikey.into()),
        }
    }

    /// As [`SecretAuth::apikey`], for a username and password pair.
    pub fn basic(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::Basic {
            username: username.into(),
            password: Secret::new(password.into()),
        }
    }
}

impl SecretEntry {
    pub fn is_empty(&self) -> bool {
        self.apikey.is_none() && self.basic.is_none()
    }

    pub fn upsert_auth(&mut self, auth: SecretAuth) {
        match auth {
            SecretAuth::ApiKey { apikey } => self.apikey = Some(apikey),
            SecretAuth::Basic { username, password } => {
                self.basic = Some(BasicSecret { username, password });
            }
        }
    }

    pub fn remove_auth(&mut self, auth: &SecretAuth) {
        match auth {
            SecretAuth::ApiKey { .. } => self.apikey = None,
            SecretAuth::Basic { .. } => self.basic = None,
        }
    }

    pub fn resolve_auth(&self) -> Option<SecretAuth> {
        if let Some(apikey) = &self.apikey {
            return Some(SecretAuth::ApiKey { apikey: apikey.clone() });
        }
        self.basic.as_ref().map(|basic| SecretAuth::Basic {
            username: basic.username.clone(),
            password: basic.password.clone(),
        })
    }

    pub fn contains_auth(&self, auth: &SecretAuth) -> bool {
        match auth {
            SecretAuth::ApiKey { apikey } => self.apikey.as_ref() == Some(apikey),
            SecretAuth::Basic { username, password } => self
                .basic
                .as_ref()
                .is_some_and(|b| b.username == *username && b.password == *password),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct KeystoreData {
    version: u8,
    secrets: BTreeMap<String, SecretEntry>,
}

impl Default for KeystoreData {
    fn default() -> Self {
        Self {
            version: 1,
            secrets: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EncryptedKeystore {
    version: u8,
    #[serde(default)]
    kdf: KdfParams,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct UnlockLeaseData {
    version: u8,
    expires_at_epoch: i64,
    #[serde(serialize_with = "expose_secret")]
    password: Secret<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EncryptedUnlockLease {
    version: u8,
    #[serde(default)]
    kdf: KdfParams,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct KdfParams {
    #[serde(default = "default_kdf_algorithm")]
    algorithm: String,
    #[serde(default = "default_kdf_rounds")]
    rounds: u32,
}

impl KdfParams {
    fn current() -> Self {
        Self {
            algorithm: KDF_ALGORITHM.to_string(),
            rounds: KDF_ROUNDS,
        }
    }
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            algorithm: KDF_ALGORITHM.to_string(),
            rounds: KDF_ROUNDS,
        }
    }
}

fn default_kdf_algorithm() -> String {
    KDF_ALGORITHM.to_string()
}

fn default_kdf_rounds() -> u32 {
    KDF_ROUNDS
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlockStatus {
    pub keystore_exists: bool,
    pub unlock_active: bool,
    pub expires_at_epoch: Option<i64>,
    pub unlock_path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct UnlockLease {
    pub expires_at_epoch: i64,
    password: Secret<String>,
}

impl UnlockLease {
    /// The keystore password this grant carries. Every caller hands it straight
    /// to the keystore's own key derivation, which is the mediated use ADR-0012
    /// describes: the grant unlocks *use*, and nothing returns it to a caller
    /// outside this crate.
    pub(crate) fn password(&self) -> &str {
        self.password.expose_secret()
    }
}

fn current_epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_secs() as i64
}

fn get_home_dir() -> Result<String> {
    match std::env::consts::OS {
        "windows" => env::var("USERPROFILE").map_err(Into::into),
        "linux" | "macos" => env::var("HOME").map_err(Into::into),
        os => Err(eyre!("Unknown home directory for operating system: {os}")),
    }
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| eyre!("Path '{}' has no parent directory", path.display()))?;
    if parent.as_os_str().is_empty() || parent == Path::new(".") {
        return Ok(());
    }
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn secure_output_file(path: &Path) -> Result<File> {
    ensure_parent_dir(path)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

fn temp_output_path(path: &Path) -> Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| eyre!("Path '{}' has no parent directory", path.display()))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| eyre!("Path '{}' has no file name", path.display()))?
        .to_string_lossy();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_nanos();
    Ok(parent.join(format!(".{file_name}.tmp-{}-{unique}", std::process::id())))
}

/// `std::fs::rename` replaces an existing destination on every platform
/// (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` on Windows), so readers
/// always see either the old file or the new one, never a missing path.
fn replace_file_atomic(path: &Path, temp_path: &Path) -> Result<()> {
    std::fs::rename(temp_path, path)?;
    Ok(())
}

pub(crate) fn write_yaml_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temp_path = temp_output_path(path)?;
    let write_result = (|| -> Result<()> {
        let file = secure_output_file(&temp_path)?;
        let mut writer = BufWriter::new(file);
        yaml_serde::to_writer(&mut writer, value)?;
        writer.flush()?;
        drop(writer);
        replace_file_atomic(path, &temp_path)
    })();
    if write_result.is_err() && temp_path.exists() {
        let _ = std::fs::remove_file(&temp_path);
    }
    write_result
}

pub fn get_keystore_path() -> Result<PathBuf> {
    if let Ok(path) = env::var("ESDIAG_KEYSTORE") {
        return Ok(PathBuf::from(path));
    }
    let home_dir = get_home_dir()?;
    let esdiag_dir = PathBuf::from(home_dir).join(".esdiag");
    if !esdiag_dir.exists() {
        std::fs::create_dir_all(&esdiag_dir)?;
    }
    Ok(esdiag_dir.join(KEYSTORE_FILE))
}

pub fn get_unlock_path() -> Result<PathBuf> {
    let keystore_path = get_keystore_path()?;
    let parent = keystore_path.parent().ok_or_else(|| {
        CategorizedError::new(
            CliFailureCategory::KeystoreFailed,
            format!("Keystore path '{}' has no parent directory", keystore_path.display()),
        )
    })?;
    Ok(parent.join(UNLOCK_FILE))
}

pub fn default_unlock_ttl() -> Duration {
    Duration::from_secs(DEFAULT_UNLOCK_TTL_SECS)
}

pub fn parse_unlock_ttl(input: &str) -> Result<Duration> {
    if input.len() < 2 {
        return Err(eyre!(
            "Invalid unlock TTL '{input}'. Use an integer followed by m, h, or d."
        ));
    }
    let (value, suffix) = input.split_at(input.len() - 1);
    let value: u64 = value
        .parse()
        .map_err(|_| eyre!("Invalid unlock TTL '{input}'. Use an integer followed by m, h, or d."))?;
    let seconds = match suffix {
        "m" => value.saturating_mul(60),
        "h" => value.saturating_mul(60 * 60),
        "d" => value.saturating_mul(24 * 60 * 60),
        _ => {
            return Err(eyre!(
                "Invalid unlock TTL '{input}'. Use an integer followed by m, h, or d."
            ));
        }
    };
    if seconds == 0 {
        return Err(eyre!("Unlock TTL must be greater than zero."));
    }
    if seconds > MAX_UNLOCK_TTL_SECS {
        return Err(eyre!("Unlock TTL may not exceed 30d."));
    }
    Ok(Duration::from_secs(seconds))
}

fn parse_secret_auth(username: Option<String>, password: Option<String>, apikey: Option<String>) -> Result<SecretAuth> {
    match (apikey, username, password) {
        (Some(apikey), None, None) => Ok(SecretAuth::apikey(apikey)),
        (None, Some(username), Some(password)) => Ok(SecretAuth::basic(username, password)),
        _ => Err(
            CategorizedError::invalid_input("Invalid secret auth: use either --apikey or --user with --password")
                .into(),
        ),
    }
}

fn unlock_context_material() -> Result<String> {
    let user = env::var("USER")
        .or_else(|_| env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown-user".to_string());
    let home = get_home_dir()?;
    let keystore = get_keystore_path()?;
    let host = env::var("HOSTNAME")
        .or_else(|_| env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown-host".to_string());
    Ok(format!(
        "{MINIMAL_UNLOCK_CONTEXT}:{}:{user}:{home}:{host}:{}",
        std::env::consts::OS,
        keystore.display()
    ))
}

fn validate_kdf_params(params: &KdfParams) -> Result<()> {
    if params.algorithm != KDF_ALGORITHM {
        return Err(eyre!("Unsupported KDF algorithm '{}'", params.algorithm));
    }
    if params.rounds == 0 {
        return Err(eyre!("KDF rounds must be greater than zero"));
    }
    if params.rounds < MIN_KDF_ROUNDS {
        return Err(eyre!(
            "KDF rounds {} are below the minimum readable value {}",
            params.rounds,
            MIN_KDF_ROUNDS
        ));
    }
    if params.rounds > MAX_KDF_ROUNDS {
        return Err(eyre!(
            "KDF rounds {} exceed the maximum supported value {}",
            params.rounds,
            MAX_KDF_ROUNDS
        ));
    }
    Ok(())
}

fn derive_context_key(context: &str, salt: &[u8], params: &KdfParams) -> Result<[u8; KEY_SIZE]> {
    validate_kdf_params(params)?;
    let mut key = [0_u8; KEY_SIZE];
    pbkdf2_hmac::<Sha256>(context.as_bytes(), salt, params.rounds, &mut key);
    Ok(key)
}

fn encrypt_unlock_lease(data: &UnlockLeaseData) -> Result<EncryptedUnlockLease> {
    let salt = rand::random::<[u8; SALT_SIZE]>();
    let nonce = rand::random::<[u8; NONCE_SIZE]>();
    let kdf = KdfParams::current();
    let key = derive_context_key(&unlock_context_material()?, &salt, &kdf)?;
    let plaintext = yaml_serde::to_string(data)?;
    let cipher = Aes256GcmSiv::new_from_slice(&key)?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
        .map_err(|_| eyre!("Failed to encrypt unlock lease"))?;
    Ok(EncryptedUnlockLease {
        version: ENCRYPTED_ENVELOPE_VERSION,
        kdf,
        salt: base64::engine::general_purpose::STANDARD.encode(salt),
        nonce: base64::engine::general_purpose::STANDARD.encode(nonce),
        ciphertext: base64::engine::general_purpose::STANDARD.encode(ciphertext),
    })
}

fn decrypt_unlock_lease(encrypted: EncryptedUnlockLease) -> Result<UnlockLeaseData> {
    if !matches!(encrypted.version, 1 | ENCRYPTED_ENVELOPE_VERSION) {
        return Err(eyre!("Unsupported unlock lease version {}", encrypted.version));
    }
    let salt = base64::engine::general_purpose::STANDARD.decode(encrypted.salt)?;
    let nonce = base64::engine::general_purpose::STANDARD.decode(encrypted.nonce)?;
    let ciphertext = base64::engine::general_purpose::STANDARD.decode(encrypted.ciphertext)?;
    if salt.len() != SALT_SIZE {
        return Err(eyre!(
            "Invalid unlock lease salt length {}, expected {}",
            salt.len(),
            SALT_SIZE
        ));
    }
    if nonce.len() != NONCE_SIZE {
        return Err(eyre!(
            "Invalid unlock lease nonce length {}, expected {}",
            nonce.len(),
            NONCE_SIZE
        ));
    }
    let key = derive_context_key(&unlock_context_material()?, &salt, &encrypted.kdf)?;
    let cipher = Aes256GcmSiv::new_from_slice(&key)?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
        .map_err(|_| eyre!("Failed to decrypt unlock lease"))?;
    Ok(yaml_serde::from_slice(&plaintext)?)
}

fn remove_unlock_file_best_effort(path: &Path, reason: &str) {
    if !path.exists() {
        return;
    }
    if let Err(err) = std::fs::remove_file(path) {
        tracing::warn!("Failed to delete {} unlock lease '{}': {}", reason, path.display(), err);
    }
}

pub fn read_unlock_lease() -> Result<Option<UnlockLease>> {
    let path = get_unlock_path()?;
    if !path.is_file() {
        return Ok(None);
    }
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) => {
            tracing::warn!("Failed to read unlock lease '{}': {}", path.display(), err);
            return Ok(None);
        }
    };
    let reader = BufReader::new(file);
    let encrypted: EncryptedUnlockLease = match yaml_serde::from_reader(reader) {
        Ok(data) => data,
        Err(err) => {
            tracing::warn!("Invalid unlock lease '{}': {}", path.display(), err);
            return Ok(None);
        }
    };
    let lease = match decrypt_unlock_lease(encrypted) {
        Ok(lease) => lease,
        Err(err) => {
            tracing::warn!("Invalid unlock lease '{}': {}", path.display(), err);
            return Ok(None);
        }
    };
    if lease.version != 1 {
        tracing::warn!(
            "Unsupported unlock lease version {} in '{}'",
            lease.version,
            path.display()
        );
        return Ok(None);
    }
    if lease.expires_at_epoch <= current_epoch_seconds() {
        remove_unlock_file_best_effort(&path, "expired");
        return Ok(None);
    }
    Ok(Some(UnlockLease {
        expires_at_epoch: lease.expires_at_epoch,
        password: lease.password,
    }))
}

fn write_unlock_lease_until(keystore_password: &str, expires_at_epoch: i64) -> Result<PathBuf> {
    let data = UnlockLeaseData {
        version: 1,
        expires_at_epoch,
        password: Secret::new(keystore_password.to_string()),
    };
    let envelope = encrypt_unlock_lease(&data)?;
    let path = get_unlock_path()?;
    write_yaml_atomic(&path, &envelope)?;
    Ok(path)
}

pub fn write_unlock_lease(keystore_password: &str, ttl: Duration) -> Result<PathBuf> {
    let now = current_epoch_seconds();
    let ttl_secs_i64 = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
    let expires_at_epoch = now.saturating_add(ttl_secs_i64);
    write_unlock_lease_until(keystore_password, expires_at_epoch)
}

pub fn clear_unlock_lease() -> Result<bool> {
    let path = get_unlock_path()?;
    if !path.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

pub fn get_unlock_status() -> Result<UnlockStatus> {
    let unlock_path = get_unlock_path()?;
    let lease = read_unlock_lease()?;
    let keystore_exists = get_keystore_path()?.is_file();
    let lease = if keystore_exists {
        if let Some(lease) = lease {
            if validate_existing_keystore_password(lease.password()).is_ok() {
                Some(lease)
            } else {
                remove_unlock_file_best_effort(&unlock_path, "stale");
                None
            }
        } else {
            None
        }
    } else {
        if lease.is_some() {
            remove_unlock_file_best_effort(&unlock_path, "absent keystore");
        }
        None
    };
    Ok(UnlockStatus {
        keystore_exists,
        unlock_active: lease.is_some(),
        expires_at_epoch: lease.as_ref().map(|lease| lease.expires_at_epoch),
        unlock_path,
    })
}

/// Allows [`get_keystore_password`] to prompt on an interactive terminal when the
/// keystore is locked. Only foreground CLI commands may enable this; a server
/// runtime would block request handling on the terminal that launched it.
pub fn enable_keystore_password_prompt() {
    KEYSTORE_PASSWORD_PROMPT_ENABLED.store(true, Ordering::Relaxed);
}

pub fn get_keystore_password() -> Result<Secret<String>> {
    get_keystore_password_with_prompt(
        KEYSTORE_PASSWORD_PROMPT_ENABLED.load(Ordering::Relaxed)
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal(),
        &PROMPTED_KEYSTORE_PASSWORD,
        prompt_keystore_password,
    )
}

fn prompt_keystore_password(prompt: &str) -> Result<Secret<String>> {
    Ok(Secret::new(rpassword::prompt_password(prompt)?))
}

fn get_keystore_password_with_prompt<F>(
    interactive: bool,
    prompted: &Mutex<Option<Secret<String>>>,
    prompt_fn: F,
) -> Result<Secret<String>>
where
    F: FnOnce(&str) -> Result<Secret<String>>,
{
    if let Ok(password) = SCOPED_KEYSTORE_PASSWORD.try_with(Clone::clone) {
        return Ok(password);
    }
    if let Ok(password) = env::var(ESDIAG_KEYSTORE_PASSWORD) {
        return Ok(Secret::new(password));
    }
    if let Some(lease) = read_unlock_lease()? {
        let unlock_path = get_unlock_path()?;
        if !keystore_exists()? {
            remove_unlock_file_best_effort(&unlock_path, "absent keystore");
        } else if validate_existing_keystore_password(lease.password()).is_ok() {
            return Ok(lease.password.clone());
        } else {
            remove_unlock_file_best_effort(&unlock_path, "stale");
        }
    }
    if interactive && keystore_exists()? {
        // Held across the prompt so concurrent secret lookups wait for one answer.
        let mut prompted = prompted
            .lock()
            .map_err(|_| eyre!("keystore password prompt state is poisoned"))?;
        if let Some(password) = prompted.as_ref() {
            return Ok(password.clone());
        }
        let password = prompt_fn("Keystore is locked. Enter keystore password: ")?;
        validate_existing_keystore_password(password.expose_secret())?;
        *prompted = Some(password.clone());
        return Ok(password);
    }
    Err(KeystoreLocked { secret_id: None }.into())
}

/// No keystore password is available without prompting: no scoped password,
/// no `ESDIAG_KEYSTORE_PASSWORD`, and no valid unlock lease.
#[derive(Debug, Clone)]
pub struct KeystoreLocked {
    /// The host secret that needed the password, when known.
    pub secret_id: Option<String>,
}

impl std::fmt::Display for KeystoreLocked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(secret_id) = &self.secret_id {
            write!(formatter, "Host references secret '{secret_id}' but ")?;
        }
        write!(
            formatter,
            "{ESDIAG_KEYSTORE_PASSWORD} is not set and no valid unlock lease is available; cannot decrypt secrets from keystore."
        )
    }
}

impl std::error::Error for KeystoreLocked {}

#[cfg(all(feature = "server", feature = "keystore"))]
pub fn get_active_unlock_keystore_password() -> Result<Option<Secret<String>>> {
    Ok(read_unlock_lease()?.map(|lease| lease.password))
}

pub async fn with_scoped_keystore_password<F>(keystore_password: Secret<String>, future: F) -> F::Output
where
    F: Future,
{
    SCOPED_KEYSTORE_PASSWORD.scope(keystore_password, future).await
}

fn get_password_for_secret_commands_with_prompt<F>(interactive: bool, prompt_fn: F) -> Result<Secret<String>>
where
    F: FnOnce(&str) -> Result<Secret<String>>,
{
    if let Ok(password) = env::var(ESDIAG_KEYSTORE_PASSWORD) {
        return Ok(Secret::new(password));
    }
    if let Some(lease) = read_unlock_lease()? {
        let unlock_path = get_unlock_path()?;
        if !keystore_exists()? {
            remove_unlock_file_best_effort(&unlock_path, "absent keystore");
        } else if validate_existing_keystore_password(lease.password()).is_ok() {
            return Ok(lease.password.clone());
        } else {
            remove_unlock_file_best_effort(&unlock_path, "stale");
        }
    }

    if interactive {
        let prompt = format!("Enter keystore password ({ESDIAG_KEYSTORE_PASSWORD}): ");
        return prompt_fn(&prompt);
    }

    Err(CategorizedError::new(
        CliFailureCategory::KeystoreFailed,
        format!("{ESDIAG_KEYSTORE_PASSWORD} is not set and no interactive terminal is available."),
    )
    .into())
}

pub fn get_password_for_secret_commands() -> Result<Secret<String>> {
    get_password_for_secret_commands_with_prompt(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        prompt_keystore_password,
    )
}

#[derive(Debug)]
pub struct SecretAlreadyExists {
    pub secret_id: String,
}

impl std::fmt::Display for SecretAlreadyExists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let id = &self.secret_id;
        write!(
            f,
            "Secret '{id}' already exists. Replace its credential with `esdiag keystore update {id} --apikey` or `--user <username> --password`."
        )
    }
}

impl std::error::Error for SecretAlreadyExists {}

pub fn add_secret(
    secret_id: &str,
    username: Option<String>,
    password: Option<String>,
    apikey: Option<String>,
    keystore_password: &str,
) -> Result<String> {
    let auth = parse_secret_auth(username, password, apikey)?;
    let mut store = read_store(keystore_password)?;
    if store.secrets.contains_key(secret_id) {
        return Err(SecretAlreadyExists {
            secret_id: secret_id.to_string(),
        }
        .into());
    }
    store
        .secrets
        .entry(secret_id.to_string())
        .or_insert_with(SecretEntry::default)
        .upsert_auth(auth);
    write_store(&store, keystore_password)?;
    Ok(get_keystore_path()?.display().to_string())
}

pub fn update_secret(
    secret_id: &str,
    username: Option<String>,
    password: Option<String>,
    apikey: Option<String>,
    keystore_password: &str,
) -> Result<String> {
    let auth = parse_secret_auth(username, password, apikey)?;
    let mut store = read_store(keystore_password)?;
    let entry = store
        .secrets
        .get_mut(secret_id)
        .ok_or_else(|| secret_not_found(secret_id))?;
    *entry = SecretEntry::default();
    entry.upsert_auth(auth);
    write_store(&store, keystore_password)?;
    Ok(get_keystore_path()?.display().to_string())
}

fn secret_not_found(secret_id: &str) -> CategorizedError {
    CategorizedError::not_found(format!("Secret '{secret_id}' not found"))
}

pub fn remove_secret(secret_id: &str, expected: Option<SecretAuth>, keystore_password: &str) -> Result<String> {
    let mut store = read_store(keystore_password)?;
    if !store.secrets.contains_key(secret_id) {
        return Err(secret_not_found(secret_id).into());
    }
    ensure_secret_is_unreferenced(secret_id)?;
    let entry = store
        .secrets
        .get_mut(secret_id)
        .ok_or_else(|| secret_not_found(secret_id))?;

    if let Some(expected) = expected {
        if !entry.contains_auth(&expected) {
            return Err(CategorizedError::invalid_input(format!(
                "Provided auth options do not match the stored secret for '{secret_id}'"
            ))
            .into());
        }
        entry.remove_auth(&expected);
        if entry.is_empty() {
            store.secrets.remove(secret_id);
        }
    } else {
        store.secrets.remove(secret_id);
    }

    write_store(&store, keystore_password)?;
    Ok(get_keystore_path()?.display().to_string())
}

fn ensure_secret_is_unreferenced(secret_id: &str) -> Result<()> {
    let hosts = KnownHost::parse_hosts_yml()?;
    let host_references: Vec<String> = hosts
        .iter()
        .filter(|(_, host)| host.secret_reference() == Some(secret_id))
        .map(|(name, _)| name.clone())
        .collect();
    let saved_jobs = load_saved_jobs()?;
    let job_references: Vec<String> = saved_jobs
        .iter()
        .filter(|(_, job)| {
            referenced_job_hosts(job)
                .into_iter()
                .filter_map(|host_name| hosts.get(host_name))
                .any(|host| host.secret_reference() == Some(secret_id))
        })
        .map(|(name, _)| name.clone())
        .collect();

    if host_references.is_empty() && job_references.is_empty() {
        return Ok(());
    }

    let mut parts = Vec::new();
    if !host_references.is_empty() {
        parts.push(format!("hosts: {}", host_references.join(", ")));
    }
    if !job_references.is_empty() {
        parts.push(format!("saved jobs: {}", job_references.join(", ")));
    }

    Err(eyre!(
        "Cannot remove secret '{secret_id}' because it is still referenced by {}. To replace its credential, use `esdiag keystore update {secret_id} --apikey` or `--user <username> --password`.",
        parts.join("; ")
    ))
}

fn referenced_job_hosts(job: &crate::data::Job) -> Vec<&str> {
    job.referenced_hosts()
}

pub fn get_secret(secret_id: &str, keystore_password: &str) -> Result<Option<SecretEntry>> {
    let store = read_store(keystore_password)?;
    Ok(store.secrets.get(secret_id).cloned())
}

pub fn upsert_secret_auth(secret_id: &str, auth: SecretAuth, keystore_password: &str) -> Result<()> {
    let mut store = read_store(keystore_password)?;
    let entry = store
        .secrets
        .entry(secret_id.to_string())
        .or_insert_with(SecretEntry::default);
    entry.upsert_auth(auth);
    write_store(&store, keystore_password)?;
    Ok(())
}

pub(crate) fn upsert_secret_auth_batch<I>(entries: I, keystore_password: &str) -> Result<usize>
where
    I: IntoIterator<Item = (String, SecretAuth)>,
{
    let mut store = read_store(keystore_password)?;
    let mut updated = 0_usize;

    for (secret_id, auth) in entries {
        let entry = store.secrets.entry(secret_id).or_insert_with(SecretEntry::default);
        entry.upsert_auth(auth);
        updated += 1;
    }

    if updated > 0 {
        write_store(&store, keystore_password)?;
    }
    Ok(updated)
}

pub fn resolve_secret_auth(secret_id: &str, keystore_password: &str) -> Result<Option<SecretAuth>> {
    let store = read_store(keystore_password)?;
    Ok(store.secrets.get(secret_id).and_then(SecretEntry::resolve_auth))
}

pub fn authenticate(keystore_password: &str) -> Result<()> {
    if keystore_exists()? {
        validate_existing_keystore_password(keystore_password)
    } else {
        create_keystore(keystore_password).map(|_| ())
    }
}

pub fn validate_existing_keystore_password(keystore_password: &str) -> Result<()> {
    if !keystore_exists()? {
        return Err(eyre!("No keystore exists at {}", get_keystore_path()?.display()));
    }
    read_store(keystore_password).map(|_| ())
}

pub fn create_keystore(keystore_password: &str) -> Result<String> {
    let path = get_keystore_path()?;
    if path.is_file() {
        return Err(eyre!("Keystore already exists at {}", path.display()));
    }
    let store = KeystoreData::default();
    write_store(&store, keystore_password)?;
    tracing::info!("Created empty keystore at {}", path.display());
    Ok(path.display().to_string())
}

pub fn rotate_keystore_password(current_password: &str, new_password: &str) -> Result<String> {
    let store = read_store(current_password)?;
    write_store(&store, new_password)?;
    if let Some(lease) = read_unlock_lease()? {
        write_unlock_lease_until(new_password, lease.expires_at_epoch)?;
    }
    Ok(get_keystore_path()?.display().to_string())
}

pub fn list_secret_names(keystore_password: &str) -> Result<Vec<String>> {
    let store = read_store(keystore_password)?;
    let mut names: Vec<String> = store.secrets.keys().cloned().collect();
    names.sort();
    Ok(names)
}

#[cfg(any(test, all(feature = "server", feature = "keystore")))]
pub fn list_secret_entries(keystore_password: &str) -> Result<Vec<(String, SecretEntry)>> {
    let store = read_store(keystore_password)?;
    Ok(store.secrets.into_iter().collect())
}

pub fn keystore_exists() -> Result<bool> {
    Ok(get_keystore_path()?.is_file())
}

fn read_store(keystore_password: &str) -> Result<KeystoreData> {
    decrypt_store(keystore_password).categorize(CliFailureCategory::KeystoreFailed)
}

fn decrypt_store(keystore_password: &str) -> Result<KeystoreData> {
    let path = get_keystore_path()?;
    if !path.is_file() {
        return Ok(KeystoreData::default());
    }

    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let encrypted: EncryptedKeystore = yaml_serde::from_reader(reader)?;
    if !matches!(encrypted.version, 1 | ENCRYPTED_ENVELOPE_VERSION) {
        return Err(eyre!("Unsupported keystore version {}", encrypted.version));
    }

    let salt = base64::engine::general_purpose::STANDARD.decode(encrypted.salt)?;
    let nonce = base64::engine::general_purpose::STANDARD.decode(encrypted.nonce)?;
    let ciphertext = base64::engine::general_purpose::STANDARD.decode(encrypted.ciphertext)?;
    if salt.len() != SALT_SIZE {
        return Err(eyre!(
            "Invalid keystore salt length {}, expected {}",
            salt.len(),
            SALT_SIZE
        ));
    }
    if nonce.len() != NONCE_SIZE {
        return Err(eyre!(
            "Invalid keystore nonce length {}, expected {}",
            nonce.len(),
            NONCE_SIZE
        ));
    }

    let key = derive_key(keystore_password, &salt, &encrypted.kdf)?;
    let cipher = Aes256GcmSiv::new_from_slice(&key)?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
        .map_err(|_| eyre!("Failed to decrypt keystore. Check keystore password."))?;
    Ok(yaml_serde::from_slice(&plaintext)?)
}

fn write_store(store: &KeystoreData, keystore_password: &str) -> Result<()> {
    encrypt_store(store, keystore_password).categorize(CliFailureCategory::KeystoreFailed)
}

fn encrypt_store(store: &KeystoreData, keystore_password: &str) -> Result<()> {
    let salt = rand::random::<[u8; SALT_SIZE]>();
    let nonce = rand::random::<[u8; NONCE_SIZE]>();
    let kdf = KdfParams::current();
    let key = derive_key(keystore_password, &salt, &kdf)?;
    let plaintext = yaml_serde::to_string(store)?;

    let cipher = Aes256GcmSiv::new_from_slice(&key)?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
        .map_err(|_| eyre!("Failed to encrypt keystore"))?;

    let envelope = EncryptedKeystore {
        version: ENCRYPTED_ENVELOPE_VERSION,
        kdf,
        salt: base64::engine::general_purpose::STANDARD.encode(salt),
        nonce: base64::engine::general_purpose::STANDARD.encode(nonce),
        ciphertext: base64::engine::general_purpose::STANDARD.encode(ciphertext),
    };

    let path = get_keystore_path()?;
    write_yaml_atomic(&path, &envelope)?;
    Ok(())
}

fn derive_key(password: &str, salt: &[u8], params: &KdfParams) -> Result<[u8; KEY_SIZE]> {
    validate_kdf_params(params)?;
    let mut key = [0_u8; KEY_SIZE];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, params.rounds, &mut key);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Application;
    use crate::data::{HostRole, Job, JobOutput, KnownHostBuilder, SavedJobs, save_saved_jobs};
    use crate::job::model::{Input, Process, SaveTarget, SendTarget};
    use url::Url;

    fn setup_env() -> (crate::TestEnv, PathBuf, PathBuf) {
        let env = crate::TestEnv::new();
        let keystore_path = env.keystore_path.clone();
        let unlock_path = keystore_path.with_file_name("keystore.unlock");
        (env, keystore_path, unlock_path)
    }

    #[test]
    fn unlock_ttl_parses_supported_suffixes() {
        assert_eq!(parse_unlock_ttl("90m").expect("parse").as_secs(), 5_400);
        assert_eq!(parse_unlock_ttl("24h").expect("parse").as_secs(), 86_400);
        assert_eq!(parse_unlock_ttl("7d").expect("parse").as_secs(), 604_800);
    }

    #[test]
    fn unlock_ttl_rejects_values_above_thirty_days() {
        assert!(parse_unlock_ttl("31d").is_err());
    }

    #[test]
    fn expired_unlock_lease_is_removed_and_not_used() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();

        create_keystore("pw").expect("create keystore");
        write_unlock_lease_until("pw", current_epoch_seconds() - 1).expect("write expired lease");

        let status = get_unlock_status().expect("status");
        assert!(!status.unlock_active);
        assert!(!unlock_path.exists(), "expired unlock file should be deleted");
        assert!(
            get_keystore_password().is_err(),
            "expired lease should not provide password"
        );
    }

    #[test]
    fn rotate_keystore_password_preserves_secret_and_unlock_lease() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();

        create_keystore("pw").expect("create keystore");
        add_secret("api-secret", None, None, Some("secret-key".to_string()), "pw").expect("add secret");
        write_unlock_lease_until("pw", current_epoch_seconds() + 300).expect("write unlock lease");

        rotate_keystore_password("pw", "new-pw").expect("rotate password");

        let secret = get_secret("api-secret", "new-pw")
            .expect("read secret")
            .expect("secret exists");
        assert_eq!(
            secret.apikey.as_ref().map(|key| key.expose_secret().as_str()),
            Some("secret-key")
        );
        assert_eq!(
            get_keystore_password().expect("unlock lease password").expose_secret(),
            "new-pw"
        );
    }

    #[test]
    fn clear_unlock_lease_treats_non_file_paths_as_absent() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        std::fs::create_dir_all(&unlock_path).expect("create unlock directory");

        assert!(!clear_unlock_lease().expect("clear unlock lease"));
        assert!(unlock_path.is_dir(), "non-file unlock path should be left alone");
    }

    #[test]
    fn stale_unlock_lease_for_secret_commands_falls_back_to_prompt() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        create_keystore("current-pw").expect("create keystore");
        write_unlock_lease_until("stale-pw", current_epoch_seconds() + 300).expect("write lease");

        let prompted = get_password_for_secret_commands_with_prompt(true, |prompt| {
            assert_eq!(prompt, "Enter keystore password (ESDIAG_KEYSTORE_PASSWORD): ");
            Ok(Secret::new("prompted-pw".to_string()))
        })
        .expect("prompted fallback");

        assert_eq!(prompted.expose_secret(), "prompted-pw");
        assert!(
            !unlock_path.exists(),
            "stale unlock lease should be cleared before prompting"
        );
    }

    #[test]
    fn stale_unlock_lease_for_keystore_password_is_cleared_and_rejected() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        create_keystore("current-pw").expect("create keystore");
        write_unlock_lease_until("stale-pw", current_epoch_seconds() + 300).expect("write lease");

        let err = get_keystore_password().expect_err("stale lease should be rejected");
        assert!(err.to_string().contains("no valid unlock lease is available"));
        assert!(
            !unlock_path.exists(),
            "stale unlock lease should be cleared on invalid password"
        );
    }

    #[test]
    fn locked_keystore_prompts_once_on_interactive_terminal() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        create_keystore("pw").expect("create keystore");
        let prompted = Mutex::new(None);

        let password = get_keystore_password_with_prompt(true, &prompted, |prompt| {
            assert_eq!(prompt, "Keystore is locked. Enter keystore password: ");
            Ok(Secret::new("pw".to_string()))
        })
        .expect("prompted password");
        assert_eq!(password.expose_secret(), "pw");

        let reused = get_keystore_password_with_prompt(true, &prompted, |_| panic!("should not prompt twice"))
            .expect("cached password");
        assert_eq!(reused.expose_secret(), "pw");
    }

    #[test]
    fn locked_keystore_rejects_wrong_prompted_password() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        create_keystore("pw").expect("create keystore");
        let prompted = Mutex::new(None);

        let err = get_keystore_password_with_prompt(true, &prompted, |_| Ok(Secret::new("wrong".to_string())))
            .expect_err("wrong password should be rejected");
        assert!(err.to_string().contains("Check keystore password"));
        assert!(
            prompted.lock().expect("lock").is_none(),
            "rejected password must not be cached"
        );
    }

    #[test]
    fn locked_keystore_fails_without_interactive_terminal() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        create_keystore("pw").expect("create keystore");

        let err = get_keystore_password_with_prompt(false, &Mutex::new(None), |_| panic!("must not prompt"))
            .expect_err("non-interactive should fail");
        assert!(err.to_string().contains("no valid unlock lease is available"));
    }

    #[test]
    fn unlock_status_clears_stale_lease_when_keystore_password_changed() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        create_keystore("current-pw").expect("create keystore");
        write_unlock_lease_until("stale-pw", current_epoch_seconds() + 300).expect("write lease");

        let status = get_unlock_status().expect("status");
        assert!(status.keystore_exists);
        assert!(!status.unlock_active);
        assert_eq!(status.expires_at_epoch, None);
        assert!(
            !unlock_path.exists(),
            "stale unlock lease should be cleared on status read"
        );
    }

    #[test]
    fn unlock_status_clears_lease_when_keystore_is_absent() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        write_unlock_lease_until("pw", current_epoch_seconds() + 300).expect("write lease");

        let status = get_unlock_status().expect("status");
        assert!(!status.keystore_exists);
        assert!(!status.unlock_active);
        assert_eq!(status.expires_at_epoch, None);
        assert!(
            !unlock_path.exists(),
            "unlock lease should be cleared when keystore is absent"
        );
    }

    #[test]
    fn absent_keystore_unlock_lease_is_cleared_and_rejected() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        write_unlock_lease_until("pw", current_epoch_seconds() + 300).expect("write lease");

        let err = get_keystore_password().expect_err("missing keystore should reject lease");
        assert!(err.to_string().contains("no valid unlock lease is available"));
        assert!(
            !unlock_path.exists(),
            "unlock lease should be cleared when keystore is absent"
        );
    }

    #[test]
    fn absent_keystore_unlock_lease_for_secret_commands_is_cleared_before_prompt() {
        let (_tmp, _keystore_path, unlock_path) = setup_env();
        write_unlock_lease_until("pw", current_epoch_seconds() + 300).expect("write lease");

        let prompted = get_password_for_secret_commands_with_prompt(true, |prompt| {
            assert_eq!(prompt, "Enter keystore password (ESDIAG_KEYSTORE_PASSWORD): ");
            Ok(Secret::new("prompted-pw".to_string()))
        })
        .expect("prompted fallback");

        assert_eq!(prompted.expose_secret(), "prompted-pw");
        assert!(
            !unlock_path.exists(),
            "unlock lease should be cleared when keystore is absent"
        );
    }

    #[test]
    fn secure_output_file_rejects_preexisting_paths() {
        let (_tmp, keystore_path, _unlock_path) = setup_env();
        std::fs::write(&keystore_path, "occupied").expect("seed existing file");

        assert!(
            secure_output_file(&keystore_path).is_err(),
            "exclusive temp writer should reject existing paths"
        );
    }

    #[test]
    fn write_unlock_lease_saturates_large_ttls() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        create_keystore("pw").expect("create keystore");

        write_unlock_lease("pw", Duration::from_secs(u64::MAX)).expect("write large lease");

        let status = get_unlock_status().expect("unlock status");
        assert_eq!(status.expires_at_epoch, Some(i64::MAX));
    }

    #[test]
    fn encrypted_envelopes_persist_current_kdf_params() {
        let (_tmp, keystore_path, unlock_path) = setup_env();

        create_keystore("pw").expect("create keystore");
        write_unlock_lease("pw", Duration::from_secs(300)).expect("write unlock lease");

        let keystore_file = File::open(keystore_path).expect("open keystore");
        let keystore: EncryptedKeystore =
            yaml_serde::from_reader(BufReader::new(keystore_file)).expect("keystore envelope");
        assert_eq!(keystore.version, ENCRYPTED_ENVELOPE_VERSION);
        assert_eq!(keystore.kdf, KdfParams::current());

        let unlock_file = File::open(unlock_path).expect("open unlock lease");
        let unlock: EncryptedUnlockLease =
            yaml_serde::from_reader(BufReader::new(unlock_file)).expect("unlock envelope");
        assert_eq!(unlock.version, ENCRYPTED_ENVELOPE_VERSION);
        assert_eq!(unlock.kdf, KdfParams::current());
    }

    /// What the unlock envelope's key derivation actually buys (ADR-0012): it is
    /// bound to the machine context, so the file does not decrypt somewhere
    /// else. Reading it *on the host, as the owning user* is a different threat,
    /// and one this backend cannot answer — see the ADR's threat model.
    #[test]
    fn unlock_lease_does_not_decrypt_under_a_different_machine_context() {
        let (mut test_env, _keystore_path, unlock_path) = setup_env();

        create_keystore("keystore-password").expect("create keystore");
        write_unlock_lease("keystore-password", Duration::from_secs(300)).expect("write unlock lease");
        assert!(read_unlock_lease().expect("read own lease").is_some());

        let stolen = std::fs::read_to_string(&unlock_path).expect("read unlock file");
        test_env.set("USER", "someone-else");
        std::fs::write(&unlock_path, &stolen).expect("restore the exfiltrated lease");

        let lease = read_unlock_lease().expect("reading a foreign lease is not an error");

        assert!(lease.is_none(), "a lease from another context must not decrypt");
    }

    #[test]
    fn unlock_file_and_keystore_envelope_do_not_disclose_plaintext_material() {
        let (_tmp, keystore_path, unlock_path) = setup_env();

        create_keystore("keystore-password").expect("create keystore");
        add_secret(
            "saved-collect",
            None,
            None,
            Some("saved-api-key-value".to_string()),
            "keystore-password",
        )
        .expect("add saved secret");
        write_unlock_lease("keystore-password", Duration::from_secs(300)).expect("write unlock lease");

        let raw_unlock = std::fs::read_to_string(&unlock_path).expect("read unlock file");
        let raw_keystore = std::fs::read_to_string(&keystore_path).expect("read keystore file");

        for raw in [&raw_unlock, &raw_keystore] {
            assert!(!raw.contains("keystore-password"));
            assert!(!raw.contains("saved-api-key-value"));
            assert!(!raw.contains("saved-collect"));
        }
    }

    /// Every type that carries credential material derives `Debug`, so one
    /// `{:?}` near any of them would defeat the non-leakage invariant if the
    /// material were not wrapped (ADR-0011).
    #[test]
    fn debug_output_redacts_every_secret_carrier() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();

        create_keystore("keystore-password").expect("create keystore");
        add_secret(
            "saved",
            None,
            None,
            Some("saved-api-key".to_string()),
            "keystore-password",
        )
        .expect("add saved secret");
        write_unlock_lease("keystore-password", Duration::from_secs(300)).expect("write unlock lease");

        let rendered = [
            format!("{:?}", SecretAuth::apikey("an-api-key")),
            format!("{:?}", SecretAuth::basic("elastic", "a-password")),
            format!(
                "{:?}",
                BasicSecret {
                    username: "elastic".to_string(),
                    password: Secret::new("a-password".to_string()),
                }
            ),
            format!(
                "{:?}",
                get_secret("saved", "keystore-password")
                    .expect("read secret")
                    .expect("saved secret")
            ),
            format!("{:?}", read_unlock_lease().expect("read lease").expect("lease")),
        ]
        .join("\n");

        for material in ["an-api-key", "a-password", "saved-api-key", "keystore-password"] {
            assert!(!rendered.contains(material), "{material} leaked into:\n{rendered}");
        }
        assert!(rendered.contains("elastic"), "the username is not secret");
    }

    #[test]
    fn saved_secret_entries_are_role_agnostic_without_direction_field() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();

        create_keystore("pw").expect("create keystore");
        add_secret("input-secret", None, None, Some("input-key".to_string()), "pw").expect("add input secret");
        add_secret("output-secret", None, None, Some("output-key".to_string()), "pw").expect("add output secret");

        let entries = list_secret_entries("pw").expect("list secret entries");
        let rendered = yaml_serde::to_string(&entries).expect("serialize decrypted test entries");

        assert!(rendered.contains("input-secret"));
        assert!(rendered.contains("output-secret"));
        assert!(!rendered.contains("direction"));
        assert!(!rendered.contains("CredentialDirection"));
        // Wrapping the value in `Secret` must not change what an existing
        // keystore looks like inside its envelope: the key stays a plain scalar
        // under `ApiKey`, so a keystore written by an earlier release still
        // decrypts and deserializes.
        assert!(rendered.contains("ApiKey: input-key"), "{rendered}");
    }

    #[test]
    fn encrypted_envelopes_default_missing_kdf_to_current_rounds() {
        let keystore: EncryptedKeystore = yaml_serde::from_str(
            r#"
version: 1
salt: ""
nonce: ""
ciphertext: ""
"#,
        )
        .expect("keystore envelope with defaulted KDF params");

        assert_eq!(keystore.kdf.algorithm, KDF_ALGORITHM);
        assert_eq!(keystore.kdf.rounds, KDF_ROUNDS);
    }

    #[test]
    fn kdf_params_reject_unsupported_round_counts() {
        let too_low = KdfParams {
            algorithm: KDF_ALGORITHM.to_string(),
            rounds: MIN_KDF_ROUNDS - 1,
        };
        assert!(validate_kdf_params(&too_low).is_err());

        let too_high = KdfParams {
            algorithm: KDF_ALGORITHM.to_string(),
            rounds: MAX_KDF_ROUNDS + 1,
        };
        assert!(validate_kdf_params(&too_high).is_err());
    }

    #[test]
    fn relative_keystore_path_does_not_require_parent_creation() {
        let mut test_env = crate::TestEnv::new();
        let tmp_dir = test_env.tmp.path().to_path_buf();
        test_env.set_current_dir(tmp_dir);
        test_env.set("ESDIAG_KEYSTORE", "secrets.yml");

        let path = get_keystore_path().expect("relative keystore path");
        assert_eq!(path, PathBuf::from("secrets.yml"));
    }

    #[test]
    fn env_keystore_path_read_does_not_create_missing_parent_dirs() {
        let mut test_env = crate::TestEnv::new();
        let keystore_path = test_env.tmp.path().join("nested").join("secrets.yml");
        test_env.set_path("ESDIAG_KEYSTORE", keystore_path.clone());

        let path = get_keystore_path().expect("keystore path");
        assert_eq!(path, keystore_path);
        assert!(
            !test_env.tmp.path().join("nested").exists(),
            "read path lookup should not create missing parent directories"
        );
    }

    fn save_secret_backed_host(secret_id: &str, host_name: &str) {
        let host = KnownHostBuilder::new(Url::parse("https://prod.example.com:9200").expect("url"))
            .application(Application::Elasticsearch)
            .roles(vec![HostRole::Collect, HostRole::Send])
            .secret(Some(secret_id.to_string()))
            .build_with_secret_auth(SecretAuth::basic("elastic", "pw"))
            .expect("build host");
        host.save(host_name).expect("save host");
    }

    fn collect_input(host: &str) -> Input {
        Input::Collect {
            host: host.to_string(),
            diagnostic_type: "standard".to_string(),
            include: None,
            exclude: None,
        }
    }

    #[test]
    fn remove_secret_blocks_direct_host_reference() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        authenticate("pw").expect("create keystore");
        upsert_secret_auth(
            "used-secret",
            SecretAuth::basic("elastic", "super-secret-password"),
            "pw",
        )
        .expect("store secret");
        save_secret_backed_host("used-secret", "prod");

        let err = remove_secret("used-secret", None, "pw").expect_err("secret should be protected");

        assert!(err.to_string().contains("hosts: prod"));
        assert!(get_secret("used-secret", "pw").expect("read secret").is_some());
    }

    #[test]
    fn remove_secret_reports_saved_job_references() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        authenticate("pw").expect("create keystore");
        upsert_secret_auth(
            "used-secret",
            SecretAuth::basic("elastic", "super-secret-password"),
            "pw",
        )
        .expect("store secret");
        save_secret_backed_host("used-secret", "prod");

        let mut jobs = SavedJobs::default();
        jobs.insert(
            "nightly-prod".to_string(),
            Job::try_new(
                Default::default(),
                collect_input("prod"),
                None,
                Some(Process {
                    selection: None,
                    export: JobOutput::KnownHost {
                        name: "prod".to_string(),
                    },
                }),
                None,
            )
            .expect("valid job"),
        );
        save_saved_jobs(&jobs).expect("save jobs");

        let err = remove_secret("used-secret", None, "pw").expect_err("secret should be protected");

        assert!(err.to_string().contains("hosts: prod"));
        assert!(err.to_string().contains("saved jobs: nightly-prod"));
        assert!(get_secret("used-secret", "pw").expect("read secret").is_some());
    }

    #[test]
    fn remove_secret_succeeds_when_unreferenced() {
        let (_tmp, _keystore_path, _unlock_path) = setup_env();
        authenticate("pw").expect("create keystore");
        upsert_secret_auth("unused-secret", SecretAuth::apikey("super-secret-api-key"), "pw").expect("store secret");

        remove_secret("unused-secret", None, "pw").expect("remove secret");

        assert!(get_secret("unused-secret", "pw").expect("read secret").is_none());
    }

    #[test]
    fn referenced_job_hosts_only_uses_active_send_mode_targets() {
        let job = Job::try_new(
            Default::default(),
            collect_input("collector"),
            None,
            Some(Process {
                selection: None,
                export: JobOutput::KnownHost {
                    name: "sender".to_string(),
                },
            }),
            None,
        )
        .expect("valid job");

        assert_eq!(referenced_job_hosts(&job), vec!["collector", "sender"]);
    }

    #[test]
    fn referenced_job_hosts_ignores_remote_urls() {
        let job = Job::try_new(
            Default::default(),
            collect_input("collector"),
            Some(SaveTarget::temporary()),
            None,
            Some(SendTarget {
                upload_id: "https://upload.elastic.co/g/abc123".to_string(),
            }),
        )
        .expect("valid job");

        assert_eq!(referenced_job_hosts(&job), vec!["collector"]);
    }
}
