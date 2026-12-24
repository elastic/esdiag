// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! `metrics-ece.platform-esdiag`: consolidated platform and region summary.

use super::{
    DocumentExporter, EceMetadata, ProcessorSummary,
    bundle::{EceLookups, MIB_TO_BYTES, PLATFORM_STREAM, UNKNOWN_REGION_ID, normalized_region_id, round2, send},
    resources::{PlatformRegion, PlatformResponse},
};
use crate::exporter::Exporter;
use serde::Serialize;
use serde_json::Value;

pub struct PlatformSummary<'a>(pub Option<&'a PlatformResponse>);

#[derive(Serialize)]
struct IdRef {
    id: String,
}

#[derive(Serialize)]
struct AllocatorsSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    total: u64,
    healthy_count: u64,
    connected_count: u64,
    disconnected_count: u64,
    in_maintenance_count: u64,
}

#[derive(Serialize)]
struct RunnersSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    total: u64,
    healthy_count: u64,
    connected_count: u64,
    containers_count: u64,
}

#[derive(Serialize)]
struct ProxiesSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    count: u64,
    expected_count: u64,
}

#[derive(Serialize)]
struct ContainerSetsSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    healthy_count: u64,
    unhealthy_count: u64,
}

#[derive(Serialize)]
struct ConstructorsSummary {
    total: u64,
    connected: u64,
    in_maintenance: u64,
}

#[derive(Serialize)]
struct CountSummary {
    count: u64,
}

#[derive(Serialize)]
struct ZookeeperSummary {
    total: u64,
    connected: u64,
}

#[derive(Serialize)]
struct TotalSummary {
    total: u64,
}

#[derive(Serialize)]
struct MemoryCapacitySummary {
    total_mb: u64,
    used_mb: u64,
    available_mb: u64,
    total_bytes: u64,
    used_bytes: u64,
    available_bytes: u64,
}

#[derive(Serialize)]
struct StorageCapacitySummary {
    total_mb: u64,
    total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_committed_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_committed_bytes: Option<f64>,
    estimated: bool,
}

#[derive(Serialize)]
struct PlatformCapacitySummary {
    memory: MemoryCapacitySummary,
    storage: StorageCapacitySummary,
    available_cpus: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    allocated_cpus: Option<f64>,
}

#[derive(Serialize)]
struct MemoryImbalanceSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    min_used_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_used_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spread_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zone_spread_pct: Option<f64>,
}

#[derive(Serialize)]
struct PlatformUtilizationSummary {
    over_consumed_allocators: u64,
    under_consumed_allocators: u64,
    normal_allocators: u64,
    unknown_allocators: u64,
    over_threshold_pct: f64,
    under_threshold_pct: f64,
}

#[derive(Serialize)]
struct PlatformDetails {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    unreachable_regions_count: usize,
    zones_count: u64,
    allocators: AllocatorsSummary,
    runners: RunnersSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxies: Option<ProxiesSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    container_sets: Option<ContainerSetsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    constructors: Option<ConstructorsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinators: Option<CountSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zookeeper: Option<ZookeeperSummary>,
    instances: TotalSummary,
    deployments: TotalSummary,
    /// Omitted when no allocator snapshot backs this region, rather than indexing zeros.
    #[serde(skip_serializing_if = "Option::is_none")]
    capacity: Option<PlatformCapacitySummary>,
    memory_imbalance: MemoryImbalanceSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    utilization: Option<PlatformUtilizationSummary>,
}

#[derive(Serialize)]
struct PlatformEceEnvelope {
    platform: PlatformDetails,
    region: IdRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone_home_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    eula_accepted: Option<bool>,
}

#[derive(Serialize)]
struct PlatformDoc {
    ece: PlatformEceEnvelope,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_used_pct: Option<f64>,
}

fn platform_doc(
    platform: Option<&PlatformResponse>,
    region: Option<&PlatformRegion>,
    lookups: &EceLookups,
    synthetic_unknown: bool,
) -> PlatformDoc {
    let region_id = region
        .map(|r| normalized_region_id(r.region_id.as_deref()))
        .unwrap_or_else(|| UNKNOWN_REGION_ID.to_string());
    let rollup = lookups.region_rollup(&region_id);

    let alloc_summary = if let Some(ra) = region.and_then(|r| r.allocators.as_ref()) {
        let mut total = 0;
        let mut healthy = 0;
        let mut connected = 0;
        let mut disconnected = 0;
        let mut in_maintenance = 0;
        for zs in &ra.zone_summaries {
            total += zs.total_allocators.unwrap_or(0);
            healthy += zs.healthy_allocators.unwrap_or(0);
            connected += zs.connected_allocators.unwrap_or(0);
            disconnected += zs.disconnected_allocators.unwrap_or(0);
            in_maintenance += zs.in_maintenance_allocators.unwrap_or(0);
        }
        AllocatorsSummary {
            healthy: ra.healthy,
            total,
            healthy_count: healthy,
            connected_count: connected,
            disconnected_count: disconnected,
            in_maintenance_count: in_maintenance,
        }
    } else {
        let ac = &rollup.allocator_counts;
        AllocatorsSummary {
            healthy: None,
            total: ac.total,
            healthy_count: ac.healthy,
            connected_count: ac.connected,
            disconnected_count: ac.disconnected,
            in_maintenance_count: ac.in_maintenance,
        }
    };

    let runner_summary = if let Some(rr) = region.and_then(|r| r.runners.as_ref()) {
        RunnersSummary {
            healthy: rr.healthy,
            total: rr.total_runners.unwrap_or(0),
            healthy_count: rr.healthy_runners.unwrap_or(0),
            connected_count: rr.connected_runners.unwrap_or(0),
            containers_count: rr.containers_count.unwrap_or(0),
        }
    } else {
        let rc = &rollup.runner_counts;
        RunnersSummary {
            healthy: None,
            total: rc.total,
            healthy_count: rc.healthy,
            connected_count: rc.connected,
            containers_count: rc.containers_count,
        }
    };

    let mut alloc_summary = alloc_summary;
    let mut runner_summary = runner_summary;
    if synthetic_unknown {
        // Allocators whose zone belongs to several regions are attributed to `unknown`, but the
        // regional API summaries already count them. Only report the surplus so summing the
        // regional and unknown documents never exceeds the real inventory.
        let regions = platform.map(|p| p.regions.as_slice()).unwrap_or_default();
        let api_allocators: u64 = regions
            .iter()
            .filter_map(|r| r.allocators.as_ref())
            .flat_map(|a| a.zone_summaries.iter())
            .map(|z| z.total_allocators.unwrap_or(0))
            .sum();
        let api_runners: u64 = regions
            .iter()
            .filter_map(|r| r.runners.as_ref())
            .map(|r| r.total_runners.unwrap_or(0))
            .sum();
        let record_allocators: u64 = lookups.region_rollups.values().map(|r| r.allocator_counts.total).sum();
        let record_runners: u64 = lookups.region_rollups.values().map(|r| r.runner_counts.total).sum();
        let allocators_surplus = record_allocators
            .saturating_sub(api_allocators)
            .min(alloc_summary.total);
        let runners_surplus = record_runners.saturating_sub(api_runners).min(runner_summary.total);
        alloc_summary.total = allocators_surplus;
        alloc_summary.healthy_count = alloc_summary.healthy_count.min(allocators_surplus);
        alloc_summary.connected_count = alloc_summary.connected_count.min(allocators_surplus);
        alloc_summary.disconnected_count = alloc_summary.disconnected_count.min(allocators_surplus);
        alloc_summary.in_maintenance_count = alloc_summary.in_maintenance_count.min(allocators_surplus);
        runner_summary.total = runners_surplus;
        runner_summary.healthy_count = runner_summary.healthy_count.min(runners_surplus);
        runner_summary.connected_count = runner_summary.connected_count.min(runners_surplus);
        if runners_surplus == 0 {
            runner_summary.containers_count = 0;
        }
    }

    let proxies = region.and_then(|r| r.proxies.as_ref()).map(|p| ProxiesSummary {
        healthy: p.healthy,
        count: p.proxies_count.unwrap_or(0),
        expected_count: p.expected_proxies_count.unwrap_or(0),
    });

    let container_sets = region
        .and_then(|r| r.container_sets_status.as_ref())
        .map(|cs| ContainerSetsSummary {
            healthy: cs.healthy,
            healthy_count: cs.healthy_container_sets_count.unwrap_or(0),
            unhealthy_count: cs.unhealthy_container_sets_count.unwrap_or(0),
        });

    let constructors = region.and_then(|r| r.constructors.as_ref()).map(|c| {
        let total = c.constructors.len() as u64;
        let connected = c
            .constructors
            .iter()
            .filter(|e| e.status.as_ref().and_then(|s| s.connected) == Some(true))
            .count() as u64;
        let in_maintenance = c
            .constructors
            .iter()
            .filter(|e| e.status.as_ref().and_then(|s| s.maintenance_mode) == Some(true))
            .count() as u64;
        ConstructorsSummary {
            total,
            connected,
            in_maintenance,
        }
    });

    let coordinators = region.and_then(|r| r.coordinators.as_ref()).map(|c| CountSummary {
        count: c.coordinators.len() as u64,
    });

    let zookeeper = region.and_then(|r| r.zookeeper_states.as_ref()).map(|zk| {
        let total = zk.states.len() as u64;
        let connected = zk
            .states
            .iter()
            .filter(|s| s.state.as_deref() == Some("connected"))
            .count() as u64;
        ZookeeperSummary { total, connected }
    });

    let health_flags = [
        alloc_summary.healthy,
        runner_summary.healthy,
        proxies.as_ref().and_then(|p| p.healthy),
        container_sets.as_ref().and_then(|cs| cs.healthy),
    ];
    let overall_healthy = health_flags.iter().flatten().copied().reduce(|acc, h| acc && h);

    let has_allocator_records = rollup.allocator_counts.total > 0;
    let pm = &rollup.memory;
    let zones_count = region
        .and_then(|r| r.allocators.as_ref())
        .map(|a| a.zone_summaries.len() as u64)
        .filter(|&c| c > 0)
        .unwrap_or(rollup.zones_count);

    PlatformDoc {
        ece: PlatformEceEnvelope {
            platform: PlatformDetails {
                id: lookups.platform_id.clone(),
                healthy: overall_healthy,
                unreachable_regions_count: platform.map(|p| p.unreachable_regions.len()).unwrap_or(0),
                zones_count,
                allocators: alloc_summary,
                runners: runner_summary,
                proxies,
                container_sets,
                constructors,
                coordinators,
                zookeeper,
                instances: TotalSummary {
                    total: rollup.total_instances,
                },
                deployments: TotalSummary {
                    total: rollup.total_deployments,
                },
                capacity: has_allocator_records.then(|| PlatformCapacitySummary {
                    memory: MemoryCapacitySummary {
                        total_mb: pm.total_mb,
                        used_mb: pm.used_mb,
                        available_mb: pm.available_mb,
                        total_bytes: pm.total_mb.saturating_mul(MIB_TO_BYTES),
                        used_bytes: pm.used_mb.saturating_mul(MIB_TO_BYTES),
                        available_bytes: pm.available_mb.saturating_mul(MIB_TO_BYTES),
                    },
                    storage: StorageCapacitySummary {
                        total_mb: rollup.total_storage_mb,
                        total_bytes: rollup.total_storage_mb.saturating_mul(MIB_TO_BYTES),
                        quota_committed_mb: rollup.total_storage_quota_committed_mb,
                        quota_committed_bytes: rollup
                            .total_storage_quota_committed_mb
                            .map(|q| round2(q * MIB_TO_BYTES as f64)),
                        estimated: rollup.total_storage_quota_committed_mb.is_some(),
                    },
                    available_cpus: rollup.total_available_cpus,
                    allocated_cpus: rollup.total_allocated_cpus,
                }),
                memory_imbalance: MemoryImbalanceSummary {
                    min_used_pct: pm.min_allocator_used_pct,
                    max_used_pct: pm.max_allocator_used_pct,
                    spread_pct: pm.spread_pct,
                    zone_spread_pct: pm.zone_spread_pct,
                },
                utilization: has_allocator_records.then_some(PlatformUtilizationSummary {
                    over_consumed_allocators: pm.over_consumed_allocators,
                    under_consumed_allocators: pm.under_consumed_allocators,
                    normal_allocators: pm.normal_allocators,
                    unknown_allocators: pm.unknown_allocators,
                    over_threshold_pct: lookups.thresholds.over_pct,
                    under_threshold_pct: lookups.thresholds.under_pct,
                }),
            },
            region: IdRef { id: region_id },
            version: platform.and_then(|p| p.version.clone()),
            phone_home_enabled: platform.and_then(|p| p.phone_home_enabled),
            eula_accepted: platform.and_then(|p| p.eula_accepted),
        },
        memory_used_pct: has_allocator_records.then_some(pm.used_pct).flatten(),
    }
}

impl DocumentExporter<EceLookups, EceMetadata> for PlatformSummary<'_> {
    async fn documents_export(
        self,
        exporter: &Exporter,
        lookups: &EceLookups,
        metadata: &EceMetadata,
    ) -> ProcessorSummary {
        let docs: Vec<Value> = match self.0 {
            Some(resp) if !resp.regions.is_empty() => {
                let mut emitted_unknown = false;
                let mut out: Vec<Value> = resp
                    .regions
                    .iter()
                    .map(|region| {
                        if normalized_region_id(region.region_id.as_deref()) == UNKNOWN_REGION_ID {
                            emitted_unknown = true;
                        }
                        metadata.document(PLATFORM_STREAM, platform_doc(Some(resp), Some(region), lookups, false))
                    })
                    .collect();
                if !emitted_unknown && lookups.has_unknown_region_resources() {
                    out.push(metadata.document(PLATFORM_STREAM, platform_doc(Some(resp), None, lookups, true)));
                }
                out
            }
            other => vec![metadata.document(PLATFORM_STREAM, platform_doc(other, None, lookups, false))],
        };
        send(exporter, PLATFORM_STREAM, docs).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processor::elastic_cloud_enterprise::{
        bundle::ZoneAllocator,
        resources::{
            Allocator, AllocatorCapacity, AllocatorInstance, MemoryCapacity, RegionAllocators, StorageCapacity,
            ZoneSummary,
        },
        thresholds::UtilizationThresholds,
    };

    #[test]
    fn platform_docs_for_two_regions_sum_to_platform_total_without_double_counting() {
        let platform = PlatformResponse {
            platform_id: Some("ece-prod".to_string()),
            version: Some("4.2.2".to_string()),
            regions: vec![
                PlatformRegion {
                    region_id: Some("region-1".to_string()),
                    allocators: Some(RegionAllocators {
                        healthy: Some(true),
                        zone_summaries: vec![ZoneSummary {
                            zone_id: Some("r1-z1".to_string()),
                            total_allocators: Some(1),
                            healthy_allocators: Some(1),
                            connected_allocators: Some(1),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                },
                PlatformRegion {
                    region_id: Some("region-2".to_string()),
                    allocators: Some(RegionAllocators {
                        healthy: Some(true),
                        zone_summaries: vec![ZoneSummary {
                            zone_id: Some("r2-z1".to_string()),
                            total_allocators: Some(1),
                            healthy_allocators: Some(1),
                            connected_allocators: Some(1),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let allocs = vec![
            ZoneAllocator {
                zone_id: "r1-z1".to_string(),
                allocator: Allocator {
                    allocator_id: Some("10.0.1.1".to_string()),
                    zone_id: Some("r1-z1".to_string()),
                    capacity: AllocatorCapacity {
                        memory: MemoryCapacity {
                            total: Some(32000),
                            used: Some(25600),
                        },
                        storage: StorageCapacity { total: Some(200000) },
                        available_cpus: Some(16.0),
                        additional_master_bonus: None,
                    },
                    instances: vec![
                        AllocatorInstance {
                            node_memory: Some(12800),
                            deployment_id: Some("dep-1".to_string()),
                            ..Default::default()
                        },
                        AllocatorInstance {
                            node_memory: Some(12800),
                            deployment_id: Some("dep-2".to_string()),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            },
            ZoneAllocator {
                zone_id: "r2-z1".to_string(),
                allocator: Allocator {
                    allocator_id: Some("10.0.2.1".to_string()),
                    zone_id: Some("r2-z1".to_string()),
                    capacity: AllocatorCapacity {
                        memory: MemoryCapacity {
                            total: Some(16000),
                            used: Some(2000),
                        },
                        storage: StorageCapacity { total: Some(100000) },
                        available_cpus: Some(8.0),
                        additional_master_bonus: None,
                    },
                    instances: vec![AllocatorInstance {
                        node_memory: Some(2000),
                        deployment_id: Some("dep-3".to_string()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            },
        ];

        let lookups = EceLookups::build(
            Some(&platform),
            &allocs,
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        assert!(!lookups.has_unknown_region_resources());

        let doc1 = platform_doc(Some(&platform), Some(&platform.regions[0]), &lookups, false);
        let doc2 = platform_doc(Some(&platform), Some(&platform.regions[1]), &lookups, false);

        assert_eq!(doc1.ece.region.id, "region-1");
        assert_eq!(doc2.ece.region.id, "region-2");
        assert_eq!(
            doc1.ece.platform.capacity.as_ref().unwrap().memory.total_mb
                + doc2.ece.platform.capacity.as_ref().unwrap().memory.total_mb,
            48000
        );
        assert_eq!(
            doc1.ece.platform.capacity.as_ref().unwrap().memory.used_mb
                + doc2.ece.platform.capacity.as_ref().unwrap().memory.used_mb,
            27600
        );
        assert_eq!(
            doc1.ece.platform.capacity.as_ref().unwrap().storage.total_mb
                + doc2.ece.platform.capacity.as_ref().unwrap().storage.total_mb,
            300000
        );
        assert_eq!(
            doc1.ece.platform.capacity.as_ref().unwrap().available_cpus
                + doc2.ece.platform.capacity.as_ref().unwrap().available_cpus,
            24.0
        );
        assert_eq!(doc1.ece.platform.instances.total + doc2.ece.platform.instances.total, 3);
        assert_eq!(
            doc1.ece.platform.deployments.total + doc2.ece.platform.deployments.total,
            3
        );
        assert_eq!(doc1.memory_used_pct, Some(80.0));
        assert_eq!(doc2.memory_used_pct, Some(12.5));
        assert_eq!(
            doc1.ece.platform.utilization.as_ref().unwrap().over_consumed_allocators,
            1
        );
        assert_eq!(
            doc1.ece
                .platform
                .utilization
                .as_ref()
                .unwrap()
                .under_consumed_allocators,
            0
        );
        assert_eq!(
            doc2.ece.platform.utilization.as_ref().unwrap().over_consumed_allocators,
            0
        );
        assert_eq!(
            doc2.ece
                .platform
                .utilization
                .as_ref()
                .unwrap()
                .under_consumed_allocators,
            1
        );
    }

    #[test]
    fn platform_without_allocator_snapshot_omits_capacity_instead_of_zeros() {
        let platform = PlatformResponse {
            platform_id: Some("ece-prod".to_string()),
            regions: vec![PlatformRegion {
                region_id: Some("region-1".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let lookups = EceLookups::build(Some(&platform), &[], &[], &[], &[], UtilizationThresholds::default());
        let doc = platform_doc(Some(&platform), Some(&platform.regions[0]), &lookups, false);
        assert!(doc.ece.platform.capacity.is_none());
        assert!(doc.ece.platform.utilization.is_none());
        assert_eq!(doc.memory_used_pct, None);
        let json = serde_json::to_value(&doc).unwrap();
        assert!(json["ece"]["platform"].get("capacity").is_none());
    }

    #[test]
    fn synthesized_unknown_region_doc_does_not_double_count_inventory() {
        let platform = PlatformResponse {
            platform_id: Some("ece-prod".to_string()),
            regions: vec![PlatformRegion {
                region_id: Some("region-1".to_string()),
                allocators: Some(RegionAllocators {
                    healthy: Some(true),
                    zone_summaries: vec![ZoneSummary {
                        zone_id: Some("zone-1".to_string()),
                        total_allocators: Some(2),
                        ..Default::default()
                    }],
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let regional = platform_doc(
            Some(&platform),
            Some(&platform.regions[0]),
            &EceLookups::build(Some(&platform), &[], &[], &[], &[], UtilizationThresholds::default()),
            false,
        );
        let lookups = EceLookups::build(Some(&platform), &[], &[], &[], &[], UtilizationThresholds::default());
        let unknown = platform_doc(Some(&platform), None, &lookups, true);
        assert_eq!(regional.ece.platform.allocators.total, 2);
        assert_eq!(unknown.ece.platform.allocators.total, 0);
        assert_eq!(unknown.ece.platform.runners.total, 0);
    }
}
