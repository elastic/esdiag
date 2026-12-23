## Why

Elastic Cloud Enterprise (ECE) platform diagnostic snapshots are currently rejected
as unsupported bundles (`Unsupported product or diagnostic bundle`, skipped by design),
leaving Dedicated Support Engineers (DSEs) to unpack and inspect raw ECE Admin API v1
JSON responses manually ([elastic/esdiag#117](https://github.com/elastic/esdiag/issues/117)).
Without indexed ECE platform telemetry, DSEs cannot consolidate hardware across
allocators and zones, compare CPU/storage/memory consumption across collection dates
for the same platform, diagnose memory pressure and zone imbalance, or flag
over- and under-consumed allocators against thresholds in Kibana.

## What Changes

- **Target product**: Elastic Cloud Enterprise (ECE) platform diagnostic snapshots
  (`platform: ECE`, `application: None`), acquired either via live `Collect` against
  the ECE Admin API v1 (ADR-0019 Amendment) or via `Load` of an existing snapshot.
  Application diagnostics collected on ECE (`runner: ece` with an application such as
  `elasticsearch`) continue to route to their application processor unchanged.
- Add live `esdiag collect` support for ECE Admin API v1 hosts (`Application::Ece`,
  `assets/ece/sources.yml`, `EceReceiver`, `Collector::Ece`) with Basic and API key
  authentication, `accept_invalid_certs` support, redacted `Authorization` headers,
  pre-write stripping of `settings`/`external_links`/secret fields, and a
  `manifest.json` (`runner: "ece"`) that round-trips directly into `esdiag process`.
- Add a typed `elastic_cloud_enterprise` processor module modelled on
  `elastic_cloud_kubernetes` (implementing `DiagnosticProcessor` with a
  `Discovered -> Indexed -> Exported` typestate and `DocumentExporter`), wired into
  `Diagnostic::try_new`, `Diagnostic::process`, `Diagnostic::origin`, and
  `ProcessSelection`.
- Remove supported ECE platform bundles (those containing at least one recognized ECE
  Admin API v1 snapshot file) from the `UNSUPPORTED_PRODUCT_OR_DIAGNOSTIC_BUNDLE`
  fallback while keeping unsupported/empty ECE bundles on the existing by-design skip
  path.
- Emit documents to five new ESDiag-owned `metrics-ece.*-esdiag` data streams
  following ADR-0015:
  - `metrics-ece.platform-esdiag` — one document per ECE region per bundle: platform
    and region identity (`ece.platform.id`, `ece.region.id`), ECE version, component
    health (allocators, runners, proxies, constructors, coordinators, ZooKeeper,
    container sets), consolidated capacity/consumption totals, memory spread/imbalance,
    and over/under-consumed allocator counts.
  - `metrics-ece.allocator.hardware-esdiag` — one document per allocator per bundle:
    allocator identity (`allocator_id`, `host_ip`, `public_hostname`, `zone_id`), build
    version, features, allowlisted metadata, total memory/storage/CPU hardware, health
    checks, maintenance state, and joined host runner roles.
  - `metrics-ece.allocator.capacity-esdiag` — one document per allocator per bundle:
    memory total/used/available and `memory_used_pct`, physical storage total and
    estimated committed storage quota (`storage.quota_committed_mb`,
    `storage_quota_committed_pct`, `storage.estimated: true`, which can exceed 100%
    when disk quotas are overcommitted relative to physical disk), CPU available and
    quota-share estimate (`cpu.allocated_cpus`, `cpu_used_pct`, `cpu.estimated: true`),
    instance/deployment counts, zone/platform pressure and imbalance deltas, and
    configurable memory-only threshold-based over/under-consumption flags
    (`utilization.status`, `utilization.over_consumed`, `utilization.under_consumed`).
  - `metrics-ece.instance-esdiag` — one document per placed instance per bundle:
    allocator/zone placement, deployment/cluster identity, instance configuration ID,
    `node_memory` and share of allocator memory, estimated committed storage quota
    (`storage_quota_committed_mb`) and CPU quota share (`estimated_cpus`),
    instance/cluster health, moving state, and pending plan version/zone count.
  - `metrics-ece.runner-esdiag` — one document per runner per bundle: runner identity,
    zone, build info, roles, containers/container sets, enabled features, allowlisted
    tags, and health checks.
- Tolerate ECE API error envelopes (`{"errors": [...]}`), absent optional files
  (`deployments.json`, `platform/configuration/instances.json`), and empty lists
  without degrading healthy snapshots.
- Add `esdiag@ece-metadata` and `esdiag@ece-mappings` component templates and five
  matching index templates under `assets/elasticsearch/`, verified by the existing
  stream/template drift test.
- Add four ECE Kibana dashboards (`ECE Hardware Overview`, `ECE Consumption Trend`,
  `ECE Memory Pressure`, `ECE Over-Under Utilisation`), five pinned `-esdiag` data
  views, and an `ECE Overviews` links panel under `assets/kibana/esdiag/`, and route
  ECE platform diagnostic Kibana links (`KibanaLinkTarget::EcePlatform`) to
  `ECE Hardware Overview`.
- Support configurable over/under-consumption thresholds via
  `ESDIAG_ECE_MEMORY_OVER_PCT` (default `80.0`) and `ESDIAG_ECE_MEMORY_UNDER_PCT`
  (default `20.0`), recorded on emitted documents and documented for both index-time
  and Kibana query-time adjustment.

## Capabilities

### New Capabilities

- `ece-platform-processing`: ECE Admin API v1 platform snapshot discovery, typed
  allowlisted parsing, cross-file enrichment, five `metrics-ece.*-esdiag` streams,
  zone/platform memory pressure and imbalance calculations, configurable over/under
  utilization flags, `ProcessSelection` filtering, templates, dashboards, and Kibana
  link targeting.

### Modified Capabilities

- `diagnostic-workflow`: Route supported `BundleOrigin::Platform(Platform::ECE)`
  bundles to `ElasticCloudEnterpriseDiagnostic` instead of the unsupported fallback;
  recognize `diagType: "ece-diagnostics"` as a platform collector type in manifest
  detection.

## Impact

- **Surface**: Core processing logic (`crates/esdiag-core/src/processor/`),
  `ApiResolver` processing definitions, Kibana link target resolution
  (`crates/esdiag-core/src/exporter/mod.rs`), Elasticsearch templates
  (`assets/elasticsearch/`), Kibana saved objects (`assets/kibana/esdiag/`), and
  runtime threshold configuration via environment variables.
- **Code**: `crates/esdiag-core/src/data/application.rs`,
  `crates/esdiag-core/src/data/known_host.rs`,
  `crates/esdiag-core/src/receiver/ece.rs`,
  `crates/esdiag-core/src/processor/elastic_cloud_enterprise/`,
  `crates/esdiag-core/src/processor/collector.rs`,
  `crates/esdiag-core/src/processor/diagnostic/data_source.rs`,
  `crates/esdiag-core/src/processor/mod.rs`, `crates/esdiag-core/src/processor/api.rs`,
  `crates/esdiag-core/src/processor/diagnostic/diagnostic_manifest.rs`,
  `crates/esdiag-core/src/exporter/mod.rs`, `assets/ece/sources.yml`,
  `assets/elasticsearch/`, `assets/kibana/esdiag/`,
  `tests/archives/ece-diagnostics-synthetic*/`,
  `tests/integration/ece_archive_processing_tests.rs`,
  `tests/integration/ece_collection_tests.rs`.
- **Dependencies**: None new.
- **Compatibility**: Additive; new data streams, templates, dashboards, and ECE live
  collection only. Existing application bundles collected on ECE (`runner: ece` +
  `application: Some`), unsupported/empty ECE platform bundles, and `Load`-only
  ECK/KubernetesPlatform/Agent rules retain existing behavior.
- **Docs**: `docs/adr/0019-acquisition-mode-api-collect-only-es-kibana-logstash.md`,
  `CONTEXT.md`, `docs/command-line.md`, `docs/reference/kibana-dashboards.md`,
  `CHANGELOG.md`, and
  `crates/esdiag-core/src/processor/elastic_cloud_enterprise/diagnostic.md`.
