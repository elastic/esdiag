# ECE Platform Diagnostic Processing

File inventory and output data streams for Elastic Cloud Enterprise (ECE) Admin
API v1 platform diagnostic snapshots (`platform: ECE`, `application: None`).

## File Inventory

| Bundle file (accepted aliases) | Use | Output stream / role |
| --- | --- | --- |
| `manifest.json` | Metadata | Platform detection (`runner: ece` / `elastic-cloud-enterprise`, `product: ece`, or `diagType: ece-diagnostics`) and `collectionDate` |
| `platform.json` (`platform/platform.json`) | Processed | `metrics-ece.platform-esdiag`; supplies `ece.platform.id`, `ece.region.id`, and `ece.version` |
| `platform_infrastructure_allocators.json` (`platform/infrastructure/allocators.json`, `allocators.json`) | Processed | `metrics-ece.allocator.hardware-esdiag`, `metrics-ece.allocator.capacity-esdiag`, `metrics-ece.instance-esdiag` |
| `platform_infrastructure_runners.json` (`platform/infrastructure/runners.json`, `runners.json`) | Processed | `metrics-ece.runner-esdiag`; enriches allocator hardware docs with runner roles and container counts |
| `deployments.json` (`deployments/deployments.json`) | Enrichment | Optional deployment name, alias, and health on `metrics-ece.instance-esdiag`; API error envelopes tolerated |
| `platform_configuration_instances.json` (`platform/configuration/instances.json`) | Enrichment | Optional `storage_multiplier` enrichment for estimated committed disk quota on capacity and instance docs (accepts both the live bare JSON array and legacy `{"instance_configurations":[...]}` wrapper) |
| `platform_infrastructure_hosts.json` | Ignored | Non-existent endpoint on modern ECE v1 (often `root.resource_not_found`) |

## Data Streams

- `metrics-ece.platform-esdiag` — Per-region platform summary, component health, region-scoped capacity, memory imbalance spread, and over/under/normal/unknown allocator counts (unmapped zones roll up into a single `unknown` region rather than every region).
- `metrics-ece.allocator.hardware-esdiag` — Per-allocator hardware totals (memory, storage, CPUs), build info, features, allowlisted metadata, health checks, and runner roles.
- `metrics-ece.allocator.capacity-esdiag` — Per-allocator memory consumption, committed storage quota, CPU quota share, `memory_used_pct` (omitted when total memory is zero or absent), zone/region pressure and imbalance deltas, and threshold-based memory utilization flags (`ESDIAG_ECE_MEMORY_OVER_PCT` default `80`, `ESDIAG_ECE_MEMORY_UNDER_PCT` default `20`; allocators with zero or missing memory total are classified `utilization.status: "unknown"` and excluded from min/max/spread and over/under counters). `cpu.allocated_cpus` and `cpu_used_pct` are quota-share estimates (`(sum(instance node_memory) / capacity.memory.total) * capacity.available_cpus`, `cpu.estimated: true`), not measured CPU utilisation; `storage.quota_committed_mb` and `storage_quota_committed_pct` are estimated committed disk quotas (`sum(node_memory * storage_multiplier)`, `storage.estimated: true`, can exceed 100% when disk quotas are overcommitted relative to physical disk, and never drive over/under flags).
- `metrics-ece.instance-esdiag` — Per-instance allocator/zone placement, deployment/cluster identity, memory sizing and share, quota-share `estimated_cpus`, `storage_multiplier`-derived `storage_quota_committed_mb`, health, and plan state.
- `metrics-ece.runner-esdiag` — Per-runner roles, containers, container sets, features, allowlisted tags, and health checks.
