CREATE TABLE IF NOT EXISTS user_translation_settings (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_language TEXT NOT NULL DEFAULT 'Chinese Simplified',
    extra_params TEXT NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
