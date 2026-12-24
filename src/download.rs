//! `p2cli get`: find the files behind each path, then download them one by
//! one. Each file is its own library call, so a retry goes back to that file
//! only and one bad file does not stop the rest.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use console::style;

use crate::client::{Client, DownloadOptions, Error};
use crate::retry::RetryLog;
use crate::ui::{self, Mode, Outcome, Screen};

const MAX_DEPTH: usize = 64;

#[derive(Debug, PartialEq, Eq)]
struct RemoteFile {
    remote: String,
    /// The path shown and, under the destination, written to.
    local: PathBuf,
    size: u64,
}

pub struct Job<'a> {
    pub paths: &'a [String],
    pub dest: &'a Path,
    pub options: DownloadOptions,
    pub retries: u32,
    pub retry_window: Duration,
    pub mode: Mode,
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    AllDone,
    SomeFailed,
    Stopped,
}

pub fn run(client: &mut Client, job: &Job, stop: &Arc<AtomicBool>) -> Result<End, String> {
    let mut files = Vec::new();
    for path in job.paths {
        let remote = path.trim_matches('/');
        let shown = if remote.is_empty() { "/" } else { remote };
        find_files(client, remote, &mut files).map_err(|e| format!("{}: {e}", ui::clean(shown)))?;
    }
    check_targets(&files)?;
    if stop.load(Ordering::Relaxed) {
        return Ok(End::Stopped);
    }

    let bytes = files.iter().map(|f| f.size).sum();
    let title = match job.paths {
        [one] => one.trim_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("/"),
        _ => "Downloading",
    };
    let mut screen = Screen::new(job.mode, files.len(), bytes);
    screen.header(title, bytes, job.dest);

    let started = Instant::now();
    let (mut received, mut receiving) = (0, Duration::ZERO);
    let (mut present, mut failed, mut stopped) = (0, 0, false);
    for file in &files {
        match fetch(client, job, file, &screen, stop) {
            Fetched::Done(outcome, bytes, time) => {
                received += bytes;
                receiving += time;
                present += usize::from(outcome == Outcome::AlreadyThere);
                screen.finish_file(file.size, true);
            }
            Fetched::Failed => {
                failed += 1;
                screen.finish_file(file.size, false);
            }
            Fetched::Stopped => {
                stopped = true;
                break;
            }
        }
    }
    screen.close();

    if stopped {
        if job.mode != Mode::Quiet {
            eprintln!("Stopped. Run the same command again to continue.");
        }
        return Ok(End::Stopped);
    }
    let took = started.elapsed();
    if failed > 0 {
        ui::error(&format!(
            "{} of {} failed. Run the same command again to retry.",
            failed,
            ui::count(files.len(), "file")
        ));
        return Ok(End::SomeFailed);
    }
    if job.mode != Mode::Quiet {
        let mut notes = vec![format!("{} in {}", ui::count(files.len(), "file"), ui::duration(took))];
        if present > 0 {
            notes.push(format!("{present} already there"));
        }
        if received > 0 {
            notes.push(format!("{} received", ui::size(received)));
            notes.extend(ui::speed(received, receiving));
        }
        eprintln!("{} {}", style("Done").for_stderr().green().bold(), notes.join(" · "));
    }
    Ok(End::AllDone)
}

enum Fetched {
    /// How it ended, the bytes received, and the time that took.
    Done(Outcome, u64, Duration),
    Failed,
    Stopped,
}

fn fetch(client: &mut Client, job: &Job, file: &RemoteFile, screen: &Screen, stop: &AtomicBool) -> Fetched {
    let mut view = screen.start_file(&file.local.to_string_lossy(), file.size);
    let mut log = RetryLog::new(job.retries, job.retry_window);
    let target = job.dest.join(&file.local);
    let dir = target.parent().unwrap_or(job.dest);
    loop {
        let result = client.download_file(&file.remote, dir, job.options, |progress| {
            view.update(progress);
            !stop.load(Ordering::Relaxed)
        });
        let error = match result {
            Ok(()) => {
                let received = view.received();
                let receiving = view.receiving();
                return Fetched::Done(view.succeed(), received, receiving);
            }
            Err(e) => e,
        };
        if error.is_abort() || stop.load(Ordering::Relaxed) {
            view.stopped();
            return Fetched::Stopped;
        }
        let wait = if error.is_retryable() { log.fail(Instant::now()) } else { None };
        let Some(wait) = wait else {
            view.fail(&error.to_string());
            return Fetched::Failed;
        };
        view.waiting(&error.to_string(), wait, log.count(), job.retries);
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if stop.load(Ordering::Relaxed) {
                view.stopped();
                return Fetched::Stopped;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Add the file at `remote`, or every file under it, to `out`. A folder keeps
/// its own name locally; the shared root ("") has none.
fn find_files(client: &mut Client, remote: &str, out: &mut Vec<RemoteFile>) -> Result<(), String> {
    let (parent, name) = remote.rsplit_once('/').unwrap_or(("", remote));
    if !remote.is_empty() && !is_safe_name(name) {
        return Err("not a valid path".to_owned());
    }
    match client.list(remote) {
        Ok(entries) => walk(client, remote, Path::new(name), entries, 0, out),
        // The server refuses to list a file, which is how the two differ.
        Err(e) if e.is_not_a_folder() && !remote.is_empty() => {
            let siblings = client.list(parent).map_err(|e| missing_or(e, "not found on the server"))?;
            let file = siblings.into_iter().find(|e| !e.is_dir && e.name == name);
            let size = file.ok_or("not found on the server")?.size;
            out.push(RemoteFile { remote: remote.to_owned(), local: PathBuf::from(name), size });
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn missing_or(e: Error, text: &str) -> String {
    if e.is_not_a_folder() { text.to_owned() } else { e.to_string() }
}

fn walk(
    client: &mut Client,
    remote: &str,
    local: &Path,
    entries: Vec<crate::client::Entry>,
    depth: usize,
    out: &mut Vec<RemoteFile>,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("the folders are nested too deep".to_owned());
    }
    for entry in entries {
        // A name like "../x" would be written outside the destination.
        if !is_safe_name(&entry.name) {
            return Err(format!("the server sent an unsafe file name: '{}'", ui::clean(&entry.name)));
        }
        let child = if remote.is_empty() { entry.name.clone() } else { format!("{remote}/{}", entry.name) };
        let local = local.join(&entry.name);
        if entry.is_dir {
            let entries = client.list(&child).map_err(|e| e.to_string())?;
            walk(client, &child, &local, entries, depth + 1, out)?;
        } else {
            out.push(RemoteFile { remote: child, local, size: entry.size });
        }
    }
    Ok(())
}

fn is_safe_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

/// Two remote files with one local path would overwrite each other.
fn check_targets(files: &[RemoteFile]) -> Result<(), String> {
    let mut seen = HashSet::new();
    match files.iter().find(|f| !seen.insert(&f.local)) {
        Some(f) => Err(format!(
            "two of these paths would both be saved as '{}'. Download them separately, into different folders.",
            ui::clean(&f.local.to_string_lossy())
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_names() {
        for name in ["", ".", "..", "../x", "/etc/passwd", "a/b"] {
            assert!(!is_safe_name(name), "{name}");
        }
        for name in ["a", "..a", "ep 01 ção.mkv", "-x"] {
            assert!(is_safe_name(name), "{name}");
        }
    }

    #[test]
    fn same_local_path_twice() {
        let file = |remote: &str| RemoteFile { remote: remote.into(), local: "x.bin".into(), size: 1 };
        assert!(check_targets(&[file("a/x.bin")]).is_ok());
        assert!(check_targets(&[file("a/x.bin"), file("b/x.bin")]).unwrap_err().contains("x.bin"));
    }
}
