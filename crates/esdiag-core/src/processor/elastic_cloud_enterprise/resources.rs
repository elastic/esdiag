// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! Minimal allowlisted serde structs for ECE Admin API v1 JSON payloads.
//! Unknown fields — including allocator `settings`, `external_links`, and
//! deployment credentials — are ignored by serde and never reach documents.

use serde::Deserialize;
use std::collections::BTreeMap;

/// Checks whether a parsed JSON value is an ECE Admin API error envelope such
/// as `{"errors":[{"code":"root.resource_not_found","message":"..."}]}`.
pub fn is_api_error_envelope(value: &serde_json::Value) -> bool {
    value
        .as_object()
        .and_then(|obj| obj.get("errors"))
        .and_then(|errors| errors.as_array())
        .is_some_and(|errors| !errors.is_empty())
}

// ---------------------------------------------------------------------------
// GET /api/v1/platform
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PlatformResponse {
    pub platform_id: Option<String>,
    pub version: Option<String>,
    pub phone_home_enabled: Option<bool>,
    pub eula_accepted: Option<bool>,
    pub regions: Vec<PlatformRegion>,
    pub unreachable_regions: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PlatformRegion {
    pub region_id: Option<String>,
    pub zookeeper_states: Option<ZookeeperStates>,
    pub allocators: Option<RegionAllocators>,
    pub runners: Option<RegionRunners>,
    pub proxies: Option<RegionProxies>,
    pub container_sets_status: Option<ContainerSetsStatus>,
    pub constructors: Option<RegionConstructors>,
    pub coordinators: Option<RegionCoordinators>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ZookeeperStates {
    pub states: Vec<ZookeeperState>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ZookeeperState {
    pub id: Option<String>,
    pub state: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RegionAllocators {
    pub healthy: Option<bool>,
    pub zone_summaries: Vec<ZoneSummary>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ZoneSummary {
    pub zone_id: Option<String>,
    pub total_allocators: Option<u64>,
    pub healthy_allocators: Option<u64>,
    pub connected_allocators: Option<u64>,
    pub disconnected_allocators: Option<u64>,
    pub in_maintenance_allocators: Option<u64>,
    pub connected_capacity: Option<u64>,
    pub max_available_capacity: Option<u64>,
    pub instances: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RegionRunners {
    pub healthy: Option<bool>,
    pub total_runners: Option<u64>,
    pub healthy_runners: Option<u64>,
    pub connected_runners: Option<u64>,
    pub connected_capacity: Option<u64>,
    pub max_available_capacity: Option<u64>,
    pub containers_count: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RegionProxies {
    pub healthy: Option<bool>,
    pub expected_proxies_count: Option<u64>,
    pub proxies_count: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ContainerSetsStatus {
    pub healthy: Option<bool>,
    pub healthy_container_sets_count: Option<u64>,
    pub unhealthy_container_sets_count: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RegionConstructors {
    pub constructors: Vec<ConstructorEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConstructorEntry {
    pub constructor_id: Option<String>,
    pub status: Option<ConstructorStatus>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConstructorStatus {
    pub connected: Option<bool>,
    pub maintenance_mode: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RegionCoordinators {
    pub coordinators: Vec<CoordinatorEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CoordinatorEntry {
    pub name: Option<String>,
    pub public_hostname: Option<String>,
}

// ---------------------------------------------------------------------------
// GET /api/v1/platform/infrastructure/allocators
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AllocatorsResponse {
    pub zones: Vec<ZoneAllocators>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ZoneAllocators {
    pub zone_id: Option<String>,
    pub allocators: Vec<Allocator>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Allocator {
    pub allocator_id: Option<String>,
    pub zone_id: Option<String>,
    pub host_ip: Option<String>,
    pub public_hostname: Option<String>,
    pub status: AllocatorStatus,
    pub capacity: AllocatorCapacity,
    pub instances: Vec<AllocatorInstance>,
    pub metadata: Vec<MetadataEntry>,
    pub build_info: Option<BuildInfo>,
    pub features: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AllocatorStatus {
    pub connected: Option<bool>,
    pub healthy: Option<bool>,
    pub maintenance_mode: Option<bool>,
    pub health_checks: Option<AllocatorHealthChecks>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AllocatorHealthChecks {
    pub is_docker_healthy: Option<bool>,
    pub is_connected_to_zk: Option<bool>,
    pub has_instances: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AllocatorCapacity {
    pub memory: MemoryCapacity,
    pub storage: StorageCapacity,
    pub available_cpus: Option<f64>,
    pub additional_master_bonus: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MemoryCapacity {
    pub total: Option<u64>,
    pub used: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct StorageCapacity {
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AllocatorInstance {
    pub cluster_type: Option<String>,
    pub cluster_id: Option<String>,
    pub cluster_name: Option<String>,
    pub instance_name: Option<String>,
    pub node_memory: Option<u64>,
    pub healthy: Option<bool>,
    pub cluster_healthy: Option<bool>,
    pub instance_configuration_id: Option<String>,
    pub moving: Option<bool>,
    pub plans_info: Option<InstancePlansInfo>,
    pub deployment_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct InstancePlansInfo {
    pub pending: Option<bool>,
    pub version: Option<String>,
    pub zone_count: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MetadataEntry {
    pub key: Option<String>,
    pub value: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BuildInfo {
    pub version: Option<String>,
    pub commit_hash: Option<String>,
}

// ---------------------------------------------------------------------------
// GET /api/v1/platform/infrastructure/runners
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RunnersResponse {
    pub runners: Vec<Runner>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Runner {
    pub runner_id: Option<String>,
    pub runner_name: Option<String>,
    pub zone: Option<String>,
    pub tags: BTreeMap<String, String>,
    pub features: BTreeMap<String, bool>,
    pub build_info: Option<BuildInfo>,
    pub host_ip: Option<String>,
    pub public_hostname: Option<String>,
    pub containers: Vec<RunnerContainer>,
    pub roles: Vec<RunnerRole>,
    pub connected: Option<bool>,
    pub healthy: Option<bool>,
    pub health_checks: Option<RunnerHealthChecks>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RunnerContainer {
    pub container_name: Option<String>,
    pub container_set_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RunnerRole {
    pub role_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RunnerHealthChecks {
    pub is_docker_healthy: Option<bool>,
    pub is_connected_to_zk: Option<bool>,
    pub has_containers: Option<bool>,
}

// ---------------------------------------------------------------------------
// GET /api/v1/deployments (optional enrichment)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentsResponse {
    pub deployments: Vec<DeploymentEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentEntry {
    pub id: Option<String>,
    pub name: Option<String>,
    pub alias: Option<String>,
    pub healthy: Option<bool>,
}

// ---------------------------------------------------------------------------
// GET /api/v1/platform/configuration/instances (optional enrichment)
// ---------------------------------------------------------------------------

/// Deserializes `GET /api/v1/platform/configuration/instances` payloads.
///
/// The live ECE Admin API v1 returns a bare JSON array of instance
/// configurations; the legacy `{"instance_configurations": [...]}` wrapper
/// shape is also accepted for backwards compatibility.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum InstanceConfigurationsPayload {
    List(Vec<InstanceConfiguration>),
    Wrapped {
        #[serde(default)]
        instance_configurations: Vec<InstanceConfiguration>,
    },
}

impl InstanceConfigurationsPayload {
    pub fn into_vec(self) -> Vec<InstanceConfiguration> {
        match self {
            Self::List(list) => list,
            Self::Wrapped {
                instance_configurations,
            } => instance_configurations,
        }
    }
}

/// Allowlisted fields from an ECE instance configuration entry.
///
/// ECE instance configurations define `storage_multiplier` for disk quota
/// sizing (`storage_multiplier * node_memory`), and do not carry a CPU
/// multiplier — CPU quota share is derived from allocator memory capacity.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct InstanceConfiguration {
    pub id: Option<String>,
    pub name: Option<String>,
    pub instance_type: Option<String>,
    pub storage_multiplier: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_configurations_parses_real_bare_array_shape() {
        let json = r#"[
            {
                "id": "data.highstorage",
                "name": "High Storage",
                "instance_type": "elasticsearch",
                "node_types": ["data", "ingest", "master"],
                "discrete_sizes": {
                    "sizes": [1024, 2048, 4096],
                    "default_size": 2048,
                    "resource": "memory"
                },
                "storage_multiplier": 64.0,
                "system_owned": true
            }
        ]"#;
        let payload: InstanceConfigurationsPayload = serde_json::from_str(json).expect("bare array parses");
        let configs = payload.into_vec();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].id.as_deref(), Some("data.highstorage"));
        assert_eq!(configs[0].storage_multiplier, Some(64.0));
    }

    #[test]
    fn instance_configurations_parses_legacy_wrapper_shape() {
        let json = r#"{
            "instance_configurations": [
                {
                    "id": "data.default",
                    "name": "Default Data Node",
                    "instance_type": "elasticsearch",
                    "storage_multiplier": 8.0,
                    "cpu_multiplier": 0.25
                }
            ]
        }"#;
        let payload: InstanceConfigurationsPayload = serde_json::from_str(json).expect("legacy wrapper parses");
        let configs = payload.into_vec();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].id.as_deref(), Some("data.default"));
        assert_eq!(configs[0].storage_multiplier, Some(8.0));
    }

    #[test]
    fn instance_configurations_handles_empty_array_and_empty_wrapper() {
        let empty_array: InstanceConfigurationsPayload = serde_json::from_str("[]").expect("empty array");
        assert!(empty_array.into_vec().is_empty());

        let empty_wrapper: InstanceConfigurationsPayload =
            serde_json::from_str(r#"{"instance_configurations":[]}"#).expect("empty wrapper");
        assert!(empty_wrapper.into_vec().is_empty());
    }
}
