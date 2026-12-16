use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use wait_timeout::ChildExt;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
pub struct Check {
    pub kind: String,
    pub argv: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
pub struct Evidence {
    pub check: Check,
    pub exit: Option<i32>,
    pub summary: String,
}

impl Evidence {
    pub fn passed(&self) -> bool {
        self.exit == Some(0)
    }
}

fn check(kind: &str, argv: &[&str]) -> Check {
    Check {
        kind: kind.to_owned(),
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn manifest(path: &Path) -> Result<Option<Vec<u8>>> {
    if !regular_file(path) {
        return Ok(None);
    }
    let mut contents = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut contents))
        .map_err(|_| anyhow::anyhow!("Cannot read repository check configuration."))?;
    if contents.len() as u64 > MAX_MANIFEST_BYTES {
        bail!("Repository check configuration is too large.");
    }
    Ok(Some(contents))
}

/// Discover conventional checks without executing repository code.
pub fn discover(path: &Path) -> Result<Vec<Check>> {
    if !path.is_dir() {
        bail!("Check directory is not available.");
    }
    let mut checks = Vec::new();
    if regular_file(&path.join("Cargo.toml")) {
        checks.push(check("format", &["cargo", "fmt", "--all", "--", "--check"]));
        checks.push(check("build", &["cargo", "build", "--workspace"]));
        checks.push(check(
            "lint",
            &["cargo", "clippy", "--workspace", "--all-targets"],
        ));
        checks.push(check("test", &["cargo", "test", "--workspace"]));
    }
    if let Some(contents) = manifest(&path.join("package.json"))? {
        let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
        let package: serde_json::Value = serde_json::from_slice(&contents)
            .map_err(|_| anyhow::anyhow!("Cannot parse repository check configuration."))?;
        if let Some(scripts) = package
            .get("scripts")
            .and_then(|scripts| scripts.as_object())
        {
            for kind in ["build", "lint", "test"] {
                if scripts.get(kind).is_some_and(|script| script.is_string()) {
                    checks.push(check(kind, &[npm, "run", kind]));
                }
            }
        }
    }
    if regular_file(&path.join("build.gradle")) || regular_file(&path.join("build.gradle.kts")) {
        let (wrapper, installed) = if cfg!(windows) {
            (r".\gradlew.bat", "gradle.bat")
        } else {
            ("./gradlew", "gradle")
        };
        let program = if regular_file(&path.join(wrapper)) {
            wrapper
        } else {
            installed
        };
        checks.push(check("build", &[program, "assemble"]));
        checks.push(check("lint", &[program, "check"]));
        checks.push(check("test", &[program, "test"]));
    }
    if regular_file(&path.join("pom.xml")) {
        let (wrapper, installed) = if cfg!(windows) {
            (r".\mvnw.cmd", "mvn.cmd")
        } else {
            ("./mvnw", "mvn")
        };
        let program = if regular_file(&path.join(wrapper)) {
            wrapper
        } else {
            installed
        };
        checks.push(check("test", &[program, "verify"]));
    }
    for name in ["GNUmakefile", "makefile", "Makefile"] {
        if let Some(contents) = manifest(&path.join(name))? {
            let contents = String::from_utf8_lossy(&contents);
            for target in ["build", "lint", "test"] {
                let found = contents.lines().any(|line| {
                    !line.starts_with(char::is_whitespace)
                        && !line.starts_with('#')
                        && line.split_once(':').is_some_and(|(names, rest)| {
                            !rest.starts_with('=')
                                && names.split_whitespace().any(|name| name == target)
                        })
                });
                if found {
                    checks.push(check(target, &["make", target]));
                }
            }
            break;
        }
    }
    if regular_file(&path.join("pytest.ini"))
        || (regular_file(&path.join("pyproject.toml")) && path.join("tests").is_dir())
    {
        checks.push(check("test", &["python3", "-m", "pytest"]));
    }
    if regular_file(&path.join("go.mod")) {
        checks.push(check("build", &["go", "build", "./..."]));
        checks.push(check("test", &["go", "test", "./..."]));
        checks.push(check("lint", &["go", "vet", "./..."]));
    }
    Ok(checks)
}

fn evidence(check: &Check, exit: Option<i32>, summary: &str) -> Evidence {
    Evidence {
        check: check.clone(),
        exit,
        summary: summary.to_owned(),
    }
}

/// Run a previously selected check, keeping its output private.
pub fn run(path: &Path, check: &Check) -> Result<Evidence> {
    run_with_timeout(path, check, CHECK_TIMEOUT)
}

#[cfg(windows)]
fn check_job(command: &mut Command) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    // SAFETY: null arguments request an unnamed, non-inheritable job handle.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a new owned handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: limits points to a valid structure for the duration of this call.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Rust 1.100 exposes the main thread handle. Keep the command suspended
    // until it belongs to the job, before it can start any descendants.
    if rustversion::cfg!(since(1.100)) {
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
    }
    Ok(job)
}

#[cfg(windows)]
#[rustversion::since(1.100)]
fn resume_check(child: &std::process::Child) -> bool {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::ChildExt;
    use windows_sys::Win32::System::Threading::ResumeThread;

    // SAFETY: the main thread handle is borrowed from the live child.
    // Exactly one suspension must have been lifted to start the command.
    unsafe { ResumeThread(child.main_thread_handle().as_raw_handle()) == 1 }
}

#[cfg(windows)]
#[rustversion::before(1.100)]
fn resume_check(_: &std::process::Child) -> bool {
    // Older compilers start the command immediately.
    true
}

fn executable_path(root: &Path, program: &str) -> std::path::PathBuf {
    // Command::current_dir does not portably resolve relative executables.
    // Leave bare names on PATH and resolve explicit paths from the export.
    if Path::new(program).is_relative() && program.contains(std::path::is_separator) {
        root.join(program)
    } else {
        program.into()
    }
}

fn run_with_timeout(path: &Path, check: &Check, timeout: Duration) -> Result<Evidence> {
    let Some((program, args)) = check.argv.split_first() else {
        return Ok(evidence(check, None, "Check could not start."));
    };
    let root = match dunce::canonicalize(path) {
        Ok(root) => root,
        Err(_) => return Ok(evidence(check, None, "Check could not start.")),
    };
    let mut command = Command::new(executable_path(&root, program));
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::checkout::clear_git_environment(&mut command);
    command.env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    let job = match check_job(&mut command) {
        Ok(job) => job,
        Err(_) => return Ok(evidence(check, None, "Check could not start.")),
    };
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Ok(evidence(check, None, "Check could not start.")),
    };
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        // SAFETY: both handles remain valid for the duration of this call.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
        if assigned == 0 || !resume_check(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(evidence(check, None, "Check could not be contained."));
        }
    }
    let status = child.wait_timeout(timeout);
    // SAFETY: the child was started in its own process group. Stopping that
    // group does not access memory and prevents its ordinary descendants from
    // continuing after the check returns.
    #[cfg(unix)]
    unsafe {
        nix::libc::killpg(child.id() as nix::libc::pid_t, nix::libc::SIGKILL);
    }
    #[cfg(windows)]
    drop(job);
    match status {
        Ok(Some(status)) => {
            let exit = status.code();
            let summary = if status.success() {
                "Check passed."
            } else {
                "Check failed."
            };
            Ok(evidence(check, exit, summary))
        }
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            Ok(evidence(check, None, "Check timed out."))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Ok(evidence(check, None, "Check could not complete."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    #[test]
    fn discovers_conventional_checks_in_a_stable_order() {
        let root = tempfile::tempdir().unwrap();
        for (name, contents) in [
            ("Cargo.toml", ""),
            (
                "package.json",
                r#"{"scripts":{"test":"secret command", "lint":"another", "build":"build"}}"#,
            ),
            ("build.gradle", ""),
            ("gradlew", ""),
            ("gradlew.bat", ""),
            ("pom.xml", ""),
            ("mvnw", ""),
            ("mvnw.cmd", ""),
            (
                "Makefile",
                "# test: ignored\n\tbuild: ignored\nbuild lint: dependency\ntest: dependency\n",
            ),
            ("pytest.ini", ""),
            ("go.mod", ""),
        ] {
            fs::write(root.path().join(name), contents).unwrap();
        }
        let (npm, gradle, maven) = if cfg!(windows) {
            ("npm.cmd", r".\gradlew.bat", r".\mvnw.cmd")
        } else {
            ("npm", "./gradlew", "./mvnw")
        };
        assert_eq!(
            discover(root.path()).unwrap(),
            vec![
                check("format", &["cargo", "fmt", "--all", "--", "--check"]),
                check("build", &["cargo", "build", "--workspace"]),
                check("lint", &["cargo", "clippy", "--workspace", "--all-targets"]),
                check("test", &["cargo", "test", "--workspace"]),
                check("build", &[npm, "run", "build"]),
                check("lint", &[npm, "run", "lint"]),
                check("test", &[npm, "run", "test"]),
                check("build", &[gradle, "assemble"]),
                check("lint", &[gradle, "check"]),
                check("test", &[gradle, "test"]),
                check("test", &[maven, "verify"]),
                check("build", &["make", "build"]),
                check("lint", &["make", "lint"]),
                check("test", &["make", "test"]),
                check("test", &["python3", "-m", "pytest"]),
                check("build", &["go", "build", "./..."]),
                check("test", &["go", "test", "./..."]),
                check("lint", &["go", "vet", "./..."]),
            ]
        );
    }

    #[test]
    fn does_not_invent_npm_or_make_targets() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("package.json"),
            r#"{"scripts":{"other":"test", "test":false}}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("Makefile"),
            "# test: comment\n\ttest: recipe\ntest := variable\n",
        )
        .unwrap();
        assert!(discover(root.path()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn execution_reports_status_without_output_or_arguments() {
        let root = tempfile::tempdir().unwrap();
        let pass = check(
            "test",
            &["/bin/sh", "-c", "printf '\\033[31msecret\\n'; exit 0"],
        );
        let result = run(root.path(), &pass).unwrap();
        assert!(result.passed());
        assert_eq!(result.summary, "Check passed.");
        let fail = check("test", &["/bin/sh", "-c", "printf secret >&2; exit 7"]);
        let result = run(root.path(), &fail).unwrap();
        assert!(!result.passed());
        assert_eq!(result.exit, Some(7));
        assert_eq!(result.summary, "Check failed.");
        let missing = check("test", &["/no/such/private/program"]);
        let result = run(root.path(), &missing).unwrap();
        assert!(!result.passed());
        assert_eq!(result.summary, "Check could not start.");
    }

    #[cfg(unix)]
    #[test]
    fn resolves_wrapper_inside_check_directory() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let wrapper = root.path().join("gradlew");
        fs::write(&wrapper, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            run(root.path(), &check("build", &["./gradlew", "assemble"]))
                .unwrap()
                .passed()
        );
    }

    #[test]
    fn resolves_explicit_program_paths_before_changing_the_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(executable_path(root, "cargo"), Path::new("cargo"));
        let absolute = root.join("external").join("test");
        assert_eq!(executable_path(root, absolute.to_str().unwrap()), absolute);
        assert_eq!(
            executable_path(root, "scripts/check"),
            root.join("scripts/check")
        );
        #[cfg(windows)]
        for relative in [r".\gradlew.bat", r"scripts\check.exe"] {
            assert_eq!(executable_path(root, relative), root.join(relative));
        }
    }

    #[cfg(windows)]
    #[test]
    fn runs_windows_wrapper_from_the_export() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("build.gradle"), "").unwrap();
        fs::write(dir.path().join("gradlew"), "#!/bin/sh\nexit 1\n").unwrap();
        fs::write(dir.path().join("gradlew.bat"), "@exit /b 0\r\n").unwrap();
        let checks = discover(dir.path()).unwrap();
        assert_eq!(checks[2], check("test", &[r".\gradlew.bat", "test"]));
        let result = run(dir.path(), &checks[2]).unwrap();
        assert!(result.passed(), "{result:?}");
    }

    #[cfg(unix)]
    #[test]
    fn removes_inherited_git_environment() {
        const MARKER: &str = "FACTORY_TEST_CHECK_GIT_ENV";
        if env::var_os(MARKER).is_some() {
            let root = tempfile::tempdir().unwrap();
            let check = check(
                "test",
                &[
                    "/bin/sh",
                    "-c",
                    "test -z \"${GIT_DIR+x}\" && test -z \"${GIT_CONFIG_COUNT+x}\" && test \"$GIT_TERMINAL_PROMPT\" = 0",
                ],
            );
            assert!(run(root.path(), &check).unwrap().passed());
        } else {
            let module = module_path!().split_once("::").unwrap().1;
            let name = format!("{module}::removes_inherited_git_environment");
            let result = Command::new(env::current_exe().unwrap())
                .args(["--exact", &name])
                .env(MARKER, "1")
                .env("GIT_DIR", "private")
                .env("GIT_CONFIG_COUNT", "1")
                .status()
                .unwrap();
            assert!(result.success());
        }
    }

    #[cfg(unix)]
    #[test]
    fn times_out_without_exposing_process_output() {
        let root = tempfile::tempdir().unwrap();
        let check = check("test", &["/bin/sh", "-c", "printf private; sleep 10"]);
        let result = run_with_timeout(root.path(), &check, Duration::from_millis(100)).unwrap();
        assert!(!result.passed());
        assert_eq!(result.exit, None);
        assert_eq!(result.summary, "Check timed out.");
    }

    #[cfg(windows)]
    #[rustversion::since(1.100)]
    #[test]
    fn windows_check_waits_for_job_assignment() {
        let mut command = Command::new(env::current_exe().unwrap());
        command.arg("--list").stdout(Stdio::null());
        let _job = check_job(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        // Deliberately delay assignment. An unsuspended test binary can
        // finish in this gap, leaving the runner unable to assign it.
        let early_exit = child.wait_timeout(Duration::from_secs(1));
        let _ = child.kill();
        child.wait().unwrap();
        assert!(early_exit.unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_check_descendants_stop_after_success_or_timeout() {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        let module = module_path!().split_once("::").unwrap().1;
        for timeout in [false, true] {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join("check-child-fixture"), "").unwrap();
            let parent = if timeout {
                "windows_test_timeout_parent"
            } else {
                "windows_test_success_parent"
            };
            let check = Check {
                kind: "test".into(),
                argv: vec![
                    env::current_exe().unwrap().to_str().unwrap().into(),
                    "--exact".into(),
                    format!("{module}::{parent}"),
                    "--ignored".into(),
                ],
            };
            let result = run_with_timeout(root.path(), &check, Duration::from_secs(10)).unwrap();
            assert_eq!(result.passed(), !timeout);
            if timeout {
                assert_eq!(result.summary, "Check timed out.");
            }
            let pid: u32 = fs::read_to_string(root.path().join("child-pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            // SAFETY: OpenProcess returns a process handle that is closed below.
            unsafe {
                let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
                if handle.is_null() {
                    assert_eq!(
                        std::io::Error::last_os_error().raw_os_error(),
                        Some(ERROR_INVALID_PARAMETER as i32)
                    );
                } else {
                    let state = WaitForSingleObject(handle, 5000);
                    CloseHandle(handle);
                    assert_eq!(state, WAIT_OBJECT_0, "check descendant still running");
                }
            }
        }
    }

    #[cfg(windows)]
    fn windows_start_descendant() {
        if !Path::new("check-child-fixture").is_file() {
            return;
        }
        let module = module_path!().split_once("::").unwrap().1;
        let mut child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{module}::windows_test_descendant"),
                "--ignored",
            ])
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            assert!(child.try_wait().unwrap().is_none());
            if Path::new("child-pid").is_file() {
                // Leave the descendant running so the outer test observes job cleanup.
                return;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn windows_test_success_parent() {
        windows_start_descendant();
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn windows_test_timeout_parent() {
        if Path::new("check-child-fixture").is_file() {
            windows_start_descendant();
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn windows_test_descendant() {
        if Path::new("check-child-fixture").is_file() {
            fs::write("child-pid.tmp", std::process::id().to_string()).unwrap();
            fs::rename("child-pid.tmp", "child-pid").unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
    }
}
