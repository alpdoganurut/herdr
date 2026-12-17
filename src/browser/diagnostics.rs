//! Fork (sidecar health): what a stuck browser sidecar was doing, captured before herdr kills
//! it (a stack sample and its open files where the platform has them:
//! `platform::process_diagnostic_commands`). One bounded file per capture under
//! `<browser home>/diagnostics/`, the newest few kept.

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The directory under the browser home.
pub const DIAGNOSTICS_DIR: &str = "diagnostics";
/// Captures kept (older ones are removed).
const KEEP: usize = 10;
/// A capture file is cut at this size.
const FILE_CAP: u64 = 1024 * 1024;
/// The longest one command may run (`sample` takes 3 s).
const COMMAND_LIMIT: Duration = Duration::from_secs(10);

/// Capture what describes process `pid` (`what`: a file name part, `reason`: the header) into
/// a new file under `home/diagnostics/`; its path, or `None` when nothing could be written or
/// this platform has no diagnostics. Blocks for a few seconds: never on a lock or the App lane.
pub fn capture(home: &Path, what: &str, pid: u32, reason: &str) -> Option<PathBuf> {
    let commands = crate::platform::process_diagnostic_commands(pid);
    if commands.is_empty() || pid == 0 {
        return None;
    }
    let dir = home.join(DIAGNOSTICS_DIR);
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{what}-{}-{pid}.txt", super::unix_now()));
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
        .ok()?;
    let _ = writeln!(file, "herdr {what} diagnostics, pid {pid}: {reason}");
    for command in commands {
        let _ = writeln!(
            file,
            "\n== {} {} ==",
            command.program,
            command.args.join(" ")
        );
        let _ = file.flush();
        if let Some(note) = run_bounded(&file, command.program, &command.args) {
            let _ = writeln!(file, "({note})");
        }
    }
    if file.metadata().is_ok_and(|meta| meta.len() > FILE_CAP) {
        let _ = file.set_len(FILE_CAP);
        let _ = file.seek(SeekFrom::End(0));
        let _ = writeln!(file, "\n(cut at {FILE_CAP} bytes)");
    }
    drop(file);
    prune(&dir, what);
    Some(path)
}

/// Run `program` with its output appended to `file`, for at most [`COMMAND_LIMIT`]; a note
/// when it could not run or was cut.
fn run_bounded(file: &File, program: &str, args: &[String]) -> Option<String> {
    let out = file.try_clone().ok()?;
    let err = file.try_clone().ok()?;
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
    {
        Ok(child) => child,
        Err(err) => return Some(format!("not run: {err}")),
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return None,
            Ok(None) if started.elapsed() >= COMMAND_LIMIT => {
                // our own child: stop it, the capture goes on
                let _ = child.kill();
                let _ = child.wait();
                return Some(format!("cut after {} s", COMMAND_LIMIT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(err) => return Some(format!("wait failed: {err}")),
        }
    }
}

/// Keep the newest [`KEEP`] captures of `what`.
fn prune(dir: &Path, what: &str) {
    let prefix = format!("{what}-");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    if files.len() <= KEEP {
        return;
    }
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in files.into_iter().skip(KEEP) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_are_pruned_to_the_newest_few() {
        let dir = std::env::temp_dir().join(format!(
            "herdr-diag-prune-{}-{}",
            std::process::id(),
            super::super::unix_now()
        ));
        fs::create_dir_all(&dir).unwrap();
        for i in 0..(KEEP + 3) {
            fs::write(dir.join(format!("sidecar-{i}.txt")), "x").unwrap();
            // distinct modification times
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::write(dir.join("other-1.txt"), "x").unwrap();
        prune(&dir, "sidecar");
        let left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            left.iter().filter(|n| n.starts_with("sidecar-")).count(),
            KEEP
        );
        assert!(left.contains(&"other-1.txt".to_string()), "{left:?}");
        assert!(!left.contains(&"sidecar-0.txt".to_string()), "{left:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pid_of_zero_is_never_captured() {
        let dir = std::env::temp_dir().join("herdr-diag-zero");
        assert!(capture(&dir, "sidecar", 0, "test").is_none());
        assert!(!dir.join(DIAGNOSTICS_DIR).exists());
    }
}
