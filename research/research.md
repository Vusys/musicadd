# Getting music into the iOS 6 Music app: findings (2026-12-31)

Read from iOS 6.1.6 (10B500, iPod touch 4G) in the Chestnut VM. "Measured" means run in that VM, against a scratch
database in `/tmp/mlprobe`.

## Step 1: done in the VM

`phone/` adds, lists and removes songs in the real library. Seven test songs (AAC and MP3, two albums with covers, one
title with accents, Japanese and `& <>`) went in within 0.3 s, played, survived a reboot and were removed again. The
library then matched its backup, apart from a `base_location` row and names in `sort_map`. Learned on the way:

- The importer reads the data source once more after the last song: getters must return nil there.
- Music refreshes while open, but only if the process that made the change lives about 1.5 s longer. The notice goes
  through the main queue, so waiting inside a main-queue block holds it back for good.
- The bulk importer doesn't work out sort names. Give it "Script" for "The Script".
- Save covers first, and delete them if the import fails.
- Apple's delete removes the rows and audio files, but leaves empty artists and albums (which keep their old sorting),
  `item_stats` rows and covers. `deleteArtworkForCacheID:` leaves the 268500717 picture on disk.
- A cover's file is `Artwork/<sha1[0]>/<sha1[1..8]>_<format>`, each byte `%x` without padding, the SHA-1 of the ID as text.
- `lctouch shot` is black in Chestnut 0.0.16. Read the screen from `/dev/shm/lt-*` instead.

## iPhone 4S, iOS 6.0 (10A403)

The same `musicadd` binary worked unchanged (library user_version 1140115, a slightly older schema). Seven songs: 0.7 s.
An MP3 played to its end, was counted as played, and Music went on to an AAC. After removal every table count matched
the backup. This 6.0 install has a 2.9 GB data partition, so it can't take a 16 GB test.

Writing random data to flash, one large file, one run each:

| Way | MB/s | 16 GB |
|---|---|---|
| Plain TCP through usbmux (`iproxy`) | 27.2 | 10 min |
| AFC (`afcclient put`) | 21.4 | 12.5 min |
| SSH through usbmux | 6.7 | 40 min |
| Plain TCP over Wi-Fi | 3.2 | 83 min |

The finished app, 220 songs with covers (1,029 MB, two batches): 54.3 s in all, 48.7 s sending, 9.6 s importing. Removing
them: 0.8 s. If a removed song is still paused in Music, Music later writes one harmless `item_stats` row back for it.

Converting: 99 FLAC songs to AAC 256 (637 MB) took 38.6 s in all, against 30.7 s for ffmpeg alone on 16 threads of a Ryzen
5800X. ALAC at 24-bit/48 kHz plays on the 4S.

A big library, still on the 4S: 5,000 four-second MP3s with 417 covers, 1,000 at a time. Importing took 20, 27, 37, 54 and
39 s per thousand. The cost is per song: 200-song batches were no faster than 50-song ones. 110 normal songs (514 MB) into
those 5,000 then took 26.2 s, 19.6 MB/s, the same as into an empty library, because importing overlaps with sending.
`integrity_check` was ok, Music played from it, and removing all 5,110 took 27 s.

iPhone 5, 6.1.4, a real collection after deleting the old iTunes library in Settings: 1,122 songs, 10,417 MB in 387.4 s
(26.9 MB/s), 39.3 s of it importing alongside. The reset had left albums, artists, play counts and covers, but no songs.

Eight good MP3s were refused at first: an APE tag at the end had binary data in `XLastScheduled`, which must be text.

Covers embedded in the songs of that collection: 1,132 pictures, 257 MB, 112 different ones. Music's own store needed 16 MB
for all of them, and shows covers without the embedded ones. Deleting music in Settings had left 1,759 covers (240 MB).
`item_extra`, `album`, `album_artist` and `composer` all point at covers: check all four before deleting one.

Not measured: a single 16 GB transfer.
`lctouch shot` and taps gave only a black picture here; `playctl` controls Music without the screen.

## Storage

- Library: `/var/mobile/Media/iTunes_Control/iTunes/MediaLibrary.sqlitedb` (SQLite, WAL, user_version 1140117).
  Schema in `schema-6.1.6.sql`. No triggers.
- A song is one row each in `item`, `item_extra`, `item_stats`, `item_search`, plus shared `item_artist`, `album`,
  `album_artist`, `composer`, `genre`, `location_kind`, `base_location` and `sort_map` rows. Songs have `media_type` 8.
- The file path is `base_location.path` (relative to `/var/mobile/Media`) + `item_extra.location`. Any folder works:
  Chestnut's imports play from `Media/LightTouch/<id>/`.
- `item_extra.integrity` must be valid or Music lists the song but won't play it (per Chestnut's notes). It is
  `ML3TrackIntegrityCompute(item_pid, media_type, location, file_size)`: no audio is read. FairPlay only answers a
  process with a `fairplay-client` entitlement; atc's 177554772 worked.
- Covers: `Artwork/xx/<hash>_<format>` beside the database, three sizes on this device, listed in `artwork_info`.
  Tracks of one album can share a cover.
- Don't write rows with plain SQL: sort order, grouping keys and integrity come from the framework's own functions.

## Two importers in MusicLibrary.framework

| | `ML3TrackImporter importTrack:` | `ML3MusicLibrary importTracksFromDataSource:progressHandler:` |
|---|---|---|
| Used by | Chestnut's `itmedia`; the framework's per-track path | Home Sharing |
| Transaction | one per song | one for the whole batch |
| Measured | 100 songs: 2.9 s empty, 3.6 s with 3,000 present | 3,000: 7.5 s. +500: 2.8 s. +1: 0.33 s |

The data source is any object with `seekToStart`, `hasNextTrack` (index < count), `seekToNextTrack`, about 80
`currentTrack...` getters and about 30 `getCurrentTrack...:` methods that write into a `sqlite3_context` (title, artwork ID,
lyrics...). Signatures can be copied at runtime from HomeSharing's `HSDAAPML3TrackDataSource`. The progress block must
not be nil. It has fields for gapless delay/drain and volume normalisation.

Bulk import stamps `integrity` itself (a song added after the one `updateTrackIntegrity` pass had it; that pass takes
2.4 s for 3,000 songs if ever needed). It does not make the built-in playlists or covers.

Also measured: delete 500 songs with `+[ML3Track deleteFromLibrary:...]` 0.3 s (50 empty album rows stayed behind);
covers about 50 ms each at 600x600, 43 ms at 320x320.

## Trap: orphan cleanup

`-[ML3MusicLibrary removeOrphanedTracks]` deletes audio files without a row in `iTunes_Control/Music`, `Purchases`,
`Podcasts` and `CloudAssets`. It is called in `coerceValidDatabase` (around rebuilding a broken database), in
`resetAllContents`, and by Apple's sync plug-in. Keep our files in a folder of our own.

## What iTunes does

`atc` + `/System/Library/SyncBundles/MusicLibrary.syncBundle`. iTunes leaves a plist of operations (`insert_track`,
`update_track`, `delete_track`...) in `iTunes_Control/Sync/Media/`, signed (`GrappaVerify`, .cig). Rows go in one at a
time, then `atc` handles each file as a separate asset. A reset sync erases tracks that aren't OTA/cloud/restore, so
syncing with iTunes later can wipe ours. The signature is why PC-only tools can't do this; on-device code skips it.

## Prior work

- `contrib/it-media` in samhenrigold/qemu-ios: one song per run, 3.1 to 10.3.3. Best public notes.
- rannvijay11/musicimport-ios421: iOS 4.2.1, single file, CLI + iFile hook.
- Bridge (Jonas Gessner), Gremlin: closed.
