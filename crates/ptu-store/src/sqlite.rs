use std::{path::Path, str::FromStr};

use anyhow::{Context, Result};
use futures::future::BoxFuture;
use jiff::Timestamp;
use ptu_core::{Snapshot, Subscription};
use serde::{Deserialize, Serialize};
use sqlx_core::{
    error::BoxDynError,
    migrate::{Migration, MigrationSource, MigrationType, Migrator},
    query::query,
    query_scalar::query_scalar,
    row::Row,
    sql_str::SqlStr,
};
use sqlx_sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions, SqliteRow};
use uuid::Uuid;

#[derive(Debug)]
struct EmbeddedMigrations;

impl MigrationSource<'static> for EmbeddedMigrations {
    fn resolve(self) -> BoxFuture<'static, Result<Vec<Migration>, BoxDynError>> {
        Box::pin(async {
            Ok(vec![
                Migration::new(
                    1,
                    "snapshots".into(),
                    MigrationType::Simple,
                    SqlStr::from_static(include_str!("../../../migrations/0001_snapshots.sql")),
                    false,
                ),
                Migration::new(
                    2,
                    "multi subscription".into(),
                    MigrationType::Simple,
                    SqlStr::from_static(include_str!(
                        "../../../migrations/0002_multi_subscription.sql"
                    )),
                    false,
                ),
            ])
        })
    }
}

async fn migrate(pool: &SqlitePool) -> Result<()> {
    Migrator::new(EmbeddedMigrations)
        .await
        .context("resolving embedded migrations")?
        .run(pool)
        .await
        .context("running migrations")
}

#[derive(Clone)]
pub(crate) struct SqliteStore {
    pool: SqlitePool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSummary {
    pub id: Uuid,
    pub collected_at: Timestamp,
    pub tenant_id: String,
    pub subscriptions: Vec<Subscription>,
    pub deployment_count: u32,
    pub reservation_count: u32,
    pub error_count: u32,
    pub total_required: u32,
    pub total_covered: u32,
}

impl SqliteStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating database directory {}", parent.display()))?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .with_context(|| format!("opening SQLite database {}", path.display()))?;
        migrate(&pool).await?;
        Ok(Self { pool })
    }

    pub async fn in_memory() -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        migrate(&pool).await?;
        Ok(Self { pool })
    }

    #[cfg(test)]
    fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn save(&self, snapshot: &Snapshot) -> Result<()> {
        let mut transaction = self.pool.begin().await?;
        let snapshot_json = serde_json::to_string(snapshot)?;
        query(
            "INSERT INTO snapshots (
                id, collected_at, tenant_id, subscription_id, deployment_count,
                reservation_count, error_count, total_required, total_covered, snapshot_json,
                subscriptions_json
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(snapshot.id.to_string())
        .bind(snapshot.collected_at.to_string())
        .bind(&snapshot.tenant_id)
        .bind(
            snapshot
                .subscriptions
                .iter()
                .map(|subscription| subscription.id.as_str())
                .collect::<Vec<_>>()
                .join(","),
        )
        .bind(snapshot.deployments.len() as i64)
        .bind(snapshot.reservations.len() as i64)
        .bind(snapshot.errors.len() as i64)
        .bind(snapshot.coverage.total_required as i64)
        .bind(snapshot.coverage.total_covered as i64)
        .bind(snapshot_json)
        .bind(serde_json::to_string(&snapshot.subscriptions)?)
        .execute(&mut *transaction)
        .await
        .context("inserting snapshot")?;

        for deployment in &snapshot.deployments {
            query(
                "INSERT INTO deployments (snapshot_id, resource_id, raw_json, normalized_json)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(snapshot.id.to_string())
            .bind(&deployment.id)
            .bind(serde_json::to_string(&deployment.raw)?)
            .bind(serde_json::to_string(deployment)?)
            .execute(&mut *transaction)
            .await?;
        }
        for reservation in &snapshot.reservations {
            query(
                "INSERT INTO reservations (snapshot_id, resource_id, raw_json, normalized_json)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(snapshot.id.to_string())
            .bind(&reservation.id)
            .bind(serde_json::to_string(&reservation.raw)?)
            .bind(serde_json::to_string(reservation)?)
            .execute(&mut *transaction)
            .await?;
        }
        for error in &snapshot.errors {
            query(
                "INSERT INTO collection_errors (
                    snapshot_id, collector, resource_id, message, status_code, raw_json,
                    subscription_id
                 ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(snapshot.id.to_string())
            .bind(&error.collector)
            .bind(&error.resource_id)
            .bind(&error.message)
            .bind(error.status_code.map(i64::from))
            .bind(serde_json::to_string(&error.raw)?)
            .bind(&error.subscription_id)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn list(&self, limit: u32) -> Result<Vec<SnapshotSummary>> {
        let rows = query(
            "SELECT id, collected_at, tenant_id, subscription_id, subscriptions_json, deployment_count,
                    reservation_count, error_count, total_required, total_covered
             FROM snapshots ORDER BY collected_at DESC, id DESC LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(summary_from_row).collect()
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<Snapshot>> {
        let value: Option<String> =
            query_scalar("SELECT snapshot_json FROM snapshots WHERE id = ?")
                .bind(id.to_string())
                .fetch_optional(&self.pool)
                .await?;
        value
            .map(|json| serde_json::from_str(&json).context("decoding stored snapshot"))
            .transpose()
    }

    pub async fn latest(&self) -> Result<Option<Snapshot>> {
        let value: Option<String> = query_scalar(
            "SELECT snapshot_json FROM snapshots ORDER BY collected_at DESC, id DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|json| serde_json::from_str(&json).context("decoding stored snapshot"))
            .transpose()
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool> {
        let result = query("DELETE FROM snapshots WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn history(&self, limit: u32) -> Result<Vec<crate::SnapshotHistory>> {
        let rows: Vec<String> = query_scalar(
            "SELECT snapshot_json FROM snapshots ORDER BY collected_at DESC, id DESC LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|json| {
                let snapshot: Snapshot =
                    serde_json::from_str(&json).context("decoding stored snapshot history")?;
                Ok(crate::SnapshotHistory::from(&snapshot))
            })
            .collect()
    }
}

fn summary_from_row(row: SqliteRow) -> Result<SnapshotSummary> {
    let mut subscriptions: Vec<Subscription> =
        serde_json::from_str(row.try_get("subscriptions_json")?)
            .context("decoding snapshot subscriptions")?;
    if subscriptions.is_empty() {
        let subscription_id: String = row.try_get("subscription_id")?;
        if !subscription_id.is_empty() {
            subscriptions.push(Subscription {
                name: subscription_id.clone(),
                id: subscription_id,
            });
        }
    }
    Ok(SnapshotSummary {
        id: Uuid::parse_str(row.try_get("id")?)?,
        collected_at: row.try_get::<&str, _>("collected_at")?.parse()?,
        tenant_id: row.try_get("tenant_id")?,
        subscriptions,
        deployment_count: row.try_get::<i64, _>("deployment_count")?.try_into()?,
        reservation_count: row.try_get::<i64, _>("reservation_count")?.try_into()?,
        error_count: row.try_get::<i64, _>("error_count")?.try_into()?,
        total_required: row.try_get::<i64, _>("total_required")?.try_into()?,
        total_covered: row.try_get::<i64, _>("total_covered")?.try_into()?,
    })
}

#[cfg(test)]
mod tests {
    use ptu_core::Snapshot;
    use sqlx_core::{migrate::Migrate, query_as::query_as};

    use super::*;

    #[tokio::test]
    async fn embedded_migrations_match_catalog_and_upgrade_existing_databases() {
        let catalog = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../migrations")
            .resolve()
            .await
            .unwrap();
        let embedded = EmbeddedMigrations.resolve().await.unwrap();
        assert_eq!(embedded.len(), catalog.len());
        for (embedded, original) in embedded.iter().zip(&catalog) {
            assert_eq!(embedded.version, original.version);
            assert_eq!(embedded.description, original.description);
            assert_eq!(embedded.migration_type, original.migration_type);
            assert_eq!(embedded.sql, original.sql);
            assert_eq!(embedded.checksum, original.checksum);
            assert_eq!(embedded.no_tx, original.no_tx);
        }

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        connection
            .ensure_migrations_table("_sqlx_migrations")
            .await
            .unwrap();
        connection
            .apply("_sqlx_migrations", &catalog[0])
            .await
            .unwrap();
        drop(connection);
        migrate(&pool).await.unwrap();
        migrate(&pool).await.unwrap();
        let applied: i64 = query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE success")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(applied, 2);
        let columns = query("PRAGMA table_info(snapshots)")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(columns
            .iter()
            .any(|row| row.get::<String, _>("name") == "subscriptions_json"));
    }

    #[tokio::test]
    async fn stores_and_loads_snapshots() {
        let store = SqliteStore::in_memory().await.unwrap();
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

        assert_eq!(
            store.get(snapshot.id).await.unwrap(),
            Some(snapshot.clone())
        );
        assert_eq!(store.latest().await.unwrap(), Some(snapshot.clone()));
        assert_eq!(store.list(10).await.unwrap().len(), 1);
        assert!(store.delete(snapshot.id).await.unwrap());
        assert!(store.latest().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn discarded_payloads_are_not_persisted_and_deletion_cascades() {
        let store = SqliteStore::in_memory().await.unwrap();
        let mut snapshot = Snapshot::new(
            "tenant",
            vec![],
            vec![],
            vec![],
            vec![ptu_core::CollectionError {
                collector: "cognitive-deployments".into(),
                subscription_id: None,
                resource_id: None,
                message: "Invalid deployment metadata".into(),
                status_code: None,
                raw: serde_json::json!({"privatePayloadMarker": true}),
            }],
        );
        let retained = snapshot.clone();
        snapshot.discard_raw_payloads();
        store.save(&snapshot).await.unwrap();
        let stored = store.get(snapshot.id).await.unwrap().unwrap();
        assert!(stored.errors[0].raw.is_null());
        let row: (String, String) = query_as(
            "SELECT s.snapshot_json, e.raw_json FROM snapshots s JOIN collection_errors e ON s.id = e.snapshot_id WHERE s.id = ?",
        )
        .bind(snapshot.id.to_string())
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(!row.0.contains("privatePayloadMarker"));
        assert_eq!(row.1, "null");

        assert!(store.delete(snapshot.id).await.unwrap());
        let count: i64 = query_scalar("SELECT COUNT(*) FROM collection_errors")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(count, 0);

        store.save(&retained).await.unwrap();
        assert_eq!(
            store.get(retained.id).await.unwrap().unwrap().errors[0].raw,
            retained.errors[0].raw
        );
    }
}
