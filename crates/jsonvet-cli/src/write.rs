//! Replacing a file safely, for `--fix` and `jsonvet fmt`.

use std::fs::{File, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::messages;

/// Replace the file `path` leads to with `text`: write a temporary file beside it, give it the
/// file's owner and group (each where the process may) and permissions, then rename it over the
/// file, so a crash leaves the old text or the new one and never half of either. A symlink is
/// followed and stays a symlink. A hard link to the file is not followed: the other names keep
/// the old text. A file the user may not write is refused, as the rename would replace it anyway.
/// The error is a message ready to show.
pub(crate) fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let failed = |e: io::Error| messages::fill("write.failed", &[("error", &e.to_string())]);
    let target = std::fs::canonicalize(path).map_err(failed)?;
    let metadata = std::fs::metadata(&target).map_err(failed)?;
    let permissions = metadata.permissions();
    let read_only = || messages::text("write.read-only").to_owned();
    // On Unix `readonly` means no write bit for anyone, which still stops root. Whether this user
    // may write the file only an open for writing tells; on a FIFO that open would block.
    if permissions.readonly() {
        return Err(read_only());
    }
    if metadata.is_file() {
        match OpenOptions::new().write(true).open(&target) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(read_only()),
            Err(e) => return Err(failed(e)),
            Ok(_) => {}
        }
    }
    let (mut file, temp) = temp_beside(&target, &permissions).map_err(failed)?;
    let write = || -> io::Result<()> {
        file.write_all(text.as_bytes())?;
        // Root fixing another user's file would otherwise own the new one. Others may not chown
        // to the owner, but may to a group they are in, as for a group-shared file: so on a
        // refusal try the group alone, and a second refusal is no failure. This goes before the
        // mode, which chown clears setuid and setgid bits from.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt as _, fchown};
            if fchown(&file, Some(metadata.uid()), Some(metadata.gid())).is_err() {
                let _ = fchown(&file, None, Some(metadata.gid()));
            }
        }
        file.set_permissions(permissions)?;
        file.sync_all()?;
        std::fs::rename(&temp, &target)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        failed(e)
    })
}

/// A new, empty file beside `target`, and its path. On Unix it is created with `permissions`
/// already, so no one else can read the new text before they are set.
fn temp_beside(target: &Path, permissions: &Permissions) -> io::Result<(File, PathBuf)> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // The umask can narrow this; `set_permissions` later restores the rest.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(
        &mut options,
        std::os::unix::fs::PermissionsExt::mode(permissions) & 0o777,
    );
    #[cfg(not(unix))]
    let _ = permissions;
    // A name taken by another process is never ours to remove: try the next one.
    let mut tries = 0;
    loop {
        let temp = target.with_file_name(format!(
            ".{name}.jsonvet-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match options.open(&temp) {
            Ok(file) => return Ok((file, temp)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 8 => tries += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{temp_beside, write_atomically};

    /// The new file keeps the old file's group, which any member of that group may set. The
    /// owner needs root, so it is checked by hand.
    #[test]
    fn the_replacement_keeps_the_files_group() {
        use std::os::unix::fs::{MetadataExt, chown};
        let id = std::process::Command::new("id").arg("-G").output();
        let own = std::fs::metadata(".").expect("metadata").gid();
        let other = id.ok().and_then(|out| {
            String::from_utf8(out.stdout)
                .ok()?
                .split_whitespace()
                .filter_map(|gid| gid.parse::<u32>().ok())
                .find(|&gid| gid != own)
        });
        let Some(other) = other else {
            return; // a user in one group cannot tell the groups apart
        };
        let dir = std::env::temp_dir().join(format!("jsonvet-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let target = dir.join("a.json");
        std::fs::write(&target, "{}").expect("written");
        chown(&target, None, Some(other)).expect("a group the user is in");
        write_atomically(&target, "[]").expect("replaced");
        let gid = std::fs::metadata(&target).expect("metadata").gid();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(gid, other);
    }

    /// A file its owner may not write is refused and keeps its text, even when its group and
    /// others may write it.
    #[test]
    fn a_file_the_user_cannot_write_is_refused() {
        let dir = std::env::temp_dir().join(format!("jsonvet-denied-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let target = dir.join("a.json");
        std::fs::write(&target, "{}").expect("written");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o464))
            .expect("permissions set");
        // Root may write any file, so it cannot tell.
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .is_ok();
        let got = write_atomically(&target, "[]");
        let text = std::fs::read_to_string(&target).expect("read");
        let _ = std::fs::remove_dir_all(&dir);
        if !writable {
            assert_eq!(got, Err("the file is read-only".to_owned()));
            assert_eq!(text, "{}");
        }
    }

    /// A file only its owner may read gets a temporary file only its owner may read, from the
    /// start, so its new text is never readable by others.
    #[test]
    fn the_temporary_file_starts_with_the_files_permissions() {
        let dir = std::env::temp_dir().join(format!("jsonvet-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let target = dir.join("secret.json");
        std::fs::write(&target, "{}").expect("written");
        let private = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&target, private.clone()).expect("permissions set");
        let (file, temp) = temp_beside(&target, &private).expect("a temporary file");
        let mode = file.metadata().expect("metadata").permissions().mode();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(mode & 0o777, 0o600);
        assert!(temp.starts_with(&dir));
    }
}
