//! The configuration and state locations documented in SETUP.md.

use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[cfg(target_os = "macos")]
mod macos_acl {
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{NonNull, null_mut};

    use anyhow::{Context, Result, ensure};
    use nix::libc::{EINVAL, ENOENT, ENOTSUP, uid_t};

    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_ALLOW: c_int = 1;
    const ACL_EXTENDED_DENY: c_int = 2;
    // sys/acl.h: add_file, delete, add_subdirectory, delete_child,
    // writeattr, writeextattr, writesecurity and chown.
    const MODIFY_DIRECTORY: u64 =
        (1 << 2) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 8) | (1 << 10) | (1 << 12) | (1 << 13);
    const INSPECT_ERROR: &str = "Cannot inspect private storage ACLs.";

    unsafe extern "C" {
        fn acl_get_link_np(path: *const c_char, acl_type: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_get_permset_mask_np(entry: *mut c_void, mask: *mut u64) -> c_int;
        fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
        fn acl_free(value: *mut c_void) -> c_int;
        fn mbr_uid_to_uuid(uid: uid_t, uuid: *mut u8) -> c_int;
    }

    struct Allocation(NonNull<c_void>);

    impl Drop for Allocation {
        fn drop(&mut self) {
            // SAFETY: this wrapper owns an allocation returned by the ACL API.
            unsafe { acl_free(self.0.as_ptr()) };
        }
    }

    pub(super) fn check(path: &Path, owner: uid_t, private: bool) -> Result<()> {
        let path = CString::new(path.as_os_str().as_bytes()).context(INSPECT_ERROR)?;
        // SAFETY: path is a NUL-terminated string valid for this call.
        let raw_acl = unsafe { acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED) };
        let Some(acl) = NonNull::new(raw_acl).map(Allocation) else {
            // Darwin returns ENOENT when the object has no extended ACL.
            ensure!(
                matches!(
                    io::Error::last_os_error().raw_os_error(),
                    Some(ENOENT | ENOTSUP)
                ),
                INSPECT_ERROR
            );
            return Ok(());
        };

        let restricted = if private { u64::MAX } else { MODIFY_DIRECTORY };
        let mut id = ACL_FIRST_ENTRY;
        loop {
            let mut entry = null_mut();
            // SAFETY: acl remains live until the loop finishes. The returned entry is borrowed.
            let result = unsafe { acl_get_entry(acl.0.as_ptr(), id, &mut entry) };
            if result == -1 {
                // Darwin returns EINVAL when there are no more entries.
                ensure!(
                    io::Error::last_os_error().raw_os_error() == Some(EINVAL),
                    INSPECT_ERROR
                );
                return Ok(());
            }
            ensure!(result == 0 && !entry.is_null(), INSPECT_ERROR);
            id = ACL_NEXT_ENTRY;
            let mut tag = 0;
            let mut mask = 0;
            // SAFETY: entry belongs to the live ACL and both output buffers are valid.
            unsafe {
                ensure!(acl_get_tag_type(entry, &mut tag) == 0, INSPECT_ERROR);
                if tag == ACL_EXTENDED_DENY {
                    continue;
                }
                ensure!(tag == ACL_EXTENDED_ALLOW, INSPECT_ERROR);
                ensure!(
                    acl_get_permset_mask_np(entry, &mut mask) == 0,
                    INSPECT_ERROR
                );
            }
            if mask & restricted == 0 {
                continue;
            }
            let mut owner_uuid = [0; 16];
            // SAFETY: entry is live, and Darwin writes a UUID into the 16-byte buffer.
            let qualifier = unsafe {
                ensure!(
                    mbr_uid_to_uuid(owner, owner_uuid.as_mut_ptr()) == 0,
                    INSPECT_ERROR
                );
                NonNull::new(acl_get_qualifier(entry))
            }
            .map(Allocation)
            .context(INSPECT_ERROR)?;
            // SAFETY: an allow entry's qualifier is a UUID allocated by the ACL API.
            let grantee = unsafe { qualifier.0.cast::<[u8; 16]>().as_ref() };
            ensure!(
                grantee == &owner_uuid,
                "Remove non-owner access from private storage ACLs."
            );
        }
    }
}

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
            let private = ancestor == path;
            if private {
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
            #[cfg(target_os = "macos")]
            macos_acl::check(ancestor, info.uid(), private)?;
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    fn add_acl(path: &Path, entry: &str) {
        assert!(
            Command::new("/bin/chmod")
                .args(["+a", entry])
                .arg(path)
                .output()
                .unwrap()
                .status
                .success(),
            "Cannot add the test ACL."
        );
    }

    #[test]
    fn macos_private_file_rejects_non_owner_allows_but_accepts_denies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("plan");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let owner = nix::unistd::User::from_uid(nix::unistd::geteuid())
            .unwrap()
            .unwrap();
        add_acl(&path, "everyone deny write");
        add_acl(&path, &format!("user:{} allow read", owner.name));
        assert!(open_plan(&path).is_ok());
        add_acl(&path, "everyone allow read");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let error = open_plan(&path).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Remove non-owner access from private storage ACLs."
        );
    }

    #[test]
    fn macos_private_directories_reject_access_and_unsafe_ancestor_acls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        add_acl(&path, "everyone allow list");
        assert!(directory(&path, false).is_err());
        let child = path.join("state");
        assert!(directory(&child, true).is_ok());
        add_acl(&path, "everyone allow add_file");
        let error = directory(&child, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Remove non-owner access from private storage ACLs."
        );
    }
}
