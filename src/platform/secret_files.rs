//! Fork (external sources): small secret files (a registered source's
//! token): opened without following a symlink and without blocking (a FIFO
//! answers at once), checked on the open handle (a regular file, owned by
//! this user, readable by nobody else) before it is read; created `O_EXCL`
//! mode 0600 in directories created 0700. Elsewhere than Unix the checks
//! are what the platform offers: a regular file, no owner or mode check.

use std::io;
use std::path::Path;

/// Why a secret file cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecretFileError {
    Missing,
    /// A symbolic link (never followed).
    Symlink,
    /// Not a regular file (a FIFO, a directory, a device).
    NotRegular,
    /// Owned by another user.
    NotOwner,
    /// Group or others may read or write it.
    Insecure,
    Io(String),
}

#[cfg(unix)]
fn io_error(err: io::Error) -> SecretFileError {
    match err.raw_os_error() {
        Some(libc::ELOOP) => SecretFileError::Symlink,
        _ if err.kind() == io::ErrorKind::NotFound => SecretFileError::Missing,
        _ => SecretFileError::Io(err.to_string()),
    }
}

/// Open the secret file at `path` for reading after the checks above.
#[cfg(unix)]
pub(crate) fn open_secret_file(path: &Path) -> Result<std::fs::File, SecretFileError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(io_error)?;
    let meta = file.metadata().map_err(io_error)?;
    if !meta.file_type().is_file() {
        return Err(SecretFileError::NotRegular);
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me {
        return Err(SecretFileError::NotOwner);
    }
    if meta.mode() & 0o077 != 0 {
        return Err(SecretFileError::Insecure);
    }
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn open_secret_file(path: &Path) -> Result<std::fs::File, SecretFileError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(SecretFileError::Symlink),
        Ok(meta) if !meta.is_file() => return Err(SecretFileError::NotRegular),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(SecretFileError::Missing),
        Err(err) => return Err(SecretFileError::Io(err.to_string())),
    }
    std::fs::File::open(path).map_err(|err| SecretFileError::Io(err.to_string()))
}

/// Create `dir` and its missing parents (0700 on Unix).
#[cfg(unix)]
pub(crate) fn create_secret_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
pub(crate) fn create_secret_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Make `dir` private (0700 on Unix).
#[cfg(unix)]
pub(crate) fn tighten_secret_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
pub(crate) fn tighten_secret_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// Create a new secret file (`O_EXCL`, never through a symlink; 0600 on
/// Unix).
#[cfg(unix)]
pub(crate) fn create_secret_file(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn create_secret_file(path: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// `N` bytes from the system's random source.
#[cfg(unix)]
pub(crate) fn random_secret_bytes<const N: usize>() -> io::Result<[u8; N]> {
    use std::io::Read;
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Without `/dev/urandom`: std's per-process random hash keys (seeded from
/// the OS) mixed with the clock, a round and the process id, through
/// SHA-256 (a weaker source; documented in docs/fork/CONFIG.md).
#[cfg(not(unix))]
pub(crate) fn random_secret_bytes<const N: usize>() -> io::Result<[u8; N]> {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    let mut bytes = [0u8; N];
    let mut filled = 0;
    let mut round = 0u64;
    while filled < N {
        let mut hasher = Sha256::new();
        for part in 0u64..8 {
            let mut keyed = std::collections::hash_map::RandomState::new().build_hasher();
            keyed.write_u64(round);
            keyed.write_u64(part);
            keyed.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
            );
            keyed.write_u32(std::process::id());
            hasher.update(keyed.finish().to_le_bytes());
        }
        let digest = hasher.finalize();
        let take = (N - filled).min(digest.len());
        bytes[filled..filled + take].copy_from_slice(&digest[..take]);
        filled += take;
        round += 1;
    }
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-secret-files-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_fifo_a_symlink_or_an_open_file_is_refused_without_blocking() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("open");
        let fifo = dir.join("fifo.token");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert_eq!(
            open_secret_file(&fifo).err(),
            Some(SecretFileError::NotRegular)
        );
        let real = dir.join("real.token");
        std::fs::write(&real, "x").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(open_secret_file(&real).is_ok());
        let link = dir.join("link.token");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(
            open_secret_file(&link).err(),
            Some(SecretFileError::Symlink)
        );
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(
            open_secret_file(&real).err(),
            Some(SecretFileError::Insecure)
        );
        assert_eq!(
            open_secret_file(&dir.join("none")).err(),
            Some(SecretFileError::Missing)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
