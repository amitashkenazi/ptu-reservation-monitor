ALTER TABLE snapshots ADD COLUMN subscriptions_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE collection_errors ADD COLUMN subscription_id TEXT;

