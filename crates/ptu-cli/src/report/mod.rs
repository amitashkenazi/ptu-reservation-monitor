use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use clap::{Args, ValueEnum};
use ptu_core::{pricing::Pricing, CoverageState, Snapshot};

use crate::color::{self, Style};

#[derive(Clone, Copy, ValueEnum)]
pub enum PricingMode {
    Published,
}

#[derive(Args)]
pub struct Options {
    /// Write a self-contained HTML report (analyze defaults to a snapshot-specific filename).
    #[arg(long, value_name = "PATH")]
    pub html: Option<PathBuf>,
    /// Replace an existing HTML file.
    #[arg(long)]
    pub overwrite: bool,
    /// Opt into estimates using the dated published USD retail price cards.
    #[arg(long, value_enum, conflicts_with = "pricing_file")]
    pricing: Option<PricingMode>,
    /// Read versioned currency, hours, and complete rate cards from a JSON file.
    #[arg(long, value_name = "PATH")]
    pricing_file: Option<PathBuf>,
    /// Override modeled hours when pricing is enabled (default 730).
    #[arg(long)]
    hours: Option<f64>,
}

impl Options {
    pub fn html_path(&self, snapshot_id: uuid::Uuid) -> PathBuf {
        self.html
            .clone()
            .unwrap_or_else(|| PathBuf::from(format!("ptu-report-{snapshot_id}.html")))
    }

    pub fn validate_default_directory(&self) -> Result<()> {
        if self.html.is_none() {
            tempfile::NamedTempFile::new_in(".")
                .context("checking default HTML output directory")?
                .close()
                .context("removing HTML destination probe")?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<Option<Pricing>> {
        let mut pricing = if self.pricing.is_some() {
            Some(Pricing::published().map_err(anyhow::Error::msg)?)
        } else if let Some(path) = &self.pricing_file {
            Some(
                Pricing::from_json(
                    &fs::read_to_string(path)
                        .with_context(|| format!("opening pricing file {}", path.display()))?,
                )
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("reading pricing file {}", path.display()))?,
            )
        } else {
            None
        };
        if let Some(hours) = self.hours {
            pricing
                .as_mut()
                .context("--hours requires --pricing published or --pricing-file")?
                .hours = hours;
        }
        if let Some(pricing) = &pricing {
            pricing.validate().map_err(anyhow::Error::msg)?;
        }
        if let Some(path) = &self.html {
            validate_destination(path, self.overwrite)?;
        }
        Ok(pricing)
    }

    pub fn reject_database_path(&self, database: &Path) -> Result<()> {
        if let Some(path) = &self.html {
            if resolved_path(path)? == resolved_path(database)? {
                bail!("HTML output must not replace the snapshot database");
            }
        }
        Ok(())
    }
}

fn resolved_path(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        Ok(path.canonicalize()?)
    } else {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Ok(parent
            .canonicalize()?
            .join(path.file_name().context("output path needs a filename")?))
    }
}

fn validate_destination(path: &Path, overwrite: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                bail!(
                    "HTML destination must be a regular file: {}",
                    path.display()
                );
            }
            if !overwrite {
                bail!(
                    "HTML destination already exists: {}; use --overwrite",
                    path.display()
                );
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspecting HTML destination"),
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let probe = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("checking HTML destination directory {}", parent.display()))?;
    probe.close().context("removing HTML destination probe")?;
    Ok(())
}

pub fn write_html(path: &Path, html: &str, overwrite: bool) -> Result<()> {
    validate_destination(path, overwrite)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary
        .write_all(html.as_bytes())
        .context("writing HTML report")?;
    temporary
        .as_file()
        .sync_all()
        .context("syncing HTML report")?;
    if overwrite {
        temporary.persist(path).map_err(|error| error.error)?;
    } else {
        temporary
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
    }
    Ok(())
}

struct Section {
    title: String,
    paragraphs: Vec<String>,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    summary_tones: Vec<&'static str>,
    bullets: bool,
}

impl Section {
    fn new(title: &str, paragraphs: Vec<String>, headers: &[&str], rows: Vec<Vec<String>>) -> Self {
        Self {
            title: title.into(),
            paragraphs,
            headers: headers.iter().map(|value| (*value).into()).collect(),
            rows,
            summary_tones: vec![],
            bullets: false,
        }
    }

    fn with_summary(mut self, tones: &[&'static str]) -> Self {
        self.summary_tones = tones.to_vec();
        self
    }

    fn with_bullets(mut self) -> Self {
        self.bullets = true;
        self
    }
}

pub struct Analysis {
    sections: Vec<Section>,
}

fn quantity(value: Option<u32>) -> String {
    value.map_or_else(|| "Unknown".into(), |value| value.to_string())
}

fn state(value: &CoverageState) -> &'static str {
    match value {
        CoverageState::Covered => "Covered",
        CoverageState::Partial => "Partial",
        CoverageState::Uncovered => "Uncovered",
        CoverageState::Unknown => "Unknown",
        CoverageState::NotEligible => "Not eligible",
    }
}

fn expiring(reservation: &ptu_core::Reservation, snapshot: &Snapshot) -> bool {
    reservation.is_available(snapshot.collected_at)
        && reservation.expires_at.is_some_and(|expiry| {
            expiry <= snapshot.collected_at + std::time::Duration::from_secs(45 * 86400)
        })
}

fn subscription_label(snapshot: &Snapshot, id: &str) -> String {
    if id.is_empty() {
        return "Shared / multiple / unknown scope".into();
    }
    snapshot
        .subscriptions
        .iter()
        .find(|subscription| subscription.id.eq_ignore_ascii_case(id))
        .map_or_else(
            || id.to_owned(),
            |subscription| format!("{} ({id})", subscription.name),
        )
}

#[derive(Default)]
struct RegionTotals {
    deployed: u64,
    covered: u64,
    uncovered: u64,
    known_required: u64,
    known_covered: u64,
    unknown_ptu: u64,
    unknown_deployments: u64,
    reserved: u64,
    unknown_reservations: u64,
    reservations: usize,
    cross_region_only: bool,
}

fn regional_coverage(snapshot: &Snapshot) -> Section {
    let mut regions: BTreeMap<(String, String), RegionTotals> = BTreeMap::new();
    for deployment in &snapshot.deployments {
        let Some(coverage) = snapshot
            .coverage
            .deployments
            .iter()
            .find(|item| item.deployment_id == deployment.id)
            .filter(|item| item.state != CoverageState::NotEligible)
        else {
            continue;
        };
        let entry = regions
            .entry((
                deployment.scope.subscription_id.clone(),
                deployment.region.clone(),
            ))
            .or_default();
        let required = u64::from(coverage.required.unwrap_or(0));
        entry.deployed += required;
        entry.covered += u64::from(coverage.covered);
        entry.uncovered += u64::from(coverage.uncovered.unwrap_or(0));
        if coverage.state == CoverageState::Unknown {
            entry.unknown_ptu += required;
            entry.unknown_deployments += 1;
        } else {
            entry.known_required += required;
            entry.known_covered += u64::from(coverage.covered);
        }
    }
    for reservation in &snapshot.reservations {
        let entry = regions
            .entry((
                snapshot.reservation_subscription(reservation),
                reservation
                    .region
                    .clone()
                    .unwrap_or_else(|| "Unknown".into()),
            ))
            .or_default();
        let cross_region = reservation.sku == "GlobalProvisionedManaged";
        entry.cross_region_only =
            cross_region && (entry.reservations == 0 || entry.cross_region_only);
        entry.reservations += 1;
        entry.reserved += u64::from(reservation.quantity.unwrap_or(0));
        entry.unknown_reservations += u64::from(reservation.quantity.is_none());
    }
    Section::new(
        "Coverage by subscription and region",
        vec![
            "Unknown capacities are excluded from totals. Global/data-zone benefits can cross deployment regions; reserved supply is not a per-region billing balance. Shared or multi-subscription reservations are listed separately, not duplicated into each subscription.".into(),
        ],
        &["Subscription", "Region", "Deployed PTU", "Reserved PTU", "Covered PTU", "Coverage", "Confirmed uncovered PTU", "Unknown coverage"],
        regions.into_iter().map(|((subscription, region), totals)| vec![
            subscription_label(snapshot, &subscription),
            region,
            totals.deployed.to_string(),
            if totals.unknown_reservations > 0 {
                format!("{} known; {} unknown quantities", totals.reserved, totals.unknown_reservations)
            } else { totals.reserved.to_string() },
            totals.covered.to_string(),
            if totals.known_required > 0 {
                format!("{:.1}% of known PTU", totals.known_covered as f64 / totals.known_required as f64 * 100.0)
            } else if totals.unknown_deployments > 0 {
                "Coverage unknown".into()
            } else if totals.reservations > 0 && totals.cross_region_only {
                "Cross-region benefit".into()
            } else {
                "Reservation-only region".into()
            },
            if totals.unknown_deployments > 0 {
                if totals.known_required > 0 {
                    format!("At least {}", totals.uncovered)
                } else { "Not available".into() }
            } else { totals.uncovered.to_string() },
            format!("{} deployments; {} known-capacity PTU", totals.unknown_deployments, totals.unknown_ptu),
        ]).collect(),
    )
}

impl Analysis {
    pub fn new(
        snapshot: &Snapshot,
        context: Option<&str>,
        pricing: Option<&Pricing>,
    ) -> Result<Self> {
        let coverage = &snapshot.coverage;
        let review = snapshot.coverage_review();
        let coverage_by_id = coverage
            .deployments
            .iter()
            .map(|item| (item.deployment_id.as_str(), item))
            .collect::<BTreeMap<_, _>>();
        let known_required: u64 = coverage
            .deployments
            .iter()
            .filter(|item| {
                !matches!(
                    item.state,
                    CoverageState::Unknown | CoverageState::NotEligible
                )
            })
            .filter_map(|item| item.required)
            .map(u64::from)
            .sum();
        let known_covered: u64 = coverage
            .deployments
            .iter()
            .filter(|item| {
                !matches!(
                    item.state,
                    CoverageState::Unknown | CoverageState::NotEligible
                )
            })
            .map(|item| u64::from(item.covered))
            .sum();
        let unknown_ptu: u64 = coverage
            .deployments
            .iter()
            .filter(|item| item.state == CoverageState::Unknown)
            .filter_map(|item| item.required)
            .map(u64::from)
            .sum();
        let expiring_count = snapshot
            .reservations
            .iter()
            .filter(|item| expiring(item, snapshot))
            .count();
        let unknown_reserved = snapshot
            .reservations
            .iter()
            .filter(|item| item.quantity.is_none())
            .count();
        let mut sections = vec![Section::new(
            "Snapshot and scope",
            vec![
                format!("Snapshot: {}", snapshot.id),
                format!("Collected: {}", snapshot.collected_at.to_string()),
                format!("Tenant: {}", snapshot.tenant_id),
                format!("Collection status: {}", ptu_core::collection_status(snapshot)),
                format!("Subscriptions: {}", snapshot.subscriptions.iter()
                    .map(|item| format!("{} ({})", item.name, item.id)).collect::<Vec<_>>().join("; ")),
                context.unwrap_or("Original resource-group/account filters and reservation-order selection are not recorded in this saved snapshot.").into(),
                "Point-in-time inventory, not historical metrics or an authoritative billing reconciliation. Coverage estimates use selected, visible inventory. Unknown coverage is not a confirmed gap. No purchases or Azure resource changes are made.".into(),
            ], &[], vec![],
        )];
        sections.push(Section::new("Executive summary", vec![
            if snapshot.deployments.is_empty() {
                "No deployments found. Verify scope and collection permissions before drawing conclusions.".into()
            } else if coverage.unknown_deployments > 0 || !snapshot.errors.is_empty() {
                "Incomplete evidence: review unknown coverage and collection diagnostics. Zero visible reservations does not confirm that none exist.".into()
            } else {
                "Collection completed. Coverage and balances apply only to the selected inventory.".into()
            },
            review.scope_note.into(),
        ], &["Metric", "Value"], vec![
            vec!["Coverage".into(), if known_required == 0 {
                "Not available".into()
            } else {
                format!("{:.1}% ({known_covered}/{known_required} known PTU)", known_covered as f64 / known_required as f64 * 100.0)
            }],
            vec!["Deployed capacity".into(), coverage.total_required.to_string()],
            vec!["Reserved capacity".into(), format!("{}{}", snapshot.reservations.iter().filter_map(|item| item.quantity).map(u64::from).sum::<u64>(),
                if unknown_reserved > 0 { format!(" (known quantities only; {unknown_reserved} unknown)") } else { String::new() })],
            vec!["Uncovered capacity".into(), if coverage.unknown_deployments > 0 && known_required == 0 {
                "Not available".into()
            } else if coverage.unknown_deployments > 0 {
                format!("At least {} (other coverage unknown)", coverage.total_uncovered)
            } else { coverage.total_uncovered.to_string() }],
            vec!["Unallocated reserved PTU".into(), review.unallocated_ptu.map_or_else(|| "Not available".into(), |value| {
                format!("{}{value}", if review.qualified || review.unknown_reservation_balances > 0 { "Known balances only: " } else { "" })
            })],
            vec!["Deployments".into(), coverage.deployments.iter().filter(|item| item.state != CoverageState::NotEligible).count().to_string()],
            vec!["Covered PTU (including confirmed allocations in unknown coverage)".into(), coverage.total_covered.to_string()],
            vec!["Unknown coverage".into(), format!("{} deployments; {unknown_ptu} known-capacity PTU (missing capacities not counted)", coverage.unknown_deployments)],
            vec!["Reservations".into(), snapshot.reservations.len().to_string()],
            vec!["Expiring in 45 days".into(), expiring_count.to_string()],
            vec!["Fully unattached reservations in selected inventory".into(), review.fully_unattached_reservations.to_string()],
            vec!["Unknown reservation balances".into(), review.unknown_reservation_balances.to_string()],
            vec!["Collection errors / diagnostics".into(), snapshot.errors.len().to_string()],
        ]).with_summary(&[
            if known_required == 0 { "neutral" } else if known_covered == known_required { "good" } else { "warning" },
            "neutral",
            "neutral",
            if coverage.total_uncovered > 0 { "danger" } else if coverage.unknown_deployments > 0 { "warning" } else if coverage.total_required > 0 { "good" } else { "neutral" },
            if review.unallocated_ptu.is_some_and(|value| value > 0) { "warning" } else { "neutral" },
        ]));
        sections.push(
            Section::new("Recommendations", review.recommendations, &[], vec![]).with_bullets(),
        );
        if let Some(pricing) = pricing {
            Self::append_costs(&mut sections, snapshot, pricing)?;
        } else {
            sections.push(Section::new("Costs & savings", vec![
                "Cost estimates were not requested. Generate this report with --pricing published or --pricing-file PATH to include the cost summary, reservation savings comparison, cost by deployment, and pricing calculations. No prices are assumed automatically.".into(),
            ], &[], vec![]));
        }
        sections.push(regional_coverage(snapshot));
        sections.push(Section::new("Deployments", vec![
            "Deployment dates describe Azure resource creation (Azure systemData.createdAt), not provisioning completion or capacity changes. Missing metadata is unknown.".into()
        ], &["Deployment", "Subscription", "Region", "Model", "SKU", "Deployed PTU", "Covered PTU", "Coverage", "State"],
            snapshot.deployments.iter().map(|deployment| {
                let item = coverage_by_id.get(deployment.id.as_str());
                vec![
                    format!("{}\n{}\nResource group: {}\nAccount: {}\n{}{}", deployment.name, deployment.id,
                        deployment.scope.resource_group.as_deref().unwrap_or("Unknown"), deployment.account_name,
                        deployment.created_at.map_or_else(|| "Deployment date unknown".into(), |date| format!("Created: {} (Azure systemData.createdAt)", date)),
                        deployment.creation_date_warning.as_ref().map_or(String::new(), |warning| format!("\n{warning}"))),
                    subscription_label(snapshot, &deployment.scope.subscription_id),
                    deployment.region.clone(),
                    format!("{}\nVersion: {}", deployment.model.as_deref().unwrap_or("Unknown"), deployment.model_version.as_deref().unwrap_or("Unknown")),
                    deployment.sku.clone(),
                    quantity(deployment.capacity),
                    item.map_or_else(|| "Unknown".into(), |item| item.covered.to_string()),
                    format!("{}\nConfirmed uncovered: {}", item.map_or("Unknown", |item| state(&item.state)), item.map_or_else(|| "Unknown".into(), |item| {
                        if item.state == CoverageState::NotEligible { "Not applicable".into() } else { quantity(item.uncovered) }
                    })),
                    deployment.provisioning_state.clone(),
                ]
            }).collect()));
        sections.push(Section::new("Covering reservations", vec![
            "Full deployment reservation details are expanded below. Only allocations recorded by the coverage engine are shown; compatible reservations are not automatically covering reservations. Deployments without rows have no confirmed reservation allocations.".into()
        ], &["Deployment", "Reservation / ID", "Allocated PTU", "Term", "Expires"],
            coverage.allocations.iter().map(|allocation| {
                let reservation = snapshot.reservations.iter().find(|item| item.id == allocation.reservation_id);
                vec![
                    snapshot.deployments.iter().find(|item| item.id == allocation.deployment_id)
                        .map_or_else(|| allocation.deployment_id.clone(), |item| format!("{}\n{}", item.name, item.id)),
                    format!("{}\n{}", reservation.map_or("Unknown", |item| item.name.as_str()), allocation.reservation_id),
                    allocation.quantity.to_string(),
                    reservation.and_then(|item| item.term.clone()).unwrap_or_else(|| "Unknown".into()),
                    reservation.and_then(|item| item.expires_at).map_or_else(|| "Unknown".into(), |expiry| expiry.to_string()),
                ]
            }).collect()));
        sections.push(Section::new(
            "Reservations",
            vec![review.scope_note.into()],
            &[
                "Reservation / order",
                "Subscription / applied scope",
                "Region / model / SKU",
                "Reserved PTU",
                "Utilized PTU",
                "Allocated PTU",
                "Unallocated PTU",
                "Allocation evidence",
                "Term",
                "Expires",
                "Status",
                "Reported utilization",
            ],
            snapshot
                .reservations
                .iter()
                .map(|reservation| {
                    let balance = snapshot.reservation_allocation(reservation);
                    let expires = reservation
                        .expires_at
                        .map_or_else(|| "Unknown".into(), |date| date.to_string());
                    let status = if !reservation.is_available(snapshot.collected_at) {
                        "Inactive / expired"
                    } else if expiring(reservation, snapshot) {
                        "Expiring (within 45 days)"
                    } else {
                        reservation.status.as_str()
                    };
                    vec![
                        format!(
                            "{}\n{}\nOrder: {}",
                            reservation.name, reservation.id, reservation.order_id
                        ),
                        format!(
                            "{}\n{:?}: {}",
                            subscription_label(
                                snapshot,
                                &snapshot.reservation_subscription(reservation)
                            ),
                            reservation.applied_scope_type,
                            reservation
                                .applied_scopes
                                .iter()
                                .map(|scope| scope.resource_id.as_deref().unwrap_or(
                                    scope
                                        .resource_group
                                        .as_deref()
                                        .unwrap_or(&scope.subscription_id)
                                ))
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                        format!(
                            "{} / {} / {}\nModel version: {}",
                            reservation.region.as_deref().unwrap_or("Unknown"),
                            reservation.model.as_deref().unwrap_or("Unknown"),
                            reservation.sku,
                            reservation.model_version.as_deref().unwrap_or("Unknown"),
                        ),
                        quantity(reservation.quantity),
                        reservation
                            .utilization
                            .zip(reservation.quantity)
                            .map_or_else(
                                || "Unknown".into(),
                                |(value, quantity)| {
                                    let ratio = if value > 1.0 { value / 100.0 } else { value };
                                    format!("{:.0}", ratio.clamp(0.0, 1.0) * f64::from(quantity))
                                },
                            ),
                        quantity(balance.allocated_ptu),
                        format!(
                            "{}{}",
                            quantity(balance.unallocated_ptu),
                            if balance.fully_unattached {
                                "\nFully unattached in inventory"
                            } else {
                                ""
                            }
                        ),
                        balance.state.into(),
                        reservation.term.clone().unwrap_or_else(|| "Unknown".into()),
                        expires,
                        status.into(),
                        reservation.utilization.map_or_else(
                            || "Unknown".into(),
                            |value| {
                                let percent = if value > 1.0 { value } else { value * 100.0 };
                                format!("{percent}% (Azure-reported, not allocator balance)")
                            },
                        ),
                    ]
                })
                .collect(),
        ));
        let failed_subscriptions = snapshot
            .errors
            .iter()
            .filter_map(|error| error.subscription_id.as_deref())
            .collect::<std::collections::BTreeSet<_>>();
        let succeeded = snapshot
            .subscriptions
            .len()
            .saturating_sub(failed_subscriptions.len());
        sections.push(Section::new("Diagnostics", vec![
            format!("Subscriptions collected: {succeeded} / {}. Success rate: {}. Report generator version: {}. Completed: {}.",
                snapshot.subscriptions.len(),
                if snapshot.subscriptions.is_empty() { "Not available".into() } else { format!("{:.1}%", succeeded as f64 / snapshot.subscriptions.len() as f64 * 100.0) },
                env!("CARGO_PKG_VERSION"), snapshot.collected_at.to_string()),
            format!("Collection status: {}. {} error(s) / diagnostic(s), including intentionally skipped reads. Raw Azure payloads are excluded from this report.", ptu_core::collection_status(snapshot), snapshot.errors.len()),
        ], &["Collector", "Subscription / resource", "HTTP status", "Message"],
            snapshot.errors.iter().map(|error| vec![
                error.collector.clone(),
                format!("{} / {}", error.subscription_id.as_deref().unwrap_or("Not specified"), error.resource_id.as_deref().unwrap_or("Not specified")),
                error.status_code.map_or_else(|| "Not applicable".into(), |code| code.to_string()),
                error.status_code.map_or_else(|| error.message.clone(), |code| format!("Azure read failed with HTTP {code}. Response bodies omitted; inspect locally retained diagnostics if authorized.")),
            ]).collect()));
        sections.push(Section::new(
            "Coverage evidence",
            vec![],
            &["Subject", "Code", "Evidence"],
            coverage
                .evidence
                .iter()
                .chain(coverage.deployments.iter().flat_map(|item| &item.evidence))
                .map(|evidence| {
                    (
                        evidence.subject_id.as_str(),
                        evidence.code.as_str(),
                        evidence.message.as_str(),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(|(subject, code, message)| vec![subject.into(), code.into(), message.into()])
                .collect(),
        ));
        Ok(Self { sections })
    }

    fn append_costs(
        sections: &mut Vec<Section>,
        snapshot: &Snapshot,
        pricing: &Pricing,
    ) -> Result<()> {
        let estimate = pricing.estimate(snapshot).map_err(anyhow::Error::msg)?;
        let costs = &estimate.totals;
        let money = |value: f64| format!("{} {value:.2}", pricing.currency);
        let available = |value| {
            if costs.known_ptu > 0.0 {
                money(value)
            } else {
                "Unavailable".into()
            }
        };
        let partial = costs.unknown_ptu > 0.0
            || costs.missing_price_ptu > 0.0
            || costs.unpriced_covered_ptu > 0.0;
        sections.push(Section::new("Costs & savings", vec![
            format!("Estimate, not a bill. {} hours, {}. {}", pricing.hours, pricing.currency, if partial { "Partial estimate: known costs only, not estate-wide totals." } else { "At current coverage." }),
            format!("Excluded: {} PTU with unknown/ineligible coverage; {} PTU with unavailable prices; {} covered PTU with missing reservation terms or allocations.", costs.unknown_ptu, costs.missing_price_ptu, costs.unpriced_covered_ptu),
            "Potential savings use a one-year reservation for confirmed uncovered PTU with known prices. Review compatible existing unallocated reservations before purchasing. Full-term commitments still apply.".into(),
        ], &["Metric", "Estimate"], vec![
            vec!["Current cost".into(), available(costs.current_cost)],
            vec!["Potential savings (one year)".into(), available(costs.potential_savings)],
            vec!["After reservations".into(), available(costs.optimized_cost)],
            vec!["All-pay-as-you-go baseline".into(), available(costs.baseline_cost)],
            vec!["Existing coverage savings".into(), available(costs.existing_savings)],
        ]).with_summary(&[
            "neutral",
            if costs.potential_savings > 0.0 { "good" } else { "neutral" },
            if costs.potential_savings > 0.0 { "good" } else { "neutral" },
        ]));
        sections.push(Section::new("Reservation savings comparison", vec![
            format!("Scenarios cover {} confirmed uncovered PTU with known pricing. Savings are over {} modeled hours; commitments are the full purchase price, not prorated to this period.", costs.uncovered_ptu, pricing.hours)
        ], &["Reservation", "Modeled savings", "Full-term commitment"], if costs.uncovered_ptu > 0.0 {
            vec![
                vec!["One month".into(), money(costs.monthly_savings), money(costs.monthly_commitment)],
                vec!["One year".into(), money(costs.yearly_savings), money(costs.yearly_commitment)],
            ]
        } else { vec![] }));
        sections.push(Section::new(
            "Cost by deployment",
            vec![],
            &[
                "Deployment",
                "Subscription / region",
                "Coverage",
                "Current cost",
                "Potential savings (one year)",
                "Rate card",
            ],
            estimate
                .deployments
                .iter()
                .map(|deployment| {
                    let totals = &deployment.totals;
                    let resource = snapshot
                        .deployments
                        .iter()
                        .find(|item| item.id == deployment.deployment_id);
                    let coverage = snapshot
                        .coverage
                        .deployments
                        .iter()
                        .find(|item| item.deployment_id == deployment.deployment_id);
                    vec![
                        resource.map_or_else(
                            || deployment.deployment_id.clone(),
                            |item| format!("{}\n{}", item.name, item.id),
                        ),
                        resource.map_or_else(
                            || "Unknown".into(),
                            |item| {
                                format!(
                                    "{} / {}",
                                    subscription_label(snapshot, &item.scope.subscription_id),
                                    item.region
                                )
                            },
                        ),
                        coverage.map_or("Unknown", |item| state(&item.state)).into(),
                        if totals.known_ptu == 0.0 {
                            "Unavailable".into()
                        } else {
                            format!(
                                "{}{}",
                                money(totals.current_cost),
                                if totals.unpriced_covered_ptu > 0.0 {
                                    " (partial)"
                                } else {
                                    ""
                                }
                            )
                        },
                        if totals.unknown_ptu > 0.0 || totals.missing_price_ptu > 0.0 {
                            "Unavailable".into()
                        } else {
                            money(totals.potential_savings)
                        },
                        deployment
                            .rate_card_id
                            .clone()
                            .unwrap_or_else(|| "Unavailable".into()),
                    ]
                })
                .collect(),
        ));
        let source = ptu_core::pricing::source();
        sections.push(Section::new("Pricing & calculations", vec![
            format!("Source: {} (verified {}). {} This is a dated offline price snapshot, not a historical invoice or automatic online refresh.", source.url, source.verified_on, if pricing.is_edited() { "Edited rate cards; not an official price quote." } else { "Published USD retail prices." }),
            "Existing allocations use their recorded monthly or yearly term. Monthly prices are amortized over 730 hours; yearly prices over 8,760 hours. Annual prices are totals for a year, not monthly payments. Scenarios assume continuous use and renewal for the modeled period; actual calendar terms vary.".into(),
            "Current cost = priced covered PTU × term-specific effective reserved rate × hours + confirmed uncovered PTU × pay-as-you-go rate × hours. Potential savings = confirmed uncovered PTU × max(pay-as-you-go rate - effective reserved rate, 0) × hours.".into(),
            "Estimates assume unchanged capacity and coverage. They exclude unused reservation commitments, taxes, fees, and hosting. Negotiated prices may differ. No exchange-rate conversion is performed. Availability, eligibility, and cash savings are not guaranteed; existing commitments remain payable.".into(),
        ], &["Rate card", "Per PTU-hour", "Total one-month / PTU", "Total one-year / PTU"],
            ptu_core::pricing::rate_cards().iter().filter_map(|card| {
                pricing.rate_cards.get(&card.id).map(|rate| vec![
                    card.label.clone(), money(rate.hourly), money(rate.monthly), money(rate.yearly),
                ])
            }).collect()));
        Ok(())
    }

    pub fn text(&self) -> String {
        self.text_with_color(false)
    }

    pub fn terminal_text(&self) -> String {
        if color::stdout_enabled() {
            self.text_with_color(true)
        } else {
            self.text()
        }
    }

    fn text_with_color(&self, colored: bool) -> String {
        let mut output = format!(
            "{}\n",
            color::paint("PTU analysis report", Style::Heading, colored)
        );
        for section in &self.sections {
            let _ = writeln!(
                output,
                "\n{}",
                color::paint(&section.title, Style::Heading, colored)
            );
            for paragraph in &section.paragraphs {
                let _ = writeln!(output, "{}", terminal(paragraph));
            }
            if !section.headers.is_empty() {
                let _ = writeln!(
                    output,
                    "{}",
                    color::paint(section.headers.join(" | "), Style::Heading, colored)
                );
                if section.rows.is_empty() {
                    output.push_str("No entries.\n");
                }
                for row in &section.rows {
                    let _ = writeln!(
                        output,
                        "{}",
                        row.iter()
                            .enumerate()
                            .map(|(index, cell)| {
                                let text = terminal(cell).replace('\n', "; ");
                                let style = match section.summary_tones.get(index).copied() {
                                    Some("danger") => Some(Style::Error),
                                    Some("warning") => Some(Style::Warning),
                                    Some("good") => Some(Style::Success),
                                    _ => None,
                                };
                                match style {
                                    Some(style) => color::paint(text, style, colored),
                                    None => text,
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(" | ")
                    );
                }
            }
        }
        output
    }

    pub fn html(&self) -> String {
        let mut output = String::from("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>PTU analysis report</title>");
        output.push_str(include_str!("theme.html"));
        output.push_str("<style>");
        output.push_str(include_str!("report.css"));
        output.push_str("</style></head><body><main><header><div><p class=\"eyebrow\">Azure OpenAI capacity · PTU analysis report</p><h1>Reservation coverage overview</h1><p>Point-in-time capacity, reservation coverage, costs and collection evidence.</p></div><button type=\"button\" onclick=\"window.print()\">Print / Save as PDF</button></header><nav aria-label=\"Report sections\">");
        for (index, section) in self.sections.iter().enumerate() {
            let _ = write!(
                output,
                "<a href=\"#section-{index}\">{}</a>",
                escape(&section.title)
            );
        }
        output.push_str("</nav>");
        for (index, section) in self.sections.iter().enumerate() {
            let _ = write!(
                output,
                "<section aria-labelledby=\"section-{index}\"><h2 id=\"section-{index}\">{}</h2>",
                escape(&section.title)
            );
            if section.bullets {
                output.push_str("<ul class=\"recommendations\">");
            }
            for paragraph in &section.paragraphs {
                let tag = if section.bullets { "li" } else { "p" };
                let _ = write!(output, "<{tag}>{}</{tag}>", escape(paragraph));
            }
            if section.bullets {
                output.push_str("</ul><p>Review actions only: no automatic purchases, cancellations or resource changes.</p>");
            }
            if !section.summary_tones.is_empty() {
                output.push_str("<div class=\"summary-grid\">");
                for (row, tone) in section.rows.iter().zip(&section.summary_tones) {
                    let _ = write!(
                        output,
                        "<article class=\"summary-card summary-card--{tone}\"><h3>{}</h3><strong>{}</strong></article>",
                        escape(&row[0]), escape(&row[1]),
                    );
                }
                output.push_str("</div>");
            }
            let rows = &section.rows[section.summary_tones.len()..];
            if !section.headers.is_empty() && (section.summary_tones.is_empty() || !rows.is_empty())
            {
                let _ = write!(
                    output,
                    "<div class=\"table-scroll{}\"><table aria-label=\"{}\"><thead><tr>",
                    if section.headers.len() <= 2 {
                        " table-scroll--compact"
                    } else {
                        ""
                    },
                    escape(&section.title)
                );
                for header in &section.headers {
                    let _ = write!(output, "<th scope=\"col\">{}</th>", escape(header));
                }
                output.push_str("</tr></thead><tbody>");
                if rows.is_empty() {
                    let _ = write!(
                        output,
                        "<tr><td colspan=\"{}\">No entries.</td></tr>",
                        section.headers.len()
                    );
                }
                for row in rows {
                    output.push_str("<tr>");
                    for cell in row {
                        let tone = match cell.lines().next().unwrap_or("") {
                            "Covered" | "Succeeded" | "Active" => "good",
                            "Partial" | "qualified" | "Expiring (within 45 days)" => "warning",
                            "Uncovered" | "Inactive / expired" | "Failed" => "danger",
                            _ => "neutral",
                        };
                        let _ = write!(output, "<td class=\"value--{tone}\">{}</td>", escape(cell));
                    }
                    output.push_str("</tr>");
                }
                output.push_str("</tbody></table></div>");
            }
            output.push_str("</section>");
        }
        output.push_str("<footer>PTU Reservation Monitor · Standalone report · No live Azure connection or automatic refresh</footer></main></body></html>\n");
        output
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(crate) fn terminal(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}
