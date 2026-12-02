//! A registered source's token file: created and rotated by `herdr message
//! token <source> [--rotate]` (the user's command, in the CLI process), read
//! and compared by the server on every call. The token never leaves the
//! file except as the caller's request parameter; nothing prints it.
//!
//! On Unix the file is created mode 0600 (`O_EXCL`, or a 0600 temp file
//! renamed over it for a rotation) in a directory created 0700, and the
//! server refuses a token file that group or others can read. Elsewhere the
//! modes are the platform's defaults.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Random bytes in a token (hex: twice as many characters).
const TOKEN_BYTES: usize = 32;
/// The shortest token the server accepts (a hand-written file holding a
/// short word is refused, never compared).
pub(crate) const MIN_TOKEN_CHARS: usize = 32;
/// The largest token file the server reads.
const MAX_TOKEN_FILE_BYTES: u64 = 4096;

/// Why a token file cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokenFileError {
    Missing,
    Unreadable(String),
    /// Group or others may read it (Unix).
    Insecure,
    /// Empty or shorter than [`MIN_TOKEN_CHARS`].
    TooShort,
}

impl TokenFileError {
    /// The server's log detail (never sent to the caller, which only hears
    /// `bad_token`).
    pub(crate) fn detail(&self) -> String {
        match self {
            Self::Missing => "token file missing (run herdr message token <source>)".into(),
            Self::Unreadable(err) => format!("token file unreadable: {err}"),
            Self::Insecure => "token file is readable by group or others (chmod 600)".into(),
            Self::TooShort => format!("token file holds fewer than {MIN_TOKEN_CHARS} characters"),
        }
    }
}

/// The token in `path`, trimmed.
pub(crate) fn read_token(path: &Path) -> Result<String, TokenFileError> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(TokenFileError::Missing),
        Err(err) => return Err(TokenFileError::Unreadable(err.to_string())),
    };
    let meta = file
        .metadata()
        .map_err(|err| TokenFileError::Unreadable(err.to_string()))?;
    if !meta.is_file() {
        return Err(TokenFileError::Unreadable("not a regular file".into()));
    }
    if !private_mode(&meta) {
        return Err(TokenFileError::Insecure);
    }
    let mut text = String::new();
    file.take(MAX_TOKEN_FILE_BYTES)
        .read_to_string(&mut text)
        .map_err(|err| TokenFileError::Unreadable(err.to_string()))?;
    let token = text.trim().to_string();
    if token.chars().count() < MIN_TOKEN_CHARS {
        return Err(TokenFileError::TooShort);
    }
    Ok(token)
}

#[cfg(unix)]
fn private_mode(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn private_mode(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Whether `presented` is `expected`, in time independent of where they
/// differ: both are hashed and the digests compared byte by byte without
/// an early exit. An empty or short `expected` never matches.
pub(crate) fn tokens_match(expected: &str, presented: &str) -> bool {
    use sha2::{Digest, Sha256};
    if expected.chars().count() < MIN_TOKEN_CHARS {
        return false;
    }
    let left = Sha256::digest(expected.trim().as_bytes());
    let right = Sha256::digest(presented.trim().as_bytes());
    left.iter()
        .zip(right.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// What [`write_token`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenWrite {
    Created,
    Rotated,
    /// The file exists and `rotate` was not asked: left as it is.
    Kept,
}

/// Create the token file at `path` (a new random token), or replace its
/// token when `rotate`. `private_dir` is a directory herdr owns (the
/// default `<config dir>/sources`): tightened to 0700 on Unix.
pub(crate) fn write_token(
    path: &Path,
    rotate: bool,
    private_dir: Option<&Path>,
) -> io::Result<TokenWrite> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    create_private_dir(&parent)?;
    if let Some(dir) = private_dir.filter(|dir| *dir == parent) {
        tighten_dir(dir)?;
    }
    let exists = path.exists();
    if exists && !rotate {
        return Ok(TokenWrite::Kept);
    }
    let token = new_token()?;
    if !exists {
        match create_private_file(path) {
            Ok(mut file) => {
                file.write_all(format!("{token}\n").as_bytes())?;
                file.sync_all()?;
                return Ok(TokenWrite::Created);
            }
            // Created by someone else in between: rotate only when asked.
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && !rotate => {
                return Ok(TokenWrite::Kept)
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "token".into());
    let tmp = parent.join(format!(".{file_name}.tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut file = create_private_file(&tmp)?;
        file.write_all(format!("{token}\n").as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map(|()| TokenWrite::Rotated)
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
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
fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn tighten_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn tighten_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// A new token: [`TOKEN_BYTES`] random bytes as hex.
fn new_token() -> io::Result<String> {
    let bytes = random_bytes()?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(unix)]
fn random_bytes() -> io::Result<[u8; TOKEN_BYTES]> {
    let mut bytes = [0u8; TOKEN_BYTES];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Without `/dev/urandom`: std's per-process random hash keys (seeded from
/// the OS) mixed with the clock, a counter and the process id, through
/// SHA-256.
#[cfg(not(unix))]
fn random_bytes() -> io::Result<[u8; TOKEN_BYTES]> {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = Sha256::new();
    for round in 0u64..8 {
        let mut keyed = std::collections::hash_map::RandomState::new().build_hasher();
        keyed.write_u64(round);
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
    let mut bytes = [0u8; TOKEN_BYTES];
    bytes.copy_from_slice(&digest[..TOKEN_BYTES]);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-source-token-{name}-{}-{}",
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
    fn create_keeps_and_rotates_a_private_token() {
        let root = temp_dir("rotate");
        let dir = root.join("sources");
        let path = dir.join("slack-relay.token");
        assert_eq!(
            write_token(&path, false, Some(&dir)).unwrap(),
            TokenWrite::Created
        );
        let first = read_token(&path).expect("readable");
        assert_eq!(first.len(), TOKEN_BYTES * 2);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_eq!(
            write_token(&path, false, Some(&dir)).unwrap(),
            TokenWrite::Kept
        );
        assert_eq!(read_token(&path).unwrap(), first);
        assert_eq!(
            write_token(&path, true, Some(&dir)).unwrap(),
            TokenWrite::Rotated
        );
        let second = read_token(&path).unwrap();
        assert_ne!(first, second);
        assert!(tokens_match(&second, &second));
        assert!(!tokens_match(&second, &first));
        // No temp file left behind.
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["slack-relay.token".to_string()]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(&dir), 0o700);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_group_readable_or_short_token_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("insecure");
        let path = root.join("open.token");
        std::fs::write(&path, "a".repeat(64)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_token(&path), Err(TokenFileError::Insecure));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token(&path).unwrap(), "a".repeat(64));
        std::fs::write(&path, "short\n").unwrap();
        assert_eq!(read_token(&path), Err(TokenFileError::TooShort));
        assert_eq!(
            read_token(&root.join("none.token")),
            Err(TokenFileError::Missing)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_or_short_expected_token_never_matches() {
        assert!(!tokens_match("", ""));
        assert!(!tokens_match("short", "short"));
        let token = "f".repeat(64);
        assert!(tokens_match(&token, &format!(" {token}\n")));
        assert!(!tokens_match(&token, ""));
        assert!(!tokens_match(&token, &"f".repeat(63)));
    }
}
