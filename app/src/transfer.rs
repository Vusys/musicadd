//! Sending music: `add` and `sync`.

use crate::convert::{Made, Options, Plan, Queue};
use crate::phone::{self, Added, Entry, Hello, Link, List, Removed, Request, Song};
use crate::progress::{Progress, count, size};
use crate::{ask_yes, tags};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

pub struct Job {
    pub options: Options,
    pub verbose: bool,
    pub dry_run: bool,
    /// Also delete songs that aren't in the folders any more.
    pub sync: bool,
    /// Don't ask before deleting.
    pub yes: bool,
}

/// The phone imports one batch while the next arrives. If the cable is pulled, only unfinished batches are lost.
/// Batches end with an album, so that its songs share a cover. They have at least BATCH_MIN songs, and grow up to about
/// BATCH as long as the songs are already converted: waiting for more would leave the cable idle.
const BATCH_MIN: usize = 10;
const BATCH: usize = 50;
const BATCH_LIMIT: usize = 200;
/// How many songs to convert beyond the batch that goes out next.
const AHEAD: usize = 64;

pub struct Track {
    pub path: PathBuf,
    /// If the song gets converted, its size here is an estimate.
    pub song: Song,
    pub cover: Option<u64>,
    pub plan: Plan,
    /// Bytes of pictures in the file that won't be sent.
    pub art: u64,
    pub rate: u32,
    pub channels: u8,
}

type Covers = HashMap<u64, Vec<u8>>;

/// Reads every file's tags, using all cores. Prints the files that can't be used.
fn read_all(files: &[PathBuf], options: &Options) -> (Vec<Track>, Covers, usize) {
    let next = AtomicUsize::new(0);
    let found = Mutex::new((Vec::new(), Covers::new(), 0));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            s.spawn(|| {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let read = tags::read(path, options);
                    let mut found = found.lock().unwrap();
                    match read {
                        Ok((mut track, cover)) => {
                            track.cover = cover.map(|data| {
                                let mut h = DefaultHasher::new();
                                data.hash(&mut h);
                                found.1.entry(h.finish()).or_insert(data);
                                h.finish()
                            });
                            found.0.push(track);
                        }
                        Err(e) => {
                            eprintln!("Skipped {}: {e:#}", path.display());
                            found.2 += 1;
                        }
                    }
                }
            });
        }
    });
    found.into_inner().unwrap()
}

/// What makes two songs the same one. The phone stores a missing artist or album as empty text.
type Key = (String, String, String, u32, u32);

fn key(title: &str, artist: &str, album: &str, disc: u32, track: u32) -> Key {
    (title.to_lowercase(), artist.to_lowercase(), album.to_lowercase(), disc.max(1), track)
}

impl Track {
    fn key(&self) -> Key {
        let s = &self.song;
        let (artist, album) = (s.artist.as_deref().unwrap_or(""), s.album.as_deref().unwrap_or(""));
        key(&s.title, artist, album, s.disc.unwrap_or(0), s.track.unwrap_or(0))
    }
}

impl Entry {
    fn key(&self) -> Key {
        key(&self.title, &self.artist, &self.album, self.disc, self.track)
    }
}

/// Songs on the phone that aren't in `wanted`: the ones musicadd put there, which sync may delete, and how many others.
fn gone<'a>(on_phone: &'a [Entry], wanted: &HashSet<Key>) -> (Vec<&'a Entry>, usize) {
    let (ours, others): (Vec<_>, Vec<_>) =
        on_phone.iter().filter(|s| !wanted.contains(&s.key())).partition(|s| s.path.starts_with("MusicAdd/"));
    (ours, others.len())
}

fn show_deletions(songs: &[&Entry]) {
    const LINES: usize = 25;
    let mut albums: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for s in songs {
        *albums.entry((&s.artist, &s.album)).or_default() += 1;
    }
    println!("No longer in your folders, so {} will be deleted from the phone:", count(songs.len(), "song"));
    if songs.len() <= LINES {
        for s in songs {
            println!("  {} - {} ({})", s.artist, s.title, s.album);
        }
        return;
    }
    for ((artist, album), n) in albums.iter().take(LINES) {
        println!("  {artist} - {album} ({})", count(*n, "song"));
    }
    if albums.len() > LINES {
        println!("  and {}", count(albums.len() - LINES, "more album"));
    }
}

fn free_space(link: &mut dyn Link) -> Result<Hello> {
    let hello: Hello = phone::ask(link, &Request::Hello)?;
    ensure!(hello.version == 1, "the phone has a different version of musicadd: update both");
    Ok(hello)
}

pub fn run(paths: &[PathBuf], job: &Job, phone: Option<&str>) -> Result<()> {
    for p in paths {
        ensure!(p.exists(), "{} doesn't exist", p.display());
        ensure!(!job.sync || p.is_dir(), "sync works with folders, and {} is a file. To send just that, use add", p.display());
    }
    let start = Instant::now();
    let (mut tracks, covers, skipped) = read_all(&tags::find(paths)?, &job.options);
    // For sync this matters twice over: an unplugged drive must not look like a wish to delete everything.
    ensure!(!tracks.is_empty(), "found no music there");
    println!("Read {} in {:.1} s", count(tracks.len(), "song"), start.elapsed().as_secs_f32());

    let (mut link, name) = phone::connect(phone)?;
    let mut hello = free_space(&mut *link)?;
    println!("{}, {} free", name.unwrap_or_else(|| format!("{}, iOS {}", hello.model, hello.ios)), size(hello.free));
    let on_phone: List = phone::ask(&mut *link, &Request::List)?;

    let (delete, others) = if job.sync { gone(&on_phone.songs, &tracks.iter().map(Track::key).collect()) } else { (Vec::new(), 0) };
    let there: HashSet<Key> = on_phone.songs.iter().map(Entry::key).collect();
    let (mut seen, mut already) = (HashSet::new(), 0);
    // By album, so that its songs share one cover.
    tracks.sort_by_cached_key(|t| {
        let s = &t.song;
        (s.album_artist.clone().or(s.artist.clone()), s.album.clone(), s.disc, s.track, t.path.clone())
    });
    let all = tracks.len();
    tracks.retain(|t| {
        let key = t.key();
        let old = there.contains(&key);
        let twice = !seen.insert(key);
        already += usize::from(old && !twice);
        if (old || twice) && job.verbose {
            println!("{}: {}", if twice { "In your folders twice" } else { "Already there" }, t.path.display());
        }
        !old && !twice
    });

    println!();
    if already > 0 {
        println!("{} already on the phone", count(already, "song"));
    }
    if all > already + tracks.len() {
        println!("{} in your folders twice, going by title, artist, album and number", count(all - already - tracks.len(), "song"));
    }
    let total: u64 = tracks.iter().map(|t| t.song.bytes).sum();
    let converting = tracks.iter().filter(|t| t.plan != Plan::AsIs).count();
    if tracks.is_empty() {
        println!("Nothing new to send");
    } else {
        let convert = if converting > 0 { format!(", converting {converting} of them on the way") } else { String::new() };
        println!("{} to send, about {}{convert}", count(tracks.len(), "song"), size(total));
    }
    if job.dry_run {
        for t in &tracks {
            println!("  {}", t.path.display());
        }
    }
    if others > 0 {
        println!("Leaving {} alone that musicadd didn't add", count(others, "song"));
    }
    if !delete.is_empty() {
        show_deletions(&delete);
        if skipped > 0 {
            println!("Careful: {} couldn't be read, see above, so their songs may be in this list", count(skipped, "file"));
        }
    }
    if job.dry_run {
        println!("Dry run: nothing was changed");
        return Ok(());
    }

    // Everything that can be checked is checked before the first deletion.
    if converting > 0 {
        let ffmpeg = std::process::Command::new("ffmpeg").arg("-version").output();
        ensure!(ffmpeg.is_ok_and(|o| o.status.success()), "{} need converting, and ffmpeg isn't installed", count(converting, "song"));
    }
    if !delete.is_empty() {
        if !job.yes && !ask_yes(&format!("Delete {} from the phone?", count(delete.len(), "song")))? {
            println!("Nothing was changed");
            return Ok(());
        }
        let ids: Vec<i64> = delete.iter().map(|s| s.id).collect();
        let done: Removed = phone::ask(&mut *link, &Request::Remove { ids: &ids })?;
        println!("Deleted {}", count(done.removed, "song"));
        hello = free_space(&mut *link)?;
    }
    if tracks.is_empty() {
        return Ok(());
    }
    ensure!(total <= hello.free, "that won't fit: the phone has room for {}", size(hello.free));
    transfer(&mut *link, &tracks, &covers, job, total, skipped)
}

fn transfer(link: &mut dyn Link, tracks: &[Track], covers: &Covers, job: &Job, total: u64, mut skipped: usize) -> Result<()> {
    let sending = Instant::now();
    let queue = Queue::new(tracks, job.options)?;
    let progress = Progress::new(job.verbose, tracks.len(), total);
    let mut replies = link.split()?;
    let (batch_sent, batches) = mpsc::channel();
    let (sent, done) = std::thread::scope(|s| {
        for _ in 0..queue.workers() {
            s.spawn(|| queue.work());
        }
        // Listens while songs go out, so that neither side waits for the other.
        let progress = &progress;
        let listener = s.spawn(move || -> Result<(usize, u64, usize)> {
            let (mut added, mut ms, mut refused) = (0, 0, 0);
            for () in batches {
                match phone::receive::<Added>(&mut *replies)? {
                    Ok(a) => {
                        (added, ms) = (added + a.added, ms + a.ms);
                        progress.detail(|| format!("The phone added {} songs in {:.1} s, {added} so far", a.added, a.ms as f32 / 1000.0));
                    }
                    Err(e) => {
                        progress.line(&format!("A batch wasn't added: {e}"), true);
                        refused += 1;
                    }
                }
            }
            Ok((added, ms, refused))
        });
        let sent = send_all(&mut *link, tracks, covers, progress, &queue, batch_sent);
        progress.finish();
        let wire = sending.elapsed().as_secs_f32();
        queue.stop();
        if sent.is_err() {
            link.hang_up(); // the listener still hears about the batches that arrived whole
        }
        (sent.map(|s| (wire, s)), listener.join().unwrap())
    });
    let ((wire, Sent { bytes, failed, art, converted }), (added, ms, refused)) = match (sent, done) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(ours), Err(phones)) => bail!("{ours:#} ({phones:#}). Run the same command again to carry on"),
        (Err(e), _) | (_, Err(e)) => return Err(e),
    };
    skipped += failed;
    let secs = sending.elapsed().as_secs_f32();
    println!("Added {}, {}, in {secs:.1} s ({:.1} MB/s)", count(added, "song"), size(bytes), bytes as f32 / 1e6 / secs);
    if job.verbose {
        println!("Sending took {wire:.1} s, importing on the phone {:.1} s", ms as f32 / 1000.0);
    }
    let saved: Vec<String> = [(art, "by not repeating covers"), (converted, "by converting")]
        .into_iter()
        .filter(|(n, _)| *n >= 1_000_000)
        .map(|(n, how)| format!("{} {how}", size(n as u64)))
        .collect();
    if !saved.is_empty() {
        println!("Saved {}", saved.join(" and "));
    }
    if skipped > 0 {
        println!("{} skipped, see above", count(skipped, "file"));
    }
    println!("The phone has {} free", size(free_space(link)?.free));
    ensure!(refused == 0, "{refused} batches weren't added. Run the same command again to retry them");
    Ok(())
}

#[derive(Default)]
struct Sent {
    bytes: u64,
    failed: usize,
    /// Bytes that didn't have to go. Converting can also make a song bigger.
    art: i64,
    converted: i64,
}

/// Where the batch that starts at `from` ends.
fn batch_end(tracks: &[Track], from: usize, ready: impl Fn(usize) -> bool) -> usize {
    let album = |i: usize| (&tracks[i].song.album, tracks[i].cover);
    let last = tracks.len().min(from + BATCH_LIMIT);
    let next = |at: usize| (at..last).find(|&i| album(i) != album(i - 1)).unwrap_or(last);
    let mut end = next(from + BATCH_MIN);
    while end < last && end < from + BATCH {
        let more = next(end + 1);
        if !(end..more).all(&ready) {
            break;
        }
        end = more;
    }
    end
}

fn send_all(
    link: &mut dyn Link,
    tracks: &[Track],
    covers: &Covers,
    progress: &Progress,
    queue: &Queue,
    batch_sent: mpsc::Sender<()>,
) -> Result<Sent> {
    let mut all = Sent::default();
    let (mut songs, mut expected) = (0, 0); // expected counts in estimated sizes, as total does
    let mut buf = vec![0; 1 << 20];
    let mut from = 0;
    queue.allow(AHEAD);
    while from < tracks.len() {
        let end = batch_end(tracks, from, |i| queue.ready(i));
        queue.allow(end + AHEAD);
        let mut ready = Vec::new(); // song, cover, original file, what to send instead, estimated size
        for (i, t) in tracks.iter().enumerate().take(end).skip(from) {
            let made = match queue.take(i) {
                Some(Err(_)) if t.plan == Plan::AsIs => None, // the cover won't come out: send it along
                other => other,
            };
            let ready_song = made.transpose().and_then(|made| {
                let bytes = match &made {
                    None => t.path.metadata()?.len(),
                    Some(Made::Converted(p)) => p.metadata()?.len(),
                    Some(Made::Stripped(patch)) => patch.len(),
                };
                Ok((bytes, made))
            });
            match ready_song {
                Ok((bytes, made)) => ready.push((Song { bytes, ..t.song.clone() }, t.cover, &t.path, made, t.song.bytes)),
                Err(e) => {
                    progress.line(&format!("Skipped {}: {e:#}", t.path.display()), true);
                    all.failed += 1;
                    songs += 1;
                    expected += t.song.bytes;
                }
            }
        }
        from = end;
        if ready.is_empty() {
            continue;
        }
        let mut order: Vec<u64> = ready.iter().filter_map(|r| r.1).collect();
        order.sort_unstable();
        order.dedup();
        let mut pictures: Vec<(u64, Vec<u8>)> = Vec::new();
        for h in order {
            if let Some(p) = tags::shrink(&covers[&h]) {
                pictures.push((h, p));
            } else if let Some((song, ..)) = ready.iter().find(|r| r.1 == Some(h)) {
                let album = song.album.as_ref().unwrap_or(&song.title);
                progress.line(&format!("No cover for {album}: musicadd can't read the picture in its files"), true);
            }
        }
        for (song, cover, ..) in &mut ready {
            song.cover = pictures.iter().position(|(h, _)| Some(*h) == *cover).map(|i| i as u32);
        }
        let sizes = pictures.iter().map(|(_, p)| p.len() as u64).collect();
        phone::send(link, &Request::Add { songs: ready.iter().map(|r| &r.0).collect(), covers: sizes })?;
        let _ = batch_sent.send(()); // only fails if the listener has already stopped with an error
        for (_, p) in &pictures {
            link.write_all(p)?;
        }
        for (song, _, path, made, estimate) in &ready {
            let file: Result<Box<dyn Read + '_>> = match made {
                None => File::open(path).map(|f| Box::new(f) as _).map_err(Into::into),
                Some(Made::Converted(p)) => File::open(p).map(|f| Box::new(f) as _).map_err(Into::into),
                Some(Made::Stripped(patch)) => patch.open(path),
            };
            let mut file = file.with_context(|| format!("can't open {}", path.display()))?;
            let mut left = song.bytes;
            while left > 0 {
                let n = buf.len().min(left as usize);
                file.read_exact(&mut buf[..n]).with_context(|| format!("{} changed while it was being sent", path.display()))?;
                link.write_all(&buf[..n])?;
                left -= n as u64;
                all.bytes += n as u64;
                progress.update(songs, all.bytes, expected + estimate * (song.bytes - left) / song.bytes, all.art + all.converted);
            }
            songs += 1;
            expected += estimate;
            let less = path.metadata()?.len() as i64 - song.bytes as i64;
            match made {
                Some(Made::Converted(p)) => {
                    std::fs::remove_file(p)?;
                    all.converted += less;
                }
                Some(Made::Stripped(_)) => all.art += less,
                None => {}
            }
            progress.update(songs, all.bytes, expected, all.art + all.converted);
            progress.detail(|| {
                let artist = song.artist.as_deref().map(|a| format!("{a} - ")).unwrap_or_default();
                let how = if matches!(made, Some(Made::Converted(_))) { ", converted" } else { "" };
                format!("[{songs}/{}] {artist}{} ({:.1} MB{how})", tracks.len(), song.title, song.bytes as f32 / 1e6)
            });
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_only_deletes_its_own() {
        let song = |id, title: &str, path: &str| Entry {
            id,
            title: title.into(),
            artist: "A".into(),
            album: "B".into(),
            track: 1,
            disc: 0,
            path: path.into(),
        };
        let phone = [
            song(1, "Kept", "MusicAdd/01/1.mp3"),
            song(2, "Gone", "MusicAdd/02/2.mp3"),
            song(3, "iTunes", "iTunes_Control/Music/F00/X.mp3"),
        ];
        let local = Song {
            title: "KEPT".into(),
            artist: Some("a".into()),
            album: Some("b".into()),
            track: Some(1),
            disc: Some(1),
            ..Song::default()
        };
        let local = Track { song: local, ..track("", "", 1) };
        let (ours, others) = gone(&phone, &HashSet::from([local.key()]));
        assert_eq!((ours.iter().map(|s| s.id).collect::<Vec<_>>(), others), (vec![2], 1));
    }
    use std::net::{TcpListener, TcpStream};

    fn track(album: &str, path: &str, bytes: u64) -> Track {
        let song = Song { title: "x".into(), album: Some(album.into()), bytes, ext: "mp3", ..Song::default() };
        Track { path: path.into(), song, cover: None, plan: Plan::AsIs, art: 0, rate: 44_100, channels: 2 }
    }

    #[test]
    fn batches_end_with_an_album() {
        let sizes = [6, 6, 40, 20, 300, 5];
        let tracks: Vec<Track> = sizes.iter().enumerate().flat_map(|(a, n)| (0..*n).map(move |_| track(&a.to_string(), "", 1))).collect();
        let ends = |ready: fn(usize) -> bool| {
            let (mut ends, mut from) = (Vec::new(), 0);
            while from < tracks.len() {
                from = batch_end(&tracks, from, ready);
                ends.push(from);
            }
            ends
        };
        assert_eq!(ends(|_| true), [52, 252, 372, 377]);
        assert_eq!(ends(|_| false), [12, 52, 72, 272, 372, 377]);
    }

    #[test]
    fn a_file_that_vanishes_ends_the_transfer() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut link = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (mut far, _) = server.accept().unwrap();
        let near = link.split().unwrap();
        let reader = std::thread::spawn(move || far.read_to_end(&mut Vec::new()).unwrap());
        let file = std::env::temp_dir().join(format!("musicadd-short-{}", std::process::id()));
        std::fs::write(&file, b"four").unwrap();
        let tracks = [track("a", file.to_str().unwrap(), 4), track("a", "/nonexistent", 4)];
        let queue = Queue::new(&tracks, Options::default()).unwrap();
        // A file that is already gone is skipped, and the rest still goes out.
        let sent = send_all(&mut link, &tracks, &Covers::new(), &Progress::new(false, 2, 8), &queue, mpsc::channel().0).unwrap();
        assert_eq!((sent.bytes, sent.failed), (4, 1));
        link.hang_up();
        assert!(reader.join().unwrap() > 4); // ends even though the other half is still open
        drop(near);
        std::fs::remove_file(file).unwrap();
    }
}
