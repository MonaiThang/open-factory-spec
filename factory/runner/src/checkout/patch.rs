use std::collections::BTreeSet;
use std::fs;
use std::io::{Seek, Write};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use unicode_general_category::{GeneralCategory, get_general_category};

#[cfg(test)]
use super::git_command;
use super::{
    AllowedStatus, check_worktree_status, git, run_git, run_git_with_limit, worktree_command,
};

const MAX_PATCH: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

fn visible(character: char) -> bool {
    use GeneralCategory::*;
    character == ' '
        || !matches!(
            get_general_category(character),
            Control
                | Format
                | Surrogate
                | PrivateUse
                | Unassigned
                | LineSeparator
                | ParagraphSeparator
                | SpaceSeparator
        )
}

fn validate_text(patch: &str) -> Result<()> {
    ensure!(patch.len() <= MAX_PATCH, "The patch exceeds 64 KiB.");
    for line in patch.lines() {
        ensure!(
            line.chars()
                .all(|character| character == '\t' || visible(character)),
            "The patch contains control or invisible characters."
        );
        ensure!(
            line != "GIT binary patch" && !line.starts_with("Binary files "),
            "The patch contains a binary change."
        );
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty() && path.chars().all(visible),
        "The patch contains an invalid path."
    );
    Ok(())
}

fn regular(mode: &str) -> bool {
    matches!(mode, "100644" | "100755")
}

// Request raw modes and the diff in a single Git invocation, with a NUL
// between the raw records and the exact unified diff.
fn staged(command: &mut Command, base: &str) -> Result<(BTreeSet<String>, String)> {
    // The raw file records precede the bounded patch and can exceed its size
    // when many small files change. Keep that metadata bounded separately.
    let result = run_git_with_limit(
        command.env("LC_ALL", "C").args([
            "diff",
            "--cached",
            "--patch-with-raw",
            "--full-index",
            "-z",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--ignore-submodules=none",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
            "--inter-hunk-context=0",
            "--diff-algorithm=myers",
            "--indent-heuristic",
            base,
            "--",
        ]),
        TIMEOUT,
        (MAX_PATCH * 4) as u64,
    )?;
    let mut files = BTreeSet::new();
    if result.is_empty() {
        return Ok((files, result));
    }
    let (raw, patch) = result
        .split_once("\0\0")
        .context("Incomplete staged diff.")?;
    let mut records = raw.split('\0');
    while let Some(header) = records.next() {
        let (old, rest) = header
            .strip_prefix(':')
            .and_then(|header| header.split_once(' '))
            .context("Missing Git file modes.")?;
        let (new, _) = rest.split_once(' ').context("Missing Git file mode.")?;
        ensure!(
            match (old, new) {
                ("000000", mode) | (mode, "000000") => regular(mode),
                _ => old == new && regular(old),
            },
            "The patch changes a symlink, submodule or file mode."
        );
        let file = records.next().context("Missing staged path.")?;
        validate_path(file)?;
        ensure!(files.insert(file.to_owned()), "Duplicate staged path.");
    }
    validate_text(patch)?;
    Ok((files, patch.to_owned()))
}

pub fn snapshot(path: &Path) -> Result<String> {
    check_worktree_status(path, AllowedStatus::Staged)?;
    let (_, patch) = staged(&mut worktree_command(path)?, "HEAD")?;
    Ok(patch)
}

pub struct ApprovedTree {
    directory: tempfile::TempDir,
    tree: String,
}

impl ApprovedTree {
    pub fn capture(path: &Path, state: &Path, base: &str, expected_patch: &str) -> Result<Self> {
        let tree = run_git(worktree_command(path)?.arg("write-tree"), TIMEOUT)?;
        let tree = tree.trim_end();
        ensure!(
            tree.len() == base.len() && tree.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid staged tree identifier."
        );
        let snapshot = Self {
            directory: tempfile::tempdir_in(state)
                .context("Cannot prepare the private staged index.")?,
            tree: tree.to_owned(),
        };
        // Build a new index from the immutable tree instead of reopening the
        // linked index after validation. The empty worktree also keeps Git
        // from consulting live .gitattributes when exporting the snapshot.
        run_git(
            snapshot.command(path)?.args(["read-tree", snapshot.id()]),
            TIMEOUT,
        )
        .context("Cannot capture the staged tree.")?;
        let (_, actual) = staged(&mut snapshot.command(path)?, base)?;
        ensure!(
            actual == expected_patch,
            "The captured tree differs from the saved patch."
        );
        Ok(snapshot)
    }

    pub fn id(&self) -> &str {
        &self.tree
    }

    fn command(&self, path: &Path) -> Result<Command> {
        let mut command = worktree_command(path)?;
        let directory = self.directory.path();
        command
            .env("GIT_INDEX_FILE", directory.join("index"))
            .env("GIT_WORK_TREE", directory)
            .args([
                "-c",
                "core.splitIndex=false",
                "-c",
                "core.sparseCheckout=false",
            ]);
        Ok(command)
    }

    pub fn export(&self, path: &Path, destination: &Path) -> Result<()> {
        let prefix = destination.to_str().context("Check path must be UTF-8.")?;
        run_git(
            self.command(path)?
                .args(["checkout-index", "--all", &format!("--prefix={prefix}/")]),
            Duration::from_secs(300),
        )
        .context("Cannot export the staged files for verification.")?;
        Ok(())
    }
}

fn git_apply(command: &mut Command, args: &[&str], patch: &str) -> Result<String> {
    // Let Git read from a bounded file so the timed wait also covers a child
    // that stops reading its input.
    let mut input = tempfile::tempfile().context("Cannot open the patch input.")?;
    input.write_all(patch.as_bytes())?;
    input.rewind()?;
    run_git(
        command
            .args([
                "-c",
                "core.protectHFS=true",
                "-c",
                "core.protectNTFS=true",
                "-c",
                "apply.ignoreWhitespace=no",
                "apply",
                "--whitespace=nowarn",
            ])
            .args(args)
            .arg("-")
            .stdin(input),
        TIMEOUT,
    )
}

fn proposed_files(stats: &str) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    for record in stats.split_terminator('\0') {
        let mut fields = record.splitn(3, '\t');
        ensure!(
            fields
                .by_ref()
                .take(2)
                .all(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit())),
            "The patch must contain only text changes."
        );
        let file = fields.next().context("Missing proposed path.")?;
        validate_path(file)?;
        ensure!(files.insert(file.to_owned()), "Duplicate proposed path.");
    }
    ensure!(!files.is_empty(), "The patch has no file changes.");
    Ok(files)
}

pub struct Preview<'a> {
    path: &'a Path,
    patch: &'a str,
    expected: String,
}

pub fn preview<'a>(path: &'a Path, patch: &'a str) -> Result<Preview<'a>> {
    validate_text(patch)?;
    ensure!(
        patch.starts_with("diff --git ") && patch.ends_with('\n'),
        "Expected a unified Git diff."
    );
    snapshot(path)?;
    git_apply(&mut worktree_command(path)?, &["--check", "--index"], patch)
        .context("The patch does not apply to the linked worktree.")?;

    // Validate the incremental and cumulative results with Git's parser in
    // a disposable index and object directory before changing the worktree.
    let preview = tempfile::tempdir().context("Cannot prepare the patch preview.")?;
    let index = preview.path().join("index");
    let objects = preview.path().join("objects");
    let worktree = preview.path().join("worktree");
    fs::copy(
        git(
            path,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?,
        &index,
    )
    .context("Cannot copy the worktree index for the patch preview.")?;
    fs::create_dir_all(objects.join("info"))?;
    // Let Git read attributes from the preview index instead of the current
    // checkout, which may have older versions of the attribute files.
    fs::create_dir(&worktree)?;
    let original_objects = git(
        path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    )?;
    fs::write(
        objects.join("info/alternates"),
        format!("{original_objects}\n"),
    )?;
    let preview_git = || -> Result<Command> {
        let mut command = worktree_command(path)?;
        command
            .env("GIT_INDEX_FILE", &index)
            .env("GIT_OBJECT_DIRECTORY", &objects)
            .env("GIT_WORK_TREE", &worktree)
            .args(["-c", "core.splitIndex=false"]);
        Ok(command)
    };

    let base = run_git(preview_git()?.arg("write-tree"), TIMEOUT)?;
    let stats = git_apply(
        &mut preview_git()?,
        &["--cached", "--numstat", "-z", "--apply"],
        patch,
    )?;
    let (incremental, _) = staged(&mut preview_git()?, base.trim_end())?;
    ensure!(
        incremental == proposed_files(&stats)?,
        "Each proposed path must have one supported file change."
    );
    let (_, expected) = staged(&mut preview_git()?, "HEAD")?;
    // A revision can undo individual edits, but reverting the entire change
    // would erase the last reviewed patch before the runner rejects it.
    ensure!(
        !expected.is_empty(),
        "The proposed change leaves no staged diff."
    );

    Ok(Preview {
        path,
        patch,
        expected,
    })
}

impl Preview<'_> {
    pub fn stage(self) -> Result<String> {
        git_apply(&mut worktree_command(self.path)?, &["--index"], self.patch)?;
        let actual = snapshot(self.path)?;
        ensure!(
            actual == self.expected,
            "The staged diff differs from the patch preview."
        );
        Ok(actual)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn apply(path: &Path, patch: &str) -> Result<String> {
        preview(path, patch)?.stage()
    }

    const ADD: &str = "diff --git a/new.txt b/new.txt\n\
                          new file mode 100644\n\
                          --- /dev/null\n\
                          +++ b/new.txt\n\
                          @@ -0,0 +1 @@\n\
                          +new\n";
    const DELETE: &str = "diff --git a/new.txt b/new.txt\n\
                             deleted file mode 100644\n\
                             --- a/new.txt\n\
                             +++ /dev/null\n\
                             @@ -1 +0,0 @@\n\
                             -new\n";
    const EDIT: &str = "diff --git a/base.txt b/base.txt\n\
                           --- a/base.txt\n\
                           +++ b/base.txt\n\
                           @@ -1 +1 @@\n\
                           -base\n\
                           +updated\n";

    fn git_test(path: &Path, args: &[&str]) -> String {
        run_git(
            git_command(path)
                .args([
                    "-c",
                    "user.name=Factory Test",
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args),
            TIMEOUT,
        )
        .unwrap()
    }

    fn worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let linked = temp.path().join("linked");
        fs::create_dir(&source).unwrap();
        git_test(&source, &["init", "--quiet"]);
        fs::write(source.join("base.txt"), "base\n").unwrap();
        fs::write(source.join(".gitignore"), "local.log\n").unwrap();
        git_test(&source, &["add", "--", "base.txt", ".gitignore"]);
        git_test(&source, &["commit", "--quiet", "-m", "Base"]);
        git_test(
            &source,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                linked.to_str().unwrap(),
            ],
        );
        (temp, source, linked)
    }

    #[test]
    fn applies_incremental_patches_and_returns_the_exact_staged_diff() {
        let (_temp, source, linked) = worktree();
        git_test(&linked, &["update-index", "--split-index"]);
        assert_eq!(snapshot(&linked).unwrap(), "");
        assert!(apply(&linked, ADD).unwrap().contains("+new\n"));
        let combined = apply(&linked, EDIT).unwrap();
        assert!(combined.contains("+new\n"));
        assert!(combined.contains("+updated\n"));
        assert_eq!(
            combined,
            git_test(&linked, &["diff", "--cached", "--full-index"])
        );
        let remaining = apply(&linked, DELETE).unwrap();
        assert_eq!(remaining, snapshot(&linked).unwrap());
        assert!(!remaining.contains("new.txt"));
        assert!(remaining.contains("+updated\n"));
        assert_eq!(
            fs::read_to_string(source.join("base.txt")).unwrap(),
            "base\n"
        );
        assert_eq!(snapshot(&source).unwrap(), "");
    }

    #[test]
    fn staged_deletion_remains_valid_with_a_fresh_status_index() {
        let (_temp, _, linked) = worktree();
        let patch = DELETE
            .replace("new.txt", "base.txt")
            .replace("-new", "-base");
        let diff = apply(&linked, &patch).unwrap();
        assert!(diff.contains("deleted file mode 100644"));
        assert_eq!(snapshot(&linked).unwrap(), diff);
        assert!(!linked.join("base.txt").exists());
    }

    #[test]
    fn unmerged_entries_are_rejected_without_changing_the_index() {
        let (_temp, _, linked) = worktree();
        let oid = git_test(&linked, &["rev-parse", "HEAD:base.txt"]);
        let oid = oid.trim_end();
        let mut input = tempfile::tempfile().unwrap();
        writeln!(input, "0 {}\tbase.txt", "0".repeat(oid.len())).unwrap();
        for stage in 1..=3 {
            writeln!(input, "100644 {oid} {stage}\tbase.txt").unwrap();
        }
        input.rewind().unwrap();
        run_git(
            git_command(&linked)
                .args(["update-index", "--index-info"])
                .stdin(input),
            TIMEOUT,
        )
        .unwrap();
        let index = git(
            &linked,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .unwrap();
        let original = fs::read(&index).unwrap();
        assert!(snapshot(&linked).is_err());
        assert_eq!(fs::read(index).unwrap(), original);
    }

    #[test]
    fn canonical_patch_limit_excludes_raw_git_metadata() {
        let (_temp, _, sample) = worktree();
        let sample_diff = apply(&sample, ADD).unwrap();
        let length = 3 + MAX_PATCH - sample_diff.len();
        let patch = ADD.replace("+new", &format!("+{}", "a".repeat(length)));
        assert!(patch.len() < MAX_PATCH);

        let (_temp, _, linked) = worktree();
        let actual = apply(&linked, &patch).unwrap();
        assert_eq!(actual.len(), MAX_PATCH);
        assert_eq!(snapshot(&linked).unwrap(), actual);

        let (_temp, _, linked) = worktree();
        let oversized = ADD.replace("+new", &format!("+{}", "a".repeat(length + 1)));
        assert!(oversized.len() < MAX_PATCH);
        let error = apply(&linked, &oversized).unwrap_err().to_string();
        assert!(error.contains("exceeds 64 KiB"), "{error}");
        assert_eq!(snapshot(&linked).unwrap(), "");
        assert!(!linked.join("new.txt").exists());
    }

    #[test]
    fn rejects_unsupported_proposals_without_staging_them() {
        let (_temp, _source, linked) = worktree();
        for invalid in [
            ADD.replace("100644", "120000"),
            ADD.replace("+new", "+new\0"),
            ADD.replace("+new", "+new\u{202e}"),
            ADD.replace("+new", &format!("+{}", "a".repeat(MAX_PATCH))),
            "diff --git a/base.txt b/base.txt\nold mode 100644\nnew mode 100755\n".to_owned(),
            ADD.replace("new.txt", "invalid\tname.txt"),
        ] {
            assert!(apply(&linked, &invalid).is_err());
            assert!(snapshot(&linked).unwrap().is_empty());
        }
    }

    #[test]
    fn detects_unstaged_ignored_untracked_and_hidden_content() {
        let (_temp, _source, linked) = worktree();
        for name in ["local.log", "untracked.txt", "base.txt"] {
            fs::write(linked.join(name), "local\n").unwrap();
            assert!(snapshot(&linked).is_err());
            assert!(apply(&linked, ADD).is_err());
            if name == "base.txt" {
                fs::write(linked.join(name), "base\n").unwrap();
            } else {
                fs::remove_file(linked.join(name)).unwrap();
            }
        }
        git_test(&linked, &["update-index", "--assume-unchanged", "base.txt"]);
        assert!(snapshot(&linked).is_err());
        assert!(!linked.join("new.txt").exists());
    }

    #[test]
    fn rejects_staged_binary_files_and_uses_preview_attributes() {
        let (_temp, _source, linked) = worktree();
        let attributes = "diff --git a/.gitattributes b/.gitattributes\n\
                          new file mode 100644\n\
                          --- /dev/null\n\
                          +++ b/.gitattributes\n\
                          @@ -0,0 +1 @@\n\
                          +base.txt -diff\n";
        assert!(apply(&linked, &format!("{attributes}{EDIT}")).is_err());
        assert!(snapshot(&linked).unwrap().is_empty());
        fs::write(linked.join("binary"), b"binary\0").unwrap();
        git_test(&linked, &["add", "--", "binary"]);
        assert!(snapshot(&linked).is_err());
    }

    #[test]
    fn rejects_a_cumulative_diff_that_exceeds_the_output_limit() {
        let (_temp, _source, linked) = worktree();
        let line = "a".repeat(MAX_PATCH / 2);
        let first = ADD.replace("+new", &format!("+{line}"));
        let second = first.replace("new.txt", "second.txt");
        let original = apply(&linked, &first).unwrap();
        assert!(apply(&linked, &second).is_err());
        assert_eq!(snapshot(&linked).unwrap(), original);
        assert!(!linked.join("second.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn permits_an_existing_executable_to_keep_its_mode() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp, source, linked) = worktree();
        fs::set_permissions(source.join("base.txt"), fs::Permissions::from_mode(0o755)).unwrap();
        git_test(&source, &["add", "--chmod=+x", "--", "base.txt"]);
        git_test(
            &source,
            &["commit", "--quiet", "-m", "Track executable mode"],
        );
        let base = git_test(&source, &["rev-parse", "HEAD"]);
        git_test(&linked, &["checkout", "--quiet", "--detach", base.trim()]);
        assert!(apply(&linked, EDIT).unwrap().contains(" 100755\n"));
        fs::set_permissions(linked.join("base.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(snapshot(&linked).is_err());
    }
}
