pub mod patch;

use std::collections::BTreeSet;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use url::Url;
use wait_timeout::ChildExt;

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub repository: String,
    pub base: String,
}

// A parent Git process must not redirect any worker, check or Git command.
// Environment variable names are case-insensitive on Windows.
pub fn clear_git_environment(command: &mut Command) {
    for (key, _) in env::vars_os() {
        if key
            .as_encoded_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
        {
            command.env_remove(key);
        }
    }
}

fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    clear_git_environment(&mut command);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "submodule.recurse=false",
        ])
        .arg("-C")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

fn wait_for_git(child: &mut Child, timeout: Duration) -> Result<ExitStatus> {
    match child.wait_timeout(timeout) {
        Ok(Some(status)) => Ok(status),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Git did not complete the checkout check.");
        }
    }
}

fn run_git_with_reader<T: Send + 'static>(
    command: &mut Command,
    timeout: Duration,
    read: impl FnOnce(ChildStdout) -> Result<T> + Send + 'static,
) -> Result<T> {
    let mut child = command.spawn().context("Cannot run Git.")?;
    // Drain the pipe during the timed wait, including for large listings.
    let stdout = child.stdout.take().context("Cannot capture Git output.")?;
    let reader = std::thread::spawn(move || read(stdout));
    ensure!(
        wait_for_git(&mut child, timeout)?.success(),
        "Cannot verify the Git checkout."
    );
    reader
        .join()
        .map_err(|_| anyhow::anyhow!("Cannot read Git output."))?
}

fn run_git(command: &mut Command, timeout: Duration) -> Result<String> {
    run_git_with_limit(command, timeout, 65536)
}

fn run_git_with_limit(command: &mut Command, timeout: Duration, limit: u64) -> Result<String> {
    run_git_with_reader(command, timeout, move |stdout| {
        let text =
            std::io::read_to_string(stdout.take(limit + 1)).context("Git output must be UTF-8.")?;
        ensure!(
            text.len() <= limit as usize,
            "Unexpectedly large Git output."
        );
        Ok(text)
    })
}

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    let text = run_git(git_command(root).args(args), Duration::from_secs(15))?;
    let mut lines = text.lines();
    let first = lines.next().context("Missing Git root, origin or base.")?;
    ensure!(
        lines.next().is_none(),
        "Expected a single Git root, origin and base."
    );
    Ok(first.to_owned())
}

// Both the index and configuration listings can exceed the limit for short
// Git responses. Reuse one buffer and drain the pipe even after a bad record.
fn read_git_records(
    mut output: impl BufRead,
    mut visit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut entry = Vec::new();
    let mut result = Ok(());
    while output
        .read_until(0, &mut entry)
        .context("Cannot read the Git listing.")?
        != 0
    {
        if result.is_ok() {
            let record = entry
                .strip_suffix(b"\0")
                .context("Incomplete Git listing.")?;
            result = visit(record);
        }
        entry.clear();
    }
    result
}

fn filter_overrides(names: impl BufRead) -> Result<BTreeSet<String>> {
    let mut overrides = BTreeSet::new();
    read_git_records(names, |name| {
        if !name.starts_with(b"filter.") {
            return Ok(());
        }
        let key = std::str::from_utf8(name).context("Git filter names must be UTF-8.")?;
        let value = match key.rsplit('.').next() {
            Some("process" | "smudge" | "clean") => "",
            Some("required") => "false",
            _ => return Ok(()),
        };
        overrides.insert(format!("{key}={value}"));
        Ok(())
    })?;
    Ok(overrides)
}

// Checkout and status can invoke external content filters. Override only
// the configured driver keys for this command, leaving Git settings intact.
fn worktree_overrides(root: &Path) -> Result<BTreeSet<String>> {
    run_git_with_reader(
        git_command(root).args(["config", "--null", "--name-only", "--list"]),
        Duration::from_secs(15),
        |stdout| filter_overrides(BufReader::new(stdout)),
    )
}

fn command_with_overrides(root: &Path, overrides: &BTreeSet<String>) -> Command {
    let mut command = git_command(root);
    for setting in overrides {
        command.arg("-c").arg(setting);
    }
    command
}

fn worktree_command(root: &Path) -> Result<Command> {
    Ok(command_with_overrides(root, &worktree_overrides(root)?))
}

pub fn create_commit(path: &Path, tree: &str, base: &str, title: &str) -> Result<String> {
    use std::io::Seek;
    let mut input = tempfile::tempfile()?;
    writeln!(input, "{title}")?;
    input.rewind()?;
    let oid = run_git(
        worktree_command(path)?
            .args([
                "-c",
                "i18n.commitEncoding=UTF-8",
                "commit-tree",
                tree,
                "-p",
                base,
                "-F",
                "-",
            ])
            .stdin(input),
        Duration::from_secs(60),
    )
    .context("Cannot create the approved local commit. Check the Git identity.")?;
    let oid = oid.trim_end();
    ensure!(
        oid.len() == base.len() && oid.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid commit identifier."
    );
    Ok(oid.to_owned())
}

pub fn branch_available(path: &Path, branch: &str) -> Result<bool> {
    // An existing parent ref such as refs/heads/issue also prevents
    // creating refs/heads/issue/example, even when packed.
    for (end, _) in branch.match_indices('/') {
        let parent = format!("refs/heads/{}", &branch[..end]);
        let mut child = git_command(path)
            .args(["show-ref", "--verify", "--quiet", &parent])
            .spawn()?;
        match wait_for_git(&mut child, Duration::from_secs(15))?.code() {
            Some(0) => return Ok(false),
            Some(1) => {}
            _ => bail!("Cannot verify parent branch names."),
        }
    }
    let refs = run_git(
        git_command(path).args([
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/heads/{branch}"),
        ]),
        Duration::from_secs(15),
    )?;
    Ok(refs.is_empty())
}

pub fn create_branch(path: &Path, branch: &str, oid: &str) -> Result<()> {
    run_git(
        worktree_command(path)?.args(["branch", "--no-track", "--", branch, oid]),
        Duration::from_secs(15),
    )
    .context("Cannot create the local branch. Inspect its name and handoff before continuing.")?;
    Ok(())
}

pub fn add_worktree(target: &Target, path: &Path, lock: &std::fs::File) -> Result<()> {
    let destination = path.to_str().context("Worktree path must be UTF-8.")?;
    // Pass the locked file as empty stdin so Git retains a handle if the
    // parent process is interrupted during checkout.
    let input = lock
        .try_clone()
        .context("Cannot retain the worktree lock.")?;
    run_git(
        worktree_command(Path::new(&target.path))?
            // Recovery recognises Git's initialisation lock by its reason.
            .env("LC_ALL", "C")
            .stdin(input)
            // Populate the linked checkout even when the source uses sparse rules.
            .args([
                "-c",
                "core.sparseCheckout=false",
                "worktree",
                "add",
                "--quiet",
                "--detach",
                "--",
                destination,
                &target.base,
            ]),
        Duration::from_secs(300),
    )
    .context("Git could not prepare the worktree. Inspect the run directory before continuing.")?;
    Ok(())
}

// Git status can ignore everything inside an uninitialised submodule.
// Inspect the directory without following links or opening a nested repository.
fn submodule_is_empty(root: &Path, name: &[u8]) -> Result<bool> {
    #[cfg(unix)]
    let relative = Path::new(std::ffi::OsStr::from_bytes(name));
    #[cfg(windows)]
    let relative = Path::new(std::str::from_utf8(name).context("Invalid submodule path.")?);

    let mut path = root.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            bail!("Invalid submodule path.");
        };
        path.push(part);
        let info = path
            .symlink_metadata()
            .context("Cannot inspect a submodule directory.")?;
        if !info.is_dir() {
            return Ok(false);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Ok(false);
            }
        }
    }
    let mut contents = path
        .read_dir()
        .context("Cannot inspect a submodule directory.")?;
    Ok(contents.next().is_none())
}

fn check_index_entry<'a>(root: &Path, entry: &'a [u8]) -> Result<&'a [u8]> {
    // Disabling core.ignoreStat does not clear existing index flags.
    let record = entry
        .strip_prefix(b"H ")
        .filter(|record| !record.is_empty())
        .context(
            "Git may hide local changes. Inspect the worktree index for assume-unchanged or skip-worktree entries.",
        )?;
    // With --stage, only the first tab separates the header from the raw path.
    if let Some(gitlink) = record.strip_prefix(b"160000 ") {
        let name = gitlink
            .splitn(2, |&byte| byte == b'\t')
            .nth(1)
            .filter(|name| !name.is_empty())
            .context("Missing submodule path in the worktree index.")?;
        ensure!(
            submodule_is_empty(root, name)?,
            "The worktree has local changes. Inspect submodule directories before continuing."
        );
    }
    Ok(record)
}

fn copy_index_entries(root: &Path, entries: impl BufRead, output: &mut impl Write) -> Result<()> {
    read_git_records(entries, |entry| {
        output.write_all(check_index_entry(root, entry)?)?;
        output.write_all(b"\0")?;
        Ok(())
    })
}

fn status_command(path: &Path, overrides: &BTreeSet<String>) -> Command {
    let mut command = command_with_overrides(path, overrides);
    #[cfg(unix)]
    command.args(["-c", "core.fileMode=true"]);
    command.args([
        "-c",
        "core.trustctime=true",
        "-c",
        "core.checkStat=default",
        "-c",
        "core.untrackedCache=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--ignore-submodules=none",
        "--untracked-files=normal",
        "--ignored",
    ]);
    command
}

#[derive(Clone, Copy)]
enum AllowedStatus {
    Clean,
    Staged,
}

fn validate_status(status: &str, allowed: AllowedStatus) -> Result<()> {
    match allowed {
        AllowedStatus::Clean => ensure!(
            status.is_empty(),
            "The worktree has local changes. Inspect it before continuing."
        ),
        AllowedStatus::Staged => ensure!(
            status
                .split_terminator('\0')
                .all(|entry| matches!(entry.as_bytes(), [b'A' | b'D' | b'M', b' ', ..])),
            "The worktree has unstaged, untracked, ignored or unsupported changes."
        ),
    }
    Ok(())
}

// The verified run directory is private even when the system temporary
// directory is shared. Git can write tracked names and patch objects here.
fn worktree_scratch(path: &Path) -> Result<tempfile::TempDir> {
    let run = path.parent().context("Missing worktree parent.")?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder
        .prefix(".git-check-")
        .tempdir_in(run)
        .context("Cannot prepare private Git storage.")
}

fn check_worktree_status(path: &Path, allowed: AllowedStatus) -> Result<()> {
    use std::io::{BufWriter, Seek};

    let overrides = worktree_overrides(path)?;
    let timeout = Duration::from_secs(60);
    let original = run_git(&mut status_command(path, &overrides), timeout)?;
    // The original index can contain intent-to-add or conflict entries that a
    // reconstructed index would not preserve.
    validate_status(&original, allowed)?;

    // Git's cached size and timestamps can miss a same-size edit within
    // one second. Rebuild just the modes, object IDs and raw paths so Git
    // checks file contents without refreshing the owner's index.
    let scratch = worktree_scratch(path)?;
    let output = tempfile::tempfile_in(scratch.path())?;
    let root = path.to_owned();
    let mut entries = run_git_with_reader(
        git_command(path).args(["ls-files", "--cached", "--stage", "-v", "-z"]),
        timeout,
        move |stdout| {
            let mut writer = BufWriter::new(output);
            copy_index_entries(&root, BufReader::new(stdout), &mut writer)?;
            Ok(writer.into_inner()?)
        },
    )?;
    entries.rewind()?;
    let fresh = scratch.path().join("index");
    run_git(
        command_with_overrides(path, &overrides)
            .env("GIT_INDEX_FILE", &fresh)
            .args([
                "-c",
                "core.splitIndex=false",
                "-c",
                "core.sparseCheckout=false",
                "update-index",
                "-z",
                "--index-info",
            ])
            .stdin(entries),
        timeout,
    )?;
    let mut status = status_command(path, &overrides);
    status.env("GIT_INDEX_FILE", fresh);
    let fresh_status = run_git(&mut status, timeout)?;
    validate_status(&fresh_status, allowed)
}

pub fn check_clean(path: &Path) -> Result<()> {
    check_worktree_status(path, AllowedStatus::Clean)
}

// Only the built-in simulator supplies this small patch. The check reads
// both the index and the working tree without applying the proposed change.
pub fn check_patch(path: &Path, patch: &str) -> Result<i32> {
    let mut child = worktree_command(path)?
        .args(["apply", "--check", "--index", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("Cannot start the Git patch check.")?;
    let sent = child.stdin.take().unwrap().write_all(patch.as_bytes());
    let status = wait_for_git(&mut child, Duration::from_secs(15))?;
    sent.context("Cannot send the simulated patch to Git.")?;
    match status.code() {
        Some(code @ (0 | 1)) => Ok(code),
        _ => bail!("Git could not complete the simulated patch check."),
    }
}

fn origin(remote: &str) -> Result<String> {
    let parsed = if remote.contains("://") {
        Url::parse(remote)
    } else {
        // Git also accepts the scp-style [user@]host:owner/repository.git.
        let (host, project) = remote.split_once(':').context("Unsupported Git origin.")?;
        ensure!(!host.contains('/'), "Unsupported Git origin.");
        Url::parse(&format!("ssh://{host}/{project}"))
    }
    .context("Invalid Git origin.")?;
    ensure!(
        matches!(parsed.scheme(), "ssh" | "https")
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "Use an SSH or HTTPS Git origin."
    );
    let host = parsed
        .host_str()
        .context("Missing origin host.")?
        .to_ascii_lowercase();
    let forge = match host.as_str() {
        "github.com" | "ssh.github.com" => "github",
        "bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org" => "bitbucket",
        "gitlab.com" => "gitlab",
        _ => bail!("Unrecognised Git host."),
    };
    let path = parsed.path().trim_matches('/');
    // Both repo.git and repo/.git refer to the registered repository.
    let project = path
        .strip_suffix("/.git")
        .or_else(|| path.strip_suffix(".git"))
        .unwrap_or(path);
    ensure!(
        project.contains('/') && project.split('/').all(|part| !part.is_empty()),
        "Missing owner or repository in origin."
    );
    Ok(format!("{forge}/{project}").to_lowercase())
}

pub fn inspect(path: &Path, registered: &str) -> Result<Target> {
    let root = git(path, &["rev-parse", "--show-toplevel"])?;
    ensure!(
        dunce::canonicalize(root).context("Cannot resolve Git root.")? == path,
        "Register the checkout root."
    );
    let repository = origin(&git(path, &["remote", "get-url", "--all", "origin"])?)?;
    ensure!(
        repository == registered,
        "The origin differs from the private registration."
    );
    let base = git(path, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    ensure!(
        matches!(base.len(), 40 | 64) && base.bytes().all(|b| b.is_ascii_hexdigit()),
        "Expected a Git commit ID."
    );
    Ok(Target {
        path: path
            .to_str()
            .context("Checkout path must be UTF-8.")?
            .to_owned(),
        repository,
        base,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_index(root: &Path, entries: impl BufRead) -> Result<()> {
        copy_index_entries(root, entries, &mut std::io::sink())
    }

    #[test]
    fn only_content_filter_settings_are_overridden_once_per_key() {
        let mut names = b"branch.release-\xff.merge\0".repeat(4096);
        assert!(filter_overrides(names.as_slice()).unwrap().is_empty());
        names.extend_from_slice(
            b"filter.Demo.v2.clean\0filter.Demo.v2.clean\0filter.Demo.v2.required\0\
              filter.Demo.v2.process\0filter.Demo.v2.smudge\0filter.Demo.v2.other\0",
        );
        assert_eq!(
            filter_overrides(names.as_slice()).unwrap(),
            BTreeSet::from([
                "filter.Demo.v2.clean=".to_owned(),
                "filter.Demo.v2.process=".to_owned(),
                "filter.Demo.v2.required=false".to_owned(),
                "filter.Demo.v2.smudge=".to_owned(),
            ])
        );
        assert!(filter_overrides(b"filter.\xff.clean\0".as_slice()).is_err());
        assert!(filter_overrides(b"filter.demo.smudge".as_slice()).is_err());
    }

    #[test]
    fn checks_the_entire_index_listing_as_raw_nul_terminated_records() {
        let root = Path::new(".");
        let mut listing = b"H 100644 abc1234 0\tfile\nS name\xff\0".repeat(8192);
        let mut copied = Vec::new();
        copy_index_entries(root, listing.as_slice(), &mut copied).unwrap();
        assert_eq!(copied, b"100644 abc1234 0\tfile\nS name\xff\0".repeat(8192));
        let end = listing.len();
        for record in [
            b"h 100644 abc1234 0\tfile\0".as_slice(),
            b"S 100644 abc1234 0\tfile\0",
            b"s 100644 abc1234 0\tfile\0",
            b"H 160000 abc1234 0\0",
            b"H 160000 abc1234 0\t\0",
            b"H \0",
            b"H truncated",
        ] {
            listing.truncate(end);
            listing.extend_from_slice(record);
            assert!(check_index(root, listing.as_slice()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn submodule_paths_preserve_tabs_and_newlines_and_reject_redirected_directories() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let module = root.join("vendor/with\ttab\nand newline");
        std::fs::create_dir_all(&module).unwrap();
        let entry = b"H 160000 abc1234 0\tvendor/with\ttab\nand newline\0";
        check_index(root, entry.as_slice()).unwrap();
        symlink(&module, root.join("alias")).unwrap();
        assert!(check_index(root, b"H 160000 abc1234 0\talias\0".as_slice()).is_err());
        symlink(root.join("vendor"), root.join("linked")).unwrap();
        let indirect = b"H 160000 abc1234 0\tlinked/with\ttab\nand newline\0";
        assert!(check_index(root, indirect.as_slice()).is_err());
    }

    #[test]
    fn normalises_cloud_forge_urls_without_retaining_user_info() {
        for url in [
            "git@github.com:Example/Project.git",
            "ssh://git@ssh.github.com:443/example/project",
            "https://github.com/example/project/",
            "https://github.com/example/project/.git/",
        ] {
            assert_eq!(origin(url).unwrap(), "github/example/project");
        }
        assert_eq!(
            origin("git@gitlab.com:eng/team/repo.git").unwrap(),
            "gitlab/eng/team/repo"
        );
        assert_eq!(
            origin("git@gitlab.com:eng/team/repo/.git").unwrap(),
            "gitlab/eng/team/repo"
        );
        for bad in [
            "file:///tmp/example",
            "https://github.com.invalid/a/b",
            "git@example.invalid:a/b",
            "git@bitbucket.org:acme/.git",
            "git@bitbucket.org:acme//.git",
        ] {
            assert!(origin(bad).is_err());
        }
    }
}
