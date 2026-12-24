// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use super::super::Identifiers;
use super::{DiagPath, Manifest, manifest::ManifestProduct};
use crate::data::{Application, Platform};
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::RwLock;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RequestedApi {
    /// Final HTTP response status observed for this API request, if available
    pub status: Option<u16>,
    /// Number of retry attempts performed before the final response
    #[serde(default)]
    pub retries: u32,
    /// Total time spent waiting for collected response bodies for this API
    pub response_time_ms: u64,
    /// Total size in bytes of collected response bodies for this API
    pub response_size_bytes: u64,
}

/// Bundle root descriptor.
///
/// This is a read-only interchange artifact shared with support-diagnostics and
/// older ESDiag releases. Per ADR-0010, evolution is additive-only: do not
/// remove, rename, or repurpose existing fields; add new ESDiag-specific data as
/// optional/defaulted fields and infer missing values at read time.
#[derive(Deserialize, Serialize)]
pub struct DiagnosticManifest {
    /// Diagnostic bundle variation
    pub mode: Option<String>,
    /// Elastic Stack component name (legacy single-axis value; kept on the
    /// wire for read/write compatibility — see `platform`/`application`)
    #[serde(default = "unknown_product")]
    product: ManifestProduct,
    /// Deployment platform the diagnostic was collected from (ADR-0001).
    /// Absent in older manifests; resolve through [`Self::platform`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<Platform>,
    /// Application component the diagnostic pertains to (ADR-0001). Absent
    /// for platform-only diagnostics and in older manifests; resolve through
    /// [`Self::application`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    application: Option<Application>,
    /// Command-line flags used when running the diagnostic collector
    pub flags: Option<String>,
    /// Diagnostic collector version
    pub diagnostic: Option<String>,
    /// Diagnostic type (relates to product, not mode)
    pub r#type: Option<String>,
    /// Where the diagnostic was run from
    pub runner: Option<String>,
    /// Elastic Stack version
    pub version: Option<String>,
    /// Datetime when the diagnostic was collected
    #[serde(rename = "timestamp")]
    pub collection_date: String,
    /// Collection time in milliseconds since the Unix epoch
    pub collection_date_millis: Option<u64>,
    /// Platform diagnostic bundles can contain multiple diagnostics from different components
    pub included_diagnostics: Option<Vec<DiagPath>>,
    /// Name for human-readable IDs
    #[serde(skip_deserializing)]
    pub name: String,
    #[serde(skip_deserializing)]
    diagnostic_id: RwLock<Option<String>>,
    /// Additional identifiers not included in the diagnostic itself
    pub identifiers: Option<Identifiers>,
    /// APIs requested during this run keyed by API name
    pub requested_apis: Option<BTreeMap<String, RequestedApi>>,
    /// Deprecated compatibility list of API names collected during this run.
    #[serde(default)]
    pub collected_apis: Option<Vec<String>>,
}

fn unknown_product() -> ManifestProduct {
    ManifestProduct::Unknown
}

/// What produced a diagnostic bundle, which decides how it is processed.
///
/// This is distinct from the deployment [`Platform`]: an Elasticsearch bundle
/// included in an ECK bundle inherits `Platform::ECK`, yet its origin is still
/// `Application(Elasticsearch)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleOrigin {
    /// A platform-level bundle; any included diagnostics are processed as children
    Platform(Platform),
    /// A single application's bundle, processed by that application's processor
    Application(Application),
    Unknown,
}

/// Diagnostic types written by platform collectors (ece-diagnostics,
/// eck-diagnostics, and the Kubernetes Platform collector). These bundles never
/// describe an application.
fn platform_collector_type(diag_type: Option<&str>) -> Option<Platform> {
    match diag_type {
        Some("ece-diagnostics") => Some(Platform::ECE),
        Some("eck-diagnostics") => Some(Platform::ECK),
        Some("k8s-platform-diagnostics") => Some(Platform::KubernetesPlatform),
        _ => None,
    }
}

impl Clone for DiagnosticManifest {
    fn clone(&self) -> Self {
        let diagnostic_id = if let Ok(id) = self.diagnostic_id.read() {
            RwLock::new(id.clone())
        } else {
            RwLock::new(None)
        };
        Self {
            mode: self.mode.clone(),
            product: self.product.clone(),
            platform: self.platform,
            application: self.application,
            flags: self.flags.clone(),
            diagnostic: self.diagnostic.clone(),
            r#type: self.r#type.clone(),
            runner: self.runner.clone(),
            version: self.version.clone(),
            collection_date: self.collection_date.clone(),
            collection_date_millis: self.collection_date_millis,
            included_diagnostics: self.included_diagnostics.clone(),
            name: self.name.clone(),
            diagnostic_id,
            identifiers: self.identifiers.clone(),
            requested_apis: self.requested_apis.clone(),
            collected_apis: self.collected_apis.clone(),
        }
    }
}

impl DiagnosticManifest {
    fn parse_collection_date_millis(collection_date: &str) -> Option<u64> {
        if let Ok(date) = DateTime::parse_from_rfc3339(collection_date) {
            u64::try_from(date.timestamp_millis()).ok()
        } else if let Ok(date) = DateTime::parse_from_str(collection_date, "%Y-%m-%dT%H:%M:%S%.3f%z") {
            u64::try_from(date.timestamp_millis()).ok()
        } else {
            None
        }
    }

    fn valid_collection_date_millis(collection_date_millis: u64) -> Option<u64> {
        if collection_date_millis == 0 {
            return None;
        }

        let millis = i64::try_from(collection_date_millis).ok()?;
        Utc.timestamp_millis_opt(millis).single()?;
        Some(collection_date_millis)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        collection_date: String,
        diagnostic: Option<String>,
        flags: Option<String>,
        included_diagnostics: Option<Vec<DiagPath>>,
        mode: Option<String>,
        application: Option<Application>,
        r#type: Option<String>,
        runner: Option<String>,
        version: Option<String>,
    ) -> Self {
        let collection_date_millis = Some(Self::parse_collection_date_millis(&collection_date).unwrap_or_else(|| {
            tracing::warn!("Failed to parse collection date: {}", &collection_date);
            u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default()
        }));
        let diagnostic_id = RwLock::new(None);
        let name = r#type.clone().unwrap_or("diagnostic".to_string());

        let product = ManifestProduct::from_classification(Platform::Unknown, application);
        Self {
            collection_date,
            collection_date_millis,
            diagnostic,
            diagnostic_id,
            flags,
            included_diagnostics,
            identifiers: None,
            requested_apis: None,
            collected_apis: None,
            mode,
            name,
            product,
            platform: None,
            application,
            r#type,
            runner,
            version,
        }
    }

    /// The deployment platform this diagnostic was collected from.
    ///
    /// Prefers the explicit manifest field (esdiag-written bundles); falls
    /// back to indicator-based detection for older or third-party manifests.
    pub fn platform(&self) -> Platform {
        self.platform.unwrap_or_else(|| self.detect_platform_from_indicators())
    }

    /// The application component this diagnostic pertains to, if any.
    ///
    /// Prefers the explicit manifest field; falls back to the legacy
    /// single-axis `product` value for older manifests.
    pub fn application(&self) -> Option<Application> {
        self.application.or_else(|| self.product.application())
    }

    /// Set the resolved deployment platform, keeping the legacy `product`
    /// value coherent for older readers of written manifests.
    pub fn set_platform(&mut self, platform: Platform) {
        self.platform = Some(platform);
        if self.product == ManifestProduct::Unknown && self.application.is_none() {
            self.product = ManifestProduct::from_classification(platform, None);
        }
    }

    /// Whether the manifest carries an explicit platform (as opposed to one
    /// that must be detected from indicators).
    pub fn has_explicit_platform(&self) -> bool {
        self.platform.is_some()
    }

    /// What produced this bundle. A platform collector type wins over any
    /// application, then the application, then a known platform.
    pub fn bundle_origin(&self) -> BundleOrigin {
        if let Some(platform) = platform_collector_type(self.r#type.as_deref()) {
            return BundleOrigin::Platform(platform);
        }
        if let Some(application) = self.application() {
            return BundleOrigin::Application(application);
        }
        match self.platform() {
            Platform::Unknown => BundleOrigin::Unknown,
            platform => BundleOrigin::Platform(platform),
        }
    }

    /// Included diagnostics to process as children. Only platform bundles
    /// spawn children; application bundles run their own processor instead.
    pub fn child_diagnostics(&self) -> Option<&[DiagPath]> {
        match self.bundle_origin() {
            BundleOrigin::Platform(_) => self.included_diagnostics.as_deref(),
            BundleOrigin::Application(_) | BundleOrigin::Unknown => None,
        }
    }

    /// The stable key naming this diagnostic's type: the application key when
    /// present, else the platform key (the display-label rule of ADR-0001).
    pub fn type_key(&self) -> String {
        match self.application() {
            Some(application) => application.key().to_string(),
            None => self.platform().key().to_string(),
        }
    }

    /// Best-effort platform detection from manifest indicators (ADR-0001):
    /// a `runner` of `ece` implies ECE, the platform collectors' diagnostic
    /// types imply ECK / KubernetesPlatform, and the legacy single-axis
    /// `product` may itself carry a platform value. Anything indeterminate is
    /// `Unknown` — callers must tolerate it.
    fn detect_platform_from_indicators(&self) -> Platform {
        if let Some(runner) = self.runner.as_deref() {
            match runner.to_lowercase().as_str() {
                "ece" | "elastic-cloud-enterprise" => return Platform::ECE,
                "eck" | "eck-diagnostics" => return Platform::ECK,
                _ => {}
            }
        }
        if let Some(platform) = platform_collector_type(self.r#type.as_deref()) {
            return platform;
        }
        let (platform, _) = self.product.split();
        platform
    }

    pub fn collection_date_in_millis(&self) -> u64 {
        self.collection_date_millis
            .and_then(Self::valid_collection_date_millis)
            .unwrap_or_else(|| {
                Self::parse_collection_date_millis(&self.collection_date).unwrap_or_else(|| {
                    tracing::warn!("Failed to parse collection date: {}", &self.collection_date);
                    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default()
                })
            })
    }

    pub fn diagnostic_id(&self, uuid: &str) -> String {
        let mut id = self
            .diagnostic_id
            .write()
            .expect("Failed to obtain write lock for diagnostic id");

        match id.as_ref() {
            Some(id) => id.clone(),
            None => {
                let collection_date_string = Utc
                    .timestamp_millis_opt(self.collection_date_in_millis() as i64)
                    .single()
                    .unwrap_or_else(Utc::now)
                    .to_rfc3339_opts(SecondsFormat::Secs, true);

                // Human readable ID
                *id = Some(format!(
                    "{}@{}~{}",
                    self.name,
                    &collection_date_string[..10], // Trim to only date
                    &uuid[..4]
                ));
                id.clone().unwrap()
            }
        }
    }

    pub fn with_name(self, name: String) -> Self {
        Self { name, ..self }
    }

    pub fn with_identifiers(self, identifiers: Identifiers) -> Self {
        Self {
            identifiers: Some(identifiers),
            ..self
        }
    }

    pub fn with_requested_apis(self, requested_apis: BTreeMap<String, RequestedApi>) -> Self {
        let collected_apis = requested_apis
            .iter()
            .filter(|(_, api)| api.status.is_some_and(|status| (200..300).contains(&status)))
            .map(|(name, _)| name.clone())
            .collect();
        Self {
            requested_apis: Some(requested_apis),
            collected_apis: Some(collected_apis),
            ..self
        }
    }

    #[deprecated(note = "use with_requested_apis to include per-request metadata")]
    pub fn with_collected_apis(self, collected_apis: Vec<String>) -> Self {
        Self {
            collected_apis: Some(collected_apis),
            ..self
        }
    }
}

impl DiagnosticManifest {
    pub const FILENAME: &'static str = "diagnostic_manifest.json";
}

impl From<Manifest> for DiagnosticManifest {
    fn from(manifest: Manifest) -> Self {
        // support-diagnostics manifests omit `product` and are Elasticsearch
        // bundles; platform collector manifests omit it too but have no application.
        let (platform, application) = match platform_collector_type(manifest.diag_type.as_deref()) {
            Some(platform) => (platform, None),
            None => manifest.product.unwrap_or(ManifestProduct::Elasticsearch).split(),
        };
        let mut diagnostic = DiagnosticManifest::new(
            manifest.collection_date,
            manifest.diag_version,
            manifest.diagnostic_inputs,
            manifest.included_diagnostics,
            Some("compatible".to_string()),
            application,
            manifest.diag_type,
            manifest.runner,
            manifest
                .product_version
                .map(|v| v.original_value.map(|v| v.to_string()).unwrap_or_default()),
        );
        if platform != Platform::Unknown {
            diagnostic.set_platform(platform);
        }
        match manifest.requested_apis {
            Some(requested_apis) => diagnostic.with_requested_apis(requested_apis),
            None => diagnostic,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BundleOrigin, DiagnosticManifest, Manifest, RequestedApi};
    use crate::data::{Application, Platform};
    use std::collections::BTreeMap;

    fn manifest_with(
        application: Option<Application>,
        platform: Option<Platform>,
        r#type: Option<&str>,
        runner: Option<&str>,
    ) -> DiagnosticManifest {
        let mut manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-test".to_string()),
            None,
            None,
            Some("support".to_string()),
            application,
            r#type.map(str::to_string),
            runner.map(str::to_string),
            Some("8.19.3".to_string()),
        );
        if let Some(platform) = platform {
            manifest.set_platform(platform);
        }
        manifest
    }

    #[test]
    fn detects_ece_platform_from_runner_indicator() {
        let manifest = manifest_with(None, None, Some("api"), Some("ece"));
        assert_eq!(manifest.platform(), Platform::ECE);
        assert!(!manifest.has_explicit_platform());
    }

    #[test]
    fn detects_eck_platform_from_diag_type_indicator() {
        let manifest = manifest_with(None, None, Some("eck-diagnostics"), Some("unknown"));
        assert_eq!(manifest.platform(), Platform::ECK);
    }

    #[test]
    fn eck_manifest_json_without_product_is_platform_only() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"diagType": "eck-diagnostics", "collectionDate": "2026-01-15T10:00:00.000000000Z"}"#,
        )
        .expect("eck manifest.json");
        let manifest = DiagnosticManifest::from(manifest);
        assert_eq!(manifest.platform(), Platform::ECK);
        assert_eq!(manifest.application(), None);
    }

    #[test]
    fn ece_manifest_json_without_product_is_platform_only() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"diagType": "ece-diagnostics", "runner": "ece", "collectionDate": "2026-02-01T10:00:00.000Z"}"#,
        )
        .expect("ece manifest.json");
        let manifest = DiagnosticManifest::from(manifest);
        assert_eq!(manifest.platform(), Platform::ECE);
        assert_eq!(manifest.application(), None);
        assert_eq!(manifest.bundle_origin(), BundleOrigin::Platform(Platform::ECE));
    }

    #[test]
    fn detects_kubernetes_platform_from_diag_type_indicator() {
        let manifest = manifest_with(None, None, Some("k8s-platform-diagnostics"), Some("unknown"));
        assert_eq!(manifest.platform(), Platform::KubernetesPlatform);
    }

    #[test]
    fn indeterminate_provenance_is_unknown() {
        // A legacy support-diagnostics bundle: no platform indicators at all
        let manifest = manifest_with(Some(Application::Elasticsearch), None, Some("api"), Some("unknown"));
        assert_eq!(manifest.platform(), Platform::Unknown);
        assert_eq!(manifest.application(), Some(Application::Elasticsearch));
    }

    #[test]
    fn platform_product_yields_platform_only_classification() {
        let manifest = manifest_with(None, Some(Platform::ECK), Some("eck-diagnostics"), Some("esdiag"));
        assert!(manifest.has_explicit_platform());
        assert_eq!(manifest.platform(), Platform::ECK);
        assert_eq!(manifest.application(), None);
        assert_eq!(manifest.type_key(), "elastic-cloud-kubernetes");
    }

    #[test]
    fn ece_manifest_carries_no_application_or_included_diagnostics() {
        let manifest = manifest_with(None, Some(Platform::ECE), Some("diagnostic"), Some("ece"));

        assert_eq!(manifest.platform(), Platform::ECE);
        assert_eq!(manifest.application(), None);
        assert!(manifest.included_diagnostics.is_none());
    }

    #[test]
    fn set_platform_overrides_detection_and_wins_for_children() {
        let mut manifest = manifest_with(Some(Application::Elasticsearch), None, Some("api"), Some("unknown"));
        manifest.set_platform(Platform::ECK);
        assert_eq!(manifest.platform(), Platform::ECK);
        // The application axis is untouched by platform propagation
        assert_eq!(manifest.application(), Some(Application::Elasticsearch));
        assert_eq!(manifest.type_key(), "elasticsearch");
    }

    #[test]
    fn explicit_platform_round_trips_through_serde() {
        let mut manifest = manifest_with(Some(Application::Elasticsearch), None, Some("api"), Some("unknown"));
        manifest.set_platform(Platform::SelfManaged);
        let json = serde_json::to_string(&manifest).expect("serialize manifest");
        let parsed: DiagnosticManifest = serde_json::from_str(&json).expect("deserialize manifest");
        assert!(parsed.has_explicit_platform());
        assert_eq!(parsed.platform(), Platform::SelfManaged);
        assert_eq!(parsed.application(), Some(Application::Elasticsearch));
    }

    #[test]
    fn legacy_manifest_without_platform_fields_still_deserializes() {
        let manifest: DiagnosticManifest = serde_json::from_str(
            r#"{
              "mode": "support",
              "product": "elasticsearch",
              "diagnostic": "esdiag-0.16.0-SNAPSHOT",
              "type": "elasticsearch_diagnostic",
              "runner": "esdiag",
              "version": "8.19.3",
              "timestamp": "2026-04-25T20:52:09.948Z"
            }"#,
        )
        .expect("legacy manifest should deserialize");
        assert!(!manifest.has_explicit_platform());
        assert_eq!(manifest.platform(), Platform::Unknown);
        assert_eq!(manifest.application(), Some(Application::Elasticsearch));
    }

    #[test]
    fn older_esdiag_manifest_with_unknown_and_absent_esdiag_fields_deserializes() {
        let manifest: DiagnosticManifest = serde_json::from_str(
            r#"{
              "mode": "support",
              "diagnostic": "esdiag-0.12.0",
              "type": "elasticsearch_diagnostic",
              "runner": "esdiag",
              "version": "8.11.0",
              "timestamp": "2024-02-03T04:05:06.000Z",
              "future_field": "ignored"
            }"#,
        )
        .expect("older ESDiag manifest should deserialize");

        assert_eq!(manifest.platform(), Platform::Unknown);
        assert_eq!(manifest.application(), None);
        assert_eq!(manifest.collection_date_in_millis(), 1_706_933_106_000);
    }

    #[test]
    fn historical_manifest_product_fixtures_preserve_wire_values_and_classification() {
        let fixtures = [
            ("agent", Platform::Unknown, Some(Application::Agent)),
            ("ece", Platform::ECE, None),
            ("eck", Platform::ECK, None),
            ("elasticcloudhosted", Platform::ElasticCloudHosted, None),
            ("elasticsearch", Platform::Unknown, Some(Application::Elasticsearch)),
            ("kibana", Platform::Unknown, Some(Application::Kibana)),
            ("kubernetesplatform", Platform::KubernetesPlatform, None),
            ("logstash", Platform::Unknown, Some(Application::Logstash)),
            ("unknown", Platform::Unknown, None),
        ];

        for (product, platform, application) in fixtures {
            let manifest: DiagnosticManifest = serde_json::from_value(serde_json::json!({
                "product": product,
                "timestamp": "2026-04-25T20:52:09.948Z"
            }))
            .unwrap_or_else(|error| panic!("historical product {product} should deserialize: {error}"));

            assert_eq!(manifest.platform(), platform, "unexpected platform for {product}");
            assert_eq!(
                manifest.application(),
                application,
                "unexpected application for {product}"
            );

            let serialized = serde_json::to_value(&manifest).expect("serialize manifest");
            assert_eq!(
                serialized["product"], product,
                "product wire value changed for {product}"
            );
            assert!(serialized.get("platform").is_none());
            assert!(serialized.get("application").is_none());
        }
    }

    #[test]
    fn historical_manifest_product_aliases_remain_accepted() {
        for (product, application) in [
            ("es", Some(Application::Elasticsearch)),
            ("kb", Some(Application::Kibana)),
            ("ls", Some(Application::Logstash)),
            ("hosted", None),
            ("elastic-cloud-hosted", None),
            ("mki", None),
        ] {
            let manifest: DiagnosticManifest = serde_json::from_value(serde_json::json!({
                "product": product,
                "timestamp": "2026-04-25T20:52:09.948Z"
            }))
            .unwrap_or_else(|error| panic!("legacy product alias {product} should deserialize: {error}"));

            assert_eq!(manifest.application(), application);
        }
    }

    #[test]
    fn platform_collector_manifest_without_product_is_a_platform_bundle() {
        for (diag_type, platform) in [
            ("eck-diagnostics", Platform::ECK),
            ("k8s-platform-diagnostics", Platform::KubernetesPlatform),
        ] {
            let manifest: Manifest = serde_json::from_value(serde_json::json!({
                "diagType": diag_type,
                "diagVersion": "1.0.0",
                "collectionDate": "2025-03-24T14:25:08.1452884-05:00",
                "includedDiagnostics": [
                    {"diagType": "kibana", "diagPath": "ns/kibana/kb"},
                    {"diagType": "elasticsearch", "diagPath": "ns/elasticsearch/es"}
                ]
            }))
            .expect("platform collector manifest should deserialize");

            let manifest = DiagnosticManifest::from(manifest);
            assert_eq!(manifest.platform(), platform, "platform for {diag_type}");
            assert_eq!(manifest.application(), None, "application for {diag_type}");
            assert_eq!(manifest.bundle_origin(), BundleOrigin::Platform(platform));
            assert_eq!(manifest.child_diagnostics().map(<[_]>::len), Some(2));
        }
    }

    #[test]
    fn manifest_without_product_or_collector_type_stays_elasticsearch() {
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "diagType": "elasticsearch_diagnostic",
            "collectionDate": "2025-03-24T19:25:39.821Z"
        }))
        .expect("support-diagnostics manifest should deserialize");

        let manifest = DiagnosticManifest::from(manifest);
        assert_eq!(
            manifest.bundle_origin(),
            BundleOrigin::Application(Application::Elasticsearch)
        );
    }

    #[test]
    fn application_bundle_on_a_platform_keeps_application_origin() {
        let mut manifest = manifest_with(
            Some(Application::Elasticsearch),
            None,
            Some("elasticsearch_diagnostic"),
            Some("cli"),
        );
        manifest.included_diagnostics = Some(vec![super::DiagPath::default()]);
        manifest.set_platform(Platform::ECK);

        assert_eq!(
            manifest.bundle_origin(),
            BundleOrigin::Application(Application::Elasticsearch)
        );
        assert!(manifest.child_diagnostics().is_none());
    }

    #[test]
    fn platform_only_bundle_without_collector_type_is_a_platform_origin() {
        let manifest = manifest_with(None, Some(Platform::ECE), Some("diagnostic"), Some("ece"));
        assert_eq!(manifest.bundle_origin(), BundleOrigin::Platform(Platform::ECE));

        let unknown = manifest_with(None, None, Some("diagnostic"), Some("unknown"));
        assert_eq!(unknown.bundle_origin(), BundleOrigin::Unknown);
    }

    #[test]
    fn support_diagnostics_manifest_converts_with_tolerant_inference() {
        let manifest: Manifest = serde_json::from_str(
            r#"{
              "diagType": "elasticsearch_diagnostic",
              "diagnosticInputs": "--diagnostic elasticsearch",
              "diagVersion": "support-diagnostics-8.19.0",
              "runner": "ece",
              "collectionDate": "2024-02-03T04:05:06.000Z",
              "Product Version": {
                "originalValue": "8.19.0",
                "value": "8.19.0",
                "major": 8,
                "minor": 19,
                "patch": 0,
                "stable": true
              },
              "supportDiagnosticsOnlyField": "ignored"
            }"#,
        )
        .expect("support-diagnostics manifest should deserialize");

        let manifest = DiagnosticManifest::from(manifest);
        assert_eq!(manifest.platform(), Platform::ECE);
        assert_eq!(manifest.application(), Some(Application::Elasticsearch));
        assert!(!manifest.has_explicit_platform());
    }

    #[test]
    fn platform_inference_does_not_rewrite_manifest() {
        let manifest: DiagnosticManifest = serde_json::from_str(
            r#"{
              "mode": "support",
              "product": "elasticsearch",
              "diagnostic": "esdiag-0.16.0-SNAPSHOT",
              "type": "elasticsearch_diagnostic",
              "runner": "ece",
              "version": "8.19.3",
              "timestamp": "2026-04-25T20:52:09.948Z"
            }"#,
        )
        .expect("legacy manifest should deserialize");

        assert_eq!(manifest.platform(), Platform::ECE);
        let value = serde_json::to_value(&manifest).expect("serialize manifest");
        assert!(value.get("platform").is_none());
    }

    #[test]
    fn new_sets_collection_date_millis_from_timestamp() {
        let manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-0.18.0-SNAPSHOT".to_string()),
            None,
            None,
            Some("support".to_string()),
            Some(Application::Elasticsearch),
            Some("elasticsearch_diagnostic".to_string()),
            Some("esdiag".to_string()),
            Some("8.19.3".to_string()),
        );

        assert_eq!(manifest.collection_date_millis, Some(1_777_148_323_610));
    }

    #[test]
    fn parse_collection_date_millis_rejects_pre_epoch_timestamp() {
        assert_eq!(
            DiagnosticManifest::parse_collection_date_millis("1969-12-31T23:59:59Z"),
            None
        );
    }

    #[test]
    fn collection_date_in_millis_uses_stored_value_first() {
        let mut manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-0.18.0-SNAPSHOT".to_string()),
            None,
            None,
            Some("support".to_string()),
            Some(Application::Elasticsearch),
            Some("elasticsearch_diagnostic".to_string()),
            Some("esdiag".to_string()),
            Some("8.19.3".to_string()),
        );
        manifest.collection_date = "not-a-date".to_string();

        assert_eq!(manifest.collection_date_in_millis(), 1_777_148_323_610);
    }

    #[test]
    fn collection_date_in_millis_treats_zero_as_missing() {
        let mut manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-0.18.0-SNAPSHOT".to_string()),
            None,
            None,
            Some("support".to_string()),
            Some(Application::Elasticsearch),
            Some("elasticsearch_diagnostic".to_string()),
            Some("esdiag".to_string()),
            Some("8.19.3".to_string()),
        );
        manifest.collection_date_millis = Some(0);

        assert_eq!(manifest.collection_date_in_millis(), 1_777_148_323_610);
    }

    #[test]
    fn collection_date_in_millis_rejects_out_of_range_stored_value() {
        let mut manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-0.18.0-SNAPSHOT".to_string()),
            None,
            None,
            Some("support".to_string()),
            Some(Application::Elasticsearch),
            Some("elasticsearch_diagnostic".to_string()),
            Some("esdiag".to_string()),
            Some("8.19.3".to_string()),
        );
        manifest.collection_date_millis = Some(u64::MAX);

        assert_eq!(manifest.collection_date_in_millis(), 1_777_148_323_610);
        assert_eq!(
            manifest.diagnostic_id("abcd1234"),
            "elasticsearch_diagnostic@2026-04-25~abcd"
        );
    }

    #[test]
    fn requested_api_retries_defaults_for_legacy_manifests() {
        let manifest: DiagnosticManifest = serde_json::from_str(
            r#"{
              "mode": "support",
              "product": "elasticsearch",
              "flags": null,
              "diagnostic": "esdiag-0.18.0-SNAPSHOT",
              "type": "elasticsearch_diagnostic",
              "runner": "esdiag",
              "version": "6.8.23",
              "timestamp": "2026-04-25T20:52:09.948Z",
              "collection_date_millis": 1777150329948,
              "included_diagnostics": null,
              "name": "elasticsearch_diagnostic",
              "diagnostic_id": null,
              "identifiers": null,
              "requested_apis": {
                "nodes": {
                  "status": 200,
                  "response_time_ms": 191,
                  "response_size_bytes": 14005
                }
              }
            }"#,
        )
        .expect("legacy diagnostic_manifest.json should deserialize");

        let requested_apis = manifest.requested_apis.expect("requested APIs");
        let nodes = requested_apis.get("nodes").expect("nodes API metadata");
        assert_eq!(nodes.retries, 0);
        assert_eq!(nodes.status, Some(200));
        assert_eq!(nodes.response_time_ms, 191);
        assert_eq!(nodes.response_size_bytes, 14005);
    }

    #[test]
    fn collected_apis_deserializes_for_legacy_consumers() {
        let manifest: DiagnosticManifest = serde_json::from_str(
            r#"{
              "mode": "support",
              "product": "elasticsearch",
              "flags": null,
              "diagnostic": "esdiag-0.18.0-SNAPSHOT",
              "type": "elasticsearch_diagnostic",
              "runner": "esdiag",
              "version": "6.8.23",
              "timestamp": "2026-04-25T20:52:09.948Z",
              "collection_date_millis": 1777150329948,
              "included_diagnostics": null,
              "name": "elasticsearch_diagnostic",
              "diagnostic_id": null,
              "identifiers": null,
              "collected_apis": ["nodes"]
            }"#,
        )
        .expect("legacy diagnostic_manifest.json should deserialize");

        assert_eq!(manifest.collected_apis, Some(vec!["nodes".to_string()]));
    }

    #[test]
    fn requested_apis_serializes_deprecated_collected_apis_list() {
        let manifest = DiagnosticManifest::new(
            "2026-04-25T20:18:43.610Z".to_string(),
            Some("esdiag-0.18.0-SNAPSHOT".to_string()),
            None,
            None,
            Some("support".to_string()),
            Some(Application::Elasticsearch),
            Some("elasticsearch_diagnostic".to_string()),
            Some("esdiag".to_string()),
            Some("8.19.3".to_string()),
        )
        .with_requested_apis(BTreeMap::from([
            (
                "nodes".to_string(),
                RequestedApi {
                    status: Some(200),
                    retries: 0,
                    response_time_ms: 191,
                    response_size_bytes: 14005,
                },
            ),
            (
                "missing_api".to_string(),
                RequestedApi {
                    status: Some(404),
                    retries: 0,
                    response_time_ms: 12,
                    response_size_bytes: 42,
                },
            ),
        ]));

        let value = serde_json::to_value(&manifest).expect("serialize manifest");
        assert_eq!(value["requested_apis"]["nodes"]["status"], 200);
        assert_eq!(value["requested_apis"]["missing_api"]["status"], 404);
        assert_eq!(value["collected_apis"], serde_json::json!(["nodes"]));
    }

    #[test]
    fn legacy_manifest_requested_apis_survive_conversion() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"diagType":"ece-diagnostics","collectionDate":"2026-12-23T18:47:59Z","runner":"ece",
                "requested_apis":{"platform":{"status":200,"response_time_ms":1,"response_size_bytes":2},
                                  "platform_infrastructure_allocators":{"status":null,"response_time_ms":0,"response_size_bytes":0}}}"#,
        )
        .expect("manifest");
        let diagnostic: DiagnosticManifest = manifest.into();
        let apis = diagnostic.requested_apis.expect("requested apis");
        assert_eq!(apis["platform"].status, Some(200));
        assert_eq!(apis["platform_infrastructure_allocators"].status, None);
    }
}
