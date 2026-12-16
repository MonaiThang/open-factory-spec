use super::*;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

const PRIVATE_EVENT: &str = "synthetic private trigger event";
const PRIVATE_DETAIL: &str = "synthetic private trigger detail";
const PRIVATE_FEEDBACK: &str = "synthetic private revision feedback";
const REPLACEMENT: &str = "synthetic private replacement plan";

fn with_legacy_settings() -> (Fixture, Repo) {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let grok = fixture.home.join("grok");
    fixture.write_private(
        &grok,
        "#!/bin/sh\nprintf 'unexpected Grok call\\n' >> \"$STUB_DIR/calls\"\nexit 99\n",
    );
    fs::set_permissions(&grok, fs::Permissions::from_mode(0o700)).unwrap();
    let settings = json!({
        "profile": "enterprise",
        "executables": {
            "codex": fixture.home.join("planner-stub"),
            "grok": "relative-retired-grok"
        },
        "specialistSkills": {"enterprise": {"grok-build": ["obsolete private skill"]}},
        "specialistTriggers": {"enterprise": {"grok-build": [legacy_trigger()]}}
    });
    fixture.write_private(&fixture.config.join("settings.yaml"), settings.to_string());
    (fixture, repo)
}

fn legacy_trigger() -> Value {
    json!({"source": "synthetic private trigger source", "event": PRIVATE_EVENT,
        "details": {"summary": PRIVATE_DETAIL}})
}

fn assert_no_legacy_details(fixture: &Fixture, output: &Output) {
    assert_private(fixture, output);
    let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for secret in [
        "synthetic private trigger source",
        PRIVATE_EVENT,
        PRIVATE_DETAIL,
        PRIVATE_FEEDBACK,
        REPLACEMENT,
        "private workflow proposal",
    ] {
        assert!(
            !combined.contains(secret),
            "disclosed {secret:?}: {combined}"
        );
    }
}

fn run_line<'a>(summary: &'a str, id: &str) -> &'a str {
    summary
        .lines()
        .find(|line| line.starts_with(id))
        .unwrap_or_else(|| panic!("missing {id} in {summary}"))
}

#[test]
fn specialist_intake_is_removed_and_legacy_settings_are_inert() {
    let (fixture, repo) = with_legacy_settings();
    let help = fixture.cli(["plan", "--help"]);
    assert!(help.status.success());
    assert!(!text(&help.stdout).contains("--specialist"));

    let input = request(&fixture);
    let selection = fixture.home.join("private-selection.yaml");
    fixture.write_private(&selection, json!({"trigger": legacy_trigger()}).to_string());
    let rejected = fixture
        .command()
        .arg("plan")
        .arg(&repo.path)
        .arg("--request")
        .arg(&input)
        .arg("--specialist")
        .arg(selection)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let error = text(&rejected.stderr);
    assert!(
        error.contains("unexpected argument") && error.contains("--specialist"),
        "{error}"
    );
    assert_no_legacy_details(&fixture, &rejected);
    assert!(!fixture.home.join("calls").exists());

    let result = plan(&fixture, &repo.path, &input);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_legacy_details(&fixture, &result);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
    let (attempts, tool): (i64, String) = fixture
        .enterprise_db()
        .query_row(
            "SELECT count(*), min(tool) FROM planning_attempts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((attempts, tool.as_str()), (1, "codex"));
    let legacy_table: bool = fixture
        .enterprise_db()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='specialist_runs')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!legacy_table);
}

fn save_legacy_selection(db: &Connection, id: &str) {
    db.execute_batch(
        "CREATE TABLE specialist_runs (
           run_id TEXT PRIMARY KEY REFERENCES planning_attempts(run_id),
           selection TEXT NOT NULL, digest TEXT NOT NULL
         );",
    )
    .unwrap();
    let selection = json!({"trigger": legacy_trigger()}).to_string();
    let checksum = format!("{:x}", Sha256::digest(format!("{id}\0{selection}")));
    db.execute(
        "INSERT INTO specialist_runs VALUES (?, ?, ?)",
        params![id, selection, checksum],
    )
    .unwrap();
}

#[test]
fn retired_live_attempt_is_preserved_without_decoding_or_retrying_it() {
    let (fixture, repo) = with_legacy_settings();
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    let id = summary.split_whitespace().next().unwrap();
    let mut review = Terminal::review(&fixture, id);
    review.send(b"approve\n");
    assert!(review.wait().success());

    let db = fixture.enterprise_db();
    db.execute(
        "UPDATE planning_attempts SET tool='codex-specialist' WHERE run_id=?",
        [id],
    )
    .unwrap();
    save_legacy_selection(&db, id);
    // The old provider tag cannot be decoded by the current live runner.
    let body = r#"{"tool":"grok-build","fallback":null,"stage":"Implementing","patch":"","evidence":[],"review":null}"#;
    let record = db
        .query_row(
            "SELECT p.digest, p.decided_at, p.checkout, p.repository, p.base, w.path, w.git_dir
             FROM plans p JOIN worktrees w USING (run_id, revision) WHERE run_id=?",
            [id],
            |row| {
                let field = |i: usize| row.get::<_, String>(i);
                Ok(json!([
                    "",
                    "enterprise",
                    id,
                    1,
                    [field(0)?, field(1)?],
                    field(2)?,
                    field(3)?,
                    field(4)?,
                    field(5)?,
                    field(6)?,
                    body
                ]))
            },
        )
        .unwrap();
    let hash = format!("{:x}", Sha256::digest(record.to_string()));
    db.execute(
        "INSERT INTO live_changes (run_id, revision, body, sha256) VALUES (?, 1, ?, ?)",
        params![id, body, hash],
    )
    .unwrap();

    for output in [fixture.status(None), fixture.cli(["resume", id])] {
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert!(run_line(&text(&output.stdout), id).contains("retired"));
        assert_no_legacy_details(&fixture, &output);
    }
    let rejected = fixture.cli(["implement", id]);
    assert!(!rejected.status.success());
    assert!(text(&rejected.stderr).contains("retired"));
    assert_no_legacy_details(&fixture, &rejected);
    let saved: (String, String) = db
        .query_row(
            "SELECT body, sha256 FROM live_changes WHERE run_id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(saved, (body.to_owned(), hash));
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}

fn save_legacy_rehearsal(db: &Connection, id: &str) {
    let (digest, approval, base, git_dir): (String, String, String, String) = db
        .query_row(
            "SELECT p.digest, p.decided_at, p.base, w.git_dir
             FROM plans p JOIN worktrees w USING (run_id, revision) WHERE run_id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let attempts = "- candidate: grok-build\n  outcome: unavailable\n";
    let record = format!(
        "enterprise\0{id}\0{revision}\0{digest}\0{approval}\0{base}\0{git_dir}\0{attempts}",
        revision = 1
    );
    let checksum = format!("{:x}", Sha256::digest(record));
    db.execute(
        "INSERT INTO simulation_dispatches (run_id, revision, attempts, attempts_sha256)
         VALUES (?, 1, ?, ?)",
        params![id, attempts, checksum],
    )
    .unwrap();
}

#[test]
fn retired_approvals_and_attempts_stay_read_only_among_ordinary_runs() {
    let (fixture, repo) = with_legacy_settings();
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    let marker_only = summary.split_whitespace().next().unwrap();
    let mut review = Terminal::review(&fixture, marker_only);
    review.send(format!("revise\n{PRIVATE_FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    let replacement = fixture.home.join("replacement.md");
    fixture.write_private(&replacement, REPLACEMENT);
    let replacement = replacement.to_str().unwrap();
    let revised = fixture.cli(["revise", marker_only, "--plan", replacement]);
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    let mut review = Terminal::review(&fixture, marker_only);
    review.send(b"approve\n");
    assert!(review.wait().success());

    let selection_only = fixture.approved_workflow(&repo);
    let ordinary = fixture.approved_workflow(&repo);
    let prepared = fixture.cli(["prepare", &selection_only]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));

    let db = fixture.enterprise_db();
    db.execute(
        "UPDATE planning_attempts SET tool='codex-specialist' WHERE run_id=?",
        [marker_only],
    )
    .unwrap();
    let no_plan = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO planning_attempts (run_id, profile, tool, checkout, repository, base, request_sha256)
         SELECT ?1, profile, tool, checkout, repository, base, request_sha256
         FROM planning_attempts WHERE run_id=?2",
        [no_plan.as_str(), marker_only],
    ).unwrap();
    // Older databases can retain a selection even when its intake row is missing.
    db.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
    save_legacy_selection(&db, &selection_only);
    save_legacy_rehearsal(&db, &selection_only);

    let data_version = || {
        db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = data_version();
    let worktrees_before = fixture.git_output(&repo.path, &["worktree", "list", "--porcelain"]);
    let status = fixture.status(None);
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert_no_legacy_details(&fixture, &status);
    let listed = text(&status.stdout);
    for (id, checkpoint) in [
        (marker_only, "revision 2  approved"),
        (&selection_only, "revision 1  approved"),
        (&no_plan, "no plan saved"),
    ] {
        for output in [fixture.status(Some(id)), fixture.cli(["resume", id])] {
            assert!(output.status.success(), "{}", text(&output.stderr));
            assert_no_legacy_details(&fixture, &output);
            let summary = text(&output.stdout);
            for line in [run_line(&listed, id), run_line(&summary, id)] {
                assert!(
                    line.contains("retired") && line.contains(checkpoint),
                    "{line}"
                );
            }
        }

        let commands: &[&[&str]] = &[
            &["review", id],
            &["prepare", id],
            &["simulate", id, "--outcomes", "success"],
            &["implement", id],
            &["verify", id, "--checks", replacement],
            &["review-change", id],
            &["review-change", id, "--agent"],
            &["revise", id, "--agent"],
            &["revise", id, "--plan", replacement],
            &["deliver", id, "--proposal", replacement],
            &["handoff", id],
        ];
        for args in commands {
            let refused = fixture.cli(*args);
            assert!(!refused.status.success(), "accepted {args:?}");
            let error = text(&refused.stderr);
            assert!(error.contains("retired"), "{args:?}: {error}");
            assert_no_legacy_details(&fixture, &refused);
        }
    }
    assert_eq!(data_version(), before);
    assert_eq!(
        fixture.git_output(&repo.path, &["worktree", "list", "--porcelain"]),
        worktrees_before
    );
    for id in [marker_only, &selection_only] {
        assert!(
            fixture
                .git_output(&fixture.worktree(&repo, id), &["status", "--porcelain"])
                .is_empty()
        );
    }
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );

    let ordinary_line = run_line(&listed, &ordinary);
    assert!(ordinary_line.contains("revision 1  approved") && !ordinary_line.contains("retired"));
    for command in ["prepare", "simulate", "resume"] {
        let output = fixture.cli([command, &ordinary]);
        assert!(
            output.status.success(),
            "{command}: {}",
            text(&output.stderr)
        );
        assert_no_legacy_details(&fixture, &output);
    }
}
