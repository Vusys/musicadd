//! Reads what the phone needs to know from a music file, and finds the files.

use crate::Track;
use crate::convert::{self, Options, Plan, Sound};
use crate::phone::Song;
use anyhow::{Context, Result, bail};
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// Folders are searched for anything that looks like music. Files named directly are always tried.
pub fn find(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    const MUSIC: [&str; 13] = ["mp3", "m4a", "m4b", "mp4", "aac", "flac", "ogg", "opus", "wav", "aif", "aiff", "ape", "wv"];
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| format!("can't read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            // Doesn't follow linked folders, which could loop.
            if entry.file_type()?.is_dir() {
                walk(&path, found)?;
            } else if path.is_file() && !entry.file_name().to_string_lossy().starts_with('.') {
                let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                if MUSIC.contains(&ext.as_str()) {
                    found.push(path);
                }
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    for path in paths {
        if path.is_dir() { walk(path, &mut found)? } else { found.push(path.clone()) }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

fn text(s: Option<impl AsRef<str>>) -> Option<String> {
    let s = s?.as_ref().replace('\0', " ").trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// The song, how to send it, and its cover exactly as it is in the file.
pub fn read(path: &Path, options: &Options) -> Result<(Track, Option<Vec<u8>>)> {
    let probe = Probe::open(path)?.guess_file_type()?;
    let Some(format) = probe.file_type() else { bail!("not a kind of music file musicadd can read") };
    let codec = if format == FileType::Mp4 {
        Mp4File::read_from(&mut BufReader::new(File::open(path)?), ParseOptions::new())?.properties().codec()
    } else {
        None
    };
    let file: TaggedFile = probe.read()?;
    let sound = file.properties();
    let apple_lossless = codec == Some(Mp4Codec::ALAC);
    let sound = Sound {
        playable: format == FileType::Mpeg || apple_lossless || codec == Some(Mp4Codec::AAC),
        lossless: apple_lossless || matches!(format, FileType::Flac | FileType::Wav | FileType::Aiff | FileType::Ape | FileType::WavPack),
        bare_aac: format == FileType::Aac,
        rate: sound.sample_rate().unwrap_or(44_100),
        channels: sound.channels().unwrap_or(2),
    };
    let ms = file.properties().duration().as_millis() as u64;
    let plan = convert::plan(&sound, options);
    let (ext, kind) = match plan {
        Plan::AsIs if format == FileType::Mpeg => ("mp3", "MPEG audio file"),
        Plan::Lossless => ("m4a", "Apple Lossless audio file"),
        Plan::AsIs if apple_lossless => ("m4a", "Apple Lossless audio file"),
        _ => ("m4a", "AAC audio file"),
    };
    let bytes = convert::estimate(plan, path.metadata()?.len(), ms, options);
    let mut song = Song { ext, kind, ms, bytes, ..Song::default() };
    let mut cover = None;
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        fill(&mut song, tag);
        let front = tag.pictures().iter().find(|p| p.pic_type() == PictureType::CoverFront);
        cover = front.or_else(|| tag.pictures().first()).map(|p| p.data().to_vec());
    }
    if song.title.is_empty() {
        song.title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    Ok((Track { path: path.into(), song, cover: None, plan, rate: sound.rate, channels: sound.channels }, cover))
}

fn fill(song: &mut Song, tag: &Tag) {
    song.title = text(tag.title()).unwrap_or_default();
    song.artist = text(tag.artist());
    song.album = text(tag.album());
    song.album_artist = text(tag.get_string(ItemKey::AlbumArtist));
    song.genre = text(tag.genre());
    song.composer = text(tag.get_string(ItemKey::Composer));
    song.track = tag.track();
    song.track_count = tag.track_total();
    song.disc = tag.disk();
    song.disc_count = tag.disk_total();
    song.year = tag.date().map(|d| d.year.into());
    song.compilation = tag.get_string(ItemKey::FlagCompilation).is_some_and(|v| v.trim() == "1");
}

/// Covers bigger than any iOS 6 screen shows them only slow the phone down. Returns None for pictures it can't use.
pub fn shrink(cover: &[u8]) -> Option<Vec<u8>> {
    const MAX: u32 = 1024;
    let picture = image::load_from_memory(cover).ok()?;
    let fits = picture.width() <= MAX && picture.height() <= MAX;
    if fits && cover.len() < 1 << 20 {
        return Some(cover.to_vec());
    }
    let small = if fits { picture } else { picture.resize(MAX, MAX, image::imageops::FilterType::Triangle) };
    let mut jpeg = Vec::new();
    small.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88)).ok()?;
    Some(jpeg)
}
