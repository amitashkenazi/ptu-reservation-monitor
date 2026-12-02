use std::{fs, process::Command};

use ptu_core::{Snapshot, Subscription};
use ptu_store::SnapshotStore;
use serde_json::Value;

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ptu"));
    for name in [
        "PTU_STORE",
        "PTU_DATABASE",
        "PTU_BLOB_ACCOUNT",
        "PTU_BLOB_CONTAINER",
        "PTU_AUTH",
        "AZURE_CLIENT_ID",
        "AZURE_TENANT_ID",
        "AZURE_SUBSCRIPTION_ID",
    ] {
        command.env_remove(name);
    }
    command
}

fn sample() -> Snapshot {
    Snapshot::new(
        "report-tenant",
        vec![Subscription {
            id: "sub".into(),
            name: "Production".into(),
        }],
        vec![serde_json::from_value(serde_json::json!({
            "id":"dep","name":"production <script>alert('x')</script>",
            "accountId":"account","accountName":"aoai",
            "scope":{"subscriptionId":"sub","resourceGroup":"ai"},
            "region":"eastus","sku":"ProvisionedManaged","capacity":100,
            "model":"gpt-4","provisioningState":"Succeeded",
            "createdAt":"2026-01-02T03:04:05Z","raw":{"secret":"NEVER_EMBED_RAW"}
        }))
        .unwrap()],
        vec![serde_json::from_value(serde_json::json!({
            "id":"reservation","orderId":"order","name":"Reserved capacity",
            "reservedResourceType":"OpenAIPTU","appliedScopeType":"shared",
            "appliedScopes":[],"region":"eastus","sku":"ProvisionedManaged",
            "model":"gpt-4","quantity":60,"term":"P1M","status":"Succeeded",
            "raw":{"secret":"NEVER_EMBED_RAW"}
        }))
        .unwrap()],
        vec![],
    )
}

#[test]
fn delivery_snapshot_and_documented_pricing_match_the_domain_engine() {
    let fixture: Snapshot =
        serde_json::from_str(include_str!("../../../tests/fixtures/report-snapshot.json")).unwrap();
    let calculated = ptu_core::calculate_coverage(
        &fixture.deployments,
        &fixture.reservations,
        fixture.collected_at,
    );
    assert_eq!(calculated.allocations, fixture.coverage.allocations);
    assert_eq!(calculated.total_covered, fixture.coverage.total_covered);
    assert_eq!(calculated.total_uncovered, fixture.coverage.total_uncovered);
    let documentation = include_str!("../../../docs/pricing.md");
    let example = documentation
        .split_once("```json\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let pricing = ptu_core::pricing::Pricing::from_json(example).unwrap();
    assert!(pricing.estimate(&fixture).is_ok());
}

fn html_section<'a>(html: &'a str, title: &str) -> &'a str {
    let start = html.find(&format!(">{title}</h2>")).unwrap();
    let end = html[start..].find("</section>").unwrap() + start;
    &html[start..end]
}

#[tokio::test]
async fn html_matches_full_report_order_cards_and_expanded_details() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let path = directory.path().join("full.html");
    let mut source = sample();
    source.deployments[0].model_version = Some("2026-01-01".into());
    source.deployments[0].creation_date_warning =
        Some("Verify the deployment creation date.".into());
    source.reservations[0].utilization = Some(0.5);
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&source)
        .await
        .unwrap();
    let output = cli()
        .current_dir(directory.path())
        .env("PATH", directory.path())
        .arg("--database")
        .arg(&database)
        .args(["report", "--pricing", "published", "--html"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let html = fs::read_to_string(path).unwrap();
    let headings: Vec<_> = html
        .split("<h2 id=\"")
        .skip(1)
        .map(|part| {
            part.split_once('>')
                .unwrap()
                .1
                .split_once("</h2>")
                .unwrap()
                .0
        })
        .collect();
    assert_eq!(
        headings,
        [
            "Snapshot and scope",
            "Executive summary",
            "Recommendations",
            "Costs &amp; savings",
            "Reservation savings comparison",
            "Cost by deployment",
            "Pricing &amp; calculations",
            "Coverage by subscription and region",
            "Deployments",
            "Covering reservations",
            "Reservations",
            "Diagnostics",
            "Coverage evidence",
        ]
    );
    assert_eq!(html.matches("<article class=\"summary-card ").count(), 8);
    let costs = html_section(&html, "Costs &amp; savings");
    for (label, amount) in [
        ("Current cost", "USD 75560.00"),
        ("Potential savings (one year)", "USD 48680.00"),
        ("After reservations", "USD 26880.00"),
    ] {
        assert!(costs.contains(label), "{label}");
        assert!(costs.contains(amount), "{amount}");
    }
    let deployments = html_section(&html, "Deployments");
    for detail in [
        "production &lt;script&gt;",
        "Production (sub)",
        "Resource group: ai",
        "Account: aoai",
        "2026-01-01",
        "2026-01-02T03:04:05",
        "Verify the deployment creation date.",
        "Confirmed uncovered: 40",
    ] {
        assert!(deployments.contains(detail), "{detail}");
    }
    let allocations = html_section(&html, "Covering reservations");
    assert!(allocations.contains("Reserved capacity"));
    assert!(allocations.contains("P1M"));
    assert!(allocations.contains(">60</td>"));
    let reservations = html_section(&html, "Reservations");
    assert!(reservations.contains(">30</td>"));
    assert!(reservations.contains("50% (Azure-reported, not allocator balance)"));
    assert!(reservations.contains("Allocated PTU"));
    assert!(reservations.contains("Unallocated PTU"));
    assert!(html.contains("Subscriptions collected: 1 / 1"));
    assert!(html.contains("<nav aria-label=\"Report sections\">"));
    assert!(!html.contains("<details"));
    assert!(!html.contains(" hidden"));
    assert!(!html.contains("NEVER_EMBED_RAW"));
    assert!(!html.contains("<script>alert"));
    assert!(!html.contains("<script src="));
    assert!(!html.contains("<link "));
}

#[tokio::test]
async fn regional_report_separates_subscriptions_and_includes_reservation_only_regions() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let path = directory.path().join("regions.html");
    let mut source = sample();
    let mut deployment = source.deployments[0].clone();
    deployment.id = "second-deployment".into();
    deployment.name = "Disaster recovery deployment".into();
    deployment.scope.subscription_id = "second".into();
    deployment.capacity = Some(50);
    source.deployments.push(deployment);
    source.subscriptions.push(Subscription {
        id: "second".into(),
        name: "Disaster recovery".into(),
    });
    source.reservations[0].applied_scope_type = ptu_core::AppliedScopeType::Single;
    source.reservations[0].applied_scopes = vec![ptu_core::ResourceScope::subscription("sub")];
    let mut second = source.reservations[0].clone();
    second.id = "second-reservation".into();
    second.quantity = Some(20);
    second.applied_scopes = vec![ptu_core::ResourceScope::subscription("second")];
    let mut shared = second.clone();
    shared.id = "shared-reservation".into();
    shared.name = "Cross-region shared supply".into();
    shared.applied_scope_type = ptu_core::AppliedScopeType::Shared;
    shared.applied_scopes.clear();
    shared.region = Some("westus".into());
    shared.sku = "GlobalProvisionedManaged".into();
    shared.quantity = Some(100);
    source.reservations.extend([second, shared]);
    let snapshot = Snapshot::new(
        source.tenant_id,
        source.subscriptions,
        source.deployments,
        source.reservations,
        vec![],
    );
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&snapshot)
        .await
        .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let html = fs::read_to_string(path).unwrap();
    let regions = html_section(&html, "Coverage by subscription and region");
    let rows: Vec<_> = regions
        .split("<tbody>")
        .nth(1)
        .unwrap()
        .split("<tr>")
        .skip(1)
        .collect();
    assert_eq!(rows.len(), 3);
    for (subscription, quantities, coverage) in [
        ("Production (sub)", [100, 60, 60, 40], "60.0% of known PTU"),
        (
            "Disaster recovery (second)",
            [50, 20, 20, 30],
            "40.0% of known PTU",
        ),
    ] {
        let row = rows.iter().find(|row| row.contains(subscription)).unwrap();
        assert!(row.contains("eastus"));
        assert!(row.contains(coverage));
        for quantity in quantities {
            assert!(row.contains(&format!(">{quantity}</td>")));
        }
    }
    let shared = rows
        .iter()
        .find(|row| row.contains("Shared / multiple / unknown scope"))
        .unwrap();
    assert!(shared.contains("westus"));
    assert!(shared.contains("Cross-region benefit"));
    assert!(shared.contains(">100</td>"));
    assert!(!html.contains("class=\"summary-card summary-card--good\""));
    assert!(html_section(&html, "Costs &amp; savings").contains("--pricing published"));
    assert!(!html.contains(">Reservation savings comparison</h2>"));
}

#[tokio::test]
async fn saved_reports_work_without_azure_node_browser_or_dashboard_assets() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("offline.db");
    let store = SnapshotStore::open(&database).await.unwrap();
    store.save(&sample()).await.unwrap();

    for format in ["text", "json", "csv"] {
        let output = cli()
            .current_dir(directory.path())
            .env("PATH", directory.path())
            .env("BROWSER", "unavailable-browser")
            .arg("--database")
            .arg(&database)
            .args(["report", "--format", format])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.is_empty());
        assert!(output.stderr.is_empty());
        if format == "json" {
            serde_json::from_slice::<Value>(&output.stdout).unwrap();
        }
    }
    assert!(!directory.path().join("web").exists());
}

#[tokio::test]
async fn exact_saved_snapshot_generates_matching_text_and_offline_html() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let html = directory.path().join("report.html");
    let store = SnapshotStore::open(&database).await.unwrap();
    let snapshot = sample();
    store.save(&snapshot).await.unwrap();
    let mut newer = Snapshot::new("different-tenant", vec![], vec![], vec![], vec![]);
    newer.collected_at = snapshot.collected_at + std::time::Duration::from_secs(1);
    store.save(&newer).await.unwrap();

    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--snapshot", &snapshot.id.to_string(), "--html"])
        .arg(&html)
        .args(["--pricing", "published"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let html = fs::read_to_string(html).unwrap();
    for report in [&text, &html] {
        assert!(report.contains(&snapshot.id.to_string()));
        assert!(!report.contains(&newer.id.to_string()));
        assert!(report.contains("40"));
        assert!(report.contains("Coverage evidence"));
        assert!(report.contains("Costs &amp; savings") || report.contains("Costs & savings"));
        assert!(report.contains("Azure systemData.createdAt"));
        assert!(!report.contains("NEVER_EMBED_RAW"));
        assert!(!report.contains("different-tenant"));
    }
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>alert"));
    assert!(html.contains("@media print"));
    assert!(html.contains("table-header-group"));
    assert!(html.contains("window.print()"));
    assert!(!html.contains("<script src="));
    assert!(!html.contains("<link "));
    assert!(!html.contains("<details"));
}

#[tokio::test]
async fn html_overwrite_is_explicit_and_errors_do_not_truncate_reports() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let html = directory.path().join("existing.html");
    let store = SnapshotStore::open(&database).await.unwrap();
    store.save(&sample()).await.unwrap();
    fs::write(&html, "existing content").unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&html)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--overwrite"));
    assert_eq!(fs::read_to_string(&html).unwrap(), "existing content");
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&html)
        .arg("--overwrite")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(fs::read_to_string(html)
        .unwrap()
        .starts_with("<!doctype html>"));

    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&database)
        .arg("--overwrite")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("snapshot database"));
    assert!(store.latest().await.unwrap().is_some());
}

#[test]
fn invalid_analysis_arguments_fail_before_storage_or_azure() {
    let directory = tempfile::tempdir().unwrap();
    for arguments in [
        vec!["analyze"],
        vec!["analyze", "--subscription", "sub", "--all-subscriptions"],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--reservation-order",
            "invalid",
        ],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--inventory-only",
            "--reservation-order",
            "00000000-0000-0000-0000-000000000001",
        ],
        vec!["analyze", "--subscription", "sub", "--hours", "10"],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--pricing",
            "published",
            "--hours",
            "NaN",
        ],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--pricing",
            "published",
            "--hours",
            "0",
        ],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--pricing-file",
            "missing.json",
        ],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--html",
            "missing-directory/report.html",
        ],
        vec!["analyze", "--subscription", "sub", "--html", "."],
        vec![
            "analyze",
            "--subscription",
            "sub",
            "--html",
            "ptu.db",
            "--overwrite",
        ],
        vec![
            "analyze",
            "--subscription",
            "one",
            "--subscription",
            "two",
            "--resource-group",
            "group",
        ],
        vec!["--store", "blob", "analyze", "--subscription", "sub"],
        vec!["report", "--pricing", "published", "--format", "csv"],
        vec!["report", "--overwrite"],
    ] {
        let output = cli()
            .current_dir(directory.path())
            .args(&arguments)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{arguments:?}");
        assert!(!directory.path().join("ptu.db").exists(), "{arguments:?}");
        assert!(!output.stderr.is_empty());
    }
}

#[tokio::test]
async fn priced_json_is_additive_and_csv_rejects_pricing() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&sample())
        .await
        .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--format", "json", "--pricing", "published"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["totalUncovered"], 40);
    assert!(value["costEstimate"].is_object());
    assert!(value["reservationReview"].is_object());
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--format", "json"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value.get("costEstimate").is_none());
}

#[tokio::test]
async fn inventory_only_report_preserves_unknowns_and_sanitizes_http_diagnostics() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let html = directory.path().join("report.html");
    let source = sample();
    let snapshot = Snapshot::new(
        "tenant",
        source.subscriptions,
        source.deployments,
        vec![],
        vec![ptu_core::CollectionError {
            collector: "reservation-orders".into(),
            subscription_id: None,
            resource_id: None,
            message: "Azure ARM request failed: DO_NOT_EMBED_RESPONSE".into(),
            status_code: Some(403),
            raw: serde_json::json!({"secret":"NEVER_EMBED_RAW"}),
        }],
    );
    let store = SnapshotStore::open(&database).await.unwrap();
    store.save(&snapshot).await.unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&html)
        .args(["--pricing", "published"])
        .output()
        .unwrap();
    assert!(output.status.success());
    for report in [
        String::from_utf8(output.stdout).unwrap(),
        fs::read_to_string(html).unwrap(),
    ] {
        assert!(report.contains("Unknown"));
        assert!(report.contains("403"));
        assert!(report.contains("not a confirmed gap"));
        assert!(report.contains("Not available"));
        assert!(!report.contains("DO_NOT_EMBED_RESPONSE"));
        assert!(!report.contains("NEVER_EMBED_RAW"));
    }
}

#[tokio::test]
async fn empty_reports_and_missing_snapshot_ids_are_explicit() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let html = directory.path().join("empty.html");
    let store = SnapshotStore::open(&database).await.unwrap();
    store
        .save(&Snapshot::new("tenant", vec![], vec![], vec![], vec![]))
        .await
        .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&html)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(fs::read_to_string(html)
        .unwrap()
        .contains("No deployments found"));
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args([
            "report",
            "--snapshot",
            "00000000-0000-0000-0000-000000000001",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("was not found"));
}

#[cfg(unix)]
#[test]
fn authentication_failure_never_publishes_a_success_report() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let az = directory.path().join("az");
    fs::write(
        &az,
        "#!/bin/sh\nprintf 'Test authentication unavailable' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&az, fs::Permissions::from_mode(0o700)).unwrap();
    let output = cli()
        .current_dir(directory.path())
        .env("PATH", directory.path())
        .args(["analyze", "--subscription", "sub", "--html", "report.html"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("active Azure CLI account"));
    assert!(!directory.path().join("report.html").exists());
}

#[tokio::test]
async fn pricing_file_is_validated_before_storage_and_hours_override_is_reported() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let input = directory.path().join("pricing.json");
    fs::write(
        &input,
        r#"{"schemaVersion":2,"currency":"USD","hours":730,"rateCards":{}}"#,
    )
    .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["analyze", "--subscription", "sub", "--pricing-file"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!database.exists());

    let source: Value =
        serde_json::from_str(include_str!("../../../shared/retail-prices.json")).unwrap();
    let cards = source["rateCards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| {
            (
                card["id"].as_str().unwrap().to_owned(),
                serde_json::json!({
                    "hourly": card["hourly"], "monthly": card["monthly"], "yearly": card["yearly"]
                }),
            )
        })
        .collect::<serde_json::Map<String, Value>>();
    fs::write(
        &input,
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion":1,"currency":" usd ","hours":730,"rateCards":cards
        }))
        .unwrap(),
    )
    .unwrap();
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&sample())
        .await
        .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--format", "json", "--pricing-file"])
        .arg(&input)
        .args(["--hours", "1.5"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["pricing"]["hours"], 1.5);
    assert_eq!(report["pricing"]["currency"], "USD");
    assert_eq!(report["costEstimate"]["monthlyCommitment"], 11440.0);
}

#[cfg(unix)]
#[test]
fn symlink_output_is_rejected_even_with_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let original = directory.path().join("original.html");
    let link = directory.path().join("link.html");
    fs::write(&original, "preserve this").unwrap();
    std::os::unix::fs::symlink(&original, &link).unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["analyze", "--subscription", "sub", "--html"])
        .arg(&link)
        .arg("--overwrite")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!database.exists());
    assert_eq!(fs::read_to_string(original).unwrap(), "preserve this");
}

#[tokio::test]
async fn mixed_terms_expiry_and_unknown_balances_remain_distinct() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("report.db");
    let html = directory.path().join("report.html");
    let mut source = sample();
    source.reservations[0].expires_at =
        Some(source.collected_at + std::time::Duration::from_secs(10 * 86400));
    source.reservations[0].utilization = Some(0.5);
    let mut yearly = source.reservations[0].clone();
    yearly.id = "yearly".into();
    yearly.term = Some("P1Y".into());
    yearly.quantity = Some(100);
    yearly.expires_at = Some(source.collected_at + std::time::Duration::from_secs(100 * 86400));
    let mut expired = yearly.clone();
    expired.id = "expired".into();
    expired.quantity = Some(500);
    expired.expires_at = Some(source.collected_at - std::time::Duration::from_secs(86400));
    let mut unknown = yearly.clone();
    unknown.id = "unknown".into();
    unknown.quantity = None;
    let snapshot = Snapshot::new(
        source.tenant_id,
        source.subscriptions,
        source.deployments,
        vec![source.reservations.remove(0), yearly, expired, unknown],
        vec![],
    );
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&snapshot)
        .await
        .unwrap();
    let output = cli()
        .arg("--database")
        .arg(&database)
        .args(["report", "--html"])
        .arg(&html)
        .args(["--pricing", "published"])
        .output()
        .unwrap();
    assert!(output.status.success());
    for report in [
        String::from_utf8(output.stdout).unwrap(),
        fs::read_to_string(html).unwrap(),
    ] {
        assert!(report.contains("Expiring (within 45 days)"));
        assert!(report.contains("Inactive / expired"));
        assert!(report.contains("P1M"));
        assert!(report.contains("P1Y"));
        assert!(report.contains("50% (Azure-reported, not allocator balance)"));
        assert!(report.contains("known quantities only; 1 unknown"));
        assert!(report.contains("Unknown reservation balances"));
        assert!(report.contains("60"));
        assert!(!report.contains("NEVER_EMBED_RAW"));
    }
}
