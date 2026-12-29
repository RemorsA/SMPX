# SMPX

**Special Music Player Cross-platform** - a lightweight music player for Linux and Android with one interface on every device.

Written in Rust with a [Slint](https://slint.dev) UI: no web engine, no async runtime, about 28 MB on disk.

> Early version. Things may change between releases.

## Features

- Library from your music folder: tags, covers, live folder watching
- Search by title, artist, album, genre and year; catalog of artists, albums, genres and years; search history
- Playlists (`.m3u8`), favorites, most played, recently added and recently played
- Bookmarks inside long tracks, stored in a `.txt` file next to the track
- Tag editor
- Interface color taken from the cover of the playing track; dark and light themes
- Resumes where you stopped
- Auto backup into the music folder: settings, playlists, favorites and play counts come back after a reinstall. If the music folder is synced between devices (Syncthing or similar), the devices stay in sync too
- English and Russian
- Formats: MP3, AAC / M4A, FLAC, Ogg Vorbis, WAV

Linux: MPRIS (desktop media panel and keys), PulseAudio, ALSA and JACK output with device choice.
Android: playback in the background, controls in the notification and on the lock screen.

## Platforms

- Linux: developed on Arch; aimed at Ubuntu 22.04 and newer and Void (glibc and musl)
- Android 11 and newer (arm64)

## Download

Builds are on the [Releases](https://github.com/RemorsA/SMPX/releases) page.

## Build from source

Linux needs Rust (edition 2024), `pkg-config` and the ALSA, fontconfig and JACK development files (`libasound2-dev libfontconfig-dev libjack-jackd2-dev` on Ubuntu, `alsa-lib fontconfig` and `pipewire-jack` or `jack2` on Arch). JACK is only needed to build: SMPX loads it at run time and starts without it.

```sh
cargo build --release
./target/release/smpx
```

Install into `~/.local` (binary, menu entry, icon) and remove it again:

```sh
packaging/install-local.sh
packaging/install-local.sh --uninstall
```

Android: `android/build.sh` builds `target/android/smpx.apk` without Gradle. It needs the Android SDK in `$ANDROID_HOME` (default `~/Android/Sdk`) with `platforms;android-36`, `build-tools;37.0.0` and `ndk;30.0.16248370`, the Rust target `aarch64-linux-android`, a JDK, `rsvg-convert` and `python3`. The APK is signed with the key in `$ANDROID_DEBUG_KEYSTORE` (default `~/.android/debug.keystore`).

## License

[GPL-3.0-or-later](LICENSE)

---

## По-русски

**SMPX** - лёгкий музыкальный плеер для Linux и Android с одним интерфейсом на всех устройствах. Rust и Slint, без веб-движка.

Умеет: библиотека из папки с музыкой, поиск и каталог, плейлисты и избранное, закладки в длинных треках, правка тегов, цвет интерфейса по обложке, продолжение с места, автобэкап в папку с музыкой (данные возвращаются после переустановки, а через Syncthing синхронизируются устройства), русский и английский.

Сборки - на странице [Releases](https://github.com/RemorsA/SMPX/releases), сборка из исходников - выше.
