// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

use super::super::diagnostic::{DataStreamName, DiagnosticMetadata};
use crate::data::Platform;
use serde::Serialize;
use serde_json::{Value, json};

/// Envelope carried by every ECE platform document. Platform documents have no
/// `diagnostic.application` (ADR-0001).
#[derive(Clone, Serialize)]
pub struct EceMetadata {
    pub diagnostic: DiagnosticMetadata,
    pub platform: Platform,
}

impl EceMetadata {
    pub fn new(diagnostic: DiagnosticMetadata) -> Self {
        Self {
            diagnostic,
            platform: Platform::ECE,
        }
    }

    /// Wrap `body` in the standard ESDiag provenance envelope for `data_stream`.
    pub fn document(&self, data_stream: &str, body: impl Serialize) -> Value {
        let mut diagnostic = json!(self.diagnostic);
        diagnostic["platform"] = json!(self.platform);
        let mut doc = json!({
            "@timestamp": self.diagnostic.collection_date,
            "diagnostic": diagnostic,
            "data_stream": DataStreamName::from(data_stream),
        });
        if let (Value::Object(doc), Value::Object(body)) = (&mut doc, json!(body)) {
            doc.extend(body.into_iter().filter(|(_, value)| !value.is_null()));
        }
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_sets_ece_platform_without_application() {
        let metadata = EceMetadata::new(DiagnosticMetadata::new(
            1_769_940_000_000,
            "ece@2026-02-01~abcd".to_string(),
            "ece".to_string(),
            None,
            "uuid-1".to_string(),
        ));
        let doc = metadata.document(
            "metrics-ece.allocator.capacity-esdiag",
            json!({"memory_used_pct": 51.2, "omitted": null}),
        );
        assert_eq!(doc["diagnostic"]["platform"], "elastic-cloud-enterprise");
        assert!(doc["diagnostic"].get("application").is_none());
        assert_eq!(doc["diagnostic"]["id"], "ece@2026-02-01~abcd");
        assert_eq!(doc["@timestamp"], 1_769_940_000_000u64);
        assert_eq!(doc["data_stream"]["type"], "metrics");
        assert_eq!(doc["data_stream"]["dataset"], "ece.allocator.capacity");
        assert_eq!(doc["memory_used_pct"], 51.2);
        assert!(doc.get("omitted").is_none());
    }
}
