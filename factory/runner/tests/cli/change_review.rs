use super::*;

fn simulate(fixture: &Fixture, id: &str) -> Output {
    fixture.cli(["simulate", id, "--outcomes", "unavailable,success"])
}

#[cfg(unix)]
fn assert_change_state(fixture: &Fixture, id: &str, state: &str) {
    let status = fixture.status(Some(id));
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert!(
        text(&status.stdout).contains(state),
        "{}",
        text(&status.stdout)
    );
}

#[cfg(unix)]
fn assert_reviewer(prompt: &str, reviewer: &str) {
    let line = prompt
        .lines()
        .find(|line| line.to_ascii_lowercase().contains("reviewer"))
        .unwrap_or_else(|| panic!("missing reviewer in prompt:\n{prompt}"));
    assert!(line.ends_with(reviewer), "{line}");
}

fn assert_no_saved_review_content(fixture: &Fixture, output: &str) {
    for private in [
        fixture.home.to_str().unwrap(),
        "private workflow proposal",
        "replacement plan contents",
        "Please clarify the generated change.",
        "demo",
        "factory-simulation.txt",
        "diff --git",
    ] {
        assert!(
            !output.contains(private),
            "unexpected {private:?} in {output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_unsaved_review_is_never_presented_for_a_decision() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let db = fixture.enterprise_db();
    db.execute_batch(
        "CREATE TRIGGER ignore_review BEFORE INSERT ON change_reviews
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let mut failed = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(!failed.wait().success());
    let output = text(&failed.output);
    assert!(
        output.contains("Cannot save the simulated review"),
        "{output}"
    );
    assert!(!output.contains("stop > "));
    assert_no_saved_review_content(&fixture, &output);

    db.execute_batch("DROP TRIGGER ignore_review").unwrap();
    let mut retry = Terminal::open(&fixture, "review-change", &id);
    retry.send(b"approve\n");
    assert!(retry.wait().success());
    assert_change_state(&fixture, &id, "change approved");
}

#[cfg(unix)]
#[test]
fn successful_change_review_shows_evidence_and_records_approval() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    let simulated = fixture.cli(["simulate", &id]);
    assert!(simulated.status.success(), "{}", text(&simulated.stderr));

    let mut review = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&review.output);
    assert!(prompt.contains("factory-simulation.txt"), "{prompt}");
    assert!(prompt.contains("private workflow proposal"), "{prompt}");
    assert!(prompt.contains("Simulated contributors  codex"), "{prompt}");
    assert!(prompt.contains("git apply --check --index"), "{prompt}");
    assert_reviewer(&prompt, "claude-code");
    assert!(prompt.to_ascii_lowercase().contains("finding"), "{prompt}");
    assert!(
        prompt.ends_with("Type approve, revise or stop > "),
        "{prompt}"
    );
    review.send(b"approve\n");
    assert!(review.wait().success());

    assert_change_state(&fixture, &id, "change approved");
    let status = fixture.status(Some(&id));
    assert!(status.status.success());
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert!(text(&resumed.stdout).contains("change approved"));
    assert_no_saved_review_content(&fixture, &text(&status.stdout));
    assert_no_saved_review_content(&fixture, &text(&resumed.stdout));
}

#[cfg(unix)]
fn historical_review(fixture: &Fixture, id: &str) -> String {
    let mut history = Terminal::spawn(fixture, &["review-change", id]);
    assert!(history.wait().success(), "{}", text(&history.output));
    let output = text(&history.output);
    assert!(output.contains("read-only"), "{output}");
    assert!(!output.contains("stop > "));
    assert!(!output.contains("Use revise"));
    output
}

#[cfg(unix)]
fn assert_history_blocked(fixture: &Fixture, id: &str) {
    let mut history = Terminal::spawn(fixture, &["review-change", id]);
    assert!(!history.wait().success());
    assert_no_saved_review_content(fixture, &text(&history.output));
    let resume = fixture.cli(["resume", id]);
    assert!(!resume.status.success());
    assert_no_saved_review_content(fixture, &text(&resume.stdout));
    assert_no_saved_review_content(fixture, &text(&resume.stderr));
}

#[cfg(unix)]
#[test]
fn approved_change_remains_readable_after_source_head_advances() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    assert!(simulate(&fixture, &id).status.success());
    let mut review = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&review.output);
    review.send(b"approve\n");
    assert!(review.wait().success());
    fixture.commit(&repo.path, "advance the source checkout");
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let edit = repo.path.join("notes.txt");
    fs::write(&edit, "staged").unwrap();
    fixture.git(&repo.path, &["add", "notes.txt"]);
    fs::write(&edit, "unsaved").unwrap();
    let db = fixture.enterprise_db();
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let output = historical_review(&fixture, &id);
    assert!(output.contains("Simulated change approved"));
    assert!(output.contains(&format!("Base {base}")));
    assert!(output.contains("private workflow proposal"));
    assert!(output.contains("factory-simulation.txt"));
    for prefix in [
        "Review SHA-256",
        "Evidence SHA-256",
        "Fresh simulated sessions",
    ] {
        let line = prompt
            .lines()
            .find(|line| line.starts_with(prefix))
            .unwrap();
        assert!(output.contains(line), "{line}");
    }
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    let summary = text(&resumed.stdout);
    assert!(summary.contains("read-only"));
    assert!(summary.contains("Simulated change approved"));
    assert_no_saved_review_content(&fixture, &summary);

    let redirected = fixture.cli(["review-change", &id]);
    assert!(!redirected.status.success());
    assert_no_saved_review_content(&fixture, &text(&redirected.stdout));
    assert_no_saved_review_content(&fixture, &text(&redirected.stderr));
    let mut retry = Terminal::spawn(&fixture, &["review-change", &id, "--outcomes", "success"]);
    assert!(!retry.wait().success());
    assert_no_saved_review_content(&fixture, &text(&retry.output));
    for command in ["prepare", "simulate"] {
        assert!(!fixture.cli([command, &id]).status.success());
    }
    assert_eq!(version(), before);
    assert_eq!(fixture.git_output(&repo.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fixture.git_output(&repo.path, &["show", ":notes.txt"]),
        "staged"
    );
    assert_eq!(fs::read_to_string(edit).unwrap(), "unsaved");
}

#[cfg(unix)]
#[test]
fn historical_change_requests_show_feedback_without_accepting_decisions() {
    for stopped in [false, true] {
        let (fixture, repo, id) = super::simulation::prepared_workflow();
        assert!(simulate(&fixture, &id).status.success());
        let mut review = Terminal::open(&fixture, "review-change", &id);
        review.send(b"revise\nPlease clarify the generated change.\n");
        assert!(review.wait().success());
        let mut request = Terminal::open(&fixture, "review-change", &id);
        if stopped {
            request.send(b"stop\n");
            assert!(request.wait().success());
        }
        fixture.commit(&repo.path, "new work");
        if !stopped {
            request.send(b"stop\n");
            assert!(!request.wait().success());
        }
        let state = if stopped {
            "change stopped"
        } else {
            "change revision_requested"
        };
        let output = historical_review(&fixture, &id);
        assert!(output.contains(state));
        assert!(output.contains("Please clarify the generated change."));
        assert_eq!(output.contains("Run stopped at"), stopped);
        let resumed = fixture.cli(["resume", &id]);
        assert!(resumed.status.success());
        assert!(text(&resumed.stdout).contains(state));
        assert_no_saved_review_content(&fixture, &text(&resumed.stdout));
        let replacement = fixture
            .command()
            .args(["revise", &id, "--plan"])
            .arg(fixture.home.join("plan.md"))
            .output()
            .unwrap();
        assert!(!replacement.status.success());
        assert_change_state(&fixture, &id, state);
    }
}

#[cfg(unix)]
#[test]
fn changed_source_cannot_start_or_finish_a_review() {
    let (fixture, repo, pending) = super::simulation::prepared_workflow();
    assert!(simulate(&fixture, &pending).status.success());
    let mut prompt = Terminal::open(&fixture, "review-change", &pending);
    let unreviewed = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &unreviewed]).status.success());
    assert!(simulate(&fixture, &unreviewed).status.success());
    let paused = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &paused]).status.success());
    assert!(fixture.cli(["simulate", &paused]).status.success());
    drop(Terminal::open_args(
        &fixture,
        &["review-change", &paused, "--outcomes", "denied"],
    ));
    fixture.commit(&repo.path, "new work");
    prompt.send(b"approve\n");
    assert!(!prompt.wait().success());
    for id in [&pending, &unreviewed, &paused] {
        assert_history_blocked(&fixture, id);
    }
    assert_change_state(&fixture, &pending, "change pending");
    assert_change_state(&fixture, &paused, "change paused");
    let count: i64 = fixture
        .enterprise_db()
        .query_row(
            "SELECT count(*) FROM change_reviews WHERE run_id=?",
            [&unreviewed],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[cfg(unix)]
#[test]
fn historical_implementation_requires_an_explicit_stop() {
    let (fixture, repo, stopped) = super::simulation::prepared_workflow();
    let paused = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &paused]).status.success());
    for id in [&paused, &stopped] {
        assert!(
            !fixture
                .cli(["simulate", id, "--outcomes", "partial"])
                .status
                .success()
        );
    }
    let mut review = Terminal::open(&fixture, "review-change", &stopped);
    review.send(b"stop\n");
    assert!(review.wait().success());
    fixture.commit(&repo.path, "new work");
    assert_history_blocked(&fixture, &paused);
    let output = historical_review(&fixture, &stopped);
    assert!(output.contains("codex partial"));
    assert!(output.contains("implementation stopped"));
    assert!(!output.contains("Simulated reviewer"));
    let resumed = fixture.cli(["resume", &stopped]);
    assert!(resumed.status.success());
    assert!(text(&resumed.stdout).contains("implementation stopped"));
    assert_no_saved_review_content(&fixture, &text(&resumed.stdout));
}

#[cfg(unix)]
#[test]
fn historical_replay_still_checks_registration_worktree_and_evidence() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    assert!(simulate(&fixture, &id).status.success());
    let mut review = Terminal::open(&fixture, "review-change", &id);
    review.send(b"stop\n");
    assert!(review.wait().success());
    fixture.commit(&repo.path, "new work");
    fixture.set_profile("experiment");
    fixture.init();
    assert_history_blocked(&fixture, &id);
    fixture.set_profile("enterprise");
    fixture.set_repositories(&[], &[]);
    assert_history_blocked(&fixture, &id);
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.git(
        &repo.path,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/other.git",
        ],
    );
    assert_history_blocked(&fixture, &id);
    fixture.git(&repo.path, &["remote", "set-url", "origin", &repo.origin()]);
    let edit = fixture.worktree(&repo, &id).join("notes.txt");
    fs::write(&edit, "preserve").unwrap();
    assert_history_blocked(&fixture, &id);
    fs::rename(edit, fixture.home.join("saved-notes")).unwrap();
    let db = fixture.enterprise_db();
    for (table, column) in [
        ("plans", "digest"),
        ("simulation_dispatches", "attempts_sha256"),
        ("simulations", "evidence_sha256"),
        ("change_reviews", "review_sha256"),
    ] {
        let original: String = db
            .query_row(&format!("SELECT {column} FROM {table}"), [], |r| r.get(0))
            .unwrap();
        let update = format!("UPDATE {table} SET {column}=?");
        db.execute(&update, ["invalid"]).unwrap();
        assert_history_blocked(&fixture, &id);
        db.execute(&update, [original]).unwrap();
    }
    assert!(historical_review(&fixture, &id).contains("change stopped"));
}

#[cfg(unix)]
#[test]
fn failed_check_cannot_be_approved_and_can_be_stopped() {
    let (fixture, repo) = registered_checkout();
    let target = repo.path.join("factory-simulation.txt");
    fs::write(&target, "original contents").unwrap();
    fixture.git(&repo.path, &["add", "factory-simulation.txt"]);
    fixture.commit(&repo.path, "tracked simulation target");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.approved_workflow(&repo);
    assert!(fixture.cli(["prepare", &id]).status.success());
    let simulated = fixture.cli(["simulate", &id]);
    assert!(!simulated.status.success());
    assert!(text(&simulated.stderr).contains("failed"));

    let mut approve = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&approve.output);
    assert!(prompt.contains("Type revise or stop > "), "{prompt}");
    approve.send(b"approve\n");
    assert!(!approve.wait().success());
    assert_change_state(&fixture, &id, "change pending");

    let mut stop = Terminal::open(&fixture, "review-change", &id);
    assert!(text(&stop.output).contains("Type revise or stop > "));
    stop.send(b"stop\n");
    assert!(stop.wait().success());
    assert_change_state(&fixture, &id, "change stopped");
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert!(text(&resumed.stdout).contains("change stopped"));
}

#[cfg(unix)]
#[test]
fn killed_prompt_leaves_review_pending_and_stale_terminal_cannot_overwrite_approval() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    assert!(simulate(&fixture, &id).status.success());

    let mut abandoned = Terminal::open(&fixture, "review-change", &id);
    abandoned.child.kill().unwrap();
    let _ = abandoned.child.wait().unwrap();
    assert_change_state(&fixture, &id, "change pending");

    let mut current = Terminal::open(&fixture, "review-change", &id);
    let mut stale = Terminal::open(&fixture, "review-change", &id);
    current.send(b"approve\n");
    assert!(current.wait().success());
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    assert_change_state(&fixture, &id, "change approved");
}

#[cfg(unix)]
fn requested_change() -> (Fixture, String) {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    let simulated = simulate(&fixture, &id);
    assert!(simulated.status.success(), "{}", text(&simulated.stderr));
    let mut review = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&review.output);
    assert!(
        prompt.contains("Simulated contributors  claude-code"),
        "{prompt}"
    );
    assert_reviewer(&prompt, "codex");
    review.send(b"revise\nPlease clarify the generated change.\n");
    assert!(review.wait().success(), "{}", text(&review.output));
    assert_change_state(&fixture, &id, "change revision_requested");
    (fixture, id)
}

#[cfg(unix)]
#[test]
fn owner_can_stop_an_outstanding_change_revision_request() {
    let (fixture, id) = requested_change();
    let db = fixture.enterprise_db();
    // Use a distinct request time even if both decisions take place in one second.
    db.execute(
        "UPDATE change_reviews SET decided_at='2025-01-02 03:04:05'",
        [],
    )
    .unwrap();
    let receipt = || -> (String, String, String, String, String) {
        db.query_row(
            "SELECT p.decided_at, r.review, r.review_sha256, r.decided_at,
                    COALESCE(r.feedback, r.stopped_feedback)
             FROM change_reviews r JOIN plans p USING (run_id, revision) WHERE run_id=?",
            [&id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap()
    };
    let before = receipt();
    let mut request = Terminal::open(&fixture, "review-change", &id);
    let mut stale = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&request.output);
    assert!(prompt.contains("Please clarify the generated change."));
    assert!(prompt.contains("Revision requested at 2025-01-02 03:04:05 UTC."));
    assert!(prompt.contains("keep the request open or type stop"));
    assert!(!prompt.contains("Type approve"));
    request.send(b"stop\n");
    assert!(request.wait().success(), "{}", text(&request.output));
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    assert!(text(&stale.output).contains("stale"));
    assert_eq!(receipt(), before);
    let stopped: String = db
        .query_row(
            "SELECT stopped_at FROM change_reviews WHERE state='stopped' AND feedback IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_change_state(
        &fixture,
        &id,
        "approved  workflow  simulated change stopped",
    );

    let plan = fixture.home.join("replacement-plan.md");
    fixture.write_private(&plan, "replacement plan contents");
    let replacement = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(plan)
        .output()
        .unwrap();
    assert!(!replacement.status.success());
    assert!(text(&replacement.stderr).contains("requires a revision request"));
    let mut closed = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(closed.wait().success());
    let output = text(&closed.output);
    assert!(output.contains("Simulated change stopped"), "{output}");
    assert!(output.contains("Please clarify the generated change."));
    assert!(output.contains("Revision requested at 2025-01-02 03:04:05 UTC."));
    assert!(output.contains(&format!("Run stopped at {stopped} UTC.")));
    assert!(!output.contains("Use revise"));
    for command in ["status", "resume", "simulate"] {
        let replay = fixture.cli([command, &id]);
        assert!(replay.status.success(), "{}", text(&replay.stderr));
        assert!(text(&replay.stdout).contains("change stopped"));
        assert_no_saved_review_content(&fixture, &text(&replay.stdout));
        assert_no_saved_review_content(&fixture, &text(&replay.stderr));
    }
    assert_eq!(receipt(), before);
}

#[cfg(unix)]
#[test]
fn legacy_change_request_upgrades_only_on_a_committed_stop() {
    let (fixture, id) = requested_change();
    let db = fixture.enterprise_db();
    db.execute_batch(
        "ALTER TABLE change_reviews DROP COLUMN stopped_feedback;
         ALTER TABLE change_reviews DROP COLUMN stopped_at;",
    )
    .unwrap();
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    assert!(fixture.cli(["resume", &id]).status.success());
    drop(Terminal::open(&fixture, "review-change", &id));
    for input in ["\n", "approve\n", "revise\n", "stop later\n"] {
        let mut review = Terminal::open(&fixture, "review-change", &id);
        review.send(input.as_bytes());
        assert_eq!(review.wait().success(), input == "\n");
    }
    assert_eq!(version(), before);
    db.execute_batch(
        "CREATE TRIGGER interrupt_stop BEFORE UPDATE ON change_reviews
         BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    let mut failed = Terminal::open(&fixture, "review-change", &id);
    failed.send(b"stop\n");
    assert!(!failed.wait().success());
    let added: i64 = db
        .query_row(
            "SELECT count(*) FROM pragma_table_info('change_reviews')
             WHERE name IN ('stopped_at', 'stopped_feedback')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(added, 0);
    assert_change_state(&fixture, &id, "change revision_requested");
    db.execute_batch("DROP TRIGGER interrupt_stop").unwrap();
    let mut retry = Terminal::open(&fixture, "review-change", &id);
    retry.send(b"stop\n");
    assert!(retry.wait().success(), "{}", text(&retry.output));
    assert_change_state(&fixture, &id, "change stopped");
    let mut closed = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(closed.wait().success());
    assert!(text(&closed.output).contains("Please clarify the generated change."));
}

#[cfg(unix)]
#[test]
fn stale_prompts_cannot_cancel_a_different_change_request() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    assert!(simulate(&fixture, &id).status.success());
    let mut pending = Terminal::open(&fixture, "review-change", &id);
    let mut current = Terminal::open(&fixture, "review-change", &id);
    current.send(b"revise\nAdd tests\n");
    assert!(current.wait().success());
    pending.send(b"stop\n");
    assert!(!pending.wait().success());
    let db = fixture.enterprise_db();
    for update in [
        "UPDATE change_reviews SET feedback='Different feedback'",
        "UPDATE change_reviews SET decided_at='2025-01-02 03:04:05'",
    ] {
        let mut stale = Terminal::open(&fixture, "review-change", &id);
        db.execute(update, []).unwrap();
        stale.send(b"stop\n");
        assert!(!stale.wait().success());
        assert!(text(&stale.output).contains("stale"));
        assert_change_state(&fixture, &id, "change revision_requested");
    }
}

#[cfg(unix)]
#[test]
fn revision_request_requires_a_new_plan_approval_and_resimulation() {
    let (fixture, id) = requested_change();
    let request_resume = fixture.cli(["resume", &id]);
    assert!(
        request_resume.status.success(),
        "{}",
        text(&request_resume.stderr)
    );
    let request_summary = text(&request_resume.stdout);
    assert!(request_summary.contains("change revision_requested"));
    assert_no_saved_review_content(&fixture, &request_summary);

    let plan = fixture.home.join("replacement-plan.md");
    fixture.write_private(&plan, "replacement plan contents");
    let mut stale = Terminal::open(&fixture, "review-change", &id);
    let revised = fixture
        .command()
        .current_dir(&fixture.home)
        .args(["revise", &id, "--plan"])
        .arg(&plan)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    let pending = fixture.status(Some(&id));
    assert!(pending.status.success());
    assert!(text(&pending.stdout).contains("revision 2  pending  workflow"));
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert!(!fixture.cli(["simulate", &id]).status.success());

    let mut plan_review = Terminal::review(&fixture, &id);
    plan_review.send(b"approve\n");
    assert!(plan_review.wait().success());
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    let next = text(&resumed.stdout);
    assert!(next.contains(&format!("simulate {id}")), "{next}");
    assert!(!next.contains(&format!("implement {id}")), "{next}");
    let simulated = simulate(&fixture, &id);
    assert!(simulated.status.success(), "{}", text(&simulated.stderr));
    assert!(text(&simulated.stdout).contains("Simulated contributors  claude-code"));

    for output in [
        text(&fixture.status(Some(&id)).stdout),
        text(&fixture.cli(["resume", &id]).stdout),
        text(&revised.stdout),
        text(&revised.stderr),
        request_summary,
    ] {
        assert_no_saved_review_content(&fixture, &output);
    }
}

#[test]
fn change_review_requires_a_terminal_and_does_not_disclose_saved_content() {
    let (fixture, _repo, id) = super::simulation::prepared_workflow();
    assert!(simulate(&fixture, &id).status.success());
    let result = fixture.cli(["review-change", &id]);
    assert!(!result.status.success());
    let output = format!("{}{}", text(&result.stdout), text(&result.stderr));
    assert_no_saved_review_content(&fixture, &output);
    assert!(!output.contains("Simulated contributors"));
    let reviews: i64 = fixture
        .enterprise_db()
        .query_row("SELECT count(*) FROM change_reviews", [], |r| r.get(0))
        .unwrap();
    assert_eq!(reviews, 0);
}

#[cfg(unix)]
#[test]
fn experiment_reviews_retry_in_distinct_sessions_and_resume_the_same_review() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[], &[repo.config()]);
    fixture.set_profile("experiment");
    fixture.init();
    let id = fixture.approved_workflow_in(&repo, "experiment");
    assert!(fixture.cli(["prepare", &id]).status.success());
    assert!(fixture.cli(["simulate", &id]).status.success());
    let args = ["review-change", &id, "--outcomes", "rate-limited"];
    let first = Terminal::open_args(&fixture, &args);
    let shown = text(&first.output);
    assert!(shown.contains("opencode/simulated-a rate-limited"));
    assert!(shown.contains("opencode/simulated-b success"));
    assert_reviewer(&shown, "opencode");
    let sessions = shown
        .lines()
        .find_map(|l| l.strip_prefix("Fresh simulated sessions  "))
        .unwrap();
    let (a, b) = sessions.split_once(", ").unwrap();
    assert_ne!(
        uuid::Uuid::parse_str(a).unwrap(),
        uuid::Uuid::parse_str(b).unwrap()
    );
    drop(first);
    let mut replay = Terminal::open(&fixture, "review-change", &id);
    assert_eq!(text(&replay.output), shown);
    replay.send(b"approve\n");
    assert!(replay.wait().success());
    assert_change_state(&fixture, &id, "change approved");
}

#[cfg(unix)]
fn stop_and_replay_incomplete_review(fixture: &Fixture, repo: &Repo, id: &str, reason: &str) {
    let mut close = Terminal::open(fixture, "review-change", id);
    let prompt = text(&close.output);
    assert!(prompt.contains("Simulated change paused"), "{prompt}");
    assert!(prompt.contains("leave the review paused"), "{prompt}");
    close.send(b"stop\n");
    assert!(close.wait().success());
    assert_change_state(fixture, id, "change stopped");

    let mut closed = Terminal::spawn(fixture, &["review-change", id]);
    assert!(closed.wait().success(), "{}", text(&closed.output));
    fixture.commit(&repo.path, "advance the source checkout");
    for output in [text(&closed.output), historical_review(fixture, id)] {
        assert!(output.contains("Simulated change stopped"), "{output}");
        assert!(output.contains(reason), "{output}");
        assert!(
            output.contains("No independent review completed."),
            "{output}"
        );
        assert!(!output.contains("paused"), "{output}");
        assert!(!output.contains("stop > "), "{output}");
    }
}

#[cfg(unix)]
#[test]
fn a_reviewer_failure_never_falls_back_to_the_implementer() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let mut failed = Terminal::open_args(
        &fixture,
        &["review-change", &id, "--outcomes", "unavailable"],
    );
    assert!(text(&failed.output).contains("leave the review paused"));
    failed.send(b"approve\n");
    assert!(!failed.wait().success());
    assert_change_state(&fixture, &id, "change paused");
    let mut conflicting =
        Terminal::spawn(&fixture, &["review-change", &id, "--outcomes", "success"]);
    assert!(!conflicting.wait().success());
    let (attempts, decision): (String, Option<String>) = fixture
        .enterprise_db()
        .query_row("SELECT review, decided_at FROM change_reviews", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert!(attempts.contains("claude-code"));
    assert!(!attempts.contains("codex"));
    assert!(decision.is_none());
    stop_and_replay_incomplete_review(&fixture, &repo, &id, "claude-code unavailable");
}

#[cfg(unix)]
#[test]
fn both_enterprise_contributors_are_excluded_after_a_real_revision_request() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let tree = fixture.worktree(&repo, &id);
    let registration = fs::read(tree.join(".git")).unwrap();
    let mut review = Terminal::open(&fixture, "review-change", &id);
    review.send(b"revise\nClarify the acceptance checks\n");
    assert!(review.wait().success());
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "replacement proposal");
    let revise = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(plan)
        .output()
        .unwrap();
    assert!(revise.status.success(), "{}", text(&revise.stderr));
    let mut approval = Terminal::review(&fixture, &id);
    approval.send(b"approve\n");
    assert!(approval.wait().success());
    let second = simulate(&fixture, &id);
    assert!(second.status.success(), "{}", text(&second.stderr));
    assert_eq!(fs::read(tree.join(".git")).unwrap(), registration);
    let mut blocked = Terminal::open(&fixture, "review-change", &id);
    let prompt = text(&blocked.output);
    assert!(
        prompt.contains("Simulated contributors  claude-code, codex"),
        "{prompt}"
    );
    assert!(prompt.contains("No eligible reviewer"));
    assert!(!prompt.contains("Type approve"));
    blocked.send(b"\n");
    assert!(blocked.wait().success());
    assert_change_state(&fixture, &id, "change paused");
    let db = fixture.enterprise_db();
    let original: (String, String, String) = db
        .query_row(
            "SELECT p.state, r.state, r.feedback FROM plans p JOIN change_reviews r
         USING (run_id, revision) WHERE revision=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        original,
        (
            "approved".into(),
            "revision_requested".into(),
            "Clarify the acceptance checks".into()
        )
    );
    stop_and_replay_incomplete_review(&fixture, &repo, &id, "No eligible reviewer");
}

#[cfg(unix)]
#[test]
fn approval_rechecks_profile_worktree_and_both_sets_of_evidence() {
    let (fixture, repo, id) = super::simulation::prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let db = fixture.enterprise_db();
    let reject = |mut terminal: Terminal| {
        terminal.send(b"approve\n");
        assert!(!terminal.wait().success());
        let pending: bool = db
            .query_row(
                "SELECT state='pending' AND decided_at IS NULL FROM change_reviews",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(pending);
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

    for (table, column) in [
        ("simulations", "patch"),
        ("simulation_dispatches", "attempts"),
        ("change_reviews", "review"),
        ("change_reviews", "review_sha256"),
    ] {
        let gate = Terminal::open(&fixture, "review-change", &id);
        let original: String = db
            .query_row(&format!("SELECT {column} FROM {table}"), [], |r| r.get(0))
            .unwrap();
        let update = format!("UPDATE {table} SET {column}=?");
        db.execute(&update, ["changed private evidence"]).unwrap();
        reject(gate);
        let resumed = fixture.cli(["resume", &id]);
        assert!(!resumed.status.success());
        assert!(!text(&resumed.stderr).contains("changed private evidence"));
        db.execute(&update, [original]).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn review_upgrades_an_older_database_only_when_explicitly_requested() {
    let (fixture, _, id) = super::simulation::prepared_workflow();
    assert!(fixture.cli(["simulate", &id]).status.success());
    let db = fixture.enterprise_db();
    db.execute("DROP TABLE change_reviews", []).unwrap();
    assert!(fixture.status(Some(&id)).status.success());
    assert!(fixture.cli(["resume", &id]).status.success());
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='change_reviews'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    let mut review = Terminal::open(&fixture, "review-change", &id);
    review.send(b"stop\n");
    assert!(review.wait().success());
    assert_change_state(&fixture, &id, "change stopped");
    let mut closed = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(closed.wait().success());
    assert!(text(&closed.output).contains("change stopped"));
    assert_change_state(&fixture, &id, "change stopped");
}
