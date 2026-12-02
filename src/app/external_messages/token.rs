//! A registered source's token file: created and rotated by `herdr message
//! token <source> [--rotate]` (the user's command, in the CLI process), read
//! and compared by the server on every call. The token never leaves the
//! file except as the caller's request parameter; nothing prints it.
//!
//! The file work is the platform's (src/platform/secret_files.rs): read
//! without following a symlink and without blocking, only a regular file
//! owned by this user that nobody else may read (Unix); created `O_EXCL`
//! mode 0600 in directories created 0700, rotated through a 0600 temp file
//! renamed over it. A symlink is refused both ways.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::platform::SecretFileError;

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
    File(SecretFileError),
    /// Empty or shorter than [`MIN_TOKEN_CHARS`].
    TooShort,
}

impl TokenFileError {
    /// The server's log detail (never sent to the caller, which only hears
    /// `bad_token`; the CLI shows it for the file it read itself).
    pub(crate) fn detail(&self) -> String {
        match self {
            Self::File(SecretFileError::Missing) => {
                "token file missing (run herdr message token <source>)".into()
            }
            Self::File(SecretFileError::Symlink) => "token file is a symbolic link".into(),
            Self::File(SecretFileError::NotRegular) => "token file is not a regular file".into(),
            Self::File(SecretFileError::NotOwner) => "token file belongs to another user".into(),
            Self::File(SecretFileError::Insecure) => {
                "token file is readable by group or others (chmod 600)".into()
            }
            Self::File(SecretFileError::Io(err)) => format!("token file unreadable: {err}"),
            Self::TooShort => format!("token file holds fewer than {MIN_TOKEN_CHARS} characters"),
        }
    }
}

/// The token in `path`, trimmed.
pub(crate) fn read_token(path: &Path) -> Result<String, TokenFileError> {
    let file = crate::platform::open_secret_file(path).map_err(TokenFileError::File)?;
    let mut text = String::new();
    file.take(MAX_TOKEN_FILE_BYTES)
        .read_to_string(&mut text)
        .map_err(|err| TokenFileError::File(SecretFileError::Io(err.to_string())))?;
    let token = text.trim().to_string();
    if token.chars().count() < MIN_TOKEN_CHARS {
        return Err(TokenFileError::TooShort);
    }
    Ok(token)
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
/// default `<config dir>/sources`): made 0700 on Unix. A symlink at `path`
/// (dangling or not) is refused.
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
    crate::platform::create_secret_dir(&parent)?;
    if let Some(dir) = private_dir.filter(|dir| *dir == parent) {
        crate::platform::tighten_secret_dir(dir)?;
    }
    let existing = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the token file is a symbolic link; point token_file at the real file",
            ))
        }
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the token file path is not a regular file",
            ))
        }
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => return Err(err),
    };
    if existing && !rotate {
        return Ok(TokenWrite::Kept);
    }
    let token = new_token()?;
    if !existing {
        match crate::platform::create_secret_file(path) {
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
        let mut file = crate::platform::create_secret_file(&tmp)?;
        file.write_all(format!("{token}\n").as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map(|()| TokenWrite::Rotated)
}

/// A new token: [`TOKEN_BYTES`] random bytes as hex.
fn new_token() -> io::Result<String> {
    let bytes = crate::platform::random_secret_bytes::<TOKEN_BYTES>()?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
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
    fn a_group_readable_short_or_symlinked_token_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("insecure");
        let path = root.join("open.token");
        std::fs::write(&path, "a".repeat(64)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            read_token(&path),
            Err(TokenFileError::File(SecretFileError::Insecure))
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token(&path).unwrap(), "a".repeat(64));
        std::fs::write(&path, "short\n").unwrap();
        assert_eq!(read_token(&path), Err(TokenFileError::TooShort));
        assert_eq!(
            read_token(&root.join("none.token")),
            Err(TokenFileError::File(SecretFileError::Missing))
        );
        // A dangling symlink is neither kept nor written through.
        let link = root.join("dangling.token");
        std::os::unix::fs::symlink(root.join("elsewhere"), &link).unwrap();
        assert!(write_token(&link, false, None).is_err());
        assert!(write_token(&link, true, None).is_err());
        assert!(!root.join("elsewhere").exists());
        assert_eq!(
            read_token(&link),
            Err(TokenFileError::File(SecretFileError::Symlink))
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
