//! The configuration and state locations documented in SETUP.md.

use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub fn roots() -> Result<(PathBuf, PathBuf)> {
    #[cfg(windows)]
    {
        let local = env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is required.")?;
        let root = PathBuf::from(local).join("open-factory");
        Ok((root.join("config"), root.join("state")))
    }
    #[cfg(not(windows))]
    {
        let home = PathBuf::from(env::var_os("HOME").context("HOME is required.")?);
        Ok((
            home.join(".config/open-factory"),
            home.join(".local/state/open-factory"),
        ))
    }
}

// Stable Rust does not expose the Windows link count or file index.
#[cfg(windows)]
fn open_windows_attributes(path: &Path) -> Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .context("Cannot inspect private file links.")
}

#[cfg(windows)]
fn windows_link_count(file: &fs::File) -> Result<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle throughout the call and info is writable.
    let success = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ensure!(success != 0, "Cannot inspect private file links.");
    ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Private files cannot be reparse points."
    );
    Ok(info.nNumberOfLinks)
}

// ReFS needs all 128 bits to distinguish files on the same volume.
#[cfg(windows)]
fn windows_file_id(file: &fs::File) -> Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // SAFETY: file keeps the handle open and the buffer matches the FileIdInfo class and size.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    ensure!(success != 0, "Cannot identify the worktree lock.");
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

fn check_location(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "Use direct, absolute paths for private storage."
    );
    for ancestor in path.ancestors() {
        let info = match ancestor.symlink_metadata() {
            Ok(info) => info,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => anyhow::bail!("Cannot inspect private storage."),
        };
        ensure!(
            !info.is_symlink(),
            "Private storage cannot use symbolic links."
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "Private storage cannot use junctions."
            );
        }
        #[cfg(any(unix, windows))]
        if ancestor == path && info.is_file() {
            #[cfg(unix)]
            let links = std::os::unix::fs::MetadataExt::nlink(&info);
            #[cfg(windows)]
            let links = windows_link_count(&open_windows_attributes(path)?)?;
            ensure!(links == 1, "Private files cannot have other links.");
        }
        if info.is_dir() {
            ensure!(
                !ancestor
                    .join(".git")
                    .try_exists()
                    .context("Cannot check private storage.")?,
                "Keep private storage outside Git checkouts."
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let owner = nix::unistd::geteuid().as_raw();
            if ancestor == path {
                ensure!(
                    info.uid() == owner && info.mode() & 0o077 == 0,
                    "Private files and directories must have owner-only access."
                );
            } else {
                let shared = info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0;
                ensure!(
                    (info.uid() == owner || info.uid() == 0) && !shared,
                    "Check ownership and write access above private storage."
                );
            }
        }
    }
    Ok(())
}

pub fn open_plan(path: &Path) -> Result<fs::File> {
    // Preserve symbolic links for check_location to reject, including in parent directories.
    let path = std::path::absolute(path).context("Cannot resolve the plan file path.")?;
    check_location(&path)?;
    ensure!(path.is_file(), "Supply a regular UTF-8 plan file.");
    fs::File::open(path).context("Cannot open plan file.")
}

fn directory(path: &Path, create: bool) -> Result<()> {
    check_location(path)?;
    if create && !path.exists() {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(path)
            .context("Cannot create private state directory.")?;
        check_location(path)?;
    }
    ensure!(
        path.is_dir(),
        "Missing private directory. Follow factory/SETUP.md."
    );
    Ok(())
}

pub fn check_worktree_slot(path: &Path) -> Result<()> {
    check_location(path)?;
    ensure!(
        !path
            .try_exists()
            .context("Cannot inspect the run directory.")?,
        "The run directory is already occupied. Inspect it before continuing."
    );
    Ok(())
}

// The linked checkout contains a .git file. Check private storage up to
// its parent, then verify the checkout itself through Git.
pub fn check_worktree_parent(path: &Path) -> Result<()> {
    directory(path, false)
}

pub fn lock_worktree_parent(path: &Path) -> Result<fs::File> {
    directory(path, true)?;
    let lock = path.join(".prepare.lock");
    check_location(&lock)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&lock).context("Cannot open worktree lock.")?;
    check_location(&lock)?;
    file.try_lock()
        .context("Worktree preparation is locked. Check resume before retrying.")?;
    Ok(file)
}

// Compare the direct entry with the held lock. Filesystems differ in which
// spellings of a checkout name refer to the same file.
pub fn is_worktree_lock(path: &Path, lock: &fs::File) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let entry = path
            .symlink_metadata()
            .context("Cannot inspect worktree destination.")?;
        let held = lock.metadata().context("Cannot inspect worktree lock.")?;
        Ok(entry.nlink() == 1 && entry.dev() == held.dev() && entry.ino() == held.ino())
    }
    #[cfg(windows)]
    {
        let entry = open_windows_attributes(path)?;
        Ok(windows_link_count(&entry)? == 1 && windows_file_id(&entry)? == windows_file_id(lock)?)
    }
}

pub fn read_config(root: &Path, file: &str) -> Result<String> {
    directory(root, false)?;
    let path = root.join(file);
    check_location(&path)?;
    ensure!(
        path.is_file(),
        "Missing private {file}. Follow factory/SETUP.md."
    );
    fs::read_to_string(path).with_context(|| format!("Cannot read private {file}."))
}

pub fn prepare_database(state: &Path, profile: &str, create: bool) -> Result<PathBuf> {
    directory(state, create)?;
    let folder = state.join(profile);
    directory(&folder, create)?;
    let path = folder.join("runs.sqlite3");
    check_location(&path)?;
    if create && !path.exists() {
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .write(true)
            .create_new(true)
            .open(&path)
            .context("Cannot create private database.")?;
        check_location(&path)?;
    }
    ensure!(path.is_file(), "Run init before accessing plans.");
    Ok(path)
}
