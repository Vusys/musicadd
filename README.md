# musicadd

Adds and removes music on an iPhone, iPad or iPod touch running iOS 6, over USB, without iTunes.
Songs land in Apple's own Music app, with their covers, ready to play.

```
musicadd add ~/Music/Album another.mp3   # files or folders; songs already on the phone are skipped
musicadd list                            # songs, with their IDs
musicadd remove ID...                    # removes songs and their files
```

An iPhone 4S took 220 songs (1 GB) in 54 seconds.

It takes MP3, AAC and Apple Lossless, up to 48 kHz. Converting other formats isn't built yet, so those are skipped.

## Install

You need a jailbroken device on iOS 6, and Linux with `usbmuxd`.

1. Phone, with [Theos](https://theos.dev): `make -C phone package FINALPACKAGE=1`, copy `phone/packages/*.deb` to the phone
   and run `dpkg -i` on it. Open Music once if you never have.
2. Computer: `cargo install --path app`

## How it works

- `app/`: the Rust app. It reads tags and covers, then streams everything over one USB connection.
- `phone/`: the phone's half. iOS starts it when the computer connects and it exits afterwards. It hands songs to the
  bulk importer Apple built for Home Sharing, so the library stays exactly as Apple's code makes it. The messages are
  described at the top of `phone/main.m`.
- `research/`: how the iOS 6 music library works, and the small tools used to find out.

The phone only listens on 127.0.0.1, so it can't be reached over Wi-Fi. There is no password: any computer the phone is
plugged into, and any app on it, could use it.

Syncing with iTunes afterwards is untested, and may erase songs that iTunes didn't add.
Songs are kept in `/var/mobile/Media/MusicAdd`.

With more than one phone connected, set `MUSICADD_PHONE` to the serial number. `MUSICADD_ADDR=host:port` connects over TCP
instead of USB, for testing against a VM through an SSH tunnel.
