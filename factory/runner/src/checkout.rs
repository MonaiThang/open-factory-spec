use std::env;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use url::Url;
use wait_timeout::ChildExt;

#[derive(PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub repository: String,
    pub base: String,
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    // Do not inherit a parent Git process's choice of repository or worktree.
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let mut child = command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot run Git.")?;
    // Drain the pipe during the timed wait, even for a misconfigured multi-URL origin.
    let stdout = child.stdout.take().context("Cannot capture Git output.")?;
    const MAX_OUTPUT: u64 = 65536;
    let reader = std::thread::spawn(move || std::io::read_to_string(stdout.take(MAX_OUTPUT + 1)));
    match child.wait_timeout(Duration::from_secs(15)) {
        Ok(Some(status)) => ensure!(status.success(), "Cannot verify the Git checkout."),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Git did not complete the checkout check.");
        }
    }
    let text = reader
        .join()
        .map_err(|_| anyhow::anyhow!("Cannot read Git output."))?
        .context("Git output must be UTF-8.")?;
    ensure!(
        text.len() <= MAX_OUTPUT as usize,
        "Unexpectedly large Git output."
    );
    let mut lines = text.lines();
    let first = lines.next().context("Missing Git root, origin or base.")?;
    ensure!(
        lines.next().is_none(),
        "Expected a single Git root, origin and base."
    );
    Ok(first.to_owned())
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
    let project = path.strip_suffix(".git").unwrap_or(path);
    ensure!(
        project.contains('/'),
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

    #[test]
    fn normalises_cloud_forge_urls_without_retaining_user_info() {
        for url in [
            "git@github.com:Example/Project.git",
            "ssh://git@ssh.github.com:443/example/project",
            "https://github.com/example/project/",
        ] {
            assert_eq!(origin(url).unwrap(), "github/example/project");
        }
        assert_eq!(
            origin("git@gitlab.com:eng/team/repo.git").unwrap(),
            "gitlab/eng/team/repo"
        );
        for bad in [
            "file:///tmp/example",
            "https://github.com.invalid/a/b",
            "git@example.invalid:a/b",
        ] {
            assert!(origin(bad).is_err());
        }
    }
}
