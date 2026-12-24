// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! ECE bundle discovery, typestate lifecycle (`Discovered` -> `Indexed` ->
//! `Exported`), and shared enrichment lookups.

use super::{
    DocumentExporter, EceMetadata, ProcessorSummary,
    allocator::{AllocatorCapacity, AllocatorHardware},
    instance::InstancePlacements,
    platform::PlatformSummary,
    resources::{
        Allocator, AllocatorsResponse, DeploymentEntry, DeploymentsResponse, InstanceConfiguration,
        InstanceConfigurationsPayload, PlatformResponse, Runner, RunnersResponse, is_api_error_envelope,
    },
    runner::Runners,
    thresholds::UtilizationThresholds,
};
use crate::{
    exporter::Exporter,
    receiver::{MissingSource, Receiver},
};
use eyre::{Result, eyre};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, OnceLock},
};
use tokio::sync::mpsc;

pub const PLATFORM_STREAM: &str = "metrics-ece.platform-esdiag";
pub const ALLOCATOR_HARDWARE_STREAM: &str = "metrics-ece.allocator.hardware-esdiag";
pub const ALLOCATOR_CAPACITY_STREAM: &str = "metrics-ece.allocator.capacity-esdiag";
pub const INSTANCE_STREAM: &str = "metrics-ece.instance-esdiag";
pub const RUNNER_STREAM: &str = "metrics-ece.runner-esdiag";

pub const KEY_PLATFORM: &str = "ece_platform";
pub const KEY_ALLOCATOR_HARDWARE: &str = "ece_allocator_hardware";
pub const KEY_ALLOCATOR_CAPACITY: &str = "ece_allocator_capacity";
pub const KEY_INSTANCES: &str = "ece_instances";
pub const KEY_RUNNERS: &str = "ece_runners";

/// Selectable ECE processing keys exposed to `ProcessSelection` / `ApiResolver`.
pub const PROCESSING_KEYS: [&str; 5] = [
    KEY_PLATFORM,
    KEY_ALLOCATOR_HARDWARE,
    KEY_ALLOCATOR_CAPACITY,
    KEY_INSTANCES,
    KEY_RUNNERS,
];

const PLATFORM_PATHS: [&str; 2] = ["platform.json", "platform/platform.json"];
const ALLOCATOR_PATHS: [&str; 3] = [
    "platform_infrastructure_allocators.json",
    "platform/infrastructure/allocators.json",
    "allocators.json",
];
const RUNNER_PATHS: [&str; 3] = [
    "platform_infrastructure_runners.json",
    "platform/infrastructure/runners.json",
    "runners.json",
];
const DEPLOYMENT_PATHS: [&str; 2] = ["deployments.json", "deployments/deployments.json"];
const INSTANCE_CONFIG_PATHS: [&str; 2] = [
    "platform_configuration_instances.json",
    "platform/configuration/instances.json",
];

pub const MIB_TO_BYTES: u64 = 1_048_576;
pub const UNKNOWN_REGION_ID: &str = "unknown";

pub fn normalized_region_id(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| UNKNOWN_REGION_ID.to_string())
}

pub fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

pub fn pct_opt(used: f64, total: f64) -> Option<f64> {
    (total > 0.0 && used.is_finite() && total.is_finite()).then(|| round2((used / total) * 100.0))
}

pub fn pct(used: f64, total: f64) -> f64 {
    pct_opt(used, total).unwrap_or(0.0)
}

/// Sums `node_memory` (MiB) across all instances placed on an allocator.
pub fn allocator_instance_memory_sum_mb(alloc: &Allocator) -> u64 {
    alloc
        .instances
        .iter()
        .filter_map(|inst| inst.node_memory)
        .fold(0u64, u64::saturating_add)
}

/// Computes an allocator's aggregate CPU quota share:
/// `sum(instance node_memory) / capacity.memory.total`.
///
/// Per Elastic ECE capacity management docs (`ece-manage-capacity`), an
/// instance's CPU quota share equals `DeploymentRAM / HostCapacity` (its
/// fraction of the allocator's memory capacity). This is a quota-share
/// estimate, not measured CPU utilisation, and does not require instance
/// configuration lookups. Returns `None` when `capacity.memory.total` is zero
/// or absent.
pub fn allocator_cpu_quota_share(alloc: &Allocator) -> Option<f64> {
    let mem_total = alloc.capacity.memory.total.unwrap_or(0);
    if mem_total == 0 {
        return None;
    }
    Some((allocator_instance_memory_sum_mb(alloc) as f64) / (mem_total as f64))
}

/// Returns `(quota_committed_mb, estimated)` for an allocator's committed disk
/// quota.
///
/// Estimates `sum(node_memory * storage_multiplier[instance_configuration_id])`
/// across instances whose configuration is found (`estimated = true`). Because
/// ECE disk quotas can be overcommitted relative to physical allocator disk
/// (`capacity.storage.total`), committed quota can exceed 100% of physical
/// capacity — this represents committed quota, not physical disk usage. Returns
/// `(None, false)` when no matching instance configuration is available.
pub fn estimate_allocator_storage_quota_committed_mb(
    alloc: &Allocator,
    configs: &HashMap<String, InstanceConfiguration>,
) -> (Option<f64>, bool) {
    let mut sum = 0.0;
    let mut matched = false;
    for inst in &alloc.instances {
        if let Some(cfg_id) = inst.instance_configuration_id.as_deref()
            && let Some(cfg) = configs.get(cfg_id)
            && let Some(mult) = cfg.storage_multiplier
            && let Some(mem) = inst.node_memory
        {
            sum += (mem as f64) * mult;
            matched = true;
        }
    }
    (matched.then(|| round2(sum)), matched)
}

fn is_missing_source_error(err: &eyre::Report) -> bool {
    err.chain().any(|cause| {
        cause.is::<MissingSource>()
            || cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound)
    })
}

#[derive(Clone, Default)]
pub struct SourceStatus {
    found: bool,
    errors: Vec<String>,
}

impl SourceStatus {
    fn record_error(&mut self, path: &str, err: impl std::fmt::Display) {
        self.errors.push(format!("{path}: {err}"));
    }

    pub fn summarize(&self, stream: &str, summary: ProcessorSummary) -> ProcessorSummary {
        let summary = if self.found {
            summary.was_parsed()
        } else if self.errors.is_empty() {
            ProcessorSummary::missing(stream.to_string())
        } else {
            summary
        };
        self.errors
            .iter()
            .fold(summary, |summary, error| summary.with_error(error.clone()))
    }
}

async fn probe_first_existing(receiver: &Receiver, candidates: &[&str]) -> Option<String> {
    for path in candidates {
        match receiver.read_bundle_json::<Value>(path).await {
            Ok(_) => return Some((*path).to_string()),
            Err(err) if is_missing_source_error(&err) => continue,
            // File exists even if malformed JSON; report the parse error during index().
            Err(_) => return Some((*path).to_string()),
        }
    }
    None
}

async fn read_source<T: DeserializeOwned>(
    receiver: &Receiver,
    path: Option<&str>,
    status: &mut SourceStatus,
) -> Option<T> {
    let path = path?;
    match receiver.read_bundle_json::<Value>(path).await {
        Ok(mut value) => {
            // Snapshots may predate the collector sanitizer (or come from elsewhere);
            // strip secrets at the processing boundary before indexing.
            super::collector::strip_sensitive_fields(&mut value);
            if is_api_error_envelope(&value) {
                tracing::debug!("ECE source {path} returned an API error envelope; skipping");
                return None;
            }
            match serde_json::from_value::<T>(value) {
                Ok(parsed) => {
                    status.found = true;
                    Some(parsed)
                }
                Err(err) => {
                    status.record_error(path, err);
                    None
                }
            }
        }
        Err(err) if is_missing_source_error(&err) => None,
        Err(err) => {
            status.record_error(path, format!("{err:#}"));
            None
        }
    }
}

/// Allocator tagged with its resolved zone ID.
#[derive(Clone, Debug)]
pub struct ZoneAllocator {
    pub zone_id: String,
    pub allocator: Allocator,
}

#[derive(Clone, Debug, Default)]
pub struct ZoneMemoryStats {
    pub total_mb: u64,
    pub used_mb: u64,
    pub used_pct: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct PlatformMemoryStats {
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    pub used_pct: Option<f64>,
    pub min_allocator_used_pct: Option<f64>,
    pub max_allocator_used_pct: Option<f64>,
    pub spread_pct: Option<f64>,
    pub zone_spread_pct: Option<f64>,
    pub over_consumed_allocators: u64,
    pub under_consumed_allocators: u64,
    pub normal_allocators: u64,
    pub unknown_allocators: u64,
}

#[derive(Clone, Debug, Default)]
pub struct RegionAllocatorCounts {
    pub total: u64,
    pub healthy: u64,
    pub connected: u64,
    pub disconnected: u64,
    pub in_maintenance: u64,
}

#[derive(Clone, Debug, Default)]
pub struct RegionRunnerCounts {
    pub total: u64,
    pub healthy: u64,
    pub connected: u64,
    pub containers_count: u64,
}

#[derive(Clone, Debug, Default)]
pub struct RegionRollup {
    pub zone_memory: BTreeMap<String, ZoneMemoryStats>,
    pub memory: PlatformMemoryStats,
    pub allocator_counts: RegionAllocatorCounts,
    pub runner_counts: RegionRunnerCounts,
    pub total_storage_mb: u64,
    pub total_storage_quota_committed_mb: Option<f64>,
    pub total_available_cpus: f64,
    pub total_allocated_cpus: Option<f64>,
    pub total_instances: u64,
    pub total_deployments: u64,
    pub zones_count: u64,
}

#[derive(Clone, Debug)]
pub struct RunnerSummary {
    pub roles: Vec<String>,
    pub container_count: usize,
}

#[derive(Clone, Debug)]
pub struct DeploymentInfo {
    pub name: Option<String>,
    pub alias: Option<String>,
    pub healthy: Option<bool>,
}

fn build_zone_to_region(platform: Option<&PlatformResponse>) -> (HashMap<String, String>, Option<String>) {
    let Some(platform) = platform else {
        return (HashMap::new(), None);
    };
    let mut zone_map: HashMap<String, Option<String>> = HashMap::new();
    for region in &platform.regions {
        let Some(region_id) = region.region_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) else {
            continue;
        };
        if let Some(ra) = region.allocators.as_ref() {
            for zs in &ra.zone_summaries {
                let Some(zone_id) = zs.zone_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) else {
                    continue;
                };
                zone_map
                    .entry(zone_id.to_string())
                    .and_modify(|existing| {
                        if existing.as_deref() != Some(region_id) {
                            *existing = None;
                        }
                    })
                    .or_insert_with(|| Some(region_id.to_string()));
            }
        }
    }
    let any_zone_summary = !zone_map.is_empty();
    let zone_to_region: HashMap<String, String> = zone_map
        .into_iter()
        .filter_map(|(zone, region)| Some((zone, region?)))
        .collect();

    let single_region_fallback = if !any_zone_summary && platform.regions.len() == 1 {
        platform.regions[0]
            .region_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    } else {
        None
    };

    (zone_to_region, single_region_fallback)
}

fn resolve_zone_region<'a>(
    zone_id: &str,
    zone_to_region: &'a HashMap<String, String>,
    single_region_fallback: Option<&'a str>,
) -> &'a str {
    zone_to_region
        .get(zone_id)
        .map(String::as_str)
        .or(single_region_fallback)
        .unwrap_or(UNKNOWN_REGION_ID)
}

fn build_region_rollup(
    allocators: &[&ZoneAllocator],
    runners: &[&Runner],
    instance_configs_by_id: &HashMap<String, InstanceConfiguration>,
    thresholds: UtilizationThresholds,
    fallback_deployments_count: u64,
) -> RegionRollup {
    let mut zone_memory: BTreeMap<String, ZoneMemoryStats> = BTreeMap::new();
    let mut allocator_counts = RegionAllocatorCounts::default();
    let mut runner_counts = RegionRunnerCounts::default();
    let mut total_mem_mb: u64 = 0;
    let mut used_mem_mb: u64 = 0;
    let mut total_storage_mb: u64 = 0;
    let mut storage_quota_committed_sum: f64 = 0.0;
    let mut any_storage_quota_committed = false;
    let mut total_available_cpus: f64 = 0.0;
    let mut allocated_cpus_sum: f64 = 0.0;
    let mut any_allocated_cpus = false;
    let mut total_instances: u64 = 0;
    let mut distinct_deployments: HashSet<String> = HashSet::new();
    let mut alloc_pcts: Vec<f64> = Vec::with_capacity(allocators.len());
    let mut over_count: u64 = 0;
    let mut under_count: u64 = 0;
    let mut normal_count: u64 = 0;
    let mut unknown_count: u64 = 0;

    for za in allocators {
        let alloc = &za.allocator;
        allocator_counts.total += 1;
        if alloc.status.healthy != Some(false) {
            allocator_counts.healthy += 1;
        }
        if alloc.status.connected == Some(false) {
            allocator_counts.disconnected += 1;
        } else {
            allocator_counts.connected += 1;
        }
        if alloc.status.maintenance_mode == Some(true) {
            allocator_counts.in_maintenance += 1;
        }

        let mem_total = alloc.capacity.memory.total.unwrap_or(0);
        let mem_used = alloc.capacity.memory.used.unwrap_or(0);
        let used_pct = pct_opt(mem_used as f64, mem_total as f64);

        total_mem_mb = total_mem_mb.saturating_add(mem_total);
        used_mem_mb = used_mem_mb.saturating_add(mem_used);
        if let Some(p) = used_pct {
            alloc_pcts.push(p);
        }

        let class = thresholds.classify(used_pct);
        if class.over_consumed {
            over_count += 1;
        } else if class.under_consumed {
            under_count += 1;
        } else if class.status == "unknown" {
            unknown_count += 1;
        } else {
            normal_count += 1;
        }

        let zone_entry = zone_memory.entry(za.zone_id.clone()).or_default();
        zone_entry.total_mb = zone_entry.total_mb.saturating_add(mem_total);
        zone_entry.used_mb = zone_entry.used_mb.saturating_add(mem_used);

        total_storage_mb = total_storage_mb.saturating_add(alloc.capacity.storage.total.unwrap_or(0));
        if let (Some(quota_mb), _) = estimate_allocator_storage_quota_committed_mb(alloc, instance_configs_by_id) {
            storage_quota_committed_sum += quota_mb;
            any_storage_quota_committed = true;
        }

        total_available_cpus += alloc.capacity.available_cpus.unwrap_or(0.0);
        if let Some(share) = allocator_cpu_quota_share(alloc)
            && let Some(avail_cpus) = alloc.capacity.available_cpus
        {
            allocated_cpus_sum += share * avail_cpus;
            any_allocated_cpus = true;
        }
        for inst in &alloc.instances {
            total_instances += 1;
            if let Some(dep_id) = inst.deployment_id.as_ref() {
                distinct_deployments.insert(dep_id.clone());
            }
        }
    }

    for runner in runners {
        runner_counts.total += 1;
        if runner.healthy != Some(false) {
            runner_counts.healthy += 1;
        }
        if runner.connected != Some(false) {
            runner_counts.connected += 1;
        }
        runner_counts.containers_count = runner_counts
            .containers_count
            .saturating_add(runner.containers.len() as u64);
    }

    let mut zone_pcts = Vec::with_capacity(zone_memory.len());
    for stats in zone_memory.values_mut() {
        stats.used_pct = pct_opt(stats.used_mb as f64, stats.total_mb as f64);
        if let Some(z_pct) = stats.used_pct {
            zone_pcts.push(z_pct);
        }
    }

    let (min_allocator_used_pct, max_allocator_used_pct, spread_pct) = if alloc_pcts.is_empty() {
        (None, None, None)
    } else {
        let min_alloc = alloc_pcts.iter().copied().fold(f64::INFINITY, f64::min);
        let max_alloc = alloc_pcts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (
            Some(round2(min_alloc)),
            Some(round2(max_alloc)),
            Some(round2(max_alloc - min_alloc)),
        )
    };

    let zone_spread_pct = if zone_pcts.is_empty() {
        None
    } else {
        let min_z = zone_pcts.iter().copied().fold(f64::INFINITY, f64::min);
        let max_z = zone_pcts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Some(round2(max_z - min_z))
    };

    let memory = PlatformMemoryStats {
        total_mb: total_mem_mb,
        used_mb: used_mem_mb,
        available_mb: total_mem_mb.saturating_sub(used_mem_mb),
        used_pct: pct_opt(used_mem_mb as f64, total_mem_mb as f64),
        min_allocator_used_pct,
        max_allocator_used_pct,
        spread_pct,
        zone_spread_pct,
        over_consumed_allocators: over_count,
        under_consumed_allocators: under_count,
        normal_allocators: normal_count,
        unknown_allocators: unknown_count,
    };

    let zones_count = zone_memory.len() as u64;
    let total_deployments = if !distinct_deployments.is_empty() {
        distinct_deployments.len() as u64
    } else {
        fallback_deployments_count
    };

    RegionRollup {
        zone_memory,
        memory,
        allocator_counts,
        runner_counts,
        total_storage_mb,
        total_storage_quota_committed_mb: any_storage_quota_committed.then(|| round2(storage_quota_committed_sum)),
        total_available_cpus: round2(total_available_cpus),
        total_allocated_cpus: any_allocated_cpus.then(|| round2(allocated_cpus_sum)),
        total_instances,
        total_deployments,
        zones_count,
    }
}

/// Derived lookup tables built once during `index()`.
pub struct EceLookups {
    pub platform_id: String,
    zone_to_region: HashMap<String, String>,
    single_region_fallback: Option<String>,
    pub region_rollups: BTreeMap<String, RegionRollup>,
    pub runners_by_id: HashMap<String, RunnerSummary>,
    pub runners_by_host_ip: HashMap<String, RunnerSummary>,
    pub deployments_by_id: HashMap<String, DeploymentInfo>,
    pub instance_configs_by_id: HashMap<String, InstanceConfiguration>,
    pub thresholds: UtilizationThresholds,
}

impl EceLookups {
    pub(super) fn build(
        platform: Option<&PlatformResponse>,
        allocators: &[ZoneAllocator],
        runners: &[Runner],
        deployments: &[DeploymentEntry],
        instance_configs: &[InstanceConfiguration],
        thresholds: UtilizationThresholds,
    ) -> Self {
        let first_region_id = platform
            .and_then(|p| p.regions.first())
            .and_then(|r| r.region_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| UNKNOWN_REGION_ID.to_string());

        let platform_id = platform
            .and_then(|p| p.platform_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| first_region_id.clone());

        let (zone_to_region, single_region_fallback) = build_zone_to_region(platform);

        let instance_configs_by_id: HashMap<String, InstanceConfiguration> = instance_configs
            .iter()
            .filter_map(|cfg| Some((cfg.id.clone()?, cfg.clone())))
            .collect();

        let deployments_by_id: HashMap<String, DeploymentInfo> = deployments
            .iter()
            .filter_map(|dep| {
                Some((
                    dep.id.clone()?,
                    DeploymentInfo {
                        name: dep.name.clone(),
                        alias: dep.alias.clone(),
                        healthy: dep.healthy,
                    },
                ))
            })
            .collect();

        let mut runners_by_id = HashMap::new();
        let mut runners_by_host_ip = HashMap::new();
        for runner in runners {
            let roles: Vec<String> = runner.roles.iter().filter_map(|r| r.role_name.clone()).collect();
            let summary = RunnerSummary {
                roles,
                container_count: runner.containers.len(),
            };
            if let Some(id) = runner.runner_id.clone() {
                runners_by_id.insert(id, summary.clone());
            }
            if let Some(ip) = runner.host_ip.clone() {
                runners_by_host_ip.insert(ip, summary);
            }
        }

        let mut allocators_by_region: BTreeMap<String, Vec<&ZoneAllocator>> = BTreeMap::new();
        for za in allocators {
            let region = resolve_zone_region(&za.zone_id, &zone_to_region, single_region_fallback.as_deref());
            allocators_by_region.entry(region.to_string()).or_default().push(za);
        }

        let mut runners_by_region: BTreeMap<String, Vec<&Runner>> = BTreeMap::new();
        for runner in runners {
            let zone = runner.zone.as_deref().unwrap_or(UNKNOWN_REGION_ID);
            let region = resolve_zone_region(zone, &zone_to_region, single_region_fallback.as_deref());
            runners_by_region.entry(region.to_string()).or_default().push(runner);
        }

        let mut all_region_ids: BTreeMap<String, ()> = BTreeMap::new();
        if let Some(resp) = platform {
            for region in &resp.regions {
                all_region_ids.insert(normalized_region_id(region.region_id.as_deref()), ());
            }
        }
        for region_id in allocators_by_region.keys() {
            all_region_ids.insert(region_id.clone(), ());
        }
        for region_id in runners_by_region.keys() {
            all_region_ids.insert(region_id.clone(), ());
        }
        if all_region_ids.is_empty() {
            all_region_ids.insert(UNKNOWN_REGION_ID.to_string(), ());
        }

        // Only fall back to deployments.json count when no allocator instances
        // exist anywhere; assign it to a single region to avoid multi-region
        // double-counting.
        let no_instances = allocators.iter().all(|a| a.allocator.instances.is_empty());
        let fallback_deployments_region: Option<String> = if no_instances && !deployments.is_empty() {
            if all_region_ids.len() == 1 {
                all_region_ids.keys().next().cloned()
            } else {
                Some(UNKNOWN_REGION_ID.to_string())
            }
        } else {
            None
        };

        if let Some(region_id) = &fallback_deployments_region {
            // Keep the fallback region in the rollups so its deployments are emitted.
            all_region_ids.entry(region_id.clone()).or_insert(());
        }

        let mut region_rollups: BTreeMap<String, RegionRollup> = BTreeMap::new();
        for region_id in all_region_ids.into_keys() {
            let region_allocs = allocators_by_region.get(&region_id).map(Vec::as_slice).unwrap_or(&[]);
            let region_runners = runners_by_region.get(&region_id).map(Vec::as_slice).unwrap_or(&[]);
            let fallback_deps = if fallback_deployments_region.as_deref() == Some(region_id.as_str()) {
                deployments.len() as u64
            } else {
                0
            };
            region_rollups.insert(
                region_id,
                build_region_rollup(
                    region_allocs,
                    region_runners,
                    &instance_configs_by_id,
                    thresholds,
                    fallback_deps,
                ),
            );
        }

        Self {
            platform_id,
            zone_to_region,
            single_region_fallback,
            region_rollups,
            runners_by_id,
            runners_by_host_ip,
            deployments_by_id,
            instance_configs_by_id,
            thresholds,
        }
    }

    pub fn region_for_zone(&self, zone_id: &str) -> &str {
        resolve_zone_region(zone_id, &self.zone_to_region, self.single_region_fallback.as_deref())
    }

    pub fn region_rollup(&self, region_id: &str) -> &RegionRollup {
        static EMPTY_ROLLUP: OnceLock<RegionRollup> = OnceLock::new();
        self.region_rollups
            .get(region_id)
            .unwrap_or_else(|| EMPTY_ROLLUP.get_or_init(RegionRollup::default))
    }

    pub fn has_unknown_region_resources(&self) -> bool {
        self.region_rollups
            .get(UNKNOWN_REGION_ID)
            .is_some_and(|r| r.allocator_counts.total > 0 || r.runner_counts.total > 0 || r.total_deployments > 0)
    }

    pub fn runner_for_allocator(&self, allocator: &Allocator) -> Option<&RunnerSummary> {
        allocator
            .allocator_id
            .as_deref()
            .and_then(|id| self.runners_by_id.get(id))
            .or_else(|| {
                allocator
                    .host_ip
                    .as_deref()
                    .and_then(|ip| self.runners_by_host_ip.get(ip))
            })
    }
}

/// First typestate: discovered file paths in the bundle.
pub struct Discovered {
    platform_path: Option<String>,
    allocators_path: Option<String>,
    runners_path: Option<String>,
    deployments_path: Option<String>,
    instance_configs_path: Option<String>,
}

/// Second typestate: deserialized allowlisted data + derived lookups.
pub struct Indexed {
    lookups: EceLookups,
    platform: Option<PlatformResponse>,
    allocators: Vec<ZoneAllocator>,
    runners: Vec<Runner>,
    status: HashMap<&'static str, SourceStatus>,
}

pub struct EceBundle<State> {
    receiver: Arc<Receiver>,
    state: State,
}

impl EceBundle<Discovered> {
    /// Discover which ECE Admin API v1 snapshot files exist in the bundle.
    pub async fn discover(receiver: Arc<Receiver>) -> Result<Self> {
        if !matches!(
            receiver.as_ref(),
            Receiver::ArchiveBytes(_) | Receiver::ArchiveFile(_) | Receiver::Directory(_)
        ) {
            return Ok(Self {
                receiver,
                state: Discovered {
                    platform_path: None,
                    allocators_path: None,
                    runners_path: None,
                    deployments_path: None,
                    instance_configs_path: None,
                },
            });
        }

        let platform_path = probe_first_existing(&receiver, &PLATFORM_PATHS).await;
        let allocators_path = probe_first_existing(&receiver, &ALLOCATOR_PATHS).await;
        let runners_path = probe_first_existing(&receiver, &RUNNER_PATHS).await;
        let deployments_path = probe_first_existing(&receiver, &DEPLOYMENT_PATHS).await;
        let instance_configs_path = probe_first_existing(&receiver, &INSTANCE_CONFIG_PATHS).await;

        Ok(Self {
            receiver,
            state: Discovered {
                platform_path,
                allocators_path,
                runners_path,
                deployments_path,
                instance_configs_path,
            },
        })
    }

    /// True if at least one primary ECE Admin API v1 snapshot file was found.
    pub fn has_supported_sources(&self) -> bool {
        self.state.platform_path.is_some() || self.state.allocators_path.is_some() || self.state.runners_path.is_some()
    }

    /// Transition `Discovered` -> `Indexed`: read allowlisted payloads and build
    /// zone/platform lookups.
    pub async fn index(self) -> Result<EceBundle<Indexed>> {
        let receiver = self.receiver.as_ref();
        let mut status: HashMap<&'static str, SourceStatus> = HashMap::new();

        let mut platform_status = SourceStatus::default();
        let platform: Option<PlatformResponse> =
            read_source(receiver, self.state.platform_path.as_deref(), &mut platform_status).await;

        let mut alloc_status = SourceStatus::default();
        let alloc_resp: Option<AllocatorsResponse> =
            read_source(receiver, self.state.allocators_path.as_deref(), &mut alloc_status).await;
        let allocators: Vec<ZoneAllocator> = alloc_resp
            .map(|resp| {
                resp.zones
                    .into_iter()
                    .flat_map(|zone| {
                        let fallback_zone = zone.zone_id.unwrap_or_else(|| "unknown".to_string());
                        zone.allocators.into_iter().map(move |allocator| {
                            let zone_id = allocator.zone_id.clone().unwrap_or_else(|| fallback_zone.clone());
                            ZoneAllocator { zone_id, allocator }
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut runner_status = SourceStatus::default();
        let runners_resp: Option<RunnersResponse> =
            read_source(receiver, self.state.runners_path.as_deref(), &mut runner_status).await;
        let runners = runners_resp.map(|r| r.runners).unwrap_or_default();

        let mut dep_status = SourceStatus::default();
        let deployments: Vec<DeploymentEntry> =
            read_source::<DeploymentsResponse>(receiver, self.state.deployments_path.as_deref(), &mut dep_status)
                .await
                .map(|r| r.deployments)
                .unwrap_or_default();

        let mut cfg_status = SourceStatus::default();
        let instance_configs: Vec<InstanceConfiguration> = read_source::<InstanceConfigurationsPayload>(
            receiver,
            self.state.instance_configs_path.as_deref(),
            &mut cfg_status,
        )
        .await
        .map(InstanceConfigurationsPayload::into_vec)
        .unwrap_or_default();

        // Emit platform summary when platform.json or allocators/runners exist
        // Keep any platform.json parse errors; only mark the derived summary as found.
        if !platform_status.found && (alloc_status.found || runner_status.found) {
            platform_status.found = true;
        }
        // Enrichment files are optional when missing, but parse errors must surface.
        // Deployment and instance-configuration parse errors affect every stream that consumes them.
        platform_status.errors.extend(dep_status.errors.iter().cloned());
        platform_status.errors.extend(cfg_status.errors.iter().cloned());
        let mut instances_status = alloc_status.clone();
        instances_status.errors.extend(dep_status.errors);
        instances_status.errors.extend(cfg_status.errors.iter().cloned());
        let mut capacity_status = alloc_status.clone();
        capacity_status.errors.extend(cfg_status.errors);
        status.insert(KEY_PLATFORM, platform_status);
        status.insert(KEY_ALLOCATOR_HARDWARE, alloc_status.clone());
        status.insert(KEY_ALLOCATOR_CAPACITY, capacity_status);
        status.insert(KEY_INSTANCES, instances_status);
        status.insert(KEY_RUNNERS, runner_status);

        let thresholds = UtilizationThresholds::from_env();
        let lookups = EceLookups::build(
            platform.as_ref(),
            &allocators,
            &runners,
            &deployments,
            &instance_configs,
            thresholds,
        );

        Ok(EceBundle {
            receiver: self.receiver,
            state: Indexed {
                lookups,
                platform,
                allocators,
                runners,
                status,
            },
        })
    }
}

static EMPTY_STATUS: SourceStatus = SourceStatus {
    found: false,
    errors: Vec::new(),
};

impl EceBundle<Indexed> {
    /// Transition `Indexed` -> `Exported`: emit documents for each selected
    /// stream and report per-stream summaries.
    pub async fn export(
        self,
        exporter: &Exporter,
        metadata: &EceMetadata,
        selected_sources: Option<&HashSet<String>>,
        summary_tx: &mpsc::Sender<ProcessorSummary>,
    ) -> Result<()> {
        let Indexed {
            lookups,
            platform,
            allocators,
            runners,
            status,
        } = self.state;
        let is_selected = |key: &str| selected_sources.is_none_or(|selected| selected.contains(key));
        let status_of = |key: &str| status.get(key).unwrap_or(&EMPTY_STATUS);

        if is_selected(KEY_PLATFORM) {
            let summary = status_of(KEY_PLATFORM).summarize(
                PLATFORM_STREAM,
                PlatformSummary(platform.as_ref())
                    .documents_export(exporter, &lookups, metadata)
                    .await,
            );
            send_summary(summary_tx, summary).await?;
        }

        if is_selected(KEY_ALLOCATOR_HARDWARE) {
            let summary = status_of(KEY_ALLOCATOR_HARDWARE).summarize(
                ALLOCATOR_HARDWARE_STREAM,
                AllocatorHardware(&allocators)
                    .documents_export(exporter, &lookups, metadata)
                    .await,
            );
            send_summary(summary_tx, summary).await?;
        }

        if is_selected(KEY_ALLOCATOR_CAPACITY) {
            let summary = status_of(KEY_ALLOCATOR_CAPACITY).summarize(
                ALLOCATOR_CAPACITY_STREAM,
                AllocatorCapacity(&allocators)
                    .documents_export(exporter, &lookups, metadata)
                    .await,
            );
            send_summary(summary_tx, summary).await?;
        }

        if is_selected(KEY_INSTANCES) {
            let summary = status_of(KEY_INSTANCES).summarize(
                INSTANCE_STREAM,
                InstancePlacements(&allocators)
                    .documents_export(exporter, &lookups, metadata)
                    .await,
            );
            send_summary(summary_tx, summary).await?;
        }

        if is_selected(KEY_RUNNERS) {
            let summary = status_of(KEY_RUNNERS).summarize(
                RUNNER_STREAM,
                Runners(&runners).documents_export(exporter, &lookups, metadata).await,
            );
            send_summary(summary_tx, summary).await?;
        }

        Ok(())
    }
}

pub async fn send(exporter: &Exporter, stream: &str, docs: Vec<Value>) -> ProcessorSummary {
    let mut summary = ProcessorSummary::new(stream.to_string());
    if docs.is_empty() {
        return summary;
    }
    match exporter.send(stream.to_string(), docs).await {
        Ok(batch) => summary.add_batch(batch),
        Err(err) => tracing::error!("Failed to send {}: {}", stream, err),
    }
    summary
}

async fn send_summary(summary_tx: &mpsc::Sender<ProcessorSummary>, summary: ProcessorSummary) -> Result<()> {
    summary_tx.send(summary).await.map_err(|err| {
        tracing::error!("Failed to send summary: {}", err);
        eyre!(err.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processor::elastic_cloud_enterprise::resources::{
        AllocatorCapacity, AllocatorInstance, MemoryCapacity, StorageCapacity,
    };

    #[test]
    fn pct_and_round2_handle_zero_and_fractional_values() {
        assert_eq!(pct(13312.0, 26000.0), 51.2);
        assert_eq!(pct(2048.0, 26000.0), 7.88);
        assert_eq!(pct(100.0, 0.0), 0.0);
    }

    #[test]
    fn platform_rollup_computes_quota_share_cpu_without_configs_and_guards_zero_total() {
        let alloc1 = ZoneAllocator {
            zone_id: "zone-1".to_string(),
            allocator: Allocator {
                allocator_id: Some("198.51.100.11".to_string()),
                capacity: AllocatorCapacity {
                    memory: MemoryCapacity {
                        total: Some(20000),
                        used: Some(10000),
                    },
                    storage: StorageCapacity { total: Some(100000) },
                    available_cpus: Some(8.0),
                    additional_master_bonus: None,
                },
                instances: vec![AllocatorInstance {
                    node_memory: Some(10000),
                    instance_configuration_id: Some("data.default".to_string()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        };
        let alloc_zero = ZoneAllocator {
            zone_id: "zone-2".to_string(),
            allocator: Allocator {
                allocator_id: Some("198.51.100.12".to_string()),
                capacity: AllocatorCapacity {
                    memory: MemoryCapacity {
                        total: Some(0),
                        used: Some(0),
                    },
                    storage: StorageCapacity { total: Some(0) },
                    available_cpus: Some(8.0),
                    additional_master_bonus: None,
                },
                instances: vec![AllocatorInstance {
                    node_memory: Some(2048),
                    instance_configuration_id: Some("data.default".to_string()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        };

        let lookups = EceLookups::build(
            None,
            &[alloc1, alloc_zero],
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );
        let rollup = lookups.region_rollup(UNKNOWN_REGION_ID);
        assert_eq!(rollup.total_allocated_cpus, Some(4.0));
        assert_eq!(rollup.total_storage_quota_committed_mb, None);
        assert_eq!(rollup.memory.unknown_allocators, 1);
        assert_eq!(rollup.memory.normal_allocators, 1);
        assert_eq!(rollup.memory.under_consumed_allocators, 0);
        assert_eq!(rollup.memory.min_allocator_used_pct, Some(50.0));
        assert_eq!(rollup.memory.max_allocator_used_pct, Some(50.0));
        assert_eq!(rollup.memory.spread_pct, Some(0.0));
    }

    #[test]
    fn multi_region_lookups_scope_rollups_per_region_and_isolate_unmapped_zones() {
        use crate::processor::elastic_cloud_enterprise::resources::{PlatformRegion, RegionAllocators, ZoneSummary};

        let platform = PlatformResponse {
            platform_id: Some("ece-multi".to_string()),
            regions: vec![
                PlatformRegion {
                    region_id: Some("region-a".to_string()),
                    allocators: Some(RegionAllocators {
                        healthy: Some(true),
                        zone_summaries: vec![ZoneSummary {
                            zone_id: Some("zone-a1".to_string()),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                },
                PlatformRegion {
                    region_id: Some("region-b".to_string()),
                    allocators: Some(RegionAllocators {
                        healthy: Some(true),
                        zone_summaries: vec![ZoneSummary {
                            zone_id: Some("zone-b1".to_string()),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let make_alloc = |zone: &str, id: &str, total: u64, used: u64, dep: &str| ZoneAllocator {
            zone_id: zone.to_string(),
            allocator: Allocator {
                allocator_id: Some(id.to_string()),
                zone_id: Some(zone.to_string()),
                capacity: AllocatorCapacity {
                    memory: MemoryCapacity {
                        total: Some(total),
                        used: Some(used),
                    },
                    storage: StorageCapacity { total: Some(50000) },
                    available_cpus: Some(8.0),
                    additional_master_bonus: None,
                },
                instances: vec![AllocatorInstance {
                    node_memory: Some(used),
                    deployment_id: Some(dep.to_string()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        };

        let allocs = vec![
            make_alloc("zone-a1", "a1", 20000, 18000, "dep-a"),
            make_alloc("zone-b1", "b1", 10000, 1000, "dep-b"),
            make_alloc("zone-unmapped", "u1", 8000, 4000, "dep-u"),
        ];

        let lookups = EceLookups::build(
            Some(&platform),
            &allocs,
            &[],
            &[],
            &[],
            UtilizationThresholds::default(),
        );

        assert_eq!(lookups.region_for_zone("zone-a1"), "region-a");
        assert_eq!(lookups.region_for_zone("zone-b1"), "region-b");
        assert_eq!(lookups.region_for_zone("zone-unmapped"), UNKNOWN_REGION_ID);
        assert!(lookups.has_unknown_region_resources());

        let ra = lookups.region_rollup("region-a");
        let rb = lookups.region_rollup("region-b");
        let ru = lookups.region_rollup(UNKNOWN_REGION_ID);

        assert_eq!(ra.memory.total_mb, 20000);
        assert_eq!(rb.memory.total_mb, 10000);
        assert_eq!(ru.memory.total_mb, 8000);
        assert_eq!(ra.memory.total_mb + rb.memory.total_mb + ru.memory.total_mb, 38000);
        assert_eq!(ra.total_instances + rb.total_instances + ru.total_instances, 3);
        assert_eq!(ra.total_deployments + rb.total_deployments + ru.total_deployments, 3);
        assert_eq!(ra.memory.over_consumed_allocators, 1);
        assert_eq!(rb.memory.under_consumed_allocators, 1);
        assert_eq!(ru.memory.normal_allocators, 1);
    }

    #[test]
    fn deployments_fallback_keeps_the_unknown_region_in_multi_region_rollups() {
        use crate::processor::elastic_cloud_enterprise::resources::PlatformRegion;

        let region = |id: &str| PlatformRegion {
            region_id: Some(id.to_string()),
            ..Default::default()
        };
        let platform = PlatformResponse {
            regions: vec![region("region-a"), region("region-b")],
            ..Default::default()
        };
        let deployments: Vec<DeploymentEntry> = (0..3)
            .map(|n| DeploymentEntry {
                id: Some(format!("dep-{n}")),
                ..Default::default()
            })
            .collect();

        let lookups = EceLookups::build(
            Some(&platform),
            &[],
            &[],
            &deployments,
            &[],
            UtilizationThresholds::default(),
        );

        assert_eq!(lookups.region_rollup(UNKNOWN_REGION_ID).total_deployments, 3);
        assert_eq!(lookups.region_rollup("region-a").total_deployments, 0);
        assert!(lookups.has_unknown_region_resources());
    }
}
