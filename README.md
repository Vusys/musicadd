# musicadd

Adds and removes music on an iPhone, iPad or iPod touch running iOS 6, over USB, without iTunes.
Songs land in Apple's own Music app, with their covers, ready to play.

```
musicadd add ~/Music/Album another.mp3   # files or folders; songs already on the phone are skipped
musicadd sync ~/Music/Phone              # the same, and deletes songs that are gone from the folder
musicadd list                            # songs, with their IDs
musicadd remove ID...                    # removes songs and their files
musicadd phones                          # what's connected
```

`sync` shows what it will delete and asks first. It only deletes songs that musicadd put on the phone, and `--dry-run` shows
the plan without doing anything. Songs count as the same if title, artist, album, disc and track number match, so changing
those in your files sends the song again, and changing anything else doesn't.

An iPhone 5 took 1,122 songs (10.4 GB) in 6 minutes 27 seconds. On an iPhone 4S, 99 FLAC songs took 39 seconds, converting included.

MP3, AAC and Apple Lossless up to 48 kHz are sent as they are. FLAC, WAV, AIFF, Ogg, Opus, APE, WavPack and anything above
48 kHz is converted to AAC first, which needs `ffmpeg`. Your own files are never changed. Options for `add` and `sync`:

- `--lossless`: convert lossless music to Apple Lossless instead of AAC
- `--shrink`: convert Apple Lossless files to AAC too, to save space
- `--keep-art`: keep the cover inside each song too
- `-v` or `--verbose`: show each song as it is sent
- `--bitrate N`: kbit/s for converted AAC, 64 to 320 (256 if you don't say)

## Install

You need a jailbroken device on iOS 6, and 64-bit Linux with `usbmuxd`. Both files are in the
[latest release](https://github.com/Vusys/musicadd/releases/latest).

1. Phone: add `http://vusys.github.io/cydia` in Cydia under Manage > Sources and install musicadd from there, or copy the
   `.deb` to the phone and run `dpkg -i` on it as root. Open Music once if you never have.
2. Computer: unpack the `.tar.gz` and put `musicadd` somewhere on your `PATH`, such as `~/.local/bin`.
3. Plug the phone in and run `musicadd phones` to see that it's there.

To build them yourself, run `make -C phone package FINALPACKAGE=1` with [Theos](https://theos.dev), and
`cargo install --path app`.

## How it works

- `app/`: the Rust app. It reads tags and covers, then streams everything over one USB connection.
- `phone/`: the phone's half. iOS starts it when the computer connects and it exits afterwards. It hands songs to the
  bulk importer Apple built for Home Sharing, so the library stays exactly as Apple's code makes it. The messages are
  described at the top of `phone/main.m`.
- `research/`: how the iOS 6 music library works, and the small tools used to find out.

The phone only listens on 127.0.0.1, so it can't be reached over Wi-Fi. There is no password: any computer the phone is
plugged into, and any app on it, could use it.

Covers go into Music's own store, once per album, and are left out of the songs themselves to save space. So treat the phone
as a copy: songs taken back off it have no cover inside.

Deleting music in Settings leaves its covers on the phone. `musicadd covers` on the phone lists covers no song uses, and
`musicadd covers delete` deletes them.

Syncing with iTunes afterwards is untested, and may erase songs that iTunes didn't add.
Songs are kept in `/var/mobile/Media/MusicAdd`.

With more than one phone connected, musicadd asks which one. To say it up front, use `--phone` or set `MUSICADD_PHONE` to a
name, a model such as `"iphone 4s"`, or the start of a serial number. `MUSICADD_ADDR=host:port` connects over TCP
instead of USB, for testing against a VM through an SSH tunnel.
