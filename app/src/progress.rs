//! The current song and a progress bar at the bottom of the terminal, with ordinary lines scrolling above them.

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::time::{Duration, Instant};

pub struct Progress {
    pub verbose: bool,
    bar: ProgressBar,
    start: Instant,
    songs: usize,
    total: u64,
}

impl Progress {
    pub fn new(verbose: bool, songs: usize, total: u64) -> Self {
        // Draws nothing when the output isn't a terminal.
        let bar = ProgressBar::with_draw_target(Some(total), ProgressDrawTarget::stdout_with_hz(10));
        let style = ProgressStyle::with_template("{wide_msg}\n{bar:30.cyan/dim} {percent:>3}%  {prefix}").expect("a valid template");
        bar.set_style(style.progress_chars("━╸─"));
        Progress { verbose, bar, start: Instant::now(), songs, total }
    }

    /// Shows which song is on its way, cut to the width of the terminal.
    pub fn song(&self, name: &str) {
        self.bar.set_message(name.replace(char::is_control, " "));
    }

    /// `done` counts in estimated sizes, as the total does.
    pub fn update(&self, songs: usize, sent: u64, done: u64, saved: i64) {
        self.bar.set_prefix(status(songs, self.songs, sent, done, self.total, saved, self.start.elapsed()));
        self.bar.set_position(done.min(self.total));
    }

    /// Prints a line above the bar. Problems go to stderr.
    pub fn line(&self, text: &str, problem: bool) {
        self.bar.suspend(|| if problem { eprintln!("{text}") } else { println!("{text}") });
    }

    pub fn detail(&self, text: impl FnOnce() -> String) {
        if self.verbose {
            self.line(&text(), false);
        }
    }

    /// Takes the bar away: the summary that follows says it all.
    pub fn finish(&self) {
        self.bar.finish_and_clear();
    }
}

fn status(songs: usize, of: usize, sent: u64, done: u64, total: u64, saved: i64, elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64().max(0.001);
    let mut s = format!("{songs}/{of} songs  {:.1} MB/s", sent as f64 / 1e6 / secs);
    if done > 0 && done < total && secs > 3.0 {
        let left = (secs * (total - done) as f64 / done as f64).round() as u64;
        s += &format!("  {}:{:02} left", left / 60, left % 60);
    }
    if saved >= 1_000_000 {
        s += &format!("  {} saved", size(saved as u64));
    }
    s
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line() {
        let at = |secs, saved| status(5, 20, 200_000_000, 250, 1000, saved, Duration::from_secs(secs));
        assert_eq!(at(30, 0), "5/20 songs  6.7 MB/s  1:30 left");
        assert_eq!(at(1, -5_000_000), "5/20 songs  200.0 MB/s");
        assert_eq!(at(30, 12_000_000), "5/20 songs  6.7 MB/s  1:30 left  12 MB saved");
        assert_eq!((size(400_000), size(98_000_000), size(10_417_000_000)), ("1 MB".into(), "98 MB".into(), "10.4 GB".into()));
        assert_eq!((count(1, "song"), count(0, "song")), ("1 song".into(), "0 songs".into()));
    }
}
