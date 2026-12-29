<div align="center">

<img src="packaging/io.github.remorsa.smpx.svg" width="96" alt="SMPX icon">

# SMPX

**Special Music Player Cross-platform**

A lightweight music player for Linux and Android with one interface on every device.

**English** | [Русский](README.ru.md)

[Download](https://github.com/RemorsA/SMPX/releases) · [Install](#install) · [Getting started](#getting-started) · [Build from source](#build-from-source)

</div>

![SMPX on Linux](docs/screenshots/en/main.webp)

Written in Rust with a [Slint](https://slint.dev) UI: no web engine, no async runtime, about 28 MB on disk. It plays files from your music folder; nothing is uploaded anywhere.

## Features

- **Library from your music folder**: tags, covers, live folder watching
- **Search** by title, artist, album, genre and year; a catalog of artists, albums, genres and years; search history
- **Playlists** (`.m3u8`), favorites, most played, recently added and recently played
- **Folder playlists**: folders inside the music folder show up as playlists, nothing to create
- **Equalizer**: 10 bands, ready presets (Balanced, More bass, More treble, Bass boost, Clear, Vocal, Rock, Electronic, Classical) or your own
- **Bookmarks** inside long tracks (mixes, radio shows, audiobooks): the seek bar splits into parts, the current part is named under it
- **Tag editor**, including cover art
- **Interface color from the cover** of the playing track; dark and light themes
- **Resumes** where you stopped, even after a restart
- **Backup**: export settings, playlists, favorites, search history and play counts to a file and import them back; **auto backup** keeps them in one file in a folder you choose. If that folder is synced between devices (Syncthing or similar), the devices stay in sync too
- English and Russian
- Formats: MP3, AAC / M4A, FLAC, Ogg Vorbis, WAV

**Linux**: MPRIS (desktop media panel and media keys), PulseAudio, ALSA and JACK output with device choice, keyboard control.
**Android**: playback in the background, controls in the notification and on the lock screen.

## Screenshots

Light theme:

![Light theme](docs/screenshots/en/light.webp)

Bookmarks in a three-hour radio mix: the list opens from the label under the seek bar.

![Bookmarks](docs/screenshots/en/bookmarks.webp)
![Seek bar with bookmarks](docs/screenshots/bookmarks-bar.webp)

Android:

<p align="center">
  <img src="docs/screenshots/en/phone-list.webp" width="32%" alt="Track list on a phone">
  <img src="docs/screenshots/en/phone-now.webp" width="32%" alt="Now playing on a phone">
  <img src="docs/screenshots/en/phone-search.webp" width="32%" alt="Search on a phone">
</p>

## Install

Builds are on the [Releases](https://github.com/RemorsA/SMPX/releases) page.

### Linux

Needs x86_64 with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, Arch and newer), Wayland or X11, and a graphics driver with OpenGL (Mesa is enough). ALSA and fontconfig libraries are already there on any desktop system.

1. Download `smpx-<version>-linux-x86_64.tar.gz` from Releases.
2. Unpack it and run the installer, no `sudo` needed:

   ```sh
   tar -xzf smpx-*-linux-x86_64.tar.gz
   cd smpx-*-linux-x86_64/
   ./install.sh
   ```

3. SMPX appears in the application menu. From a terminal: `~/.local/bin/smpx`.

The installer puts three files into your home folder: `~/.local/bin/smpx`, a menu entry and an icon in `~/.local/share`. To update, run `./install.sh` from a newer archive. To remove, run `./install.sh --uninstall`. Settings and data stay in `~/.config/smpx` and `~/.local/share/smpx`; delete those folders too if you want everything gone.

For Void with musl, ARM and other systems, [build from source](#build-from-source).

### Android

Needs Android 11 or newer on a 64-bit ARM phone (almost any phone from recent years).

1. Download `smpx-<version>-android-arm64.apk` from Releases on the phone.
2. Open it. Android asks to allow installs from this source (the browser or the file manager): allow it and install.
3. Open SMPX, tap **Allow access** and turn on access to all files. The player reads music straight from the phone storage, so it needs this permission. Go back to the player.
4. The music folder is **Music** in the phone storage; it can be changed in the settings.

To update, install a newer APK over the old one: the data stays.

## Getting started

**Music folder.** On the first start nothing is scanned until you choose a folder: open **Settings** (the gear at the top right), then **Music folder** → **Choose…**, or type the path. With **Watch for changes** on, new and deleted files show up by themselves.

**Playing.** Click a track. The bottom bar has the seek bar, time (click it to switch to the remaining time) with the equalizer, shuffle and repeat on the right of it, then volume, previous / next and ±10 seconds. In a narrow window and on the phone the bar is smaller: tap the cover or the title to open **Now playing**, swipe down or tap the arrow to close it.

**Search.** Tap the search field at the top. Every word of the query matches the beginning of a word in the title, artist, album, genre or year. The tabs below are **History**, **Browse** (artists, albums, genres, years), **Playlists**, **Favorites**, **Most played**, **Recently added** and **Recently played**; the order and the visible tabs are set in the settings. The arrow on the left of the field brings back the whole library.

**Folder playlists.** If the music folder has folders inside (`Music/Rock`, `Music/Soundtracks`), each one is a playlist on the **Playlists** tab with every track from it and its subfolders. There is nothing to create: add or move files and the list follows. Turn it off in **Settings** → **LIBRARY** → **Folder playlists**.

**Equalizer.** The button with three sliders next to **Shuffle**: on the right of the time line under the seek bar, or on the **Now playing** screen. Pick a preset or drag the bands (±12 dB); moving a band turns the preset into **Custom**, a double click puts a band back to zero. The equalizer is built into the player, so it sounds the same on Linux and Android with any output, and auto backup carries it to your other devices. The spectrum under the playing track can be turned off in **OPTIMIZATION** → **Spectrum**.

**Track menu.** Right-click a track or press **⋯**: artist and album links, **About track** (all tags, **Edit** to change them and the cover), **Bookmarks**, **Add to favorites**, **Add to playlist**, **Select** (several tracks at once) and **Delete track** (to the trash on Linux).

**Bookmarks.** Open **Bookmarks** from the track menu or the **Now playing** screen, add one at the current time and give it a name. They are saved next to the track as a text file with the same name, `<track>.txt`, so they survive a reinstall and can be written by hand:

```
[0:03:06]
Don’t Look Any Further by Dennis Edwards (1984)

[0:07:03]
Caribbean Queen by Billy Ocean (1984)
```

**Backup.** **Settings** → **BACKUP**. **Export** saves settings, playlists, favorites, search history and play counts to `smpx-backup-YYYY-MM-DD_hh-mm.toml` in the folder you pick; **Import** takes such a file and, after a confirmation, replaces the data here with it. **Auto backup** is off by default: turn it on and choose a folder, and the player keeps its data there in one file, `smpx-backup.toml`, rewriting it after every change. After a reinstall, turn it on with the same folder: the player merges the file with what it has, nothing is lost. With that folder synced between a computer and a phone (Syncthing or similar), all devices share the file: each part (settings, search history, favorites, playlists) comes from where it changed last, and play counts from all devices add up. Device-own settings (music folder, volume, sound output) are not shared. Auto backup used to live in `smpx-backups` inside the music folder; an existing setup keeps that folder.

**Playing with the window closed.** **Settings** → **SOUND** → **Keep playing after the window is closed**. On Linux the player keeps going in the background and stays in the desktop media panel; on Android it keeps playing after the app is swiped away from recent apps.

### Keyboard (Linux)

| Keys | Action |
|---|---|
| Space | Play / pause |
| ← / → | 10 seconds back / forward |
| Ctrl+← / Ctrl+→ | Previous / next track |
| + / - | Louder / quieter |
| M | Mute |
| R | Repeat mode |
| S | Shuffle on / off |
| I | About the playing track |
| Ctrl+F | Search |
| Ctrl+, | Settings |
| Esc | Close the top window, leave selection, collapse **Now playing** |

The full list, with keys for the track list, search and menus, is in **Settings** → **KEYS**.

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

Android: `android/build.sh` builds `target/android/smpx.apk` without Gradle. It needs the Android SDK in `$ANDROID_HOME` (default `~/Android/Sdk`) with `platforms;android-36`, `build-tools;37.0.0` and `ndk;30.0.16248370`, the Rust target `aarch64-linux-android`, a JDK, `rsvg-convert` and `python3`. The APK is signed with your own key `$SMPX_KEYSTORE` (default `~/.android/smpx-release.jks`, alias `smpx`; the password is read from `$SMPX_KEYSTORE_PASS`, default `~/.android/smpx-release.pass`, or asked in the terminal). Without it the debug key `~/.android/debug.keystore` is used: such an APK does not install over the release builds.

## License

[GPL-3.0-or-later](LICENSE)
