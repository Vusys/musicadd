mod convert;
mod phone;
mod progress;
mod strip;
mod tags;
mod usb;

use anyhow::{Context, Result, bail, ensure};
use convert::{Made, Options, Plan, Queue};
use phone::{Added, Hello, Link, List, Removed, Request, Song};
use progress::Progress;
use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

const USAGE: &str = "Adds and removes music on an iOS 6 phone over USB.

  musicadd add FILE|FOLDER...   add music. Songs that are already on the phone are skipped
  musicadd list                 list the phone's songs, with their IDs
  musicadd remove ID...         remove songs, and their files, from the phone

Music the phone can't play, such as FLAC, is converted to AAC. That needs ffmpeg. Options for add:

  --lossless    convert lossless music to Apple Lossless instead, which takes three to four times the space
  --shrink      convert Apple Lossless files to AAC too, to save space
  --keep-art    keep the cover inside each song too. Music has its own copy, so this only takes space
  -v, --verbose show each song as it is sent, and what the phone has added
  --bitrate N   kbit/s for converted AAC, 64 to 320. The default is 256";

/// The phone imports one batch while the next arrives. If the cable is pulled, only unfinished batches are lost.
/// Batches end with an album, so that its songs share a cover. They have at least BATCH_MIN songs, and grow up to about
/// BATCH as long as the songs are already converted: waiting for more would leave the cable idle.
const BATCH_MIN: usize = 10;
const BATCH: usize = 50;
const BATCH_LIMIT: usize = 200;
/// How many songs to convert beyond the batch that goes out next.
const AHEAD: usize = 64;

struct Track {
    path: PathBuf,
    /// If the song gets converted, its size here is an estimate.
    song: Song,
    cover: Option<u64>,
    plan: Plan,
    /// Bytes of pictures in the file that won't be sent.
    art: u64,
    rate: u32,
    channels: u8,
}

type Covers = HashMap<u64, Vec<u8>>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("add") if !rest.is_empty() => {
            let (options, verbose, paths) = options(rest)?;
            add(&paths, options, verbose)
        }
        Some("list") if rest.is_empty() => list(),
        Some("remove") if !rest.is_empty() => remove(rest),
        _ => bail!("{USAGE}"),
    }
}

fn options(args: &[String]) -> Result<(Options, bool, Vec<PathBuf>)> {
    let mut verbose = false;
    let (mut o, mut paths, mut args) = (Options::default(), Vec::new(), args.iter());
    while let Some(a) = args.next() {
        match a.as_str() {
            "-v" | "--verbose" => verbose = true,
            "--lossless" => o.lossless = true,
            "--shrink" => o.shrink = true,
            "--keep-art" => o.keep_art = true,
            "--bitrate" => {
                o.bitrate = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .filter(|n| (64..=320).contains(n))
                    .context("--bitrate needs a number from 64 to 320")?;
            }
            "--" => paths.extend(args.by_ref().map(PathBuf::from)),
            a if a.starts_with("--") => bail!("unknown option {a}\n\n{USAGE}"),
            a => paths.push(a.into()),
        }
    }
    ensure!(!(o.lossless && o.shrink), "--lossless and --shrink ask for opposite things");
    ensure!(!paths.is_empty(), "{USAGE}");
    Ok((o, verbose, paths))
}

fn list() -> Result<()> {
    let songs: List = phone::ask(&mut *phone::connect()?, &Request::List)?;
    let mut out = std::io::stdout().lock();
    for s in songs.songs {
        writeln!(out, "{}\t{}\t{}\t{}", s.id, s.artist, s.album, s.title)?;
    }
    Ok(())
}

fn remove(ids: &[String]) -> Result<()> {
    let ids = ids.iter().map(|i| i.parse().with_context(|| format!("{i} isn't a song ID"))).collect::<Result<Vec<i64>>>()?;
    let done: Removed = phone::ask(&mut *phone::connect()?, &Request::Remove { ids: &ids })?;
    println!("Removed {} songs", done.removed);
    Ok(())
}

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
fn same(title: &str, artist: &str, album: &str, disc: u32, track: u32) -> (String, String, String, u32, u32) {
    (title.to_lowercase(), artist.to_lowercase(), album.to_lowercase(), disc.max(1), track)
}

fn add(paths: &[PathBuf], options: Options, verbose: bool) -> Result<()> {
    let start = Instant::now();
    for p in paths {
        ensure!(p.exists(), "{} doesn't exist", p.display());
    }
    let (mut tracks, covers, mut skipped) = read_all(&tags::find(paths)?, &options);
    ensure!(!tracks.is_empty(), "found no music to add");
    println!("Read {} songs in {:.1} s", tracks.len(), start.elapsed().as_secs_f32());

    let mut link = phone::connect()?;
    let hello: Hello = phone::ask(&mut *link, &Request::Hello)?;
    ensure!(hello.version == 1, "the phone has a different version of musicadd: update both");
    let on_phone: List = phone::ask(&mut *link, &Request::List)?;
    let mut seen: HashSet<_> = on_phone.songs.iter().map(|s| same(&s.title, &s.artist, &s.album, s.disc, s.track)).collect();
    // By album, so that its songs share one cover.
    tracks.sort_by_cached_key(|t| {
        let s = &t.song;
        (s.album_artist.clone().or(s.artist.clone()), s.album.clone(), s.disc, s.track, t.path.clone())
    });
    let all = tracks.len();
    tracks.retain(|t| {
        let s = &t.song;
        let (artist, album) = (s.artist.as_deref().unwrap_or(""), s.album.as_deref().unwrap_or(""));
        let new = seen.insert(same(&s.title, artist, album, s.disc.unwrap_or(0), s.track.unwrap_or(0)));
        if !new && verbose {
            println!("Already there: {}", t.path.display());
        }
        new
    });
    if tracks.len() < all {
        println!("{} already on the phone, or in the list twice", all - tracks.len());
    }
    let total: u64 = tracks.iter().map(|t| t.song.bytes).sum();
    let converting = tracks.iter().filter(|t| t.plan != Plan::AsIs).count();
    let art: u64 = tracks.iter().map(|t| t.art).sum();
    let about = if converting > 0 || art > 0 { "about " } else { "" };
    println!("Sending {} songs, {about}{} MB, to {} on iOS {}", tracks.len(), total / 1_000_000, hello.model, hello.ios);
    ensure!(total <= hello.free, "not enough space: the phone has room for {} MB", hello.free / 1_000_000);
    if art >= 1_000_000 {
        println!("Leaving out {} MB of covers inside the songs, as Music has its own", art / 1_000_000);
    }
    if converting > 0 {
        let ffmpeg = std::process::Command::new("ffmpeg").arg("-version").output();
        ensure!(ffmpeg.is_ok_and(|o| o.status.success()), "{converting} songs need converting, and ffmpeg isn't installed");
        println!("Converting {converting} of them on the way");
    }
    if tracks.is_empty() {
        return Ok(());
    }

    let sending = Instant::now();
    let queue = Queue::new(&tracks, options)?;
    let progress = Progress::new(verbose, tracks.len(), total);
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
        let sent = send_all(&mut *link, &tracks, &covers, progress, &queue, batch_sent);
        progress.finish();
        let wire = sending.elapsed().as_secs_f32();
        queue.stop();
        if sent.is_err() {
            link.hang_up(); // the listener still hears about the batches that arrived whole
        }
        (sent.map(|s| (wire, s)), listener.join().unwrap())
    });
    let ((wire, Sent { bytes, failed }), (added, ms, refused)) = match (sent, done) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(ours), Err(phones)) => bail!("{ours:#} ({phones:#}). Run the same command again to carry on"),
        (Err(e), _) | (_, Err(e)) => return Err(e),
    };
    skipped += failed;
    let (mb, secs) = (bytes as f32 / 1e6, sending.elapsed().as_secs_f32());
    println!("Added {added} songs, {mb:.0} MB, in {secs:.1} s ({:.1} MB/s)", mb / secs);
    println!("Sending took {wire:.1} s, importing on the phone {:.1} s", ms as f32 / 1000.0);
    if skipped > 0 {
        println!("{skipped} files were skipped, see above");
    }
    ensure!(refused == 0, "{refused} batches weren't added. Run the same command again to retry them");
    Ok(())
}

struct Sent {
    bytes: u64,
    failed: usize,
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
    let mut all = Sent { bytes: 0, failed: 0 };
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
                progress.update(songs, all.bytes, expected + estimate * (song.bytes - left) / song.bytes);
            }
            songs += 1;
            expected += estimate;
            if let Some(Made::Converted(p)) = made {
                std::fs::remove_file(p)?;
            }
            progress.update(songs, all.bytes, expected);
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
