## 1. Synthetic fixtures and failing tests (TDD)

- [x] 1.1 Create redacted synthetic ECE baseline fixture at `tests/archives/ece-diagnostics-synthetic/` with `manifest.json` (`runner: "ece"`, `product: "ece"`, `diagType: "ece-diagnostics"`), `platform.json`, `platform_infrastructure_allocators.json`, `platform_infrastructure_runners.json`, `deployments.json`, and `platform/configuration/instances.json` using RFC 5737 test IPs and fictional identifiers, plus allowlist sentinel fields
- [x] 1.2 Create second redacted synthetic ECE fixture at `tests/archives/ece-diagnostics-synthetic-skewed/` with a later `collectionDate`, same `ece.platform.id`, and skewed allocator memory load (over >=80% and under <20%) for trend, imbalance, and threshold-flag tests
- [x] 1.3 Write integration tests in `tests/integration/ece_archive_processing_tests.rs` covering both fixtures, cross-bundle consolidation on `ece.platform.id`, time comparison on `@timestamp`/`diagnostic.collection_date`, memory pressure/imbalance, default and custom over/under thresholds, allowlist isolation, `ProcessSelection`, and unsupported empty ECE bundle fallback

## 2. Manifest detection and ECE processor core

- [x] 2.1 Recognize `diagType: "ece-diagnostics"` in `diagnostic_manifest.rs` alongside existing `runner: "ece" | "elastic-cloud-enterprise"` and `product: "ece"` detection
- [x] 2.2 Implement `crates/esdiag-core/src/processor/elastic_cloud_enterprise/` modelled on `elastic_cloud_kubernetes/`: `mod.rs`, `metadata.rs`, `resources.rs`, `thresholds.rs`, `bundle.rs` (`Discovered` -> `Indexed` -> `Exported` typestate and `EceLookups`), `platform.rs`, `allocator.rs`, `instance.rs`, `runner.rs`, and `diagnostic.md`
- [x] 2.3 Wire `ElasticCloudEnterpriseDiagnostic` into `Diagnostic::try_new`, `Diagnostic::process`, `Diagnostic::origin`, and `ProcessSelection` (`crates/esdiag-core/src/processor/mod.rs` and `api.rs`), keeping unsupported/empty ECE bundles on `UNSUPPORTED_PRODUCT_OR_DIAGNOSTIC_BUNDLE`
- [x] 2.4 Add `KibanaLinkTarget::EcePlatform` in `crates/esdiag-core/src/exporter/mod.rs` targeting `ece-hardware-overview` and add unit tests

## 3. Elasticsearch templates and Kibana dashboards

- [x] 3.1 Add `esdiag@ece-metadata.json` and `esdiag@ece-mappings.json` component templates under `assets/elasticsearch/component_templates/` and add `esdiag@ece-metadata.json` to the provenance template test
- [x] 3.2 Add the five `metrics-ece.*.json` index templates under `assets/elasticsearch/index_templates/` verifying ADR-0015 stream/template drift test passes
- [x] 3.3 Add the five ECE data views, `ECE Overviews` links panel, and four dashboards (`ECE Hardware Overview`, `ECE Consumption Trend`, `ECE Memory Pressure`, `ECE Over-Under Utilisation`) under `assets/kibana/esdiag/objects/` and register them in `assets/kibana/esdiag/manifest/saved_objects.json`
- [x] 3.4 Run `bin/sync-crate-assets.sh` so embedded crate assets stay synchronized

## 4. Docs and verification

- [x] 4.1 Update `CONTEXT.md`, `docs/command-line.md`, `docs/reference/kibana-dashboards.md`, and `CHANGELOG.md` (following `.agents/skills/changelog/SKILL.md`, referencing only `elastic/esdiag#117`)
- [x] 4.2 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` and verify all pass

## 5. Storage quota semantics & live ECE collection (ADR-0019 Amendment)

- [x] 5.1 Rename storage estimate fields across ECE processor, mappings, dashboards (`Storage quota committed (%, est.)`), docs, openspec, and tests to quota-committed semantics (`storage.quota_committed_mb`, `storage_quota_committed_pct`, `instance.storage_quota_committed_mb`, `storage.estimated: true`), removing misleading storage `used`/`available` naming and verifying >100% overcommitment never drives over/under flags
- [x] 5.2 Add `Application::Ece`, `assets/ece/sources.yml`, `data_source.rs` registration, `receiver/ece.rs` (`Receiver::Ece`), and `processor/elastic_cloud_enterprise/collector.rs` (`Collector::Ece`) with Basic/ApiKey auth, `accept_invalid_certs`, timeouts, credential redaction, and pre-write stripping of `settings`/`external_links`/secret fields
- [x] 5.3 Add mock-server integration tests in `tests/integration/ece_collection_tests.rs` covering `collect -> process` round-trip, secret/settings scrubbing, 401 failure handling, and `accept_invalid_certs`
- [x] 5.4 Append dated Amendment (2026-12-23) to `docs/adr/0019-acquisition-mode-api-collect-only-es-kibana-logstash.md`, update `CONTEXT.md`, `docs/command-line.md`, `openspec/`, `CHANGELOG.md`, and run `bin/sync-crate-assets.sh`
