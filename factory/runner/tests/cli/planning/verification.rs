use super::*;

const CHECK_STDOUT: &str = "private check stdout";
const CHECK_STDERR: &str = "private check stderr";
const ARGUMENT: &str = "argument with spaces";

fn install_check(fixture: &mut Fixture, repo: &Repo, exit: i32) -> PathBuf {
    let executable = fixture.home.join("private-check");
    fixture.write_private(
        &executable,
        r#"#!/bin/sh
set -eu
[ "$(pwd -P)" != "$CHECK_SOURCE" ]
[ -f implementation.txt ]
[ "$(cat implementation.txt)" = 'private implementation content' ]
[ "$#" -eq 1 ]
[ "$1" = 'argument with spaces' ]
printf 'generated during check\n' > generated-by-check.txt
pwd -P > "$HOME/check-cwd"
printf '%s\n' "$1" >> "$HOME/check-calls"
printf 'private check stdout\n'
printf 'private check stderr\n' >&2
exit "$CHECK_EXIT"
"#,
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
        .env
        .insert("CHECK_SOURCE".into(), repo.path.clone().into_os_string());
    fixture
        .env
        .insert("CHECK_EXIT".into(), exit.to_string().into());
    let checks = fixture.home.join("checks.yaml");
    fixture.write_private(
        &checks,
        serde_yaml_ng::to_string(&json!([{
            "kind": "test", "argv": [executable, ARGUMENT]
        }]))
        .unwrap(),
    );
    checks
}

fn open_verify(fixture: &Fixture, id: &str, checks: &Path) -> Terminal {
    let mut terminal = Terminal::spawn(
        fixture,
        &["verify", id, "--checks", checks.to_str().unwrap()],
    );
    terminal.read_until_suffix(Some(b"> "));
    terminal
}

fn assert_no_check_output(output: &[u8]) {
    let output = text(output);
    for private in [CHECK_STDOUT, CHECK_STDERR] {
        assert!(!output.contains(private), "disclosed {private:?}: {output}");
    }
}

fn assert_no_private_summary(output: &[u8]) {
    assert_no_check_output(output);
    let output = text(output);
    for private in [PLAN.trim(), "private implementation content"] {
        assert!(!output.contains(private), "disclosed {private:?}: {output}");
    }
}

fn refused(fixture: &Fixture, args: &[&str]) {
    let mut terminal = Terminal::spawn(fixture, args);
    assert!(!terminal.wait().success(), "{}", text(&terminal.output));
    assert_no_private_summary(&terminal.output);
}

fn assert_single_call(fixture: &Fixture) {
    assert_eq!(
        fs::read_to_string(fixture.home.join("check-calls")).unwrap(),
        format!("{ARGUMENT}\n")
    );
}

fn assert_checkout(fixture: &Fixture, repo: &Repo, id: &str) {
    let tree = fixture.worktree(repo, id);
    assert!(!repo.path.join("implementation.txt").exists());
    assert!(!tree.join("generated-by-check.txt").exists());
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );
    assert_eq!(
        fixture.git_output(&tree, &["status", "--porcelain"]),
        "A  implementation.txt"
    );
    assert_eq!(
        fs::read_to_string(tree.join("implementation.txt")).unwrap(),
        "private implementation content\n"
    );
}

pub(super) fn verified() -> (Fixture, Repo, String) {
    let (mut fixture, repo, id) = super::live::implemented();
    let checks = install_check(&mut fixture, &repo, 0);
    let mut terminal = open_verify(&fixture, &id, &checks);
    let prompt = text(&terminal.output);
    assert!(prompt.contains(fixture.home.join("private-check").to_str().unwrap()));
    assert!(prompt.contains(ARGUMENT));
    assert!(prompt.contains(PLAN.trim()));
    assert!(prompt.contains("+private implementation content"));
    assert!(!fixture.home.join("check-calls").exists());
    terminal.send(b"run\n");
    assert!(terminal.wait().success(), "{}", text(&terminal.output));
    assert_no_check_output(&terminal.output);
    assert_single_call(&fixture);
    assert_checkout(&fixture, &repo, &id);
    (fixture, repo, id)
}

#[test]
fn approved_check_runs_once_on_the_implementation_and_saves_status() {
    let (fixture, repo, id) = verified();
    let cwd = PathBuf::from(
        fs::read_to_string(fixture.home.join("check-cwd"))
            .unwrap()
            .trim(),
    );
    assert_ne!(cwd, repo.path);
    assert_ne!(cwd, fixture.worktree(&repo, &id));
    for command in ["status", "resume"] {
        let result = fixture.cli([command, &id]);
        assert!(
            result.status.success(),
            "{command}: {}",
            text(&result.stderr)
        );
        assert_no_private_summary(&result.stdout);
        assert_no_private_summary(&result.stderr);
    }
    let checks = fixture.home.join("checks.yaml");
    refused(
        &fixture,
        &["verify", &id, "--checks", checks.to_str().unwrap()],
    );
    assert_single_call(&fixture);
    assert_checkout(&fixture, &repo, &id);
}

pub(super) fn swap_index_during(fixture: &mut Fixture, repo: &Repo, id: &str, command: &str) {
    let linked = fixture.worktree(repo, id);
    let index = fixture.git_output(
        &linked,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let alternate = fixture.home.join("alternate.txt");
    fixture.write_private(&alternate, "different staged content\n");
    let blob = fixture.git_output(&linked, &["hash-object", "-w", alternate.to_str().unwrap()]);

    let paths = fixture.env[OsStr::new("PATH")].clone();
    let git = std::env::split_paths(&paths)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("Git is required for the fixture");
    let bin = fixture.home.join("swap-index-bin");
    create_private_dirs(&bin);
    let wrapper = bin.join("git");
    fixture.write_private(
        &wrapper,
        r#"#!/bin/sh
set -eu
for arg in "$@"; do
    if [ "$arg" = "$CHECK_SWAP_COMMAND" ]; then
        /bin/cp "$CHECK_LIVE_INDEX" "$HOME/index-before-export"
        trap '/bin/mv "$HOME/index-before-export" "$CHECK_LIVE_INDEX"' EXIT
        (
            unset GIT_INDEX_FILE GIT_WORK_TREE
            "$CHECK_REAL_GIT" -C "$CHECK_LINKED" update-index --cacheinfo "$CHECK_ALTERNATE_ENTRY"
        )
        printf 'swapped\n' > "$HOME/index-was-swapped"
        "$CHECK_REAL_GIT" "$@"
        exit
    fi
done
exec "$CHECK_REAL_GIT" "$@"
"#,
    );
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.env.insert("CHECK_REAL_GIT".into(), git.into());
    fixture.env.insert("CHECK_LINKED".into(), linked.into());
    fixture.env.insert("CHECK_LIVE_INDEX".into(), index.into());
    fixture
        .env
        .insert("CHECK_SWAP_COMMAND".into(), command.into());
    fixture.env.insert(
        "CHECK_ALTERNATE_ENTRY".into(),
        format!("100644,{blob},implementation.txt").into(),
    );
    fixture.env.insert(
        "PATH".into(),
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&paths))).unwrap(),
    );
}

#[test]
fn verification_exports_the_approved_tree_during_a_concurrent_index_change() {
    let (mut fixture, repo, id) = super::live::implemented();
    swap_index_during(&mut fixture, &repo, &id, "checkout-index");
    let checks = fixture.home.join("checks.yaml");
    fixture.write_private(
        &checks,
        "- kind: test\n  argv: [/bin/sh, -c, 'cat implementation.txt > \"$HOME/checked-implementation\"']\n",
    );
    let mut terminal = open_verify(&fixture, &id, &checks);
    terminal.send(b"run\n");
    assert!(terminal.wait().success(), "{}", text(&terminal.output));
    assert!(fixture.home.join("index-was-swapped").exists());
    assert_checkout(&fixture, &repo, &id);
    assert_eq!(
        fs::read_to_string(fixture.home.join("checked-implementation")).unwrap(),
        "private implementation content\n"
    );
}

#[test]
fn failed_check_is_saved_and_never_replayed() {
    let (mut fixture, repo, id) = super::live::implemented();
    let checks = install_check(&mut fixture, &repo, 7);
    let mut terminal = open_verify(&fixture, &id, &checks);
    terminal.send(b"run\n");
    assert!(!terminal.wait().success());
    assert_no_check_output(&terminal.output);
    assert_single_call(&fixture);
    assert_checkout(&fixture, &repo, &id);
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert_no_private_summary(&resumed.stdout);
    assert_no_private_summary(&resumed.stderr);
    assert!(
        text(&resumed.stdout).contains("exit 7"),
        "{}",
        text(&resumed.stdout)
    );
    refused(
        &fixture,
        &["verify", &id, "--checks", checks.to_str().unwrap()],
    );
    assert_single_call(&fixture);
}

#[test]
fn unapproved_or_missing_checks_never_execute() {
    let (mut fixture, repo, id) = super::live::implemented();
    let checks = install_check(&mut fixture, &repo, 0);
    let noninteractive = fixture
        .command()
        .args(["verify", &id, "--checks"])
        .arg(&checks)
        .output()
        .unwrap();
    assert!(!noninteractive.status.success());
    assert!(!fixture.home.join("check-calls").exists());
    refused(&fixture, &["verify", &id]);
    assert!(!fixture.home.join("check-calls").exists());

    let mut terminal = open_verify(&fixture, &id, &checks);
    assert!(!fixture.home.join("check-calls").exists());
    terminal.send(b"\n");
    assert!(!terminal.wait().success());
    assert!(!fixture.home.join("check-calls").exists());
    assert_checkout(&fixture, &repo, &id);
}

#[test]
fn verify_requires_a_live_implementation() {
    let (mut fixture, repo) = registered_checkout();
    let checks = install_check(&mut fixture, &repo, 0);
    let id = fixture.approved_workflow(&repo);
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    for target in [&id, "unknown-run"] {
        refused(
            &fixture,
            &["verify", target, "--checks", checks.to_str().unwrap()],
        );
    }
    assert!(!fixture.home.join("check-calls").exists());
    assert!(fixture.cli(["simulate", &id]).status.success());
    refused(
        &fixture,
        &["verify", &id, "--checks", checks.to_str().unwrap()],
    );
    assert!(!fixture.home.join("check-calls").exists());
}

#[test]
fn invalid_check_lists_never_run_a_command() {
    let (mut fixture, repo, id) = super::live::implemented();
    let checks = install_check(&mut fixture, &repo, 0);
    for contents in [
        "[]\n",
        "not: a list\n",
        "- kind: test\n  argv: []\n",
        "- kind: test\n  argv: [\n",
    ] {
        fixture.write_private(&checks, contents);
        refused(
            &fixture,
            &["verify", &id, "--checks", checks.to_str().unwrap()],
        );
        assert!(!fixture.home.join("check-calls").exists());
    }
    assert_checkout(&fixture, &repo, &id);
}

#[test]
fn discovers_check_from_the_implemented_checkout_for_owner_approval() {
    let (mut fixture, repo) = registered_checkout();
    fs::write(
        repo.path.join("Makefile"),
        "test:\n\t@test -f implementation.txt\n\t@printf 'discovered\\n' >> \"$$HOME/discovered-calls\"\n\t@printf 'private check stdout\\n'\n",
    ).unwrap();
    fixture.git(&repo.path, &["add", "Makefile"]);
    fixture.commit(&repo.path, "add check fixture");
    super::live::codex(&mut fixture, &repo, "success");
    let id = fixture.start_workflow_with_plan(&repo, PLAN);
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success());
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    let implemented = fixture.cli(["implement", &id]);
    assert!(
        implemented.status.success(),
        "{}",
        text(&implemented.stderr)
    );

    let mut terminal = Terminal::spawn(&fixture, &["verify", &id]);
    terminal.read_until_suffix(Some(b"> "));
    assert!(text(&terminal.output).contains("[\"make\", \"test\"]"));
    assert!(!fixture.home.join("discovered-calls").exists());
    terminal.send(b"run\n");
    assert!(terminal.wait().success(), "{}", text(&terminal.output));
    assert_no_check_output(&terminal.output);
    assert_eq!(
        fs::read_to_string(fixture.home.join("discovered-calls")).unwrap(),
        "discovered\n"
    );
    assert_checkout(&fixture, &repo, &id);
}
