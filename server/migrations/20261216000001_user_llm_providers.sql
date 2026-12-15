-- 用户级 LLM provider：每个用户在设置页自己维护的模型服务配置。
-- api_key 按当前决定明文存储（见 docs/database-design.md）。
-- 默认值与 common::config 里 TOML provider 的默认值保持一致。
CREATE TABLE IF NOT EXISTS user_llm_providers (
    id                       TEXT    PRIMARY KEY,
    user_id                  TEXT    NOT NULL,
    name                     TEXT    NOT NULL,
    kind                     TEXT    NOT NULL,
    base_url                 TEXT    NOT NULL,
    api_key                  TEXT    NOT NULL,
    chat_path                TEXT    NOT NULL DEFAULT '/chat/completions',
    headers_json             TEXT    NOT NULL DEFAULT '{}',
    timeout_seconds          INTEGER NOT NULL DEFAULT 20,
    stream                   INTEGER NOT NULL DEFAULT 1,
    default_model            TEXT    NOT NULL,
    default_temperature      REAL    NOT NULL DEFAULT 0.3,
    models_json              TEXT    NOT NULL DEFAULT '{}',
    bootstrap_segment_size   INTEGER NOT NULL DEFAULT 20000,
    translation_segment_size INTEGER NOT NULL DEFAULT 10000,
    rate_limit_per_min       INTEGER,
    max_concurrency          INTEGER,
    created_at               INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at               INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (user_id, name)
);

-- 流水线装载：某用户给某条流水线的每个 LLM 槽位绑定哪个 provider、用哪个 model
-- （model 为 NULL 表示用 provider 的 default_model）。
CREATE TABLE IF NOT EXISTS user_pipeline_bindings (
    user_id       TEXT    NOT NULL,
    pipeline_name TEXT    NOT NULL,
    slot          TEXT    NOT NULL,
    provider_id   TEXT    NOT NULL,
    model         TEXT,
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (user_id, pipeline_name, slot)
);
