use super::*;

const FEEDBACK: &str = "private feedback: include regression coverage";
const REVISED: &str = "private revised plan: add regression coverage";

fn requested_plan() -> (Fixture, Repo, String) {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let id = text(&result.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let mut review = Terminal::review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    (fixture, repo, id)
}

fn revise(fixture: &Fixture, id: &str) -> Output {
    fixture.cli(["revise", id, "--agent"])
}

fn assert_no_private(fixture: &Fixture, output: &Output) {
    assert_private(fixture, output);
    let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for secret in [FEEDBACK, REVISED] {
        assert!(
            !combined.contains(secret),
            "disclosed {secret:?}: {combined}"
        );
    }
}

fn replace_codex_result(fixture: &Fixture) {
    let executable = fixture.home.join("planner-stub");
    let script = fs::read_to_string(&executable)
        .unwrap()
        .replace(PLAN.trim(), REVISED);
    fixture.write_private(&executable, script);
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
}

fn assert_pending_revision(fixture: &Fixture, repo: &Repo, id: &str, tree: &Path, base: &str) {
    let status = fixture.status(Some(id));
    assert!(status.status.success());
    assert!(text(&status.stdout).contains("revision 2  pending"));
    assert_no_private(fixture, &status);
    assert_eq!(fixture.worktree(repo, id), tree);
    assert_eq!(fixture.git_output(tree, &["rev-parse", "HEAD"]), base);
    assert!(!fixture.cli(["prepare", id]).status.success());
    assert!(!fixture.cli(["simulate", id]).status.success());
    let calls = fs::read_to_string(fixture.home.join("calls")).unwrap();
    let resume = fixture.cli(["resume", id]);
    assert_no_private(fixture, &resume);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        calls
    );
    let mut review = Terminal::review(fixture, id);
    assert!(text(&review.output).contains(REVISED));
    review.send(b"approve\n");
    assert!(review.wait().success());
}

#[test]
fn codex_revision_uses_feedback_and_requires_new_approval() {
    let (fixture, repo, id) = requested_plan();
    let tree = fixture.worktree(&repo, &id);
    let base = fixture.git_output(&tree, &["rev-parse", "HEAD"]);
    replace_codex_result(&fixture);
    let result = revise(&fixture, &id);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_private(&fixture, &result);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(PLAN.trim()));
    assert!(prompt.contains(FEEDBACK));
    assert!(prompt.contains(&base));
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    assert!(!args.contains(FEEDBACK));
    assert!(!args.contains(PLAN.trim()));
    assert_pending_revision(&fixture, &repo, &id, &tree, &base);
}

#[test]
fn claude_fallback_revises_the_saved_plan_in_the_same_worktree() {
    let (mut fixture, repo, id) = requested_plan();
    let tree = fixture.worktree(&repo, &id);
    let base = fixture.git_output(&tree, &["rev-parse", "HEAD"]);
    super::claude::claude(&mut fixture, "success");
    fixture.write_private(
        &fixture.home.join("response"),
        serde_json::to_vec(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": REVISED, "permission_denials": [], "stop_reason": "end_turn"
        }))
        .unwrap(),
    );
    let result = revise(&fixture, &id);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_private(&fixture, &result);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(PLAN.trim()) && prompt.contains(FEEDBACK));
    assert_eq!(
        fs::read_to_string(fixture.home.join("cwd")).unwrap().trim(),
        tree.to_str().unwrap()
    );
    assert_pending_revision(&fixture, &repo, &id, &tree, &base);
}

#[test]
fn change_review_feedback_is_used_for_revision() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success());
    let id = text(&result.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success());
    assert!(fixture.cli(["prepare", &id]).status.success());
    assert!(fixture.cli(["simulate", &id]).status.success());
    let mut change = Terminal::open(&fixture, "review-change", &id);
    change.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(change.wait().success());
    let tree = fixture.worktree(&repo, &id);
    let base = fixture.git_output(&tree, &["rev-parse", "HEAD"]);
    replace_codex_result(&fixture);
    let result = revise(&fixture, &id);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_private(&fixture, &result);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(PLAN.trim()) && prompt.contains(FEEDBACK));
    assert_pending_revision(&fixture, &repo, &id, &tree, &base);
}

#[test]
fn invalid_gates_and_dirty_worktree_do_not_dispatch() {
    let (fixture, repo, id) = requested_plan();
    let before = fs::read_to_string(fixture.home.join("calls")).unwrap();
    let file = fixture.home.join("replacement");
    fixture.write_private(&file, REVISED);
    let both = fixture
        .command()
        .args(["revise", &id, "--agent", "--plan"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!both.status.success());
    assert!(!revise(&fixture, "not-a-run").status.success());
    let edit = fixture.worktree(&repo, &id).join("owner-edit");
    fs::write(&edit, "keep this").unwrap();
    let dirty = revise(&fixture, &id);
    assert!(!dirty.status.success());
    assert_no_private(&fixture, &dirty);
    assert_eq!(fs::read_to_string(&edit).unwrap(), "keep this");
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        before
    );
}

#[test]
fn failed_revision_is_not_replayed_and_manual_recovery_remains_available() {
    let (mut fixture, _repo, id) = requested_plan();
    fixture.env.insert("STUB_MODE".into(), "failed".into());
    let failed = revise(&fixture, &id);
    assert!(!failed.status.success());
    assert_no_private(&fixture, &failed);
    let calls = fs::read_to_string(fixture.home.join("calls")).unwrap();
    let repeated = revise(&fixture, &id);
    assert!(!repeated.status.success());
    assert_no_private(&fixture, &repeated);
    for command in ["status", "resume"] {
        let output = fixture.cli([command, &id]);
        assert_no_private(&fixture, &output);
    }
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        calls
    );
    let file = fixture.home.join("replacement");
    fixture.write_private(&file, REVISED);
    let recovered = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(recovered.status.success(), "{}", text(&recovered.stderr));
    let mut review = Terminal::review(&fixture, &id);
    assert!(text(&review.output).contains(REVISED));
    review.send(b"approve\n");
    assert!(review.wait().success());
}

#[test]
fn revision_requires_an_outstanding_request() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success());
    let id = text(&result.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let calls = fs::read_to_string(fixture.home.join("calls")).unwrap();
    let pending = revise(&fixture, &id);
    assert!(!pending.status.success());
    assert_no_private(&fixture, &pending);
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"stop\n");
    assert!(review.wait().success());
    let stopped = revise(&fixture, &id);
    assert!(!stopped.status.success());
    assert_no_private(&fixture, &stopped);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        calls
    );
}

#[test]
fn revision_of_a_manual_workflow_creates_a_checkout_before_approval() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let id = fixture.start_workflow_with_plan(&repo, PLAN);
    let mut review = Terminal::review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    replace_codex_result(&fixture);
    let result = revise(&fixture, &id);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_private(&fixture, &result);
    let tree = fixture.worktree(&repo, &id);
    assert_ne!(tree, repo.path);
    assert!(tree.join(".git").is_file());
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    assert_pending_revision(&fixture, &repo, &id, &tree, &base);
}

#[test]
fn failed_revision_checkout_allows_manual_recovery_and_preparation() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let id = fixture.start_workflow_with_plan(&repo, PLAN);
    let mut review = Terminal::review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());

    let git_worktrees = repo.path.join(".git/worktrees");
    fs::write(&git_worktrees, "temporary obstruction").unwrap();
    let failed = revise(&fixture, &id);
    assert!(!failed.status.success());
    assert!(text(&failed.stderr).contains("Git could not prepare the worktree"));
    assert!(!fixture.home.join("calls").exists());
    fs::remove_file(git_worktrees).unwrap();

    let replacement = fixture.home.join("replacement");
    fixture.write_private(&replacement, REVISED);
    let recovered = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(&replacement)
        .output()
        .unwrap();
    assert!(recovered.status.success(), "{}", text(&recovered.stderr));
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success(), "{}", text(&review.output));
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    assert!(fixture.cli(["simulate", &id]).status.success());
}

#[test]
fn invalid_revision_feedback_can_be_corrected_at_either_gate() {
    for (command, pending) in [
        ("review", "revision 1  pending  workflow"),
        ("review-change", "simulated change pending"),
    ] {
        let (mut fixture, repo) = registered_checkout();
        planner(&mut fixture, &repo, "success");
        let id = fixture.start_workflow_with_plan(&repo, PLAN);
        if command == "review-change" {
            let mut approve = Terminal::review(&fixture, &id);
            approve.send(b"approve\n");
            assert!(approve.wait().success());
            assert!(fixture.cli(["prepare", &id]).status.success());
            assert!(fixture.cli(["simulate", &id]).status.success());
        }

        let mut review = Terminal::open(&fixture, command, &id);
        review.send("revise\nPlease clarify\u{a0}the scope\n".as_bytes());
        assert!(
            !review.wait().success(),
            "{command}: {}",
            text(&review.output)
        );
        assert!(text(&fixture.status(Some(&id)).stdout).contains(pending));

        let mut review = Terminal::open(&fixture, command, &id);
        review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
        assert!(review.wait().success(), "{}", text(&review.output));
        assert!(revise(&fixture, &id).status.success());
        let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
        assert!(prompt.contains(FEEDBACK));
    }
}

#[test]
fn stopping_during_agent_revision_prevents_a_late_plan_from_being_saved() {
    let (fixture, _repo, id) = requested_plan();
    let mut stop = Terminal::review(&fixture, &id);
    let executable = fixture.home.join("planner-stub");
    let original = fs::read_to_string(&executable).unwrap();
    let paused = original.replace(
        "case \"$STUB_MODE\" in",
        "touch \"$STUB_DIR/started\"\ni=0\nwhile [ ! -f \"$STUB_DIR/release\" ] && [ \"$i\" -lt 200 ]; do sleep 0.05; i=$((i + 1)); done\ncase \"$STUB_MODE\" in",
    );
    fixture.write_private(&executable, paused);
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let child = fixture
        .command()
        .args(["revise", &id, "--agent"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !fixture.home.join("started").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let started = fixture.home.join("started").exists();
    stop.send(b"stop\n");
    let stopped = stop.wait();
    fs::write(fixture.home.join("release"), "release").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(started, "planner did not start: {}", text(&result.stderr));
    assert!(stopped.success());
    assert!(!result.status.success());
    assert_no_private(&fixture, &result);
    let status = fixture.status(Some(&id));
    assert!(text(&status.stdout).contains("stopped"));
    assert!(!text(&status.stdout).contains("revision 2  pending"));
}
