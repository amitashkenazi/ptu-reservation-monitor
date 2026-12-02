use jiff::Timestamp;
use serde::{Deserialize, Serialize};

pub const USAGE_METRIC: &str = "AzureOpenAIProvisionedManagedUtilizationV2";
pub const USAGE_ESTIMATE_NOTE: &str = "Consumed PTUs are estimates: utilization multiplied by capacity at collection time, not historical capacity or billed usage. Resizing during the period can make these estimates inaccurate.";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageAnalysis {
    pub start: Timestamp,
    pub end: Timestamp,
    pub interval: String,
    pub metric: String,
    pub deployments: Vec<DeploymentUsage>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UsageStatus {
    Available,
    Partial,
    NoData,
    Forbidden,
    Unsupported,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageSample {
    pub timestamp: Timestamp,
    pub average_percent: Option<f64>,
    pub peak_percent: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentUsage {
    pub deployment_id: String,
    pub status: UsageStatus,
    pub capacity: Option<u32>,
    pub average_percent: Option<f64>,
    pub peak_percent: Option<f64>,
    pub samples: Vec<UsageSample>,
    pub warnings: Vec<String>,
}

impl DeploymentUsage {
    pub fn estimate_ptu(&self, percent: Option<f64>) -> Option<f64> {
        let capacity = self.capacity.filter(|capacity| *capacity > 0)?;
        percent
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value / 100.0 * f64::from(capacity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{collection_status, Snapshot};

    #[test]
    fn usage_survives_normalization_without_affecting_coverage_and_old_snapshots_load() {
        let mut snapshot = Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
        let legacy = serde_json::to_value(&snapshot).unwrap();
        assert!(legacy.get("usage").is_none());
        assert!(serde_json::from_value::<Snapshot>(legacy)
            .unwrap()
            .usage
            .is_none());
        snapshot.usage = Some(UsageAnalysis {
            start: snapshot.collected_at - jiff::SignedDuration::from_hours((7) * 24),
            end: snapshot.collected_at,
            interval: "PT1H".into(),
            metric: USAGE_METRIC.into(),
            deployments: vec![DeploymentUsage {
                deployment_id: "deployment".into(),
                status: UsageStatus::Forbidden,
                capacity: Some(50),
                average_percent: Some(0.0),
                peak_percent: Some(120.0),
                samples: vec![],
                warnings: vec!["Metrics read access denied.".into()],
            }],
        });
        snapshot.discard_raw_payloads();
        let result: Snapshot =
            serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(result, snapshot);
        assert_eq!(collection_status(&result), "completed");
        assert!(!result.coverage_review().qualified);
        let mut usage = result.usage.unwrap().deployments.remove(0);
        assert_eq!(usage.estimate_ptu(usage.average_percent), Some(0.0));
        assert_eq!(usage.estimate_ptu(usage.peak_percent), Some(60.0));
        assert_eq!(usage.estimate_ptu(None), None);
        assert_eq!(usage.estimate_ptu(Some(-1.0)), None);
        usage.capacity = None;
        assert_eq!(usage.estimate_ptu(Some(50.0)), None);
        usage.capacity = Some(0);
        assert_eq!(usage.estimate_ptu(Some(50.0)), None);
    }
}
