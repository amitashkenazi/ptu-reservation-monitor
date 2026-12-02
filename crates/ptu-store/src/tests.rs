use super::*;
use clap::Parser;

#[derive(Parser)]
struct TestArgs {
    #[command(flatten)]
    storage: StoreArgs,
}

#[test]
fn local_database_path_is_configurable() {
    let args =
        TestArgs::try_parse_from(["ptu", "--database", "customer reports/snapshots.db"]).unwrap();
    assert_eq!(
        args.storage.database,
        PathBuf::from("customer reports/snapshots.db")
    );
}

#[tokio::test]
async fn conflicting_or_incomplete_cloud_arguments_fail_without_network() {
    for flags in [
        vec!["ptu", "--store", "blob"],
        vec!["ptu", "--store", "blob", "--blob-account", "account123"],
        vec!["ptu", "--store", "blob", "--database", "not-created.db"],
        vec!["ptu", "--store", "sqlite", "--blob-account", "account123"],
        vec![
            "ptu",
            "--store",
            "blob",
            "--blob-account",
            "https://example.com",
            "--blob-container",
            "snapshots",
        ],
        vec![
            "ptu",
            "--store",
            "blob",
            "--blob-account",
            "account123",
            "--blob-container",
            "../escape",
        ],
        vec![
            "ptu",
            "--store",
            "blob",
            "--blob-account",
            "account123",
            "--blob-container",
            "snapshots",
            "--managed-identity-client-id",
            "not-a-uuid",
        ],
    ] {
        assert!(TestArgs::try_parse_from(flags).is_err());
    }
}

#[tokio::test]
async fn sqlite_facade_preserves_order_and_history() {
    let store = SnapshotStore::in_memory().await.unwrap();
    assert!(store.latest().await.unwrap().is_none());
    let mut older = Snapshot::new("tenant", vec![], vec![], vec![], vec![]);
    older.collected_at = "2026-01-01T00:00:00Z".parse().unwrap();
    older.id = Uuid::from_u128(1);
    older.usage = Some(
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/azure/deployment-usage.json"
        ))
        .unwrap(),
    );
    let mut newer = older.clone();
    newer.id = Uuid::from_u128(2);
    store.save(&older).await.unwrap();
    store.save(&newer).await.unwrap();
    assert!(store.save(&older).await.is_err());
    assert_eq!(
        store.history(1).await.unwrap(),
        vec![SnapshotHistory::from(&newer)]
    );
    assert_eq!(store.latest().await.unwrap(), Some(newer.clone()));
    assert_eq!(store.list(1).await.unwrap()[0].id, newer.id);
    assert!(store.history(0).await.unwrap().is_empty());
    assert!(store.delete(newer.id).await.unwrap());
    assert!(!store.delete(newer.id).await.unwrap());
    assert_eq!(
        store.history(5).await.unwrap(),
        vec![SnapshotHistory::from(&older)]
    );
}
