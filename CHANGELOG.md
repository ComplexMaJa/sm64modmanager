# Changelog

All notable changes to **SM64CoopDX Mod Manager & Launcher** are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.1.0] - 2027-01-02

### Performance
- **Instant stale-while-revalidate startup**: Persists default Library and Featured catalogue snapshots under `cache/catalogue/` so cached mod cards, ratings, and thumbnails appear on frame 1 while refreshing silently in the background (`298 ms` warm window startup, full Library rendered at `469 ms`).
- **Faster catalogue fetching & thumbnail loading**: Split network concurrency into dedicated `html_sem(4)`, `thumb_sem(10)` (~4× faster 20-icon bursts), and `github_sem(4)` semaphores; enabled `reqwest` HTTP/2, TCP keepalive/nodelay, and tuned connection pooling; added bounded LRU+TTL in-memory caches (`listings`, `featured`, `detail`, `download_options`, `upstream_version`); added `watch`-based singleflight request coalescing; parallelized mod detail + `/history` requests via `tokio::join!`; cached all CSS selectors, regexes, and base URL in `OnceLock`; and stored compact downscaled thumbnails with `FilterType::Triangle`.
- **Faster downloads & extraction**: Buffered async download writes (`256 KiB` `BufWriter`), switched async download path to `tokio::fs`, dropped the download semaphore before extraction (separate `extract_sem(2)`), canonicalized `staging_dir` once per zip archive while keeping full Windows 8.3 short-path and zip-slip safety, buffered zip reads/writes with a hoisted reusable `256 KiB` copy buffer, used `by_index_raw` in pass-1 validation, memoized created parent directories, accumulated extracted bytes directly, and added `.no_gzip()` + TCP tuning on the binary download client.
- **Lower idle CPU & zero UI hitches**: Cached `sm64coopdx.exe` version and extracted icon (persisted PNG) by `(path, len, mtime)`; cached `sm64config.txt` parsing; reused a single `sysinfo::System` instance; cached mod folder sizes with `entry.file_type()`/`entry.metadata()` and early-stopping Lua header reads; offloaded icon extraction, cover decoding, orphan draft cleanup, and post-install/remove rescans to `spawn_blocking`; batched GPU thumbnail uploads (`4`/frame); replaced unconditional 3s UI wakeups with a smart background Tokio poll (`4s` focused / `10s` unfocused, waking only on status changes); reused decoded `app_star_icon.png` RGBA via `OnceLock`; and switched card/row state lookups to O(1) `HashMap`s (`0.03%` total idle CPU, `113 MB` flat RAM).
- **Profiles image I/O**: Fast-pathed `copy_profile_image` for normalized local covers and switched cover PNG encoding to fast deflate compression.

### Fixed
- Silenced Windows GUI release `tracing_subscriber` stderr closed-pipe panics by routing release tracing logs to `std::io::sink` (debug builds keep stderr logging).

## [1.0.1] - 2027-01-02

### Added
- Extracts the actual embedded SM64CoopDX executable icon (`RT_GROUP_ICON` / `RT_ICON`) at runtime from `sm64coopdx.exe` for the top-bar game selector pill and Library hero card, falling back cleanly when no game installation is configured.
- Added GitHub Actions release workflow (`.github/workflows/release.yml`) to build, zip, and publish Windows release binaries on `v*` tags.

### Fixed
- Fixed Windows 8.3 short-path mismatch (e.g. `RUNNER~1` vs `runneradmin` on GitHub Actions CI and short `%TEMP%`/`%APPDATA%` paths) in `is_path_inside_dir` by canonicalizing the deepest existing ancestor before appending missing zip entry components.
- Removed unused `thiserror` dependency from `Cargo.toml`.

## [1.0.0] - 2027-01-01

### Added
- Native Windows desktop app built with Rust and `eframe`/`egui` `0.31` (`glow` backend), featuring a custom light theme and bundled Nunito fonts (SIL OFL 1.1).
- Live `mods.sm64coopdx.com` catalogue integration across all 18 real categories, with featured carousel, search, pagination, 5 sort modes, mod detail modals, image galleries (up to 8 images), version history, multi-file overlays, GitHub release asset pickers, and local thumbnail caching.
- Async download and installation engine with configurable concurrency (`1`–`4`), live speed/ETA display, HTTP Range pause/resume, automatic install routing (`mods/`, `dynos/packs/`, `palettes/`), atomic `.staging-*`/`.bak-*` swaps, and `sm64config.txt` token migration.
- Honest dependency checker driven by category requirements (`Character Select`, `WiddlePets`), 9 known community libraries, and dependency links parsed from mod descriptions.
- Mod update checker with startup and manual checks, per-version `Skip`/`Restore`, single-mod updates, and `Update All`.
- Game launcher and bottom-left **SM64CoopDX Status** popover with upstream version checking, 8-point read-only **Verify Integrity** inspection, PE `VersionInfo` detection (with `VERSION_TEXT=` fallback), running-process detection, and `--console` / `--disable-mods` / `--skip-intro` launch flags.
- Non-destructive **Profiles** manager supporting Table and Grid views, custom locally stored 16:9 PNG cover images, search/sort/filter/pagination, Create/Edit modal, Duplicate/Delete, `Last Played`/`Created`/`Last Updated` tracking, direct `--disable-mods --enable-mod` launching, `Apply to sm64config.txt` with `.sm64mm-bak` backup, and JSON export/import.
- Windows executable icon and version metadata via `winresource` (`build.rs`) and GitHub Actions CI workflow (`.github/workflows/ci.yml`).

### Security
- Enforced archive extraction safeguards against zip-slip path traversal, symbolic links, and zip bombs (`5,000` max entries, `1.5 GiB` max uncompressed size).
- Guarded built-in mods and blocked file/config mutations while `sm64coopdx.exe` is running.
- Validated custom profile cover images via magic bytes (`25 MB` max input), resized to `640x360` PNGs, and restricted cover deletion strictly to `profile_images/`.
- Zero telemetry, zero auto-execution of `coopdx_updater.exe`, and zero hardcoded personal game paths.

### Notes
- Initial public V1.0.0 release. No copyrighted ROMs or game binaries are included.
- `mods.sm64coopdx.com` exposes no public unauthenticated JSON/RSS API, and search result cards omit ratings and download counts.
