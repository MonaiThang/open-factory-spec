use super::*;

fn claude_response(mode: &str) -> Vec<u8> {
    let mut reply = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": PLAN,
        "permission_denials": [],
        "stop_reason": "end_turn",
    });
    match mode {
        "success" | "failed" | "dirty" => {}
        "invalid" => return b"private stdout invalid json".to_vec(),
        "error" => {
            reply["subtype"] = json!("error");
            reply["is_error"] = json!(true);
        }
        "partial" => reply["stop_reason"] = json!("max_tokens"),
        "interrupted" => reply["terminal_reason"] = json!("interrupted"),
        "denied" => reply["permission_denials"] = json!([{"tool_name": "Read"}]),
        "oversized-plan" => reply["result"] = json!("a".repeat(65537)),
        "oversized-response" => reply["metadata"] = json!("a".repeat(1024 * 1024)),
        _ => panic!("unknown Claude fixture: {mode}"),
    }
    serde_json::to_vec(&reply).unwrap()
}

pub(super) fn claude(fixture: &mut Fixture, mode: &str) {
    let bin = fixture.home.join("isolated-bin");
    create_private_dirs(&bin);
    let git = std::env::split_paths(&fixture.env[OsStr::new("PATH")])
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("Git is required for the fixture");
    std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    fixture.env.insert("PATH".into(), bin.into_os_string());

    let executable = fixture.home.join("claude-stub");
    fixture.write_private(&fixture.home.join("response"), claude_response(mode));
    fixture.write_private(
        &executable,
        r#"#!/bin/sh
set -eu
printf 'call\n' >> "$STUB_DIR/calls"
printf '%s\n' "$@" > "$STUB_DIR/args"
/bin/pwd -P > "$STUB_DIR/cwd"
/bin/cat > "$STUB_DIR/prompt"
printf 'private stderr\n' >&2
if [ "$STUB_MODE" = dirty ]; then printf edit > local-edit; fi
/bin/cat "$STUB_DIR/response"
if [ "$STUB_MODE" = failed ]; then exit 23; fi
"#,
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
        .env
        .insert("STUB_DIR".into(), fixture.home.clone().into_os_string());
    fixture.env.insert("STUB_MODE".into(), mode.into());
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(
            &json!({"profile": "enterprise", "executables": {"claude": executable}}),
        )
        .unwrap(),
    );
}

#[test]
fn claude_fallback_preserves_the_worktree_through_revision_and_approval() {
    let (mut fixture, repo) = registered_checkout();
    claude(&mut fixture, "success");
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_private(&fixture, &result);
    let summary = text(&result.stdout);
    assert!(summary.contains("claude-code"), "{summary}");
    assert!(
        summary.contains("revision 1  pending  workflow"),
        "{summary}"
    );
    let id = summary.split_whitespace().next().unwrap();
    let saved: Vec<u8> = fixture
        .enterprise_db()
        .query_row("SELECT plan FROM plans WHERE run_id=?", [id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(saved, PLAN.as_bytes());
    let tree = PathBuf::from(fs::read_to_string(fixture.home.join("cwd")).unwrap().trim());
    assert_ne!(tree, repo.path);
    assert_eq!(fixture.git_output(&tree, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        fixture.git_output(&tree, &["rev-parse", "--symbolic-full-name", "HEAD"]),
        "HEAD"
    );
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    assert!(!args.contains(REQUEST));
    assert!(!args.contains(fixture.home.to_str().unwrap()));
    assert!(!args.contains("--model"));
    let args: Vec<_> = args.lines().collect();
    for flag in [
        "--print",
        "--safe-mode",
        "--strict-mcp-config",
        "--no-session-persistence",
    ] {
        assert!(args.contains(&flag), "missing {flag}: {args:?}");
    }
    for pair in [
        ["--permission-mode", "plan"],
        ["--permission-prompts", "none"],
        ["--tools", "Read,Glob,Grep"],
        ["--output-format", "json"],
    ] {
        assert!(
            args.windows(2).any(|actual| actual == pair),
            "missing {pair:?}: {args:?}"
        );
    }
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(REQUEST));
    assert!(prompt.contains(&base));
    assert!(prompt.contains("smallest independently verifiable step"));
    let status = fixture.status(Some(id));
    assert!(text(&status.stdout).contains("codex unavailable -> claude-code"));
    assert!(!fixture.cli(["prepare", id]).status.success());
    let registration = fs::read(tree.join(".git")).unwrap();
    let mut review = Terminal::review(&fixture, id);
    assert!(text(&review.output).contains(PLAN.trim()));
    review.send(b"revise\nInclude a regression test\n");
    assert!(review.wait().success());
    let replacement = fixture.home.join("replacement");
    fixture.write_private(&replacement, "replacement proposal");
    let revised = fixture
        .command()
        .args(["revise", id, "--plan"])
        .arg(&replacement)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    let mut review = Terminal::review(&fixture, id);
    assert!(text(&review.output).contains("replacement proposal"));
    review.send(b"approve\n");
    assert!(review.wait().success());
    let prepared = fixture.cli(["prepare", id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    assert_eq!(fs::read(tree.join(".git")).unwrap(), registration);
    let simulation = fixture.cli(["simulate", id]);
    assert!(simulation.status.success(), "{}", text(&simulation.stderr));
    let mut change = Terminal::open(&fixture, "review-change", id);
    assert!(text(&change.output).contains("replacement proposal"));
    change.send(b"approve\n");
    assert!(change.wait().success());
    let status = text(&fixture.status(Some(id)).stdout);
    assert!(status.contains("revision 2") && status.contains("simulated change approved"));
    assert!(status.contains("initial planning  codex unavailable -> claude-code"));
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}

#[test]
fn changed_claude_selection_during_intake_cannot_receive_the_request() {
    let (mut fixture, repo) = registered_checkout();
    claude(&mut fixture, "success");
    // Replace the override with a different executable during worktree creation.
    let bin = fixture.home.join("isolated-bin");
    let git = bin.join("git");
    fs::rename(&git, bin.join("real-git")).unwrap();
    fs::copy(fixture.home.join("claude-stub"), bin.join("claude")).unwrap();
    fixture.write_private(&git, r#"#!/bin/sh
case " $* " in
    *" worktree add "*) printf 'profile: enterprise\n' > "$HOME/.config/open-factory/settings.yaml" ;;
esac
exec "$HOME/isolated-bin/real-git" "$@"
"#);
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(!result.status.success());
    assert!(
        text(&result.stderr).contains("planner executable changed"),
        "{}",
        text(&result.stderr)
    );
    assert!(!fixture.home.join("calls").exists());
    assert_eq!(plan_count(&fixture), 0);
}

#[test]
fn missing_fallback_record_prevents_dispatch() {
    let (mut fixture, repo) = registered_checkout();
    claude(&mut fixture, "success");
    fixture
        .enterprise_db()
        .execute_batch(
            "CREATE TRIGGER skip_fallback BEFORE INSERT ON planning_fallbacks
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(!result.status.success());
    assert!(text(&result.stderr).contains("Cannot record the planning fallback"));
    assert!(!fixture.home.join("calls").exists());
    assert_eq!(plan_count(&fixture), 0);
}

#[test]
fn unavailable_codex_interpreter_allows_one_fallback_on_a_legacy_database() {
    let (mut fixture, repo) = registered_checkout();
    claude(&mut fixture, "success");
    let executable = fixture.home.join("isolated-bin/codex");
    fixture.write_private(&executable, "#!/missing/fixture/interpreter\n");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let db = fixture.enterprise_db();
    db.execute_batch("DROP TABLE planning_fallbacks").unwrap();
    assert!(fixture.status(None).status.success());
    let input = request(&fixture);
    let result = plan(&fixture, &repo.path, &input);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let record: (String, String, String) = db.query_row(
        "SELECT a.tool, f.tool, f.reason FROM planning_attempts a JOIN planning_fallbacks f USING (run_id)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(
        record,
        ("codex".into(), "claude-code".into(), "unavailable".into())
    );
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}

#[test]
fn claude_fallback_rejects_bad_results_and_dirty_checkouts_privately() {
    for mode in [
        "invalid",
        "error",
        "partial",
        "interrupted",
        "denied",
        "dirty",
        "failed",
        "oversized-plan",
        "oversized-response",
    ] {
        let (mut fixture, repo) = registered_checkout();
        claude(&mut fixture, mode);
        let result = plan(&fixture, &repo.path, &request(&fixture));
        assert!(!result.status.success(), "{mode}: {}", text(&result.stdout));
        assert_private(&fixture, &result);
        assert_eq!(plan_count(&fixture), 0, "{mode}");
        let status = fixture.status(None);
        assert!(status.status.success());
        assert_private(&fixture, &status);
        let summary = text(&status.stdout);
        assert!(summary.contains("claude-code"), "{mode}: {summary}");
        assert!(summary.contains("no plan saved"), "{mode}: {summary}");
        assert_unsaved_attempt(&fixture, &status);
        assert_eq!(
            fs::read_to_string(fixture.home.join("calls")).unwrap(),
            "call\n"
        );
    }
}
