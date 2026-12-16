use super::*;

#[test]
fn prepare_requires_current_approval_before_creating_any_directories() {
    let (fixture, repo) = registered_checkout();
    let manual = fixture.start(&repo, "manual");
    let id = fixture.start_workflow(&repo);
    let db = fixture.enterprise_db();
    db.execute(
        "UPDATE plans SET state='approved', decided_at=CURRENT_TIMESTAMP WHERE run_id=?",
        [&manual],
    )
    .unwrap();
    assert!(!fixture.cli(["prepare", &manual]).status.success());
    for state in ["pending", "revision_requested", "stopped"] {
        db.execute("UPDATE plans SET state=? WHERE run_id=?", [state, &id])
            .unwrap();
        assert!(!fixture.cli(["prepare", &id]).status.success());
    }
    let approved = fixture.approved_workflow(&repo);
    fixture.commit(&repo.path, "new base");
    let changed = fixture.cli(["prepare", &approved]);
    assert!(!changed.status.success());
    assert!(text(&changed.stderr).contains("base changed"));
    assert!(!fixture.home.join(".worktrees").exists());
}

#[test]
fn a_checkout_named_like_the_prepare_lock_gets_a_separate_worktree() {
    for name in [".prepare.lock", ".PrEpArE.LoCk"] {
        let fixture = Fixture::new();
        let repo = fixture.repo(name, "demo");
        fixture.set_repositories(&[repo.config()], &[]);
        fixture.init();
        let id = fixture.approved_workflow(&repo);
        let result = fixture.cli(["prepare", &id]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        let db = fixture.enterprise_db();
        let tree = reserved_path(&db, &id);
        let original = fixture.worktree(&repo, &id);
        let lock = original.with_file_name(".prepare.lock");
        assert!(lock.is_file());
        assert_eq!(tree.parent(), lock.parent());
        let summary = text(&result.stdout);
        assert!(!summary.contains(name));
        assert!(!summary.contains(fixture.home.to_str().unwrap()));
        // The mixed-case spelling only collides on case-insensitive filesystems.
        if original.is_file() {
            let generated = tree.file_name().unwrap().to_str().unwrap();
            assert!(generated.starts_with("retry-"));
            assert!(summary.contains(generated));
            assert!(!summary.contains("interrupted"));
        } else {
            assert_eq!(tree, original);
        }
        assert!(tree.join(".git").is_file());
        assert_eq!(
            fixture.git_output(&tree, &["rev-parse", "--symbolic-full-name", "HEAD"]),
            "HEAD"
        );
        let marker = fs::read(tree.join(".git")).unwrap();
        for command in ["resume", "prepare", "simulate"] {
            let replay = fixture.cli([command, &id]);
            assert!(replay.status.success(), "{}", text(&replay.stderr));
            assert!(!text(&replay.stdout).contains(name));
            assert!(!text(&replay.stdout).contains(fixture.home.to_str().unwrap()));
        }
        assert_eq!(reserved_path(&db, &id), tree);
        assert_eq!(fs::read(tree.join(".git")).unwrap(), marker);
    }
}

#[test]
fn prepare_preserves_an_occupied_destination_and_existing_worktree_edits() {
    let (fixture, repo) = registered_checkout();
    let occupied = fixture.approved_workflow(&repo);
    let path = fixture.worktree(&repo, &occupied);
    create_private_dirs(&path);
    fs::write(path.join("keep"), "local file").unwrap();
    let result = fixture.cli(["prepare", &occupied]);
    assert!(!result.status.success());
    assert!(!path.join(".git").exists());
    assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "local file");

    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let ready = fixture.cli(["prepare", &id]);
    assert!(ready.status.success(), "{}", text(&ready.stderr));
    fs::write(tree.join("private-notes.txt"), "unsaved edits").unwrap();
    for command in ["prepare", "resume"] {
        let result = fixture.cli([command, &id]);
        assert!(!result.status.success());
        let error = text(&result.stderr);
        assert!(error.contains("local changes"), "{error}");
        assert!(!error.contains("private-notes.txt"));
        assert!(!error.contains(fixture.home.to_str().unwrap()));
    }
    assert_eq!(
        fs::read_to_string(tree.join("private-notes.txt")).unwrap(),
        "unsaved edits"
    );
    let moved = fixture.home.join("moved");
    fs::rename(&tree, &moved).unwrap();
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert!(!tree.exists());
    assert!(moved.join("private-notes.txt").is_file());
}

#[test]
fn prepare_rejects_ignored_files_in_an_unused_worktree() {
    let (fixture, repo) = registered_checkout();
    fs::write(repo.path.join(".git/info/exclude"), "local.cfg\n").unwrap();
    let id = fixture.approved_workflow(&repo);
    let path = fixture.worktree(&repo, &id).join("local.cfg");
    assert!(fixture.cli(["prepare", &id]).status.success());
    fs::write(&path, "local settings").unwrap();
    for command in ["resume", "prepare"] {
        let result = fixture.cli([command, &id]);
        assert!(!result.status.success(), "{}", text(&result.stdout));
        assert!(text(&result.stderr).contains("local changes"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "local settings");
}

#[test]
fn local_files_in_an_uninitialised_submodule_block_worktree_verification() {
    let (fixture, repo) = registered_checkout();
    let module = "vendor/example module";
    // A gitlink to an existing commit needs no clone or network access.
    let commit = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    fs::write(
        repo.path.join(".gitmodules"),
        format!("[submodule \"example\"]\n\tpath = {module}\n\turl = ../example.git\n"),
    )
    .unwrap();
    fixture.git(&repo.path, &["add", ".gitmodules"]);
    fixture.git(
        &repo.path,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            &commit,
            module,
        ],
    );
    fixture.commit(&repo.path, "track a submodule");
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let ready = fixture.cli(["prepare", &id]);
    assert!(ready.status.success(), "{}", text(&ready.stderr));

    let slot = tree.join(module);
    fs::create_dir_all(&slot).unwrap();
    let notes = slot.join("notes.txt");
    fs::write(&notes, "owner notes").unwrap();
    for command in ["resume", "prepare", "simulate"] {
        let result = fixture.cli([command, &id]);
        assert!(
            !result.status.success(),
            "{command}: {}",
            text(&result.stdout)
        );
        let error = text(&result.stderr);
        assert!(error.contains("local changes"), "{error}");
        assert!(!error.contains("example module"));
        assert!(!error.contains(fixture.home.to_str().unwrap()));
        assert_eq!(fs::read_to_string(&notes).unwrap(), "owner notes");
    }

    fs::rename(notes, fixture.home.join("saved-notes.txt")).unwrap();
    let resumed = fixture.cli(["simulate", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
}

fn tracked_checkout() -> (Fixture, Repo) {
    let (fixture, repo) = registered_checkout();
    fs::write(repo.path.join("notes.txt"), "original").unwrap();
    fixture.git(&repo.path, &["add", "notes.txt"]);
    fixture.commit(&repo.path, "tracked file");
    (fixture, repo)
}

#[test]
fn configured_ignore_stat_cannot_hide_edits_in_a_new_worktree() {
    let (fixture, repo) = tracked_checkout();
    fixture.git(&repo.path, &["config", "core.ignoreStat", "true"]);
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));

    fs::write(tree.join("notes.txt"), "edited after preparation").unwrap();
    for command in ["resume", "prepare", "simulate"] {
        let result = fixture.cli([command, &id]);
        assert!(
            !result.status.success(),
            "{command}: {}",
            text(&result.stdout)
        );
        assert!(text(&result.stderr).contains("local changes"));
    }
    assert_eq!(
        fixture.git_output(&repo.path, &["config", "core.ignoreStat"]),
        "true"
    );
    assert_eq!(
        fs::read_to_string(repo.path.join("notes.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "edited after preparation"
    );
}

#[cfg(unix)]
#[test]
fn configured_filemode_cannot_hide_executable_bit_changes() {
    let (fixture, repo) = tracked_checkout();
    fixture.git(&repo.path, &["config", "core.fileMode", "false"]);
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    assert!(fixture.cli(["prepare", &id]).status.success());
    let file = tree.join("notes.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );

    for command in ["resume", "prepare", "simulate"] {
        let result = fixture.cli([command, &id]);
        assert!(
            !result.status.success(),
            "{command}: {}",
            text(&result.stdout)
        );
        assert!(text(&result.stderr).contains("local changes"));
    }
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["config", "core.fileMode"]),
        "false"
    );
}

#[cfg(unix)]
#[test]
fn configured_stat_options_cannot_hide_same_size_edits() {
    let (fixture, repo) = tracked_checkout();
    fixture.git(&repo.path, &["config", "core.trustctime", "false"]);
    fixture.git(&repo.path, &["config", "core.checkStat", "minimal"]);
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    assert!(fixture.cli(["prepare", &id]).status.success());
    let file = tree.join("notes.txt");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
    fs::File::open(&file).unwrap().set_modified(old).unwrap();
    fixture.git(&tree, &["update-index", "--refresh"]);
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );
    // Some Git builds compare ctime only to whole-second precision.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(&file, "tampered").unwrap();
    fs::File::open(&file).unwrap().set_modified(old).unwrap();
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );

    for command in ["resume", "prepare", "simulate"] {
        let result = fixture.cli([command, &id]);
        assert!(
            !result.status.success(),
            "{command}: {}",
            text(&result.stdout)
        );
        assert!(text(&result.stderr).contains("local changes"));
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "tampered");
}

#[test]
fn preparing_from_a_sparse_checkout_leaves_the_source_sparse() {
    let (fixture, repo) = tracked_checkout();
    fs::write(repo.path.join("omitted.txt"), "committed").unwrap();
    fixture.git(&repo.path, &["add", "omitted.txt"]);
    fixture.commit(&repo.path, "file outside sparse checkout");
    fixture.git(&repo.path, &["config", "core.sparseCheckout", "true"]);
    fs::write(repo.path.join(".git/info/sparse-checkout"), "/notes.txt\n").unwrap();
    fixture.git(&repo.path, &["read-tree", "-mu", "HEAD"]);
    assert!(!repo.path.join("omitted.txt").exists());

    let id = fixture.approved_workflow(&repo);
    let result = fixture.cli(["prepare", &id]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let tree = fixture.worktree(&repo, &id);
    assert_eq!(
        fs::read_to_string(tree.join("omitted.txt")).unwrap(),
        "committed"
    );
    assert!(!repo.path.join("omitted.txt").exists());
    assert_eq!(
        fixture.git_output(&repo.path, &["config", "core.sparseCheckout"]),
        "true"
    );
}

#[test]
fn existing_index_flags_cannot_hide_edits_or_be_cleared_by_verification() {
    let (fixture, repo) = tracked_checkout();
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let id = fixture.approved_workflow(&repo);
        let tree = fixture.worktree(&repo, &id);
        assert!(fixture.cli(["prepare", &id]).status.success());
        fixture.git(&tree, &["update-index", flag, "notes.txt"]);
        fs::write(tree.join("notes.txt"), "hidden edit").unwrap();
        assert!(
            fixture
                .git_output(&tree, &["status", "--porcelain"])
                .is_empty()
        );
        let index = tree.join(fixture.git_output(&tree, &["rev-parse", "--git-path", "index"]));
        let before = fs::read(&index).unwrap();

        for command in ["prepare", "resume", "simulate"] {
            let result = fixture.cli([command, &id]);
            assert!(
                !result.status.success(),
                "{flag} {command}: {}",
                text(&result.stdout)
            );
            let error = text(&result.stderr);
            assert!(
                error.contains("assume-unchanged or skip-worktree"),
                "{error}"
            );
            assert!(!error.contains("notes.txt"));
            assert!(!error.contains(fixture.home.to_str().unwrap()));
        }
        assert_eq!(fs::read(&index).unwrap(), before);
        assert_eq!(
            fs::read_to_string(tree.join("notes.txt")).unwrap(),
            "hidden edit"
        );
    }
    let attempts: i64 = fixture
        .enterprise_db()
        .query_row("SELECT count(*) FROM simulation_dispatches", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(attempts, 0);
}

#[cfg(unix)]
#[test]
fn a_hidden_edit_during_change_review_blocks_approval() {
    let (fixture, repo) = tracked_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    assert!(fixture.cli(["prepare", &id]).status.success());
    assert!(fixture.cli(["simulate", &id]).status.success());
    let mut review = Terminal::open(&fixture, "review-change", &id);
    fixture.git(&tree, &["update-index", "--assume-unchanged", "notes.txt"]);
    fs::write(tree.join("notes.txt"), "edited during review").unwrap();
    review.send(b"approve\n");
    assert!(!review.wait().success(), "{}", text(&review.output));
    let pending: bool = fixture
        .enterprise_db()
        .query_row(
            "SELECT state='pending' AND decided_at IS NULL FROM change_reviews WHERE run_id=?",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending);
}

#[test]
fn prepare_rejects_an_incomplete_index_even_for_an_empty_commit() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    assert!(fixture.cli(["prepare", &id]).status.success());
    let admin = PathBuf::from(fixture.git_output(&tree, &["rev-parse", "--absolute-git-dir"]));
    fs::rename(admin.join("index"), admin.join("saved-index")).unwrap();
    for command in ["resume", "prepare"] {
        let result = fixture.cli([command, &id]);
        assert!(!result.status.success(), "{}", text(&result.stdout));
    }
    assert!(!admin.join("index").exists());
}

#[test]
fn prepare_rejects_an_attached_or_advanced_worktree_without_resetting_it() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let ready = fixture.cli(["prepare", &id]);
    assert!(ready.status.success(), "{}", text(&ready.stderr));
    fixture.git(&tree, &["switch", "-c", "owner"]);
    assert!(!fixture.cli(["resume", &id]).status.success());
    assert_eq!(
        fixture.git_output(&tree, &["symbolic-ref", "HEAD"]),
        "refs/heads/owner"
    );
    fixture.git(&tree, &["switch", "--detach"]);
    fixture.commit(&tree, "local commit");
    let advanced = fixture.git_output(&tree, &["rev-parse", "HEAD"]);
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert_eq!(fixture.git_output(&tree, &["rev-parse", "HEAD"]), advanced);
}

#[test]
fn only_explicit_preparation_upgrades_a_saved_workflow() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let db = fixture.enterprise_db();
    db.execute("DROP TABLE worktrees", []).unwrap();
    let resumed = fixture.cli(["resume", &id]);
    assert!(resumed.status.success(), "{}", text(&resumed.stderr));
    assert!(text(&resumed.stdout).contains("Run prepare"));
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='worktrees'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0, "resume should leave the schema alone");
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("worktree ready"));
}

#[test]
fn prepare_checks_the_registration_even_when_another_run_has_the_same_base() {
    let (fixture, repo) = registered_checkout();
    let first = fixture.approved_workflow(&repo);
    let second = fixture.approved_workflow(&repo);
    for id in [&first, &second] {
        let prepared = fixture.cli(["prepare", id]);
        assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    }
    let path = fixture.worktree(&repo, &first);
    let other = fixture.worktree(&repo, &second);
    fs::rename(&path, fixture.home.join("original")).unwrap();
    fs::rename(&other, &path).unwrap();
    let registration = fs::read(path.join(".git")).unwrap();
    for command in ["prepare", "resume"] {
        assert!(!fixture.cli([command, &first]).status.success());
    }
    assert_eq!(fs::read(path.join(".git")).unwrap(), registration);
}

#[test]
fn concurrent_prepare_creates_one_registered_worktree() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let children = [0, 1].map(|_| {
        fixture
            .command()
            .args(["prepare", &id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let results = children.map(|child| child.wait_with_output().unwrap());
    assert!(
        results.iter().any(|output| output.status.success()),
        "{results:?}"
    );
    let ready = fixture.cli(["resume", &id]);
    assert!(ready.status.success(), "{}", text(&ready.stderr));
    assert!(text(&ready.stdout).contains("worktree ready"));
    let list = fixture.git_output(&repo.path, &["worktree", "list", "--porcelain"]);
    assert_eq!(
        list.lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        2
    );
}

#[cfg(unix)]
#[test]
fn prepare_rejects_a_redirected_worktree_parent() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let other = fixture.home.join("elsewhere");
    create_private_dirs(&other);
    std::os::unix::fs::symlink(&other, fixture.home.join(".worktrees")).unwrap();
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert!(other.read_dir().unwrap().next().is_none());
}

fn reserve_worktree(db: &rusqlite::Connection, id: &str, tree: &Path) {
    db.execute(
        "INSERT INTO worktrees (run_id, profile, revision, digest, repository, base, path)
         SELECT run_id, profile, revision, digest, repository, base, ? FROM plans WHERE run_id=?",
        [tree.to_str().unwrap(), id],
    )
    .unwrap();
}

fn reserved_path(db: &rusqlite::Connection, id: &str) -> PathBuf {
    let path: String = db
        .query_row("SELECT path FROM worktrees WHERE run_id=?", [id], |r| {
            r.get(0)
        })
        .unwrap();
    PathBuf::from(path)
}

#[test]
fn a_stranded_lock_reservation_recovers_only_under_the_original_lock() {
    let fixture = Fixture::new();
    let repo = fixture.repo(".prepare.lock", "demo");
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.approved_workflow(&repo);
    let db = fixture.enterprise_db();
    let lock = fixture.worktree(&repo, &id);
    let parent = lock.parent().unwrap();
    reserve_worktree(&db, &id, &lock);
    create_private_dirs(parent);
    fixture.write_private(&lock, "preserve this file");
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock)
        .unwrap();
    held.lock().unwrap();
    let blocked = fixture.cli(["prepare", &id]);
    assert!(!blocked.status.success());
    assert!(text(&blocked.stderr).contains("locked"));
    assert_eq!(reserved_path(&db, &id), lock);
    drop(held);

    // Reading the old checkpoint or failing to save the new path must leave it retryable.
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("incomplete"));
    db.execute_batch(
        "CREATE TRIGGER interrupt_retry BEFORE UPDATE OF path ON worktrees
         BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert_eq!(reserved_path(&db, &id), lock);
    assert_eq!(parent.read_dir().unwrap().count(), 1);
    db.execute_batch("DROP TRIGGER interrupt_retry").unwrap();
    let recovered = fixture.cli(["prepare", &id]);
    assert!(recovered.status.success(), "{}", text(&recovered.stderr));
    let tree = reserved_path(&db, &id);
    assert_eq!(tree.parent(), Some(parent));
    assert!(tree.join(".git").is_file());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "preserve this file");
    assert_eq!(fixture.cli(["prepare", &id]).stdout, recovered.stdout);
    assert_eq!(parent.read_dir().unwrap().count(), 2);
}

#[test]
fn preparation_does_not_redirect_an_unrelated_file_or_a_link_to_the_lock() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let parent = tree.parent().unwrap();
    let db = fixture.enterprise_db();
    reserve_worktree(&db, &id, &tree);
    create_private_dirs(parent);
    fixture.write_private(&tree, "owner file");
    let blocked = || {
        assert!(!fixture.cli(["prepare", &id]).status.success());
        assert_eq!(reserved_path(&db, &id), tree);
        assert_eq!(parent.read_dir().unwrap().count(), 2);
    };
    blocked();
    assert_eq!(fs::read_to_string(&tree).unwrap(), "owner file");
    #[cfg(unix)]
    {
        fs::rename(&tree, fixture.home.join("preserved")).unwrap();
        std::os::unix::fs::symlink(parent.join(".prepare.lock"), &tree).unwrap();
        blocked();
        assert!(tree.is_symlink());
    }
}

// Reproduce the on-disk state of a killed `git worktree add` without relying
// on process timing or the size of a checkout.
fn partial_checkout(fixture: &Fixture, repo: &Repo, tree: &Path) -> PathBuf {
    create_private_dirs(tree.parent().unwrap());
    fixture.git(
        &repo.path,
        &[
            "worktree",
            "add",
            "--detach",
            "--no-checkout",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    let admin = PathBuf::from(fixture.git_output(tree, &["rev-parse", "--absolute-git-dir"]));
    assert!(!admin.join("index").exists());
    fs::write(admin.join("locked"), "initializing\n").unwrap();
    fs::write(admin.join("index.lock"), "incomplete index").unwrap();
    admin
}

#[test]
fn prepare_retries_an_interrupted_checkout_without_touching_the_partial_copy() {
    let (fixture, repo) = tracked_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let db = fixture.enterprise_db();
    reserve_worktree(&db, &id, &tree);
    let admin = partial_checkout(&fixture, &repo, &tree);
    let marker = fs::read(tree.join(".git")).unwrap();
    fs::write(tree.join("notes.txt"), "keep this edit").unwrap();
    fs::write(tree.join("local.txt"), "private notes").unwrap();
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("incomplete"));
    assert_eq!(reserved_path(&db, &id), tree);
    assert!(!fixture.cli(["simulate", &id]).status.success());
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    let recovered = reserved_path(&db, &id);
    assert_ne!(recovered, tree);
    assert_eq!(recovered.parent(), tree.parent());
    let name = recovered.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("retry-"));
    assert!(text(&prepared.stdout).contains(name));
    assert!(!text(&prepared.stdout).contains(fixture.home.to_str().unwrap()));
    assert_eq!(fixture.cli(["prepare", &id]).stdout, prepared.stdout);
    assert_eq!(
        fs::read_to_string(recovered.join("notes.txt")).unwrap(),
        "original"
    );
    assert!(!recovered.join("local.txt").exists());
    assert_eq!(fs::read(tree.join(".git")).unwrap(), marker);
    assert_eq!(
        fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "keep this edit"
    );
    assert_eq!(
        fs::read_to_string(tree.join("local.txt")).unwrap(),
        "private notes"
    );
    assert_eq!(
        fs::read_to_string(admin.join("locked")).unwrap(),
        "initializing\n"
    );
    assert_eq!(
        fs::read_to_string(admin.join("index.lock")).unwrap(),
        "incomplete index"
    );
    for command in ["simulate", "resume"] {
        let result = fixture.cli([command, &id]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        assert!(!text(&result.stdout).contains(fixture.home.to_str().unwrap()));
    }
    assert_eq!(reserved_path(&db, &id), recovered);
    fs::write(recovered.join("notes.txt"), "edit after recovery").unwrap();
    assert!(!fixture.cli(["prepare", &id]).status.success());
    assert_eq!(reserved_path(&db, &id), recovered);
}

#[test]
fn repeated_interruptions_reuse_the_last_completed_checkout() {
    let (fixture, repo) = tracked_checkout();
    let id = fixture.approved_workflow(&repo);
    let db = fixture.enterprise_db();
    let retry = fixture
        .worktree(&repo, &id)
        .with_file_name(format!("retry-{}", uuid::Uuid::new_v4()));
    reserve_worktree(&db, &id, &retry);
    let admin = partial_checkout(&fixture, &repo, &retry);
    // A process can die just after Git registers the directory, before HEAD exists.
    fs::rename(admin.join("HEAD"), admin.join("saved-head")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER interrupt_ready BEFORE UPDATE OF git_dir ON worktrees
         BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    assert!(!fixture.cli(["prepare", &id]).status.success());
    let completed = reserved_path(&db, &id);
    assert_ne!(completed, retry);
    let marker = fs::read(completed.join(".git")).unwrap();
    assert!(!admin.join("HEAD").exists());
    db.execute_batch("DROP TRIGGER interrupt_ready").unwrap();
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("incomplete"));
    let result = fixture.cli(["prepare", &id]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(reserved_path(&db, &id), completed);
    assert_eq!(fs::read(completed.join(".git")).unwrap(), marker);
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("worktree ready"));
}

#[test]
fn retry_requires_a_matching_unfinished_git_registration_and_exclusive_lock() {
    let (fixture, repo) = tracked_checkout();
    let id = fixture.approved_workflow(&repo);
    let db = fixture.enterprise_db();
    let tree = fixture.worktree(&repo, &id);
    reserve_worktree(&db, &id, &tree);
    let admin = partial_checkout(&fixture, &repo, &tree);
    let parent = tree.parent().unwrap();
    let blocked = || {
        let result = fixture.cli(["prepare", &id]);
        assert!(!result.status.success(), "{}", text(&result.stdout));
        assert_eq!(reserved_path(&db, &id), tree);
        assert_eq!(parent.read_dir().unwrap().count(), 2); // Original checkout and lock only.
    };
    let lock = fs::File::create(parent.join(".prepare.lock")).unwrap();
    #[cfg(unix)]
    lock.set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    lock.lock().unwrap();
    blocked();
    drop(lock);
    fs::write(admin.join("locked"), "owner lock\n").unwrap();
    blocked();
    fs::write(admin.join("locked"), "initializing\n").unwrap();
    let head = fs::read(admin.join("HEAD")).unwrap();
    fs::write(admin.join("HEAD"), "ref: refs/heads/owner\n").unwrap();
    blocked();
    fs::write(admin.join("HEAD"), head).unwrap();
    fs::write(
        admin.join("gitdir"),
        repo.path.join(".git").to_str().unwrap(),
    )
    .unwrap();
    blocked();
}

#[test]
fn a_retry_path_must_be_a_direct_sibling_in_its_own_run() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let db = fixture.enterprise_db();
    let tree = fixture.worktree(&repo, &id);
    let parent = tree.parent().unwrap();
    let retry = format!("retry-{}", uuid::Uuid::new_v4());
    reserve_worktree(&db, &id, &tree);
    for path in [
        fixture.home.join(&retry),
        parent.join("retry-other"),
        parent.join(".").join(&retry),
    ] {
        db.execute("UPDATE worktrees SET path=?", [path.to_str().unwrap()])
            .unwrap();
        for command in ["prepare", "resume"] {
            assert!(!fixture.cli([command, &id]).status.success());
        }
        assert!(!path.exists());
        assert!(!parent.exists());
    }
}

#[test]
fn prepare_recovers_before_and_after_git_without_overwriting_files() {
    let (fixture, repo) = registered_checkout();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let db = fixture.enterprise_db();
    db.execute_batch(
        "CREATE TRIGGER fail_reservation BEFORE INSERT ON worktrees
         BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    let first = fixture.cli(["prepare", &id]);
    assert!(!first.status.success());
    assert!(!tree.parent().unwrap().exists());
    db.execute_batch(
        "DROP TRIGGER fail_reservation;
         CREATE TRIGGER fail_ready BEFORE UPDATE ON worktrees
         BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    // Reproduce an interruption between committing the reservation and starting Git.
    reserve_worktree(&db, &id, &tree);
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("incomplete"));
    assert!(!tree.parent().unwrap().exists());
    let second = fixture.cli(["prepare", &id]);
    assert!(!second.status.success());
    assert!(tree.join(".git").is_file(), "{}", text(&second.stderr));
    let registration = fs::read(tree.join(".git")).unwrap();
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("incomplete"));
    db.execute_batch("DROP TRIGGER fail_ready").unwrap();
    let recovered = fixture.cli(["prepare", &id]);
    assert!(recovered.status.success(), "{}", text(&recovered.stderr));
    assert_eq!(fs::read(tree.join(".git")).unwrap(), registration);
    assert!(text(&fixture.cli(["resume", &id]).stdout).contains("worktree ready"));
}

#[test]
fn large_git_configurations_preserve_filter_overrides_after_the_first_64_kib() {
    use std::fmt::Write;

    let (fixture, repo) = tracked_checkout();
    fs::write(repo.path.join(".gitattributes"), "notes.txt filter=demo\n").unwrap();
    fixture.git(&repo.path, &["add", ".gitattributes"]);
    fixture.commit(&repo.path, "use a content filter");

    let mut config = String::new();
    for index in 0..500 {
        let branch = format!("feature/release-validation-and-compatibility-checks-{index}");
        writeln!(
            config,
            "[branch \"{branch}\"]\n\tremote = origin\n\tmerge = refs/heads/{branch}"
        )
        .unwrap();
    }
    // Truncating the listing would leave this required, failing filter enabled.
    config.push_str("[filter \"demo\"]\n\tsmudge = false\n\tclean = false\n\trequired = true\n");
    let included = repo.path.join(".git/tracking.cfg");
    fs::write(&included, &config).unwrap();
    fixture.git(&repo.path, &["config", "include.path", "tracking.cfg"]);
    let names = fixture.git_output(&repo.path, &["config", "--null", "--name-only", "--list"]);
    assert!(names.find("filter.demo.smudge").unwrap() > 64 * 1024);

    fixture.init();
    let id = fixture.approved_workflow(&repo);
    for command in ["prepare", "resume", "simulate"] {
        let result = fixture.cli([command, &id]);
        assert!(
            result.status.success(),
            "{command}: {}",
            text(&result.stderr)
        );
    }
    let tree = fixture.worktree(&repo, &id);
    assert_eq!(
        fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "original"
    );
    assert_eq!(fs::read_to_string(included).unwrap(), config);
}

#[cfg(unix)]
#[test]
fn prepare_skips_checkout_hooks_and_filters() {
    let fixture = Fixture::new();
    let repo = fixture.repo("checkout", "demo");
    fs::write(repo.path.join(".gitattributes"), "notes.txt filter=demo\n").unwrap();
    fs::write(repo.path.join("notes.txt"), "committed").unwrap();
    fixture.git(&repo.path, &["add", ".gitattributes", "notes.txt"]);
    fixture.commit(&repo.path, "fixture");
    fixture.git(
        &repo.path,
        &["config", "filter.demo.smudge", "touch filter-ran && cat"],
    );
    fixture.git(
        &repo.path,
        &["config", "filter.demo.clean", "touch clean-ran && cat"],
    );
    let hook = repo.path.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.approved_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let result = fixture.cli(["prepare", &id]);
    assert!(!tree.join("filter-ran").exists());
    assert!(!tree.join("clean-ran").exists());
    assert!(!tree.join("hook-ran").exists());
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(
        fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "committed"
    );
}

#[cfg(unix)]
#[test]
fn prepare_isolates_the_approved_commit_and_preserves_the_owners_checkout() {
    let fixture = Fixture::new();
    let repo = fixture.repo("local café", "demo");
    let source = repo.path.join("notes.txt");
    fs::write(&source, "committed").unwrap();
    fixture.git(&repo.path, &["add", "notes.txt"]);
    fixture.commit(&repo.path, "pinned contents");
    let base = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let branch = fixture.git_output(&repo.path, &["symbolic-ref", "HEAD"]);
    fs::write(&source, "staged").unwrap();
    fixture.git(&repo.path, &["add", "notes.txt"]);
    fs::write(&source, "unstaged").unwrap();
    fs::write(repo.path.join("local.txt"), "untracked").unwrap();

    fixture.set_repositories(&[repo.config()], &[]);
    fixture.init();
    let id = fixture.start_workflow(&repo);
    let tree = fixture.worktree(&repo, &id);
    let mut review = Terminal::review(&fixture, &id);
    review.send(b"approve\n");
    assert!(review.wait().success());
    assert!(fixture.cli(["resume", &id]).status.success());
    assert!(!tree.exists());

    for command in ["prepare", "resume", "prepare"] {
        let result = fixture.cli([command, &id]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        let output = text(&result.stdout);
        assert!(output.contains("worktree ready"), "{output}");
        assert!(!output.contains(fixture.home.to_str().unwrap()));
        assert!(!output.contains("local café"));
        assert!(tree.join(".git").is_file());
        assert_eq!(fixture.git_output(&tree, &["rev-parse", "HEAD"]), base);
        assert_eq!(
            fixture.git_output(&tree, &["rev-parse", "--symbolic-full-name", "HEAD"]),
            "HEAD"
        );
        assert_eq!(
            fs::read_to_string(tree.join("notes.txt")).unwrap(),
            "committed"
        );
        assert!(!tree.join("local.txt").exists());
    }
    assert_eq!(
        fixture.git_output(&repo.path, &["symbolic-ref", "HEAD"]),
        branch
    );
    assert_eq!(
        fixture.git_output(&repo.path, &["show", ":notes.txt"]),
        "staged"
    );
    assert_eq!(fs::read_to_string(source).unwrap(), "unstaged");
    assert_eq!(
        fs::read_to_string(repo.path.join("local.txt")).unwrap(),
        "untracked"
    );
    assert_eq!(
        fixture
            .git_output(&repo.path, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        2
    );
    assert_eq!(
        fs::metadata(tree.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}
