# SM64CoopDX Mod Manager & Launcher
<img width="1586" height="994" alt="image" src="https://github.com/user-attachments/assets/0b054636-a98c-4500-937f-76ad6c4e175f" />

A native Windows desktop mod manager and launcher for **Super Mario 64 Coop Deluxe (SM64CoopDX)**, built in Rust with `eframe`/`egui`.

It browses the live `mods.sm64coopdx.com` catalogue, safely downloads and installs mods/DynOS packs/palettes, checks for mod and game updates, verifies installation integrity, and launches SM64CoopDX with non-destructive mod profiles.

> **Version:** `1.0.0` &nbsp;|&nbsp; **Platform:** Windows (x64 MSVC) &nbsp;|&nbsp; **License:** MIT

---

## Features

### Live Catalogue Browsing (`Discover` & `Library`)
- Browses the live [mods.sm64coopdx.com](https://mods.sm64coopdx.com) XenForo Resource Manager catalogue across all **18 categories**:
  - *Resources*, *Administrative / Utility*, *Rom Hacks*, *Game Modes* (*Game Mode Levels*), *Custom Characters* (*Character Select* → *with Moveset*, *Command (Legacy)*, *DynOS*), *Game Modifiers* (*WiddlePets*), *Player Modifiers* (*Movesets*, *Animations*), *Graphics / UI*, *Audio / Music*, and *Joke*.
- Featured carousel, full-text search, pagination, and 5 sort modes (*Most Popular*, *Last Updated*, *Newest*, *Top Rated*, *Name (A–Z)*).
- Rich mod detail modal with descriptions, image galleries (up to 8 images), version history, and download options.
- Supports direct hosted downloads, multi-file HTML overlays, and GitHub release redirects / asset pickers.
- Local thumbnail resizing and caching under the app data directory (`cache/thumbs/`).

### Safe Async Installer & Download Manager
- Configurable download concurrency (`1`–`4`) with live download speed (EMA) and ETA reporting.
- **HTTP Range pause/resume** when supported by the remote server.
- Archive safety validation: rejects zip-slip path traversal, symbolic links, and oversized archives (capped at `5,000` entries and `1.5 GiB` uncompressed).
- Automatic install routing based on archive contents:
  - Lua mods (single `.lua` or folder containing `main.lua`) → `mods/`
  - DynOS packs (`*.bin` / `*.tex` without `main.lua`) → `dynos/packs/`
  - Palette packs (`*.ini`) → `palettes/`
- Atomic swap staging (`.staging-*` / `.bak-*`) so failed installs or updates do not leave partial files behind.
- Migrates `enable-mod:` / `dynos-pack:` config tokens when an updated mod changes folder or file name.
- Built-in mod protection and running-game guardrails (refuses mutating files or `sm64config.txt` while `sm64coopdx.exe` is running).

### Honest Dependency Checker
- No structured dependency field exists on `mods.sm64coopdx.com` or in Lua mod headers, so dependencies are surfaced strictly from observable signals — never invented:
  1. Category requirements (*Character Select* → `Character Select`, *WiddlePets* → `WiddlePets`).
  2. Known community libraries (`Character Select`, `WiddlePets`, `CMDLib`, `Pause Menu Engine`, `Cammy Camera Library`, `BmFont`, `Dbg`, `uv-scroll`, `Better Chat Commands [API]`).
  3. Dependency links parsed from surrounding text in mod descriptions.

### Mod Update Checker (`Updates`)
- Checks installed catalogue mods automatically on startup (configurable in Settings) and on demand.
- Supports per-version `Skip` / `Restore` actions, individual mod updates, and `Update All`.

### Game Launcher & SM64CoopDX Status Popup
- Bottom-left **SM64CoopDX Status** popup with:
  - **Check Updates**: queries upstream version metadata without modifying your game folder.
  - **Verify Integrity**: 8-point read-only check inspecting `sm64coopdx.exe`, `discord_game_sdk.dll`, `coopdx_updater.exe`, `baserom.us.z64` (presence and minimum `8 MiB` size), `mods/`, `dynos/packs/`, `palettes/ & lang/`, and `sm64config.txt`.
- Detects installed game version from Windows PE `VersionInfo` (`VS_FIXEDFILEINFO`), falling back to scanning for the embedded `VERSION_TEXT=` marker.
- Detects running `sm64coopdx.exe` processes via `sysinfo`.
- Launches `sm64coopdx.exe` directly with optional flags: `--console`, `--disable-mods`, and `--skip-intro`.

### Non-Destructive Profiles Manager (`Profiles`)
- Manage multiple mod loadouts in **Table** or **Grid** view with search, filter (*All*, *Active*, *Inactive*, *With Mods*, *Empty*), sort (*Last Played*, *Name*, *Enabled Count*, *Created*, *Last Updated*), and pagination.
- Custom 16:9 cover images stored locally as resized PNGs inside `profile_images/` (validated via magic bytes, up to `25 MB` input, safely deleted only inside `profile_images/`).
- Full **Create / Edit** modal plus **Duplicate** and **Delete**, with `Last Played`, `Created`, and `Last Updated` metadata.
- **Direct launch** via `--disable-mods` + `--enable-mod <token>` without overwriting `sm64config.txt`.
- **Apply to `sm64config.txt`**: writes enabled tokens atomically after creating a `.sm64mm-bak` backup (blocked while the game is running).
- Export and import profiles as JSON.

### Privacy & Safety
- **Zero telemetry** and no analytics or crash-reporting uploads (panic logs are written locally to `last_panic.txt`).
- **Never auto-runs `coopdx_updater.exe`**.
- **Zero hardcoded personal game paths**: automatically checks common Windows SM64CoopDX locations on first run and lets you select any folder in **Settings**.

---

## Tech Stack

| Layer | Crates |
| --- | --- |
| GUI & Windowing | `eframe` / `egui` `0.31` (`glow`, `accesskit`), `rfd` `0.15` |
| Async Runtime & HTTP | `tokio` `1`, `reqwest` `0.12` (`native-tls`, `stream`, `gzip`, `json`), `futures-util` `0.3` |
| Catalogue Parsing | `scraper` `0.22`, `regex` `1`, `url` `2` |
| Archives & Media | `zip` `2` (`deflate`), `image` `0.25` (`png`, `jpeg`, `webp`, `gif`, `ico`) |
| Windows Inspection & System | `pelite` `0.10`, `sysinfo` `0.33`, `dirs` `6`, `open` `5`, `winresource` `0.1` |
| Serialization & Diagnostics | `serde` `1`, `serde_json` `1`, `chrono` `0.4`, `sha2` `0.10`, `hex` `0.4`, `anyhow` `1`, `thiserror` `2`, `tracing` `0.1`, `tracing-subscriber` `0.3` |

---

## Building on Windows

### Prerequisites
- Windows 10 or Windows 11 (x64)
- [Rust](https://rustup.rs/) stable toolchain using the `x86_64-pc-windows-msvc` target
- Visual Studio 2022 Build Tools (or Visual Studio) with the **Desktop development with C++** workload and a **Windows 10/11 SDK**

### Commands

```powershell
# Run unit tests
cargo test

# Run Clippy checks
cargo clippy --all-targets -- -D warnings

# Build optimized release binary
cargo build --release
```

The release executable is written to:

```text
target\release\sm64modmanager.exe
```

On first launch, SM64CoopDX Mod Manager auto-detects common Windows SM64CoopDX install folders. If your installation is stored elsewhere, select the folder containing `sm64coopdx.exe` in **Settings**.

---

## Local Data Directory

All manager state is stored locally under `%LOCALAPPDATA%\sm64modmanager\` (falling back to `.\sm64mm_data\` if no local app data directory is available):

| Path | Purpose |
| --- | --- |
| `settings.json` | Game path, install target (`AppData` or game folder), concurrency, UI scale, chrome mode, skipped updates |
| `manifest.json` | Tracked metadata for mods installed by the manager |
| `profiles.json` | Saved mod profiles and timestamps |
| `notifications.json` | Notification bell history |
| `cache/thumbs/` | Cached resized mod thumbnails |
| `profile_images/` | Locally stored 16:9 PNG profile cover images |
| `tmp/` | Temporary download and extraction scratch space |
| `last_panic.txt` | Local crash log written if a panic occurs |

---

## Project Layout

| Path | Responsibility |
| --- | --- |
| `src/main.rs` | Entry point, local panic logger, tracing setup, `eframe` window configuration |
| `src/app.rs` | Application state, async event loop, background tasks, action dispatch |
| `src/catalogue.rs` | `mods.sm64coopdx.com` HTML scraping, search, GitHub release resolution, dependency detection, thumbnail cache |
| `src/installer.rs` | Async download engine, HTTP Range pause/resume, archive security validation, atomic install & swap, config token migration |
| `src/game.rs` | Game discovery, PE `VersionInfo` detection, Lua header parsing, `sm64config.txt` read/backup/write, launcher, 8-point integrity check |
| `src/models.rs` | Data models, 18 catalogue categories, settings, profiles, sorting/filtering helpers, version comparison |
| `src/storage.rs` | Atomic JSON/file writes, local data directory helpers, thumbnail cache sizing/clearing, profile image validation & storage |
| `src/theme.rs` | Light theme palette, styling tokens, bundled Nunito font setup, window icon loader |
| `src/ui/mod.rs` | Shared UI state, action enum, widgets, icons, and layout helpers |
| `src/ui/chrome.rs` | Sidebar, SM64CoopDX Status popover, top bar, window chrome controls, bottom download/status dock |
| `src/ui/views_home.rs` | `Library` and `Discover` views |
| `src/ui/views_manage.rs` | `Installed`, `Updates`, `Profiles`, and `Settings` views |
| `src/ui/modals.rs` | Mod detail modal, download/file picker, profile editor modal, confirmation dialogs |
| `assets/` | App icon, UI artwork, and bundled Nunito fonts (`assets/fonts/`) |
| `build.rs` | Embeds Windows executable icon and version metadata via `winresource` |
| `.github/workflows/ci.yml` | Windows CI pipeline (`cargo test`, `cargo clippy`, `cargo build --release`) |

---

## FAQ & Limitations

- **Why is there no official API integration?**
  `mods.sm64coopdx.com` runs XenForo 2.3 Resource Manager without a public unauthenticated JSON or RSS API. The app reads public HTML pages with caching and polite concurrency limits. If the site changes its markup, parsing may need an update.
- **Why do search results omit ratings and download counts?**
  XenForo's public search result cards do not include ratings or download counts. Browse category listings or open a mod's detail modal to view full metadata.
- **Why doesn't the manager auto-update SM64CoopDX itself?**
  By design, the manager never executes `coopdx_updater.exe` or modifies game binaries. Update checks are read-only notifications pointing you to the official releases.
- **Are ROMs or game binaries included?**
  No. This repository distributes zero copyrighted Nintendo ROMs (`baserom.us.z64`) and zero SM64CoopDX binaries. You must provide your own SM64CoopDX installation and legally obtained ROM.
- **Is this an official Nintendo or SM64CoopDX project?**
  No. This is an independent, unofficial community tool and is not affiliated with, endorsed by, or sponsored by Nintendo or the SM64CoopDX / Coop Deluxe team.

---

## Licensing & Attribution

- **Source Code:** Licensed under the [MIT License](LICENSE). If you fork or publish this repository under your own account, update the copyright line in `LICENSE` and add your repository URL to `Cargo.toml` and this `README.md`.
- **Fonts:** Bundles static weights of the **Nunito** typeface (`assets/fonts/Nunito-*.ttf`), licensed under the **SIL Open Font License 1.1** — see [assets/fonts/OFL.txt](assets/fonts/OFL.txt) (`Copyright 2014 The Nunito Project Authors`).
