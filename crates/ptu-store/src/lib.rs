//! Local SQLite snapshot storage with embedded migrations.
mod sqlite;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Args;
use jiff::Timestamp;
use ptu_core::Snapshot;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use sqlite::SnapshotSummary;

#[derive(Clone, Debug, Args)]
pub struct StoreArgs {
    #[arg(long, global = true, env = "PTU_DATABASE", default_value = "ptu.db")]
    pub database: PathBuf,
}

impl StoreArgs {
    pub async fn open(&self) -> Result<SnapshotStore> {
        SnapshotStore::open(&self.database).await
    }
}

#[derive(Clone)]
pub struct SnapshotStore {
    inner: sqlite::SqliteStore,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotHistory {
    pub collected_at: Timestamp,
    pub id: Uuid,
    pub status: String,
    pub subscriptions_scanned: usize,
    pub duration_seconds: u32,
}

impl From<&Snapshot> for SnapshotHistory {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            id: snapshot.id,
            collected_at: snapshot.collected_at,
            status: ptu_core::collection_status(snapshot).into(),
            subscriptions_scanned: snapshot.subscriptions.len(),
            duration_seconds: 0,
        }
    }
}

impl SnapshotStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            inner: sqlite::SqliteStore::open(path).await?,
        })
    }

    pub async fn in_memory() -> Result<Self> {
        Ok(Self {
            inner: sqlite::SqliteStore::in_memory().await?,
        })
    }

    pub async fn save(&self, snapshot: &Snapshot) -> Result<()> {
        self.inner.save(snapshot).await
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<Snapshot>> {
        self.inner.get(id).await
    }

    pub async fn history(&self, limit: u32) -> Result<Vec<SnapshotHistory>> {
        self.inner.history(limit).await
    }

    pub async fn list(&self, limit: u32) -> Result<Vec<SnapshotSummary>> {
        self.inner.list(limit).await
    }

    pub async fn latest(&self) -> Result<Option<Snapshot>> {
        self.inner.latest().await
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool> {
        self.inner.delete(id).await
    }
}
