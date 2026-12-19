#![cfg(unix)]

use super::*;

#[path = "planning/dashboard.rs"]
mod dashboard;

#[path = "planning/claude.rs"]
mod claude;

#[path = "planning/revisions.rs"]
mod revisions;

#[path = "planning/live.rs"]
mod live;

#[path = "planning/verification.rs"]
mod verification;

#[path = "planning/independent.rs"]
mod independent;

#[path = "planning/delivery.rs"]
mod delivery;

#[path = "planning/retired.rs"]
mod retired;

#[path = "planning/experiment.rs"]
mod experiment;

const REQUEST: &str = "private request: improve the widget";
const PLAN: &str = "private final plan: inspect and improve the widget\n";

// Seed a saved first revision without running a live worker.
fn save_first_live_change(db: &rusqlite::Connection, id: &str, body: &str) -> String {
    use sha2::{Digest, Sha256};
    let record = db
        .query_row(
            "SELECT p.profile, p.digest, p.decided_at, p.checkout, p.repository, p.base, w.path, w.git_dir
             FROM plans p JOIN worktrees w USING (run_id, revision) WHERE run_id=? AND revision=1",
            [id],
            |row| {
                let field = |i: usize| row.get::<_, String>(i);
                Ok(json!([
                    "", field(0)?, id, 1, [field(1)?, field(2)?],
                    field(3)?, field(4)?, field(5)?, field(6)?, field(7)?, body
                ]))
            },
        )
        .unwrap();
    let hash = format!("{:x}", Sha256::digest(record.to_string()));
    db.execute(
        "INSERT INTO live_changes (run_id, revision, body, sha256) VALUES (?, 1, ?, ?)",
        [id, body, &hash],
    )
    .unwrap();
    hash
}

pub(super) fn planner(fixture: &mut Fixture, repo: &Repo, mode: &str) {
    let executable = fixture.home.join("planner-stub");
    let script = r##"#!/bin/sh
set -eu
printf 'call\n' >> "$STUB_DIR/calls"
printf '%s\n' "$@" > "$STUB_DIR/args"
pwd -P > "$STUB_DIR/cwd"
cat > "$STUB_DIR/prompt"
out=
while [ "$#" -gt 0 ]; do
    if [ "$1" = --output-last-message ]; then
        shift
        out=$1
        break
    fi
    shift
done
case "$STUB_MODE" in
    missing) rm -f "$out" ;;
    malformed) printf '\377' > "$out" ;;
    oversized) dd if=/dev/zero of="$out" bs=65537 count=1 2>/dev/null ;;
    *) printf 'private final plan: inspect and improve the widget\n' > "$out" ;;
esac
case "$STUB_MODE" in
    check-env) test -z "${Git_Dir+x}${GIT_WORK_TREE+x}" || exit 4 ;;
    dirty) printf 'local edit' > local-edit ;;
    disappeared) /bin/mv "$0" "$0.moved" ;;
    profile) printf 'profile: experiment\n' > "$HOME/.config/open-factory/settings.yaml" ;;
    moved) git -C "$STUB_SOURCE" -c user.name=Test -c user.email=test@example.invalid commit --allow-empty -qm moved ;;
    failed) printf 'private stdout\n'; printf 'private stderr\n' >&2; exit 23 ;;
    rate-limit) : > "$out"; printf '429 rate limit exceeded\n' >&2; exit 1 ;;
esac
printf 'private stdout\n'
printf 'private stderr\n' >&2
"##;
    fixture.write_private(&executable, script);
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
        .env
        .insert("STUB_DIR".into(), fixture.home.clone().into_os_string());
    fixture
        .env
        .insert("STUB_SOURCE".into(), repo.path.clone().into_os_string());
    fixture.env.insert("STUB_MODE".into(), mode.into());
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(&json!({"profile": "enterprise", "executables": {"codex": executable}}))
            .unwrap(),
    );
    // Even if override handling regresses, never fall through to a real CLI.
    let decoy = fixture.home.join("codex");
    fixture.write_private(&decoy, "#!/bin/sh\nexit 99\n");
    fs::set_permissions(&decoy, fs::Permissions::from_mode(0o700)).unwrap();
    let claude = fixture.home.join("claude");
    fixture.write_private(
        &claude,
        "#!/bin/sh\nprintf 'unexpected Claude call' >> \"$STUB_DIR/calls\"\nexit 99\n",
    );
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(fixture.home.clone())
            .chain(std::env::split_paths(&fixture.env[OsStr::new("PATH")])),
    )
    .unwrap();
    fixture.env.insert("PATH".into(), path);
}

fn request(fixture: &Fixture) -> PathBuf {
    let path = fixture.home.join("private-request.txt");
    fixture.write_private(&path, REQUEST);
    path
}

fn plan(fixture: &Fixture, checkout: &Path, request: &Path) -> Output {
    fixture
        .command()
        .arg("plan")
        .arg(checkout)
        .arg("--request")
        .arg(request)
        .output()
        .unwrap()
}

fn plan_count(fixture: &Fixture) -> i64 {
    fixture
        .enterprise_db()
        .query_row("SELECT count(*) FROM plans", [], |row| row.get(0))
        .unwrap()
}

fn assert_private(fixture: &Fixture, output: &Output) {
    let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for secret in [
        REQUEST,
        PLAN.trim(),
        "private stdout",
        "private stderr",
        fixture.home.to_str().unwrap(),
    ] {
        assert!(
            !combined.contains(secret),
            "disclosed {secret:?}: {combined}"
        );
    }
}

fn assert_unsaved_attempt(fixture: &Fixture, status: &Output) {
    let summary = text(&status.stdout);
    let id = summary.split_whitespace().next().unwrap();
    let resume = fixture.cli(["resume", id]);
    assert!(!resume.status.success());
    assert!(resume.stdout.is_empty());
    assert_private(fixture, &resume);
    let message = text(&resume.stderr);
    assert!(message.contains("No plan saved"), "{message}");
    assert!(
        message.contains(&format!("factory status {id}")),
        "{message}"
    );
    assert_eq!(fixture.status(Some(id)).stdout, status.stdout);
}

#[test]
fn planner_does_not_inherit_case_variants_of_git_checkout_variables() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "check-env");
    fixture.env.insert("Git_Dir".into(), "other".into());
    fixture
        .env
        .insert("GIT_WORK_TREE".into(), "elsewhere".into());
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
}

#[test]
fn planner_saves_only_the_final_message_and_reuses_the_reviewed_worktree() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let request = request(&fixture);
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let result = plan(&fixture, &repo.path, &request);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_private(&fixture, &result);
    let summary = text(&result.stdout);
    assert!(
        summary.contains("revision 1  pending  workflow"),
        "{summary}"
    );
    let id = summary.split_whitespace().next().unwrap();
    uuid::Uuid::parse_str(id).unwrap();
    let db = fixture.enterprise_db();
    let (saved, state): (Vec<u8>, String) = db
        .query_row("SELECT plan, state FROM plans WHERE run_id=?", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(saved, PLAN.as_bytes());
    assert_eq!(state, "pending");
    let tree = PathBuf::from(fs::read_to_string(fixture.home.join("cwd")).unwrap().trim());
    assert_ne!(tree, repo.path);
    assert!(tree.join(".git").is_file());
    assert_eq!(fixture.git_output(&tree, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        fixture.git_output(&tree, &["rev-parse", "--symbolic-full-name", "HEAD"]),
        "HEAD"
    );
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );
    let args = fs::read_to_string(fixture.home.join("args")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert_eq!(
        &args[..8],
        &[
            "--ask-for-approval",
            "never",
            "exec",
            "--sandbox",
            "read-only",
            "--ephemeral",
            "--color",
            "never"
        ]
    );
    for feature in ["apps", "plugins", "multi_agent", "multi_agent_v2"] {
        assert!(args.windows(2).any(|pair| pair == ["--disable", feature]));
    }
    assert!(args.contains(&"web_search=\"disabled\""));
    assert!(!args.contains(&"--model"));
    let last = &args[args.len() - 3..];
    assert_eq!(last[0], "--output-last-message");
    let output = Path::new(last[1]);
    assert_eq!(output.parent().unwrap(), fixture.state.join("enterprise"));
    assert!(!output.exists());
    assert_eq!(last[2], "-");
    assert!(!args.join("\n").contains(REQUEST));
    assert!(!args.join("\n").contains(request.to_str().unwrap()));
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(REQUEST));
    assert!(prompt.contains(&base));
    assert!(prompt.contains("smallest independently verifiable step"));
    assert!(!fixture.cli(["prepare", id]).status.success());
    assert!(!fixture.cli(["simulate", id]).status.success());
    let registration = fs::read(tree.join(".git")).unwrap();
    let mut review = Terminal::review(&fixture, id);
    assert!(text(&review.output).contains(PLAN.trim()));
    review.send(b"approve\n");
    assert!(review.wait().success());
    for command in ["prepare", "resume", "prepare", "status"] {
        let output = fixture.cli([command, id]);
        assert!(
            output.status.success(),
            "{command}: {}",
            text(&output.stderr)
        );
        assert_private(&fixture, &output);
    }
    assert_eq!(fs::read(tree.join(".git")).unwrap(), registration);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}

#[test]
fn a_planning_checkout_changed_during_review_blocks_approval_but_allows_stopping() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    let id = summary.split_whitespace().next().unwrap();
    let mut review = Terminal::review(&fixture, id);
    let edit = fixture.worktree(&repo, id).join("owner-notes");
    fs::write(&edit, "keep this").unwrap();
    review.send(b"approve\n");
    assert!(!review.wait().success());
    assert!(text(&fixture.status(Some(id)).stdout).contains("pending"));
    let mut stop = Terminal::review(&fixture, id);
    stop.send(b"stop\n");
    assert!(stop.wait().success());
    assert!(text(&fixture.status(Some(id)).stdout).contains("stopped"));
    assert_eq!(fs::read_to_string(edit).unwrap(), "keep this");
}

#[test]
fn missing_planning_registration_cannot_turn_into_a_manual_approval() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    let id = summary.split_whitespace().next().unwrap();
    let mut review = Terminal::review(&fixture, id);
    let db = fixture.enterprise_db();
    db.execute("DELETE FROM worktrees WHERE run_id=?", [id])
        .unwrap();
    review.send(b"approve\n");
    assert!(!review.wait().success());
    assert!(text(&fixture.status(Some(id)).stdout).contains("pending"));
}

#[test]
fn invalid_inputs_and_other_profiles_never_launch_the_planner() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let valid = request(&fixture);
    let missing = fixture.home.join("missing");
    let empty = fixture.home.join("empty");
    fixture.write_private(&empty, "  \n");
    let unregistered = fixture.repo("other", "other");
    for (checkout, input) in [
        (&repo.path, &missing),
        (&repo.path, &empty),
        (&unregistered.path, &valid),
    ] {
        let result = plan(&fixture, checkout, input);
        assert!(!result.status.success());
        assert_private(&fixture, &result);
        assert_eq!(plan_count(&fixture), 0);
        assert!(!fixture.home.join("calls").exists());
    }
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        "profile: enterprise\nexecutables:\n  codex: relative-codex\n",
    );
    assert!(!plan(&fixture, &repo.path, &valid).status.success());
    assert!(!fixture.home.join("calls").exists());
    assert_eq!(plan_count(&fixture), 0);
    fixture.set_repositories(&[], &[repo.config()]);
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(&json!({
            "profile": "experiment",
            "executables": {"codex": fixture.home.join("planner-stub")}
        }))
        .unwrap(),
    );
    fixture.init();
    assert!(!plan(&fixture, &repo.path, &valid).status.success());
    assert!(!fixture.home.join("calls").exists());
    let count: i64 = rusqlite::Connection::open(fixture.state.join("experiment/runs.sqlite3"))
        .unwrap()
        .query_row("SELECT count(*) FROM plans", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn planner_failures_and_changed_checkouts_do_not_save_a_plan() {
    for mode in [
        "failed",
        "rate-limit",
        "missing",
        "oversized",
        "malformed",
        "dirty",
        "disappeared",
        "moved",
        "profile",
    ] {
        let (mut fixture, repo) = registered_checkout();
        planner(&mut fixture, &repo, mode);
        let request = request(&fixture);
        let result = plan(&fixture, &repo.path, &request);
        assert!(!result.status.success(), "{mode}: {}", text(&result.stdout));
        assert_private(&fixture, &result);
        assert_eq!(plan_count(&fixture), 0, "{mode}");
        fixture.set_profile("enterprise");
        let status = fixture.status(None);
        assert!(status.status.success());
        assert_private(&fixture, &status);
        let summary = text(&status.stdout);
        assert!(
            summary.contains("Codex planning  no plan saved"),
            "{summary}"
        );
        let id = summary.split_whitespace().next().unwrap();
        assert!(text(&result.stderr).contains(id));
        assert_unsaved_attempt(&fixture, &status);
        assert_eq!(
            fs::read_to_string(fixture.home.join("calls")).unwrap(),
            "call\n",
            "{mode}"
        );
    }
}

#[test]
fn denied_execution_never_switches_to_claude() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    fs::set_permissions(
        fixture.home.join("planner-stub"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let result = plan(&fixture, &repo.path, &request(&fixture));
    assert!(!result.status.success());
    assert_private(&fixture, &result);
    assert!(!fixture.home.join("calls").exists());
    assert!(text(&fixture.status(None).stdout).contains("Codex planning  no plan saved"));
}

#[test]
fn path_lookup_requires_no_override_and_failed_worktree_binding_rolls_back_the_plan() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let input = request(&fixture);
    fs::rename(
        fixture.home.join("planner-stub"),
        fixture.home.join("codex"),
    )
    .unwrap();
    // The configured executable no longer exists. Do not try another recipient.
    assert!(!plan(&fixture, &repo.path, &input).status.success());
    assert!(!fixture.home.join("calls").exists());

    fixture.set_profile("enterprise");
    let db = fixture.enterprise_db();
    db.execute_batch(
        "CREATE TRIGGER skip_tree BEFORE INSERT ON worktrees BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let result = plan(&fixture, &repo.path, &input);
    assert!(!result.status.success());
    assert!(text(&result.stderr).contains("Cannot bind the planning checkout"));
    assert_eq!(plan_count(&fixture), 0);
    let workflows: i64 = db
        .query_row("SELECT count(*) FROM workflow_runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(workflows, 0);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
    assert!(text(&fixture.status(None).stdout).contains("no plan saved"));
}
