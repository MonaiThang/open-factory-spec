use super::*;

const TICKET: &str = "DEMO-123";
const BRANCH: &str = "issue/demo-123";
const TITLE: &str = "DEMO-123 Improve the widget";
const BODY: &str = "private draft body: explain the widget change";

fn prepare_proposal(fixture: &Fixture, repo: &Repo) -> (PathBuf, String) {
    fixture.git(&repo.path, &["config", "user.name", "Factory Test"]);
    fixture.git(
        &repo.path,
        &["config", "user.email", "factory@example.invalid"],
    );
    let base = fixture.git_output(&repo.path, &["symbolic-ref", "--short", "HEAD"]);
    let path = fixture.home.join("private-proposal.yaml");
    write_proposal(fixture, &path, &base, BRANCH, TITLE);
    (path, base)
}

fn write_proposal(fixture: &Fixture, path: &Path, base: &str, branch: &str, title: &str) {
    fixture.write_private(
        path,
        serde_yaml_ng::to_string(&json!({
            "ticket": TICKET,
            "branch": branch,
            "base": base,
            "title": title,
            "body": BODY,
        }))
        .unwrap(),
    );
}

fn open_delivery(fixture: &Fixture, id: &str, proposal: &Path) -> Terminal {
    let mut terminal = Terminal::spawn(
        fixture,
        &["deliver", id, "--proposal", proposal.to_str().unwrap()],
    );
    terminal.read_until_suffix(Some(b"commit > "));
    terminal
}

fn refused(fixture: &Fixture, args: &[&str]) {
    let mut terminal = Terminal::spawn(fixture, args);
    assert!(!terminal.wait().success(), "{}", text(&terminal.output));
}

fn ref_exists(fixture: &Fixture, repo: &Repo) -> bool {
    let mut command = Command::new("git");
    command.args([
        "-C",
        repo.path.to_str().unwrap(),
        "show-ref",
        "--verify",
        "--quiet",
        "refs/heads/issue/demo-123",
    ]);
    fixture.prepare(&mut command);
    command.status().unwrap().success()
}

fn assert_no_private_summary(fixture: &Fixture, output: &Output) {
    let output = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for private in [
        TITLE,
        BODY,
        PLAN.trim(),
        "private implementation content",
        fixture.home.to_str().unwrap(),
    ] {
        assert!(!output.contains(private), "disclosed {private:?}: {output}");
    }
}

fn assert_worktrees_unchanged(fixture: &Fixture, repo: &Repo, id: &str, head: &str) {
    let tree = fixture.worktree(repo, id);
    assert_eq!(fixture.git_output(&repo.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(fixture.git_output(&tree, &["rev-parse", "HEAD"]), head);
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );
    assert_eq!(
        fixture.git_output(&tree, &["status", "--porcelain"]),
        "A  implementation.txt"
    );
    assert!(!repo.path.join("implementation.txt").exists());
}

#[test]
fn delivery_creates_one_local_commit_and_a_private_persistent_draft() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (proposal_path, base) = prepare_proposal(&fixture, &repo);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let calls = fs::read_to_string(fixture.home.join("calls")).unwrap();
    let mut delivery = open_delivery(&fixture, &id, &proposal_path);
    let prompt = text(&delivery.output);
    for field in [TICKET, BRANCH, base.as_str(), TITLE, BODY] {
        assert!(prompt.contains(field), "missing {field:?}: {prompt}");
    }
    assert!(!ref_exists(&fixture, &repo));
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    delivery.send(b"commit\n");
    assert!(delivery.wait().success(), "{}", text(&delivery.output));
    assert!(ref_exists(&fixture, &repo));
    let commit = fixture.git_output(&repo.path, &["rev-parse", BRANCH]);
    assert_ne!(commit, head);
    assert_eq!(
        fixture.git_output(&repo.path, &["rev-parse", &format!("{commit}^")]),
        head
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["show", "issue/demo-123:implementation.txt"]),
        "private implementation content"
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["log", "-1", "--format=%s", BRANCH]),
        TITLE
    );
    assert_eq!(
        fixture.git_output(
            &repo.path,
            &["rev-list", "--count", &format!("{head}..{BRANCH}")]
        ),
        "1"
    );
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        calls
    );

    fs::remove_file(&proposal_path).unwrap();
    let mut handoff = Terminal::spawn(&fixture, &["handoff", &id]);
    assert!(handoff.wait().success(), "{}", text(&handoff.output));
    let shown = text(&handoff.output);
    for field in [TICKET, BRANCH, base.as_str(), TITLE, BODY] {
        assert!(shown.contains(field), "missing {field:?}: {shown}");
    }
    let redirected = fixture.cli(["handoff", &id]);
    assert!(!redirected.status.success());
    assert_no_private_summary(&fixture, &redirected);
    for command in ["status", "resume"] {
        let output = fixture.cli([command, &id]);
        assert!(
            output.status.success(),
            "{command}: {}",
            text(&output.stderr)
        );
        assert_no_private_summary(&fixture, &output);
    }
    // Repeated delivery cannot create another commit or move the saved ref.
    let (proposal, _) = prepare_proposal(&fixture, &repo);
    refused(
        &fixture,
        &["deliver", &id, "--proposal", proposal.to_str().unwrap()],
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["rev-parse", BRANCH]),
        commit
    );
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    fixture.commit(&repo.path, "advance source");
    let mut archive = Terminal::spawn(&fixture, &["handoff", &id]);
    assert!(archive.wait().success(), "{}", text(&archive.output));
    assert!(text(&archive.output).contains(BODY));
}

#[test]
fn delivery_preserves_unicode_title_with_non_utf8_git_commit_encoding() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (proposal, base) = prepare_proposal(&fixture, &repo);
    fixture.git(&repo.path, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    let title = "DEMO-123 Improve the café widget";
    write_proposal(&fixture, &proposal, &base, BRANCH, title);
    let mut delivery = open_delivery(&fixture, &id, &proposal);
    assert!(text(&delivery.output).contains(title));
    delivery.send(b"commit\n");
    assert!(delivery.wait().success(), "{}", text(&delivery.output));
    assert_eq!(
        fixture.git_output(
            &repo.path,
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "show",
                "-s",
                "--format=%s",
                BRANCH
            ]
        ),
        title
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["config", "i18n.commitEncoding"]),
        "ISO-8859-1"
    );
}

#[test]
fn delivery_supports_unicode_identity_with_non_utf8_git_log_encoding() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (proposal, _) = prepare_proposal(&fixture, &repo);
    fixture.git(&repo.path, &["config", "user.name", "André"]);
    fixture.git(
        &repo.path,
        &["config", "i18n.logOutputEncoding", "ISO-8859-1"],
    );
    let mut delivery = open_delivery(&fixture, &id, &proposal);
    assert!(text(&delivery.output).contains("André"));
    delivery.send(b"commit\n");
    assert!(delivery.wait().success(), "{}", text(&delivery.output));
    assert_eq!(
        fixture.git_output(
            &repo.path,
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "show",
                "-s",
                "--format=%an",
                BRANCH
            ]
        ),
        "André"
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["config", "i18n.logOutputEncoding"]),
        "ISO-8859-1"
    );
}

#[test]
fn delivery_rejects_a_different_tree_captured_while_the_live_index_changes() {
    let (mut fixture, repo, id) = super::independent::approved_change();
    let (file, _) = prepare_proposal(&fixture, &repo);
    super::verification::swap_index_during(&mut fixture, &repo, &id, "write-tree");
    let mut terminal = Terminal::spawn(
        &fixture,
        &["deliver", &id, "--proposal", file.to_str().unwrap()],
    );
    terminal.send(b"commit\n");
    let status = terminal.wait();
    assert!(fixture.home.join("index-was-swapped").exists());
    assert!(
        !ref_exists(&fixture, &repo),
        "Created a branch with different staged content"
    );
    assert!(!status.success(), "{}", text(&terminal.output));
    refused(&fixture, &["handoff", &id]);
}

#[test]
fn retry_after_a_branch_lock_reuses_the_approved_commit() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (file, _) = prepare_proposal(&fixture, &repo);
    let lock = repo.path.join(".git/refs/heads/issue/demo-123.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(&lock, b"busy").unwrap();
    let mut first = open_delivery(&fixture, &id, &file);
    first.send(b"commit\n");
    assert!(!first.wait().success());
    let mut pending = Terminal::spawn(&fixture, &["handoff", &id]);
    assert!(pending.wait().success());
    fs::remove_file(lock).unwrap();
    fixture.git(
        &repo.path,
        &["config", "user.email", "different@example.invalid"],
    );
    let mut retry = open_delivery(&fixture, &id, &file);
    let prompt = text(&retry.output);
    assert!(prompt.contains("Author \"Factory Test <factory@example.invalid>\""));
    assert!(prompt.contains("Committer \"Factory Test <factory@example.invalid>\""));
    assert!(!prompt.contains("different@example.invalid"));
    retry.send(b"commit\n");
    assert!(retry.wait().success(), "{}", text(&retry.output));
    let commit = fixture.git_output(&repo.path, &["rev-parse", BRANCH]);
    assert!(text(&pending.output).contains(&commit));
}

#[test]
fn delivery_requires_an_approved_change_and_a_private_terminal() {
    let (fixture, repo, id) = super::verification::verified();
    let (proposal, _) = prepare_proposal(&fixture, &repo);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    refused(
        &fixture,
        &["deliver", &id, "--proposal", proposal.to_str().unwrap()],
    );
    refused(&fixture, &["handoff", &id]);
    assert!(!ref_exists(&fixture, &repo));
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);

    let (fixture, repo, id) = super::independent::approved_change();
    let (proposal, _) = prepare_proposal(&fixture, &repo);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let redirected = fixture
        .command()
        .args(["deliver", &id, "--proposal"])
        .arg(proposal)
        .output()
        .unwrap();
    assert!(!redirected.status.success());
    assert_no_private_summary(&fixture, &redirected);
    assert!(!ref_exists(&fixture, &repo));
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
}

#[test]
fn declining_confirmation_leaves_no_commit_or_handoff() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (proposal, _) = prepare_proposal(&fixture, &repo);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let mut terminal = open_delivery(&fixture, &id, &proposal);
    terminal.send(b"\n");
    assert!(!terminal.wait().success());
    assert!(!ref_exists(&fixture, &repo));
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    refused(&fixture, &["handoff", &id]);
}

#[test]
fn invalid_proposals_never_create_a_ref() {
    let (fixture, repo, id) = super::independent::approved_change();
    let (path, base) = prepare_proposal(&fixture, &repo);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    for (branch, title, target) in [
        ("../invalid", TITLE, base.as_str()),
        (BRANCH, "", base.as_str()),
        (BRANCH, TITLE, "missing-base-branch"),
    ] {
        write_proposal(&fixture, &path, target, branch, title);
        refused(
            &fixture,
            &["deliver", &id, "--proposal", path.to_str().unwrap()],
        );
        assert!(!ref_exists(&fixture, &repo));
        assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    }
    fixture.write_private(&path, "ticket: [invalid yaml\n");
    refused(
        &fixture,
        &["deliver", &id, "--proposal", path.to_str().unwrap()],
    );
    assert!(!ref_exists(&fixture, &repo));
    assert_worktrees_unchanged(&fixture, &repo, &id, &head);
    refused(&fixture, &["handoff", &id]);
}

#[test]
fn drift_after_the_proposal_is_shown_cannot_create_or_replace_a_ref() {
    for drift in ["worktree", "branch"] {
        let (fixture, repo, id) = super::independent::approved_change();
        let (proposal, _) = prepare_proposal(&fixture, &repo);
        let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
        let mut terminal = open_delivery(&fixture, &id, &proposal);
        if drift == "worktree" {
            fs::write(
                fixture.worktree(&repo, &id).join("private-owner-edit"),
                "owner content",
            )
            .unwrap();
        } else {
            fixture.git(&repo.path, &["branch", BRANCH]);
        }
        terminal.send(b"commit\n");
        assert!(
            !terminal.wait().success(),
            "{drift}: {}",
            text(&terminal.output)
        );
        if drift == "branch" {
            assert_eq!(fixture.git_output(&repo.path, &["rev-parse", BRANCH]), head);
        } else {
            assert!(!ref_exists(&fixture, &repo));
        }
        assert_eq!(fixture.git_output(&repo.path, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            fixture.git_output(&fixture.worktree(&repo, &id), &["rev-parse", "HEAD"]),
            head
        );
        refused(&fixture, &["handoff", &id]);
    }
}
