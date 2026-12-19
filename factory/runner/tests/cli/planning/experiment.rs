use super::*;

pub(super) fn link_issue(db: &rusqlite::Connection, id: &str, url: &str, version: Option<&str>) {
    db.execute(
        "INSERT INTO planning_attempts (run_id, profile, tool, checkout, repository, base, request_sha256)
         SELECT run_id, profile, 'opencode', checkout, repository, base, digest FROM plans WHERE run_id=?",
        [id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO run_issues (run_id, url) VALUES (?, ?)",
        [id, url],
    )
    .unwrap();
    if let Some(version) = version {
        db.execute(
            "INSERT INTO ticket_versions (run_id, revision, digest) VALUES (?, 1, ?)",
            [id, version],
        )
        .unwrap();
    }
}

#[derive(Clone, Copy)]
enum Missing {
    Models,
    Executable,
}

fn experiment(missing: Option<Missing>) -> (Fixture, Repo) {
    let mut fixture = Fixture::new();
    let repo = fixture.repo("checkout", "experiment-demo");
    fixture.set_repositories(&[], &[repo.config()]);
    let bin = fixture.home.join("isolated-bin");
    create_private_dirs(&bin);
    let git = std::env::split_paths(&fixture.env[OsStr::new("PATH")])
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("Git is required for the fixture");
    std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    for name in ["codex", "claude"] {
        let executable = bin.join(name);
        fixture.write_private(
            &executable,
            "#!/bin/sh\nprintf 'called\\n' >> \"$HOME/enterprise-called\"\nexit 99\n",
        );
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let opencode = match missing {
        None | Some(Missing::Models) => {
            let executable = bin.join("opencode");
            fixture.write_private(
                &executable,
                "#!/bin/sh\nprintf 'called\\n' >> \"$HOME/opencode-called\"\nexit 99\n",
            );
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            executable
        }
        Some(Missing::Executable) => fixture.home.join("missing-opencode"),
    };
    fixture
        .env
        .insert("PATH".into(), bin.clone().into_os_string());
    let mut config = json!({
        "profile": "experiment",
        "executables": {
            "opencode": opencode,
            "codex": bin.join("codex"),
            "claude": bin.join("claude")
        }
    });
    if !matches!(missing, Some(Missing::Models)) {
        config["freeModels"] = json!(["opencode/example"]);
    }
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(&config).unwrap(),
    );
    fixture.init();
    (fixture, repo)
}

fn assert_no_dispatch(fixture: &Fixture) {
    assert!(!fixture.home.join("enterprise-called").exists());
    assert!(!fixture.home.join("opencode-called").exists());
}

#[cfg(target_os = "macos")]
mod saved_issues {
    use super::*;

    const URL: &str = "https://github.com/acme/demo/issues/62";
    const DENIED: &str = "Use a GitHub issue from a repository registered for experiments.";

    fn linked_plan(version: Option<&str>) -> (Fixture, Repo, Repo, String, rusqlite::Connection) {
        let (fixture, target) = experiment(None);
        let issues = fixture.repo("tickets", "demo");
        fixture.set_repositories(&[], &[target.config(), issues.config()]);
        let id = fixture.approved_workflow_in(&target, "experiment");
        let prepared = fixture.cli(["prepare", &id]);
        assert!(prepared.status.success(), "{}", text(&prepared.stderr));
        let db = rusqlite::Connection::open(fixture.state.join("experiment/runs.sqlite3")).unwrap();
        link_issue(&db, &id, URL, version);
        fixture.set_repositories(&[], &[target.config()]);
        (fixture, target, issues, id, db)
    }

    #[test]
    fn denied_review_preserves_verification_and_the_only_review_attempt() {
        let (fixture, target, issues, id, db) = linked_plan(Some(&"a".repeat(64)));
        let tree = fixture.worktree(&target, &id);
        fixture.write_private(&tree.join("example.txt"), "example\n");
        fixture.git(&tree, &["add", "example.txt"]);
        let patch = fixture.git_output(&tree, &["diff", "--cached", "--full-index"]) + "\n";
        let body = json!({
            "tool": "open-code", "stage": "Verified", "patch": patch,
            "evidence": [{"check": {"kind":"test", "argv":["true"]}, "exit":0, "summary":"passed"}]
        });
        save_first_live_change(&db, &id, &body.to_string());

        let mut denied = Terminal::spawn(&fixture, &["review-change", &id, "--agent"]);
        assert!(!denied.wait().success());
        let output = text(&denied.output);
        assert!(output.contains(DENIED), "{output}");
        assert_no_dispatch(&fixture);
        let attempts: i64 = db
            .query_row("SELECT count(*) FROM experiment_attempts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attempts, 0);

        fixture.set_repositories(&[], &[target.config(), issues.config()]);
        let mut saved = Terminal::open(&fixture, "review-change", &id);
        assert!(text(&saved.output).contains("Use review-change RUN-ID --agent"));
        saved.send(b"\n");
        assert!(saved.wait().success());
    }

    #[test]
    fn denied_link_only_plan_does_not_consume_implementation() {
        let (fixture, _, _, id, db) = linked_plan(None);
        let result = fixture.cli(["implement", &id]);
        assert!(!result.status.success());
        assert!(
            text(&result.stderr).contains(DENIED),
            "{}",
            text(&result.stderr)
        );
        assert_no_dispatch(&fixture);
        let attempts: i64 = db.query_row(
            "SELECT (SELECT count(*) FROM live_changes) + (SELECT count(*) FROM experiment_attempts)",
            [], |r| r.get(0),
        ).unwrap();
        assert_eq!(attempts, 0);
    }

    #[test]
    fn denied_link_only_plan_does_not_consume_revision() {
        let (fixture, _, _, id, db) = linked_plan(None);
        db.execute(
            "UPDATE plans SET state='revision_requested', feedback='Cover edge cases' WHERE run_id=?",
            [&id],
        ).unwrap();
        let result = fixture.cli(["revise", &id, "--agent"]);
        assert!(!result.status.success());
        assert!(
            text(&result.stderr).contains(DENIED),
            "{}",
            text(&result.stderr)
        );
        assert_no_dispatch(&fixture);
        let attempts: i64 = db.query_row(
            "SELECT (SELECT count(*) FROM revision_attempts) + (SELECT count(*) FROM experiment_attempts)",
            [], |r| r.get(0),
        ).unwrap();
        assert_eq!(attempts, 0);
    }
}

fn assert_private_output(fixture: &Fixture, output: &Output) {
    let output = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for private in [
        REQUEST,
        PLAN.trim(),
        "private workflow proposal",
        "private feedback",
        fixture.home.to_str().unwrap(),
    ] {
        assert!(!output.contains(private), "disclosed {private:?}: {output}");
    }
}

#[test]
fn unapproved_models_or_missing_executable_block_all_live_experiment_routes() {
    for missing in [Missing::Models, Missing::Executable] {
        let (fixture, repo) = experiment(Some(missing));
        let planned = plan(&fixture, &repo.path, &request(&fixture));
        assert!(!planned.status.success());
        assert_private_output(&fixture, &planned);
        assert_no_dispatch(&fixture);
        let db = rusqlite::Connection::open(fixture.state.join("experiment/runs.sqlite3")).unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM plans", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        let approved = fixture.approved_workflow_in(&repo, "experiment");
        let prepared = fixture.cli(["prepare", &approved]);
        assert!(prepared.status.success(), "{}", text(&prepared.stderr));
        let implemented = fixture.cli(["implement", &approved]);
        assert!(!implemented.status.success());
        assert_private_output(&fixture, &implemented);
        assert_no_dispatch(&fixture);
        assert!(
            fixture
                .git_output(
                    &fixture.worktree(&repo, &approved),
                    &["status", "--porcelain"]
                )
                .is_empty()
        );

        let revision = fixture.start_workflow(&repo);
        let mut review = Terminal::review(&fixture, &revision);
        review.send(b"revise\nprivate feedback\n");
        assert!(review.wait().success());
        let revised = fixture.cli(["revise", &revision, "--agent"]);
        assert!(!revised.status.success());
        assert_private_output(&fixture, &revised);
        assert_no_dispatch(&fixture);
        let status = fixture.status(Some(&revision));
        assert!(status.status.success());
        assert_private_output(&fixture, &status);
    }
}

#[test]
fn experiment_rejects_research_intake_before_dispatch() {
    let (fixture, repo) = experiment(Some(Missing::Models));
    let research = uuid::Uuid::new_v4().to_string();
    let output = fixture
        .command()
        .arg("plan")
        .arg(&repo.path)
        .arg("--request")
        .arg(request(&fixture))
        .args(["--research", &research])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_private_output(&fixture, &output);
    let error = text(&output.stderr).to_ascii_lowercase();
    assert!(error.contains("experiment"), "{error}");
    assert_no_dispatch(&fixture);
}

#[test]
fn workflow_ids_are_not_visible_across_profiles() {
    let (fixture, repo) = experiment(Some(Missing::Executable));
    let enterprise_repo = fixture.repo("enterprise-checkout", "enterprise-demo");
    fixture.set_repositories(&[enterprise_repo.config()], &[repo.config()]);
    let experiment_run = fixture.start_workflow(&repo);
    fixture.set_profile("enterprise");
    fixture.init();
    let enterprise_run = fixture.start_workflow(&enterprise_repo);
    for command in ["status", "resume", "prepare", "implement"] {
        let result = fixture.cli([command, &experiment_run]);
        assert!(!result.status.success());
        assert!(
            text(&result.stderr).contains("Unknown run"),
            "{}",
            text(&result.stderr)
        );
        assert_private_output(&fixture, &result);
    }
    fixture.set_profile("experiment");
    for command in ["status", "resume", "prepare", "implement"] {
        let result = fixture.cli([command, &enterprise_run]);
        assert!(!result.status.success());
        assert!(
            text(&result.stderr).contains("Unknown run"),
            "{}",
            text(&result.stderr)
        );
        assert_private_output(&fixture, &result);
    }
    assert_no_dispatch(&fixture);
}
