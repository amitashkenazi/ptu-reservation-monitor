//! Dated, offline term-price estimates using recorded reservation allocations.
//!
//! Pricing files contain `schemaVersion: 1`, `currency`, `hours`, and `rateCards`.
//! Every published card ID is required; each card contains numeric `hourly`,
//! `monthly`, and `yearly` prices (the latter two are full-term commitments).
//! Unknown fields/cards are rejected. No conversion or online refresh is done.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::{CoverageState, Deployment, Snapshot};

pub const MONTHLY_HOURS: f64 = 730.0;
pub const YEARLY_HOURS: f64 = 8760.0;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TermRates {
    pub hourly: f64,
    pub monthly: f64,
    pub yearly: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceSource {
    pub url: String,
    pub verified_on: String,
    pub currency: String,
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetailRateCard {
    pub id: String,
    pub label: String,
    pub sku: String,
    pub regions: Vec<String>,
    pub hourly: f64,
    pub monthly: f64,
    pub yearly: f64,
}

impl RetailRateCard {
    fn rates(&self) -> TermRates {
        TermRates {
            hourly: self.hourly,
            monthly: self.monthly,
            yearly: self.yearly,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedPrices {
    source: PriceSource,
    rate_cards: Vec<RetailRateCard>,
}

fn published_prices() -> &'static PublishedPrices {
    static PRICES: OnceLock<PublishedPrices> = OnceLock::new();
    PRICES.get_or_init(|| {
        serde_json::from_str(include_str!("../../../shared/retail-prices.json"))
            .expect("embedded retail price JSON must be valid")
    })
}

pub fn source() -> &'static PriceSource {
    &published_prices().source
}

pub fn rate_cards() -> &'static [RetailRateCard] {
    &published_prices().rate_cards
}

pub fn retail_card_for(sku: &str, region: &str) -> Option<&'static RetailRateCard> {
    fn normalize(value: &str) -> String {
        value
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|ch| ch.to_ascii_lowercase())
            .collect()
    }
    let region = normalize(region);
    rate_cards().iter().find(|card| {
        card.sku == sku
            && card
                .regions
                .iter()
                .any(|candidate| normalize(candidate) == region)
    })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pricing {
    pub schema_version: u32,
    pub currency: String,
    pub hours: f64,
    pub rate_cards: BTreeMap<String, TermRates>,
}

impl Pricing {
    pub fn published() -> Result<Self, String> {
        let pricing = Self {
            schema_version: 1,
            currency: source().currency.clone(),
            hours: MONTHLY_HOURS,
            rate_cards: rate_cards()
                .iter()
                .map(|card| (card.id.clone(), card.rates()))
                .collect(),
        };
        pricing.validate()?;
        Ok(pricing)
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let mut pricing: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        pricing.currency = pricing.currency.trim().to_ascii_uppercase();
        pricing.validate()?;
        Ok(pricing)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("Unsupported pricing schemaVersion; expected 1.".into());
        }
        let currency = self.currency.trim().to_ascii_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err("Enter a three-letter currency code, such as USD or EUR.".into());
        }
        if !self.hours.is_finite() || self.hours <= 0.0 || self.hours > 8784.0 {
            return Err(
                "Enter modeled hours greater than 0 and at most 8,784 (one leap year).".into(),
            );
        }
        if let Some(id) = self
            .rate_cards
            .keys()
            .find(|id| !rate_cards().iter().any(|card| card.id == **id))
        {
            return Err(format!("Unknown PTU rate card: {id}."));
        }
        for card in rate_cards() {
            let Some(rate) = self.rate_cards.get(&card.id) else {
                return Err(format!("Missing PTU rate card: {}.", card.id));
            };
            if [rate.hourly, rate.monthly, rate.yearly]
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0 || *value > 1_000_000.0)
            {
                return Err(format!(
                    "Enter hourly, one-month and one-year PTU prices between 0 and 1,000,000 for {}.",
                    card.label
                ));
            }
        }
        if currency != source().currency
            && rate_cards()
                .iter()
                .any(|card| self.rate_cards[&card.id] == card.rates())
        {
            return Err("Published prices are USD. For another currency, replace every rate card with your own prices; no exchange-rate conversion is performed.".into());
        }
        Ok(())
    }

    pub fn is_edited(&self) -> bool {
        self.currency.trim().to_ascii_uppercase() != source().currency
            || rate_cards()
                .iter()
                .any(|card| self.rate_cards.get(&card.id) != Some(&card.rates()))
            || self.rate_cards.len() != rate_cards().len()
    }

    pub fn estimate(&self, snapshot: &Snapshot) -> Result<Estimate, String> {
        self.validate()?;
        let deployments: Vec<_> = snapshot
            .deployments
            .iter()
            .map(|deployment| self.estimate_deployment(snapshot, deployment))
            .collect();
        let mut totals = EstimateTotals::default();
        for deployment in &deployments {
            totals.known_ptu += deployment.totals.known_ptu;
            totals.covered_ptu += deployment.totals.covered_ptu;
            totals.uncovered_ptu += deployment.totals.uncovered_ptu;
            totals.unknown_ptu += deployment.totals.unknown_ptu;
            totals.missing_price_ptu += deployment.totals.missing_price_ptu;
            totals.unpriced_covered_ptu += deployment.totals.unpriced_covered_ptu;
            totals.baseline_cost += deployment.totals.baseline_cost;
            totals.current_cost += deployment.totals.current_cost;
            totals.monthly_savings += deployment.totals.monthly_savings;
            totals.yearly_savings += deployment.totals.yearly_savings;
            totals.monthly_commitment += deployment.totals.monthly_commitment;
            totals.yearly_commitment += deployment.totals.yearly_commitment;
        }
        totals.finish();
        Ok(Estimate {
            totals,
            deployments,
        })
    }

    fn estimate_deployment(
        &self,
        snapshot: &Snapshot,
        deployment: &Deployment,
    ) -> DeploymentEstimate {
        let mut estimate = DeploymentEstimate {
            deployment_id: deployment.id.clone(),
            rate_card_id: None,
            totals: EstimateTotals::default(),
        };
        let totals = &mut estimate.totals;
        let deployed = f64::from(deployment.capacity.unwrap_or(0));
        let coverage = snapshot
            .coverage
            .deployments
            .iter()
            .find(|coverage| coverage.deployment_id == deployment.id);
        let Some(coverage) = coverage.filter(|coverage| {
            !matches!(
                coverage.state,
                CoverageState::Unknown | CoverageState::NotEligible
            )
        }) else {
            totals.unknown_ptu = deployed;
            return estimate;
        };
        let card = retail_card_for(&deployment.sku, &deployment.region);
        if !supported_model(deployment.model.as_deref().unwrap_or("")) || card.is_none() {
            totals.missing_price_ptu = deployed;
            return estimate;
        }
        let card = card.expect("matched price card");
        estimate.rate_card_id = Some(card.id.clone());
        let rate = &self.rate_cards[&card.id];
        let covered = deployed.min(f64::from(coverage.covered));
        let uncovered = deployed - covered;
        let mut priced_covered = 0.0;
        for allocation in snapshot
            .coverage
            .allocations
            .iter()
            .filter(|allocation| allocation.deployment_id == deployment.id)
        {
            let term = snapshot
                .reservations
                .iter()
                .find(|reservation| reservation.id == allocation.reservation_id)
                .and_then(|reservation| reservation.term.as_deref());
            let hourly = match term.map(|term| term.trim().to_ascii_lowercase()).as_deref() {
                Some("p1m" | "1 month" | "monthly") => Some(rate.monthly / MONTHLY_HOURS),
                Some("p1y" | "1 year" | "yearly" | "annual") => Some(rate.yearly / YEARLY_HOURS),
                _ => None,
            };
            let allocated = f64::from(allocation.quantity)
                .min(covered - priced_covered)
                .max(0.0);
            if let Some(hourly) = hourly {
                totals.current_cost += allocated * hourly * self.hours;
                priced_covered += allocated;
            }
        }
        totals.unpriced_covered_ptu = covered - priced_covered;
        totals.covered_ptu = priced_covered;
        totals.uncovered_ptu = uncovered;
        totals.known_ptu = priced_covered + uncovered;
        totals.baseline_cost = totals.known_ptu * rate.hourly * self.hours;
        totals.current_cost += uncovered * rate.hourly * self.hours;
        totals.monthly_savings =
            uncovered * (rate.hourly - rate.monthly / MONTHLY_HOURS).max(0.0) * self.hours;
        totals.yearly_savings =
            uncovered * (rate.hourly - rate.yearly / YEARLY_HOURS).max(0.0) * self.hours;
        totals.monthly_commitment = uncovered * rate.monthly;
        totals.yearly_commitment = uncovered * rate.yearly;
        totals.finish();
        estimate
    }
}

fn supported_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    if model.starts_with("gpt-") {
        return true;
    }
    let bytes = model.as_bytes();
    bytes.first() == Some(&b'o')
        && bytes
            .get(1)
            .is_some_and(|byte| (b'1'..=b'9').contains(byte))
        && (bytes.len() == 2 || bytes.get(2) == Some(&b'-'))
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EstimateTotals {
    pub known_ptu: f64,
    pub covered_ptu: f64,
    pub uncovered_ptu: f64,
    pub unknown_ptu: f64,
    pub missing_price_ptu: f64,
    pub unpriced_covered_ptu: f64,
    pub baseline_cost: f64,
    pub current_cost: f64,
    pub existing_savings: f64,
    pub potential_savings: f64,
    pub optimized_cost: f64,
    pub monthly_savings: f64,
    pub yearly_savings: f64,
    pub monthly_commitment: f64,
    pub yearly_commitment: f64,
}

impl EstimateTotals {
    fn finish(&mut self) {
        self.existing_savings = self.baseline_cost - self.current_cost;
        self.potential_savings = self.yearly_savings;
        self.optimized_cost = self.current_cost - self.yearly_savings;
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentEstimate {
    pub deployment_id: String,
    pub rate_card_id: Option<String>,
    #[serde(flatten)]
    pub totals: EstimateTotals,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    #[serde(flatten)]
    pub totals: EstimateTotals,
    pub deployments: Vec<DeploymentEstimate>,
}

impl Deref for Estimate {
    type Target = EstimateTotals;

    fn deref(&self) -> &Self::Target {
        &self.totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn fixture_snapshot(fixture: &Value) -> Snapshot {
        let mut deployments = Vec::new();
        let mut coverage = Vec::new();
        let mut reservations = Vec::new();
        let mut allocations = Vec::new();
        for deployment in fixture["deployments"].as_array().unwrap() {
            let id = deployment["id"].as_str().unwrap();
            deployments.push(json!({
                "id": id, "name": id, "accountId": "account", "accountName": "account",
                "scope": {"subscriptionId": "sub"}, "region": deployment["region"],
                "sku": deployment["sku"], "model": deployment["model"],
                "capacity": deployment["deployedPtu"], "provisioningState": "Succeeded"
            }));
            coverage.push(json!({
                "deploymentId": id, "state": deployment["coverageStatus"],
                "required": deployment["deployedPtu"], "covered": deployment["coveredPtu"]
            }));
            for (index, allocation) in deployment["reservationAllocations"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
            {
                let reservation_id = format!("{id}-{index}");
                reservations.push(json!({
                    "id": reservation_id, "orderId": "order", "name": reservation_id,
                    "reservedResourceType": "OpenAIPTU", "appliedScopeType": "shared",
                    "sku": deployment["sku"], "term": allocation["term"]
                }));
                allocations.push(json!({
                    "reservationId": reservation_id, "deploymentId": id,
                    "quantity": allocation["allocatedPtu"]
                }));
            }
        }
        serde_json::from_value(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "collectedAt": "2026-10-19T00:00:00Z", "tenantId": "tenant",
            "subscriptions": [], "deployments": deployments, "reservations": reservations,
            "coverage": {
                "allocations": allocations, "deployments": coverage,
                "reservations": [], "evidence": [], "totalRequired": 0,
                "totalCovered": 0, "totalUncovered": 0, "unknownDeployments": 0
            }
        }))
        .unwrap()
    }

    #[test]
    fn shared_web_parity_fixtures() {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("../../../shared/pricing-fixtures.json")).unwrap();
        for fixture in fixtures {
            let mut pricing = Pricing::published().unwrap();
            pricing.hours = fixture["hours"].as_f64().unwrap();
            for (id, rates) in fixture["rateOverrides"].as_object().unwrap() {
                pricing
                    .rate_cards
                    .insert(id.clone(), serde_json::from_value(rates.clone()).unwrap());
            }
            let estimate = pricing.estimate(&fixture_snapshot(&fixture)).unwrap();
            let actual = serde_json::to_value(&estimate).unwrap();
            for (key, expected) in fixture["expected"].as_object().unwrap() {
                let expected = expected.as_f64().unwrap();
                let actual = actual[key].as_f64().unwrap();
                assert!(
                    (actual - expected).abs() <= 1e-8,
                    "{}: {key}: expected {expected}, got {actual}",
                    fixture["name"]
                );
            }
            for (key, total) in serde_json::to_value(&estimate.totals)
                .unwrap()
                .as_object()
                .unwrap()
            {
                let sum: f64 = actual["deployments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|deployment| deployment[key].as_f64().unwrap())
                    .sum();
                assert!((sum - total.as_f64().unwrap()).abs() < 1e-8, "{key}");
            }
        }
    }

    #[test]
    fn pricing_file_is_strict_versioned_and_complete() {
        let pricing = Pricing::published().unwrap();
        let value = serde_json::to_value(&pricing).unwrap();
        assert!(!pricing.is_edited());
        assert_eq!(source().verified_on, "2026-10-19");
        assert_eq!(rate_cards().len(), 9);
        for field in ["schemaVersion", "currency", "hours", "rateCards"] {
            let mut invalid = value.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(Pricing::from_json(&invalid.to_string()).is_err(), "{field}");
        }
        for invalid in [
            json!({"schemaVersion": 2}),
            json!({"currency": "US1"}),
            json!({"currency": "EUR"}),
            json!({"hours": 0}),
            json!({"hours": -1}),
            json!({"hours": 8785}),
            json!({"hours": "730"}),
            json!({"hours": null}),
            json!({"extra": 1}),
        ] {
            let mut input = value.clone();
            input
                .as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(Pricing::from_json(&input.to_string()).is_err(), "{invalid}");
        }
        for invalid in [
            json!({"hourly": 1, "monthly": 1}),
            json!({"hourly": -1, "monthly": 1, "yearly": 1}),
            json!({"hourly": 1, "monthly": 1, "yearly": 1000001}),
            json!({"hourly": 1, "monthly": 1, "yearly": 1, "extra": 1}),
            json!({"hourly": "1", "monthly": 1, "yearly": 1}),
        ] {
            let mut input = value.clone();
            input["rateCards"]["global"] = invalid.clone();
            assert!(Pricing::from_json(&input.to_string()).is_err(), "{invalid}");
        }
        let mut missing = value.clone();
        missing["rateCards"]
            .as_object_mut()
            .unwrap()
            .remove("global");
        assert!(Pricing::from_json(&missing.to_string()).is_err());
        let mut unknown = value.clone();
        unknown["rateCards"]["other"] = unknown["rateCards"]["global"].clone();
        assert!(Pricing::from_json(&unknown.to_string()).is_err());
        let mut normalized = value;
        normalized["currency"] = json!(" usd ");
        normalized["hours"] = json!(0.25);
        let parsed = Pricing::from_json(&normalized.to_string()).unwrap();
        assert_eq!(parsed.currency, "USD");
        assert_eq!(parsed.hours, 0.25);
    }

    #[test]
    fn validates_in_memory_inputs_and_non_usd_rate_replacement() {
        let mut pricing = Pricing::published().unwrap();
        for hours in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            pricing.hours = hours;
            assert!(pricing.validate().is_err());
        }
        pricing.hours = 8784.0;
        for rate in [f64::NAN, f64::INFINITY, -1.0, 1_000_001.0] {
            pricing.rate_cards.get_mut("global").unwrap().hourly = rate;
            assert!(pricing.validate().is_err());
        }
        pricing.currency = "EUR".into();
        for rate in pricing.rate_cards.values_mut() {
            *rate = TermRates {
                hourly: 0.0,
                monthly: 0.0,
                yearly: 0.0,
            };
        }
        assert!(pricing.validate().is_ok());
        assert!(pricing.is_edited());
    }

    #[test]
    fn noneligible_or_missing_coverage_is_unknown_and_orphan_terms_are_unpriced() {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("../../../shared/pricing-fixtures.json")).unwrap();
        let pricing = Pricing::published().unwrap();
        let mut snapshot = fixture_snapshot(&fixtures[0]);
        snapshot.coverage.deployments[0].state = CoverageState::NotEligible;
        assert_eq!(pricing.estimate(&snapshot).unwrap().unknown_ptu, 100.0);
        snapshot.coverage.deployments.clear();
        assert_eq!(pricing.estimate(&snapshot).unwrap().unknown_ptu, 100.0);
        snapshot = fixture_snapshot(&fixtures[0]);
        snapshot.reservations.clear();
        let estimate = pricing.estimate(&snapshot).unwrap();
        assert_eq!(estimate.unpriced_covered_ptu, 60.0);
        assert_eq!(estimate.uncovered_ptu, 40.0);
    }

    #[test]
    fn published_cards_match_arm_regions_and_models_match_web_boundaries() {
        for card in rate_cards() {
            for region in &card.regions {
                assert_eq!(retail_card_for(&card.sku, region).unwrap().id, card.id);
            }
        }
        assert!(retail_card_for("provisionedmanaged", "eastus").is_none());
        for model in ["gpt-", "GPT-4o", "o1", "O9-mini"] {
            assert!(supported_model(model), "{model}");
        }
        for model in ["", "gpt", "o0", "o10", "o1mini", " gpt-4o", "deepseek-r1"] {
            assert!(!supported_model(model), "{model}");
        }
    }
}
