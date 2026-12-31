//! Leaves the cover out of what goes to the phone. Music keeps its own copy, one per album, so the ones inside every
//! song are wasted space there. The files on the computer are only read.

use anyhow::{Context, Result, ensure};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::TagExt;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// A changed file, as the few bytes that differ from the original between two parts that don't.
#[derive(Debug)]
pub struct Patch {
    before: u64,
    middle: Vec<u8>,
    after: u64,
    /// The original's size, to notice if it changes.
    size: u64,
}

impl Patch {
    fn between(old: &[u8], new: &[u8]) -> Patch {
        let before = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let after = old[before..].iter().rev().zip(new[before..].iter().rev()).take_while(|(a, b)| a == b).count();
        Patch { before: before as u64, middle: new[before..new.len() - after].to_vec(), after: after as u64, size: old.len() as u64 }
    }

    pub fn len(&self) -> u64 {
        self.before + self.middle.len() as u64 + self.after
    }

    pub fn open(&self, path: &Path) -> Result<Box<dyn Read + '_>> {
        let (start, mut end) = (File::open(path)?, File::open(path)?);
        ensure!(end.metadata()?.len() == self.size, "{} changed while it was being sent", path.display());
        end.seek(SeekFrom::Start(self.size - self.after))?;
        Ok(Box::new(start.take(self.before).chain(&self.middle[..]).chain(end.take(self.after))))
    }
}

/// The file without the pictures in its main tag.
pub fn without_art(path: &Path, mp4: bool) -> Result<Patch> {
    let old = std::fs::read(path)?;
    let new = if mp4 { mp4_without_cover(&old).context("no cover to cut out")? } else { mp3_without_cover(&old)? };
    ensure!(new.len() < old.len(), "nothing to gain");
    Ok(Patch::between(&old, &new))
}

fn mp3_without_cover(old: &[u8]) -> Result<Vec<u8>> {
    let mut file = crate::tags::read_mp3(old)?;
    let tag = file.primary_tag_mut().context("no tag")?;
    while tag.picture_count() > 0 {
        tag.remove_picture(0);
    }
    let mut new = Cursor::new(old.to_vec());
    tag.save_to(&mut new, WriteOptions::new().preferred_padding(0))?;
    Ok(new.into_inner())
}

/// Part of an MP4 file: a 32-bit size, a name, and contents that can be more of the same.
struct Atom {
    name: [u8; 4],
    start: usize,
    inside: usize,
    end: usize,
}

/// None if anything looks unusual: then the file goes out as it is.
fn atoms(data: &[u8], mut at: usize, end: usize) -> Option<Vec<Atom>> {
    let mut found = Vec::new();
    while at < end {
        let size = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?);
        let name = data.get(at + 4..at + 8)?.try_into().ok()?;
        let (inside, next) = match size {
            0 => (at + 8, end),
            1 => (at + 16, at.checked_add(usize::try_from(u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?)).ok()?)?),
            n => (at + 8, at + n as usize),
        };
        if next < inside || next > end {
            return None;
        }
        found.push(Atom { name, start: at, inside, end: next });
        at = next;
    }
    Some(found)
}

/// lofty can take the cover out too, but fills the gap with padding, which saves nothing.
fn mp4_without_cover(old: &[u8]) -> Option<Vec<u8>> {
    let top = atoms(old, 0, old.len())?;
    if top.iter().any(|a| &a.name == b"moof") {
        return None; // fragments keep positions in other places
    }
    let moov = top.into_iter().find(|a| &a.name == b"moov")?;
    let mut new = old.to_vec();

    let mut path = vec![moov];
    for name in [b"udta", b"meta", b"ilst", b"covr"] {
        let parent = path.last()?;
        // meta starts with four bytes of version and flags, except in some QuickTime files.
        let skip = if &parent.name == b"meta" && old.get(parent.inside + 4..parent.inside + 8)? != b"hdlr" { 4 } else { 0 };
        path.push(atoms(old, parent.inside + skip, parent.end)?.into_iter().find(|a| &a.name == name)?);
    }
    let cover = path.pop()?;
    let gone = cover.end - cover.start;
    for a in &path {
        let size = u32::from_be_bytes(old[a.start..a.start + 4].try_into().ok()?);
        new[a.start..a.start + 4].copy_from_slice(&size.checked_sub(gone as u32).filter(|n| *n >= 8)?.to_be_bytes());
    }

    // The index says where in the file each piece of sound is. Whatever comes after the cover moves up.
    for trak in atoms(old, path[0].inside, path[0].end)?.iter().filter(|a| &a.name == b"trak") {
        let mut table = atoms(old, trak.inside, trak.end)?;
        for name in [b"mdia", b"minf", b"stbl"] {
            let inner = table.into_iter().find(|a| &a.name == name)?;
            table = atoms(old, inner.inside, inner.end)?;
        }
        for t in table {
            let width = match &t.name {
                b"stco" => 4,
                b"co64" => 8,
                _ => continue,
            };
            for entry in (t.inside + 8..t.end).step_by(width) {
                let field = old.get(entry..entry + width).filter(|_| entry + width <= t.end)?;
                let place = field.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
                if place >= cover.end as u64 {
                    new[entry..entry + width].copy_from_slice(&(place - gone as u64).to_be_bytes()[8 - width..]);
                }
            }
        }
    }
    new.drain(cover.start..cover.end);
    Some(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Options;
    use crate::tags;
    use std::path::PathBuf;
    use std::process::Command;

    fn ffmpeg(args: &[&str]) -> Vec<u8> {
        let out = Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-y"]).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        out.stdout
    }

    /// Every encoded audio packet. Equal means the sound can't have changed. MP3s have no times of their own, and ffmpeg's
    /// guesses move by a millionth of a second, so times only count for M4A.
    fn packets(path: &Path) -> Vec<String> {
        let out = ffmpeg(&["-i", &format!("file:{}", path.display()), "-map", "0:a:0", "-c", "copy", "-f", "framemd5", "-"]);
        let skip = if path.extension().is_some_and(|e| e == "m4a") { 0 } else { 4 };
        let lines = String::from_utf8(out).unwrap();
        lines.lines().filter(|l| !l.starts_with('#')).map(|l| l.split(',').skip(skip).collect()).collect()
    }

    fn check(path: &Path, to: &Path) -> u64 {
        let mp4 = path.extension().is_some_and(|e| e == "m4a");
        let patch = without_art(path, mp4).unwrap();
        let mut new = Vec::new();
        patch.open(path).unwrap().read_to_end(&mut new).unwrap();
        assert_eq!(new.len() as u64, patch.len());
        std::fs::write(to, &new).unwrap();
        assert!(packets(path) == packets(to), "{}", path.display());
        let (old, new) = (tags::read(path, &Options::default()).unwrap(), tags::read(to, &Options::default()).unwrap());
        assert!(old.1.is_some() && new.1.is_none(), "{}", path.display());
        let words = |t: &crate::Track| format!("{:?}", crate::phone::Song { bytes: 0, ..t.song.clone() });
        assert_eq!(words(&old.0), words(&new.0));
        patch.size - patch.len()
    }

    #[test]
    fn patches_rebuild_the_file() {
        for (old, new) in [("aaXXXbb", "aabb"), ("aaaa", "aa"), ("XXbb", "bb"), ("aaXX", "aa"), ("abcXabc", "abc"), ("aXXb", "aYb")] {
            let path = std::env::temp_dir().join(format!("musicadd-patch-{}", std::process::id()));
            std::fs::write(&path, old).unwrap();
            let mut made = String::new();
            Patch::between(old.as_bytes(), new.as_bytes()).open(&path).unwrap().read_to_string(&mut made).unwrap();
            assert_eq!(made, new);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn only_the_cover_goes() {
        let dir = std::env::temp_dir().join(format!("musicadd-strip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = |n: &str| dir.join(n).to_str().unwrap().to_owned();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc=s=500x500", "-frames:v", "1", &at("c.png")]);
        for (name, extra) in
            [("a.mp3", &["-id3v2_version", "3"][..]), ("index-first.m4a", &["-movflags", "+faststart"]), ("index-last.m4a", &[])]
        {
            let mut args = vec!["-f", "lavfi", "-i", "sine=d=5"];
            let (png, to) = (at("c.png"), at(name));
            args.extend(["-i", &png, "-map", "0", "-map", "1", "-c:v", "copy", "-disposition:v", "attached_pic"]);
            args.extend(["-metadata", "title=Söng", "-metadata", "artist=Me", "-metadata", "track=2/3"]);
            args.extend(extra);
            args.push(&to);
            ffmpeg(&args);
            assert!(check(Path::new(&to), &dir.join(format!("new-{name}"))) > 1000, "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// MUSICADD_TEST_MUSIC=folder cargo test --release -- --ignored --nocapture
    #[test]
    #[ignore = "needs a music collection"]
    fn a_whole_collection() {
        let files = tags::find(&[PathBuf::from(std::env::var("MUSICADD_TEST_MUSIC").unwrap())]).unwrap();
        let (next, saved, done) =
            (std::sync::atomic::AtomicUsize::new(0), std::sync::Mutex::new(0), std::sync::atomic::AtomicUsize::new(0));
        std::thread::scope(|s| {
            for n in 0..8 {
                let (files, next, saved, done) = (&files, &next, &saved, &done);
                s.spawn(move || {
                    while let Some(path) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        let to = std::env::temp_dir().join(format!(
                            "musicadd-all-{}-{n}.{}",
                            std::process::id(),
                            path.extension().unwrap().display()
                        ));
                        if tags::read(path, &Options::default()).is_ok_and(|t| t.0.art > 0) {
                            *saved.lock().unwrap() += check(path, &to);
                            done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            std::fs::remove_file(to).unwrap();
                        }
                    }
                });
            }
        });
        println!("{done:?} of {} songs the same without their covers, {} MB smaller", files.len(), *saved.lock().unwrap() / 1_000_000);
    }
}
