//! Turns music the phone can't play into something it can, with ffmpeg, a little ahead of the songs being sent.

use crate::Track;
use crate::strip::{self, Patch};
use anyhow::{Context, Result, bail, ensure};
use lofty::file::AudioFile;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};

/// How a song gets to the phone.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Plan {
    AsIs,
    /// Already AAC, but not in a file that Music accepts. Moving it into one loses nothing.
    Rewrap,
    Aac,
    Lossless,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub lossless: bool,
    pub shrink: bool,
    pub keep_art: bool,
    pub bitrate: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options { lossless: false, shrink: false, keep_art: false, bitrate: 256 }
    }
}

/// What the plan depends on.
pub struct Sound {
    pub playable: bool,
    pub lossless: bool,
    pub bare_aac: bool,
    pub rate: u32,
    pub channels: u8,
}

const MAX_RATE: u32 = 48_000;

pub fn plan(s: &Sound, o: &Options) -> Plan {
    let fits = s.rate <= MAX_RATE && s.channels <= 2;
    if s.playable && fits && !(s.lossless && o.shrink) {
        Plan::AsIs
    } else if s.bare_aac && fits {
        Plan::Rewrap
    } else if s.lossless && o.lossless && !o.shrink {
        Plan::Lossless
    } else {
        Plan::Aac
    }
}

/// Close enough to tell whether everything will fit.
pub fn estimate(plan: Plan, source: u64, ms: u64, o: &Options) -> u64 {
    match plan {
        Plan::Aac => ms * u64::from(o.bitrate) / 8 * 103 / 100 + 50_000,
        _ => source,
    }
}

/// 96 kHz becomes 48, 88.2 becomes 44.1: halving is cleaner than anything in between.
fn new_rate(rate: u32) -> Option<u32> {
    const AAC: [u32; 9] = [8000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000];
    if AAC.contains(&rate) { None } else { Some(if rate.is_multiple_of(11_025) { 44_100 } else { 48_000 }) }
}

fn run(track: &Track, to: &Path, o: &Options) -> Result<()> {
    let mut from = OsString::from("file:"); // a name like "http:x.flac" is still a file
    from.push(&track.path);
    let mut c = Command::new("ffmpeg");
    c.args(["-nostdin", "-v", "error", "-y", "-threads", "1", "-i"]).arg(from);
    c.args(["-map", "0:a:0", "-map_metadata", "-1", "-map_chapters", "-1", "-threads", "1"]);
    if track.plan == Plan::Rewrap {
        c.args(["-c:a", "copy"]);
    } else {
        if track.plan == Plan::Lossless {
            c.args(["-c:a", "alac"])
        } else {
            c.args(["-c:a", "aac", "-b:a", &format!("{}k", o.bitrate)])
        };
        if let Some(r) = new_rate(track.rate) {
            c.args(["-ar", &r.to_string()]);
        }
        if track.channels > 2 {
            c.args(["-ac", "2"]);
        }
    }
    let out = c.args(["-movflags", "+faststart", "-f", "ipod"]).arg(to).stdin(Stdio::null()).output().context("can't run ffmpeg")?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg couldn't convert it: {}", why.lines().last().unwrap_or("no reason given"));
    }
    // ffmpeg calls it a success when a damaged file stops halfway.
    let got = lofty::read_from_path(to)?.properties().duration().as_millis() as u64;
    ensure!(got + 2000 >= track.song.ms, "the file is damaged: only {} of {} seconds could be read", got / 1000, track.song.ms / 1000);
    Ok(())
}

/// A folder for converted songs, on disk because there can be a few gigabytes of them. Emptied when dropped.
pub struct Workshop {
    dir: PathBuf,
    _lock: File,
}

impl Workshop {
    pub fn open() -> Result<Self> {
        let cache = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
        let cache = cache.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache"))).context("no home folder")?;
        Self::open_in(&cache.join("musicadd"))
    }

    fn open_in(base: &Path) -> Result<Self> {
        fs::create_dir_all(base).with_context(|| format!("can't create {}", base.display()))?;
        // Folders left by a run that was stopped: nobody holds their lock any more.
        for old in fs::read_dir(base)?.flatten() {
            if File::open(old.path().join("lock")).is_ok_and(|l| l.try_lock().is_ok()) {
                let _ = fs::remove_dir_all(old.path());
            }
        }
        let dir = base.join(std::process::id().to_string());
        fs::create_dir_all(&dir)?;
        let lock = File::create(dir.join("lock"))?;
        lock.try_lock().context("another musicadd is using the same folder")?;
        Ok(Workshop { dir, _lock: lock })
    }
}

impl Drop for Workshop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Default)]
struct State {
    next: usize,
    limit: usize,
    stop: bool,
    done: HashMap<usize, Result<Made>>,
}

/// What to send instead of the original file.
pub enum Made {
    Converted(PathBuf),
    Stripped(Patch),
}

fn needs_work(t: &Track) -> bool {
    t.plan != Plan::AsIs || t.art > 0
}

/// Worker threads convert songs, or take the cover out, in order. The sender says how far ahead they may get, which limits the disk space used.
pub struct Queue<'a> {
    tracks: &'a [Track],
    options: Options,
    shop: Option<Workshop>,
    state: Mutex<State>,
    changed: Condvar,
}

impl<'a> Queue<'a> {
    pub fn new(tracks: &'a [Track], options: Options) -> Result<Self> {
        let converting = tracks.iter().any(|t| t.plan != Plan::AsIs);
        let shop = if converting { Some(Workshop::open()?) } else { None };
        Ok(Queue { tracks, options, shop, state: Mutex::default(), changed: Condvar::new() })
    }

    pub fn workers(&self) -> usize {
        if !self.tracks.iter().any(needs_work) { 0 } else { std::thread::available_parallelism().map_or(4, |n| n.get()) }
    }

    pub fn work(&self) {
        loop {
            let i = {
                let mut s = self.state.lock().unwrap();
                loop {
                    while s.next < self.tracks.len() && !needs_work(&self.tracks[s.next]) {
                        s.next += 1;
                    }
                    if s.stop || s.next >= self.tracks.len() {
                        return;
                    }
                    if s.next < s.limit {
                        break;
                    }
                    s = self.changed.wait(s).unwrap();
                }
                s.next += 1;
                s.next - 1
            };
            let track = &self.tracks[i];
            let result = match &self.shop {
                Some(shop) if track.plan != Plan::AsIs => {
                    let to = shop.dir.join(format!("{i}.m4a"));
                    run(track, &to, &self.options).map(|()| Made::Converted(to))
                }
                _ => strip::without_art(&track.path, track.song.ext == "m4a").map(Made::Stripped),
            };
            self.state.lock().unwrap().done.insert(i, result);
            self.changed.notify_all();
        }
    }

    pub fn allow(&self, limit: usize) {
        self.state.lock().unwrap().limit = limit;
        self.changed.notify_all();
    }

    pub fn ready(&self, i: usize) -> bool {
        !needs_work(&self.tracks[i]) || self.state.lock().unwrap().done.contains_key(&i)
    }

    /// Waits for a song. None if the original can go as it is.
    pub fn take(&self, i: usize) -> Option<Result<Made>> {
        if !needs_work(&self.tracks[i]) {
            return None;
        }
        let mut s = self.state.lock().unwrap();
        loop {
            if let Some(r) = s.done.remove(&i) {
                return Some(r);
            }
            s = self.changed.wait(s).unwrap();
        }
    }

    pub fn stop(&self) {
        self.state.lock().unwrap().stop = true;
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags;

    fn sound(playable: bool, lossless: bool, rate: u32) -> Sound {
        Sound { playable, lossless, bare_aac: false, rate, channels: 2 }
    }

    #[test]
    fn plans() {
        let normal = Options::default();
        let lossless = Options { lossless: true, ..normal };
        let shrink = Options { shrink: true, ..normal };
        assert_eq!(plan(&sound(true, false, 44_100), &shrink), Plan::AsIs); // never MP3 or AAC again
        assert_eq!(plan(&sound(true, true, 44_100), &normal), Plan::AsIs);
        assert_eq!(plan(&sound(true, true, 44_100), &shrink), Plan::Aac);
        assert_eq!(plan(&sound(true, true, 96_000), &normal), Plan::Aac);
        assert_eq!(plan(&sound(true, true, 96_000), &lossless), Plan::Lossless);
        assert_eq!(plan(&sound(false, true, 44_100), &normal), Plan::Aac);
        assert_eq!(plan(&sound(false, true, 44_100), &lossless), Plan::Lossless);
        assert_eq!(plan(&sound(false, false, 48_000), &lossless), Plan::Aac); // Ogg gains nothing from lossless
        assert_eq!(plan(&Sound { bare_aac: true, ..sound(false, false, 44_100) }, &normal), Plan::Rewrap);
        assert_eq!(new_rate(88_200), Some(44_100));
        assert_eq!(new_rate(192_000), Some(48_000));
        assert_eq!(new_rate(44_100), None);
    }

    /// Makes real files with ffmpeg, reads their tags, converts them, and reads the results.
    #[test]
    fn converts_real_files() {
        let base = std::env::temp_dir().join(format!("musicadd-test-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let make = |name: &str, args: &[&str]| {
            let path = base.join(name);
            let ok = Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=f=500:d=5"])
                .args(["-metadata", "title=The Söng", "-metadata", "artist=Me", "-metadata", "track=3/9"])
                .args(args)
                .arg(&path)
                .status();
            assert!(ok.unwrap().success());
            path
        };
        let normal = Options::default();
        let lossless = Options { lossless: true, ..normal };
        let cases = [
            (make("a.flac", &["-ac", "2"]), normal, Plan::Aac, 44_100),
            (make("b.flac", &["-ar", "96000", "-sample_fmt", "s32"]), lossless, Plan::Lossless, 48_000),
            (make("c.ogg", &["-c:a", "libvorbis"]), lossless, Plan::Aac, 44_100),
            (make("d.opus", &["-c:a", "libopus"]), normal, Plan::Aac, 48_000),
            (make("e.aac", &[]), normal, Plan::Rewrap, 44_100),
            (make("f.wav", &["-ac", "6"]), normal, Plan::Aac, 44_100),
            (make("g.mp3", &[]), normal, Plan::AsIs, 44_100),
        ];
        let shop = Workshop::open_in(&base.join("cache")).unwrap();
        for (path, options, plan, rate) in cases {
            let (track, _) = tags::read(&path, &options).unwrap();
            assert_eq!(track.plan, plan, "{}", path.display());
            if !path.ends_with("e.aac") && !path.ends_with("f.wav") {
                assert_eq!((track.song.title.as_str(), track.song.track), ("The Söng", Some(3)), "{}", path.display());
            }
            if plan == Plan::AsIs {
                continue;
            }
            let to = shop.dir.join("x.m4a");
            run(&track, &to, &options).unwrap();
            let (made, _) = tags::read(&to, &normal).unwrap();
            assert_eq!((made.plan, made.rate), (Plan::AsIs, rate), "{}", path.display());
            assert!(made.channels <= 2 && made.song.kind == track.song.kind);
        }

        let whole = fs::read(base.join("a.flac")).unwrap();
        fs::write(base.join("cut.flac"), &whole[..whole.len() / 3]).unwrap();
        let (track, _) = tags::read(&base.join("cut.flac"), &normal).unwrap();
        assert!(run(&track, &shop.dir.join("y.m4a"), &normal).is_err());

        let kept = shop.dir.clone();
        drop(shop);
        assert!(!kept.exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
