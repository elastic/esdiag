// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! Allocator hardware (`metrics-ece.allocator.hardware-esdiag`), capacity,
//! consumption, pressure/imbalance, and over/under-utilization flags
//! (`metrics-ece.allocator.capacity-esdiag`).

/// Allocator hardware and capacity/consumption documents
mod allocator;
/// Bundle discovery, source table, typestate lifecycle, and lookups
mod bundle;
/// Live ECE Admin API v1 bundle collector
pub(crate) mod collector;
/// Instance placement documents
mod instance;
/// ECE document envelope
mod metadata;
/// Platform/region summary documents
mod platform;
/// Allowlisted ECE Admin API v1 serde structs
mod resources;
/// Runner inventory documents
mod runner;
/// Configurable memory utilization thresholds
mod thresholds;

use super::{
    DiagnosticProcessor, DocumentExporter, ProcessorSummary,
    api::ProcessSelection,
    diagnostic::{DiagnosticManifest, DiagnosticReport, DiagnosticReportBuilder},
};
use crate::{exporter::Exporter, receiver::Receiver};
use bundle::EceBundle;
use eyre::Result;
use metadata::EceMetadata;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::mpsc;

pub use bundle::PROCESSING_KEYS;
pub use collector::EceCollector;

#[derive(Serialize)]
pub struct ElasticCloudEnterpriseDiagnostic {
    #[serde(skip)]
    exporter: Arc<Exporter>,
    #[serde(skip)]
    receiver: Arc<Receiver>,
    #[serde(skip)]
    selected_sources: Option<HashSet<String>>,
    #[serde(flatten)]
    metadata: EceMetadata,
}

impl ElasticCloudEnterpriseDiagnostic {
    /// Returns `true` when `receiver` holds at least one recognized ECE Admin
    /// API v1 platform snapshot file. Used by `Diagnostic::try_new` so empty or
    /// unrecognized ECE bundles stay on the unsupported-bundle skip path.
    pub async fn has_supported_sources(receiver: &Arc<Receiver>) -> bool {
        EceBundle::discover(receiver.clone())
            .await
            .is_ok_and(|bundle| bundle.has_supported_sources())
    }
}

impl DiagnosticProcessor for ElasticCloudEnterpriseDiagnostic {
    async fn try_new(
        receiver: Arc<Receiver>,
        exporter: Arc<Exporter>,
        manifest: DiagnosticManifest,
        process_selection: Option<ProcessSelection>,
    ) -> Result<(Box<Self>, DiagnosticReport)> {
        let report = DiagnosticReportBuilder::try_from(manifest)?
            .receiver(receiver.to_string())
            .build()?;
        let metadata = EceMetadata::new(report.diagnostic.metadata.clone());
        let selected_sources = process_selection.map(|selection| selection.selected.into_iter().collect());

        Ok((
            Box::new(Self {
                exporter,
                receiver,
                selected_sources,
                metadata,
            }),
            report,
        ))
    }

    async fn process(self, summary_tx: mpsc::Sender<ProcessorSummary>) -> Result<()> {
        let bundle = EceBundle::discover(self.receiver.clone()).await?;
        let indexed = bundle.index().await?;
        indexed
            .export(
                &self.exporter,
                &self.metadata,
                self.selected_sources.as_ref(),
                &summary_tx,
            )
            .await
    }

    fn id(&self) -> &str {
        &self.metadata.diagnostic.id
    }

    fn origin(&self) -> (String, String, String) {
        ("ece".to_string(), "".to_string(), "platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        data::Uri,
        processor::{Identifiers, Processor, api::ApiResolver},
    };
    use std::path::Path;

    fn fixture_path(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/archives")
            .join(name)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn process_selection_filters_exported_ece_streams() {
        let receiver = Arc::new(Receiver::try_from(Uri::Directory(fixture_path("ece-diagnostics-synthetic"))).unwrap());
        let output = tempfile::tempdir().unwrap();
        let exporter = Arc::new(Exporter::try_from(Uri::Directory(output.path().to_path_buf())).unwrap());
        let selection = ApiResolver::process_selection(
            "elastic-cloud-enterprise",
            "standard",
            &["ece_allocator_capacity".to_string()],
        )
        .expect("ece process selection");

        let processor = Processor::try_new(receiver, exporter, Identifiers::default(), Some(selection))
            .await
            .expect("ready processor");
        let processing = processor.start().await.map_err(|f| f.state.error).unwrap();
        let completed = processing.process().await.map_err(|f| f.state.error).unwrap();

        assert_eq!(completed.state.report.diagnostic.docs.created, 3);
        assert!(
            output
                .path()
                .join("metrics-ece.allocator.capacity-esdiag.ndjson")
                .exists()
        );
        assert!(
            !output
                .path()
                .join("metrics-ece.allocator.hardware-esdiag.ndjson")
                .exists()
        );
        assert!(!output.path().join("metrics-ece.runner-esdiag.ndjson").exists());
    }
}
