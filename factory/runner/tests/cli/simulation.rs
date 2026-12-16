use super::*;

pub(super) fn prepared_workflow() -> (Fixture, Repo, String) {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    (fixture, repo, id)
}

#[test]
fn simulate_requires_an_approved_workflow_and_prepared_worktree() {
    let (fixture, repo) = registered_checkout();
    let manual = fixture.start(&repo, "manual review only");
    let db = fixture.enterprise_db();
    db.execute(
        "UPDATE plans SET state='approved', decided_at=CURRENT_TIMESTAMP WHERE run_id=?",
        [&manual],
    )
    .unwrap();
    let pending = fixture.start_workflow(&repo);
    let approved = fixture.approved_workflow(&repo);

    for id in [&manual, &pending, &approved] {
        let result = fixture.cli(["simulate", id]);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
    assert!(!fixture.worktree(&repo, &approved).exists());
    assert!(!fixture.home.join(".worktrees").exists());
    assert!(fixture.cli(["prepare", &approved]).status.success());
    db.execute("UPDATE worktrees SET git_dir=NULL", []).unwrap();
    let partial = fixture.cli(["simulate", &approved]);
    assert!(!partial.status.success());
    assert!(text(&partial.stderr).contains("incomplete"));
}

#[cfg(unix)]
#[test]
fn simulate_passes_after_terminal_approval_without_changing_files_or_indexes() {
    let (fixture, repo) = registered_checkout();
    fs::write(repo.path.join("notes.txt"), "existing content\n").unwrap();
    fixture.git(&repo.path, &["add", "notes.txt"]);
    fixture.commit(&repo.path, "tracked content");
    let id = fixture.start_workflow_with_plan(&repo, "touch \"$HOME/plan-command-ran\"");
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success());

    let tree = fixture.worktree(&repo, &id);
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));

    let snapshot = |path: &Path| {
        let index = fixture.git_output(path, &["rev-parse", "--git-path", "index"]);
        let head = fixture.git_output(path, &["rev-parse", "HEAD"]);
        (head, fs::read(path.join(index)).unwrap())
    };
    let source = snapshot(&repo.path);
    let worktree = snapshot(&tree);
    let simulation = fixture.cli(["simulate", &id]);
    assert!(simulation.status.success(), "{}", text(&simulation.stderr));
    let output = text(&simulation.stdout);
    assert!(output.contains("Simulation"), "{output}");
    assert!(output.contains("passed"), "{output}");

    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    let output = text(&resumed.stdout);
    assert!(output.contains("Simulation"), "{output}");
    assert!(output.contains("passed"), "{output}");

    for output in [
        text(&simulation.stdout),
        text(&simulation.stderr),
        text(&resumed.stdout),
    ] {
        assert!(!output.contains(fixture.home.to_str().unwrap()));
        assert!(!output.contains("plan-command-ran"));
        assert!(!output.contains("demo"));
    }
    assert!(!fixture.home.join("plan-command-ran").exists());
    assert_eq!(snapshot(&repo.path), source);
    assert_eq!(snapshot(&tree), worktree);
    for path in [&repo.path, &tree] {
        assert!(!path.join("factory-simulation.txt").exists());
        assert!(
            fixture
                .git_output(path, &["status", "--porcelain"])
                .is_empty()
        );
    }
}

#[test]
fn simulate_passes_for_the_experiment_profile() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "experiment-demo");
    fixture.set_repositories(&[], &[repo.config()]);
    fixture.set_profile("experiment");
    fixture.init();
    let id = fixture.approved_workflow_in(&repo, "experiment");
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));

    let result = fixture.cli(["simulate", &id]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let output = text(&result.stdout);
    assert!(output.contains("Simulation"), "{output}");
    assert!(output.contains("passed"), "{output}");
    assert!(!output.contains(fixture.home.to_str().unwrap()));
    assert!(!output.contains("experiment-demo"));
}

#[test]
fn simulate_reports_a_patch_collision_without_modifying_the_tracked_file() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    let target = repo.path.join("factory-simulation.txt");
    fs::write(&target, "original committed contents").unwrap();
    fixture.git(&repo.path, &["add", "factory-simulation.txt"]);
    fixture.commit(&repo.path, "tracked simulation target");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.approved_workflow(&repo);
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    let tree = fixture.worktree(&repo, &id);
    let worktree_target = tree.join("factory-simulation.txt");

    let result = fixture.cli(["simulate", &id]);
    assert!(!result.status.success());
    let error = text(&result.stderr);
    assert!(error.contains("failed"), "{error}");
    assert!(error.contains("codex success"));
    assert!(error.contains("Simulated contributors  codex"));
    assert!(
        !error.contains("claude-code"),
        "verification cannot trigger failover"
    );
    assert!(!error.contains(fixture.home.to_str().unwrap()));
    assert!(!error.contains("private workflow proposal"));

    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    let output = text(&resumed.stdout);
    assert!(output.contains("Simulation"), "{output}");
    assert!(output.contains("failed"), "{output}");
    let repeated = fixture.cli(["simulate", &id]);
    assert!(!repeated.status.success());
    assert_eq!(repeated.stderr, result.stderr);
    assert_eq!(
        fs::read_to_string(target).unwrap(),
        "original committed contents"
    );
    assert_eq!(
        fs::read_to_string(worktree_target).unwrap(),
        "original committed contents"
    );
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );
}

#[test]
fn simulate_rejects_changed_source_dirty_worktree_and_cross_profile_runs() {
    let (fixture, repo) = registered_checkout();
    let changed_source = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &changed_source]).status.success());
    fixture.commit(&repo.path, "changed source base");
    let changed = fixture.cli(["simulate", &changed_source]);
    assert!(!changed.status.success());
    assert!(!text(&changed.stderr).contains(fixture.home.to_str().unwrap()));

    let dirty_worktree = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &dirty_worktree]).status.success());
    let tree = fixture.worktree(&repo, &dirty_worktree);
    fs::write(tree.join("private-notes.txt"), "unsaved edits").unwrap();
    let dirty = fixture.cli(["simulate", &dirty_worktree]);
    assert!(!dirty.status.success());
    let error = text(&dirty.stderr);
    assert!(error.contains("local changes"), "{error}");
    assert!(!error.contains("private-notes.txt"));
    assert!(!error.contains(fixture.home.to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(tree.join("private-notes.txt")).unwrap(),
        "unsaved edits"
    );

    fixture.set_profile("experiment");
    fixture.init();
    let hidden = fixture.cli(["simulate", &dirty_worktree]);
    assert!(!hidden.status.success());
    assert!(text(&hidden.stderr).contains("Unknown run"));
    assert!(!text(&hidden.stderr).contains(fixture.home.to_str().unwrap()));
}

#[test]
fn concurrent_simulations_save_one_result_and_replays_leave_it_intact() {
    let (fixture, _repo, id) = prepared_workflow();
    let db = fixture.enterprise_db();
    let children = [0, 1].map(|_| {
        fixture
            .command()
            .args(["simulate", &id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let results = children.map(|child| child.wait_with_output().unwrap());
    for output in &results {
        assert!(output.status.success(), "{}", text(&output.stderr));
    }
    assert_eq!(results[0].stdout, results[1].stdout);
    let rows: i64 = db
        .query_row("SELECT count(*) FROM simulations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let (patch, check, code, digest): (String, String, i32, String) = db
        .query_row(
            "SELECT patch, check_name, exit_code, evidence_sha256
             FROM simulations JOIN plans USING (run_id, revision, profile, base)
             WHERE run_id=? AND plan_digest=digest AND approved_at=decided_at AND state='approved'",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert!(patch.contains("+++ b/factory-simulation.txt"));
    assert!(patch.contains(&id));
    assert!(!patch.contains("private workflow proposal"));
    assert_eq!(check, "git apply --check --index");
    assert_eq!(code, 0);
    assert_eq!(digest.len(), 64);

    // A fresh CLI process should recover the checkpoint without any writes.
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let repeat = fixture.cli(["simulate", &id]);
    assert!(repeat.status.success(), "{}", text(&repeat.stderr));
    assert_eq!(repeat.stdout, results[0].stdout);
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("passed"));
    assert_eq!(version(), before);
}

#[test]
fn an_interrupted_save_leaves_no_partial_evidence_and_can_be_retried() {
    let (fixture, _repo, id) = prepared_workflow();
    let db = fixture.enterprise_db();
    for (timing, failure) in [
        ("AFTER", "RAISE(ABORT, 'interrupted')"),
        ("BEFORE", "RAISE(IGNORE)"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER interrupt_simulation {timing} INSERT ON simulations
             BEGIN SELECT {failure}; END;"
        ))
        .unwrap();
        let interrupted = fixture.cli(["simulate", &id, "--outcomes", "rate-limited"]);
        assert!(!interrupted.status.success());
        assert!(!text(&interrupted.stderr).contains("passed"));
        let rows: (i64, i64) = db
            .query_row(
                "SELECT (SELECT count(*) FROM simulation_dispatches),
                        (SELECT count(*) FROM simulations)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            rows,
            (0, 0),
            "attempts and evidence must roll back together"
        );
        let resumed = fixture.cli(["resume", &id]);
        assert!(resumed.status.success());
        assert!(text(&resumed.stdout).contains("worktree ready"));
        db.execute_batch("DROP TRIGGER interrupt_simulation")
            .unwrap();
    }
    let retry = fixture.cli(["simulate", &id, "--outcomes", "rate-limited"]);
    assert!(retry.status.success(), "{}", text(&retry.stderr));
    assert!(text(&retry.stdout).contains("passed"));
    assert!(text(&retry.stdout).contains("claude-code success"));
}

#[test]
fn resume_leaves_older_databases_unchanged_until_simulation_is_requested() {
    let (fixture, _repo, id) = prepared_workflow();
    let db = fixture.enterprise_db();
    db.execute("DROP TABLE simulations", []).unwrap();
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success());
    assert!(text(&resumed.stdout).contains("worktree ready"));
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='simulations'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    let simulation = fixture.cli(["simulate", &id]);
    assert!(simulation.status.success(), "{}", text(&simulation.stderr));
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("passed"));
}

#[test]
fn simulation_rejects_changed_evidence_or_a_changed_checkout_on_replay() {
    let (fixture, repo, id) = prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let db = fixture.enterprise_db();
    let reject_replay = || {
        for command in ["resume", "simulate"] {
            let output = fixture.cli([command, &id]);
            assert!(!output.status.success(), "{}", text(&output.stdout));
            assert!(output.stdout.is_empty());
            assert!(!text(&output.stderr).contains("private material"));
        }
    };
    for column in [
        "patch",
        "check_name",
        "git_dir",
        "approved_at",
        "evidence_sha256",
    ] {
        let old: String = db
            .query_row(&format!("SELECT {column} FROM simulations"), [], |r| {
                r.get(0)
            })
            .unwrap();
        let update = format!("UPDATE simulations SET {column}=?");
        db.execute(&update, ["private material"]).unwrap();
        reject_replay();
        db.execute(&update, [old]).unwrap();
    }
    db.execute("UPDATE simulations SET exit_code=1", [])
        .unwrap();
    reject_replay();
    db.execute("UPDATE simulations SET exit_code=0", [])
        .unwrap();
    assert!(fixture.cli(["resume", &id]).status.success());
    fs::write(
        fixture.worktree(&repo, &id).join("local.txt"),
        "private material",
    )
    .unwrap();
    reject_replay();
}
