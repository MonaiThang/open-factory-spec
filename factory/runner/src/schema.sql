CREATE TABLE IF NOT EXISTS plans (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    profile TEXT NOT NULL,
    checkout TEXT NOT NULL,
    repository TEXT NOT NULL,
    base TEXT NOT NULL,
    plan BLOB NOT NULL,
    digest TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'revision_requested', 'approved', 'stopped')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    decided_at TEXT,
    feedback TEXT,
    stopped_at TEXT,
    PRIMARY KEY (run_id, revision)
);

-- Only new runs can opt in. The latest plan revision and its decision
-- are the durable checkpoint until worktree preparation begins.
CREATE TABLE IF NOT EXISTS workflow_runs (
    run_id TEXT NOT NULL PRIMARY KEY,
    profile TEXT NOT NULL
);
