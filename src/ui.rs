//! Everything the user sees: colors, sizes, bars, and plain log lines when
//! the output is not a terminal. Status goes to stderr, results to stdout.

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use console::{Term, style};
use indicatif::style::ProgressTracker;
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};

use crate::client::Progress;

const BAR_CHARS: &str = "━╸─";
/// How often a download reports when there is no terminal to redraw.
const LOG_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Live bars on a terminal.
    Bars,
    /// One line at a time (cron, systemd, a pipe or a log file).
    Lines,
    /// Only errors.
    Quiet,
}

impl Mode {
    pub fn detect(quiet: bool) -> Self {
        if quiet {
            Mode::Quiet
        } else if Term::stderr().is_term() {
            Mode::Bars
        } else {
            Mode::Lines
        }
    }
}

/// Remote names go to the terminal, so control characters (which could move
/// the cursor or change colors) are replaced.
pub fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // 1023.95 would print as "1024.0".
    while value >= 1023.95 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..10 if d.subsec_nanos() > 0 => format!("{:.1}s", d.as_secs_f64()),
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Average speed, or None when the time is too short to mean anything.
pub fn speed(bytes: u64, over: Duration) -> Option<String> {
    let seconds = over.as_secs_f64();
    (bytes > 0 && seconds >= 0.1).then(|| format!("{}/s", size((bytes as f64 / seconds) as u64)))
}

pub fn count(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

pub fn error(message: &str) {
    eprintln!("{} {message}", style("error:").for_stderr().red().bold());
}

pub fn warn(message: &str) {
    eprintln!("{} {message}", style("warning:").for_stderr().yellow().bold());
}

/// How one file ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Downloaded { resumed_from: u64 },
    Repaired { pieces: u64 },
    AlreadyThere,
}

/// The progress display of one `get`.
pub struct Screen {
    mode: Mode,
    bars: MultiProgress,
    /// The overall bar, only when there is more than one file.
    total: Option<ProgressBar>,
    files: usize,
    files_done: usize,
    bytes_done: u64,
}

impl Screen {
    pub fn new(mode: Mode, files: usize, bytes: u64) -> Self {
        let target = match mode {
            Mode::Bars => ProgressDrawTarget::stderr(),
            _ => ProgressDrawTarget::hidden(),
        };
        let bars = MultiProgress::with_draw_target(target);
        let total = (mode == Mode::Bars && files > 1).then(|| {
            let bar = bars.add(ProgressBar::new(bytes));
            bar.set_style(template(
                "  {msg:.bold}
    {bar:20.green/238} {percent:>3}%  {sizes}",
            ));
            bar.set_message(format!("Total  0 of {files} files"));
            bar.enable_steady_tick(Duration::from_millis(250));
            bar
        });
        Screen { mode, bars, total, files, files_done: 0, bytes_done: 0 }
    }

    pub fn header(&self, title: &str, bytes: u64, dest: &Path) {
        if self.mode == Mode::Quiet {
            return;
        }
        let dot = style("·").for_stderr().dim();
        self.print(&format!(
            "{} {dot} {} {dot} {} {} {}",
            style(clean(title)).for_stderr().bold(),
            count(self.files, "file"),
            size(bytes),
            style("→").for_stderr().dim(),
            style(dest.display()).for_stderr().cyan(),
        ));
    }

    pub fn start_file(&self, name: &str, size: u64) -> FileView<'_> {
        let name = clean(name);
        let bar = match self.mode {
            Mode::Bars => {
                let bar = ProgressBar::new(size);
                let bar = match &self.total {
                    Some(total) => self.bars.insert_before(total, bar),
                    None => self.bars.add(bar),
                };
                bar.enable_steady_tick(Duration::from_millis(100));
                bar
            }
            _ => ProgressBar::hidden(),
        };
        let mut view = FileView {
            screen: self,
            bar,
            name,
            size,
            phase: Phase::None,
            last_log: Instant::now(),
            last_bytes: 0,
            first_bytes: None,
            position: 0,
            first_at: Instant::now(),
            receiving: Duration::ZERO,
            repaired: 0,
        };
        view.enter(Phase::Connecting);
        view
    }

    pub fn finish_file(&mut self, size: u64, ok: bool) {
        self.files_done += usize::from(ok);
        self.bytes_done += size;
        if let Some(total) = &self.total {
            total.set_position(self.bytes_done);
            total.set_message(format!("Total  {} of {} files", self.files_done, self.files));
        }
    }

    /// Remove the bars, so that what comes next prints normally.
    pub fn close(&self) {
        if let Some(total) = &self.total {
            total.finish_and_clear();
        }
    }

    /// Print a line above the bars.
    fn print(&self, line: &str) {
        match self.mode {
            Mode::Bars => self.bars.suspend(|| eprintln!("{line}")),
            _ => eprintln!("{line}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    None,
    Connecting,
    Preparing,
    Downloading,
    Checking,
    Verifying,
    Repairing,
    Waiting,
}

pub struct FileView<'a> {
    screen: &'a Screen,
    bar: ProgressBar,
    name: String,
    size: u64,
    phase: Phase,
    last_log: Instant,
    last_bytes: u64,
    /// Bytes already on disk when this run first reached the file's data.
    first_bytes: Option<u64>,
    position: u64,
    /// When the first bytes came, and how long it took to get the rest.
    /// Leaves out the time the server needs to prepare the file.
    first_at: Instant,
    receiving: Duration,
    repaired: u64,
}

impl FileView<'_> {
    pub fn update(&mut self, progress: Progress) {
        match progress {
            Progress::Preparing { total: 0, .. } => self.enter(Phase::Connecting),
            Progress::Preparing { done, total } => {
                self.enter(Phase::Preparing);
                self.step(done, total);
            }
            Progress::Downloading { done } => {
                if self.first_bytes.is_none() {
                    self.first_bytes = Some(done);
                    self.first_at = Instant::now();
                }
                self.position = done;
                self.receiving = self.first_at.elapsed();
                // All bytes are here, but a resumed file is still read back
                // for its checksum, which takes a while when it is big.
                if done >= self.size {
                    self.enter(Phase::Checking);
                } else {
                    self.enter(Phase::Downloading);
                }
                self.step(done, self.size);
                if let Some(total) = &self.screen.total {
                    total.set_position(self.screen.bytes_done + done);
                }
            }
            Progress::Verifying { done, total } => {
                self.enter(Phase::Verifying);
                self.step(done, total);
            }
            Progress::Repairing { done, total } => {
                self.enter(Phase::Repairing);
                self.repaired = done;
                self.step(done, total);
            }
            Progress::Finished => {}
        }
    }

    /// Between two tries.
    pub fn waiting(&mut self, reason: &str, wait: Duration, failure: u32, limit: u32) {
        let text = format!("{} · retry {failure}/{limit} in {}s", clean(reason), wait.as_secs());
        self.enter(Phase::Waiting);
        self.bar.set_prefix(text.clone());
        if self.screen.mode == Mode::Lines {
            eprintln!("  {}: {text}", self.name);
        }
    }

    /// Bytes fetched in this run.
    pub fn received(&self) -> u64 {
        self.first_bytes.map_or(0, |first| self.position.saturating_sub(first))
    }

    /// Time spent receiving them.
    pub fn receiving(&self) -> Duration {
        self.receiving
    }

    pub fn succeed(self) -> Outcome {
        let outcome = match self.first_bytes {
            _ if self.repaired > 0 => Outcome::Repaired { pieces: self.repaired },
            Some(resumed_from) => Outcome::Downloaded { resumed_from },
            None if self.size == 0 => Outcome::Downloaded { resumed_from: 0 },
            None => Outcome::AlreadyThere,
        };
        let mut notes = vec![size(self.size)];
        match outcome {
            Outcome::Downloaded { resumed_from } => {
                notes.extend(speed(self.received(), self.receiving));
                if resumed_from > 0 {
                    notes.push(format!("resumed at {}", size(resumed_from)));
                }
            }
            Outcome::Repaired { pieces } => {
                notes.push(format!("repaired {}", count(pieces as usize, "piece")));
            }
            Outcome::AlreadyThere => notes.push("already there".to_owned()),
        }
        self.end(style("✓").for_stderr().green().bold().to_string(), &notes.join(" · "));
        outcome
    }

    pub fn fail(self, reason: &str) {
        self.bar.finish_and_clear();
        let mark = style("✗").for_stderr().red().bold();
        // Also in quiet mode: that hides progress, not errors.
        self.screen.print(&format!("  {mark} {}  {}", self.name, style(clean(reason)).for_stderr().red()));
    }

    pub fn stopped(self) {
        let note = match self.position {
            0 => "stopped".to_owned(),
            n => format!("stopped at {} of {}", size(n), size(self.size)),
        };
        self.end(style("■").for_stderr().yellow().to_string(), &note);
    }

    fn end(self, mark: String, note: &str) {
        self.bar.finish_and_clear();
        if self.screen.mode != Mode::Quiet {
            self.screen.print(&format!("  {mark} {}  {}", self.name, style(note).for_stderr().dim()));
        }
    }

    fn step(&mut self, done: u64, total: u64) {
        self.bar.set_length(total);
        self.bar.set_position(done);
        if self.screen.mode != Mode::Lines || self.last_log.elapsed() < LOG_EVERY {
            return;
        }
        let percent = (done * 100).checked_div(total).unwrap_or(100);
        let what = match self.phase {
            Phase::Preparing => "server is preparing the file",
            Phase::Verifying => "checking",
            Phase::Repairing => "repairing",
            _ => "",
        };
        let line = if what.is_empty() {
            let fresh = done.saturating_sub(self.last_bytes);
            let rate = speed(fresh, self.last_log.elapsed()).unwrap_or_else(|| "stalled".to_owned());
            format!("{percent}% · {} of {} · {rate}", size(done), size(total))
        } else {
            format!("{what} · {percent}%")
        };
        eprintln!("  {}: {line}", self.name);
        self.last_log = Instant::now();
        self.last_bytes = done;
    }

    fn enter(&mut self, phase: Phase) {
        if self.phase == phase {
            return;
        }
        self.phase = phase;
        self.last_log = Instant::now();
        self.last_bytes = self.position;
        let (color, detail, text) = match phase {
            Phase::None => return,
            Phase::Connecting => ("", "{prefix:.dim}", "connecting"),
            Phase::Waiting => ("", "{prefix:.yellow}", ""),
            Phase::Downloading => ("cyan", "{sizes}  {speed:.bold}  {left:.dim}", ""),
            Phase::Preparing => ("magenta", "{prefix:.dim}", "the server is preparing the file"),
            Phase::Checking => ("blue", "{prefix:.dim}", "verifying the checksum"),
            Phase::Verifying => ("blue", "{prefix:.dim}", "checking the copy on disk"),
            Phase::Repairing => ("yellow", "{prefix:.dim}", "fetching damaged pieces again"),
        };
        let bar = if color.is_empty() {
            String::new()
        } else {
            format!("{{bar:20.{color}/238}} {{percent:>3}}%  ")
        };
        self.bar.set_message(self.name.clone());
        self.bar.set_prefix(text);
        self.bar.set_position(self.position);
        self.bar.set_style(template(&format!("  {{spinner:.cyan}} {{wide_msg}}\n    {bar}{detail}")));
    }
}

fn template(text: &str) -> ProgressStyle {
    ProgressStyle::with_template(text)
        .expect("a valid progress template")
        .with_key("sizes", |state: &ProgressState, out: &mut dyn std::fmt::Write| {
            let _ = write!(out, "{} / {}", size(state.pos()), size(state.len().unwrap_or(0)));
        })
        .with_key("speed", Rate { samples: VecDeque::new(), show: Show::Speed })
        .with_key("left", Rate { samples: VecDeque::new(), show: Show::TimeLeft })
        .progress_chars(BAR_CHARS)
        .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ")
}

/// Speed over the last few seconds. indicatif's own counts the bytes that a
/// resumed file already had as if they had just arrived.
#[derive(Clone)]
struct Rate {
    samples: VecDeque<(Instant, u64)>,
    show: Show,
}

#[derive(Clone, Copy)]
enum Show {
    Speed,
    TimeLeft,
}

impl Rate {
    const WINDOW: Duration = Duration::from_secs(5);
    const SAMPLE_EVERY: Duration = Duration::from_millis(100);

    fn add(&mut self, now: Instant, position: u64) {
        if self.samples.back().is_some_and(|&(at, _)| now.duration_since(at) < Self::SAMPLE_EVERY) {
            return;
        }
        self.samples.push_back((now, position));
        while self.samples.len() > 2 && now.duration_since(self.samples[0].0) > Self::WINDOW {
            self.samples.pop_front();
        }
    }

    /// Bytes per second, once there is enough to tell.
    fn per_second(&self) -> Option<f64> {
        let (&(from, start), &(to, end)) = (self.samples.front()?, self.samples.back()?);
        let seconds = to.duration_since(from).as_secs_f64();
        (seconds >= 0.2).then(|| end.saturating_sub(start) as f64 / seconds)
    }
}

impl ProgressTracker for Rate {
    fn clone_box(&self) -> Box<dyn ProgressTracker> {
        Box::new(self.clone())
    }

    fn tick(&mut self, state: &ProgressState, now: Instant) {
        self.add(now, state.pos());
    }

    fn reset(&mut self, _: &ProgressState, _: Instant) {
        self.samples.clear();
    }

    fn write(&self, state: &ProgressState, out: &mut dyn std::fmt::Write) {
        let Some(rate) = self.per_second() else { return };
        let _ = match self.show {
            Show::Speed => write!(out, "{}/s", size(rate as u64)),
            Show::TimeLeft if rate < 1.0 => write!(out, "stalled"),
            Show::TimeLeft => {
                let left = state.len().unwrap_or(0).saturating_sub(state.pos()) as f64 / rate;
                write!(out, "{} left", duration(Duration::from_secs(left.min(1e9).ceil() as u64)))
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let cases = [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (20 << 20, "20.0 MiB"),
            (3 << 40, "3.0 TiB"),
        ];
        for (bytes, text) in cases {
            assert_eq!(size(bytes), text);
        }
    }

    #[test]
    fn rate_ignores_bytes_from_before() {
        let start = Instant::now();
        let mut rate = Rate { samples: VecDeque::new(), show: Show::Speed };
        rate.add(start, 5_000_000);
        assert_eq!(rate.per_second(), None);
        rate.add(start + Duration::from_secs(1), 5_001_000);
        assert_eq!(rate.per_second(), Some(1000.0));
        for s in 2..=10 {
            rate.add(start + Duration::from_secs(s), 5_001_000);
        }
        assert_eq!(rate.per_second(), Some(0.0), "a stall shows after the window");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(Duration::from_millis(1500)), "1.5s");
        assert_eq!(duration(Duration::from_secs(65)), "1m 05s");
        assert_eq!(duration(Duration::from_secs(7260)), "2h 01m");
    }

    #[test]
    fn control_characters_do_not_reach_the_terminal() {
        assert_eq!(clean("a\x1b[2Jb\nção"), "a\u{fffd}[2Jb\u{fffd}ção");
    }
}
