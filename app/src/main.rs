mod phone;
mod tags;
mod usb;

use anyhow::{Context, Result, bail, ensure};
use phone::{Added, Hello, Link, List, Removed, Request, Song};
use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const USAGE: &str = "Adds and removes music on an iOS 6 phone over USB.

  musicadd add FILE|FOLDER...   add music. Songs that are already on the phone are skipped
  musicadd list                 list the phone's songs, with their IDs
  musicadd remove ID...         remove songs, and their files, from the phone";

/// The phone imports one batch while the next arrives. If the cable is pulled, only unfinished batches are lost.
const BATCH: usize = 200;

struct Track {
    path: PathBuf,
    song: Song,
    cover: Option<u64>,
}

type Covers = HashMap<u64, Vec<u8>>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("add") if !rest.is_empty() => add(&rest.iter().map(PathBuf::from).collect::<Vec<_>>()),
        Some("list") if rest.is_empty() => list(),
        Some("remove") if !rest.is_empty() => remove(rest),
        _ => bail!("{USAGE}"),
    }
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
fn read_all(files: &[PathBuf]) -> (Vec<Track>, Covers, usize) {
    let next = AtomicUsize::new(0);
    let found = Mutex::new((Vec::new(), Covers::new(), 0));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            s.spawn(|| {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let read = tags::read(path);
                    let mut found = found.lock().unwrap();
                    match read {
                        Ok((song, cover)) => {
                            let cover = cover.map(|data| {
                                let mut h = DefaultHasher::new();
                                data.hash(&mut h);
                                found.1.entry(h.finish()).or_insert(data);
                                h.finish()
                            });
                            found.0.push(Track { path: path.clone(), song, cover });
                        }
                        Err(e) => {
                            eprintln!("Skipped {}: {e}", path.display());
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

fn add(paths: &[PathBuf]) -> Result<()> {
    let start = Instant::now();
    for p in paths {
        ensure!(p.exists(), "{} doesn't exist", p.display());
    }
    let (mut tracks, covers, skipped) = read_all(&tags::find(paths)?);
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
        seen.insert(same(
            &s.title,
            s.artist.as_deref().unwrap_or(""),
            s.album.as_deref().unwrap_or(""),
            s.disc.unwrap_or(0),
            s.track.unwrap_or(0),
        ))
    });
    if tracks.len() < all {
        println!("{} already on the phone, or in the list twice", all - tracks.len());
    }
    let total: u64 = tracks.iter().map(|t| t.song.bytes).sum();
    println!("Sending {} songs, {} MB, to {} on iOS {}", tracks.len(), total / 1_000_000, hello.model, hello.ios);
    ensure!(total <= hello.free, "not enough space: the phone has room for {} MB", hello.free / 1_000_000);
    if tracks.is_empty() {
        return Ok(());
    }

    let sending = Instant::now();
    let batches = tracks.len().div_ceil(BATCH);
    let mut replies = link.split()?;
    let (sent, done) = std::thread::scope(|s| {
        // Listens while songs go out, so that neither side waits for the other.
        let listener = s.spawn(move || -> Result<(usize, u64, usize)> {
            let (mut added, mut ms, mut refused) = (0, 0, 0);
            for _ in 0..batches {
                match phone::receive::<Added>(&mut *replies)? {
                    Ok(a) => (added, ms) = (added + a.added, ms + a.ms),
                    Err(e) => {
                        eprintln!("\nA batch wasn't added: {e}");
                        refused += 1;
                    }
                }
            }
            Ok((added, ms, refused))
        });
        let sent = send_all(&mut *link, &tracks, &covers, total);
        let wire = sending.elapsed().as_secs_f32();
        if sent.is_err() {
            drop(link); // the listener still hears about the batches that arrived whole
        }
        (sent.map(|()| wire), listener.join().unwrap())
    });
    // If the phone gave a reason, that says more than a broken connection does.
    let (added, ms, refused) = done?;
    let wire = sent?;
    let (mb, secs) = (total as f32 / 1e6, sending.elapsed().as_secs_f32());
    println!("Added {added} songs, {mb:.0} MB, in {secs:.1} s ({:.1} MB/s)", mb / secs);
    println!("Sending took {wire:.1} s, importing on the phone {:.1} s", ms as f32 / 1000.0);
    ensure!(refused == 0, "{refused} of {batches} batches weren't added. Run the same command again to retry them");
    if skipped > 0 {
        println!("{skipped} files were skipped, see above");
    }
    Ok(())
}

fn send_all(link: &mut dyn Link, tracks: &[Track], covers: &Covers, total: u64) -> Result<()> {
    let show = std::io::stdout().is_terminal();
    let (start, mut sent, mut percent) = (Instant::now(), 0, u64::MAX);
    let mut buf = vec![0; 1 << 20];
    for batch in tracks.chunks(BATCH) {
        let mut order: Vec<u64> = batch.iter().filter_map(|t| t.cover).collect();
        order.sort_unstable();
        order.dedup();
        let pictures: Vec<(u64, Vec<u8>)> = order.iter().filter_map(|h| Some((*h, tags::shrink(&covers[h])?))).collect();
        let songs: Vec<Song> = batch
            .iter()
            .map(|t| Song { cover: pictures.iter().position(|(h, _)| Some(*h) == t.cover).map(|i| i as u32), ..t.song.clone() })
            .collect();
        phone::send(link, &Request::Add { songs: songs.iter().collect(), covers: pictures.iter().map(|(_, p)| p.len() as u64).collect() })?;
        for (_, p) in &pictures {
            link.write_all(p)?;
        }
        for t in batch {
            let mut file = File::open(&t.path).with_context(|| format!("can't open {}", t.path.display()))?;
            let mut left = t.song.bytes;
            while left > 0 {
                let n = buf.len().min(left as usize);
                file.read_exact(&mut buf[..n]).with_context(|| format!("{} changed while it was being sent", t.path.display()))?;
                link.write_all(&buf[..n])?;
                left -= n as u64;
                sent += n as u64;
                if show && sent * 100 / total != percent {
                    percent = sent * 100 / total;
                    print!("\r{percent:3}%  {:.1} MB/s ", sent as f32 / 1e6 / start.elapsed().as_secs_f32());
                    std::io::stdout().flush()?;
                }
            }
        }
    }
    if show {
        println!();
    }
    Ok(())
}
