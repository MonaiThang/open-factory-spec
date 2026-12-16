use super::*;

const REVIEW: &str =
    "Independent review: no blocking findings. The implementation and checks are consistent.";
const FEEDBACK: &str = "private feedback: cover the edge case";
const REPLACEMENT: &str = "private replacement plan: cover the edge case";

fn reviewer(fixture: &mut Fixture, mode: &str) {
    super::claude::claude(fixture, mode);
    if mode == "success" {
        fixture.write_private(
            &fixture.home.join("response"),
            serde_json::to_vec(&json!({
                "type": "result", "subtype": "success", "is_error": false,
                "result": REVIEW, "permission_denials": [], "stop_reason": "end_turn"
            }))
            .unwrap(),
        );
    }
}

fn calls(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.home.join("calls")).unwrap_or_default()
}

#[test]
fn revising_a_replacement_plan_keeps_the_existing_staged_diff() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    assert!(fixture.cli(["revise", &id, "--agent"]).status.success());
    let mut revision = Terminal::review(&fixture, &id);
    revision.send(b"revise\nCover the remaining case as well\n");
    assert!(revision.wait().success());
    let result = fixture.cli(["revise", &id, "--agent"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_private_summary(&result);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains("Cover the remaining case as well"));
    assert!(prompt.contains("+private implementation content"));
    assert_original_patch(&fixture, &repo, &id);
}

#[test]
fn a_failed_revision_does_not_credit_the_tool_for_an_inherited_patch() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    assert!(fixture.cli(["revise", &id, "--agent"]).status.success());
    let mut approval = Terminal::review(&fixture, &id);
    approval.send(b"approve\n");
    assert!(approval.wait().success());

    // The Claude stand-in returns prose instead of a patch for this revision.
    let failed = fixture.cli(["implement", &id]);
    assert!(!failed.status.success());
    assert_original_patch(&fixture, &repo, &id);
    let mut stop = Terminal::open(&fixture, "review-change", &id);
    stop.send(b"stop\n");
    assert!(stop.wait().success());
    let mut saved = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(saved.wait().success());
    for transcript in [&stop.output, &saved.output] {
        let output = text(transcript);
        assert!(output.lines().any(|line| line == "codex"));
        assert!(!output.lines().any(|line| line == "claude-code"));
    }
}

#[test]
fn a_second_contributor_cannot_review_the_revised_change() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    let revise = fixture.cli(["revise", &id, "--agent"]);
    assert!(revise.status.success(), "{}", text(&revise.stderr));
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    for content in [FEEDBACK, REVIEW, "+private implementation content"] {
        assert!(prompt.contains(content));
    }
    let mut approval = Terminal::review(&fixture, &id);
    approval.send(b"approve\n");
    assert!(approval.wait().success());
    let patch = "diff --git a/next.txt b/next.txt\nnew file mode 100644\n--- /dev/null\n+++ b/next.txt\n@@ -0,0 +1 @@\n+second change\n";
    fixture.write_private(
        &fixture.home.join("response"),
        serde_json::to_vec(&json!({
            "type":"result","subtype":"success","is_error":false,"result":patch,
            "permission_denials":[],"stop_reason":"end_turn"
        }))
        .unwrap(),
    );
    let second = fixture.cli(["implement", &id]);
    assert!(second.status.success(), "{}", text(&second.stderr));
    let tree = fixture.worktree(&repo, &id);
    assert!(tree.join("next.txt").exists() && tree.join("implementation.txt").exists());
    let checks = fixture.home.join("checks.yaml");
    fixture.write_private(&checks, "- kind: test\n  argv: [/usr/bin/true]\n");
    let mut verify = Terminal::spawn(
        &fixture,
        &["verify", &id, "--checks", checks.to_str().unwrap()],
    );
    verify.read_until_suffix(Some(b"cancel > "));
    verify.send(b"run\n");
    assert!(verify.wait().success(), "{}", text(&verify.output));
    let before = calls(&fixture);
    let mut blocked = Terminal::spawn(&fixture, &["review-change", &id, "--agent"]);
    assert!(!blocked.wait().success());
    assert!(text(&blocked.output).contains("No independent reviewer"));
    assert_eq!(calls(&fixture), before);
}

fn open_review(fixture: &Fixture, id: &str) -> Terminal {
    let mut terminal = Terminal::spawn(fixture, &["review-change", id, "--agent"]);
    terminal.read_until_suffix(Some(b"> "));
    terminal
}

fn refused(fixture: &Fixture, args: &[&str]) {
    let mut terminal = Terminal::spawn(fixture, args);
    assert!(!terminal.wait().success(), "{}", text(&terminal.output));
}

fn leave_open(fixture: &Fixture, id: &str) {
    let mut terminal = Terminal::open(fixture, "review-change", id);
    terminal.send(b"\n");
    assert!(terminal.wait().success(), "{}", text(&terminal.output));
}

fn assert_private_summary(output: &Output) {
    let output = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for private in [
        PLAN.trim(),
        "private implementation content",
        REVIEW,
        FEEDBACK,
        REPLACEMENT,
    ] {
        assert!(!output.contains(private), "disclosed {private:?}: {output}");
    }
}

fn assert_original_patch(fixture: &Fixture, repo: &Repo, id: &str) {
    let tree = fixture.worktree(repo, id);
    assert_eq!(
        fixture.git_output(&tree, &["diff", "--cached", "--name-status"]),
        "A\timplementation.txt"
    );
    assert_eq!(
        fs::read_to_string(tree.join("implementation.txt")).unwrap(),
        "private implementation content\n"
    );
    assert!(
        fixture
            .git_output(&tree, &["diff", "--name-only"])
            .is_empty()
    );
    assert!(!repo.path.join("implementation.txt").exists());
}

pub(super) fn approved_change() -> (Fixture, Repo, String) {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let before = calls(&fixture);
    let mut review = open_review(&fixture, &id);
    let prompt = text(&review.output);
    for expected in [
        PLAN.trim(),
        "+private implementation content",
        REVIEW,
        "claude-code",
    ] {
        assert!(prompt.contains(expected), "missing {expected:?}: {prompt}");
    }
    review.send(b"approve\n");
    assert!(review.wait().success(), "{}", text(&review.output));
    assert_eq!(calls(&fixture), format!("{before}call\n"));
    assert_original_patch(&fixture, &repo, &id);
    (fixture, repo, id)
}

#[test]
fn independent_claude_review_receives_patch_and_evidence_and_is_saved_once() {
    let (fixture, repo, id) = approved_change();
    let input = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    for expected in [PLAN.trim(), "+private implementation content", "exit", "0"] {
        assert!(input.contains(expected), "missing {expected:?}: {input}");
    }
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    assert!(!args.contains(PLAN.trim()));
    assert!(!args.contains("private implementation content"));
    assert!(!args.contains(REVIEW));
    let args: Vec<_> = args.lines().collect();
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"])
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--tools", "Read,Glob,Grep"])
    );
    let before = calls(&fixture);
    for command in ["status", "resume"] {
        let output = fixture.cli([command, &id]);
        assert!(
            output.status.success(),
            "{command}: {}",
            text(&output.stderr)
        );
        assert_private_summary(&output);
    }
    let mut reopen = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(reopen.wait().success(), "{}", text(&reopen.output));
    assert!(text(&reopen.output).contains(REVIEW));
    assert_eq!(calls(&fixture), before);
    refused(&fixture, &["review-change", &id, "--agent"]);
    assert_eq!(calls(&fixture), before);
    assert_original_patch(&fixture, &repo, &id);
}

#[test]
fn explicit_agent_and_private_terminal_are_required_for_live_review() {
    let (mut fixture, _repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let before = calls(&fixture);
    leave_open(&fixture, &id);
    refused(&fixture, &["review-change", &id, "--outcomes", "success"]);
    let redirected = fixture.cli(["review-change", &id, "--agent"]);
    assert!(!redirected.status.success());
    assert_private_summary(&redirected);
    assert_eq!(calls(&fixture), before);
}

#[test]
fn a_started_reviewer_failure_is_not_replayed_or_fallen_back() {
    for mode in ["failed", "invalid", "error", "partial", "denied"] {
        let (mut fixture, _repo, id) = super::verification::verified();
        reviewer(&mut fixture, mode);
        let before = calls(&fixture);
        refused(&fixture, &["review-change", &id, "--agent"]);
        let after = calls(&fixture);
        assert_eq!(after, format!("{before}call\n"), "{mode}");
        refused(&fixture, &["review-change", &id, "--agent"]);
        leave_open(&fixture, &id);
        assert_eq!(calls(&fixture), after, "{mode}");
        for command in ["status", "resume"] {
            assert_private_summary(&fixture.cli([command, &id]));
        }
    }
}

#[test]
fn an_unavailable_reviewer_cannot_fall_back_to_the_implementer() {
    let (fixture, _repo, id) = super::verification::verified();
    let executable = fixture.home.join("claude-stub");
    fixture.write_private(&executable, "#!/nonexistent-factory-test-interpreter\n");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let path = fixture.config.join("settings.yaml");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    settings["executables"]["claude"] = json!(executable);
    fixture.write_private(&path, serde_json::to_vec(&settings).unwrap());

    let before = calls(&fixture);
    let mut review = Terminal::spawn(&fixture, &["review-change", &id, "--agent"]);
    assert!(!review.wait().success(), "{}", text(&review.output));
    assert!(text(&review.output).contains("No independent reviewer"));
    assert_eq!(calls(&fixture), before);
}

#[test]
fn failed_verification_requires_revision_or_stopping_the_review() {
    let (mut fixture, _repo, id) = super::live::implemented();
    let checks = fixture.home.join("failed-checks.yaml");
    fixture.write_private(&checks, "- kind: test\n  argv: [/bin/sh, -c, 'exit 7']\n");
    let mut verify = Terminal::spawn(
        &fixture,
        &["verify", &id, "--checks", checks.to_str().unwrap()],
    );
    verify.read_until_suffix(Some(b"> "));
    verify.send(b"run\n");
    assert!(!verify.wait().success());
    reviewer(&mut fixture, "success");
    let before = calls(&fixture);
    let mut review = open_review(&fixture, &id);
    let prompt = text(&review.output);
    assert!(prompt.contains(REVIEW), "{prompt}");
    assert!(prompt.contains("exit 7"), "{prompt}");
    review.send(b"approve\n");
    assert!(!review.wait().success());
    assert_eq!(calls(&fixture), format!("{before}call\n"));
    let mut review = Terminal::spawn(&fixture, &["review-change", &id]);
    review.read_until_suffix(Some(b"> "));
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success(), "{}", text(&review.output));
    assert_eq!(calls(&fixture), format!("{before}call\n"));
}

#[test]
fn drift_blocks_review_dispatch_and_stale_owner_approval() {
    for drift in ["source", "worktree"] {
        let (mut fixture, repo, id) = super::verification::verified();
        reviewer(&mut fixture, "success");
        let before = calls(&fixture);
        if drift == "source" {
            fixture.commit(&repo.path, "advance source");
        } else {
            fs::write(
                fixture.worktree(&repo, &id).join("private-owner-edit"),
                "owner content",
            )
            .unwrap();
        }
        refused(&fixture, &["review-change", &id, "--agent"]);
        assert_eq!(calls(&fixture), before, "{drift}");
    }
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    let after_dispatch = calls(&fixture);
    fs::write(
        fixture.worktree(&repo, &id).join("private-owner-edit"),
        "owner content",
    )
    .unwrap();
    review.send(b"approve\n");
    assert!(!review.wait().success());
    assert_eq!(calls(&fixture), after_dispatch);
}

#[test]
fn live_review_can_be_reopened_and_stopped_after_the_source_advances() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut pending = open_review(&fixture, &id);
    pending.send(b"\n");
    assert!(!pending.wait().success());
    let before = calls(&fixture);
    fixture.commit(&repo.path, "advance source");

    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert!(text(&resumed.stdout).contains("Historical live review"));
    assert_private_summary(&resumed);
    refused(&fixture, &["review-change", &id, "--agent"]);
    assert_eq!(calls(&fixture), before);

    for action in [b"approve\n".as_slice(), b"revise\n", b"stop\n"] {
        let mut historical = Terminal::open(&fixture, "review-change", &id);
        let output = text(&historical.output);
        assert!(output.contains("Historical live review"), "{output}");
        assert!(output.contains(REVIEW), "{output}");
        assert!(!output.contains("Type approve"), "{output}");
        historical.send(action);
        assert_eq!(
            historical.wait().success(),
            action == b"stop\n",
            "{}",
            text(&historical.output)
        );
    }

    let mut reopened = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(reopened.wait().success(), "{}", text(&reopened.output));
    let output = text(&reopened.output);
    assert!(output.contains(REVIEW), "{output}");
    assert!(output.contains("live change stopped"), "{output}");
    assert_eq!(calls(&fixture), before);
    assert_original_patch(&fixture, &repo, &id);
}

#[test]
fn historical_live_review_rejects_an_unregistered_origin_or_unsaved_patch() {
    for drift in ["origin", "patch"] {
        let (fixture, repo, id) = approved_change();
        fixture.commit(&repo.path, "advance source");
        if drift == "origin" {
            fixture.git(
                &repo.path,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com/acme/other.git",
                ],
            );
        } else {
            let tree = fixture.worktree(&repo, &id);
            fs::write(tree.join("implementation.txt"), "unsaved change\n").unwrap();
        }
        let before = calls(&fixture);
        refused(&fixture, &["review-change", &id]);
        let resumed = fixture.cli(["resume", &id]);
        assert!(!resumed.status.success(), "{drift}");
        assert!(!text(&resumed.stdout).contains(REVIEW), "{drift}");
        assert_eq!(calls(&fixture), before);
    }
}

#[test]
fn revision_that_removes_the_entire_change_leaves_the_reviewed_patch_intact() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    assert!(fixture.cli(["revise", &id, "--agent"]).status.success());
    let mut approval = Terminal::review(&fixture, &id);
    approval.send(b"approve\n");
    assert!(approval.wait().success());
    let patch = concat!(
        "diff --git a/implementation.txt b/implementation.txt\n",
        "deleted file mode 100644\n--- a/implementation.txt\n+++ /dev/null\n",
        "@@ -1 +0,0 @@\n-private implementation content\n",
    );
    fixture.write_private(
        &fixture.home.join("response"),
        serde_json::to_vec(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": patch, "permission_denials": [], "stop_reason": "end_turn"
        }))
        .unwrap(),
    );
    let failed = fixture.cli(["implement", &id]);
    assert!(!failed.status.success());
    assert_private_summary(&failed);
    assert_original_patch(&fixture, &repo, &id);
    assert!(fixture.cli(["resume", &id]).status.success());
    let mut stop = Terminal::open(&fixture, "review-change", &id);
    stop.send(b"stop\n");
    assert!(stop.wait().success());
}

#[test]
fn review_request_accepts_a_new_plan_without_discarding_the_staged_patch() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success(), "{}", text(&review.output));
    let saved_calls = calls(&fixture);
    assert_original_patch(&fixture, &repo, &id);
    let file = fixture.home.join("replacement-plan");
    fixture.write_private(&file, REPLACEMENT);
    let revised = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(file)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    assert_private_summary(&revised);
    assert_original_patch(&fixture, &repo, &id);
    let mut approval = Terminal::review(&fixture, &id);
    assert!(text(&approval.output).contains(REPLACEMENT));
    approval.send(b"approve\n");
    assert!(approval.wait().success(), "{}", text(&approval.output));
    assert_original_patch(&fixture, &repo, &id);
    assert_eq!(calls(&fixture), saved_calls);
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert_private_summary(&resumed);
}

#[test]
fn stopping_a_review_preserves_the_result_without_another_dispatch() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(b"stop\n");
    assert!(review.wait().success(), "{}", text(&review.output));
    let saved_calls = calls(&fixture);
    let mut reopen = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(reopen.wait().success(), "{}", text(&reopen.output));
    assert!(text(&reopen.output).contains(REVIEW));
    assert_eq!(calls(&fixture), saved_calls);
    assert_original_patch(&fixture, &repo, &id);
}

#[test]
fn stopping_a_live_revision_request_preserves_its_saved_feedback() {
    let (mut fixture, repo, id) = super::verification::verified();
    reviewer(&mut fixture, "success");
    let mut review = open_review(&fixture, &id);
    review.send(format!("revise\n{FEEDBACK}\n").as_bytes());
    assert!(review.wait().success());
    let mut request = Terminal::open(&fixture, "review-change", &id);
    assert!(text(&request.output).contains(FEEDBACK));
    request.send(b"stop\n");
    assert!(request.wait().success());

    let mut reopened = Terminal::spawn(&fixture, &["review-change", &id]);
    assert!(reopened.wait().success(), "{}", text(&reopened.output));
    let output = text(&reopened.output);
    assert!(output.contains("live change stopped"), "{output}");
    assert!(output.contains(FEEDBACK), "{output}");
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert_private_summary(&resumed);
    assert_original_patch(&fixture, &repo, &id);
}
