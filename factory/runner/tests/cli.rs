#[path = "cli/change_review.rs"]
mod change_review;
#[path = "cli/failover.rs"]
mod failover;
#[path = "cli/planning.rs"]
mod planning;
#[path = "cli/research.rs"]
mod research;
#[path = "cli/simulation.rs"]
mod simulation;
#[path = "cli/worktree.rs"]
mod worktree;

use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child, ExitStatus};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_factory");

struct Fixture {
    _temp: TempDir,
    home: PathBuf,
    config: PathBuf,
    state: PathBuf,
    env: HashMap<OsString, OsString>,
}

struct Repo {
    path: PathBuf,
    forge: String,
    owner: String,
    name: String,
}

impl Repo {
    fn config(&self) -> Value {
        json!({
            "codeForge": self.forge,
            "owner": self.owner,
            "name": self.name,
            "path": self.path.to_str().unwrap(),
        })
    }

    fn origin(&self) -> String {
        format!("https://github.com/{}/{}.git", self.owner, self.name)
    }
}

// The runner checks every ancestor. Set modes at creation without changing
// the process-wide umask shared by parallel tests.
fn create_private_dirs(path: &Path) {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .recursive(true)
        .create(path)
        .expect("create private test directories");
}

impl Fixture {
    fn new() -> Self {
        #[cfg(unix)]
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir();
        #[cfg(not(unix))]
        let temp = tempfile::tempdir();
        let temp = temp.expect("create isolated test home");
        let home = dunce::canonicalize(temp.path()).expect("resolve temporary home");
        #[cfg(not(windows))]
        let (config, state) = (
            home.join(".config/open-factory"),
            home.join(".local/state/open-factory"),
        );
        #[cfg(windows)]
        let (config, state) = (
            home.join("localappdata/open-factory/config"),
            home.join("localappdata/open-factory/state"),
        );
        create_private_dirs(&config);
        let git_config = home.join(".gitconfig");
        fs::write(&git_config, "[protocol \"https\"]\n\tallow = never\n")
            .expect("disable https Git transport");

        let mut env = HashMap::new();
        if let Some(path) = std::env::var_os("PATH") {
            env.insert("PATH".into(), path);
        }
        for key in ["SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                env.insert(key.into(), value);
            }
        }
        env.insert("HOME".into(), home.clone().into_os_string());
        env.insert("USERPROFILE".into(), home.clone().into_os_string());
        env.insert(
            "LOCALAPPDATA".into(),
            home.join("localappdata").into_os_string(),
        );

        let fixture = Self {
            _temp: temp,
            home,
            config,
            state,
            env,
        };
        fixture.set_profile("enterprise");
        fixture.set_repositories(&[], &[]);
        fixture
    }

    fn write_private(&self, path: &Path, contents: impl AsRef<[u8]>) {
        fs::write(path, contents).expect("write private test file");
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .expect("set private file mode");
    }

    fn set_profile(&self, profile: &str) {
        self.write_private(
            &self.config.join("settings.yaml"),
            serde_json::to_vec(&json!({"profile": profile})).unwrap(),
        );
    }

    fn set_repositories(&self, enterprise: &[Value], experiment: &[Value]) {
        self.write_private(
            &self.config.join("repositories.yaml"),
            serde_json::to_vec(&json!({
                "enterprise": enterprise,
                "experiment": experiment,
            }))
            .unwrap(),
        );
    }

    fn repo(&self, directory: &str, name: &str) -> Repo {
        let path = self.home.join(directory);
        fs::create_dir(&path).expect("create local Git fixture");
        self.git(&path, &["init", "--quiet"]);
        self.commit(&path, "fixture");
        let repo = Repo {
            path,
            forge: "github".into(),
            owner: "acme".into(),
            name: name.into(),
        };
        self.git(&repo.path, &["remote", "add", "origin", &repo.origin()]);
        repo
    }

    fn commit(&self, root: &Path, message: &str) {
        self.git(
            root,
            &[
                "-c",
                "user.name=Factory Test",
                "-c",
                "user.email=factory@example.invalid",
                "commit",
                "--allow-empty",
                "--quiet",
                "-m",
                message,
            ],
        );
    }

    fn git_output(&self, path: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.arg("-C").arg(path).args(args);
        self.prepare(&mut command);
        let output = command.output().expect("run local Git command");
        assert!(
            output.status.success(),
            "git failed: {}",
            text(&output.stderr)
        );
        text(&output.stdout).trim_end().to_owned()
    }

    fn git(&self, path: &Path, args: &[&str]) {
        self.git_output(path, args);
    }

    fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        self.prepare(&mut command);
        command
    }

    fn prepare(&self, command: &mut Command) {
        command.env_clear();
        command.envs(self.env.iter());
    }

    fn cli<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.command().args(args).output().expect("run factory CLI")
    }

    fn init(&self) {
        let output = self.cli(["init"]);
        assert!(
            output.status.success(),
            "init failed: {}",
            text(&output.stderr)
        );
    }

    fn init_error(&self) -> String {
        let output = self.cli(["init"]);
        assert!(!output.status.success(), "init unexpectedly succeeded");
        text(&output.stderr)
    }

    fn start_file(&self, repo: &Repo, plan: &Path) -> Output {
        self.command()
            .current_dir(&self.home)
            .arg("start")
            .arg(&repo.path)
            .arg("--plan")
            .arg(plan)
            .output()
            .expect("start with a plan file")
    }

    fn start(&self, repo: &Repo, plan_text: &str) -> String {
        let plan = Path::new("plan.md");
        self.write_private(&self.home.join(plan), plan_text);
        let output = self.start_file(repo, plan);
        assert!(
            output.status.success(),
            "start failed: {}",
            text(&output.stderr)
        );
        let id = String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            .expect("start prints run ID first")
            .to_owned();
        assert!(uuid::Uuid::parse_str(&id).is_ok(), "invalid run ID: {id}");
        id
    }

    fn start_workflow(&self, repo: &Repo) -> String {
        self.start_workflow_with_plan(repo, "private workflow proposal")
    }

    fn start_workflow_with_plan(&self, repo: &Repo, contents: &str) -> String {
        let plan = self.home.join("plan.md");
        self.write_private(&plan, contents);
        let output = self
            .command()
            .args(["start", "--workflow"])
            .arg(&repo.path)
            .arg("--plan")
            .arg(plan)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let summary = text(&output.stdout);
        assert!(summary.contains("revision 1  pending  workflow"));
        summary.split_whitespace().next().unwrap().to_owned()
    }

    fn status(&self, id: Option<&str>) -> Output {
        match id {
            Some(id) => self.cli(["status", id]),
            None => self.cli(["status"]),
        }
    }

    fn enterprise_db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.state.join("enterprise/runs.sqlite3")).unwrap()
    }

    fn worktree(&self, repo: &Repo, id: &str) -> PathBuf {
        repo.path
            .parent()
            .unwrap()
            .join(".worktrees")
            .join(id)
            .join(repo.path.file_name().unwrap())
    }

    fn approved_workflow(&self, repo: &Repo) -> String {
        self.approved_workflow_in(repo, "enterprise")
    }

    fn approved_workflow_in(&self, repo: &Repo, profile: &str) -> String {
        let id = self.start_workflow(repo);
        let db = rusqlite::Connection::open(self.state.join(profile).join("runs.sqlite3")).unwrap();
        db.execute(
            "UPDATE plans SET state='approved', decided_at=CURRENT_TIMESTAMP WHERE run_id=?",
            [&id],
        )
        .unwrap();
        id
    }
}

fn registered_checkout() -> (Fixture, Repo) {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    (fixture, repo)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

#[test]
fn closed_output_preserves_committed_writes_and_real_errors() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    let init = fixture
        .command()
        .arg("init")
        .stdout(closed_pipe())
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", text(&init.stderr));
    assert!(text(&init.stderr).contains("enterprise ready"));

    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "private proposal");
    let start = fixture
        .command()
        .arg("start")
        .arg(&repo.path)
        .arg("--plan")
        .arg(&plan)
        .stdout(closed_pipe())
        .output()
        .unwrap();
    let warning = text(&start.stderr);
    assert!(start.status.success(), "{warning}");
    assert!(warning.contains("status"));
    assert!(!warning.contains("private proposal"));
    assert!(!warning.contains(fixture.home.to_str().unwrap()));

    let status = fixture.status(None);
    assert!(status.status.success());
    let runs = text(&status.stdout);
    assert_eq!(runs.lines().count(), 1);
    assert!(runs.contains("revision 1  pending"));
    let id = runs.split_whitespace().next().unwrap();
    assert!(warning.contains(id));

    let silent = fixture
        .command()
        .arg("init")
        .stdout(closed_pipe())
        .stderr(closed_pipe())
        .status()
        .unwrap();
    assert!(silent.success());

    let failed = fixture
        .command()
        .arg("start")
        .arg(&repo.path)
        .args(["--plan", "missing.md"])
        .current_dir(&fixture.home)
        .stdout(closed_pipe())
        .stderr(closed_pipe())
        .status()
        .unwrap();
    assert_eq!(failed.code(), Some(1));
    assert_eq!(fixture.status(None).stdout, status.stdout);
}

#[test]
fn workflow_start_rolls_back_the_plan_if_opt_in_cannot_be_saved() {
    let (fixture, repo) = registered_checkout();
    let db = fixture.enterprise_db();
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "private proposal");
    for failure in ["RAISE(ABORT, 'interrupted')", "RAISE(IGNORE)"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER fail_workflow BEFORE INSERT ON workflow_runs
             BEGIN SELECT {failure}; END;"
        ))
        .unwrap();
        let failed = fixture
            .command()
            .args(["start", "--workflow"])
            .arg(&repo.path)
            .arg("--plan")
            .arg(&plan)
            .output()
            .unwrap();
        assert!(!failed.status.success(), "{}", text(&failed.stdout));
        assert!(text(&failed.stderr).contains("Cannot save workflow"));
        assert!(text(&fixture.status(None).stdout).contains("No runs"));
        db.execute_batch("DROP TRIGGER fail_workflow").unwrap();
    }
    let id = fixture.start_workflow_with_plan(&repo, "private proposal");
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending  workflow"));
    let manual = fixture.start(&repo, "review only");
    assert!(!fixture.cli(["resume", &manual]).status.success());
}

#[test]
fn workflow_does_not_enrol_legacy_approvals_or_cross_profiles() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let legacy = fixture.start(&repo, "previously approved plan");
    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    db.execute_batch(
        "DROP TABLE workflow_runs;
         UPDATE plans SET state='approved', decided_at=CURRENT_TIMESTAMP;",
    )
    .unwrap();
    let check_legacy = || {
        let summary = fixture.status(Some(&legacy));
        assert!(summary.status.success());
        assert!(text(&summary.stdout).trim().ends_with("approved"));
        let result = fixture.cli(["resume", &legacy]);
        assert!(!result.status.success());
        assert!(text(&result.stderr).contains("plan review only"));
        assert!(result.stdout.is_empty());
    };
    check_legacy();
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='workflow_runs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0, "reading a legacy run should not migrate it");
    let id = fixture.start_workflow(&repo);
    fixture.init();
    check_legacy();
    let pending = fixture.cli(["resume", &id]);
    assert!(!pending.status.success());
    assert!(text(&pending.stderr).contains("interactive terminal"));
    assert!(pending.stdout.is_empty());

    fixture.set_profile("experiment");
    fixture.init();
    let hidden = fixture.cli(["resume", &id]);
    assert!(!hidden.status.success());
    assert!(text(&hidden.stderr).contains("Unknown run"));
    assert!(hidden.stdout.is_empty());
}

#[test]
fn resume_distinguishes_unsaved_attempts_only_in_the_current_profile() {
    let fixture = Fixture::new();
    fixture.init();
    let db = fixture.enterprise_db();
    let id = uuid::Uuid::new_v4().to_string();
    let expect_unknown = || {
        let output = fixture.cli(["resume", &id]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(text(&output.stderr).trim(), "Unknown run in this profile.");
    };
    expect_unknown();
    // Planning records the attempt before creating a worktree or calling a CLI.
    db.execute(
        "INSERT INTO planning_attempts
         (run_id, profile, tool, checkout, repository, base, request_sha256)
         VALUES (?, 'enterprise', 'codex', 'checkout', 'github/acme/demo', ?, ?)",
        rusqlite::params![&id, "a".repeat(40), "b".repeat(64)],
    )
    .unwrap();
    let resume = fixture.cli(["resume", &id]);
    assert!(!resume.status.success());
    assert!(resume.stdout.is_empty());
    assert!(text(&resume.stderr).contains("No plan saved"));

    db.execute("UPDATE planning_attempts SET profile='experiment'", [])
        .unwrap();
    expect_unknown();
    db.execute_batch("DROP TABLE planning_fallbacks; DROP TABLE planning_attempts;")
        .unwrap();
    expect_unknown();
    assert!(!db.table_exists(None, "planning_attempts").unwrap());
}

#[test]
fn workflow_resume_checks_the_approved_snapshot_and_keeps_stopped_runs_closed() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start_workflow(&repo);
    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    db.execute("UPDATE plans SET state='approved'", []).unwrap();
    let incomplete = fixture.cli(["resume", &id]);
    assert!(!incomplete.status.success());
    assert!(text(&incomplete.stderr).contains("Missing decision timestamp"));
    db.execute(
        "UPDATE plans SET decided_at=CURRENT_TIMESTAMP, plan=X'41'",
        [],
    )
    .unwrap();
    let altered = fixture.cli(["resume", &id]);
    assert!(!altered.status.success());
    assert!(text(&altered.stderr).contains("integrity check"));

    db.execute("UPDATE plans SET state='stopped'", []).unwrap();
    fixture.set_repositories(&[], &[]);
    let closed = fixture.cli(["resume", &id]);
    assert!(closed.status.success(), "{}", text(&closed.stderr));
    assert!(text(&closed.stdout).contains("stopped  workflow"));
    assert!(text(&closed.stdout).contains("closed"));
}

#[test]
fn status_exits_quietly_when_the_reader_closes() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let check_status = || {
        let output = fixture
            .command()
            .arg("status")
            .stdout(closed_pipe())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert!(output.stderr.is_empty());
    };
    check_status();
    fixture.start(&repo, "proposal");
    check_status();

    let unknown = fixture
        .command()
        .args(["status", &uuid::Uuid::nil().to_string()])
        .stdout(closed_pipe())
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown.stderr).contains("Unknown run"));
}

#[test]
fn init_creates_separate_private_profile_databases() {
    let fixture = Fixture::new();
    fixture.init();
    let enterprise = fixture.state.join("enterprise/runs.sqlite3");
    let experiment = fixture.state.join("experiment/runs.sqlite3");
    assert!(enterprise.is_file());
    assert!(!experiment.exists());
    #[cfg(unix)]
    {
        assert_eq!(
            fs::metadata(&enterprise).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    fixture.set_profile("experiment");
    fixture.init();
    assert!(experiment.is_file());
    assert_ne!(enterprise, experiment);
}

#[test]
fn init_prefers_the_first_inherited_profile_over_a_fallback() {
    for (first, fallback) in [("enterprise", "experiment"), ("experiment", "enterprise")] {
        let fixture = Fixture::new();
        fixture.write_private(
            &fixture.config.join("settings.yaml"),
            format!(
                "base: &base {{profile: {first}}}\n\
                 defaults: &defaults {{<<: *base}}\n\
                 fallback: &fallback {{profile: {fallback}}}\n\
                 <<: [*defaults, *fallback]\n"
            ),
        );
        fixture.init();
        assert!(fixture.state.join(first).join("runs.sqlite3").is_file());
        assert!(!fixture.state.join(fallback).exists());
    }
}

#[test]
fn run_ids_and_status_are_isolated_by_profile() {
    let fixture = Fixture::new();
    let enterprise = fixture.repo("enterprise", "enterprise-demo");
    let experiment = fixture.repo("experiment", "experiment-demo");
    fixture.set_repositories(&[enterprise.config()], &[experiment.config()]);
    fixture.init();
    let enterprise_id = fixture.start(&enterprise, "private enterprise plan");

    fixture.set_profile("experiment");
    fixture.init();
    let experiment_id = fixture.start(&experiment, "private experiment plan");
    assert_ne!(enterprise_id, experiment_id);
    assert!(!fixture.status(Some(&enterprise_id)).status.success());
    let status = fixture.status(Some(&experiment_id));
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert!(!text(&status.stdout).contains("private experiment plan"));
}

#[cfg(windows)]
const FOREIGN_CHECKOUT: &str = "/home/example/projects/demo";
#[cfg(not(windows))]
const FOREIGN_CHECKOUT: &str = "C:/Projects/demo";

#[test]
fn a_migrated_registry_requires_local_paths_only_for_the_selected_profile() {
    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    let personal = fixture.repo("personal", "personal-demo");
    let mut old_personal = personal.config();
    old_personal["path"] = json!(FOREIGN_CHECKOUT);
    fixture.set_repositories(&[work.config()], &[old_personal]);
    fixture.init();
    let id = fixture.start(&work, "work proposal");
    assert!(fixture.status(Some(&id)).status.success());

    fixture.set_profile("experiment");
    let error = fixture.init_error();
    assert!(error.contains("absolute path"), "{error}");
    assert!(!error.contains(FOREIGN_CHECKOUT));
    assert!(!fixture.state.join("experiment").exists());

    let mut old_work = work.config();
    old_work["path"] = json!(FOREIGN_CHECKOUT);
    fixture.set_repositories(&[old_work], &[personal.config()]);
    fixture.init();
    assert!(!fixture.status(Some(&id)).status.success());
    assert!(text(&fixture.status(None).stdout).contains("No runs in experiment"));
}

#[cfg(unix)]
#[test]
fn inactive_windows_paths_are_not_resolved_from_the_working_directory() {
    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    for path in [
        FOREIGN_CHECKOUT,
        r"D:\Projects\demo",
        r"\\server\share\demo",
    ] {
        // Resolving the foreign path on Unix would incorrectly duplicate the local checkout.
        let alias = fixture.home.join(path);
        create_private_dirs(alias.parent().unwrap());
        std::os::unix::fs::symlink(&work.path, alias).unwrap();
        let mut other = work.config();
        other["name"] = json!("other");
        other["path"] = json!(path);
        fixture.set_repositories(&[work.config()], &[other]);
        let result = fixture
            .command()
            .current_dir(&fixture.home)
            .arg("init")
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", text(&result.stderr));
    }
}

#[cfg(unix)]
#[test]
fn only_the_selected_profile_resolves_checkout_aliases() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    let personal = fixture.repo("personal", "personal-demo");
    let alias = fixture.home.join("personal-alias");
    let mut other = personal.config();
    other["name"] = json!("other");
    other["path"] = json!(alias);
    fixture.set_repositories(&[work.config()], &[personal.config(), other]);
    fixture.init();

    // Only the inactive filesystem changes. A lookup would now find a duplicate.
    symlink(&personal.path, &alias).unwrap();
    fixture.init();
    let id = fixture.start(&work, "work proposal");
    assert!(fixture.status(Some(&id)).status.success());

    fixture.set_profile("experiment");
    assert!(fixture.init_error().contains("once across profiles"));
    assert!(!fixture.state.join("experiment").exists());
}

#[cfg(unix)]
#[test]
fn active_checkout_conflicts_with_either_registered_or_resolved_path() {
    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    let alias = fixture.home.join("work-alias");
    std::os::unix::fs::symlink(&work.path, &alias).unwrap();
    let mut active = work.config();
    active["path"] = json!(alias);
    for path in [&alias, &work.path] {
        let mut inactive = work.config();
        inactive["name"] = json!("other");
        inactive["path"] = json!(path);
        let active = std::slice::from_ref(&active);
        let inactive = std::slice::from_ref(&inactive);
        fixture.set_profile("enterprise");
        fixture.set_repositories(active, inactive);
        assert!(fixture.init_error().contains("once across profiles"));

        fixture.set_profile("experiment");
        fixture.set_repositories(inactive, active);
        assert!(fixture.init_error().contains("once across profiles"));
    }
    assert!(!fixture.state.exists());
}

#[test]
fn unicode_expansions_do_not_merge_distinct_checkout_paths() {
    let fixture = Fixture::new();
    let work = fixture.repo("strasse", "work-demo");
    let mut other = work.config();
    other["name"] = json!("personal-demo");
    other["path"] = json!(fixture.home.join("straße"));
    fixture.set_repositories(&[work.config()], std::slice::from_ref(&other));
    fixture.init();

    other["path"] = json!(fixture.home.join("STRASSE"));
    fixture.set_repositories(&[work.config()], &[other]);
    #[cfg(windows)]
    assert!(fixture.init_error().contains("once across profiles"));
    #[cfg(unix)]
    fixture.init();
}

#[test]
fn inactive_registrations_still_require_absolute_paths_and_distinct_repositories() {
    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    let mut other = work.config();
    other["name"] = json!("other");
    for path in [
        "",
        "relative/checkout",
        r"C:checkout",
        r"\checkout",
        r"\\server",
        "1:/checkout",
    ] {
        other["path"] = json!(path);
        fixture.set_repositories(&[work.config()], std::slice::from_ref(&other));
        assert!(fixture.init_error().contains("absolute path"), "{path:?}");
    }

    other["path"] = json!(work.path);
    fixture.set_repositories(&[work.config()], std::slice::from_ref(&other));
    assert!(fixture.init_error().contains("once across profiles"));

    other["path"] = json!(FOREIGN_CHECKOUT);
    other["name"] = json!("WORK-DEMO");
    fixture.set_repositories(&[work.config()], &[other]);
    assert!(fixture.init_error().contains("once across profiles"));
    assert!(!fixture.state.exists());
}

#[test]
fn paused_status_output_does_not_block_a_writer() {
    use std::io::Read;
    use std::time::Duration;

    let fixture = Fixture::new();
    fixture.init();
    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    db.busy_timeout(Duration::ZERO).unwrap();
    // Produce more than 1 MiB of summaries so the pipe fills before status exits.
    const RUNS: usize = 20_000;
    db.execute(
        "WITH RECURSIVE runs(n) AS (
             VALUES(1) UNION ALL SELECT n + 1 FROM runs WHERE n < ?1
         )
         INSERT INTO plans (run_id, revision, profile, checkout, repository, base, plan, digest)
         SELECT printf('00000000-0000-4000-8000-%012x', n), 1, 'enterprise', '', '', '', X'', ''
         FROM runs",
        [RUNS],
    )
    .unwrap();

    let mut status = fixture
        .command()
        .arg("status")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for output to start, then leave the pipe unread until the write returns.
    status
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut [0])
        .unwrap();
    let update = db.execute("UPDATE plans SET state='stopped' WHERE rowid=1", []);
    assert!(
        status.try_wait().unwrap().is_none(),
        "status already exited"
    );
    let snapshot = status.wait_with_output().unwrap();

    assert_eq!(update.unwrap(), 1);
    assert!(snapshot.status.success(), "{}", text(&snapshot.stderr));
    let summaries = String::from_utf8(snapshot.stdout).unwrap();
    assert_eq!(summaries.lines().count(), RUNS);
    assert!(summaries.lines().all(|line| line.ends_with("pending")));
}

#[test]
fn concurrent_starts_persist_distinct_run_ids() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();

    let children = ["a", "b"].map(|name| {
        let plan = fixture.home.join(format!("{name}.md"));
        fixture.write_private(&plan, format!("private concurrent plan {name}"));
        fixture
            .command()
            .arg("start")
            .arg(&repo.path)
            .arg("--plan")
            .arg(plan)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let ids = children.map(|child| {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let line = text(&output.stdout);
        let id = line.split_whitespace().next().expect("missing ID");
        let status = fixture.status(Some(id));
        assert!(status.status.success(), "{}", text(&status.stderr));
        assert!(text(&status.stdout).contains("pending"));
        uuid::Uuid::parse_str(id).unwrap()
    });
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn bitbucket_accepts_ssh_origins_only_at_the_checkout_root() {
    let fixture = Fixture::new();
    let mut repo = fixture.repo("work", "demo");
    repo.forge = "bitbucket".into();
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.git(
        &repo.path,
        &[
            "remote",
            "set-url",
            "origin",
            "git@bitbucket.org:other/demo/.git",
        ],
    );
    assert!(fixture.init_error().contains("origin differs"));
    for url in [
        "git@ssh.bitbucket.org:acme/demo.git",
        "ssh://git@bitbucket.org/acme/demo.git",
        "git@bitbucket.org:acme/demo/.git",
    ] {
        fixture.git(&repo.path, &["remote", "set-url", "origin", url]);
        fixture.init();
        assert_eq!(
            fixture.git_output(&repo.path, &["remote", "get-url", "origin"]),
            url
        );
    }
    repo.path.push("src");
    fs::create_dir(&repo.path).unwrap();
    fixture.set_repositories(&[repo.config()], &[]);
    assert!(!fixture.cli(["init"]).status.success());
}

#[test]
fn start_requires_a_registered_matching_checkout() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let unknown = fixture.repo("unknown", "other");
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "private plan");
    let result = fixture.start_file(&unknown, &plan);
    assert!(!result.status.success());

    fixture.git(
        &repo.path,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/elsewhere/demo.git",
        ],
    );
    let result = fixture.start_file(&repo, &plan);
    assert!(!result.status.success());
    assert!(fixture.status(None).status.success());
    assert!(text(&fixture.status(None).stdout).contains("No runs"));
}

#[test]
fn experiment_rejects_plans_from_git_checkouts() {
    let fixture = Fixture::new();
    let work = fixture.repo("work", "work-demo");
    let personal = fixture.repo("personal", "personal-demo");
    fixture.set_repositories(&[work.config()], &[personal.config()]);
    fixture.set_profile("experiment");
    fixture.init();

    let tracked = work.path.join("notes/plan.md");
    create_private_dirs(tracked.parent().unwrap());
    fixture.write_private(&tracked, "private work proposal");
    fixture.git(&work.path, &["add", "notes/plan.md"]);
    let untracked = personal.path.join("proposal.md");
    fixture.write_private(&untracked, "untracked proposal");
    // Linked worktrees use a .git file instead of a directory.
    let linked = fixture.home.join("linked");
    create_private_dirs(&linked);
    fixture.write_private(
        &linked.join(".git"),
        "gitdir: ../work/.git/worktrees/linked",
    );
    fixture.write_private(&linked.join("plan.md"), "linked worktree proposal");

    for path in [tracked, untracked, PathBuf::from("linked/plan.md")] {
        let output = fixture.start_file(&personal, &path);
        assert!(!output.status.success());
        let error = text(&output.stderr);
        assert!(error.contains("outside Git checkouts"), "{error}");
        assert!(!error.contains(fixture.home.to_str().unwrap()));
        assert!(!error.contains("proposal"));
        assert!(output.stdout.is_empty());
    }
    assert!(text(&fixture.status(None).stdout).contains("No runs"));
}

#[test]
fn start_rejects_linked_or_shared_plans() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let plan = fixture.home.join("proposal.md");
    fixture.write_private(&plan, "private proposal");
    let reject = |path: &Path, reason: &str| {
        let output = fixture.start_file(&repo, path);
        assert!(!output.status.success());
        assert!(text(&output.stderr).contains(reason));
    };

    let alias = repo.path.join("alias.md");
    fs::hard_link(&plan, &alias).unwrap();
    reject(&plan, "other links");
    fs::remove_file(alias).unwrap();
    #[cfg(unix)]
    {
        let link = fixture.home.join("link.md");
        std::os::unix::fs::symlink(&plan, &link).unwrap();
        reject(&link, "symbolic links");
        fs::set_permissions(&plan, fs::Permissions::from_mode(0o640)).unwrap();
        reject(&plan, "owner-only access");
    }
    assert!(text(&fixture.status(None).stdout).contains("No runs"));
}

#[test]
fn status_is_safe_and_non_tty_review_or_pending_revision_is_refused() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let private = "owner-only plan text 73c6f4";
    let id = fixture.start(&repo, private);
    let status = fixture.status(Some(&id));
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert!(text(&status.stdout).contains("pending"));
    assert!(!text(&status.stdout).contains(private));

    let mut review = fixture.command();
    review.args(["review", &id]).stdin(Stdio::piped());
    let output = review.output().expect("run non-interactive review");
    assert!(!output.status.success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));

    let revision = fixture.home.join("revision.md");
    fixture.write_private(&revision, "new private plan");
    let result = fixture.cli([
        OsStr::new("revise"),
        OsStr::new(&id),
        OsStr::new("--plan"),
        revision.as_os_str(),
    ]);
    assert!(!result.status.success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));
}

#[test]
fn init_requires_lists_for_both_profiles_before_creating_state() {
    let fixture = Fixture::new();
    let registry = fixture.config.join("repositories.yaml");
    for yaml in [
        "enterprise:\nexperiment: []",
        "enterprise: []\nexperiment: null",
        "<<: {enterprise: ~, experiment: []}",
        "enterprise: []\nexperiment: private_value",
        "enterprise: {}\nexperiment: []",
        "enterprise: []",
    ] {
        fixture.write_private(&registry, yaml);
        let output = fixture.cli(["init"]);
        assert!(!output.status.success(), "accepted {yaml:?}");
        let error = text(&output.stderr);
        assert!(error.contains("repositories.yaml"));
        assert!(!error.contains("private_value"));
        assert!(!fixture.state.exists());
    }

    fixture.write_private(&registry, "<<: {enterprise: [], experiment: []}");
    fixture.init();
}

#[test]
fn init_explains_invalid_jira_hosts_without_printing_private_values() {
    let fixture = Fixture::new();
    let settings = fixture.config.join("settings.yaml");
    for hosts in [
        "[https://private.example.invalid]",
        "private.example.invalid",
        "[{host: private.example.invalid}]",
        "null",
        "",
    ] {
        fixture.write_private(
            &settings,
            format!("profile: enterprise\njiraHosts: {hosts}\n"),
        );
        let error = fixture.init_error();
        assert!(
            error.contains("jiraHosts") && error.contains("settings.yaml"),
            "{error}"
        );
        assert!(!error.contains("private.example.invalid"));
        assert!(!fixture.state.exists());
    }
    fixture.write_private(&settings, "profile: enterprise\njiraHosts: []\n");
    fixture.init();
}

#[test]
fn init_rejects_unknown_profile_duplicate_keys_and_cross_profile_reuse() {
    let fixture = Fixture::new();
    fixture.set_profile("unknown");
    assert!(fixture.init_error().contains("settings.yaml"));
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        b"profile: enterprise\nprofile: private_value\n",
    );
    let error = fixture.init_error();
    assert!(error.contains("settings.yaml"));
    assert!(!error.contains("private_value"));
    assert!(!error.contains(fixture.home.to_str().unwrap()));
    assert!(!fixture.state.exists());

    let repo = fixture.repo("shared", "shared");
    fixture.set_profile("enterprise");
    fixture.set_repositories(&[repo.config()], &[repo.config()]);
    assert!(fixture.init_error().contains("once across profiles"));
    assert!(!fixture.state.join("enterprise/runs.sqlite3").exists());
}

#[test]
fn start_preserves_the_utf8_bom_and_windows_line_endings_in_storage_and_digest() {
    use sha2::{Digest, Sha256};

    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let original = "\u{feff}Review café\r\nCheck results\r\n";
    let id = fixture.start(&repo, original);
    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    let (plan, digest): (Vec<u8>, String) = db
        .query_row(
            "SELECT plan, digest FROM plans WHERE run_id=? AND revision=1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(plan, original.as_bytes());
    assert_eq!(digest, format!("{:x}", Sha256::digest(original.as_bytes())));
}

#[test]
fn invalid_plans_and_uninitialised_status_do_not_create_runs() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    assert!(!fixture.status(None).status.success());
    assert!(!fixture.state.exists());
    fixture.init();
    let plan = fixture.home.join("plan.md");
    let invalid = vec![
        b" \n".to_vec(),
        b"hidden\x1b[2J".to_vec(),
        b"\xff".to_vec(),
        vec![b'a'; 65537],
    ];
    for contents in invalid {
        fixture.write_private(&plan, contents);
        let result = fixture.start_file(&repo, &plan);
        assert!(!result.status.success());
    }
    assert!(text(&fixture.status(None).stdout).contains("No runs"));
}

#[test]
fn init_rejects_hard_linked_configuration_before_creating_state() {
    for name in ["settings.yaml", "repositories.yaml"] {
        let fixture = Fixture::new();
        let alias = fixture.home.join("alias.yaml");
        fs::hard_link(fixture.config.join(name), &alias).unwrap();

        let output = fixture.cli(["init"]);
        assert!(!output.status.success(), "accepted hard-linked {name}");
        assert!(text(&output.stderr).contains("Private files cannot have other links"));
        assert!(!fixture.state.exists());

        fs::remove_file(alias).unwrap();
        fixture.init();
    }
}

#[test]
fn init_and_status_reject_a_hard_linked_database() {
    let fixture = Fixture::new();
    fixture.init();
    let database = fixture.state.join("enterprise/runs.sqlite3");
    let alias = fixture.home.join("alias.sqlite3");
    let original = fs::read(&database).unwrap();
    fs::hard_link(&database, &alias).unwrap();

    for command in ["init", "status"] {
        let output = fixture.cli([command]);
        assert!(!output.status.success(), "{command} accepted a hard link");
        assert!(text(&output.stderr).contains("Private files cannot have other links"));
    }
    assert_eq!(fs::read(&alias).unwrap(), original);
    fs::remove_file(alias).unwrap();
    assert!(fixture.status(None).status.success());
}

#[cfg(unix)]
#[test]
fn init_rejects_unsafe_storage_without_touching_symlink_targets() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let config_parent = fixture.config.parent().unwrap();
    for dir in [fixture.home.as_path(), config_parent, &fixture.config] {
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }

    let status = fixture.status(None);
    assert!(!status.status.success());
    assert!(text(&status.stderr).contains("Missing private directory"));
    assert!(!fixture.state.exists());

    fs::set_permissions(config_parent, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(
        fixture
            .init_error()
            .contains("write access above private storage")
    );
    fs::set_permissions(config_parent, fs::Permissions::from_mode(0o700)).unwrap();

    create_private_dirs(fixture.state.parent().unwrap());
    symlink(&fixture.config, &fixture.state).unwrap();
    assert!(fixture.init_error().contains("symbolic links"));
    assert!(!fixture.config.join("enterprise").exists());
}

#[cfg(unix)]
struct Terminal {
    child: Child,
    master: std::fs::File,
    output: Vec<u8>,
}

#[cfg(unix)]
impl Terminal {
    fn review(fixture: &Fixture, id: &str) -> Self {
        Self::open(fixture, "review", id)
    }

    fn open(fixture: &Fixture, command_name: &str, id: &str) -> Self {
        Self::open_args(fixture, &[command_name, id])
    }

    fn open_args(fixture: &Fixture, args: &[&str]) -> Self {
        let mut terminal = Self::spawn(fixture, args);
        terminal.read_until(true);
        terminal
    }

    fn spawn(fixture: &Fixture, args: &[&str]) -> Self {
        let pty = nix::pty::openpty(None, None).expect("open pseudo-terminal");
        Self::spawn_on(fixture, args, pty)
    }

    fn spawn_on(fixture: &Fixture, args: &[&str], pty: nix::pty::OpenptyResult) -> Self {
        use std::fs::File;

        // openpty does not guarantee close-on-exec. Keep only Rust's
        // close-on-exec duplicates while parallel tests spawn other CLIs.
        let master = File::from(pty.master.try_clone().unwrap());
        let slave = File::from(pty.slave.try_clone().unwrap());
        drop(pty);
        let mut command = fixture.command();
        command
            .args(args)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        let child = command.spawn().expect("spawn interactive review");
        Self {
            child,
            master,
            output: Vec::new(),
        }
    }

    // Drain terminal output even when a completed review exits without a
    // prompt. A full pseudo-terminal buffer would block the writer.
    fn read_until(&mut self, prompt: bool) {
        self.read_until_suffix(if prompt { Some(b"stop > ") } else { None });
    }

    fn read_until_suffix(&mut self, suffix: Option<&[u8]>) {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        use std::io::Read;
        use std::os::fd::AsFd;
        use std::time::{Duration, Instant};

        // A verification gate rechecks Git registration and staged files
        // several times. Allow concurrent CLI tests to finish those reads.
        let deadline = Instant::now() + Duration::from_secs(30);
        while suffix.is_none_or(|suffix| !self.output.ends_with(suffix)) {
            let mut descriptors = [PollFd::new(self.master.as_fd(), PollFlags::POLLIN)];
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "terminal timed out: {}",
                text(&self.output)
            );
            // A parallel child can inherit the slave before we duplicate it.
            // Once our child exits, drain queued bytes without waiting for EOF.
            let exited =
                suffix.is_none() && self.child.try_wait().expect("check review exit").is_some();
            let timeout = if exited {
                PollTimeout::ZERO
            } else {
                PollTimeout::try_from(remaining.min(Duration::from_millis(50))).unwrap()
            };
            match poll(&mut descriptors, timeout) {
                Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => panic!("poll terminal: {error}"),
                Ok(0) if exited => break,
                Ok(0) => continue,
                Ok(_) => {}
            }
            let mut buffer = [0; 8192];
            let count = match self.master.read(&mut buffer) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Ok(0) if suffix.is_none() => break,
                Err(e) if suffix.is_none() && e.raw_os_error() == Some(nix::libc::EIO) => break,
                result => result.expect("read terminal"),
            };
            assert!(
                count > 0,
                "terminal closed before prompt: {}",
                text(&self.output)
            );
            self.output.extend_from_slice(&buffer[..count]);
        }
    }

    fn send(&mut self, input: &[u8]) {
        use std::io::Write;
        self.master.write_all(input).expect("write terminal input");
    }

    fn wait(&mut self) -> ExitStatus {
        use wait_timeout::ChildExt;
        self.read_until(false);
        self.child
            .wait_timeout(std::time::Duration::from_secs(30))
            .unwrap()
            .expect("review timed out")
    }
}

#[cfg(unix)]
impl Drop for Terminal {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(unix)]
#[test]
fn terminal_captures_the_decision_even_when_another_process_keeps_the_pty_open() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.start_workflow(&repo);
    let pty = nix::pty::openpty(None, None).unwrap();
    // Simulate a parallel child inheriting the slave until after review exits.
    let _inherited = pty.slave.try_clone().unwrap();
    let mut review = Terminal::spawn_on(&fixture, &["review", &id], pty);
    review.read_until(true);
    review.send(b"revise\nClarify the acceptance checks\n");
    assert!(review.wait().success());
    assert!(text(&review.output).contains("revision 1  revision_requested"));
}

#[cfg(unix)]
#[test]
fn workflow_resumes_the_latest_saved_revision_after_interruption() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start_workflow(&repo);
    let interrupted = Terminal::open(&fixture, "resume", &id);
    assert!(text(&interrupted.output).contains("private workflow proposal"));
    drop(interrupted); // Kill the CLI while it is waiting for a decision.

    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "replacement proposal");
    let mut resumed = Terminal::open(&fixture, "resume", &id);
    assert!(text(&resumed.output).contains("private workflow proposal"));
    resumed.send(b"revise\nInclude a regression test\n");
    assert!(resumed.wait().success());
    let mut waiting = Terminal::open(&fixture, "resume", &id);
    assert!(text(&waiting.output).contains("Include a regression test"));
    waiting.send(b"\n");
    assert!(waiting.wait().success());

    let revised = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(plan)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    let mut stale = Terminal::open(&fixture, "resume", &id);
    let mut approval = Terminal::open(&fixture, "resume", &id);
    assert!(text(&approval.output).contains("revision 2  pending  workflow"));
    assert!(text(&approval.output).contains("replacement proposal"));
    approval.send(b"approve\n");
    assert!(approval.wait().success());
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    fixture.init();

    let before = fixture.status(Some(&id)).stdout;
    assert!(text(&before).contains("revision 2  approved  workflow"));
    for _ in 0..2 {
        let result = fixture.cli(["resume", &id]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        let summary = text(&result.stdout);
        assert!(summary.contains("revision 2  approved  workflow"));
        assert!(summary.contains("worktree"));
        assert!(!summary.contains("proposal"));
        assert!(!summary.contains(fixture.home.to_str().unwrap()));
    }
    assert_eq!(fixture.status(Some(&id)).stdout, before);
    fixture.git(
        &repo.path,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/other.git",
        ],
    );
    assert!(!fixture.cli(["resume", &id]).status.success());
    assert_eq!(fixture.status(Some(&id)).stdout, before);
}

#[cfg(unix)]
#[test]
fn tty_review_uses_snapshot_and_rejects_stale_approval() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start(&repo, "First proposal");
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "\u{feff}Updated proposal\r\n");
    let mut old = Terminal::review(&fixture, &id);
    assert!(text(&old.output).contains("First proposal"));
    assert!(!text(&old.output).contains("Updated proposal"));

    let mut deciding = Terminal::review(&fixture, &id);
    deciding.send(b"revise\nInclude tests\n");
    assert!(deciding.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("revision_requested"));

    let inside = repo.path.join("plan.md");
    fixture.write_private(&inside, "proposal inside checkout");
    let refused = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(&inside)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains("outside Git checkouts"));
    assert!(text(&fixture.status(Some(&id)).stdout).contains("revision 1  revision_requested"));

    let revised = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(&plan)
        .stdout(closed_pipe())
        .output()
        .unwrap();
    assert!(revised.status.success(), "{}", text(&revised.stderr));
    assert!(text(&revised.stderr).contains(&id));
    assert!(text(&fixture.status(Some(&id)).stdout).contains("revision 2  pending"));
    old.send(b"approve\n");
    assert!(!old.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));

    let mut approved = Terminal::review(&fixture, &id);
    assert!(text(&approved.output).contains("Updated proposal"));
    assert!(!text(&approved.output).contains('\u{feff}'));
    approved.send(b"approve\n");
    assert!(approved.wait().success());
    fixture.init();
    let status = text(&fixture.status(None).stdout);
    assert_eq!(status.matches(&id).count(), 1);
    assert!(status.contains("approved"));
    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    let previous: (String, String) = db
        .query_row(
            "SELECT state, feedback FROM plans WHERE run_id=? AND revision=1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        previous,
        ("revision_requested".into(), "Include tests".into())
    );
}

#[cfg(unix)]
#[test]
fn tty_review_can_stop_a_requested_revision_after_the_base_changes() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start(&repo, "proposal");
    let mut request = Terminal::review(&fixture, &id);
    request.send(b"revise\nInclude tests\n");
    assert!(request.wait().success());

    let db = rusqlite::Connection::open(fixture.state.join("enterprise/runs.sqlite3")).unwrap();
    let receipt = || -> (String, String) {
        db.query_row(
            "SELECT decided_at, feedback FROM plans WHERE run_id=? AND revision=1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    let original = receipt();
    fixture.git(
        &repo.path,
        &[
            "-c",
            "user.name=Factory Test",
            "-c",
            "user.email=factory@example.invalid",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "changed base",
        ],
    );
    let replacement = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(fixture.home.join("plan.md"))
        .output()
        .unwrap();
    assert!(!replacement.status.success());
    assert!(text(&replacement.stderr).contains("base changed"));

    for (input, success) in [("\n", true), ("approve\n", false), ("revise\n", false)] {
        let mut review = Terminal::review(&fixture, &id);
        assert!(text(&review.output).contains("Include tests"));
        assert!(
            review
                .output
                .ends_with(b"keep the request open or type stop > ")
        );
        review.send(input.as_bytes());
        assert_eq!(review.wait().success(), success);
        assert!(text(&fixture.status(Some(&id)).stdout).contains("revision_requested"));
    }
    let mut stop = Terminal::review(&fixture, &id);
    stop.send(b"stop\n");
    assert!(stop.wait().success());
    fixture.init();
    assert!(text(&fixture.status(Some(&id)).stdout).contains("revision 1  stopped"));
    assert_eq!(receipt(), original);
}

#[cfg(unix)]
#[test]
fn stale_stop_cannot_close_a_replacement_revision() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start(&repo, "proposal");
    let mut request = Terminal::review(&fixture, &id);
    request.send(b"revise\nInclude tests\n");
    assert!(request.wait().success());

    let mut stale = Terminal::review(&fixture, &id);
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "Revised proposal");
    let result = fixture
        .command()
        .args(["revise", &id, "--plan"])
        .arg(&plan)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result.stderr));
    stale.send(b"stop\n");
    assert!(!stale.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("revision 2  pending"));
}

#[cfg(unix)]
#[test]
fn tty_review_rejects_a_redirected_checkout_with_the_same_origin_and_base() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start(&repo, "proposal");
    let mut review = Terminal::review(&fixture, &id);

    let moved = fixture.home.join("moved");
    fs::rename(&repo.path, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &repo.path).unwrap();
    fixture.init();
    review.send(b"approve\n");
    assert!(!review.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));
}

#[cfg(unix)]
#[test]
fn tty_review_requires_unchanged_base_and_owner_can_stop() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start(&repo, "proposal");

    let mut interrupted = Terminal::review(&fixture, &id);
    interrupted.send(b"\x04");
    assert!(!interrupted.wait().success());

    let mut switched = Terminal::review(&fixture, &id);
    fixture.set_profile("experiment");
    switched.send(b"approve\n");
    assert!(!switched.wait().success());
    fixture.set_profile("enterprise");
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));

    let mut stale = Terminal::review(&fixture, &id);
    fixture.git(
        &repo.path,
        &[
            "-c",
            "user.name=Factory Test",
            "-c",
            "user.email=factory@example.invalid",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "changed base",
        ],
    );
    stale.send(b"approve\n");
    assert!(!stale.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("pending"));

    let mut stopped = Terminal::review(&fixture, &id);
    stopped.send(b"stop\n");
    assert!(stopped.wait().success());
    assert!(text(&fixture.status(Some(&id)).stdout).contains("stopped"));
    let plan = fixture.home.join("plan.md");
    fixture.write_private(&plan, "replacement");
    assert!(
        !fixture
            .cli([
                OsStr::new("revise"),
                OsStr::new(&id),
                OsStr::new("--plan"),
                plan.as_os_str()
            ])
            .status
            .success()
    );
}
