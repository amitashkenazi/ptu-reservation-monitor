CREATE TABLE IF NOT EXISTS snapshots (
    id TEXT PRIMARY KEY NOT NULL,
    collected_at TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    subscription_id TEXT NOT NULL,
    deployment_count INTEGER NOT NULL,
    reservation_count INTEGER NOT NULL,
    error_count INTEGER NOT NULL,
    total_required INTEGER NOT NULL,
    total_covered INTEGER NOT NULL,
    snapshot_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_snapshots_collected_at
    ON snapshots(collected_at DESC);

CREATE TABLE IF NOT EXISTS deployments (
    snapshot_id TEXT NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
    resource_id TEXT NOT NULL,
    raw_json TEXT NOT NULL,
    normalized_json TEXT NOT NULL,
    PRIMARY KEY (snapshot_id, resource_id)
);

CREATE TABLE IF NOT EXISTS reservations (
    snapshot_id TEXT NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
    resource_id TEXT NOT NULL,
    raw_json TEXT NOT NULL,
    normalized_json TEXT NOT NULL,
    PRIMARY KEY (snapshot_id, resource_id)
);

CREATE TABLE IF NOT EXISTS collection_errors (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    snapshot_id TEXT NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
    collector TEXT NOT NULL,
    resource_id TEXT,
    message TEXT NOT NULL,
    status_code INTEGER,
    raw_json TEXT NOT NULL
);

