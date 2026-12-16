use super::*;

const PATCH: &str = "diff --git a/implementation.txt b/implementation.txt\n\
new file mode 100644\n\
--- /dev/null\n\
+++ b/implementation.txt\n\
@@ -0,0 +1 @@\n\
+private implementation content\n";

pub(super) fn codex(fixture: &mut Fixture, repo: &Repo, mode: &str) {
    planner(fixture, repo, mode);
    fixture.write_private(&fixture.home.join("patch"), PATCH);
    let executable = fixture.home.join("planner-stub");
    let script = fs::read_to_string(&executable).unwrap().replace(
        "printf 'private final plan: inspect and improve the widget\\n' > \"$out\"",
        "cat \"$STUB_DIR/patch\" > \"$out\"",
    );
    assert!(script.contains("cat \"$STUB_DIR/patch\" > \"$out\""));
    fixture.write_private(&executable, script);
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
}

fn claude(fixture: &mut Fixture) {
    super::claude::claude(fixture, "success");
    fixture.write_private(
        &fixture.home.join("response"),
        serde_json::to_vec(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": PATCH, "permission_denials": [], "stop_reason": "end_turn"
        }))
        .unwrap(),
    );
}

fn approved(fixture: &Fixture, repo: &Repo) -> String {
    let id = fixture.start_workflow_with_plan(repo, PLAN);
    let mut review = Terminal::review(fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success());
    id
}

fn prepare(fixture: &Fixture, id: &str) {
    let result = fixture.cli(["prepare", id]);
    assert!(result.status.success(), "{}", text(&result.stderr));
}

fn implement(fixture: &Fixture, id: &str) -> Output {
    fixture.cli(["implement", id])
}

fn calls(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.home.join("calls")).unwrap_or_default()
}

fn assert_no_private(fixture: &Fixture, output: &Output) {
    assert_private(fixture, output);
    let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for secret in [
        PATCH,
        "private implementation content",
        "implementation.txt",
    ] {
        assert!(
            !combined.contains(secret),
            "disclosed {secret:?}: {combined}"
        );
    }
}

fn assert_worker_input(fixture: &Fixture, repo: &Repo, id: &str) {
    let tree = fixture.worktree(repo, id);
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(PLAN.trim()));
    assert!(prompt.contains(&base));
    assert!(prompt.contains("unified Git patch"));
    assert!(!prompt.contains("Return the diff, new files, checks run"));
    assert!(!args.contains(PLAN.trim()));
    assert!(!args.contains(&base));
    assert_eq!(
        fs::read_to_string(fixture.home.join("cwd")).unwrap().trim(),
        tree.to_str().unwrap()
    );
}

fn assert_staged(fixture: &Fixture, repo: &Repo, id: &str) {
    let tree = fixture.worktree(repo, id);
    assert_eq!(
        fs::read_to_string(tree.join("implementation.txt")).unwrap(),
        "private implementation content\n"
    );
    assert_eq!(
        fixture.git_output(&tree, &["diff", "--cached", "--name-status"]),
        "A\timplementation.txt"
    );
    assert!(
        fixture
            .git_output(&tree, &["diff", "--name-only"])
            .is_empty()
    );
    assert!(!repo.path.join("implementation.txt").exists());
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );
    assert_eq!(
        fixture.git_output(&tree, &["rev-parse", "HEAD"]),
        fixture.git_output(&repo.path, &["rev-parse", "HEAD"])
    );
}

pub(super) fn implemented() -> (Fixture, Repo, String) {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    let id = approved(&fixture, &repo);
    prepare(&fixture, &id);
    let output = implement(&fixture, &id);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_no_private(&fixture, &output);
    (fixture, repo, id)
}

#[test]
fn temporary_indexes_and_patch_objects_stay_in_the_private_run_directory() {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    let id = approved(&fixture, &repo);
    prepare(&fixture, &id);
    let git = std::env::split_paths(&fixture.env[OsStr::new("PATH")])
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let wrapper = fixture.home.join("git");
    fixture.write_private(
        &wrapper,
        r#"#!/bin/sh
set -eu
if [ -n "${GIT_INDEX_FILE:-}" ]; then
    printf '%s\n' "$GIT_INDEX_FILE" >> "$HOME/private-indexes"
fi
if [ -n "${GIT_OBJECT_DIRECTORY:-}" ]; then
    printf '%s\n' "$GIT_OBJECT_DIRECTORY" >> "$HOME/private-objects"
fi
exec "$REAL_GIT" "$@"
"#,
    );
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.env.insert("REAL_GIT".into(), git.into());
    let output = implement(&fixture, &id);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let tree = fixture.worktree(&repo, &id);
    for log in ["private-indexes", "private-objects"] {
        let locations = fs::read_to_string(fixture.home.join(log)).unwrap();
        assert!(!locations.is_empty());
        for location in locations.lines() {
            let scratch = Path::new(location).parent().unwrap();
            assert_eq!(scratch.parent(), tree.parent());
            assert!(!scratch.exists());
        }
    }
}

#[test]
fn stop_during_patch_preview_prevents_staging() {
    stop_during_git("--numstat", true);
}

#[test]
fn stop_during_the_git_write_cannot_replace_the_staged_result() {
    stop_during_git("--index", false);
}

fn stop_during_git(pause_at: &str, can_stop: bool) {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    let id = approved(&fixture, &repo);
    prepare(&fixture, &id);
    let paths = fixture.env[OsStr::new("PATH")].clone();
    let git = std::env::split_paths(&paths)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let wrapper = fixture.home.join("git");
    fixture.write_private(
        &wrapper,
        r#"#!/bin/sh
set -eu
for arg in "$@"; do
    if [ "$arg" = "--check" ]; then break; fi
    if [ "$arg" = "$PAUSE_AT" ]; then
        touch "$HOME/git-ready"
        i=0
        while [ ! -f "$HOME/git-release" ]; do
            [ "$i" -lt 400 ] || exit 98
            sleep 0.05
            i=$((i + 1))
        done
    fi
done
exec "$REAL_GIT" "$@"
"#,
    );
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.env.insert("REAL_GIT".into(), git.into());
    fixture.env.insert("PAUSE_AT".into(), pause_at.into());
    let worker = fixture
        .command()
        .args(["implement", &id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !fixture.home.join("git-ready").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "Git did not reach {pause_at}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut stop = Terminal::open(&fixture, "review-change", &id);
    stop.send(b"stop\n");
    assert_eq!(stop.wait().success(), can_stop, "{}", text(&stop.output));
    fs::write(fixture.home.join("git-release"), "").unwrap();
    let result = worker.wait_with_output().unwrap();
    assert_eq!(
        result.status.success(),
        !can_stop,
        "{}",
        text(&result.stderr)
    );
    assert_no_private(&fixture, &result);
    let summary = fixture.cli(["resume", &id]);
    assert!(summary.status.success());
    if !can_stop {
        assert!(text(&stop.output).contains("worktree is locked"));
        assert!(text(&summary.stdout).contains("staged, awaiting verification"));
        assert_staged(&fixture, &repo, &id);
        return;
    }
    let tree = fixture.worktree(&repo, &id);
    assert!(!tree.join("implementation.txt").exists());
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );
    assert!(text(&summary.stdout).contains("live change stopped"));
}

#[test]
fn codex_returns_a_patch_that_is_staged_only_in_the_reviewed_worktree() {
    let (fixture, repo, id) = implemented();
    assert_staged(&fixture, &repo, &id);
    assert_worker_input(&fixture, &repo, &id);
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--sandbox", "read-only"])
    );
    assert_eq!(args.last(), Some(&"-"));
    assert_eq!(calls(&fixture), "call\n");

    for command in ["status", "resume"] {
        let result = fixture.cli([command, &id]);
        assert!(
            result.status.success(),
            "{command}: {}",
            text(&result.stderr)
        );
        assert_no_private(&fixture, &result);
    }
    let replay = implement(&fixture, &id);
    assert!(!replay.status.success());
    assert_no_private(&fixture, &replay);
    assert_eq!(calls(&fixture), "call\n");
    assert_staged(&fixture, &repo, &id);
}

#[test]
fn claude_fallback_receives_the_same_private_input_without_write_tools() {
    let (mut fixture, repo) = registered_checkout();
    claude(&mut fixture);
    let id = approved(&fixture, &repo);
    prepare(&fixture, &id);
    let result = implement(&fixture, &id);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_no_private(&fixture, &result);
    assert_staged(&fixture, &repo, &id);
    assert_worker_input(&fixture, &repo, &id);
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"])
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--tools", "Read,Glob,Grep"])
    );
    assert_eq!(calls(&fixture), "call\n");
    assert!(!implement(&fixture, &id).status.success());
    assert_eq!(calls(&fixture), "call\n");
}

#[test]
fn implementation_requires_an_approved_enterprise_workflow_and_prepared_checkout() {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    let manual = fixture.start(&repo, PLAN);
    fixture
        .enterprise_db()
        .execute(
            "UPDATE plans SET state='approved', decided_at=CURRENT_TIMESTAMP WHERE run_id=?",
            [&manual],
        )
        .unwrap();
    let pending = fixture.start_workflow_with_plan(&repo, PLAN);
    let unprepared = approved(&fixture, &repo);
    for id in [&manual, &pending, &unprepared] {
        let result = implement(&fixture, id);
        assert!(!result.status.success());
        assert_no_private(&fixture, &result);
    }
    assert!(calls(&fixture).is_empty());

    let experiment = Fixture::new();
    let repo = experiment.repo("checkout", "experiment-demo");
    experiment.set_repositories(&[], &[repo.config()]);
    experiment.set_profile("experiment");
    experiment.init();
    let id = experiment.approved_workflow_in(&repo, "experiment");
    prepare(&experiment, &id);
    assert!(!implement(&experiment, &id).status.success());
}

#[test]
fn simulation_and_live_implementation_cannot_share_a_run() {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    let simulated = approved(&fixture, &repo);
    prepare(&fixture, &simulated);
    assert!(fixture.cli(["simulate", &simulated]).status.success());
    let result = implement(&fixture, &simulated);
    assert!(!result.status.success());
    assert_no_private(&fixture, &result);
    assert!(calls(&fixture).is_empty());

    // A previous revision's simulation still excludes live implementation.
    let mut review = Terminal::open(&fixture, "review-change", &simulated);
    review.send(b"revise\nadd coverage\n");
    assert!(review.wait().success());
    let replacement = fixture.home.join("replacement-plan");
    fixture.write_private(&replacement, PLAN);
    let revised = fixture
        .command()
        .args(["revise", &simulated, "--plan"])
        .arg(&replacement)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    let mut review = Terminal::review(&fixture, &simulated);
    review.send(b"approve\n");
    assert!(review.wait().success());
    prepare(&fixture, &simulated);
    assert!(!implement(&fixture, &simulated).status.success());
    assert!(calls(&fixture).is_empty());

    let live = approved(&fixture, &repo);
    prepare(&fixture, &live);
    assert!(implement(&fixture, &live).status.success());
    let result = fixture.cli(["simulate", &live]);
    assert!(!result.status.success());
    assert_no_private(&fixture, &result);
    assert_eq!(calls(&fixture), "call\n");
}

#[test]
fn a_started_worker_failure_is_never_retried_or_sent_to_fallback() {
    for mode in ["failed", "rate-limit", "missing", "malformed", "oversized"] {
        let (mut fixture, repo) = registered_checkout();
        codex(&mut fixture, &repo, mode);
        let id = approved(&fixture, &repo);
        prepare(&fixture, &id);
        let first = implement(&fixture, &id);
        assert!(!first.status.success(), "{mode}: {}", text(&first.stdout));
        assert_no_private(&fixture, &first);
        let repeat = implement(&fixture, &id);
        assert!(!repeat.status.success(), "{mode}");
        assert_no_private(&fixture, &repeat);
        for command in ["status", "resume", "simulate"] {
            let result = fixture.cli([command, &id]);
            assert_no_private(&fixture, &result);
        }
        assert_eq!(calls(&fixture), "call\n", "{mode}");
        assert!(
            fixture
                .git_output(&repo.path, &["status", "--porcelain"])
                .is_empty()
        );
        assert!(!repo.path.join("implementation.txt").exists());
    }
}

#[test]
fn execution_denied_is_not_a_confirmed_prelaunch_fallback() {
    let (mut fixture, repo) = registered_checkout();
    codex(&mut fixture, &repo, "success");
    fs::set_permissions(
        fixture.home.join("planner-stub"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let id = approved(&fixture, &repo);
    prepare(&fixture, &id);
    let result = implement(&fixture, &id);
    assert!(!result.status.success());
    assert_no_private(&fixture, &result);
    assert!(calls(&fixture).is_empty());
}

#[test]
fn saved_patch_identity_is_independent_of_git_abbreviations() {
    let (fixture, repo, id) = implemented();
    fixture.git_output(&repo.path, &["config", "core.abbrev", "16"]);
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
}

#[test]
fn source_drift_allows_only_inspection_and_worktree_drift_blocks_resume() {
    for drift in ["source", "worktree"] {
        let (fixture, repo, id) = implemented();
        if drift == "source" {
            fixture.commit(&repo.path, "advance source");
        } else {
            fs::write(
                fixture.worktree(&repo, &id).join("private-owner-edit"),
                "owner content",
            )
            .unwrap();
        }
        let resumed = fixture.cli(["resume", &id]);
        if drift == "source" {
            assert!(resumed.status.success(), "{}", text(&resumed.stderr));
            let summary = text(&resumed.stdout);
            assert!(summary.contains("Historical live review"));
            assert!(summary.contains("staged, awaiting verification"));
        } else {
            assert!(!resumed.status.success(), "{}", text(&resumed.stdout));
        }
        assert_no_private(&fixture, &resumed);
        let replay = implement(&fixture, &id);
        assert!(!replay.status.success());
        assert_no_private(&fixture, &replay);
        assert_eq!(calls(&fixture), "call\n");
    }
}

fn same_timestamp_edit_is_blocked(staged: bool) {
    use std::os::unix::fs::MetadataExt;

    let (fixture, repo, id, name) = if staged {
        let (fixture, repo, id) = implemented();
        (fixture, repo, id, "implementation.txt")
    } else {
        let (fixture, repo) = registered_checkout();
        fs::write(repo.path.join("tracked.txt"), "original\n").unwrap();
        fixture.git(&repo.path, &["add", "tracked.txt"]);
        fixture.commit(&repo.path, "track test file");
        let id = fixture.approved_workflow(&repo);
        assert!(fixture.cli(["prepare", &id]).status.success());
        (fixture, repo, id, "tracked.txt")
    };
    let tree = fixture.worktree(&repo, &id);
    let file = tree.join(name);
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
    let original = fs::read(&file).unwrap();
    let edited = "x".repeat(original.len());
    // Retry if the edit crosses a second boundary. Some Git builds track
    // nanoseconds and detect it directly. The runner must reject it either way.
    for _ in 0..10 {
        fs::write(&file, &original).unwrap();
        fs::File::open(&file).unwrap().set_modified(old).unwrap();
        fixture.git(&tree, &["update-index", "--refresh"]);
        let before = fs::metadata(&file).unwrap().ctime();
        fs::write(&file, &edited).unwrap();
        fs::File::open(&file).unwrap().set_modified(old).unwrap();
        let after = fs::metadata(&file).unwrap().ctime();
        if before == after {
            break;
        }
    }
    let index = PathBuf::from(fixture.git_output(
        &tree,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    ));
    let saved_index = fs::read(&index).unwrap();
    let objects = fixture.git_output(&repo.path, &["count-objects", "-v"]);
    let result = fixture.cli(["resume", &id]);
    assert!(
        !result.status.success(),
        "staged={staged}: {}",
        text(&result.stdout)
    );
    let reason = if staged { "unstaged" } else { "local changes" };
    assert!(
        text(&result.stderr).contains(reason),
        "{}",
        text(&result.stderr)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert_eq!(fs::read(index).unwrap(), saved_index);
    assert_eq!(
        fixture.git_output(&repo.path, &["count-objects", "-v"]),
        objects
    );
}

#[test]
fn same_timestamp_edits_block_clean_worktrees() {
    same_timestamp_edit_is_blocked(false);
}

#[test]
fn same_timestamp_edits_block_staged_worktrees() {
    same_timestamp_edit_is_blocked(true);
}

#[test]
fn removed_intent_to_add_blocks_clean_and_staged_worktrees() {
    for staged in [false, true] {
        let (fixture, repo, id) = if staged {
            implemented()
        } else {
            let (fixture, repo) = registered_checkout();
            let id = fixture.approved_workflow(&repo);
            assert!(fixture.cli(["prepare", &id]).status.success());
            (fixture, repo, id)
        };
        let tree = fixture.worktree(&repo, &id);
        let intent = tree.join("intent.txt");
        fs::write(&intent, "owner content\n").unwrap();
        fixture.git(&tree, &["add", "--intent-to-add", "intent.txt"]);
        fs::remove_file(intent).unwrap();
        assert!(
            fixture
                .git_output(&tree, &["status", "--porcelain"])
                .contains(" D intent.txt")
        );
        let index = PathBuf::from(fixture.git_output(
            &tree,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        ));
        let saved = fs::read(&index).unwrap();
        let result = fixture.cli(["resume", &id]);
        assert!(
            !result.status.success(),
            "staged={staged}: {}",
            text(&result.stdout)
        );
        assert_eq!(fs::read(index).unwrap(), saved);
    }
}
