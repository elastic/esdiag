// Copyright Elasticsearch B.V. and/or licensed to Elasticsearch B.V. under one
// or more contributor license agreements. Licensed under the Elastic License 2.0;
// you may not use this file except in compliance with the Elastic License 2.0.

//! Configurable memory utilization thresholds for ECE over/under-consumption
//! classification.

use serde::Serialize;

pub const DEFAULT_MEMORY_OVER_PCT: f64 = 80.0;
pub const DEFAULT_MEMORY_UNDER_PCT: f64 = 20.0;
pub const ENV_MEMORY_OVER_PCT: &str = "ESDIAG_ECE_MEMORY_OVER_PCT";
pub const ENV_MEMORY_UNDER_PCT: &str = "ESDIAG_ECE_MEMORY_UNDER_PCT";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UtilizationThresholds {
    pub over_pct: f64,
    pub under_pct: f64,
}

impl Default for UtilizationThresholds {
    fn default() -> Self {
        Self {
            over_pct: DEFAULT_MEMORY_OVER_PCT,
            under_pct: DEFAULT_MEMORY_UNDER_PCT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UtilizationClassification {
    pub status: &'static str,
    pub over_consumed: bool,
    pub under_consumed: bool,
    pub over_threshold_pct: f64,
    pub under_threshold_pct: f64,
}

impl UtilizationThresholds {
    /// Resolve thresholds from `ESDIAG_ECE_MEMORY_OVER_PCT` and
    /// `ESDIAG_ECE_MEMORY_UNDER_PCT`, falling back to defaults (80% / 20%) if
    /// unset or invalid.
    pub fn from_env() -> Self {
        let over = std::env::var(ENV_MEMORY_OVER_PCT).ok();
        let under = std::env::var(ENV_MEMORY_UNDER_PCT).ok();
        Self::parse(over.as_deref(), under.as_deref())
    }

    pub fn parse(over_raw: Option<&str>, under_raw: Option<&str>) -> Self {
        let default = Self::default();
        let over = over_raw
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));
        let under = under_raw
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));

        if over_raw.is_some() && over.is_none() {
            tracing::warn!(
                "Invalid {ENV_MEMORY_OVER_PCT} value; falling back to default {:.1}%",
                default.over_pct
            );
        }
        if under_raw.is_some() && under.is_none() {
            tracing::warn!(
                "Invalid {ENV_MEMORY_UNDER_PCT} value; falling back to default {:.1}%",
                default.under_pct
            );
        }

        let over_pct = over.unwrap_or(default.over_pct);
        let under_pct = under.unwrap_or(default.under_pct);
        if under_pct >= over_pct {
            tracing::warn!(
                "ECE utilization thresholds invalid (under={under_pct:.1}% >= over={over_pct:.1}%); falling back to defaults"
            );
            return default;
        }
        Self { over_pct, under_pct }
    }

    pub fn classify(&self, memory_used_pct: Option<f64>) -> UtilizationClassification {
        let Some(memory_used_pct) = memory_used_pct else {
            return UtilizationClassification {
                status: "unknown",
                over_consumed: false,
                under_consumed: false,
                over_threshold_pct: self.over_pct,
                under_threshold_pct: self.under_pct,
            };
        };
        let over_consumed = memory_used_pct >= self.over_pct;
        let under_consumed = !over_consumed && memory_used_pct < self.under_pct;
        let status = if over_consumed {
            "over"
        } else if under_consumed {
            "under"
        } else {
            "normal"
        };
        UtilizationClassification {
            status,
            over_consumed,
            under_consumed,
            over_threshold_pct: self.over_pct,
            under_threshold_pct: self.under_pct,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_thresholds_classify_over_normal_under_and_unknown() {
        let t = UtilizationThresholds::default();
        assert_eq!(t.classify(Some(80.0)).status, "over");
        assert!(t.classify(Some(80.0)).over_consumed);
        assert!(!t.classify(Some(80.0)).under_consumed);

        assert_eq!(t.classify(Some(50.0)).status, "normal");
        assert!(!t.classify(Some(50.0)).over_consumed);
        assert!(!t.classify(Some(50.0)).under_consumed);

        assert_eq!(t.classify(Some(19.99)).status, "under");
        assert!(t.classify(Some(19.99)).under_consumed);
        assert!(!t.classify(Some(19.99)).over_consumed);

        assert_eq!(t.classify(Some(20.0)).status, "normal");

        let unknown = t.classify(None);
        assert_eq!(unknown.status, "unknown");
        assert!(!unknown.over_consumed);
        assert!(!unknown.under_consumed);
        assert_eq!(unknown.over_threshold_pct, 80.0);
        assert_eq!(unknown.under_threshold_pct, 20.0);
    }

    #[test]
    fn parse_accepts_valid_overrides_and_rejects_inverted_values() {
        let custom = UtilizationThresholds::parse(Some("75"), Some("25"));
        assert_eq!(custom.over_pct, 75.0);
        assert_eq!(custom.under_pct, 25.0);

        let inverted = UtilizationThresholds::parse(Some("30"), Some("40"));
        assert_eq!(inverted, UtilizationThresholds::default());

        let invalid = UtilizationThresholds::parse(Some("150"), Some("abc"));
        assert_eq!(invalid, UtilizationThresholds::default());
    }
}
