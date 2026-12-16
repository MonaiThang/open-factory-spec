use super::*;

#[derive(Clone, Copy)]
enum Missing {
    Models,
    Executable,
}

fn experiment(missing: Missing) -> (Fixture, Repo) {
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
    for name in ["codex", "claude", "grok"] {
        let executable = bin.join(name);
        fixture.write_private(
            &executable,
            "#!/bin/sh\nprintf 'called\\n' >> \"$HOME/enterprise-called\"\nexit 99\n",
        );
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let opencode = match missing {
        Missing::Models => {
            let executable = bin.join("opencode");
            fixture.write_private(
                &executable,
                "#!/bin/sh\nprintf 'called\\n' >> \"$HOME/opencode-called\"\nexit 99\n",
            );
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            executable
        }
        Missing::Executable => fixture.home.join("missing-opencode"),
    };
    fixture
        .env
        .insert("PATH".into(), bin.clone().into_os_string());
    let mut config = json!({
        "profile": "experiment",
        "executables": {
            "opencode": opencode,
            "codex": bin.join("codex"),
            "claude": bin.join("claude"),
            "grok": bin.join("grok")
        }
    });
    if matches!(missing, Missing::Executable) {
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
        let (fixture, repo) = experiment(missing);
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
fn experiment_rejects_research_and_specialist_intake_before_dispatch() {
    let (fixture, repo) = experiment(Missing::Models);
    let selection = fixture.home.join("private-specialist.yaml");
    fixture.write_private(&selection, "skill: private-specialist\n");
    let research = uuid::Uuid::new_v4().to_string();
    for (flag, value) in [
        ("--research", research.as_str()),
        ("--specialist", selection.to_str().unwrap()),
    ] {
        let output = fixture
            .command()
            .arg("plan")
            .arg(&repo.path)
            .arg("--request")
            .arg(request(&fixture))
            .args([flag, value])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_private_output(&fixture, &output);
        let error = text(&output.stderr).to_ascii_lowercase();
        assert!(
            error.contains("experiment") || error.contains("enterprise"),
            "{flag}: {error}"
        );
        assert_no_dispatch(&fixture);
    }
}

#[test]
fn workflow_ids_are_not_visible_across_profiles() {
    let (fixture, repo) = experiment(Missing::Executable);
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
