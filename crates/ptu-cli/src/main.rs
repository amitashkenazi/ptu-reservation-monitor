#[cfg(test)]
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use ptu_azure::AzureAuth;
use ptu_store::{SnapshotStore, StoreArgs};
use tracing::Instrument;
use uuid::Uuid;

mod color;
mod guided;
mod report;
use color::Style;

#[derive(Parser)]
#[command(
    name = "ptu",
    version,
    about = "PTU Reservation Monitor: Azure PTU inventory, analysis and reporting"
)]
struct Cli {
    #[command(flatten)]
    storage: StoreArgs,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Collect an Azure inventory snapshot.
    Collect(CollectArgs),
    /// Scan Azure, print findings, and write a standalone printable HTML report.
    Analyze(AnalyzeArgs),
    /// Print a saved coverage report and optionally write printable HTML.
    Report(ReportArgs),
    /// List or inspect stored snapshots.
    Snapshots(SnapshotsArgs),
}

#[derive(Args)]
struct CollectArgs {
    #[command(flatten)]
    scope: CollectionArgs,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct AnalyzeArgs {
    /// Select tenant, subscriptions and reservation mode interactively (default without a scope).
    #[arg(long)]
    guided: bool,
    #[command(flatten)]
    scope: CollectionArgs,
    #[command(flatten)]
    output: report::Options,
}

impl AnalyzeArgs {
    fn needs_guidance(&self) -> bool {
        self.guided || (self.scope.subscription.is_empty() && !self.scope.all_subscriptions)
    }
}

#[derive(Clone, Args)]
struct CollectionArgs {
    #[arg(long, env = "AZURE_TENANT_ID")]
    tenant: Option<String>,
    #[arg(
        long = "subscription",
        value_name = "ID_OR_NAME",
        env = "AZURE_SUBSCRIPTION_ID",
        conflicts_with = "all_subscriptions"
    )]
    subscription: Vec<String>,
    /// Explicitly collect every enabled subscription visible in the tenant.
    #[arg(long)]
    all_subscriptions: bool,
    /// Limit account discovery to this resource group in one selected subscription.
    #[arg(long, requires = "subscription", conflicts_with = "all_subscriptions")]
    resource_group: Option<String>,
    /// Read only this Cognitive Services account in the selected resource group.
    #[arg(long, requires = "resource_group")]
    account: Option<String>,
    /// Skip all reservation APIs; reservation coverage will be unknown.
    #[arg(long)]
    inventory_only: bool,
    /// Read reservations only from these order UUIDs, without tenant-wide order discovery.
    #[arg(long, value_name = "ORDER_UUID", conflicts_with = "inventory_only")]
    reservation_order: Vec<Uuid>,
    /// Retain raw Azure response payloads locally for troubleshooting.
    #[arg(long)]
    retain_raw: bool,
}

impl CollectionArgs {
    fn validate(&self) -> Result<()> {
        if self.subscription.is_empty() && !self.all_subscriptions {
            bail!(
                "select --subscription <ID_OR_NAME> or explicitly opt in with --all-subscriptions"
            );
        }
        if self.all_subscriptions && !self.subscription.is_empty() {
            bail!("--all-subscriptions cannot be combined with --subscription");
        }
        self.options().validate(self.subscription.len())?;
        Ok(())
    }

    fn options(&self) -> ptu_azure::CollectionOptions {
        ptu_azure::CollectionOptions {
            resource_group: self.resource_group.clone(),
            account: self.account.clone(),
            inventory_only: self.inventory_only,
            reservation_orders: self.reservation_order.iter().map(Uuid::to_string).collect(),
            retain_raw: self.retain_raw,
        }
    }
}

#[derive(Args)]
struct ReportArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
    /// Read this exact saved snapshot instead of the latest snapshot.
    #[arg(long)]
    snapshot: Option<Uuid>,
    #[command(flatten)]
    output: report::Options,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    Csv,
}

#[derive(Args)]
struct SnapshotsArgs {
    #[command(subcommand)]
    command: Option<SnapshotsCommand>,
    #[arg(long, default_value_t = 50)]
    limit: u32,
}

#[derive(Subcommand)]
enum SnapshotsCommand {
    Show { id: Uuid },
    Delete { id: Uuid },
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}",
                color::stderr(format!("Error: {error:?}"), Style::Error)
            );
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let mut cli = Cli::parse();
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into());
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(color::stderr_enabled())
        .with_env_filter(filter)
        .init();
    match &cli.command {
        Command::Collect(args) => {
            args.scope.validate()?;
        }
        Command::Analyze(args) if !args.needs_guidance() => args.scope.validate()?,
        _ => {}
    }
    let pricing = match &cli.command {
        Command::Analyze(args) => {
            args.output.validate_default_directory()?;
            args.output.validate()?
        }
        Command::Report(args) => {
            if args.output.overwrite && args.output.html.is_none() {
                bail!("--overwrite requires --html for saved reports");
            }
            let pricing = args.output.validate()?;
            if pricing.is_some() && args.format == OutputFormat::Csv {
                bail!("pricing is not supported for deployment CSV; use text or JSON");
            }
            pricing
        }
        _ => None,
    };
    let output = match &cli.command {
        Command::Analyze(args) => Some(&args.output),
        Command::Report(args) => Some(&args.output),
        _ => None,
    };
    if let Some(output) = output {
        output.reject_database_path(&cli.storage.database)?;
    }
    if let Command::Analyze(args) = &mut cli.command {
        if args.needs_guidance() {
            guided::run(&mut args.scope).await?;
        }
    }
    if matches!(&cli.command, Command::Collect(_) | Command::Analyze(_)) {
        eprintln!(
            "{}",
            color::stderr(
                format!(
                    "Local snapshot database: {}",
                    cli.storage.database.display()
                ),
                Style::Heading
            )
        );
    }
    let store = cli.storage.open().await?;

    match cli.command {
        Command::Collect(args) => collect(store, args, false).await.map(|_| ()),
        Command::Analyze(args) => analyze(store, args, pricing.as_ref()).await,
        Command::Report(args) => report(store, args, pricing.as_ref()).await,
        Command::Snapshots(args) => snapshots(store, args).await,
    }
}

async fn analyze(
    store: SnapshotStore,
    args: AnalyzeArgs,
    pricing: Option<&ptu_core::pricing::Pricing>,
) -> Result<()> {
    let context = format!(
        "Resource group: {}; account: {}; reservation scope: {}.",
        args.scope
            .resource_group
            .as_deref()
            .unwrap_or("all in selected subscriptions"),
        args.scope
            .account
            .as_deref()
            .unwrap_or("all in selected scope"),
        if args.scope.inventory_only {
            "intentionally skipped (inventory only)".to_owned()
        } else if args.scope.reservation_order.is_empty() {
            "all orders visible to the signed-in identity".to_owned()
        } else {
            args.scope
                .reservation_order
                .iter()
                .map(Uuid::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    let inventory_only = args.scope.inventory_only;
    let snapshot = collect(
        store,
        CollectArgs {
            scope: args.scope,
            json: false,
        },
        true,
    )
    .await?;
    finish_analysis(&snapshot, &args.output, &context, pricing, inventory_only)
}

fn finish_analysis(
    snapshot: &ptu_core::Snapshot,
    output: &report::Options,
    context: &str,
    pricing: Option<&ptu_core::pricing::Pricing>,
    inventory_only: bool,
) -> Result<()> {
    finish_analysis_to(
        snapshot,
        output,
        context,
        pricing,
        inventory_only,
        &mut std::io::stdout().lock(),
    )
}

fn finish_analysis_to(
    snapshot: &ptu_core::Snapshot,
    output: &report::Options,
    context: &str,
    pricing: Option<&ptu_core::pricing::Pricing>,
    inventory_only: bool,
    writer: &mut impl std::io::Write,
) -> Result<()> {
    let findings = report::Analysis::new(snapshot, Some(context), pricing)?;
    let path = output.html_path(snapshot.id);
    report::write_html(&path, &findings.html(), output.overwrite)
        .with_context(|| format!("snapshot {} was saved, but HTML report failed", snapshot.id))?;
    let summary = analysis_summary(snapshot, &path, inventory_only).with_context(|| {
        format!(
            "snapshot {} and HTML report {} were saved, but completion summary failed",
            snapshot.id,
            path.display()
        )
    })?;
    writer
        .write_all(findings.terminal_text().as_bytes())
        .and_then(|()| writer.write_all(summary.as_bytes()))
        .with_context(|| {
            format!(
                "snapshot {} and HTML report {} were saved, but terminal output failed",
                snapshot.id,
                path.display()
            )
        })?;
    if ptu_core::has_unexpected_collection_errors(snapshot, inventory_only) {
        bail!("snapshot {} and partial report {} were saved with unexpected collection errors; inspect diagnostics", snapshot.id, path.display());
    }
    Ok(())
}

fn analysis_summary(
    snapshot: &ptu_core::Snapshot,
    path: &std::path::Path,
    inventory_only: bool,
) -> Result<String> {
    use std::fmt::Write as _;

    let unexpected = ptu_core::has_unexpected_collection_errors(snapshot, inventory_only);
    let (status, style) = if unexpected {
        (
            "Partial; unexpected collection errors require review",
            Style::Warning,
        )
    } else if inventory_only {
        (
            "Completed (inventory-only); reservation coverage unknown",
            Style::Warning,
        )
    } else if snapshot.deployments.is_empty() {
        ("Completed; no PTU deployments found", Style::Warning)
    } else {
        ("Completed", Style::Success)
    };
    let coverage = &snapshot.coverage;
    let uncovered = if inventory_only || snapshot.deployments.is_empty() {
        "Not available".to_owned()
    } else if coverage.unknown_deployments > 0 {
        if coverage.total_uncovered > 0 {
            format!("At least {} PTU", coverage.total_uncovered)
        } else {
            "Not available".to_owned()
        }
    } else {
        format!("{} PTU", coverage.total_uncovered)
    };
    let capacity: u64 = snapshot
        .deployments
        .iter()
        .filter_map(|item| item.capacity)
        .map(u64::from)
        .sum();
    let mut summary = format!("\n{}\n", color::stdout("Analysis summary", Style::Heading));
    let _ = writeln!(summary, "Status: {}", color::stdout(status, style));
    let _ = writeln!(summary, "Snapshot: {}", snapshot.id);
    let _ = writeln!(
        summary,
        "Subscriptions: {} | PTU deployments: {} | Reservations: {}",
        snapshot.subscriptions.len(),
        snapshot.deployments.len(),
        snapshot.reservations.len()
    );
    let _ = writeln!(
        summary,
        "Deployed PTU: {capacity} (known capacities) | Confirmed covered PTU: {}",
        coverage.total_covered
    );
    let _ = writeln!(
        summary,
        "Uncovered capacity: {uncovered} | Unknown coverage: {} deployments",
        coverage.unknown_deployments
    );
    let _ = writeln!(
        summary,
        "Diagnostics: {} (including intentionally skipped reads)",
        snapshot.errors.len()
    );
    if snapshot.deployments.is_empty() {
        let _ = writeln!(
            summary,
            "{}",
            color::stdout(
                "No PTU deployments found; verify scope before drawing coverage conclusions.",
                Style::Warning
            )
        );
    }
    let absolute = path
        .canonicalize()
        .context("resolving generated HTML report path")?;
    let url = url::Url::from_file_path(&absolute)
        .map_err(|()| anyhow::anyhow!("could not create a file URL for {}", absolute.display()))?;
    let _ = writeln!(
        summary,
        "\nHTML report: {}",
        color::hyperlink(&url, color::stdout_enabled())
    );
    Ok(summary)
}

async fn collect(
    store: SnapshotStore,
    args: CollectArgs,
    analysis: bool,
) -> Result<ptu_core::Snapshot> {
    args.scope.validate()?;
    let execution_id = Uuid::new_v4();
    let started = Instant::now();
    async {
        tracing::info!(event = "collection_started", "Starting collection");
        let result = tokio::select! {
            result = collect_once(&store, args, started, analysis) => result,
            signal = termination_signal() => {
                signal?;
                bail!("collection interrupted by termination signal")
            }
        };
        if let Err(error) = &result {
            tracing::error!(
                event = "collection_failed",
                outcome = "failed",
                elapsed_seconds = started.elapsed().as_secs_f64(),
                error = %error,
                "Collection did not complete successfully"
            );
        }
        result
    }
    .instrument(tracing::info_span!("collection", %execution_id))
    .await
}

async fn termination_signal() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn collect_once(
    store: &SnapshotStore,
    args: CollectArgs,
    started: Instant,
    analysis: bool,
) -> Result<ptu_core::Snapshot> {
    let options = args.scope.options();
    let auth = AzureAuth::select(
        args.scope.tenant.as_deref(),
        &args.scope.subscription,
        args.scope.all_subscriptions,
    )
    .await?;
    let tenant = auth.tenant_id().to_owned();
    let selected = auth
        .subscriptions()
        .iter()
        .map(|subscription| format!("{} ({})", subscription.name, subscription.id))
        .collect::<Vec<_>>();
    eprintln!(
        "{}",
        color::stderr(
            format!(
                "Read-only collection: tenant {} subscriptions: {}",
                tenant,
                selected.join(", ")
            ),
            Style::Heading
        )
    );
    eprintln!(
        "resource_group={} account={} reservations={} retain_raw={}",
        options
            .resource_group
            .as_deref()
            .unwrap_or("all in selected subscriptions"),
        options
            .account
            .as_deref()
            .unwrap_or("all in selected scope"),
        !options.inventory_only,
        options.retain_raw,
    );
    if !options.inventory_only {
        eprintln!(
            "Reservation scope: {}",
            if options.reservation_orders.is_empty() {
                "all orders visible to the signed-in identity".into()
            } else {
                options.reservation_orders.join(", ")
            }
        );
    }
    let progress: Option<ptu_azure::ProgressReporter> = if analysis {
        Some(std::sync::Arc::new(|stage, message| {
            eprintln!(
                "{}",
                color::stderr(
                    format!("[{stage}] {}", report::terminal(&message)),
                    Style::Heading
                )
            );
        }))
    } else {
        None
    };
    let snapshot = ptu_azure::collect_snapshot_with_progress(auth, options, progress).await?;
    if analysis {
        persist_collection(store, &snapshot, &args, started).await?;
    } else {
        complete_collection(store, &snapshot, &args, started).await?;
    }
    Ok(snapshot)
}

async fn complete_collection(
    store: &SnapshotStore,
    snapshot: &ptu_core::Snapshot,
    args: &CollectArgs,
    started: Instant,
) -> Result<()> {
    persist_collection(store, snapshot, args, started).await?;
    print_collection(snapshot, args)?;
    Ok(())
}

async fn persist_collection(
    store: &SnapshotStore,
    snapshot: &ptu_core::Snapshot,
    args: &CollectArgs,
    started: Instant,
) -> Result<()> {
    store.save(snapshot).await?;
    let degraded = ptu_core::has_unexpected_collection_errors(snapshot, args.scope.inventory_only);
    tracing::info!(
        event = "collection_completed",
        outcome = if degraded { "degraded" } else { "completed" },
        snapshot_id = %snapshot.id,
        elapsed_seconds = started.elapsed().as_secs_f64(),
        subscriptions = snapshot.subscriptions.len(),
        deployments = snapshot.deployments.len(),
        reservations = snapshot.reservations.len(),
        errors = snapshot.errors.len(),
        "Snapshot persisted"
    );
    Ok(())
}

fn print_collection(snapshot: &ptu_core::Snapshot, args: &CollectArgs) -> Result<()> {
    if args.json {
        println!("{}", serde_json::to_string_pretty(snapshot)?);
    } else {
        println!(
            "{}",
            color::stdout(
                format!(
            "{} subscriptions={} deployments={} reservations={} errors={} covered={}/{} unknown={}",
            snapshot.id,
            snapshot.subscriptions.len(),
            snapshot.deployments.len(),
            snapshot.reservations.len(),
            snapshot.errors.len(),
            snapshot.coverage.total_covered,
            snapshot.coverage.total_required,
            snapshot.coverage.unknown_deployments,
        ),
                if snapshot.errors.is_empty() {
                    Style::Success
                } else {
                    Style::Warning
                }
            )
        );
    }
    Ok(())
}

async fn report(
    store: SnapshotStore,
    args: ReportArgs,
    pricing: Option<&ptu_core::pricing::Pricing>,
) -> Result<()> {
    let snapshot = if let Some(id) = args.snapshot {
        store
            .get(id)
            .await?
            .with_context(|| format!("snapshot {id} was not found"))?
    } else {
        store
            .latest()
            .await?
            .context("no snapshots found; run `ptu collect` before requesting a report")?
    };
    let findings = report::Analysis::new(&snapshot, None, pricing)?;
    if let Some(path) = &args.output.html {
        report::write_html(path, &findings.html(), args.output.overwrite)?;
        eprintln!(
            "{}",
            color::stderr(
                format!("HTML report: {} (snapshot {})", path.display(), snapshot.id),
                Style::Success
            )
        );
    }
    match args.format {
        OutputFormat::Json => {
            let mut report = serde_json::to_value(&snapshot.coverage)?;
            report["reservationReview"] = serde_json::to_value(snapshot.coverage_review())?;
            report["reservationBalances"] = serde_json::json!(snapshot
                .reservations
                .iter()
                .map(|reservation| {
                    serde_json::json!({
                        "reservationId": reservation.id,
                        "name": reservation.name,
                        "appliedScopeType": reservation.applied_scope_type,
                        "appliedScopes": reservation.applied_scopes,
                        "allocation": snapshot.reservation_allocation(reservation),
                    })
                })
                .collect::<Vec<_>>());
            report["deploymentMetadata"] = serde_json::json!(snapshot.deployments.iter().map(|deployment| {
                serde_json::json!({
                    "deploymentId": deployment.id,
                    "createdAt": deployment.created_at,
                    "creationDateSource": deployment.created_at.map(|_| "Azure systemData.createdAt"),
                    "creationDateWarning": deployment.creation_date_warning,
                })
            }).collect::<Vec<_>>());
            if let Some(pricing) = pricing {
                report["costEstimate"] =
                    serde_json::to_value(pricing.estimate(&snapshot).map_err(anyhow::Error::msg)?)?;
                report["pricing"] = serde_json::to_value(pricing)?;
                report["priceSource"] = serde_json::to_value(ptu_core::pricing::source())?;
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        OutputFormat::Csv => {
            println!("deployment_id,state,required,covered,uncovered,created_at,creation_date_source,creation_date_warning");
            for deployment in &snapshot.coverage.deployments {
                let metadata = snapshot
                    .deployments
                    .iter()
                    .find(|item| item.id == deployment.deployment_id);
                println!(
                    "{},{:?},{},{},{},{},{},{}",
                    csv(&deployment.deployment_id),
                    deployment.state,
                    deployment
                        .required
                        .map_or(String::new(), |value| value.to_string()),
                    deployment.covered,
                    deployment
                        .uncovered
                        .map_or(String::new(), |value| value.to_string()),
                    metadata
                        .and_then(|item| item.created_at)
                        .map_or(String::new(), |value| value.to_string()),
                    if metadata.is_some_and(|item| item.created_at.is_some()) {
                        "Azure systemData.createdAt"
                    } else {
                        "Deployment date unknown"
                    },
                    csv(metadata
                        .and_then(|item| item.creation_date_warning.as_deref())
                        .unwrap_or("")),
                );
            }
        }
        OutputFormat::Text => {
            if args.output.html.is_some() || pricing.is_some() || args.snapshot.is_some() {
                print!("{}", findings.terminal_text());
                return Ok(());
            }
            println!(
                "{}",
                color::stdout(format!("Snapshot: {}", snapshot.id), Style::Heading)
            );
            println!("Collected: {}", snapshot.collected_at);
            println!(
                "Coverage: {}/{} PTUs ({:.1}%)",
                snapshot.coverage.total_covered,
                snapshot.coverage.total_required,
                percentage(
                    snapshot.coverage.total_covered,
                    snapshot.coverage.total_required
                )
            );
            println!("Uncovered: {} PTUs", snapshot.coverage.total_uncovered);
            println!(
                "Unknown deployments: {}",
                snapshot.coverage.unknown_deployments
            );
            println!("Collection errors: {}", snapshot.errors.len());
            let review = snapshot.coverage_review();
            println!(
                "Unallocated reserved PTUs in selected inventory: {}{}",
                if review.qualified || review.unknown_reservation_balances > 0 {
                    "Known balances only: "
                } else {
                    ""
                },
                review
                    .unallocated_ptu
                    .map_or_else(|| "Not available".into(), |quantity| quantity.to_string())
            );
            println!(
                "Fully unattached reservations in selected inventory: {}",
                review.fully_unattached_reservations
            );
            println!("{}", review.scope_note);
            println!(
                "{}",
                color::stdout(
                    "Recommendations (review only; no Azure changes):",
                    Style::Heading
                )
            );
            for recommendation in &review.recommendations {
                println!("  - {recommendation}");
            }
            for reservation in &snapshot.reservations {
                let allocation = snapshot.reservation_allocation(reservation);
                println!(
                    "  Reservation {}: allocated {}, unallocated {} ({})",
                    reservation.id,
                    allocation
                        .allocated_ptu
                        .map_or_else(|| "Not available".into(), |q| q.to_string()),
                    allocation
                        .unallocated_ptu
                        .map_or_else(|| "Not available".into(), |q| q.to_string()),
                    allocation.state
                );
            }
            println!("{}", color::stdout("Deployment dates (Azure resource creation, not provisioning completion or capacity changes):", Style::Heading));
            for deployment in &snapshot.deployments {
                println!(
                    "  {}: {}",
                    deployment.id,
                    deployment.created_at.map_or_else(
                        || "Deployment date unknown".into(),
                        |value| format!("{} (Azure systemData.createdAt)", value)
                    )
                );
                if let Some(warning) = &deployment.creation_date_warning {
                    println!("    {warning}");
                }
            }
            for deployment in snapshot
                .coverage
                .deployments
                .iter()
                .filter(|deployment| deployment.uncovered.unwrap_or(0) > 0)
            {
                println!(
                    "  {}: {}/{} covered",
                    deployment.deployment_id,
                    deployment.covered,
                    deployment
                        .required
                        .map_or_else(|| "unknown".into(), |value| value.to_string())
                );
            }
        }
    }
    Ok(())
}

async fn snapshots(store: SnapshotStore, args: SnapshotsArgs) -> Result<()> {
    match args.command {
        Some(SnapshotsCommand::Show { id }) => {
            let snapshot = store
                .get(id)
                .await?
                .with_context(|| format!("snapshot {id} was not found"))?;
            println!("{}", serde_json::to_string_pretty(&snapshot)?);
        }
        Some(SnapshotsCommand::Delete { id }) => {
            if !store.delete(id).await? {
                bail!("snapshot {id} was not found");
            }
            println!("{}", color::stdout(format!("deleted {id}"), Style::Success));
        }
        None => {
            if args.limit == 0 {
                bail!("--limit must be greater than zero");
            }
            for snapshot in store.list(args.limit).await? {
                println!(
                    "{} {} subscriptions={} deployments={} reservations={} errors={} covered={}/{}",
                    snapshot.id,
                    snapshot.collected_at,
                    snapshot
                        .subscriptions
                        .iter()
                        .map(|subscription| format!("{}:{}", subscription.name, subscription.id))
                        .collect::<Vec<_>>()
                        .join(";"),
                    snapshot.deployment_count,
                    snapshot.reservation_count,
                    snapshot.error_count,
                    snapshot.total_covered,
                    snapshot.total_required
                );
            }
        }
    }
    Ok(())
}

fn csv(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn percentage(covered: u32, required: u32) -> f64 {
    if required == 0 {
        100.0
    } else {
        f64::from(covered) / f64::from(required) * 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collect_preserves_local_partial_snapshot_success_contract() {
        let store = SnapshotStore::in_memory().await.unwrap();
        let cli = Cli::try_parse_from(["ptu", "collect", "--subscription", "sub"]).unwrap();
        let Command::Collect(args) = cli.command else {
            unreachable!()
        };
        let snapshot = ptu_core::Snapshot::new(
            "tenant",
            vec![],
            vec![],
            vec![],
            vec![ptu_core::CollectionError {
                collector: "cognitive-accounts".into(),
                subscription_id: Some("sub".into()),
                resource_id: None,
                message: "Read denied".into(),
                status_code: Some(403),
                raw: serde_json::Value::Null,
            }],
        );
        complete_collection(&store, &snapshot, &args, Instant::now())
            .await
            .unwrap();
        assert_eq!(store.get(snapshot.id).await.unwrap(), Some(snapshot));
    }

    #[tokio::test]
    async fn analysis_reports_exact_persisted_snapshot_before_returning_partial_failure() {
        let store = SnapshotStore::in_memory().await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        for (inventory_only, unexpected) in [(false, false), (false, true), (true, false)] {
            let path = directory
                .path()
                .join(format!("report {inventory_only}-{unexpected} #.html"));
            let mut arguments = vec!["ptu", "analyze", "--subscription", "sub", "--html"];
            arguments.push(path.to_str().unwrap());
            if inventory_only {
                arguments.push("--inventory-only");
            }
            let cli = Cli::try_parse_from(arguments).unwrap();
            let Command::Analyze(args) = cli.command else {
                unreachable!()
            };
            let errors = if unexpected || inventory_only {
                vec![ptu_core::CollectionError {
                    collector: if inventory_only {
                        "reservation-orders"
                    } else {
                        "cognitive-accounts"
                    }
                    .into(),
                    subscription_id: Some("sub".into()),
                    resource_id: None,
                    message: if inventory_only {
                        ptu_core::INVENTORY_ONLY_DIAGNOSTIC
                    } else {
                        "Access denied"
                    }
                    .into(),
                    status_code: if inventory_only { None } else { Some(403) },
                    raw: serde_json::Value::Null,
                }]
            } else {
                vec![]
            };
            let snapshot =
                ptu_core::Snapshot::new("selected-tenant", vec![], vec![], vec![], errors);
            let collection = CollectArgs {
                scope: args.scope,
                json: false,
            };
            persist_collection(&store, &snapshot, &collection, Instant::now())
                .await
                .unwrap();
            let mut newer = ptu_core::Snapshot::new("other-tenant", vec![], vec![], vec![], vec![]);
            newer.collected_at = snapshot.collected_at + std::time::Duration::from_secs(1);
            store.save(&newer).await.unwrap();
            let mut text = Vec::new();
            let result = finish_analysis_to(
                &snapshot,
                &args.output,
                "explicit run scope",
                None,
                inventory_only,
                &mut text,
            );
            assert_eq!(result.is_err(), unexpected);
            let html = std::fs::read_to_string(&path).unwrap();
            let text = String::from_utf8(text).unwrap();
            let summary = text.rsplit("Analysis summary").next().unwrap();
            assert!(summary.contains("Subscriptions: 0 | PTU deployments: 0 | Reservations: 0"));
            assert!(summary.contains("Uncovered capacity: Not available"));
            assert!(summary.contains(if unexpected {
                "Partial; unexpected collection errors"
            } else if inventory_only {
                "Completed (inventory-only); reservation coverage unknown"
            } else {
                "Completed; no PTU deployments found"
            }));
            let link = text
                .lines()
                .last()
                .unwrap()
                .strip_prefix("HTML report: ")
                .unwrap();
            assert!(link.contains("%20"));
            assert!(link.contains("%23"));
            assert_eq!(
                url::Url::parse(link).unwrap().to_file_path().unwrap(),
                path.canonicalize().unwrap()
            );
            for output in [&html, &text] {
                assert!(output.contains(&snapshot.id.to_string()));
                assert!(!output.contains(&newer.id.to_string()));
                assert!(output.contains("explicit run scope"));
                assert!(!output.contains("other-tenant"));
            }
            if let Err(error) = result {
                assert!(error.to_string().contains("partial report"));
                assert!(error.to_string().contains(&snapshot.id.to_string()));
            }
            assert_eq!(store.get(snapshot.id).await.unwrap(), Some(snapshot));
        }
    }

    #[test]
    fn report_write_failure_identifies_the_saved_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing/report.html");
        let cli = Cli::try_parse_from([
            "ptu",
            "analyze",
            "--subscription",
            "sub",
            "--html",
            missing.to_str().unwrap(),
        ])
        .unwrap();
        let Command::Analyze(args) = cli.command else {
            unreachable!()
        };
        let snapshot = ptu_core::Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
        let error = finish_analysis_to(
            &snapshot,
            &args.output,
            "scope",
            None,
            false,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(error.to_string().contains(&snapshot.id.to_string()));
        assert!(error.to_string().contains("HTML report failed"));
        assert!(!missing.exists());
    }

    #[test]
    fn analysis_defaults_to_a_snapshot_specific_html_path_without_pricing() {
        let cli = Cli::try_parse_from(["ptu", "analyze", "--subscription", "sub"]).unwrap();
        let Command::Analyze(args) = cli.command else {
            unreachable!()
        };
        assert!(args.output.validate().unwrap().is_none());
        let id = Uuid::new_v4();
        assert_eq!(
            args.output.html_path(id),
            PathBuf::from(format!("ptu-report-{id}.html"))
        );
    }

    #[test]
    fn completion_summary_does_not_report_unknown_coverage_as_zero_uncovered() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("report.html");
        std::fs::write(&path, "report").unwrap();
        let mut snapshot = ptu_core::Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
        snapshot.deployments.push(
            serde_json::from_value(serde_json::json!({
                "id":"dep", "name":"PTU deployment", "accountId":"account", "accountName":"aoai",
                "scope":{"subscriptionId":"sub"}, "region":"eastus", "sku":"ProvisionedManaged",
                "capacity":25, "provisioningState":"Succeeded"
            }))
            .unwrap(),
        );
        snapshot.coverage.unknown_deployments = 1;
        let summary = analysis_summary(&snapshot, &path, false).unwrap();
        assert!(summary.contains("Deployed PTU: 25"));
        assert!(summary.contains("Uncovered capacity: Not available"));
        assert!(summary.contains("Unknown coverage: 1 deployments"));
        snapshot.coverage.total_uncovered = 10;
        assert!(analysis_summary(&snapshot, &path, false)
            .unwrap()
            .contains("Uncovered capacity: At least 10 PTU"));
    }

    #[test]
    fn stdout_failure_does_not_discard_completed_html() {
        struct BrokenPipe;
        impl std::io::Write for BrokenPipe {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("report.html");
        let cli = Cli::try_parse_from([
            "ptu",
            "analyze",
            "--subscription",
            "sub",
            "--html",
            path.to_str().unwrap(),
        ])
        .unwrap();
        let Command::Analyze(args) = cli.command else {
            unreachable!()
        };
        let snapshot = ptu_core::Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
        let error = finish_analysis_to(
            &snapshot,
            &args.output,
            "scope",
            None,
            false,
            &mut BrokenPipe,
        )
        .unwrap_err();
        assert!(error.to_string().contains("terminal output failed"));
        assert!(std::fs::read_to_string(path)
            .unwrap()
            .contains(&snapshot.id.to_string()));
    }

    fn validate_collection(arguments: &[&str]) -> bool {
        match Cli::try_parse_from(arguments) {
            Ok(Cli {
                command: Command::Collect(args),
                ..
            }) => args.scope.validate().is_ok(),
            _ => false,
        }
    }

    #[test]
    fn collection_requires_explicit_subscription_consent() {
        assert!(!validate_collection(&["ptu", "collect"]));
        assert!(validate_collection(&[
            "ptu",
            "collect",
            "--subscription",
            "Production"
        ]));
        assert!(validate_collection(&[
            "ptu",
            "collect",
            "--all-subscriptions"
        ]));
        assert!(!validate_collection(&[
            "ptu",
            "collect",
            "--subscription",
            "Production",
            "--all-subscriptions"
        ]));
    }

    #[test]
    fn collection_flags_are_consistent_on_collect_and_analyze() {
        for command in ["collect", "analyze"] {
            let args = vec![
                "ptu",
                command,
                "--subscription",
                "sub",
                "--resource-group",
                "rg",
                "--account",
                "aoai",
                "--inventory-only",
                "--retain-raw",
            ];
            let cli = Cli::try_parse_from(args).unwrap();
            let scope = match cli.command {
                Command::Collect(args) => args.scope,
                Command::Analyze(args) => args.scope,
                _ => unreachable!(),
            };
            let options = scope.options();
            assert_eq!(options.resource_group.as_deref(), Some("rg"));
            assert_eq!(options.account.as_deref(), Some("aoai"));
            assert!(options.inventory_only);
            assert!(options.retain_raw);
        }
        assert!(Cli::try_parse_from(["ptu", "collect", "--account", "aoai"]).is_err());
        assert!(Cli::try_parse_from([
            "ptu",
            "collect",
            "--subscription",
            "sub",
            "--inventory-only",
            "--reservation-order",
            "00000000-0000-0000-0000-000000000001"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "ptu",
            "collect",
            "--subscription",
            "sub",
            "--reservation-order",
            "invalid"
        ])
        .is_err());
    }

    #[test]
    fn repeated_subscription_flags_preserve_explicit_subset_and_tenant() {
        for command in ["collect", "analyze"] {
            let cli = Cli::try_parse_from([
                "ptu",
                command,
                "--tenant",
                "tenant",
                "--subscription",
                "a",
                "--subscription",
                "c",
                "--inventory-only",
            ])
            .unwrap();
            let scope = match cli.command {
                Command::Collect(args) => args.scope,
                Command::Analyze(args) => args.scope,
                _ => unreachable!(),
            };
            assert_eq!(scope.subscription, ["a", "c"]);
            assert_eq!(scope.tenant.as_deref(), Some("tenant"));
            assert!(scope.validate().is_ok());
        }
    }
}
