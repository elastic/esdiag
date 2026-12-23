# ece-platform-processing Specification

## Purpose
Index Elastic Cloud Enterprise (ECE) Admin API v1 platform snapshots into ESDiag data
streams so Dedicated Support Engineers can inspect consolidated allocator hardware,
compare CPU/storage/memory consumption over time across bundles for a platform,
diagnose memory pressure and zone imbalance, and surface over- and under-consumed
allocators in Kibana.

## Requirements

### Requirement: Supported ECE platform snapshots are processed, unsupported ECE bundles stay skipped
The ECE diagnostic processor SHALL process Loaded ECE platform bundles
(`BundleOrigin::Platform(Platform::ECE)`) that contain at least one recognized ECE
Admin API v1 snapshot file (`platform.json`, `platform_infrastructure_allocators.json`,
`platform_infrastructure_runners.json`, `deployments.json`,
`platform_configuration_instances.json`, or their API-path equivalents). Platform
documents SHALL carry `diagnostic.platform` = `elastic-cloud-enterprise`, no
`diagnostic.application`, and `diagnostic.id`, `diagnostic.collection_date`, and
`ece.platform.id` join keys. An ECE platform bundle containing none of the recognized
snapshot files SHALL continue to return the unsupported bundle error (skipped by
design). Application diagnostics collected on ECE (`runner: ece` with an application)
SHALL continue to route to their application processor.

#### Scenario: Supported ECE snapshot produces platform streams
- **GIVEN** an ECE bundle whose manifest identifies `Platform::ECE` with no application and that contains `platform.json` and `platform_infrastructure_allocators.json`
- **WHEN** the bundle is processed
- **THEN** documents MUST be emitted to the matching `metrics-ece.*-esdiag` data streams
- **AND** every emitted document MUST carry `diagnostic.platform` = `elastic-cloud-enterprise` and omit `diagnostic.application`

#### Scenario: Empty or unrecognized ECE bundle remains unsupported
- **GIVEN** an ECE bundle whose manifest identifies `Platform::ECE` with no application and that contains no recognized ECE snapshot files
- **WHEN** the bundle is processed
- **THEN** processing MUST return the unsupported product or diagnostic bundle error (skipped by design)

#### Scenario: Application diagnostic collected on ECE keeps application processing
- **GIVEN** an Elasticsearch diagnostic bundle whose manifest carries `runner: "ece"` and `product: "elasticsearch"`
- **WHEN** the bundle is processed
- **THEN** it MUST be processed by the Elasticsearch processor with `diagnostic.platform` = `elastic-cloud-enterprise` and `diagnostic.application` = `elasticsearch`

### Requirement: Cross-bundle platform consolidation and time comparison
Every ECE platform document SHALL carry `ece.platform.id`, `diagnostic.id`,
`diagnostic.collection_date`, and `@timestamp` set to the bundle's collection date so
multiple snapshots from the same ECE platform can be consolidated and compared across
time.

#### Scenario: Two snapshots of the same platform share platform id and differ in collection date
- **GIVEN** two ECE bundles collected from the same platform on different dates
- **WHEN** both bundles are processed
- **THEN** documents from both bundles MUST share the same `ece.platform.id`
- **AND** their `@timestamp` and `diagnostic.collection_date` MUST reflect each bundle's distinct manifest `collectionDate`
- **AND** their `diagnostic.id` values MUST be distinct

### Requirement: Allocator hardware documents
The processor SHALL emit one `metrics-ece.allocator.hardware-esdiag` document per
allocator in `platform_infrastructure_allocators.json` containing allocator identity
(`ece.allocator.id`, `ece.allocator.host_ip`, `ece.allocator.public_hostname`,
`ece.zone.id`), build info (`version`, `commit_hash`), features, allowlisted scalar
metadata, hardware totals (`hardware.memory.total_mb`, `hardware.memory.total_bytes`,
`hardware.storage.total_mb`, `hardware.storage.total_bytes`,
`hardware.cpu.available_cpus`, `hardware.cpu.additional_master_bonus`), status and
health checks (`connected`, `healthy`, `maintenance_mode`, `is_docker_healthy`,
`is_connected_to_zk`, `has_instances`), and joined runner roles and container count
when a matching runner exists.

#### Scenario: Hardware per allocator and zone is queryable
- **GIVEN** an ECE snapshot with allocators across multiple zones
- **WHEN** the bundle is processed
- **THEN** one `metrics-ece.allocator.hardware-esdiag` document MUST be emitted per allocator with its `ece.zone.id`, memory/storage totals in MB and bytes, and `hardware.cpu.available_cpus`

### Requirement: Allocator capacity, consumption, pressure, and imbalance documents
The processor SHALL emit one `metrics-ece.allocator.capacity-esdiag` document per
allocator containing memory capacity and consumption (`memory.total_mb`,
`memory.used_mb`, `memory.available_mb`, byte equivalents, and `memory_used_pct`),
physical storage capacity and estimated committed disk quota (`storage.total_mb`,
`storage.total_bytes`, `storage.quota_committed_mb`, `storage.quota_committed_bytes`,
`storage_quota_committed_pct`, and `storage.estimated = true` when estimated via
`sum(node_memory * storage_multiplier[instance_configuration_id])` from bare-array or
legacy-wrapped instance configurations — omitting misleading storage `used`/`available`
fields and allowing `storage_quota_committed_pct` to exceed 100% when disk quotas are
overcommitted relative to physical disk), CPU capacity and
quota-share allocation estimate (`cpu.available_cpus`,
`cpu.allocated_cpus = (sum(instance node_memory) / capacity.memory.total) * available_cpus`,
`cpu_used_pct = share * 100`, `cpu.estimated = true` — a quota-share estimate rather
than measured CPU utilisation, independent of instance configuration matching and
guarded when `capacity.memory.total == 0`), instance and deployment
counts, and zone/platform memory pressure and imbalance metrics
(`pressure.zone_memory_used_pct`, `pressure.platform_memory_used_pct`,
`pressure.imbalance_vs_platform_pct`, `pressure.imbalance_vs_zone_pct`,
`pressure.zone_imbalance_vs_platform_pct`, `pressure.platform_spread_pct`).

#### Scenario: Memory usage percentage and availability are computed
- **GIVEN** an allocator with `capacity.memory.total` = `26000` and `capacity.memory.used` = `13312`
- **WHEN** its capacity document is emitted
- **THEN** `memory.available_mb` MUST be `12688`
- **AND** `memory_used_pct` MUST equal `51.2`

#### Scenario: Skewed load across zones surfaces pressure and imbalance
- **GIVEN** a platform with one allocator at >=80% memory used and another at <20% memory used
- **WHEN** capacity documents are emitted
- **THEN** the high-load allocator MUST have a positive `pressure.imbalance_vs_platform_pct`
- **AND** the low-load allocator MUST have a negative `pressure.imbalance_vs_platform_pct`
- **AND** `pressure.platform_spread_pct` MUST equal the difference between the highest and lowest allocator `memory_used_pct`

#### Scenario: Overcommitted storage quota exceeds 100% without driving utilization flags
- **GIVEN** an allocator whose instances have `sum(node_memory * storage_multiplier)` exceeding `capacity.storage.total` (for example 259% committed quota) while `memory_used_pct` is below the over-consumed threshold (for example 37.5%)
- **WHEN** its capacity document is emitted
- **THEN** `storage.quota_committed_mb` and `storage_quota_committed_pct` MUST reflect the full >100% committed quota with `storage.estimated` = `true`
- **AND** `storage.used_mb`, `storage.available_mb`, and `storage_used_pct` MUST NOT be emitted
- **AND** `utilization.status` MUST remain `"normal"` with `utilization.over_consumed` = `false`

### Requirement: Configurable threshold-based over/under-consumption flags
Each `metrics-ece.allocator.capacity-esdiag` document SHALL classify allocator memory
utilization ONLY (never storage quota commitment) against configurable thresholds
(defaults: over-consumed `>= 80%`, under-consumed `< 20%`, overridable via
`ESDIAG_ECE_MEMORY_OVER_PCT` and `ESDIAG_ECE_MEMORY_UNDER_PCT`) and record
`utilization.status` (`over` | `normal` | `under` | `unknown`), `utilization.over_consumed`,
`utilization.under_consumed`, `utilization.over_threshold_pct`, and
`utilization.under_threshold_pct`. Allocators with zero or missing total memory
SHALL be classified as `utilization.status` = `"unknown"` with both flags `false`,
SHALL omit `memory_used_pct` and allocator imbalance deltas, and SHALL be excluded
from region min/max/spread and over/under counters (counted in `unknown_allocators`).

#### Scenario: Default thresholds flag over- and under-consumed allocators
- **GIVEN** default thresholds (over >= 80%, under < 20%) and allocators at 85%, 50%, and 10% memory used
- **WHEN** capacity documents are emitted
- **THEN** the 85% allocator MUST have `utilization.status` = `"over"` and `utilization.over_consumed` = `true`
- **AND** the 50% allocator MUST have `utilization.status` = `"normal"` with both flags `false`
- **AND** the 10% allocator MUST have `utilization.status` = `"under"` and `utilization.under_consumed` = `true`

#### Scenario: Custom thresholds override classification
- **GIVEN** `ESDIAG_ECE_MEMORY_OVER_PCT=60` and `ESDIAG_ECE_MEMORY_UNDER_PCT=30`
- **WHEN** an allocator at 65% and an allocator at 25% are processed
- **THEN** the 65% allocator MUST be flagged `over` with `utilization.over_threshold_pct` = `60`
- **AND** the 25% allocator MUST be flagged `under` with `utilization.under_threshold_pct` = `30`

### Requirement: Instance placement, runner, and platform summary documents
The processor SHALL emit:
- one `metrics-ece.instance-esdiag` document per allocator instance carrying placement
  (`ece.zone.id`, `ece.allocator.id`), deployment/cluster identity, instance
  configuration ID, memory size and allocator share percentage, optional deployment
  name, quota-share `estimated_cpus`, optional `storage_multiplier`-derived
  `storage_quota_committed_mb`, health, moving state, and plan status;
- one `metrics-ece.runner-esdiag` document per runner in
  `platform_infrastructure_runners.json` carrying identity, zone, build info, roles,
  containers and container sets, enabled features, allowlisted tags, and health checks;
- one `metrics-ece.platform-esdiag` document per region in `platform.json` (or one
  platform summary when regions are absent) carrying ECE version, component health
  counts, region-scoped memory/storage/CPU totals, region `memory_used_pct`, memory
  imbalance spread, and over/under/normal/unknown allocator counts. Allocators and
  runners whose zone cannot be mapped to a single region roll up into one `unknown`
  region summary rather than duplicating into every region.

#### Scenario: Instance placement links deployments and allocators
- **GIVEN** an allocator hosting an unhealthy Elasticsearch instance belonging to a deployment in `deployments.json`
- **WHEN** the bundle is processed
- **THEN** a `metrics-ece.instance-esdiag` document MUST be emitted with `ece.allocator.id`, `ece.zone.id`, `ece.deployment.id`, `ece.deployment.name`, `instance.memory_mb`, and `instance.healthy` = `false`

#### Scenario: API error payloads in optional files are tolerated
- **GIVEN** `deployments.json` contains an ECE API error envelope `{"errors":[{"code":"root.resource_not_found","message":"..."}]}`
- **WHEN** the bundle is processed
- **THEN** processing MUST complete without failing
- **AND** instance documents MUST still be emitted without deployment name enrichment

### Requirement: Selective processing via ProcessSelection
When a `ProcessSelection` targeting `elastic-cloud-enterprise` is provided, the
processor SHALL export only the selected ECE source keys while still loading shared
lookups required for enrichment.

#### Scenario: Selecting only allocator capacity exports only that stream
- **GIVEN** a `ProcessSelection` for `elastic-cloud-enterprise` selecting `ece_allocator_capacity`
- **WHEN** an ECE bundle is processed
- **THEN** `metrics-ece.allocator.capacity-esdiag` documents MUST be emitted
- **AND** unselected streams MUST NOT be exported

### Requirement: Indexed fields are allowlisted
The processor SHALL deserialize only allowlisted fields and SHALL NOT index allocator
`settings`, `external_links`, or unrecognized secret/credential fields from any snapshot
file.

#### Scenario: Non-allowlisted fields are dropped
- **GIVEN** a fixture containing sentinel values inside allocator `settings`, `external_links`, and extra deployment/platform secret keys
- **WHEN** the bundle is processed
- **THEN** no emitted document MUST contain any of the sentinel values

### Requirement: ECE stream templates, dashboards, and Kibana link
Every `metrics-ece.*-esdiag` stream SHALL have a matching ESDiag-owned index template
passing the stream/template drift test. Shipped Kibana assets SHALL include data views
pinning `-esdiag` and four dashboards covering Hardware, Consumption Trend, Memory
Pressure, and Over/Under Utilisation. A processed ECE platform bundle's Kibana link
SHALL target the `ECE Hardware Overview` dashboard filtered to its `diagnostic.id`.

#### Scenario: Templates and dashboards pass contract tests
- **WHEN** the asset template and Kibana saved object tests run
- **THEN** all five `metrics-ece.*-esdiag` streams MUST match their index templates without drift
- **AND** all five ECE data views MUST follow the `-esdiag` naming contract
- **AND** `KibanaLinkTarget::for_diagnostic(Platform::ECE, None)` MUST resolve to `ece-hardware-overview`

### Requirement: Live collection from an ECE Admin API v1 host
`esdiag collect` SHALL support saved hosts configured with `Application::Ece`
(`--app ece`), authenticating with `Auth::Basic` or `Auth::Apikey`, honoring
`KnownHost::accept_invalid_certs` and HTTP timeouts, and resolving endpoints from
`assets/ece/sources.yml` (`GET /api/v1/platform` -> `platform.json`,
`/api/v1/platform/infrastructure/allocators` -> `platform_infrastructure_allocators.json`,
`/api/v1/platform/infrastructure/runners` -> `platform_infrastructure_runners.json`,
`/api/v1/deployments` -> `deployments.json`,
`/api/v1/platform/configuration/instances` -> `platform/configuration/instances.json`).
`Collector::Ece` SHALL write `manifest.json` with `runner: "ece"`, `product: "ece"`,
and `diagType: "ece-diagnostics"` so the collected bundle round-trips directly into
`esdiag process`. `EceReceiver` and `Collector::Ece` SHALL keep credentials out of
logs, manifests, and bundles (redacting `Authorization` and stripping `settings`,
`external_links`, and secret/credential/token fields before writing). ECK,
KubernetesPlatform, and Elastic Agent SHALL remain `Load`-only.

#### Scenario: Collect from mock ECE Admin API round-trips into Process without leaking secrets
- **GIVEN** a saved ECE host (`--app ece`) backed by Basic or API key credentials pointing at an ECE Admin API v1 server returning responses containing `settings`, `external_links`, and secret sentinel fields
- **WHEN** `esdiag collect` runs followed by `esdiag process` on the produced bundle
- **THEN** the collected bundle MUST contain `manifest.json` (`runner: "ece"`) and all five JSON files at their configured paths
- **AND** neither the collected bundle nor CLI output MUST contain credentials, `Authorization` values, `settings`, `external_links`, or secret sentinels
- **AND** `esdiag process` MUST complete and emit all five `metrics-ece.*-esdiag` streams

#### Scenario: Unauthorized ECE collection fails cleanly on HTTP 401
- **GIVEN** an ECE host with invalid credentials against an ECE Admin API v1 server returning HTTP 401
- **WHEN** `esdiag collect` runs
- **THEN** collection MUST fail with a non-zero exit reporting HTTP 401
- **AND** the failure output MUST NOT expose credentials or `Authorization` header values

#### Scenario: ECE host honors accept_invalid_certs
- **GIVEN** an ECE host added with `--accept-invalid-certs true`
- **WHEN** `EceReceiver` is constructed from the host and `esdiag collect` runs
- **THEN** `hosts.yml` MUST persist `accept_invalid_certs: true` and `EceReceiver` MUST configure TLS certificate acceptance accordingly
