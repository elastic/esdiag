// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! `metrics-ece.instance-esdiag`: one document per placed instance across
//! allocators.

use super::{
    DocumentExporter, EceMetadata, ProcessorSummary,
    bundle::{EceLookups, INSTANCE_STREAM, MIB_TO_BYTES, ZoneAllocator, pct_opt, round2, send},
    resources::AllocatorInstance,
};
use crate::exporter::Exporter;
use serde::Serialize;
use serde_json::Value;

pub struct InstancePlacements<'a>(pub &'a [ZoneAllocator]);

#[derive(Serialize)]
struct IdRef {
    id: String,
}

#[derive(Serialize)]
struct AllocatorRef {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_ip: Option<String>,
}

#[derive(Serialize)]
struct DeploymentRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
}

#[derive(Serialize)]
struct ClusterRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r#type: Option<String>,
}

#[derive(Serialize)]
struct InstanceIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    configuration_id: Option<String>,
}

#[derive(Serialize)]
struct InstanceEceEnvelope {
    platform: IdRef,
    region: IdRef,
    zone: IdRef,
    allocator: AllocatorRef,
    deployment: DeploymentRef,
    cluster: ClusterRef,
    instance: InstanceIdentity,
}

#[derive(Serialize)]
struct PlanFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zone_count: Option<u64>,
}

#[derive(Serialize)]
struct InstanceDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    allocator_memory_share_pct: Option<f64>,
    /// Committed disk quota estimate (`node_memory * storage_multiplier[instance_configuration_id]`).
    #[serde(skip_serializing_if = "Option::is_none")]
    storage_quota_committed_mb: Option<f64>,
    /// CPU quota-share estimate (`(node_memory / allocator_memory_total) * available_cpus`),
    /// not measured CPU utilisation.
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_cpus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cluster_healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    moving: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<PlanFields>,
}

#[derive(Serialize)]
struct InstancePlacementDoc {
    ece: InstanceEceEnvelope,
    instance: InstanceDetails,
}

fn instance_doc(za: &ZoneAllocator, inst: &AllocatorInstance, lookups: &EceLookups) -> InstancePlacementDoc {
    let alloc = &za.allocator;
    let allocator_id = alloc
        .allocator_id
        .clone()
        .or_else(|| alloc.host_ip.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let alloc_total_mem = alloc.capacity.memory.total.unwrap_or(0);

    let dep_info = inst
        .deployment_id
        .as_deref()
        .and_then(|id| lookups.deployments_by_id.get(id));

    let cfg = inst
        .instance_configuration_id
        .as_deref()
        .and_then(|id| lookups.instance_configs_by_id.get(id));

    let storage_quota_committed_mb = inst
        .node_memory
        .zip(cfg.and_then(|c| c.storage_multiplier))
        .map(|(mem, mult)| round2(mem as f64 * mult));
    // Quota-share CPU estimate (not measured CPU utilisation), guarded against
    // allocator memory.total == 0.
    let estimated_cpus = if alloc_total_mem > 0 {
        inst.node_memory
            .zip(alloc.capacity.available_cpus)
            .map(|(mem, avail_cpus)| round2((mem as f64 / alloc_total_mem as f64) * avail_cpus))
    } else {
        None
    };

    InstancePlacementDoc {
        ece: InstanceEceEnvelope {
            platform: IdRef {
                id: lookups.platform_id.clone(),
            },
            region: IdRef {
                id: lookups.region_for_zone(&za.zone_id).to_string(),
            },
            zone: IdRef { id: za.zone_id.clone() },
            allocator: AllocatorRef {
                id: allocator_id,
                host_ip: alloc.host_ip.clone(),
            },
            deployment: DeploymentRef {
                id: inst.deployment_id.clone(),
                name: dep_info.and_then(|d| d.name.clone()),
                alias: dep_info.and_then(|d| d.alias.clone()),
                healthy: dep_info.and_then(|d| d.healthy),
            },
            cluster: ClusterRef {
                id: inst.cluster_id.clone(),
                name: inst.cluster_name.clone(),
                r#type: inst.cluster_type.clone(),
            },
            instance: InstanceIdentity {
                name: inst.instance_name.clone(),
                configuration_id: inst.instance_configuration_id.clone(),
            },
        },
        instance: InstanceDetails {
            memory_mb: inst.node_memory,
            memory_bytes: inst.node_memory.map(|m| m.saturating_mul(MIB_TO_BYTES)),
            allocator_memory_share_pct: inst.node_memory.and_then(|m| pct_opt(m as f64, alloc_total_mem as f64)),
            storage_quota_committed_mb,
            estimated_cpus,
            healthy: inst.healthy,
            cluster_healthy: inst.cluster_healthy,
            moving: inst.moving,
            plan: inst.plans_info.as_ref().map(|p| PlanFields {
                pending: p.pending,
                version: p.version.clone(),
                zone_count: p.zone_count,
            }),
        },
    }
}

impl DocumentExporter<EceLookups, EceMetadata> for InstancePlacements<'_> {
    async fn documents_export(
        self,
        exporter: &Exporter,
        lookups: &EceLookups,
        metadata: &EceMetadata,
    ) -> ProcessorSummary {
        let docs: Vec<Value> = self
            .0
            .iter()
            .flat_map(|za| {
                za.allocator
                    .instances
                    .iter()
                    .map(move |inst| metadata.document(INSTANCE_STREAM, instance_doc(za, inst, lookups)))
            })
            .collect();
        send(exporter, INSTANCE_STREAM, docs).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processor::elastic_cloud_enterprise::{
        resources::{Allocator, AllocatorCapacity, InstanceConfiguration, MemoryCapacity, StorageCapacity},
        thresholds::UtilizationThresholds,
    };

    #[test]
    fn instance_estimates_cpu_by_quota_share_and_storage_by_multiplier() {
        let inst_matched = AllocatorInstance {
            node_memory: Some(2048),
            instance_configuration_id: Some("data.default".to_string()),
            ..Default::default()
        };
        let inst_unmatched = AllocatorInstance {
            node_memory: Some(4096),
            instance_configuration_id: Some("custom.unknown".to_string()),
            ..Default::default()
        };
        let za = ZoneAllocator {
            zone_id: "zone-1".to_string(),
            allocator: Allocator {
                allocator_id: Some("198.51.100.11".to_string()),
                capacity: AllocatorCapacity {
                    memory: MemoryCapacity {
                        total: Some(16384),
                        used: Some(6144),
                    },
                    storage: StorageCapacity { total: Some(100000) },
                    available_cpus: Some(8.0),
                    additional_master_bonus: None,
                },
                instances: vec![inst_matched.clone(), inst_unmatched.clone()],
                ..Default::default()
            },
        };
        let cfg = InstanceConfiguration {
            id: Some("data.default".to_string()),
            storage_multiplier: Some(8.0),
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

        let matched_doc = instance_doc(&za, &inst_matched, &lookups);
        assert_eq!(matched_doc.instance.estimated_cpus, Some(1.0));
        assert_eq!(matched_doc.instance.storage_quota_committed_mb, Some(16384.0));

        // Unmatched config still gets quota-share CPU, while storage quota stays None.
        let unmatched_doc = instance_doc(&za, &inst_unmatched, &lookups);
        assert_eq!(unmatched_doc.instance.estimated_cpus, Some(2.0));
        assert_eq!(unmatched_doc.instance.storage_quota_committed_mb, None);
    }

    #[test]
    fn instance_estimated_cpus_guards_zero_allocator_memory_total() {
        let inst = AllocatorInstance {
            node_memory: Some(2048),
            instance_configuration_id: Some("data.default".to_string()),
            ..Default::default()
        };
        let za = ZoneAllocator {
            zone_id: "zone-1".to_string(),
            allocator: Allocator {
                allocator_id: Some("198.51.100.11".to_string()),
                capacity: AllocatorCapacity {
                    memory: MemoryCapacity {
                        total: Some(0),
                        used: Some(0),
                    },
                    storage: StorageCapacity::default(),
                    available_cpus: Some(8.0),
                    additional_master_bonus: None,
                },
                instances: vec![inst.clone()],
                ..Default::default()
            },
        };
        let lookups = EceLookups::build(
            None,
            std::slice::from_ref(&za),
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        let doc = instance_doc(&za, &inst, &lookups);
        assert_eq!(doc.instance.estimated_cpus, None);
        assert_eq!(doc.instance.allocator_memory_share_pct, None);
    }
}
