## Context

An ECE platform diagnostic snapshot contains JSON responses captured from the ECE
Admin API v1:

```text
manifest.json                              product: "ece" / diagType: "ece-diagnostics" / runner: "ece", collectionDate
platform.json                              GET /api/v1/platform
platform_infrastructure_allocators.json    GET /api/v1/platform/infrastructure/allocators
platform_infrastructure_runners.json       GET /api/v1/platform/infrastructure/runners
deployments.json                           GET /api/v1/deployments (optional)
platform_configuration_instances.json      GET /api/v1/platform/configuration/instances (optional)
  (or platform/configuration/instances.json)
```

Some Admin API endpoints may return an error envelope such as
`{"errors":[{"code":"root.resource_not_found","message":"..."}]}` depending on ECE
version or credentials, or may be omitted from a snapshot. Snapshots may also use
either flat underscore-delimited filenames (`platform_infrastructure_allocators.json`)
or API-path subdirectories (`platform/infrastructure/allocators.json`).

Current state:
- `DiagnosticManifest` already maps `runner: "ece" | "elastic-cloud-enterprise"` and
  legacy `product: "ece"` to `Platform::ECE`.
- `Diagnostic::try_new` routes `BundleOrigin::Platform(Platform::ECE)` into the
  catch-all `BundleOrigin::Platform(_) | BundleOrigin::Unknown => Err(eyre!(UNSUPPORTED_PRODUCT_OR_DIAGNOSTIC_BUNDLE))`.
- ADR-0019 Amendment (2026-12-23) reclassifies ECE Admin API v1 (ECE only; ECK/K8P
  and Agent stay `Load`-only) as API-collectable via `Collect`, backed by
  `assets/ece/sources.yml`, `EceReceiver`, and `Collector::Ece`. ADR-0015 requires
  every emitted stream name to match an ESDiag-owned index template and shipped Kibana
  data view.

## Goals / Non-Goals

**Goals:**

- Index ECE Admin API v1 platform snapshots into five `metrics-ece.*-esdiag` streams
  that answer the four DSE questions: consolidated hardware per allocator/zone across
  multiple bundles for a platform, CPU/storage/memory consumption trends by collection
  date, memory usage/availability and pressure/imbalance per allocator and zone, and
  threshold-based over/under-consumption flags.
- Preserve strict allowlist deserialization so sensitive ECE settings, external links,
  or credentials never enter indexed documents.
- Support cross-bundle consolidation on `ece.platform.id` while retaining
  `diagnostic.id` and `diagnostic.collection_date` / `@timestamp` for per-bundle and
  time-series analysis.
- Keep unsupported/empty ECE bundles on `UNSUPPORTED_PRODUCT_OR_DIAGNOSTIC_BUNDLE`.
- Provide configurable memory utilization thresholds with sensible defaults
  (`>= 80%` over-consumed, `< 20%` under-consumed).

- Support live `esdiag collect` against the ECE Admin API v1 (`Application::Ece`,
  `EceReceiver`, `Collector::Ece`, `assets/ece/sources.yml`) with Basic/ApiKey auth,
  `accept_invalid_certs`, timeouts, redacted `Authorization` headers, pre-write
  stripping of `settings`/`external_links`/secret fields, and a `manifest.json`
  (`runner: "ece"`) that round-trips directly into `esdiag process`.

**Non-Goals:**

- Live API collection (`Collect` stage) for ECK, KubernetesPlatform, or Elastic Agent
  (still `Load`-only per ADR-0019).
- Processing host `syscalls/` inside ECE platform bundles (already handled per-source
  by ADR-0021 for application bundles).
- Enriching child Elasticsearch application diagnostics (ECE platform snapshots
  currently carry no `included_diagnostics`).

## File inventory

Legend: ✅ processed into a stream · 🔗 enrichment/metadata only · ❌ not read.

| File (accepted aliases) | Use | Stream / rationale |
| --- | --- | --- |
| `manifest.json` | 🔗 | Existing manifest detection (`Platform::ECE`, `collectionDate`) |
| `platform.json` (`platform/platform.json`) | ✅ | `metrics-ece.platform-esdiag`; supplies `ece.platform.id`, `ece.region.id`, `ece.version` |
| `platform_infrastructure_allocators.json` (`platform/infrastructure/allocators.json`, `allocators.json`) | ✅ | `metrics-ece.allocator.hardware-esdiag`, `metrics-ece.allocator.capacity-esdiag`, `metrics-ece.instance-esdiag` |
| `platform_infrastructure_runners.json` (`platform/infrastructure/runners.json`, `runners.json`) | ✅ | `metrics-ece.runner-esdiag`; joins runner roles/container counts onto allocator hardware docs |
| `deployments.json` (`deployments/deployments.json`) | 🔗 | Optional deployment name/alias/health enrichment on `metrics-ece.instance-esdiag`; error envelopes tolerated |
| `platform_configuration_instances.json` (`platform/configuration/instances.json`) | 🔗 | Optional `storage_multiplier` enrichment for estimated committed disk quota (bare JSON array from live ECE API, or legacy `{"instance_configurations":[...]}` wrapper) |
| `platform_infrastructure_hosts.json` | ❌ | Not an active ECE v1 endpoint (often `root.resource_not_found`); ignored |

## Data stream catalog

| Stream | Grain | Key fields (beyond `diagnostic.*`, `ece.{platform,region}.id`) | Purpose |
| --- | --- | --- | --- |
| `metrics-ece.platform-esdiag` | 1 per region per bundle | `ece.version`, component health (`allocators`, `runners`, `proxies`, `constructors`, `coordinators`, `zookeeper`, `container_sets`), `capacity.{memory,storage,available_cpus,allocated_cpus}`, `memory_used_pct`, `memory_imbalance.{min_used_pct,max_used_pct,spread_pct,zone_spread_pct}`, `utilization.{over_consumed_allocators,under_consumed_allocators,normal_allocators,over_threshold_pct,under_threshold_pct}` | Platform/region summary, multi-bundle trends |
| `metrics-ece.allocator.hardware-esdiag` | 1 per allocator | `ece.zone.id`, `ece.allocator.{id,host_ip,public_hostname,build.*,features,metadata}`, `hardware.{memory.total_mb,memory.total_bytes,storage.total_mb,storage.total_bytes,cpu.available_cpus,cpu.additional_master_bonus}`, `status.*`, `runner.{roles,container_count}` | Consolidated hardware inventory by allocator and zone |
| `metrics-ece.allocator.capacity-esdiag` | 1 per allocator | `ece.zone.id`, `ece.allocator.{id,host_ip}`, `memory.{total_mb,used_mb,available_mb,total_bytes,used_bytes,available_bytes}`, `memory_used_pct`, `storage.{total_mb,total_bytes,quota_committed_mb,quota_committed_bytes,estimated}`, `storage_quota_committed_pct`, `cpu.*`, `cpu_used_pct`, `instances.*`, `deployments.count`, `pressure.{zone_memory_used_pct,platform_memory_used_pct,imbalance_vs_platform_pct,imbalance_vs_zone_pct,zone_imbalance_vs_platform_pct,platform_spread_pct}`, `utilization.{status,over_consumed,under_consumed,over_threshold_pct,under_threshold_pct}` | Consumption & quota-commitment trends, memory pressure/imbalance, memory-only over/under flags |
| `metrics-ece.instance-esdiag` | 1 per instance | `ece.zone.id`, `ece.allocator.{id,host_ip}`, `ece.deployment.{id,name}`, `ece.cluster.{id,name,type}`, `ece.instance.{name,configuration_id}`, `instance.{memory_mb,memory_bytes,allocator_memory_share_pct,storage_quota_committed_mb,estimated_cpus,healthy,cluster_healthy,moving,plan.*}` | Instance placement and workload attribution |
| `metrics-ece.runner-esdiag` | 1 per runner | `ece.zone.id`, `ece.runner.{id,name,host_ip,public_hostname,build.*}`, `runner.{roles,role_count,containers,container_sets,container_count,features,tags}`, `status.*` | Runner roles, containers, and health |

## Decisions

### 1. Typestate lifecycle inside the ECE processor

The outer `Processor<Ready -> Processing -> Completed | Failed>` lifecycle is unchanged.
Inside `ElasticCloudEnterpriseDiagnostic::process`, the ECE bundle transitions through
three explicit consuming states:

```mermaid
stateDiagram-v2
    [*] --> Discovered: probe known ECE snapshot paths (flat and nested)
    Discovered --> Indexed: deserialize allowlisted JSON, tolerate API error envelopes, compute zone/platform lookups and utilization thresholds
    Indexed --> Exported: emit selected metrics-ece.*-esdiag streams via DocumentExporter
    Exported --> [*]
```

- `EceBundle<Discovered>`: records resolved bundle paths for each present ECE source
  (e.g. `platform.json` vs `platform/platform.json`). `has_supported_sources()` gates
  `Diagnostic::try_new` so ECE bundles with zero recognized snapshot files return
  `UNSUPPORTED_PRODUCT_OR_DIAGNOSTIC_BUNDLE`.
- `EceBundle<Indexed>`: holds deserialized inputs plus immutable `EceLookups`:
  - `platform_id` and `region_id` (derived deterministically from `platform.json`
    `platform_id` -> `regions[0].region_id` -> `"unknown"` so multiple bundles from the
    same platform share one `ece.platform.id` regardless of allocator churn).
  - `zone_memory`: per-zone total/used memory and `zone_memory_used_pct`.
  - `platform_memory`: platform-wide total/used memory, `platform_memory_used_pct`,
    min/max allocator used %, allocator spread %, and zone spread %.
  - `runners_by_id` / `runners_by_host_ip`: runner roles and container count for
    enriching allocator hardware docs.
  - `deployments_by_id`: optional deployment name/alias/health from `deployments.json`.
  - `instance_configs_by_id`: optional `storage_multiplier` from
    `platform/configuration/instances.json` (accepting both the live bare JSON array
    and the legacy `{"instance_configurations":[...]}` wrapper).
  - `thresholds`: resolved `UtilizationThresholds { over_pct, under_pct }`.
- `Exported`: consumes `EceBundle<Indexed>`, sends one `ProcessorSummary` per selected
  output stream on `summary_tx`.

### 2. Trait boundaries

- **Receiver**: `EceReceiver` (`receiver/ece.rs`, `Receiver::Ece`) handles live
  `Collect` requests against the ECE Admin API v1 with `Auth::Basic`/`Auth::Apikey`,
  `accept_invalid_certs`, timeouts, sensitive `Authorization` headers, and redacted URL
  display; bundle processing reuses existing `Receiver::read_bundle_json` across
  `ArchiveBytes`, `ArchiveFile`, and `Directory`.
- **Collector**: `EceCollector` (`Collector::Ece`) resolves the five endpoints from
  `assets/ece/sources.yml`, fails fast on HTTP 401, strips `settings`/`external_links`/
  secret keys from JSON payloads before writing, and writes `manifest.json` (`runner:
  "ece"`) so the collected bundle round-trips directly into `Process`.
- **Processor**: `ElasticCloudEnterpriseDiagnostic` implements `DiagnosticProcessor`
  (`try_new`, `process`, `id`, `origin` -> `("ece", "", "platform")`).
- **DocumentExporter**: each of the five output streams implements
  `DocumentExporter<EceLookups, EceMetadata>` (`PlatformSummary`, `AllocatorHardware`,
  `AllocatorCapacity`, `InstancePlacements`, `Runners`), reusing the shared batch send
  and `ProcessorSummary` accounting.
- **ProcessSelection**: `ElasticCloudEnterpriseDiagnostic` honors `ProcessSelection`
  when provided (filtering which source keys are exported), while `assets/ece/sources.yml`
  drives live collection keys via `ApiResolver::resolve_ece`.
- **Exporter**: `KibanaLinkTarget` adds `EcePlatform` targeting `ece-hardware-overview`
  and the `ECE Allocator Capacity` data view, selected when
  `platform == Platform::ECE && application.is_none()`.

### 3. Allowlisted deserialization and API error tolerance

- Every input JSON file deserializes into minimal serde structs containing only
  allowlisted fields (`#[serde(default)]`, unknown fields dropped). Allocator
  `settings`, `external_links`, and deployment credentials/plan secrets are never read.
- Because ECE Admin API v1 returns `{"errors":[{"code":"...","message":"..."}]}` when
  an endpoint is unavailable or unauthorized (observed in live discovery for
  `platform_infrastructure_hosts.json` and missing deployment routes), a response
  object containing a non-empty `errors` array without the expected data key is treated
  as an unavailable source (not a hard parse failure) and recorded cleanly.

### 4. Memory units and pressure/utilization calculations

- ECE Admin API v1 reports allocator `capacity.memory.total`, `capacity.memory.used`,
  `capacity.storage.total`, and instance `node_memory` in MiB (megabytes, e.g. `26000`,
  `2048`, `142250`, `1024`).
- Documents preserve the API's native `_mb` fields (source-aligned per ADR-0013) and
  add computed `_bytes` (`mb * 1_048_576`) for Kibana `bytes` formatting.
- `memory_used_pct` is `(used_mb / total_mb) * 100.0` (0.0 when `total_mb == 0`),
  rounded to 2 decimal places for readability while keeping full numeric precision in
  ES `double` mappings.
- Default utilization thresholds:
  - `over_pct = 80.0` (`ESDIAG_ECE_MEMORY_OVER_PCT`): `memory_used_pct >= over_pct` ->
    `utilization.status = "over"`, `utilization.over_consumed = true`.
  - `under_pct = 20.0` (`ESDIAG_ECE_MEMORY_UNDER_PCT`): `memory_used_pct < under_pct` ->
    `utilization.status = "under"`, `utilization.under_consumed = true`.
  - Otherwise `utilization.status = "normal"`.
  - Environment overrides are validated (`0.0 <= under_pct < over_pct <= 100.0`); invalid
    values log a warning and fall back to defaults.

### 5. Elasticsearch templates and Kibana dashboards

- Component templates:
  - `esdiag@ece-metadata`: standard `diagnostic.*` provenance fields with reciprocal
    `copy_to` aliases (ADR-0014), `event.ingested`, and `ece.*` join keys.
  - `esdiag@ece-mappings`: explicit mappings for all numeric, boolean, and keyword
    fields across the five `metrics-ece.*-esdiag` streams so Lens charts never hit
    unmapped fields.
- Five index templates (`metrics-ece.platform.json`,
  `metrics-ece.allocator.hardware.json`, `metrics-ece.allocator.capacity.json`,
  `metrics-ece.instance.json`, `metrics-ece.runner.json`), each composed of
  `esdiag@ece-mappings`, `esdiag@ece-metadata`, `esdiag@settings` with matching
  `data_stream.type = "metrics"` and `data_stream.dataset` constant.
- Four Kibana dashboards linked by `ECE Overviews`:
  1. `ECE Hardware Overview` (`ece-hardware-overview`)
  2. `ECE Consumption Trend` (`ece-consumption-trend`)
  3. `ECE Memory Pressure` (`ece-memory-pressure`)
  4. `ECE Over-Under Utilisation` (`ece-over-under-utilisation`)
  Each includes controls for `ece.platform.id`, `diagnostic.id`, and `ece.zone.id`,
  and pins all five data views to exact `metrics-ece.*-esdiag` patterns.

## Risks / Trade-offs

- [ECE API does not expose physical disk usage or per-instance CPU multipliers, and disk quotas can be overcommitted >100%] ->
  Keep `storage.total_mb` and `cpu.available_cpus` always populated. Derive CPU
  allocation as a quota-share estimate per Elastic ECE capacity docs
  (`ece-manage-capacity`): `cpu.allocated_cpus = (sum(instance node_memory) / capacity.memory.total) * capacity.available_cpus`
  and `cpu_used_pct = share * 100` (`cpu.estimated: true`, not measured CPU
  utilisation, guarded against `memory.total == 0`, without requiring instance
  configuration matching). Model storage as committed disk quota rather than usage:
  `storage.quota_committed_mb = sum(node_memory * storage_multiplier[instance_configuration_id])`
  and `storage_quota_committed_pct = (quota_committed_mb / storage.total_mb) * 100`
  (`storage.estimated: true`, leaving it null when no matching configuration is found;
  omitting misleading `used`/`available` storage fields). Because ECE disk quotas can
  be overcommitted relative to physical disk, `storage_quota_committed_pct` may exceed
  100% and never drives utilization over/under flags (which remain memory-only).
- [Multiple ECE platforms may keep default `region_id: "ece-region"`] -> Accept an
  optional explicit `platform_id` in `platform.json` or manifest metadata while
  defaulting to `region_id` for ergonomic joins; DSEs can also filter by
  `diagnostic.account` / `diagnostic.case` / `diagnostic.id`.
- [Threshold overrides at query time vs index time] -> Index-time env vars provide
  fast boolean filtering (`utilization.over_consumed: true`), while raw
  `memory_used_pct` is always indexed as `double` so DSEs can apply ad-hoc KQL or
  ES|QL thresholds in Kibana without reprocessing.
