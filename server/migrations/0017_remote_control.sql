-- Persists paired remote-control phone controllers and enrolled Cursor desktop targets.
CREATE TABLE remote_controllers (
    controller_id TEXT PRIMARY KEY NOT NULL,
    label TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    verification_code TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('trusted', 'revoked')),
    paired_target_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    last_used_at_ms INTEGER NOT NULL
);

CREATE INDEX remote_controllers_status ON remote_controllers(status);

CREATE TABLE remote_targets (
    target_id TEXT PRIMARY KEY NOT NULL,
    display_name TEXT NOT NULL,
    agent_host_version TEXT NOT NULL DEFAULT '',
    public_key_jwk TEXT,
    enrollment_generation INTEGER NOT NULL DEFAULT 1,
    registration_state TEXT NOT NULL CHECK (registration_state IN ('enabled', 'disabled')),
    updated_at_ms INTEGER NOT NULL
);
