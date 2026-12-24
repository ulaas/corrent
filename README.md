# Corrent

[![CI](https://github.com/ulaas/corrent/actions/workflows/ci.yml/badge.svg)](https://github.com/ulaas/corrent/actions/workflows/ci.yml)
[![CodeQL](https://github.com/ulaas/corrent/actions/workflows/codeql.yml/badge.svg)](https://github.com/ulaas/corrent/actions/workflows/codeql.yml)
[![License: MIT or Apache-2.0](https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-blue)](#license)

**Your own media server and player, with a BitTorrent client built in.**

Corrent organizes your movies, shows, music and photos into libraries and plays them anywhere: in a
native desktop app with an embedded mpv player, in the browser, on a TV or on a Chromecast. Unlike
other media servers, the torrent engine is part of it: downloads land in your libraries, you can
watch while they download, and Sonarr and Radarr can use it as their download client.
Written in Rust, with an [egui](https://github.com/emilk/egui) desktop app, a Svelte web client,
[libmpv](https://mpv.io/) for playback and transcoding, and the [librqbit](https://github.com/ikatson/rqbit) engine.

Website: **[ulaas.github.io/corrent](https://ulaas.github.io/corrent/)** · Downloads:
[Releases](https://github.com/ulaas/corrent/releases) · Server guide: [docs/SERVER.md](docs/SERVER.md) ·
Changes: [CHANGELOG.md](CHANGELOG.md)

<p align="center">
  <img src="site/img/media-home.webp" width="900"
       alt="Corrent's media home: Sintel at the top with Resume watching, and a Continue watching row with Sintel, Big Buck Bunny and an episode of Caminandes">
</p>

## One app, or a server and clients

| | |
|---|---|
| **`corrent`**, the desktop app | Runs everything on its own for one person: libraries, the player and the torrent engine. It can also pair with a server and act as its client. Windows, Linux, macOS. |
| **`correntd`**, the server | Headless and multi-user, for a home server or NAS: libraries, transcoding, the torrent engine, the API and the web client over HTTPS. Runs as a systemd, launchd or Windows service, or in [Docker](packaging/server/docker). |
| **Web client** | Served by the server itself: an installable web app for desktop, phone and TV browsers, with its own player. |
| **TV mode** | `corrent --tv`: a full-screen, 10-foot interface driven by arrow keys, a remote or a gamepad. |

## Media

<p align="center">
  <img src="site/img/media-item-sm.webp" width="440" alt="A film's page: backdrop, plot, genres, director and the file's tracks">
  <img src="site/img/media-player-sm.webp" width="440" alt="The built-in player, paused, with its controls">
</p>

**Libraries**
- Movies, shows, music and photos, scanned and watched for changes, with metadata and artwork from
  plugins (TMDB, MusicBrainz and the Cover Art Archive built in) and manual Identify
- Frame thumbnails, trickplay previews on the seek bar, cast and crew pages, collections, playlists and search
- Continue watching, Next up and watch state for every user

**Playback**
- Direct play when the device can, direct stream (MKV with H.264/HEVC is repackaged without
  re-encoding) and transcoding through libmpv with NVENC and Quick Sync detection
- Subtitles from the library, the web or a file you choose; audio tracks, chapters, resume,
  picture in picture
- Sound processing: a 10-band equalizer, Night mode, Clearer dialogue, headphone crossfeed and a
  loudness leveller, with loudness meters and A/V stats over the picture
- Casting to Chromecasts with device volume, tracks and queueing; Watch together; DLNA

**Torrents feed the library**
- Finished downloads are imported into a library (in place, hard link or copy), with seeding goals
  and a guard against deleting what a library still uses
- A wanted list with quality profiles, "Follow new episodes" for shows, and releases you can grab
  from an item's page
- Play while downloading, both in the desktop player and through the server
- A qBittorrent-compatible API, so Sonarr, Radarr and similar tools can use Corrent as their download client

**Server**
- Multiple users with permissions, devices paired by a short code, an audit log
- HTTPS with the server's own certificate authority (pinned by the clients) or Let's Encrypt
- Found on the local network automatically; reachable from outside without port forwarding through
  Corrent Connect (peer-to-peer over [iroh](https://github.com/n0-computer/iroh)), or with UPnP/NAT-PMP port mapping
- Scheduled tasks, notifications (ntfy, Discord, webhooks), backups, Prometheus metrics, sandboxed
  WebAssembly plugins, and an MCP bridge for AI agents

## Torrent client

The torrent side is a complete client of its own, also usable without any libraries.

<p align="center">
  <img src="site/img/list.webp" width="900"
       alt="Corrent's torrent list with status filters and categories in the sidebar">
</p>

**Adding torrents**
- `.torrent` files, magnet links, info hashes and `http(s)` links to `.torrent` files
- Opens magnet links from your browser and `.torrent` files from your file manager
  (one click in Settings → General → *Open with Corrent*, or `corrent --register`)
- Single instance: launching Corrent again hands the link to the running window
- Add dialog with metadata preview (magnets are resolved first), file tree selection,
  save folder (default: a `Corrent` folder in Downloads) with recent folders, categories, tags and free-space check
- Drag & drop `.torrent` files or text files with magnet links; paste a magnet anywhere (Ctrl+V)
- Watch folders with per-folder category, save path and start-paused options
- Batch add dialog for many torrents at once; import from qBittorrent, Transmission and Deluge
  (data is verified in place, never downloaded again)
- Create torrents (private flag, comment, piece size) and start seeding them right away

**Discover**
- RSS/Atom feeds with download rules: words or regex, exclusions, episode filters
  (`1x1-5;8`), one release per episode, per-rule category and folder — each item is added once,
  also across restarts
- Search through Torznab providers you configure (Jackett, Prowlarr, …)

**Managing**
- Virtualized list that stays fast with thousands of torrents; two-line rows or compact mode
- Sort by any column, show/hide columns (right-click the header), multi-select, full context menu
- Sidebar filters by status, category (nested with `/`), tag and tracker, with live counts
- Queue with active download/upload/total limits; slow torrents can be excluded
- Seeding limits by ratio, seeding time or inactivity (pause or remove), with per-torrent overrides
- Move data, force recheck, add trackers, rename, copy magnet/hash, open folder
- Per-torrent and per-category speed limits; per-file priorities (high/normal/low)
- Drag rows to reorder the queue; optional per-row activity graphs
- Play media files in your player while they download (local streaming with seeking)
- Undo for removed torrents; "when downloads finish": quit, sleep or shut down after a countdown
- Details panel: general stats, file tree with per-file progress and selection, peers with live
  speeds, trackers, a piece map and speed graphs

**Network**
- DHT, PEX, local peer discovery, UPnP port forwarding, IPv6, uTP (experimental)
- Global and alternative speed limits with a weekly schedule
- SOCKS5 proxy, interface binding (e.g. a VPN adapter), connection limits
- IP filter: blocklist and allowlist (URL or file, plain or gzip) plus your own addresses
- Falls back to a random port if the configured one is unavailable

**Remote control** (off by default)
- qBittorrent-compatible Web API, so Sonarr, Radarr and similar tools can use Corrent as their
  download client; a small web interface at the same address
- Local-only unless you allow other devices; password required (stored as a PBKDF2 hash)

## Desktop app

- Custom title bar in the app's own style (native window buttons on macOS)
- Dark and light themes (or follow the system), six accent colors plus a custom color,
  interface scaling, speed units, animations
- System tray with quick actions, close/minimize to tray, start minimized
- Desktop notifications, run a program on completion (`%N %F %D %C %T %Z %I` placeholders)
- Statistics, in-app log viewer, keyboard shortcuts throughout
- Palettes (Corrent, Nord, Solarized, High contrast, your own via a theme editor with
  `theme.toml` import/export); follows Windows contrast themes
- Screen-reader support (AccessKit), keyboard focus rings, labelled icon buttons
- English and Turkish (follows the system language or pick one in Settings → Appearance)

## Stability

- The engine runs on its own async runtime; the UI only reads immutable snapshots, so it never
  blocks on disk or network I/O
- Fast resume is on by default: restarting never re-downloads and normally skips re-verification
- Settings and app data are written atomically with a backup copy; transfer totals survive restarts
- Graceful shutdown flushes everything before exit; a move or recheck cut off by a quit or crash
  is finished at the next start
- Crash reports and an "engine stopped" banner with a restart that replays queued actions
- Damaged settings/data files are recovered from backups; backup and restore of all app data
- Update check, on by default: once a day Corrent asks GitHub's public release API for the latest
  release (one anonymous request with the app's version, nothing about you or your torrents; switch
  it off under Settings › Behavior › Updates). A newer version is announced, and one click downloads
  it, checks it against the release's checksums, installs it and restarts. Nothing is downloaded
  before that click; copies installed by a package manager are left to it

## Keyboard shortcuts (torrent list)

| Shortcut | Action |
|---|---|
| Ctrl+O | Add torrent file |
| Ctrl+Shift+O | Add magnet link / URL |
| Ctrl+V | Add magnet links from the clipboard |
| Space | Pause / resume selection |
| Delete / Shift+Delete | Remove / remove with files |
| F2 | Rename |
| Enter / double-click | Open the downloaded file or folder |
| Ctrl+A, ↑/↓, Shift+↑/↓ | Select |
| Ctrl+F | Search |
| Ctrl+I / Ctrl+B | Toggle details panel / sidebar |
| Ctrl+Shift+S | Toggle alternative speed limits |
| Ctrl+N | Create a torrent |
| Esc | Clear the selection / close a dialog |
| Ctrl+, | Settings |

## Building

Requires Rust 1.97 or newer.

```sh
cargo build --release
```

The binary is `target/release/corrent` (`corrent.exe` on Windows).

`cargo xtask install` builds the same release and copies `corrent`, `correntd` and `corrent-mpvw`
into `~/.local/bin` (`--dir <folder>` for another place, `--no-build` to copy what is already
built). The previous `corrent` stays beside it as `corrent.old`; nothing is stopped or started.
On Linux it also adds Corrent to the application menu (`corrent.desktop` and icons in
`~/.local/share`; not with `--dir`), without making it the magnet/.torrent handler.

- **Windows:** MSVC toolchain. NASM is used if available; otherwise prebuilt objects are used.
- **Linux:** a C compiler plus the usual windowing libraries (`libxkbcommon`, Wayland/X11).
  The tray icon uses the D-Bus StatusNotifierItem protocol and needs no GTK.
- **macOS (Apple silicon):** `brew install mpv dylibbundler`, then `scripts/package-macos.sh` builds
  `Corrent.app` (with libmpv inside) into `dist/Corrent-<version>-macos.dmg`, and the server as
  `dist/Corrent-Server-<version>-macos-arm64.pkg`. The bundle declares the `magnet` URL scheme and
  `.torrent` documents, and Corrent receives them via Apple Events.

## Command line

```
corrent [OPTIONS] [MAGNET | URL | FILE.torrent]...

  --portable     keep all data next to the executable (or create a file named `portable` there)
  --minimized    start hidden in the tray
  --register     register as handler for magnet links and .torrent files
  --unregister   remove the registration (restores the previous handler on Windows)
  --status       print the registration status
  --write-icons  write the app icon set to a folder
  --help         show this help
```

Installers: see `docs/PACKAGING.md` (MSI, portable zip, winget, AppImage, Flatpak, dmg, pkg).

## Where data lives

| Platform | Location |
|---|---|
| Windows | `%APPDATA%\Corrent\data` |
| Linux | `~/.local/share/corrent` |
| macOS | `~/Library/Application Support/Corrent` |

`settings.toml` holds all settings, `store.json` the app's per-torrent data (categories, tags,
dates, totals, limits, priorities), `rss.json` the feed history, `session/` the engine's resume
data and `logs/` the log files and crash reports. On Windows, the first notification registers
Corrent's notification identity under `HKCU\Software\Classes\AppUserModelId\Corrent.Corrent`
(not in portable mode).

## Engine limitations

Corrent uses librqbit, the only actively maintained pure-Rust BitTorrent engine. Protocol
encryption and BitTorrent v2 are not available in it. librqbit downloads each file's pieces in
order, so there is no separate "sequential" switch. Moving data, rechecking and adding trackers
briefly re-add the torrent, which re-verifies its data (it is never re-downloaded).

Two librqbit crates are vendored with small patches: `vendor/librqbit-dht` keeps the DHT running
on Windows, and `vendor/librqbit` adds runtime speed limits, a shared per-category limiter and
per-file download order (see each `CORRENT-PATCH.md`; diffs for upstream in `docs/upstream/`).

## License

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option.
Contributions are welcome, see [CONTRIBUTING.md](CONTRIBUTING.md); please report security problems
privately as described in [SECURITY.md](SECURITY.md). Bundled fonts: Inter and JetBrains Mono (SIL Open Font License, see
`assets/fonts`). Icons: Phosphor (MIT).

Screenshots show open movies by the [Blender Foundation](https://studio.blender.org/films/) (Sintel, Big Buck
Bunny, Tears of Steel, Elephants Dream, Cosmos Laundromat, Caminandes), under Creative Commons licenses.
