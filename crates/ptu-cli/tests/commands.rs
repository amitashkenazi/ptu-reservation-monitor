use std::process::Command;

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

#[test]
fn redirected_errors_are_plain_and_preserve_failure_exit_status() {
    let directory = tempfile::tempdir().unwrap();
    let output = cli()
        .current_dir(directory.path())
        .env("TERM", "xterm-256color")
        .args(["collect"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("Error: "));
    assert!(stderr.contains("select --subscription"));
    assert!(!stderr.contains('\x1b'));
    assert!(output.stdout.is_empty());
    assert!(!directory.path().join("ptu.db").exists());
}

#[test]
fn guided_analysis_requires_a_terminal_and_fails_before_storage() {
    let directory = tempfile::tempdir().unwrap();
    for arguments in [
        vec!["analyze"],
        vec!["analyze", "--guided"],
        vec!["analyze", "--guided", "--subscription", "sub"],
    ] {
        let output = cli()
            .current_dir(directory.path())
            .args(arguments)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
        assert!(!directory.path().join("ptu.db").exists());
    }
}

#[test]
fn hosting_commands_and_options_are_rejected_before_storage() {
    let directory = tempfile::tempdir().unwrap();
    for arguments in [
        vec!["serve"],
        vec!["dashboard"],
        vec!["--store", "blob", "report"],
        vec!["--blob-account", "account", "report"],
        vec!["--blob-container", "snapshots", "report"],
        vec!["--managed-identity-client-id", "id", "report"],
        vec!["analyze", "--auth", "managed-identity"],
        vec!["analyze", "--enable-azure-installation"],
    ] {
        let output = cli()
            .current_dir(directory.path())
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!directory.path().join("ptu.db").exists());
    }
}

#[tokio::test]
async fn obsolete_cloud_environment_does_not_change_offline_storage() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("customer data.db");
    let snapshot = Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
    SnapshotStore::open(&database)
        .await
        .unwrap()
        .save(&snapshot)
        .await
        .unwrap();
    let output = cli()
        .env("PTU_STORE", "blob")
        .env("PTU_AUTH", "managed-identity")
        .env("PTU_BLOB_ACCOUNT", "unused")
        .env("AZURE_CLIENT_ID", "unused")
        .env("PATH", directory.path())
        .arg("--database")
        .arg(&database)
        .args(["report", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
}

#[test]
fn invalid_database_parent_fails_with_an_actionable_storage_error() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("not-a-directory");
    std::fs::write(&parent, "existing file").unwrap();
    let output = cli()
        .arg("--database")
        .arg(parent.join("snapshots.db"))
        .arg("report")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("creating database directory"));
    assert_eq!(std::fs::read_to_string(parent).unwrap(), "existing file");
}

#[tokio::test]
async fn deployment_dates_survive_storage_and_all_report_formats() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dates.db");
    let store = SnapshotStore::open(&path).await.unwrap();
    let mut deployment = serde_json::json!({
        "id":"dep","name":"prod","accountId":"account","accountName":"aoai",
        "scope":{"subscriptionId":"sub"},"region":"eastus","sku":"ProvisionedManaged",
        "capacity":100,"model":"gpt","provisioningState":"Succeeded","createdAt":"2026-01-02T03:04:05Z"
    });
    let mut unknown = deployment.clone();
    unknown["id"] = serde_json::json!("unknown");
    unknown.as_object_mut().unwrap().remove("createdAt");
    deployment["raw"] = serde_json::json!({"notRetained":true});
    let mut snapshot = Snapshot::new(
        "tenant",
        vec![],
        vec![
            serde_json::from_value(deployment).unwrap(),
            serde_json::from_value(unknown).unwrap(),
        ],
        vec![],
        vec![],
    );
    snapshot.discard_raw_payloads();
    store.save(&snapshot).await.unwrap();
    assert_eq!(store.get(snapshot.id).await.unwrap().unwrap(), snapshot);
    for format in ["json", "csv", "text"] {
        let output = cli()
            .arg("--database")
            .arg(&path)
            .args(["report", "--format", format])
            .output()
            .unwrap();
        assert!(output.status.success());
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("2026-01-02T03:04:05"));
        assert!(output.contains("Azure systemData.createdAt"));
        assert!(!output.contains("notRetained"));
        if format == "json" {
            let report: Value = serde_json::from_str(&output).unwrap();
            assert!(report.get("totalRequired").is_some());
            assert_eq!(report["deploymentMetadata"][1]["createdAt"], Value::Null);
        } else {
            assert!(output.contains("Deployment date unknown"));
        }
    }
}

#[tokio::test]
async fn local_reports_history_and_deletion_remain_compatible() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapshots.db");
    let store = SnapshotStore::open(&path).await.unwrap();
    let snapshot = Snapshot::new(
        "tenant",
        vec![Subscription {
            id: "subscription".into(),
            name: "Production".into(),
        }],
        vec![],
        vec![],
        vec![],
    );
    store.save(&snapshot).await.unwrap();

    let output = cli()
        .arg("--database")
        .arg(&path)
        .args(["report", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["totalRequired"], 0);
    assert_eq!(report["totalCovered"], 0);

    let output = cli()
        .arg("--database")
        .arg(&path)
        .arg("snapshots")
        .output()
        .unwrap();
    assert!(output.status.success());
    let history = String::from_utf8(output.stdout).unwrap();
    assert!(history.contains(&snapshot.id.to_string()));
    assert!(history.contains("Production:subscription"));

    let output = cli()
        .arg("--database")
        .arg(&path)
        .args(["snapshots", "show", &snapshot.id.to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Snapshot>(&output.stdout).unwrap(),
        snapshot
    );

    let output = cli()
        .arg("--database")
        .arg(&path)
        .args(["snapshots", "delete", &snapshot.id.to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(store.get(snapshot.id).await.unwrap().is_none());

    let output = cli()
        .arg("--database")
        .arg(&path)
        .arg("report")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no snapshots found"));
}

#[tokio::test]
async fn reports_unallocated_balances_and_review_actions_without_changing_deployment_csv() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("coverage.db");
    let store = SnapshotStore::open(&path).await.unwrap();
    let snapshot = Snapshot::new(
        "tenant",
        vec![],
        vec![serde_json::from_value(serde_json::json!({
            "id":"dep","name":"prod","accountId":"account","accountName":"aoai",
            "scope":{"subscriptionId":"sub"},"region":"eastus","sku":"ProvisionedManaged",
            "capacity":100,"model":"gpt","provisioningState":"Succeeded"
        }))
        .unwrap()],
        vec![serde_json::from_value(serde_json::json!({
            "id":"res","orderId":"order","name":"Different region reservation",
            "reservedResourceType":"OpenAIPTU","appliedScopeType":"shared","appliedScopes":[],
            "region":"westus","sku":"ProvisionedManaged","model":"other-model",
            "quantity":100,"status":"Succeeded"
        }))
        .unwrap()],
        vec![],
    );
    store.save(&snapshot).await.unwrap();
    for format in ["text", "json", "csv"] {
        let output = cli()
            .arg("--database")
            .arg(&path)
            .args(["report", "--format", format])
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        match format {
            "text" => {
                assert!(text.contains("Unallocated reserved PTUs in selected inventory: 100"));
                assert!(text.contains("Fully unattached reservations in selected inventory: 1"));
                assert!(text.contains("Review reserving 100 confirmed uncovered"));
                assert!(text.contains("before purchasing more coverage"));
                assert!(text.contains("not proof of unused Azure billing benefit"));
            }
            "json" => {
                let report: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(report["reservationReview"]["unallocatedPtu"], 100);
                assert_eq!(
                    report["reservationBalances"][0]["allocation"]["fullyUnattached"],
                    true
                );
                assert_eq!(
                    report["reservationBalances"][0]["appliedScopeType"],
                    "shared"
                );
                assert_eq!(
                    report["reservationReview"]["recommendations"]
                        .as_array()
                        .unwrap()
                        .len(),
                    2
                );
            }
            _ => {
                assert!(text.starts_with("deployment_id,state,required,covered,uncovered,"));
                assert_eq!(text.lines().count(), 2);
                assert!(!text.contains("Different region reservation"));
            }
        }
    }
}
