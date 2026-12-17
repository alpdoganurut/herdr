//! Fork (sidecar health): what a stuck browser sidecar was doing, captured before herdr kills
//! it (a stack sample and its open files where the platform has them:
//! `platform::process_diagnostic_commands`). One bounded file per capture under
//! `<browser home>/diagnostics/`, the newest few kept.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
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
    if pid == 0 {
        return None;
    }
    let dir = home.join(DIAGNOSTICS_DIR);
    let stem = format!("{what}-{}-{pid}", super::unix_now());
    let sample_file = dir.join(format!("{stem}.sample"));
    let commands = crate::platform::process_diagnostic_commands(pid, &sample_file);
    capture_with(
        &dir,
        &stem,
        what,
        &format!("herdr {what} diagnostics, pid {pid}: {reason}"),
        &commands,
        &sample_file,
        Limits::default(),
    )
}

/// How long one command may run and how large a capture file may grow.
#[derive(Debug, Clone, Copy)]
struct Limits {
    command: Duration,
    file: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            command: COMMAND_LIMIT,
            file: FILE_CAP,
        }
    }
}

/// [`capture`] with its commands, the file a command writes its own report to (folded into
/// the capture, then removed) and its limits given.
fn capture_with(
    dir: &Path,
    stem: &str,
    what: &str,
    header: &str,
    commands: &[crate::platform::DiagnosticCommand],
    side_file: &Path,
    limits: Limits,
) -> Option<PathBuf> {
    if commands.is_empty() {
        return None;
    }
    fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("{stem}.txt"));
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
        .ok()?;
    let _ = writeln!(file, "{header}");
    for command in commands {
        let _ = writeln!(
            file,
            "\n== {}: {} {} ==",
            command.label,
            command.program,
            command.args.join(" ")
        );
        let _ = file.flush();
        if let Some(note) = run_bounded(&file, command.program, &command.args, limits.command) {
            let _ = writeln!(file, "({note})");
        }
    }
    // a report a command wrote to a file of its own (macOS sample's -file)
    if let Ok(mut side) = File::open(side_file) {
        let _ = writeln!(file, "\n== {} ==", side_file.display());
        let _ = std::io::copy(&mut (&mut side).take(limits.file), &mut file);
        let _ = fs::remove_file(side_file);
    }
    if file.metadata().is_ok_and(|meta| meta.len() > limits.file) {
        let _ = file.set_len(limits.file);
        let _ = file.seek(SeekFrom::End(0));
        let _ = writeln!(file, "\n(cut at {} bytes)", limits.file);
    }
    drop(file);
    prune(dir, what);
    Some(path)
}

/// Run `program` with its output appended to `file`, for at most `limit`; a note when it
/// could not run or was cut.
fn run_bounded(file: &File, program: &str, args: &[String], limit: Duration) -> Option<String> {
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
            Ok(None) if started.elapsed() >= limit => {
                // our own child: stop it, the capture goes on
                let _ = child.kill();
                let _ = child.wait();
                return Some(format!("cut after {} ms", limit.as_millis()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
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

    #[cfg(unix)]
    #[test]
    fn a_command_past_its_limit_is_cut_and_the_file_is_capped() {
        use crate::platform::DiagnosticCommand;
        let dir = std::env::temp_dir().join(format!(
            "herdr-diag-limits-{}-{}",
            std::process::id(),
            super::super::unix_now()
        ));
        let side = dir.join("t.sample");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&side, "side report\n").unwrap();
        let commands = [
            DiagnosticCommand::new("slow", "/bin/sleep", &["5"]),
            DiagnosticCommand::new(
                "loud",
                "/bin/sh",
                &["-c", "head -c 5000 /dev/zero | tr '\\0' x"],
            ),
        ];
        let started = Instant::now();
        let path = capture_with(
            &dir,
            "sidecar-1-2",
            "sidecar",
            "header",
            &commands,
            &side,
            Limits {
                command: Duration::from_millis(200),
                file: 1000,
            },
        )
        .expect("captured");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the slow command was cut"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("header\n\n== slow: /bin/sleep 5 =="),
            "{text}"
        );
        assert!(text.contains("(cut after 200 ms)"), "{text}");
        assert!(text.ends_with("(cut at 1000 bytes)\n"), "{text}");
        assert!(fs::metadata(&path).unwrap().len() < 1100);
        assert!(!side.exists(), "the side report is folded in and removed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pid_of_zero_is_never_captured() {
        let dir = std::env::temp_dir().join("herdr-diag-zero");
        assert!(capture(&dir, "sidecar", 0, "test").is_none());
        assert!(!dir.join(DIAGNOSTICS_DIR).exists());
    }
}
