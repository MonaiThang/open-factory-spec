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

-- Record live intake before Git or the CLI starts. A request is never an
-- approvable plan. Only a successful attempt gets a matching plans row.
CREATE TABLE IF NOT EXISTS planning_attempts (
    run_id TEXT NOT NULL PRIMARY KEY,
    profile TEXT NOT NULL,
    tool TEXT NOT NULL,
    checkout TEXT NOT NULL,
    repository TEXT NOT NULL,
    base TEXT NOT NULL,
    request_sha256 TEXT NOT NULL,
    started_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- A ticket belongs to the whole run, including failed attempts and revisions.
CREATE TABLE IF NOT EXISTS run_issues (
    run_id TEXT NOT NULL PRIMARY KEY REFERENCES planning_attempts(run_id),
    url TEXT NOT NULL
);

-- No remote body is cached. Older link-only runs have no requirement digests.
CREATE TABLE IF NOT EXISTS ticket_versions (
    run_id TEXT NOT NULL REFERENCES run_issues(run_id),
    revision INTEGER NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (run_id, revision)
);

-- Preserve the primary attempt. At most one switch is allowed for this run,
-- recorded before sending the request to the second planner.
CREATE TABLE IF NOT EXISTS planning_fallbacks (
    run_id TEXT NOT NULL PRIMARY KEY REFERENCES planning_attempts(run_id),
    tool TEXT NOT NULL CHECK (tool='claude-code'),
    reason TEXT NOT NULL CHECK (reason IN ('unavailable', 'transient-error')),
    started_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- Live intake saves a verified checkout with its pending plan. Manual
-- workflows reserve one after approval, before Git populates the directory.
CREATE TABLE IF NOT EXISTS worktrees (
    run_id TEXT NOT NULL PRIMARY KEY REFERENCES workflow_runs(run_id),
    profile TEXT NOT NULL,
    revision INTEGER NOT NULL,
    digest TEXT NOT NULL,
    repository TEXT NOT NULL,
    base TEXT NOT NULL,
    path TEXT NOT NULL,
    git_dir TEXT,
    FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
);

-- A revision request can dispatch its planners once. Saving the replacement,
-- advancing the registration and recording the saved digest commit together.
CREATE TABLE IF NOT EXISTS revision_attempts (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    profile TEXT NOT NULL,
    tool TEXT NOT NULL CHECK ((profile='enterprise' AND tool='codex') OR (profile='experiment' AND tool='opencode')),
    request_sha256 TEXT NOT NULL,
    started_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    fallback_reason TEXT CHECK (fallback_reason IN ('unavailable', 'transient-error')),
    fallback_at TEXT CHECK ((fallback_reason IS NULL) = (fallback_at IS NULL)),
    saved_digest TEXT,
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
);

-- Null outcome means interrupted or uncertain. A revision is a new visit.
CREATE TABLE IF NOT EXISTS experiment_attempts (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('plan','implement','review')),
    position INTEGER NOT NULL,
    model TEXT NOT NULL,
    outcome TEXT CHECK (outcome IN ('unavailable','rate-limited','success')),
    PRIMARY KEY (run_id,revision,role,position),
    UNIQUE (run_id,revision,role,model)
);

-- Each live result is bound to its plan approval, registered worktree
-- and the previous live revision. Never mix live and simulated evidence.
CREATE TABLE IF NOT EXISTS live_changes (
    run_id TEXT NOT NULL REFERENCES worktrees(run_id),
    revision INTEGER NOT NULL,
    body TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
);

-- The simulated output and its one check are a single checkpoint.
-- These records are never evidence for a real change approval.
CREATE TABLE IF NOT EXISTS simulations (
    run_id TEXT NOT NULL REFERENCES worktrees(run_id),
    revision INTEGER NOT NULL,
    profile TEXT NOT NULL,
    plan_digest TEXT NOT NULL,
    approved_at TEXT NOT NULL,
    base TEXT NOT NULL,
    git_dir TEXT NOT NULL,
    patch TEXT NOT NULL,
    check_name TEXT NOT NULL,
    exit_code INTEGER NOT NULL CHECK (exit_code IN (0, 1)),
    evidence_sha256 TEXT NOT NULL,
    checked_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
);

-- Each simulated implementation is a single, side-effect-free computation.
-- Keep the ordered attempt list even when there is no patch to check.
CREATE TABLE IF NOT EXISTS simulation_dispatches (
    run_id TEXT NOT NULL REFERENCES worktrees(run_id),
    revision INTEGER NOT NULL,
    attempts TEXT NOT NULL,
    attempts_sha256 TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
);

-- A paused implementation has attempts but no patch or reviewer. Closing it
-- preserves the original plan decision and the exact attempts the owner saw.
CREATE TABLE IF NOT EXISTS implementation_stops (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    attempts_sha256 TEXT NOT NULL,
    stopped_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES simulation_dispatches(run_id, revision)
);

-- Only a decision about a synthetic patch belongs here. The plan approval
-- remains immutable, including when the owner asks for a replacement.
CREATE TABLE IF NOT EXISTS change_reviews (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    review TEXT NOT NULL,
    review_sha256 TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN
        ('pending', 'paused', 'approved', 'revision_requested', 'stopped')),
    feedback TEXT,
    decided_at TEXT,
    -- Only open requests can use feedback. Move it on cancellation so older
    -- runners also see a terminal state and keep decided_at as the request time.
    stopped_at TEXT CHECK (stopped_at IS NULL OR state='stopped'),
    stopped_feedback TEXT CHECK ((stopped_feedback IS NULL) = (stopped_at IS NULL)),
    PRIMARY KEY (run_id, revision),
    FOREIGN KEY (run_id, revision) REFERENCES simulations(run_id, revision),
    CHECK ((state IN ('pending', 'paused')) = (decided_at IS NULL)),
    CHECK ((state='revision_requested') = (feedback IS NOT NULL))
);
