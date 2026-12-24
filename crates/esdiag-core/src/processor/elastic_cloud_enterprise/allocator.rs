// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! `metrics-ece.allocator.hardware-esdiag` and
//! `metrics-ece.allocator.capacity-esdiag`.

use super::{
    DocumentExporter, EceMetadata, ProcessorSummary,
    bundle::{
        ALLOCATOR_CAPACITY_STREAM, ALLOCATOR_HARDWARE_STREAM, EceLookups, MIB_TO_BYTES, ZoneAllocator,
        allocator_cpu_quota_share, estimate_allocator_storage_quota_committed_mb, pct, pct_opt, round2, send,
    },
    resources::{AllocatorHealthChecks, BuildInfo},
    thresholds::UtilizationClassification,
};
use crate::exporter::Exporter;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub struct AllocatorHardware<'a>(pub &'a [ZoneAllocator]);
pub struct AllocatorCapacity<'a>(pub &'a [ZoneAllocator]);

#[derive(Serialize)]
struct IdRef {
    id: String,
}

#[derive(Serialize)]
struct AllocatorBuildFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_hash: Option<String>,
}

impl From<&BuildInfo> for AllocatorBuildFields {
    fn from(info: &BuildInfo) -> Self {
        Self {
            version: info.version.clone(),
            commit_hash: info.commit_hash.clone(),
        }
    }
}

#[derive(Serialize)]
struct HealthChecksFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    is_docker_healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_connected_to_zk: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_instances: Option<bool>,
}

impl From<&AllocatorHealthChecks> for HealthChecksFields {
    fn from(hc: &AllocatorHealthChecks) -> Self {
        Self {
            is_docker_healthy: hc.is_docker_healthy,
            is_connected_to_zk: hc.is_connected_to_zk,
            has_instances: hc.has_instances,
        }
    }
}

#[derive(Serialize)]
struct AllocatorStatusFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maintenance_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    health_checks: Option<HealthChecksFields>,
}

#[derive(Serialize)]
struct HardwareAllocatorRef {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    build: Option<AllocatorBuildFields>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    features: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    metadata: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct HardwareEceEnvelope {
    platform: IdRef,
    region: IdRef,
    zone: IdRef,
    allocator: HardwareAllocatorRef,
}

#[derive(Serialize)]
struct HardwareMemoryTotals {
    total_mb: u64,
    total_bytes: u64,
}

#[derive(Serialize)]
struct HardwareStorageTotals {
    total_mb: u64,
    total_bytes: u64,
}

#[derive(Serialize)]
struct HardwareCpuTotals {
    #[serde(skip_serializing_if = "Option::is_none")]
    available_cpus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_master_bonus: Option<f64>,
}

#[derive(Serialize)]
struct HardwareTotals {
    memory: HardwareMemoryTotals,
    storage: HardwareStorageTotals,
    cpu: HardwareCpuTotals,
}

#[derive(Serialize)]
struct JoinedRunnerFields {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    roles: Vec<String>,
    container_count: usize,
}

#[derive(Serialize)]
struct AllocatorHardwareDoc {
    ece: HardwareEceEnvelope,
    hardware: HardwareTotals,
    status: AllocatorStatusFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    runner: Option<JoinedRunnerFields>,
}

fn hardware_doc(za: &ZoneAllocator, lookups: &EceLookups) -> AllocatorHardwareDoc {
    let alloc = &za.allocator;
    let allocator_id = alloc
        .allocator_id
        .clone()
        .or_else(|| alloc.host_ip.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let mem_total_mb = alloc.capacity.memory.total.unwrap_or(0);
    let storage_total_mb = alloc.capacity.storage.total.unwrap_or(0);

    let metadata: BTreeMap<String, String> = alloc
        .metadata
        .iter()
        .filter_map(|entry| Some((entry.key.clone()?, entry.value.clone()?)))
        .collect();

    let runner = lookups.runner_for_allocator(alloc).map(|r| JoinedRunnerFields {
        roles: r.roles.clone(),
        container_count: r.container_count,
    });

    AllocatorHardwareDoc {
        ece: HardwareEceEnvelope {
            platform: IdRef {
                id: lookups.platform_id.clone(),
            },
            region: IdRef {
                id: lookups.region_for_zone(&za.zone_id).to_string(),
            },
            zone: IdRef { id: za.zone_id.clone() },
            allocator: HardwareAllocatorRef {
                id: allocator_id,
                host_ip: alloc.host_ip.clone(),
                public_hostname: alloc.public_hostname.clone(),
                build: alloc.build_info.as_ref().map(AllocatorBuildFields::from),
                features: alloc.features.clone(),
                metadata,
            },
        },
        hardware: HardwareTotals {
            memory: HardwareMemoryTotals {
                total_mb: mem_total_mb,
                total_bytes: mem_total_mb.saturating_mul(MIB_TO_BYTES),
            },
            storage: HardwareStorageTotals {
                total_mb: storage_total_mb,
                total_bytes: storage_total_mb.saturating_mul(MIB_TO_BYTES),
            },
            cpu: HardwareCpuTotals {
                available_cpus: alloc.capacity.available_cpus,
                additional_master_bonus: alloc.capacity.additional_master_bonus,
            },
        },
        status: AllocatorStatusFields {
            connected: alloc.status.connected,
            healthy: alloc.status.healthy,
            maintenance_mode: alloc.status.maintenance_mode,
            health_checks: alloc.status.health_checks.as_ref().map(HealthChecksFields::from),
        },
        runner,
    }
}

impl DocumentExporter<EceLookups, EceMetadata> for AllocatorHardware<'_> {
    async fn documents_export(
        self,
        exporter: &Exporter,
        lookups: &EceLookups,
        metadata: &EceMetadata,
    ) -> ProcessorSummary {
        let docs: Vec<Value> = self
            .0
            .iter()
            .map(|za| metadata.document(ALLOCATOR_HARDWARE_STREAM, hardware_doc(za, lookups)))
            .collect();
        send(exporter, ALLOCATOR_HARDWARE_STREAM, docs).await
    }
}

// ---------------------------------------------------------------------------
// Capacity, Consumption, Pressure/Imbalance, and Over/Under Flags
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CapacityAllocatorRef {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_hostname: Option<String>,
}

#[derive(Serialize)]
struct CapacityEceEnvelope {
    platform: IdRef,
    region: IdRef,
    zone: IdRef,
    allocator: CapacityAllocatorRef,
}

#[derive(Serialize)]
struct MemoryConsumption {
    total_mb: u64,
    used_mb: u64,
    available_mb: u64,
    total_bytes: u64,
    used_bytes: u64,
    available_bytes: u64,
}

/// Physical storage capacity and estimated committed disk quota
/// (`sum(node_memory * storage_multiplier[instance_configuration_id])`).
///
/// Committed disk quotas can exceed physical storage (`> 100%`) when disk
/// quotas are overcommitted relative to allocator physical disk; this is
/// committed quota, not physical usage.
#[derive(Serialize)]
struct StorageQuotaCommitment {
    total_mb: u64,
    total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_committed_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_committed_bytes: Option<f64>,
    estimated: bool,
}

/// Allocator CPU capacity and quota-share allocation estimate.
///
/// `allocated_cpus` (`(sum(instance node_memory) / capacity.memory.total) * available_cpus`)
/// is a quota-share estimate per Elastic ECE capacity docs (`ece-manage-capacity`),
/// not measured CPU utilisation.
#[derive(Serialize)]
struct CpuConsumption {
    #[serde(skip_serializing_if = "Option::is_none")]
    available_cpus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_master_bonus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    allocated_cpus: Option<f64>,
    estimated: bool,
}

#[derive(Serialize)]
struct AllocatorInstanceCounts {
    total: u64,
    healthy: u64,
    unhealthy: u64,
    moving: u64,
    pending_plan: u64,
    memory_sum_mb: u64,
}

#[derive(Serialize)]
struct DeploymentCounts {
    count: u64,
}

#[derive(Serialize)]
struct PressureFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    zone_memory_used_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform_memory_used_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    imbalance_vs_platform_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    imbalance_vs_zone_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zone_imbalance_vs_platform_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform_spread_pct: Option<f64>,
}

#[derive(Serialize)]
struct AllocatorCapacityDoc {
    ece: CapacityEceEnvelope,
    memory: MemoryConsumption,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_used_pct: Option<f64>,
    storage: StorageQuotaCommitment,
    /// Committed storage quota as a percentage of physical storage capacity
    /// (`(quota_committed_mb / total_mb) * 100`). Can exceed 100% when ECE
    /// disk quotas are overcommitted; never drives utilization over/under flags.
    #[serde(skip_serializing_if = "Option::is_none")]
    storage_quota_committed_pct: Option<f64>,
    cpu: CpuConsumption,
    /// Quota-share CPU percentage (`(sum(instance node_memory) / capacity.memory.total) * 100`),
    /// an estimate of allocated CPU quota share rather than measured CPU utilisation.
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_used_pct: Option<f64>,
    instances: AllocatorInstanceCounts,
    deployments: DeploymentCounts,
    pressure: PressureFields,
    utilization: UtilizationClassification,
    status: AllocatorStatusFields,
}

fn capacity_doc(za: &ZoneAllocator, lookups: &EceLookups) -> AllocatorCapacityDoc {
    let alloc = &za.allocator;
    let allocator_id = alloc
        .allocator_id
        .clone()
        .or_else(|| alloc.host_ip.clone())
        .unwrap_or_else(|| "unknown".to_string());

    let mem_total = alloc.capacity.memory.total.unwrap_or(0);
    let mem_used = alloc.capacity.memory.used.unwrap_or(0);
    let mem_avail = mem_total.saturating_sub(mem_used);
    let memory_used_pct = pct_opt(mem_used as f64, mem_total as f64);

    let storage_total = alloc.capacity.storage.total.unwrap_or(0);
    let (storage_quota_committed_mb, storage_estimated) =
        estimate_allocator_storage_quota_committed_mb(alloc, &lookups.instance_configs_by_id);
    let storage_quota_committed_pct = storage_quota_committed_mb
        .filter(|_| storage_total > 0)
        .map(|committed| pct(committed, storage_total as f64));

    let mut healthy_instances: u64 = 0;
    let mut unhealthy_instances: u64 = 0;
    let mut moving_instances: u64 = 0;
    let mut pending_plan_instances: u64 = 0;
    let mut memory_sum_mb: u64 = 0;
    let mut deployments: HashSet<&str> = HashSet::new();

    for inst in &alloc.instances {
        if inst.healthy == Some(false) {
            unhealthy_instances += 1;
        } else if inst.healthy == Some(true) {
            healthy_instances += 1;
        }
        if inst.moving == Some(true) {
            moving_instances += 1;
        }
        if inst.plans_info.as_ref().and_then(|p| p.pending) == Some(true) {
            pending_plan_instances += 1;
        }
        if let Some(mem) = inst.node_memory {
            memory_sum_mb = memory_sum_mb.saturating_add(mem);
        }
        if let Some(dep_id) = inst.deployment_id.as_deref() {
            deployments.insert(dep_id);
        }
    }

    // Quota-share CPU estimate (not measured CPU utilisation); does not depend on
    // instance configuration matching. Guarded against capacity.memory.total == 0.
    let cpu_share = allocator_cpu_quota_share(alloc);
    let allocated_cpus = cpu_share
        .zip(alloc.capacity.available_cpus)
        .map(|(share, avail_cpu)| round2(share * avail_cpu));
    let cpu_used_pct = cpu_share.and_then(|share| match alloc.capacity.available_cpus {
        Some(avail_cpu) if avail_cpu <= 0.0 => None,
        _ => Some(round2(share * 100.0)),
    });
    let cpu_estimated = allocated_cpus.is_some() || cpu_used_pct.is_some();

    let region_id = lookups.region_for_zone(&za.zone_id);
    let region_rollup = lookups.region_rollup(region_id);
    let zone_used_pct = region_rollup
        .zone_memory
        .get(&za.zone_id)
        .and_then(|z| z.used_pct)
        .or(memory_used_pct);
    let platform_used_pct = region_rollup.memory.used_pct;

    AllocatorCapacityDoc {
        ece: CapacityEceEnvelope {
            platform: IdRef {
                id: lookups.platform_id.clone(),
            },
            region: IdRef {
                id: region_id.to_string(),
            },
            zone: IdRef { id: za.zone_id.clone() },
            allocator: CapacityAllocatorRef {
                id: allocator_id,
                host_ip: alloc.host_ip.clone(),
                public_hostname: alloc.public_hostname.clone(),
            },
        },
        memory: MemoryConsumption {
            total_mb: mem_total,
            used_mb: mem_used,
            available_mb: mem_avail,
            total_bytes: mem_total.saturating_mul(MIB_TO_BYTES),
            used_bytes: mem_used.saturating_mul(MIB_TO_BYTES),
            available_bytes: mem_avail.saturating_mul(MIB_TO_BYTES),
        },
        memory_used_pct,
        storage: StorageQuotaCommitment {
            total_mb: storage_total,
            total_bytes: storage_total.saturating_mul(MIB_TO_BYTES),
            quota_committed_mb: storage_quota_committed_mb,
            quota_committed_bytes: storage_quota_committed_mb.map(|q| round2(q * MIB_TO_BYTES as f64)),
            estimated: storage_estimated,
        },
        storage_quota_committed_pct,
        cpu: CpuConsumption {
            available_cpus: alloc.capacity.available_cpus,
            additional_master_bonus: alloc.capacity.additional_master_bonus,
            allocated_cpus,
            estimated: cpu_estimated,
        },
        cpu_used_pct,
        instances: AllocatorInstanceCounts {
            total: alloc.instances.len() as u64,
            healthy: healthy_instances,
            unhealthy: unhealthy_instances,
            moving: moving_instances,
            pending_plan: pending_plan_instances,
            memory_sum_mb,
        },
        deployments: DeploymentCounts {
            count: deployments.len() as u64,
        },
        pressure: PressureFields {
            zone_memory_used_pct: zone_used_pct,
            platform_memory_used_pct: platform_used_pct,
            imbalance_vs_platform_pct: memory_used_pct.zip(platform_used_pct).map(|(m, p)| round2(m - p)),
            imbalance_vs_zone_pct: memory_used_pct.zip(zone_used_pct).map(|(m, z)| round2(m - z)),
            zone_imbalance_vs_platform_pct: zone_used_pct.zip(platform_used_pct).map(|(z, p)| round2(z - p)),
            platform_spread_pct: region_rollup.memory.spread_pct,
        },
        utilization: lookups.thresholds.classify(memory_used_pct),
        status: AllocatorStatusFields {
            connected: alloc.status.connected,
            healthy: alloc.status.healthy,
            maintenance_mode: alloc.status.maintenance_mode,
            health_checks: None,
        },
    }
}

impl DocumentExporter<EceLookups, EceMetadata> for AllocatorCapacity<'_> {
    async fn documents_export(
        self,
        exporter: &Exporter,
        lookups: &EceLookups,
        metadata: &EceMetadata,
    ) -> ProcessorSummary {
        let docs: Vec<Value> = self
            .0
            .iter()
            .map(|za| metadata.document(ALLOCATOR_CAPACITY_STREAM, capacity_doc(za, lookups)))
            .collect();
        send(exporter, ALLOCATOR_CAPACITY_STREAM, docs).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processor::elastic_cloud_enterprise::{
        resources::{
            Allocator, AllocatorCapacity as AllocatorCapacityResource, AllocatorInstance, InstanceConfiguration,
            MemoryCapacity, StorageCapacity,
        },
        thresholds::UtilizationThresholds,
    };

    fn make_allocator(
        mem_total: Option<u64>,
        mem_used: Option<u64>,
        storage_total: Option<u64>,
        available_cpus: Option<f64>,
        instances: Vec<AllocatorInstance>,
    ) -> ZoneAllocator {
        ZoneAllocator {
            zone_id: "zone-1".to_string(),
            allocator: Allocator {
                allocator_id: Some("198.51.100.11".to_string()),
                zone_id: Some("zone-1".to_string()),
                capacity: AllocatorCapacityResource {
                    memory: MemoryCapacity {
                        total: mem_total,
                        used: mem_used,
                    },
                    storage: StorageCapacity { total: storage_total },
                    available_cpus,
                    additional_master_bonus: None,
                },
                instances,
                ..Default::default()
            },
        }
    }

    fn make_instance(mem: u64, cfg_id: &str) -> AllocatorInstance {
        AllocatorInstance {
            node_memory: Some(mem),
            instance_configuration_id: Some(cfg_id.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn cpu_quota_share_estimates_from_instance_memory_without_configs() {
        // Instance node_memory sum (10000) intentionally differs from capacity.memory.used (13000)
        // to prove CPU quota share derives from sum(instance node_memory) / capacity.memory.total.
        let za = make_allocator(
            Some(20000),
            Some(13000),
            Some(100000),
            Some(16.0),
            vec![make_instance(6000, "unknown.cfg"), make_instance(4000, "other.cfg")],
        );
        let lookups = EceLookups::build(
            None,
            std::slice::from_ref(&za),
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        let doc = capacity_doc(&za, &lookups);

        assert_eq!(doc.cpu.allocated_cpus, Some(8.0));
        assert_eq!(doc.cpu_used_pct, Some(50.0));
        assert!(doc.cpu.estimated);
        assert_eq!(doc.storage.quota_committed_mb, None);
        assert_eq!(doc.storage_quota_committed_pct, None);
        assert!(!doc.storage.estimated);
    }

    #[test]
    fn cpu_quota_share_guards_zero_memory_total() {
        let za = make_allocator(
            Some(0),
            Some(0),
            Some(100000),
            Some(8.0),
            vec![make_instance(1024, "data.default")],
        );
        let lookups = EceLookups::build(
            None,
            std::slice::from_ref(&za),
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        let doc = capacity_doc(&za, &lookups);

        assert_eq!(doc.cpu.allocated_cpus, None);
        assert_eq!(doc.cpu_used_pct, None);
        assert!(!doc.cpu.estimated);
    }

    #[test]
    fn storage_quota_committed_uses_multiplier_when_matched_and_null_otherwise() {
        let za = make_allocator(
            Some(26000),
            Some(4096),
            Some(100000),
            Some(8.0),
            vec![make_instance(4096, "data.highstorage")],
        );
        let cfg = InstanceConfiguration {
            id: Some("data.highstorage".to_string()),
            storage_multiplier: Some(16.0),
            ..Default::default()
        };
        let lookups = EceLookups::build(
            None,
            std::slice::from_ref(&za),
            &[],
            &[],
            &[cfg],
            UtilizationThresholds::default(),
        );
        let doc = capacity_doc(&za, &lookups);

        assert_eq!(doc.storage.quota_committed_mb, Some(65536.0));
        assert_eq!(doc.storage_quota_committed_pct, Some(65.54));
        assert!(doc.storage.estimated);
    }

    #[test]
    fn storage_quota_committed_can_exceed_100_pct_without_triggering_over_consumed_flag() {
        // Real ECE allocators frequently overcommit disk quotas (e.g. 259%+) relative to
        // physical storage while memory remains well within normal bounds.
        let za = make_allocator(
            Some(26000),
            Some(12288),
            Some(142250),
            Some(8.0),
            vec![
                make_instance(8192, "data.highstorage"),
                make_instance(4096, "data.highstorage"),
            ],
        );
        let cfg = InstanceConfiguration {
            id: Some("data.highstorage".to_string()),
            storage_multiplier: Some(30.0),
            ..Default::default()
        };
        let lookups = EceLookups::build(
            None,
            std::slice::from_ref(&za),
            &[],
            &[],
            &[cfg],
            UtilizationThresholds::default(),
        );
        let doc = capacity_doc(&za, &lookups);

        // 12288 * 30 = 368640 MiB committed on 142250 MiB physical disk = 259.15%
        assert_eq!(doc.storage.quota_committed_mb, Some(368640.0));
        assert_eq!(doc.storage_quota_committed_pct, Some(259.15));
        assert!(doc.storage.estimated);
        assert_eq!(doc.memory_used_pct, Some(47.26));
        assert_eq!(doc.utilization.status, "normal");
        assert!(!doc.utilization.over_consumed);
        assert!(!doc.utilization.under_consumed);
    }

    #[test]
    fn disconnected_allocator_with_zero_or_missing_memory_total_is_classified_unknown() {
        let healthy = make_allocator(Some(20000), Some(16000), Some(100000), Some(8.0), vec![]);
        let mut disconnected = make_allocator(None, None, None, None, vec![]);
        disconnected.zone_id = "zone-2".to_string();
        disconnected.allocator.allocator_id = Some("198.51.100.99".to_string());
        disconnected.allocator.zone_id = Some("zone-2".to_string());
        disconnected.allocator.status.connected = Some(false);
        disconnected.allocator.status.healthy = Some(false);

        let lookups = EceLookups::build(
            None,
            &[healthy.clone(), disconnected.clone()],
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        let doc = capacity_doc(&disconnected, &lookups);

        assert_eq!(doc.memory_used_pct, None);
        assert_eq!(doc.utilization.status, "unknown");
        assert!(!doc.utilization.over_consumed);
        assert!(!doc.utilization.under_consumed);
        assert_eq!(doc.pressure.imbalance_vs_platform_pct, None);
        assert_eq!(doc.pressure.imbalance_vs_zone_pct, None);
        assert_eq!(doc.pressure.zone_memory_used_pct, None);
        assert_eq!(doc.pressure.platform_memory_used_pct, Some(80.0));
        assert_eq!(doc.pressure.platform_spread_pct, Some(0.0));

        let rollup = lookups.region_rollup(crate::processor::elastic_cloud_enterprise::bundle::UNKNOWN_REGION_ID);
        assert_eq!(rollup.memory.min_allocator_used_pct, Some(80.0));
        assert_eq!(rollup.memory.max_allocator_used_pct, Some(80.0));
        assert_eq!(rollup.memory.spread_pct, Some(0.0));
        assert_eq!(rollup.memory.over_consumed_allocators, 1);
        assert_eq!(rollup.memory.under_consumed_allocators, 0);
        assert_eq!(rollup.memory.normal_allocators, 0);
        assert_eq!(rollup.memory.unknown_allocators, 1);
    }
}
