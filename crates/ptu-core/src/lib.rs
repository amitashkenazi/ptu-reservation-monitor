use std::collections::{BTreeMap, BTreeSet, VecDeque};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub mod pricing;
pub mod usage;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct ResourceScope {
    pub subscription_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
}

impl ResourceScope {
    pub fn subscription(subscription_id: impl Into<String>) -> Self {
        Self {
            subscription_id: subscription_id.into(),
            resource_group: None,
            resource_id: None,
        }
    }

    pub fn specificity(&self) -> u8 {
        if self.resource_id.is_some() {
            3
        } else if self.resource_group.is_some() {
            2
        } else {
            1
        }
    }

    pub fn covers(&self, other: &ResourceScope) -> bool {
        if !self
            .subscription_id
            .eq_ignore_ascii_case(&other.subscription_id)
        {
            return false;
        }
        if let Some(resource_id) = &self.resource_id {
            return other
                .resource_id
                .as_ref()
                .is_some_and(|id| id.eq_ignore_ascii_case(resource_id));
        }
        if let Some(resource_group) = &self.resource_group {
            return other
                .resource_group
                .as_ref()
                .is_some_and(|group| group.eq_ignore_ascii_case(resource_group));
        }
        true
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Deployment {
    pub id: String,
    pub name: String,
    pub account_id: String,
    pub account_name: String,
    pub scope: ResourceScope,
    pub region: String,
    pub sku: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_date_warning: Option<String>,
    #[serde(default)]
    pub provisioning_state: String,
    #[serde(default)]
    pub raw: Value,
}

impl Deployment {
    pub fn is_succeeded(&self) -> bool {
        self.provisioning_state.eq_ignore_ascii_case("succeeded")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AppliedScopeType {
    Shared,
    Single,
    ManagementGroup,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Reservation {
    pub id: String,
    pub order_id: String,
    pub name: String,
    pub reserved_resource_type: String,
    pub applied_scope_type: AppliedScopeType,
    #[serde(default)]
    pub applied_scopes: Vec<ResourceScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub sku: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benefit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u32>,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    #[serde(default)]
    pub raw: Value,
}

impl Reservation {
    pub fn is_available(&self, now: Timestamp) -> bool {
        matches!(
            self.status.to_ascii_lowercase().as_str(),
            "succeeded" | "active" | "fulfilled"
        ) && self.expires_at.is_none_or(|expiry| expiry > now)
    }

    pub fn scope_specificity(&self) -> u8 {
        match self.applied_scope_type {
            AppliedScopeType::Shared => 0,
            _ => self
                .applied_scopes
                .iter()
                .map(ResourceScope::specificity)
                .max()
                .unwrap_or(0),
        }
    }

    pub fn covers(&self, deployment: &Deployment) -> bool {
        match self.applied_scope_type {
            AppliedScopeType::Shared => true,
            AppliedScopeType::Single | AppliedScopeType::ManagementGroup => self
                .applied_scopes
                .iter()
                .any(|scope| scope.covers(&deployment.scope)),
            AppliedScopeType::Unknown => false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    pub reservation_id: String,
    pub deployment_id: String,
    pub quantity: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CoverageState {
    Covered,
    Partial,
    Uncovered,
    Unknown,
    NotEligible,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoverageEvidence {
    pub subject_id: String,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentCoverage {
    pub deployment_id: String,
    pub state: CoverageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<u32>,
    pub covered: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncovered: Option<u32>,
    #[serde(default)]
    pub evidence: Vec<CoverageEvidence>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReservationBalance {
    pub reservation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u32>,
    pub allocated: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoverageReport {
    pub allocations: Vec<Allocation>,
    pub deployments: Vec<DeploymentCoverage>,
    pub reservations: Vec<ReservationBalance>,
    pub evidence: Vec<CoverageEvidence>,
    pub total_required: u32,
    pub total_covered: u32,
    pub total_uncovered: u32,
    pub unknown_deployments: u32,
}

pub fn calculate_coverage(
    deployments: &[Deployment],
    reservations: &[Reservation],
    now: Timestamp,
) -> CoverageReport {
    let mut deployment_order: Vec<_> = deployments.iter().collect();
    deployment_order.sort_by(|a, b| a.id.cmp(&b.id));
    deployment_order.dedup_by(|a, b| a.id == b.id);

    let mut reservation_order: Vec<_> = reservations
        .iter()
        .filter(|reservation| reservation.is_available(now))
        .collect();
    reservation_order.sort_by(|a, b| {
        a.expires_at
            .cmp(&b.expires_at)
            .then_with(|| b.scope_specificity().cmp(&a.scope_specificity()))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut reservation_ids = BTreeSet::new();
    reservation_order.retain(|reservation| reservation_ids.insert(reservation.id.as_str()));

    let mut remaining: BTreeMap<&str, Option<u32>> = reservation_order
        .iter()
        .map(|reservation| (reservation.id.as_str(), reservation.quantity))
        .collect();
    let allocations = maximum_allocations(&deployment_order, &reservation_order);
    let mut covered_by_deployment = BTreeMap::<&str, u32>::new();
    for allocation in &allocations {
        *covered_by_deployment
            .entry(&allocation.deployment_id)
            .or_default() += allocation.quantity;
        let available = remaining
            .get_mut(allocation.reservation_id.as_str())
            .and_then(Option::as_mut)
            .expect("allocated reservations have known balances");
        *available -= allocation.quantity;
    }
    let mut deployment_coverage = Vec::new();
    let mut report_evidence = Vec::new();

    for deployment in deployment_order {
        let mut evidence = Vec::new();
        if !deployment.is_succeeded() {
            evidence.push(make_evidence(
                &deployment.id,
                "deployment-not-succeeded",
                "Only succeeded deployments are eligible for coverage.",
            ));
            deployment_coverage.push(DeploymentCoverage {
                deployment_id: deployment.id.clone(),
                state: CoverageState::NotEligible,
                required: deployment.capacity,
                covered: 0,
                uncovered: deployment.capacity,
                evidence,
            });
            continue;
        }
        let Some(required) = deployment.capacity else {
            evidence.push(make_evidence(
                &deployment.id,
                "deployment-metadata-unknown",
                "Capacity metadata is missing, so coverage cannot be determined.",
            ));
            report_evidence.extend(evidence.clone());
            deployment_coverage.push(DeploymentCoverage {
                deployment_id: deployment.id.clone(),
                state: CoverageState::Unknown,
                required: deployment.capacity,
                covered: 0,
                uncovered: None,
                evidence,
            });
            continue;
        };
        if !deployment_metadata_known(deployment) {
            evidence.push(make_evidence(
                &deployment.id,
                "deployment-metadata-unknown",
                "Region or SKU metadata is missing, so coverage cannot be determined.",
            ));
            report_evidence.extend(evidence.clone());
            deployment_coverage.push(DeploymentCoverage {
                deployment_id: deployment.id.clone(),
                state: CoverageState::Unknown,
                required: Some(required),
                covered: 0,
                uncovered: None,
                evidence,
            });
            continue;
        }

        let covered = covered_by_deployment
            .get(deployment.id.as_str())
            .copied()
            .unwrap_or(0);
        let needed = required - covered;
        let mut uncertain_remainder = false;
        if needed > 0 {
            for reservation in &reservation_order {
                if reservation_compatibility(reservation, deployment) == Compatibility::Unknown {
                    uncertain_remainder = true;
                    evidence.push(make_evidence(
                        &reservation.id,
                        "reservation-metadata-unknown",
                        "A potentially eligible reservation has incomplete or unresolvable scope, quantity, SKU, or region metadata.",
                    ));
                }
            }
        }
        let state = if needed == 0 {
            CoverageState::Covered
        } else if uncertain_remainder {
            CoverageState::Unknown
        } else if covered > 0 {
            CoverageState::Partial
        } else {
            CoverageState::Uncovered
        };
        evidence.push(make_evidence(
            &deployment.id,
            "coverage-calculated",
            &format!("{covered} of {required} PTUs matched eligible reservations."),
        ));
        deployment_coverage.push(DeploymentCoverage {
            deployment_id: deployment.id.clone(),
            state,
            required: Some(required),
            covered,
            uncovered: if uncertain_remainder {
                None
            } else {
                Some(needed)
            },
            evidence,
        });
    }

    let reservation_balances = reservation_order
        .into_iter()
        .map(|reservation| {
            let available = remaining[reservation.id.as_str()];
            ReservationBalance {
                reservation_id: reservation.id.clone(),
                quantity: reservation.quantity,
                allocated: reservation
                    .quantity
                    .zip(available)
                    .map_or(0, |(q, r)| q - r),
                remaining: available,
            }
        })
        .collect();
    let total_required = deployment_coverage
        .iter()
        .filter(|coverage| coverage.state != CoverageState::NotEligible)
        .filter_map(|coverage| coverage.required)
        .sum();
    let total_covered = deployment_coverage
        .iter()
        .map(|coverage| coverage.covered)
        .sum();
    let total_uncovered = deployment_coverage
        .iter()
        .filter(|coverage| coverage.state != CoverageState::NotEligible)
        .filter_map(|coverage| coverage.uncovered)
        .sum();
    let unknown_deployments = deployment_coverage
        .iter()
        .filter(|coverage| coverage.state == CoverageState::Unknown)
        .count() as u32;

    CoverageReport {
        allocations,
        deployments: deployment_coverage,
        reservations: reservation_balances,
        evidence: report_evidence,
        total_required,
        total_covered,
        total_uncovered,
        unknown_deployments,
    }
}

fn deployment_metadata_known(deployment: &Deployment) -> bool {
    deployment.capacity.is_some()
        && !deployment.sku.is_empty()
        && (!deployment.region.is_empty()
            || provisioned_sku_family(&deployment.sku) == Some(ProvisionedSkuFamily::Global))
}

struct FlowEdge {
    to: usize,
    reverse: usize,
    remaining: u32,
}

fn add_flow_edge(graph: &mut [Vec<FlowEdge>], from: usize, to: usize, capacity: u32) -> usize {
    let index = graph[from].len();
    let reverse = graph[to].len();
    graph[from].push(FlowEdge {
        to,
        reverse,
        remaining: capacity,
    });
    graph[to].push(FlowEdge {
        to: from,
        reverse: index,
        remaining: 0,
    });
    index
}

fn maximum_allocations(
    deployments: &[&Deployment],
    reservations: &[&Reservation],
) -> Vec<Allocation> {
    let source = reservations.len() + deployments.len();
    let sink = source + 1;
    let mut graph: Vec<Vec<FlowEdge>> = (0..=sink).map(|_| Vec::new()).collect();
    let mut matches = Vec::new();
    for (r, reservation) in reservations.iter().enumerate() {
        add_flow_edge(&mut graph, source, r, reservation.quantity.unwrap_or(0));
    }
    for (d, deployment) in deployments.iter().enumerate() {
        if !deployment.is_succeeded() || !deployment_metadata_known(deployment) {
            continue;
        }
        let required = deployment.capacity.unwrap_or(0);
        let node = reservations.len() + d;
        add_flow_edge(&mut graph, node, sink, required);
        for (r, reservation) in reservations.iter().enumerate() {
            if reservation_compatibility(reservation, deployment) == Compatibility::Compatible {
                let edge = add_flow_edge(
                    &mut graph,
                    r,
                    node,
                    required.min(reservation.quantity.unwrap_or(0)),
                );
                matches.push((r, d, edge));
            }
        }
    }

    // Residual paths move earlier allocations when flexible benefits would otherwise
    // strand scoped supply. Stable edge ordering retains preferences without losing coverage.
    loop {
        let mut parents = vec![None; graph.len()];
        parents[source] = Some((source, 0));
        let mut queue = VecDeque::from([source]);
        while let Some(node) = queue.pop_front() {
            if node == sink {
                break;
            }
            for (index, edge) in graph[node].iter().enumerate() {
                if edge.remaining > 0 && parents[edge.to].is_none() {
                    parents[edge.to] = Some((node, index));
                    queue.push_back(edge.to);
                }
            }
        }
        if parents[sink].is_none() {
            break;
        }
        let mut quantity = u32::MAX;
        let mut node = sink;
        while node != source {
            let (previous, index) = parents[node].expect("augmenting path is connected");
            quantity = quantity.min(graph[previous][index].remaining);
            node = previous;
        }
        node = sink;
        while node != source {
            let (previous, index) = parents[node].expect("augmenting path is connected");
            let reverse = graph[previous][index].reverse;
            graph[previous][index].remaining -= quantity;
            graph[node][reverse].remaining += quantity;
            node = previous;
        }
    }

    matches
        .into_iter()
        .filter_map(|(r, d, index)| {
            let edge = &graph[r][index];
            let quantity = graph[edge.to][edge.reverse].remaining;
            (quantity > 0).then(|| Allocation {
                reservation_id: reservations[r].id.clone(),
                deployment_id: deployments[d].id.clone(),
                quantity,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Compatibility {
    Compatible,
    Incompatible,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProvisionedSkuFamily {
    Regional,
    Global,
    DataZone,
}

fn reservation_compatibility(reservation: &Reservation, deployment: &Deployment) -> Compatibility {
    match reservation.applied_scope_type {
        AppliedScopeType::Shared => {}
        AppliedScopeType::Single | AppliedScopeType::ManagementGroup => {
            if reservation.applied_scopes.is_empty() {
                return Compatibility::Unknown;
            }
            if !reservation.covers(deployment) {
                return Compatibility::Incompatible;
            }
        }
        AppliedScopeType::Unknown => return Compatibility::Unknown,
    }

    let (Some(reservation_family), Some(deployment_family)) = (
        provisioned_sku_family(&reservation.sku),
        provisioned_sku_family(&deployment.sku),
    ) else {
        return Compatibility::Unknown;
    };
    if reservation_family != deployment_family {
        return Compatibility::Incompatible;
    }

    let region_compatibility = match reservation_family {
        ProvisionedSkuFamily::Global => Compatibility::Compatible,
        ProvisionedSkuFamily::Regional | ProvisionedSkuFamily::DataZone => {
            match reservation.region.as_deref() {
                Some(region) if region.eq_ignore_ascii_case(&deployment.region) => {
                    Compatibility::Compatible
                }
                Some(_) => Compatibility::Incompatible,
                None => Compatibility::Unknown,
            }
        }
    };
    if region_compatibility != Compatibility::Compatible {
        return region_compatibility;
    }

    if reservation.quantity.is_none() {
        Compatibility::Unknown
    } else {
        Compatibility::Compatible
    }
}

fn provisioned_sku_family(value: &str) -> Option<ProvisionedSkuFamily> {
    match normalize(value).as_str() {
        "provisioned" | "provisionedmanaged" | "regionalprovisionedmanaged" => {
            Some(ProvisionedSkuFamily::Regional)
        }
        "globalprovisioned" | "globalprovisionedmanaged" => Some(ProvisionedSkuFamily::Global),
        "datazoneprovisioned" | "datazoneprovisionedmanaged" => {
            Some(ProvisionedSkuFamily::DataZone)
        }
        _ => None,
    }
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn make_evidence(subject_id: &str, code: &str, message: &str) -> CoverageEvidence {
    CoverageEvidence {
        subject_id: subject_id.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CollectionError {
    pub collector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub raw: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub id: Uuid,
    pub collected_at: Timestamp,
    pub tenant_id: String,
    pub subscriptions: Vec<Subscription>,
    pub deployments: Vec<Deployment>,
    pub reservations: Vec<Reservation>,
    #[serde(default)]
    pub errors: Vec<CollectionError>,
    pub coverage: CoverageReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<usage::UsageAnalysis>,
}

pub const INVENTORY_ONLY_DIAGNOSTIC: &str =
    "Reservation collection was explicitly skipped (--inventory-only); coverage is unknown.";

pub const RESERVATION_BALANCE_NOTE: &str =
    "Balances use allocations across the full collected snapshot, not display filters. Unallocated in this inventory is not proof of unused Azure billing benefit; compatible deployments outside the selected scope may consume shared benefits.";

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReservationAllocationReview {
    pub allocated_ptu: Option<u32>,
    pub unallocated_ptu: Option<u32>,
    pub fully_unattached: bool,
    pub state: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageReview {
    pub unallocated_ptu: Option<u64>,
    pub fully_unattached_reservations: usize,
    pub unknown_reservation_balances: usize,
    pub qualified: bool,
    pub scope_note: &'static str,
    pub recommendations: Vec<String>,
}

pub fn collection_status(snapshot: &Snapshot) -> &'static str {
    if snapshot.errors.is_empty() {
        "completed"
    } else {
        let failed_subscriptions = snapshot
            .errors
            .iter()
            .filter(|error| error.collector == "cognitive-accounts")
            .filter_map(|error| error.subscription_id.as_deref())
            .collect::<BTreeSet<_>>();
        if !snapshot.subscriptions.is_empty()
            && failed_subscriptions.len() == snapshot.subscriptions.len()
            && snapshot.deployments.is_empty()
        {
            "failed"
        } else {
            "partial"
        }
    }
}

pub fn has_unexpected_collection_errors(snapshot: &Snapshot, inventory_only: bool) -> bool {
    snapshot.errors.iter().any(|error| {
        !(inventory_only
            && error.collector == "reservation-orders"
            && error.message == INVENTORY_ONLY_DIAGNOSTIC
            && error.status_code.is_none())
    })
}

impl Snapshot {
    pub fn reservation_subscription(&self, reservation: &Reservation) -> String {
        if matches!(
            reservation.applied_scope_type,
            AppliedScopeType::Shared
                | AppliedScopeType::ManagementGroup
                | AppliedScopeType::Unknown
        ) || reservation
            .applied_scopes
            .iter()
            .map(|scope| scope.subscription_id.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
            .len()
            > 1
        {
            return String::new();
        }
        if let Some(value) = reservation
            .applied_scopes
            .iter()
            .map(|scope| scope.subscription_id.as_str())
            .find(|value| !value.is_empty())
        {
            return value.to_owned();
        }
        let deployment_by_id = self
            .deployments
            .iter()
            .map(|deployment| (deployment.id.as_str(), deployment))
            .collect::<BTreeMap<_, _>>();
        let allocated_subscriptions = self
            .coverage
            .allocations
            .iter()
            .filter(|allocation| allocation.reservation_id == reservation.id)
            .filter_map(|allocation| deployment_by_id.get(allocation.deployment_id.as_str()))
            .map(|deployment| deployment.scope.subscription_id.as_str())
            .collect::<BTreeSet<_>>();
        if allocated_subscriptions.len() == 1 {
            allocated_subscriptions
                .into_iter()
                .next()
                .unwrap_or_default()
                .to_owned()
        } else {
            String::new()
        }
    }

    pub fn reservation_allocation(&self, reservation: &Reservation) -> ReservationAllocationReview {
        let mut review = ReservationAllocationReview {
            allocated_ptu: None,
            unallocated_ptu: None,
            fully_unattached: false,
            state: "unknown",
        };
        if !reservation.is_available(self.collected_at) {
            review.state = "inactive";
            return review;
        }
        let Some(balance) = self
            .coverage
            .reservations
            .iter()
            .find(|balance| balance.reservation_id == reservation.id)
        else {
            return review;
        };
        let (Some(quantity), Some(remaining)) = (reservation.quantity, balance.remaining) else {
            return review;
        };
        let allocated: u64 = self
            .coverage
            .allocations
            .iter()
            .filter(|allocation| allocation.reservation_id == reservation.id)
            .map(|allocation| u64::from(allocation.quantity))
            .sum();
        if balance.quantity != Some(quantity)
            || balance.allocated.checked_add(remaining) != Some(quantity)
            || allocated != u64::from(balance.allocated)
        {
            return review;
        }
        review.allocated_ptu = Some(balance.allocated);
        review.unallocated_ptu = Some(remaining);
        review.fully_unattached = quantity > 0 && balance.allocated == 0;
        review.state = if !self.errors.is_empty()
            || self.coverage.unknown_deployments > 0
            || reservation.sku.is_empty()
            || (reservation.region.is_none()
                && provisioned_sku_family(&reservation.sku) != Some(ProvisionedSkuFamily::Global))
            || matches!(
                reservation.applied_scope_type,
                AppliedScopeType::Unknown | AppliedScopeType::ManagementGroup
            ) {
            "qualified"
        } else {
            "known"
        };
        review
    }

    pub fn coverage_review(&self) -> CoverageReview {
        let balances: Vec<_> = self
            .reservations
            .iter()
            .map(|reservation| self.reservation_allocation(reservation))
            .collect();
        let known: Vec<_> = balances
            .iter()
            .filter_map(|balance| balance.unallocated_ptu)
            .collect();
        let unknown_reservation_balances = balances
            .iter()
            .filter(|balance| balance.state == "unknown")
            .count();
        let qualified = !self.errors.is_empty()
            || self.coverage.unknown_deployments > 0
            || balances.iter().any(|balance| balance.state == "qualified");
        let unallocated_ptu = if known.is_empty() && (unknown_reservation_balances > 0 || qualified)
        {
            None
        } else {
            Some(known.into_iter().map(u64::from).sum())
        };
        let mut recommendations = Vec::new();
        if unallocated_ptu.is_some_and(|quantity| quantity > 0) {
            recommendations.push(
                "Review unallocated reservations and compatible active deployments before purchasing more coverage; verify scope, SKU and region.".into(),
            );
        }
        if self.coverage.total_uncovered > 0 {
            recommendations.push(format!(
                "Review reserving {} confirmed uncovered deployed PTUs after checking existing compatible reservation balances.",
                self.coverage.total_uncovered
            ));
        }
        if qualified || unknown_reservation_balances > 0 {
            recommendations.push(
                "Resolve collection diagnostics, reservation permissions and missing metadata, then rerun analysis; unknown coverage is not a confirmed gap.".into(),
            );
        }
        if self.deployments.is_empty() {
            recommendations.push(
                "No deployments were found; verify the selected subscriptions and inventory permissions before drawing coverage conclusions.".into(),
            );
        }
        if recommendations.is_empty() {
            recommendations.push(
                "No confirmed coverage actions in this snapshot. Repeat collection when inventory or reservation scope changes.".into(),
            );
        }
        CoverageReview {
            unallocated_ptu,
            fully_unattached_reservations: balances
                .iter()
                .filter(|balance| balance.fully_unattached)
                .count(),
            unknown_reservation_balances,
            qualified,
            scope_note: RESERVATION_BALANCE_NOTE,
            recommendations,
        }
    }

    pub fn new(
        tenant_id: impl Into<String>,
        mut subscriptions: Vec<Subscription>,
        deployments: Vec<Deployment>,
        reservations: Vec<Reservation>,
        errors: Vec<CollectionError>,
    ) -> Self {
        subscriptions.sort();
        let collected_at = Timestamp::now();
        let mut coverage = calculate_coverage(&deployments, &reservations, collected_at);
        if errors.iter().any(|error| {
            matches!(
                error.collector.as_str(),
                "reservation-orders" | "reservations"
            )
        }) {
            for deployment in &mut coverage.deployments {
                if matches!(
                    deployment.state,
                    CoverageState::Uncovered | CoverageState::Partial
                ) {
                    coverage.total_uncovered -= deployment.uncovered.unwrap_or(0);
                    deployment.state = CoverageState::Unknown;
                    deployment.uncovered = None;
                    coverage.unknown_deployments += 1;
                    let evidence = make_evidence(
                        &deployment.deployment_id,
                        "reservation-collection-incomplete",
                        "Reservation collection was skipped or incomplete; remaining coverage is unknown.",
                    );
                    deployment.evidence.push(evidence.clone());
                    coverage.evidence.push(evidence);
                }
            }
        }
        Self {
            id: Uuid::new_v4(),
            collected_at,
            tenant_id: tenant_id.into(),
            subscriptions,
            deployments,
            reservations,
            errors,
            coverage,
            usage: None,
        }
    }

    pub fn discard_raw_payloads(&mut self) {
        for deployment in &mut self.deployments {
            deployment.raw = Value::Null;
        }
        for reservation in &mut self.reservations {
            reservation.raw = Value::Null;
        }
        for error in &mut self.errors {
            error.raw = Value::Null;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collection_health_distinguishes_expected_skips_and_failures() {
        let mut snapshot = Snapshot::new(
            "tenant",
            vec![Subscription {
                id: "sub".into(),
                name: "Production".into(),
            }],
            vec![],
            vec![],
            vec![],
        );
        assert_eq!(collection_status(&snapshot), "completed");
        assert!(!has_unexpected_collection_errors(&snapshot, false));
        snapshot.errors.push(CollectionError {
            collector: "reservation-orders".into(),
            subscription_id: None,
            resource_id: None,
            message: INVENTORY_ONLY_DIAGNOSTIC.into(),
            status_code: None,
            raw: Value::Null,
        });
        assert_eq!(collection_status(&snapshot), "partial");
        assert!(!has_unexpected_collection_errors(&snapshot, true));
        assert!(has_unexpected_collection_errors(&snapshot, false));
        snapshot.errors.push(CollectionError {
            collector: "cognitive-accounts".into(),
            subscription_id: Some("sub".into()),
            resource_id: None,
            message: "Access denied".into(),
            status_code: Some(403),
            raw: Value::Null,
        });
        assert_eq!(collection_status(&snapshot), "failed");
        assert!(has_unexpected_collection_errors(&snapshot, true));
    }

    #[test]
    fn successful_empty_reservation_scan_confirms_uncovered_capacity() {
        let mut deployment = deployment("deployment", "rg", Some(15));
        deployment.sku = "GlobalProvisionedManaged".into();
        let snapshot = Snapshot::new("tenant", vec![], vec![deployment], vec![], vec![]);
        assert_eq!(
            snapshot.coverage.deployments[0].state,
            CoverageState::Uncovered
        );
        assert_eq!(snapshot.coverage.deployments[0].uncovered, Some(15));
        assert_eq!(snapshot.coverage.total_uncovered, 15);
        assert_eq!(snapshot.coverage.total_covered, 0);
        assert_eq!(snapshot.coverage.unknown_deployments, 0);
    }

    #[test]
    fn missing_reservations_are_unknown_not_uncovered() {
        for collector in ["reservation-orders", "reservations"] {
            let snapshot = Snapshot::new(
                "tenant",
                vec![],
                vec![deployment("deployment", "rg", Some(100))],
                vec![reservation("reservation", None, Some(40), None)],
                vec![CollectionError {
                    collector: collector.into(),
                    subscription_id: None,
                    resource_id: None,
                    message: "Reservation collection skipped or denied".into(),
                    status_code: Some(403),
                    raw: Value::Null,
                }],
            );
            assert_eq!(
                snapshot.coverage.deployments[0].state,
                CoverageState::Unknown
            );
            assert_eq!(snapshot.coverage.deployments[0].covered, 40);
            assert_eq!(snapshot.coverage.deployments[0].uncovered, None);
            assert_eq!(snapshot.coverage.total_uncovered, 0);
            assert_eq!(snapshot.coverage.unknown_deployments, 1);
            assert!(snapshot
                .coverage
                .evidence
                .iter()
                .any(|evidence| evidence.code == "reservation-collection-incomplete"));
        }
        let inventory_only = Snapshot::new(
            "tenant",
            vec![],
            vec![deployment("deployment", "rg", Some(100))],
            vec![],
            vec![CollectionError {
                collector: "reservation-orders".into(),
                subscription_id: None,
                resource_id: None,
                message: "Skipped --inventory-only".into(),
                status_code: None,
                raw: Value::Null,
            }],
        );
        assert_eq!(
            inventory_only.coverage.deployments[0].state,
            CoverageState::Unknown
        );
        assert_eq!(inventory_only.coverage.unknown_deployments, 1);
        assert_eq!(inventory_only.coverage.total_uncovered, 0);
    }

    #[test]
    fn complete_coverage_is_preserved_when_another_order_is_inaccessible() {
        let snapshot = Snapshot::new(
            "tenant",
            vec![],
            vec![deployment("deployment", "rg", Some(100))],
            vec![reservation("reservation", None, Some(100), None)],
            vec![CollectionError {
                collector: "reservation-orders".into(),
                subscription_id: None,
                resource_id: None,
                message: "Another order could not be read".into(),
                status_code: Some(403),
                raw: Value::Null,
            }],
        );
        assert_eq!(
            snapshot.coverage.deployments[0].state,
            CoverageState::Covered
        );
        assert_eq!(snapshot.coverage.total_covered, 100);
        assert_eq!(snapshot.coverage.unknown_deployments, 0);
    }

    #[test]
    fn raw_payload_removal_preserves_normalized_data_and_coverage() {
        let mut snapshot = Snapshot::new(
            "tenant",
            vec![],
            vec![deployment("deployment", "rg", Some(100))],
            vec![reservation("reservation", None, Some(100), None)],
            vec![CollectionError {
                collector: "cognitive-deployments".into(),
                subscription_id: None,
                resource_id: None,
                message: "Invalid deployment metadata".into(),
                status_code: None,
                raw: json!({"rawDiagnostic": true}),
            }],
        );
        snapshot.deployments[0].raw = json!({"rawDeployment": true});
        snapshot.deployments[0].created_at = Some(snapshot.collected_at);
        snapshot.reservations[0].raw = json!({"rawReservation": true});
        let original = snapshot.clone();
        snapshot.discard_raw_payloads();
        assert_eq!(snapshot.coverage, original.coverage);
        assert_eq!(
            snapshot.deployments[0].created_at,
            original.deployments[0].created_at
        );
        assert_eq!(
            snapshot.deployments[0].capacity,
            original.deployments[0].capacity
        );
        assert_eq!(
            snapshot.reservations[0].quantity,
            original.reservations[0].quantity
        );
        assert_eq!(snapshot.errors[0].message, original.errors[0].message);
        assert!(snapshot.deployments[0].raw.is_null());
        assert!(snapshot.reservations[0].raw.is_null());
        assert!(snapshot.errors[0].raw.is_null());
    }

    fn deployment(id: &str, resource_group: &str, capacity: Option<u32>) -> Deployment {
        Deployment {
            id: id.into(),
            name: id.into(),
            account_id: format!("/accounts/{id}"),
            account_name: "account".into(),
            scope: ResourceScope {
                subscription_id: "sub".into(),
                resource_group: Some(resource_group.into()),
                resource_id: Some(id.into()),
            },
            region: "eastus".into(),
            sku: "ProvisionedManaged".into(),
            model: Some("gpt-4o".into()),
            model_version: Some("2024-08-06".into()),
            capacity,
            created_at: None,
            creation_date_warning: None,
            provisioning_state: "Succeeded".into(),
            raw: json!({}),
        }
    }

    #[test]
    fn old_deployments_without_creation_metadata_remain_readable() {
        let original = deployment("old", "rg", Some(10));
        let value = serde_json::to_value(&original).unwrap();
        assert!(value.get("createdAt").is_none());
        let restored: Deployment = serde_json::from_value(value).unwrap();
        assert_eq!(restored.created_at, None);
        assert_eq!(restored, original);
    }

    #[test]
    fn reservation_reviews_use_allocations_not_utilization_or_regional_totals() {
        let mut incompatible = reservation("incompatible", None, Some(40), None);
        incompatible.region = Some("westus".into());
        let mut expired = reservation("expired", None, Some(500), Some(Timestamp::now()));
        expired.status = "Cancelled".into();
        let snapshot = Snapshot::new(
            "tenant",
            vec![],
            vec![deployment("a", "rg", Some(60))],
            vec![
                reservation("partial", None, Some(100), None),
                incompatible,
                expired,
            ],
            vec![],
        );
        let partial = snapshot.reservation_allocation(&snapshot.reservations[0]);
        assert_eq!(partial.allocated_ptu, Some(60));
        assert_eq!(partial.unallocated_ptu, Some(40));
        assert!(!partial.fully_unattached);
        let unattached = snapshot.reservation_allocation(&snapshot.reservations[1]);
        assert_eq!(unattached.unallocated_ptu, Some(40));
        assert!(unattached.fully_unattached);
        assert_eq!(
            snapshot
                .reservation_allocation(&snapshot.reservations[2])
                .state,
            "inactive"
        );
        let review = snapshot.coverage_review();
        assert_eq!(review.unallocated_ptu, Some(80));
        assert_eq!(review.fully_unattached_reservations, 1);
        assert_eq!(review.unknown_reservation_balances, 0);
    }

    #[test]
    fn reservation_reviews_preserve_unknown_qualified_and_old_balances() {
        let mut snapshot = Snapshot::new(
            "tenant",
            vec![],
            vec![deployment("a", "rg", Some(60))],
            vec![
                reservation("known", None, Some(100), None),
                reservation("unknown", None, None, None),
            ],
            vec![CollectionError {
                collector: "cognitive-accounts".into(),
                subscription_id: Some("other-sub".into()),
                resource_id: None,
                message: "Denied".into(),
                status_code: Some(403),
                raw: Value::Null,
            }],
        );
        assert_eq!(
            snapshot
                .reservation_allocation(&snapshot.reservations[0])
                .state,
            "qualified"
        );
        assert_eq!(
            snapshot
                .reservation_allocation(&snapshot.reservations[1])
                .unallocated_ptu,
            None
        );
        assert_eq!(snapshot.coverage_review().unknown_reservation_balances, 1);
        snapshot.coverage.reservations.clear();
        assert_eq!(snapshot.coverage_review().unallocated_ptu, None);
        assert!(
            !snapshot
                .reservation_allocation(&snapshot.reservations[0])
                .fully_unattached
        );
        let restored: Snapshot =
            serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap();
        assert_eq!(restored.coverage_review().unallocated_ptu, None);
    }

    #[test]
    fn reservation_reviews_keep_cross_region_and_shared_allocations() {
        let mut a = deployment("a", "rg", Some(60));
        a.sku = "GlobalProvisionedManaged".into();
        let mut b = a.clone();
        b.id = "b".into();
        b.region = "swedencentral".into();
        b.scope.subscription_id = "other-sub".into();
        let mut benefit = reservation("shared", None, Some(150), None);
        benefit.sku = "GlobalProvisionedManaged".into();
        let snapshot = Snapshot::new("tenant", vec![], vec![a, b], vec![benefit], vec![]);
        let review = snapshot.reservation_allocation(&snapshot.reservations[0]);
        assert_eq!(review.allocated_ptu, Some(120));
        assert_eq!(review.unallocated_ptu, Some(30));
        assert!(!review.fully_unattached);
        assert_eq!(snapshot.coverage_review().fully_unattached_reservations, 0);
    }

    fn reservation(
        id: &str,
        resource_group: Option<&str>,
        quantity: Option<u32>,
        expiry: Option<Timestamp>,
    ) -> Reservation {
        Reservation {
            id: id.into(),
            order_id: "order".into(),
            name: id.into(),
            reserved_resource_type: "OpenAIPTU".into(),
            applied_scope_type: if resource_group.is_some() {
                AppliedScopeType::Single
            } else {
                AppliedScopeType::Shared
            },
            applied_scopes: resource_group
                .map(|group| ResourceScope {
                    subscription_id: "sub".into(),
                    resource_group: Some(group.into()),
                    resource_id: None,
                })
                .into_iter()
                .collect(),
            region: Some("eastus".into()),
            sku: "ProvisionedManaged".into(),
            benefit: Some("Reservation".into()),
            model: Some("gpt-4o".into()),
            model_version: Some("2024-08-06".into()),
            quantity,
            status: "Succeeded".into(),
            term: Some("P1Y".into()),
            utilization: Some(0.5),
            expires_at: expiry,
            raw: json!({}),
        }
    }

    #[test]
    fn coverage_is_deterministic_and_uses_expiry_then_scope() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let early = now + jiff::SignedDuration::from_hours((20) * 24);
        let late = now + jiff::SignedDuration::from_hours((40) * 24);
        let deployments = vec![
            deployment("b", "rg-b", Some(4)),
            deployment("a", "rg-a", Some(6)),
        ];
        let reservations = vec![
            reservation("shared-late", None, Some(8), Some(late)),
            reservation("specific-early", Some("rg-a"), Some(3), Some(early)),
        ];

        let report = calculate_coverage(&deployments, &reservations, now);

        assert_eq!(
            report.allocations,
            vec![
                Allocation {
                    reservation_id: "specific-early".into(),
                    deployment_id: "a".into(),
                    quantity: 3,
                },
                Allocation {
                    reservation_id: "shared-late".into(),
                    deployment_id: "a".into(),
                    quantity: 3,
                },
                Allocation {
                    reservation_id: "shared-late".into(),
                    deployment_id: "b".into(),
                    quantity: 4,
                },
            ]
        );
        assert_eq!(report.total_covered, 10);
        let reversed = calculate_coverage(
            &deployments.into_iter().rev().collect::<Vec<_>>(),
            &reservations.into_iter().rev().collect::<Vec<_>>(),
            now,
        );
        assert_eq!(report, reversed);
    }

    #[test]
    fn records_partial_unknown_and_ineligible_states() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut unknown = deployment("unknown", "rg", None);
        unknown.model = None;
        let mut provisioning = deployment("creating", "rg", Some(4));
        provisioning.provisioning_state = "Creating".into();
        let report = calculate_coverage(
            &[deployment("partial", "rg", Some(5)), unknown, provisioning],
            &[reservation("shared", None, Some(2), None)],
            now,
        );

        assert_eq!(report.deployments[0].state, CoverageState::NotEligible);
        assert_eq!(report.deployments[1].state, CoverageState::Partial);
        assert_eq!(report.deployments[2].state, CoverageState::Unknown);
        assert_eq!(report.unknown_deployments, 1);
        assert_eq!(report.total_uncovered, 3);
    }

    #[test]
    fn incomplete_reservation_metadata_produces_unknown_evidence() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut uncertain = reservation("uncertain", None, Some(5), None);
        uncertain.quantity = None;

        let report = calculate_coverage(
            &[deployment("deployment", "rg", Some(5))],
            &[uncertain],
            now,
        );

        assert_eq!(report.deployments[0].state, CoverageState::Unknown);
        assert_eq!(report.deployments[0].uncovered, None);
        assert_eq!(
            report.deployments[0].evidence[0].code,
            "reservation-metadata-unknown"
        );
    }

    #[test]
    fn unresolved_scope_keeps_remaining_coverage_unknown() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let known = reservation("known", None, Some(2), None);
        let mut unresolved = reservation("management-group", None, Some(3), None);
        unresolved.applied_scope_type = AppliedScopeType::ManagementGroup;
        unresolved.applied_scopes.clear();

        let report = calculate_coverage(
            &[deployment("deployment", "rg", Some(5))],
            &[known, unresolved],
            now,
        );

        assert_eq!(report.deployments[0].covered, 2);
        assert_eq!(report.deployments[0].state, CoverageState::Unknown);
        assert_eq!(report.deployments[0].uncovered, None);
    }

    #[test]
    fn does_not_mix_provisioned_sku_families() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut global = reservation("global", None, Some(5), None);
        global.sku = "GlobalProvisionedManaged".into();
        global.region = None;

        let report = calculate_coverage(&[deployment("regional", "rg", Some(5))], &[global], now);

        assert_eq!(report.deployments[0].state, CoverageState::Uncovered);
        assert_eq!(report.total_covered, 0);
    }

    #[test]
    fn global_and_data_zone_region_matching_follow_sku_semantics() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut global_deployment = deployment("global", "rg", Some(5));
        global_deployment.sku = "GlobalProvisionedManaged".into();
        let mut global = reservation("global-reservation", None, Some(5), None);
        global.sku = "GlobalProvisionedManaged".into();
        global.region = None;

        let mut zone_deployment = deployment("zone", "rg", Some(5));
        zone_deployment.sku = "DataZoneProvisionedManaged".into();
        zone_deployment.region = "eastus2".into();
        let mut zone = reservation("zone-reservation", None, Some(5), None);
        zone.sku = "DataZoneProvisionedManaged".into();
        zone.region = Some("EastUS2".into());

        let report =
            calculate_coverage(&[global_deployment, zone_deployment], &[global, zone], now);

        assert_eq!(report.total_covered, 10);
        assert!(report
            .deployments
            .iter()
            .all(|deployment| deployment.state == CoverageState::Covered));
    }

    #[test]
    fn known_mismatch_does_not_create_unknown_coverage() {
        let now = "2025-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut wrong_region = reservation("wrong-region", None, None, None);
        wrong_region.region = Some("westus".into());

        let report = calculate_coverage(
            &[deployment("deployment", "rg", Some(5))],
            &[wrong_region],
            now,
        );

        assert_eq!(report.deployments[0].state, CoverageState::Uncovered);
    }

    #[test]
    fn reservation_matching_is_independent_of_models_and_versions() {
        let now = Timestamp::now();
        for model in [None, Some("other-model")] {
            let mut benefit = reservation("reservation", None, Some(100), None);
            benefit.model = model.map(str::to_owned);
            benefit.model_version = Some("different-version".into());
            let mut demand = deployment("deployment", "rg", Some(100));
            demand.model = None;
            demand.model_version = None;
            let snapshot = Snapshot::new("tenant", vec![], vec![demand], vec![benefit], vec![]);
            assert_eq!(snapshot.coverage.total_covered, 100);
            assert_eq!(snapshot.coverage.unknown_deployments, 0);
            assert_eq!(
                snapshot
                    .reservation_allocation(&snapshot.reservations[0])
                    .state,
                "known"
            );
            assert_eq!(
                calculate_coverage(&snapshot.deployments, &snapshot.reservations, now)
                    .total_covered,
                100
            );
        }
    }

    #[test]
    fn data_zone_reservations_require_the_same_region_not_just_the_same_zone() {
        let now = Timestamp::now();
        for (reserved, deployed) in [
            ("eastus", "eastus2"),
            ("francecentral", "westeurope"),
            ("United States", "eastus2"),
        ] {
            let mut benefit = reservation("reservation", None, Some(100), None);
            benefit.sku = "DataZoneProvisionedManaged".into();
            benefit.region = Some(reserved.into());
            let mut demand = deployment("deployment", "rg", Some(100));
            demand.sku = "DataZoneProvisionedManaged".into();
            demand.region = deployed.into();
            let report = calculate_coverage(&[demand], &[benefit], now);
            assert_eq!(report.total_covered, 0, "{reserved} -> {deployed}");
            assert_eq!(report.total_uncovered, 100);
        }
    }

    #[test]
    fn scoped_supply_is_not_stranded_by_an_earlier_shared_reservation() {
        let now = Timestamp::now();
        let shared = reservation(
            "shared",
            None,
            Some(4),
            Some(now + jiff::SignedDuration::from_hours((10) * 24)),
        );
        let specific = reservation(
            "specific",
            Some("rg-a"),
            Some(6),
            Some(now + jiff::SignedDuration::from_hours((60) * 24)),
        );
        let report = calculate_coverage(
            &[
                deployment("a", "rg-a", Some(6)),
                deployment("b", "rg-b", Some(4)),
            ],
            &[shared, specific],
            now,
        );
        assert_eq!(report.total_covered, 10);
        assert_eq!(report.total_uncovered, 0);
        assert!(report
            .reservations
            .iter()
            .all(|balance| balance.remaining == Some(0)));
        assert_eq!(report.allocations[0].reservation_id, "specific");
        assert_eq!(report.allocations[1].reservation_id, "shared");
    }

    #[test]
    fn overlapping_scopes_rebalance_deterministically_without_double_counting() {
        let now = Timestamp::now();
        let mut first = reservation("first", Some("rg-a"), Some(1), None);
        first.applied_scopes.push(ResourceScope {
            resource_group: Some("rg-b".into()),
            ..ResourceScope::subscription("sub")
        });
        let mut second = reservation("second", Some("rg-a"), Some(2), None);
        second.applied_scopes.push(ResourceScope {
            resource_group: Some("rg-c".into()),
            ..ResourceScope::subscription("sub")
        });
        let deployments = vec![
            deployment("a", "rg-a", Some(1)),
            deployment("b", "rg-b", Some(1)),
            deployment("c", "rg-c", Some(1)),
        ];
        let reservations = vec![first, second];
        let report = calculate_coverage(&deployments, &reservations, now);
        assert_eq!(report.total_covered, 3);
        assert_eq!(report.total_uncovered, 0);
        assert_eq!(
            report
                .allocations
                .iter()
                .map(|allocation| allocation.quantity)
                .sum::<u32>(),
            3
        );
        assert!(report
            .deployments
            .iter()
            .all(|coverage| coverage.covered == 1));
        assert!(report
            .reservations
            .iter()
            .all(|balance| balance.remaining == Some(0)));
        assert_eq!(
            report,
            calculate_coverage(
                &deployments.into_iter().rev().collect::<Vec<_>>(),
                &reservations.into_iter().rev().collect::<Vec<_>>(),
                now,
            )
        );
    }

    #[test]
    fn repeated_inventory_records_do_not_duplicate_demand_or_reservation_capacity() {
        let now = Timestamp::now();
        let demand = deployment("a", "rg", Some(100));
        let benefit = reservation("reservation", None, Some(60), None);
        let expected = calculate_coverage(
            std::slice::from_ref(&demand),
            std::slice::from_ref(&benefit),
            now,
        );
        let report =
            calculate_coverage(&[demand.clone(), demand], &[benefit.clone(), benefit], now);
        assert_eq!(report, expected);
        assert_eq!(report.total_required, 100);
        assert_eq!(report.total_covered, 60);
        assert_eq!(report.total_uncovered, 40);
    }
}
