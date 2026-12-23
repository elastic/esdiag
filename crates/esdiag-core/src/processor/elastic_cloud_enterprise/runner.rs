// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! `metrics-ece.runner-esdiag`: one document per ECE runner.

use super::{
    DocumentExporter, EceMetadata, ProcessorSummary,
    bundle::{EceLookups, RUNNER_STREAM, send},
    resources::{BuildInfo, Runner, RunnerHealthChecks},
};
use crate::exporter::Exporter;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub struct Runners<'a>(pub &'a [Runner]);

#[derive(Serialize)]
struct IdRef {
    id: String,
}

#[derive(Serialize)]
struct BuildFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_hash: Option<String>,
}

impl From<&BuildInfo> for BuildFields {
    fn from(info: &BuildInfo) -> Self {
        Self {
            version: info.version.clone(),
            commit_hash: info.commit_hash.clone(),
        }
    }
}

#[derive(Serialize)]
struct RunnerIdentity {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    build: Option<BuildFields>,
}

#[derive(Serialize)]
struct RunnerEceEnvelope {
    platform: IdRef,
    region: IdRef,
    zone: IdRef,
    runner: RunnerIdentity,
}

#[derive(Serialize)]
struct RunnerDetails {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    roles: Vec<String>,
    role_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    containers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    container_sets: Vec<String>,
    container_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    features: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    tags: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct HealthChecksFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    is_docker_healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_connected_to_zk: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_containers: Option<bool>,
}

impl From<&RunnerHealthChecks> for HealthChecksFields {
    fn from(hc: &RunnerHealthChecks) -> Self {
        Self {
            is_docker_healthy: hc.is_docker_healthy,
            is_connected_to_zk: hc.is_connected_to_zk,
            has_containers: hc.has_containers,
        }
    }
}

#[derive(Serialize)]
struct RunnerStatusFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    healthy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    health_checks: Option<HealthChecksFields>,
}

#[derive(Serialize)]
struct RunnerDoc {
    ece: RunnerEceEnvelope,
    runner: RunnerDetails,
    status: RunnerStatusFields,
}

fn runner_doc(runner: &Runner, lookups: &EceLookups) -> RunnerDoc {
    let id = runner
        .runner_id
        .clone()
        .or_else(|| runner.host_ip.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let zone = runner.zone.clone().unwrap_or_else(|| "unknown".to_string());
    let roles: Vec<String> = runner.roles.iter().filter_map(|r| r.role_name.clone()).collect();
    let containers: Vec<String> = runner
        .containers
        .iter()
        .filter_map(|c| c.container_name.clone())
        .collect();
    let container_sets: Vec<String> = runner
        .containers
        .iter()
        .filter_map(|c| c.container_set_name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let features: Vec<String> = runner
        .features
        .iter()
        .filter(|&(_, enabled)| *enabled)
        .map(|(k, _)| k.clone())
        .collect();

    RunnerDoc {
        ece: RunnerEceEnvelope {
            platform: IdRef {
                id: lookups.platform_id.clone(),
            },
            region: IdRef {
                id: lookups.region_for_zone(&zone).to_string(),
            },
            zone: IdRef { id: zone },
            runner: RunnerIdentity {
                id,
                name: runner.runner_name.clone(),
                host_ip: runner.host_ip.clone(),
                public_hostname: runner.public_hostname.clone(),
                build: runner.build_info.as_ref().map(BuildFields::from),
            },
        },
        runner: RunnerDetails {
            role_count: roles.len(),
            roles,
            container_count: containers.len(),
            containers,
            container_sets,
            features,
            tags: runner.tags.clone(),
        },
        status: RunnerStatusFields {
            connected: runner.connected,
            healthy: runner.healthy,
            health_checks: runner.health_checks.as_ref().map(HealthChecksFields::from),
        },
    }
}

impl DocumentExporter<EceLookups, EceMetadata> for Runners<'_> {
    async fn documents_export(
        self,
        exporter: &Exporter,
        lookups: &EceLookups,
        metadata: &EceMetadata,
    ) -> ProcessorSummary {
        let docs: Vec<Value> = self
            .0
            .iter()
            .map(|r| metadata.document(RUNNER_STREAM, runner_doc(r, lookups)))
            .collect();
        send(exporter, RUNNER_STREAM, docs).await
    }
}
