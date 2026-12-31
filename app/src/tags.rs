//! Reads what the phone needs to know from a music file, and finds the files.

use crate::Track;
use crate::convert::{self, Options, Plan, Sound};
use crate::phone::Song;
use anyhow::{Context, Result, bail};
use image::ImageFormat;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};

/// Folders are searched for anything that looks like music, which leaves out videos. Files named directly are always tried.
pub fn find(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    const MUSIC: [&str; 12] = ["mp3", "m4a", "m4b", "aac", "flac", "ogg", "opus", "wav", "aif", "aiff", "ape", "wv"];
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

/// Some software ends MP3s with an APE tag that breaks the format's own rules, and lofty then refuses the whole file.
/// The ID3 tags have everything that matters here, so this reads such a file as if the APE tag weren't there.
pub fn read_mp3(data: &[u8]) -> Result<TaggedFile> {
    if let Ok(file) = Probe::with_file_type(Cursor::new(data), FileType::Mpeg).read() {
        return Ok(file);
    }
    // The size of the ID3v2 tag, whose cover could contain anything, in four bytes of seven bits.
    let audio =
        if data.starts_with(b"ID3") && data.len() > 10 { 10 + data[6..10].iter().fold(0, |n, b| n << 7 | usize::from(b & 127)) } else { 0 };
    let mut data = data.to_vec();
    let after = data.get(audio..).unwrap_or_default();
    if let Some(ape) = after.windows(8).position(|w| w == b"APETAGEX") {
        let id3v1 = data[data.len().saturating_sub(128)..].to_vec();
        data.truncate(audio + ape);
        if id3v1.starts_with(b"TAG") {
            data.extend(id3v1);
        }
    }
    Ok(Probe::with_file_type(Cursor::new(data), FileType::Mpeg).read()?)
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
    let file: TaggedFile = match probe.read() {
        Err(_) if format == FileType::Mpeg => read_mp3(&std::fs::read(path)?)?,
        other => other?,
    };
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
    let (mut cover, mut art) = (None, 0);
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        fill(&mut song, tag);
        let front = tag.pictures().iter().find(|p| p.pic_type() == PictureType::CoverFront);
        if plan == Plan::AsIs && !options.keep_art {
            art = tag.pictures().iter().map(|p| p.data().len() as u64).sum();
            song.bytes = song.bytes.saturating_sub(art).max(1);
        }
        cover = front.or_else(|| tag.pictures().first()).map(|p| p.data().to_vec());
    }
    if song.title.is_empty() {
        song.title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    Ok((Track { path: path.into(), song, cover: None, plan, art, rate: sound.rate, channels: sound.channels }, cover))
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

/// The cover as JPEG or PNG, and no bigger than an iOS 6 screen needs, since that only slows the phone down.
/// Returns None for pictures it can't read.
pub fn shrink(cover: &[u8]) -> Option<Vec<u8>> {
    const MAX: u32 = 1024;
    let format = image::guess_format(cover).ok()?;
    let picture = image::load_from_memory_with_format(cover, format).ok()?;
    let fits = picture.width() <= MAX && picture.height() <= MAX;
    if fits && cover.len() < 1 << 20 && matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return Some(cover.to_vec());
    }
    let small = if fits { picture } else { picture.resize(MAX, MAX, image::imageops::FilterType::Triangle) };
    let mut jpeg = Vec::new();
    small.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88)).ok()?;
    Some(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_reach_the_phone_in_a_format_it_knows() {
        let picture = |side: u32, format: ImageFormat| {
            let mut data = Cursor::new(Vec::new());
            image::RgbImage::from_fn(side, side, |x, y| image::Rgb([x as u8, y as u8, 90])).write_to(&mut data, format).unwrap();
            data.into_inner()
        };
        for format in [ImageFormat::Bmp, ImageFormat::Gif, ImageFormat::Tiff, ImageFormat::WebP] {
            let made = shrink(&picture(600, format)).unwrap();
            assert_eq!(image::guess_format(&made).unwrap(), ImageFormat::Jpeg, "{format:?}");
            assert_eq!(image::load_from_memory(&made).unwrap().width(), 600);
        }
        let small = picture(600, ImageFormat::Jpeg);
        assert_eq!(shrink(&small).unwrap(), small); // untouched
        assert_eq!(image::load_from_memory(&shrink(&picture(1500, ImageFormat::Png)).unwrap()).unwrap().width(), 1024);
        assert!(shrink(b"not a picture").is_none());
    }

    /// XLastScheduled holds binary data but is marked as text, as found in real files.
    #[test]
    fn a_broken_ape_tag_costs_nothing() {
        let path = std::env::temp_dir().join(format!("musicadd-ape-{}.mp3", std::process::id()));
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=5", "-metadata", "title=Fine", "-metadata", "track=8/9"])
            .arg(&path)
            .status();
        assert!(ok.unwrap().success());
        let clean = read(&path, &Options::default()).unwrap().0.song;

        let mut item = [4u32.to_le_bytes(), 0u32.to_le_bytes()].concat();
        item.extend(b"XLastScheduled\0\xff\xfe\x80\x01");
        let part = |flags: u32| {
            let mut h = b"APETAGEX".to_vec();
            for n in [2000, item.len() as u32 + 32, 1, flags, 0, 0] {
                h.extend(n.to_le_bytes());
            }
            h
        };
        let mut data = std::fs::read(&path).unwrap();
        data.extend([part(0xa000_0000), item.clone(), part(0x8000_0000)].concat());
        std::fs::write(&path, &data).unwrap();

        assert!(lofty::read_from_path(&path).is_err(), "lofty copes by itself now, so read_mp3 can go");
        let song = read(&path, &Options::default()).unwrap().0.song;
        assert_eq!((song.title.as_str(), song.track, song.ms), ("Fine", Some(8), clean.ms));
        assert_eq!(song.bytes, data.len() as u64);
        std::fs::remove_file(path).unwrap();
    }
}
