use super::*;

fn prepared_experiment_workflow() -> (Fixture, String) {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "experiment-demo");
    fixture.set_repositories(&[], &[repo.config()]);
    fixture.set_profile("experiment");
    fixture.init();
    let id = fixture.approved_workflow_in(&repo, "experiment");
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    (fixture, id)
}

fn summary(output: &Output) -> String {
    format!("{}{}", text(&output.stdout), text(&output.stderr))
}

fn assert_contributors(summary: &str, expected: &str) {
    let line = summary
        .lines()
        .find(|line| line.starts_with("Simulated contributors"))
        .unwrap_or_else(|| panic!("missing contributor summary:\n{summary}"));
    assert_eq!(
        line.trim_start_matches("Simulated contributors").trim(),
        expected
    );
}

#[test]
fn enterprise_automatically_recovers_with_the_next_candidate() {
    for (outcomes, first) in [
        ("unavailable,success", "unavailable"),
        ("rate-limited", "rate-limited"),
        ("transient-error", "transient-error"),
    ] {
        let (fixture, _repo, id) = super::simulation::prepared_workflow();
        let result = fixture.cli(["simulate", &id, "--outcomes", outcomes]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        let output = text(&result.stdout);
        assert!(output.contains(&format!("codex {first}")), "{output}");
        assert!(output.contains("claude-code success"), "{output}");
        assert_contributors(&output, "claude-code");
    }
}

#[test]
fn enterprise_exhaustion_and_transient_errors_report_without_extra_attempts() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    let exhausted = fixture.cli(["simulate", &id, "--outcomes", "unavailable,unavailable"]);
    let output = summary(&exhausted);
    assert!(output.contains("codex unavailable"), "{output}");
    assert!(output.contains("claude-code unavailable"), "{output}");
    assert_contributors(&output, "none");

    let (fixture, repo, id) = super::simulation::prepared_workflow();
    let paused = fixture.cli(["simulate", &id, "--outcomes", "unavailable,transient-error"]);
    assert!(!paused.status.success());
    let output = text(&paused.stderr);
    assert!(output.contains("paused"), "{output}");
    assert!(output.contains("codex unavailable"), "{output}");
    assert!(output.contains("claude-code transient-error"), "{output}");
    assert!(!output.contains("git apply --check --index"), "{output}");
    assert!(
        !fixture
            .worktree(&repo, &id)
            .join("factory-simulation.txt")
            .exists()
    );

    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    let output = text(&resumed.stdout);
    assert!(output.contains("paused"), "{output}");
    assert!(output.contains("codex unavailable"), "{output}");
    assert!(output.contains("claude-code transient-error"), "{output}");
}

#[test]
fn terminal_outcomes_stop_enterprise_failover_and_track_contributors() {
    for (outcome, contributors) in [
        ("denied", "none"),
        ("partial", "codex"),
        ("uncertain", "unknown"),
        ("failed", "none"),
    ] {
        let (fixture, _repo, id) = super::simulation::prepared_workflow();
        let result = fixture.cli(["simulate", &id, "--outcomes", outcome]);
        assert!(!result.status.success());
        let output = summary(&result);
        assert!(output.contains("paused"));
        assert!(output.contains(&format!("codex {outcome}")), "{output}");
        assert!(!output.contains("claude-code"), "{output}");
        assert_contributors(&output, contributors);
    }
}

#[test]
fn experiment_fails_over_between_models_but_stops_when_the_cli_is_unavailable() {
    let (fixture, id) = prepared_experiment_workflow();
    let result = fixture.cli(["simulate", &id, "--outcomes", "unavailable,success"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let output = text(&result.stdout);
    assert!(
        output.contains("opencode/simulated-a unavailable"),
        "{output}"
    );
    assert!(output.contains("opencode/simulated-b success"), "{output}");
    assert_contributors(&output, "opencode");

    let (fixture, id) = prepared_experiment_workflow();
    let stopped = fixture.cli(["simulate", &id, "--outcomes", "cli-unavailable"]);
    assert!(!stopped.status.success());
    let output = summary(&stopped);
    assert!(
        output.contains("opencode/simulated-a cli-unavailable"),
        "{output}"
    );
    assert!(!output.contains("opencode/simulated-b"), "{output}");
}

#[test]
fn paused_attempts_are_durable_and_cannot_be_replaced_by_success() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    let db = fixture.enterprise_db();
    let original = fixture.cli(["simulate", &id, "--outcomes", "unavailable,partial"]);
    assert!(!original.status.success());
    assert_contributors(&text(&original.stderr), "claude-code");
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let repeat = fixture.cli(["simulate", &id]);
    assert_eq!(original.stderr, repeat.stderr);
    let replace = fixture.cli(["simulate", &id, "--outcomes", "success"]);
    assert!(!replace.status.success());
    assert!(text(&replace.stderr).contains("different simulation"));
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success());
    assert!(text(&resumed.stdout).contains("claude-code partial"));
    assert_eq!(version(), before);
    let count: i64 = db
        .query_row("SELECT count(*) FROM simulations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0, "a pause must not generate verification evidence");
}

#[cfg(unix)]
#[test]
fn owner_can_stop_a_paused_implementation_without_reviewing_a_patch() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    let paused = fixture.cli(["simulate", &id, "--outcomes", "unavailable,partial"]);
    assert!(!paused.status.success());
    let db = fixture.enterprise_db();
    let snapshot = || {
        db.query_row(
            "SELECT state, decided_at, attempts, attempts_sha256, recorded_at
             FROM plans JOIN simulation_dispatches USING (run_id, revision) WHERE run_id=?",
            [&id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .unwrap()
    };
    let original = snapshot();
    let mut review = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&review.output);
    assert!(prompt.contains("codex unavailable"));
    assert!(prompt.contains("claude-code partial"));
    assert!(prompt.contains("Simulated contributors  claude-code"));
    assert!(!prompt.contains("Type approve"));
    assert!(!prompt.contains("Simulated reviewer"));
    assert!(text(&fixture.status(Some(&id)).stdout).contains("implementation paused"));
    review.send(b"stop\n");
    assert!(review.wait().success(), "{}", text(&review.output));
    assert_eq!(snapshot(), original);
    let counts: (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM simulations), (SELECT count(*) FROM change_reviews)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0));
    for command in ["status", "resume", "simulate"] {
        let replay = fixture.cli([command, &id]);
        assert_eq!(replay.status.success(), command != "simulate");
        let output = summary(&replay);
        assert!(output.contains("implementation stopped"), "{output}");
        assert!(!output.contains("paused"), "{output}");
        assert!(!output.contains("private workflow proposal"));
        assert!(!output.contains(fixture.home.to_str().unwrap()));
    }
    let mut closed = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(closed.wait().success());
    assert!(text(&closed.output).contains("implementation stopped"));
    assert!(
        !fixture
            .cli(["simulate", &id, "--outcomes", "success"])
            .status
            .success()
    );
    assert_eq!(snapshot(), original);
}

#[cfg(unix)]
#[test]
fn legacy_experiment_pause_only_upgrades_on_an_explicit_stop() {
    let (fixture, id) = prepared_experiment_workflow();
    let result = fixture.cli(["simulate", &id, "--outcomes", "cli-unavailable"]);
    assert!(!result.status.success());
    let db = rusqlite::Connection::open(fixture.state.join("experiment/runs.sqlite3")).unwrap();
    db.execute("DROP TABLE implementation_stops", []).unwrap();
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    assert!(text(&fixture.status(Some(&id)).stdout).contains("implementation paused"));
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("review-change"));
    assert_eq!(fixture.cli(["simulate", &id]).stderr, result.stderr);
    assert!(!fixture.cli(["review-change", &id]).status.success());
    let mut invalid = Terminal::spawn(&fixture, &["review-change", &id, "--outcomes", "success"]);
    assert!(!invalid.wait().success());
    assert!(text(&invalid.output).contains("Omit reviewer outcomes"));
    drop(Terminal::open(&fixture, "review-change", &id));
    for input in ["\n", "approve\n", "revise\n"] {
        let mut review = Terminal::open(&fixture, "review-change", &id);
        review.send(input.as_bytes());
        assert_eq!(review.wait().success(), input == "\n");
    }
    assert_eq!(version(), before);
    let mut current = Terminal::open(&fixture, "review-change", &id);
    let mut stale = Terminal::open(&fixture, "review-change", &id);
    current.send(b"stop\n");
    assert!(current.wait().success(), "{}", text(&current.output));
    let stopped = version();
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    assert!(text(&stale.output).contains("stale"));
    assert_eq!(version(), stopped);
    let stops: i64 = db
        .query_row(
            "SELECT count(*) FROM implementation_stops JOIN simulation_dispatches
             USING (run_id, revision, attempts_sha256) WHERE stopped_at IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stops, 1);
    assert!(text(&fixture.status(Some(&id)).stdout).contains("implementation stopped"));
}

#[cfg(unix)]
#[test]
fn a_stale_or_failed_stop_leaves_the_implementation_paused() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    assert!(
        !fixture
            .cli(["simulate", &id, "--outcomes", "uncertain"])
            .status
            .success()
    );
    let db = fixture.enterprise_db();
    let reject = |mut terminal: Terminal| {
        terminal.send(b"stop\n");
        assert!(!terminal.wait().success());
        let stops: i64 = db
            .query_row("SELECT count(*) FROM implementation_stops", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stops, 0);
    };
    let gate = Terminal::open(&fixture, "review-change", &id);
    fixture.set_profile("experiment");
    reject(gate);
    fixture.set_profile("enterprise");
    let gate = Terminal::open(&fixture, "review-change", &id);
    let edit = fixture.worktree(&repo, &id).join("keep.txt");
    fs::write(&edit, "preserve this edit").unwrap();
    reject(gate);
    assert_eq!(fs::read_to_string(&edit).unwrap(), "preserve this edit");
    fs::rename(edit, fixture.home.join("preserved")).unwrap();

    let gate = Terminal::open(&fixture, "review-change", &id);
    let original: String = db
        .query_row("SELECT attempts FROM simulation_dispatches", [], |r| {
            r.get(0)
        })
        .unwrap();
    db.execute("UPDATE simulation_dispatches SET attempts='changed'", [])
        .unwrap();
    reject(gate);
    db.execute("UPDATE simulation_dispatches SET attempts=?", [original])
        .unwrap();
    for failure in ["RAISE(ABORT, 'interrupted')", "RAISE(IGNORE)"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER interrupt_stop BEFORE INSERT ON implementation_stops
             BEGIN SELECT {failure}; END;"
        ))
        .unwrap();
        reject(Terminal::open(&fixture, "review-change", &id));
        assert!(text(&fixture.status(Some(&id)).stdout).contains("implementation paused"));
        db.execute_batch("DROP TRIGGER interrupt_stop").unwrap();
    }
    let mut retry = Terminal::open(&fixture, "review-change", &id);
    retry.send(b"stop\n");
    assert!(retry.wait().success());
    let resumed = text(&fixture.cli(["resume", &id]).stdout);
    assert!(resumed.contains("implementation stopped"));
    assert_contributors(&resumed, "unknown");
}

#[test]
fn a_stop_must_match_saved_attempts_without_a_patch() {
    for outcome in ["success", "denied", "failed"] {
        let (fixture, _, id) = super::simulation::prepared_workflow();
        let result = fixture.cli(["simulate", &id, "--outcomes", outcome]);
        assert_eq!(result.status.success(), outcome == "success");
        let db = fixture.enterprise_db();
        db.execute(
            "INSERT INTO implementation_stops (run_id, revision, attempts_sha256)
             SELECT run_id, revision, attempts_sha256 FROM simulation_dispatches",
            [],
        )
        .unwrap();
        match outcome {
            "denied" => {
                assert!(
                    text(&fixture.cli(["resume", &id]).stdout).contains("implementation stopped")
                );
                db.execute(
                    "UPDATE implementation_stops SET attempts_sha256='changed'",
                    [],
                )
                .unwrap();
            }
            "failed" => {
                db.pragma_update(None, "foreign_keys", false).unwrap();
                db.execute("DELETE FROM simulation_dispatches", []).unwrap();
            }
            _ => {} // A successful implementation has a patch and cannot be paused.
        }
        for command in ["simulate", "resume", "status"] {
            let result = fixture.cli([command, &id]);
            assert!(
                !result.status.success(),
                "{command} accepted an invalid stop for {outcome}"
            );
            assert!(text(&result.stderr).contains("does not match the saved attempts"));
        }
        #[cfg(unix)]
        {
            let mut review = Terminal::spawn(&fixture, &["review-change", &id]);
            assert!(!review.wait().success());
            assert!(text(&review.output).contains("does not match the saved attempts"));
        }
    }
}

#[test]
fn conflicting_simulations_cannot_combine_attempts_and_evidence() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    let children = ["success", "rate-limited"].map(|outcome| {
        fixture
            .command()
            .args(["simulate", &id, "--outcomes", outcome])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let results = children.map(|child| child.wait_with_output().unwrap());
    assert_eq!(
        results.iter().filter(|r| r.status.success()).count(),
        1,
        "{results:?}"
    );
    let first_won = results[0].status.success();
    let (winner, loser) = if first_won {
        (&results[0], &results[1])
    } else {
        (&results[1], &results[0])
    };
    assert!(text(&loser.stderr).contains("different simulation"));
    assert_contributors(
        &text(&winner.stdout),
        if first_won { "codex" } else { "claude-code" },
    );
    let replay = fixture.cli([
        "simulate",
        &id,
        "--outcomes",
        if first_won {
            "success"
        } else {
            "rate-limited,success"
        },
    ]);
    assert_eq!(winner.stdout, replay.stdout);
}

#[test]
fn changing_or_removing_attempts_invalidates_the_patch_check() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    assert!(
        fixture
            .cli(["simulate", &id, "--outcomes", "rate-limited"])
            .status
            .success()
    );
    let db = fixture.enterprise_db();
    for query in [
        "UPDATE simulation_dispatches SET attempts='private data'",
        "DELETE FROM simulation_dispatches",
    ] {
        db.execute(query, []).unwrap();
        for command in ["resume", "simulate"] {
            let replay = fixture.cli([command, &id]);
            assert!(!replay.status.success());
            assert!(replay.stdout.is_empty());
            assert!(!text(&replay.stderr).contains("private data"));
        }
    }
}

#[test]
fn new_revisions_reuse_candidates_and_keep_earlier_contributors() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    let partial = fixture.cli(["simulate", &id, "--outcomes", "partial"]);
    assert_contributors(&text(&partial.stderr), "codex");
    // Represent a later approved revision of this same isolated workflow.
    let db = fixture.enterprise_db();
    db.execute_batch(
        "INSERT INTO plans (run_id, revision, profile, checkout, repository, base,
                            plan, digest, state, decided_at)
         SELECT run_id, 2, profile, checkout, repository, base,
                plan, digest, 'approved', CURRENT_TIMESTAMP FROM plans;
         UPDATE worktrees SET revision=2;",
    )
    .unwrap();
    let retry = fixture.cli(["simulate", &id, "--outcomes", "unavailable"]);
    assert!(retry.status.success(), "{}", text(&retry.stderr));
    let output = text(&retry.stdout);
    assert!(output.contains("codex unavailable"));
    assert!(output.contains("claude-code success"));
    assert_contributors(&output, "claude-code, codex");
    assert_contributors(
        &text(&fixture.cli(["resume", &id]).stdout),
        "claude-code, codex",
    );
}

#[test]
fn earlier_simulations_remain_readable_without_guessing_a_contributor() {
    use sha2::{Digest, Sha256};
    let (fixture, _, id) = super::simulation::prepared_workflow();
    let db = fixture.enterprise_db();
    db.execute("DROP TABLE simulation_dispatches", []).unwrap();
    let (plan, base): (String, String) = db
        .query_row("SELECT digest, base FROM plans", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let patch = "old simulated patch";
    let check = "git apply --check --index";
    let record = format!("{id}\0{}\0{plan}\0{base}\0{check}\0{}\0{patch}", 1, 0);
    let digest = format!("{:x}", Sha256::digest(record));
    db.execute(
        "INSERT INTO simulations (run_id, revision, profile, plan_digest, approved_at,
             base, git_dir, patch, check_name, exit_code, evidence_sha256)
         SELECT p.run_id, p.revision, p.profile, p.digest, p.decided_at, p.base, w.git_dir,
                ?, ?, 0, ? FROM plans p JOIN worktrees w USING (run_id, revision)",
        [patch, check, &digest],
    )
    .unwrap();
    for command in ["resume", "simulate"] {
        let recovered = fixture.cli([command, &id]);
        assert!(recovered.status.success(), "{}", text(&recovered.stderr));
        let output = text(&recovered.stdout);
        assert!(output.contains("passed"));
        assert_contributors(&output, "unknown");
        assert!(!output.contains("codex"));
        fixture.init();
    }
    assert!(
        !fixture
            .cli(["simulate", &id, "--outcomes", "success"])
            .status
            .success()
    );
}
