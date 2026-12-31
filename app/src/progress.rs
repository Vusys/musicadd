//! One status line at the bottom of the terminal, with ordinary lines scrolling above it.

use std::io::{IsTerminal, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Progress {
    pub verbose: bool,
    live: bool,
    start: Instant,
    songs: usize,
    total: u64,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    songs: usize,
    sent: u64,
    /// Counts in estimated sizes, as the total does.
    done: u64,
    drawn: Option<Instant>,
}

impl Progress {
    pub fn new(verbose: bool, songs: usize, total: u64) -> Self {
        Progress { verbose, live: std::io::stdout().is_terminal(), start: Instant::now(), songs, total, now: Mutex::default() }
    }

    pub fn update(&self, songs: usize, sent: u64, done: u64) {
        let mut now = self.now.lock().unwrap();
        (now.songs, now.sent, now.done) = (songs, sent, done);
        if self.live && now.drawn.is_none_or(|d| d.elapsed() > Duration::from_millis(100)) {
            self.draw(&mut now);
        }
    }

    fn draw(&self, now: &mut Now) {
        print!("\r\x1b[K{}", status(now, self.songs, self.total, self.start.elapsed()));
        let _ = std::io::stdout().flush();
        now.drawn = Some(Instant::now());
    }

    /// Prints a line without tearing the status line. Problems go to stderr.
    pub fn line(&self, text: &str, problem: bool) {
        let mut now = self.now.lock().unwrap();
        if self.live && now.drawn.is_some() {
            print!("\r\x1b[K");
            let _ = std::io::stdout().flush();
        }
        if problem {
            eprintln!("{text}")
        } else {
            println!("{text}")
        }
        if self.live && now.drawn.is_some() {
            self.draw(&mut now);
        }
    }

    pub fn detail(&self, text: impl FnOnce() -> String) {
        if self.verbose {
            self.line(&text(), false);
        }
    }

    /// Leaves the last status on screen.
    pub fn finish(&self) {
        let mut now = self.now.lock().unwrap();
        if self.live && now.drawn.is_some() {
            self.draw(&mut now);
            println!();
            now.drawn = None;
        }
    }
}

fn status(now: &Now, songs: usize, total: u64, elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64().max(0.001);
    let mut s = format!("{:3}%  {} of {songs} songs  {:.1} MB/s", now.done * 100 / total.max(1), now.songs, now.sent as f64 / 1e6 / secs);
    if now.done > 0 && now.done < total && secs > 3.0 {
        let left = (secs * (total - now.done) as f64 / now.done as f64).round() as u64;
        s += &format!("  {}:{:02} left", left / 60, left % 60);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line() {
        let now = Now { songs: 5, sent: 200_000_000, done: 250, drawn: None };
        assert_eq!(status(&now, 20, 1000, Duration::from_secs(30)), " 25%  5 of 20 songs  6.7 MB/s  1:30 left");
        assert_eq!(status(&now, 20, 1000, Duration::from_secs(1)), " 25%  5 of 20 songs  200.0 MB/s");
        assert_eq!(status(&now, 5, 250, Duration::from_secs(10)), "100%  5 of 5 songs  20.0 MB/s");
    }
}
