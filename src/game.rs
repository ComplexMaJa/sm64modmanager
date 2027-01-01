#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::{Context, Result};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use pelite::resources::version_info::Language;
use pelite::{FileMap, PeFile};
use regex::bytes::Regex;
use sha2::{Digest, Sha256};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

use crate::models::{
    format_bytes, strip_sm64_color_codes, AppSettings, GameIntegrityReport, GameStatus,
    InstallSource, InstallTargetKind, InstallTargetPref, InstalledMod, IntegrityCheckItem,
    IntegrityCheckStatus, LaunchOptions,
};
use crate::storage::{
    cache_dir, dir_size_bytes, load_profile_image_rgba, write_bytes_atomic,
    write_bytes_atomic_opts,
};

const MAX_LUA_HEADER_BYTES: u64 = 64 * 1024;
const MAX_LUA_HEADER_LINES: usize = 128;

type FileStamp = (u64, Option<SystemTime>);
type ExeVersionCache = HashMap<PathBuf, (FileStamp, Option<String>)>;
type ExeIconCache = HashMap<PathBuf, (FileStamp, Option<(u32, u32, Vec<u8>)>)>;
type ConfigCache = HashMap<PathBuf, (FileStamp, ConfigInfo)>;
type ModSizeCache = HashMap<String, (Option<SystemTime>, u64)>;

static GAME_PROC_SYS: OnceLock<Mutex<System>> = OnceLock::new();
static EXE_VERSION_CACHE: OnceLock<Mutex<ExeVersionCache>> = OnceLock::new();
static EXE_ICON_CACHE: OnceLock<Mutex<ExeIconCache>> = OnceLock::new();
static CONFIG_INFO_CACHE: OnceLock<Mutex<ConfigCache>> = OnceLock::new();
static MOD_SIZE_CACHE: OnceLock<Mutex<ModSizeCache>> = OnceLock::new();

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn exe_icon_cache_path(exe_path: &Path, stamp: FileStamp) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(exe_path.to_string_lossy().to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(stamp.0.to_le_bytes());
    hasher.update(b"|");
    if let Some(secs) = stamp
        .1
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
    {
        hasher.update(secs.as_secs().to_le_bytes());
        hasher.update(secs.subsec_nanos().to_le_bytes());
    }
    let hex_digest = hex::encode(&hasher.finalize()[..8]);
    cache_dir().join(format!("game_exe_icon_{hex_digest}.png"))
}

/// Clears cached mod directory sizes so the next `scan_local_mods` re-walks directories.
pub fn invalidate_mod_size_cache() {
    if let Some(lock) = MOD_SIZE_CACHE.get() {
        lock.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn invalidate_config_cache(config_path: &Path) {
    if let Some(lock) = CONFIG_INFO_CACHE.get() {
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(config_path);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LuaModHeaders {
    pub name: Option<String>,
    pub raw_name: Option<String>,
    pub description: Option<String>,
    pub incompatible: Vec<String>,
    pub category: Option<String>,
    pub pausable: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigInfo {
    pub max_players: Option<u32>,
    pub enabled_mods: HashSet<String>,
    pub enabled_dynos: HashSet<String>,
}

/// Inspects an SM64CoopDX installation directory, user save directory, config, version, and running PID.
pub fn inspect_game(settings: &AppSettings) -> GameStatus {
    let install_dir = settings.game_dir.clone();
    let exe_path = install_dir.join("sm64coopdx.exe");
    let game_mods_dir = install_dir.join("mods");

    let (is_valid, validation_error) = if !install_dir.exists() {
        (
            false,
            Some(format!("Game folder not found: {}", install_dir.display())),
        )
    } else if !install_dir.is_dir() {
        (
            false,
            Some(format!(
                "Game path is not a folder: {}",
                install_dir.display()
            )),
        )
    } else if !exe_path.exists() {
        (
            false,
            Some("sm64coopdx.exe was not found in the selected folder.".to_string()),
        )
    } else if !exe_path.is_file() {
        (
            false,
            Some("sm64coopdx.exe is not a regular file.".to_string()),
        )
    } else {
        (true, None)
    };

    let detected_version = if is_valid {
        detect_exe_version(&exe_path)
    } else {
        None
    };

    let user_save_dir = dirs::config_dir().map(|p| p.join("sm64coopdx"));
    let user_mods_dir = user_save_dir.as_ref().map(|d| d.join("mods"));

    let config_path = user_save_dir
        .as_ref()
        .map(|d| d.join("sm64config.txt"))
        .filter(|p| p.is_file())
        .or_else(|| {
            let game_cfg = install_dir.join("sm64config.txt");
            game_cfg.is_file().then_some(game_cfg)
        });

    let max_players = config_path
        .as_deref()
        .and_then(|p| read_config_info(p).max_players);

    let has_baserom = user_save_dir
        .as_ref()
        .is_some_and(|d| d.join("baserom.us.z64").is_file())
        || install_dir.join("baserom.us.z64").is_file();

    let running_pid = is_game_running();
    let is_running = running_pid.is_some();

    let effective_install_mods_dir = match settings.install_target {
        InstallTargetPref::UserAppData => match (&user_mods_dir, &user_save_dir) {
            (Some(u_mods), Some(u_save)) if u_mods.exists() || u_save.exists() => u_mods.clone(),
            _ => game_mods_dir.clone(),
        },
        InstallTargetPref::GameDir => game_mods_dir.clone(),
    };

    GameStatus {
        install_dir,
        exe_path,
        is_valid,
        validation_error,
        detected_version,
        latest_upstream_version: None,
        is_latest_version: None,
        max_players,
        game_mods_dir,
        user_save_dir,
        user_mods_dir,
        config_path,
        is_running,
        running_pid,
        has_baserom,
        effective_install_mods_dir,
    }
}

/// Returns the PID of a running `sm64coopdx.exe` process if detected.
pub fn is_game_running() -> Option<u32> {
    let lock = GAME_PROC_SYS.get_or_init(|| Mutex::new(System::new()));
    let mut sys = lock.lock().unwrap_or_else(|e| e.into_inner());
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing(),
    );

    for (pid, process) in sys.processes() {
        let name = process.name().to_string_lossy();
        if name.eq_ignore_ascii_case("sm64coopdx.exe")
            || name.eq_ignore_ascii_case("sm64coopdx")
        {
            return Some(pid.as_u32());
        }
    }
    None
}

/// Extracts the highest-resolution embedded icon (`RT_GROUP_ICON` / `RT_ICON`) from a Windows PE
/// executable (e.g. `sm64coopdx.exe`) as `(width, height, rgba8)` bytes.
/// Results are cached in memory and as a PNG under `cache_dir()` keyed by `(path, len, mtime)`.
pub fn extract_exe_icon_rgba(exe_path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let stamp = file_stamp(exe_path)?;
    let mem_cache = EXE_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached_stamp, cached_icon)) = mem_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(exe_path)
    {
        if *cached_stamp == stamp {
            return cached_icon.clone();
        }
    }

    let disk_path = exe_icon_cache_path(exe_path, stamp);
    if disk_path.is_file() {
        if let Ok(decoded) = load_profile_image_rgba(&disk_path) {
            let mut cache = mem_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 4 {
                cache.clear();
            }
            cache.insert(exe_path.to_path_buf(), (stamp, Some(decoded.clone())));
            return Some(decoded);
        }
    }

    let extracted = extract_exe_icon_from_pe(exe_path);
    if let Some((w, h, ref rgba)) = extracted {
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new_with_quality(
            &mut png_bytes,
            CompressionType::Fast,
            PngFilterType::Sub,
        );
        if encoder
            .write_image(rgba, w, h, ExtendedColorType::Rgba8)
            .is_ok()
        {
            let _ = write_bytes_atomic_opts(&disk_path, &png_bytes, false);
        }
    }

    let mut cache = mem_cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 4 {
        cache.clear();
    }
    cache.insert(exe_path.to_path_buf(), (stamp, extracted.clone()));
    extracted
}

fn extract_exe_icon_from_pe(exe_path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let map = FileMap::open(exe_path).ok()?;
    let pe = PeFile::from_bytes(map.as_ref()).ok()?;
    let resources = pe.resources().ok()?;

    struct IconCandidate<'a> {
        area: u64,
        bit_count: u16,
        width: u8,
        height: u8,
        color_count: u8,
        reserved: u8,
        planes: u16,
        raw: &'a [u8],
    }

    // Borrow raw icon bytes directly from the mmap and decode only the winning candidate once.
    let mut best: Option<IconCandidate<'_>> = None;
    for group in resources.icons().filter_map(|r| r.ok()).map(|(_, g)| g) {
        for entry in group.entries() {
            let Ok(raw) = group.image(entry.nId) else {
                continue;
            };
            if raw.is_empty() || raw.len() > 16 * 1024 * 1024 {
                continue;
            }
            let w = if entry.bWidth == 0 {
                256u64
            } else {
                u64::from(entry.bWidth)
            };
            let h = if entry.bHeight == 0 {
                256u64
            } else {
                u64::from(entry.bHeight)
            };
            let area = w * h;
            let replace = match best.as_ref() {
                None => true,
                Some(b) => area > b.area || (area == b.area && entry.wBitCount > b.bit_count),
            };
            if replace {
                best = Some(IconCandidate {
                    area,
                    bit_count: entry.wBitCount,
                    width: entry.bWidth,
                    height: entry.bHeight,
                    color_count: entry.bColorCount,
                    reserved: entry.bReserved,
                    planes: entry.wPlanes,
                    raw,
                });
            }
        }
    }

    let best = best?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);

    let decoded = if best.raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut reader = image::ImageReader::with_format(
            std::io::Cursor::new(best.raw),
            image::ImageFormat::Png,
        );
        reader.limits(limits);
        reader.decode().ok()?
    } else {
        // Wrap single RT_ICON DIB frame in a minimal 22-byte ICO container.
        let mut ico = Vec::with_capacity(22 + best.raw.len());
        ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
        ico.push(best.width);
        ico.push(best.height);
        ico.push(best.color_count);
        ico.push(best.reserved);
        ico.extend_from_slice(&best.planes.to_le_bytes());
        ico.extend_from_slice(&best.bit_count.to_le_bytes());
        ico.extend_from_slice(&(best.raw.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(best.raw);

        let mut reader = image::ImageReader::with_format(
            std::io::Cursor::new(&ico),
            image::ImageFormat::Ico,
        );
        reader.limits(limits);
        reader.decode().ok()?
    };

    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h, rgba.into_raw()))
}

/// Detects the SM64CoopDX version from PE `VersionInfo` (`FileVersion` / `ProductVersion`),
/// falling back to scanning mapped binary bytes for `vX.Y(.Z)' VERSION_TEXT=`.
/// Results are cached in memory keyed by `(exe_path, len, mtime)`.
pub fn detect_exe_version(exe_path: &Path) -> Option<String> {
    let stamp = file_stamp(exe_path)?;
    let mem_cache = EXE_VERSION_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached_stamp, cached_ver)) = mem_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(exe_path)
    {
        if *cached_stamp == stamp {
            return cached_ver.clone();
        }
    }

    let map = FileMap::open(exe_path).ok()?;
    let bytes: &[u8] = map.as_ref();
    let ver = extract_pe_version(bytes).or_else(|| extract_embedded_version_string(bytes));

    let mut cache = mem_cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 8 {
        cache.clear();
    }
    cache.insert(exe_path.to_path_buf(), (stamp, ver.clone()));
    ver
}

fn extract_pe_version(bytes: &[u8]) -> Option<String> {
    let pe = PeFile::from_bytes(bytes).ok()?;
    let resources = pe.resources().ok()?;
    let version_info = resources.version_info().ok()?;

    let mut langs: Vec<Language> = version_info.translation().to_vec();
    if langs.is_empty() {
        langs.push(Language {
            lang_id: 0x0409,
            charset_id: 0x04B0,
        });
    }

    for lang in &langs {
        for key in ["FileVersion", "ProductVersion"] {
            if let Some(raw) = version_info.value(*lang, key) {
                let cleaned = raw.trim().trim_matches('\0').trim();
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }

    if let Some(fixed) = version_info.fixed() {
        let major = fixed.dwFileVersion.Major;
        let minor = fixed.dwFileVersion.Minor;
        let patch = fixed.dwFileVersion.Patch;
        if major != 0 || minor != 0 || patch != 0 {
            return Some(format!("v{major}.{minor}.{patch}"));
        }
    }

    None
}

fn extract_embedded_version_string(bytes: &[u8]) -> Option<String> {
    static VERSION_RE: OnceLock<Regex> = OnceLock::new();
    let re = VERSION_RE.get_or_init(|| {
        Regex::new(r"(v\d+\.\d+(?:\.\d+)?)' VERSION_TEXT=").expect("valid version regex")
    });
    let caps = re.captures(bytes)?;
    let ver = std::str::from_utf8(caps.get(1)?.as_bytes()).ok()?;
    Some(ver.to_string())
}

/// Parses SM64CoopDX Lua header comments (`-- name:`, `-- description:`, `-- incompatible:`,
/// `-- category:`, `-- pausable:`), skipping leading blank lines and `---@` annotations.
pub fn parse_lua_headers(content: &str) -> LuaModHeaders {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut headers = LuaModHeaders::default();

    for line in content.lines().take(MAX_LUA_HEADER_LINES) {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("---@") {
            continue;
        }
        let Some(comment_body) = trimmed.strip_prefix("--") else {
            break;
        };
        let comment_body = comment_body.trim_start_matches([' ', '\t']);
        let Some((key, raw_value)) = comment_body.split_once(':') else {
            continue;
        };

        let key = key.trim().to_ascii_lowercase();
        let value = raw_value.trim();

        match key.as_str() {
            "name" if headers.raw_name.is_none() => {
                if !value.is_empty() {
                    let stripped = strip_sm64_color_codes(value).trim().to_string();
                    headers.raw_name = Some(value.to_string());
                    headers.name = Some(if stripped.is_empty() {
                        value.to_string()
                    } else {
                        stripped
                    });
                }
            }
            "description" if headers.description.is_none() => {
                if !value.is_empty() {
                    // Strip SM64 color codes before unescaping `\n` so sequences like
                    // `\\#dcdcdc\\\n` (double-backslash close tag + literal `\n`) parse cleanly.
                    let no_colors = strip_sm64_color_codes(value);
                    let unescaped = unescape_lua_header_text(&no_colors);
                    let cleaned = unescaped.trim().to_string();
                    if !cleaned.is_empty() {
                        headers.description = Some(cleaned);
                    }
                }
            }
            "incompatible" => {
                for token in value.split_whitespace() {
                    if !headers
                        .incompatible
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(token))
                    {
                        headers.incompatible.push(token.to_string());
                    }
                }
            }
            "category" if headers.category.is_none() => {
                if !value.is_empty() {
                    headers.category = Some(value.to_string());
                }
            }
            "pausable" if headers.pausable.is_none() => {
                if value.eq_ignore_ascii_case("true") {
                    headers.pausable = Some(true);
                } else if value.eq_ignore_ascii_case("false") {
                    headers.pausable = Some(false);
                }
            }
            _ => {}
        }
    }

    headers
}

fn unescape_lua_header_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('r') => {
                    chars.next();
                }
                Some('t') => {
                    chars.next();
                    out.push('\t');
                }
                _ => out.push(ch),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn read_lua_headers_from_file(path: &Path) -> LuaModHeaders {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return LuaModHeaders::default(),
    };
    let mut reader = BufReader::with_capacity(4096, file.take(MAX_LUA_HEADER_BYTES));
    let mut header_bytes = Vec::with_capacity(1024);
    let mut line_buf = Vec::with_capacity(256);

    for line_idx in 0..MAX_LUA_HEADER_LINES {
        line_buf.clear();
        match reader.read_until(b'\n', &mut line_buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let mut slice: &[u8] = &line_buf;
        if line_idx == 0 {
            if let Some(stripped) = slice.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
                slice = stripped;
            }
        }
        while let Some(&last) = slice.last() {
            if last == b'\r' || last == b'\n' {
                slice = &slice[..slice.len() - 1];
            } else {
                break;
            }
        }
        let trimmed_start = slice
            .iter()
            .position(|&b| b != b' ' && b != b'\t')
            .map(|pos| &slice[pos..])
            .unwrap_or(&[]);
        if !trimmed_start.is_empty() && !trimmed_start.starts_with(b"--") {
            break;
        }
        header_bytes.extend_from_slice(&line_buf);
    }

    let content = String::from_utf8_lossy(&header_bytes);
    parse_lua_headers(&content)
}

/// Reads `amount_of_players`, `enable-mod:`, and `dynos-pack:` entries from `sm64config.txt`.
/// Cached in memory keyed by `(config_path, len, mtime)`.
pub fn read_config_info(config_path: &Path) -> ConfigInfo {
    let Some(stamp) = file_stamp(config_path) else {
        return ConfigInfo::default();
    };
    let mem_cache = CONFIG_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached_stamp, cached_info)) = mem_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(config_path)
    {
        if *cached_stamp == stamp {
            return cached_info.clone();
        }
    }

    let bytes = match fs::read(config_path) {
        Ok(bytes) => bytes,
        Err(_) => return ConfigInfo::default(),
    };
    let info = parse_config_info_bytes(&bytes);
    let mut cache = mem_cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 8 {
        cache.clear();
    }
    cache.insert(config_path.to_path_buf(), (stamp, info.clone()));
    info
}

fn parse_config_info_bytes(bytes: &[u8]) -> ConfigInfo {
    let text = String::from_utf8_lossy(bytes);
    let mut info = ConfigInfo::default();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("enable-mod:") {
            let token = rest.trim();
            if !token.is_empty() {
                info.enabled_mods.insert(token.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("dynos-pack:") {
            let token = rest.trim();
            if !token.is_empty() {
                info.enabled_dynos.insert(token.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("amount_of_players") {
            if rest.starts_with([' ', '\t']) {
                if let Ok(n) = rest.trim().parse::<u32>() {
                    info.max_players = Some(n);
                }
            }
        }
    }

    info
}

fn ensure_game_not_running() -> Result<()> {
    if let Some(pid) = is_game_running() {
        anyhow::bail!(
            "Cannot modify sm64config.txt while SM64CoopDX is running (PID {pid}). Close the game first."
        );
    }
    Ok(())
}

fn validate_config_token(token: &str) -> Result<&str> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Config mod token cannot be empty.");
    }
    if trimmed.contains(['\r', '\n']) {
        anyhow::bail!("Config mod token cannot contain line breaks.");
    }
    Ok(trimmed)
}

fn backup_config(config_path: &Path) -> Result<()> {
    if !config_path.exists() {
        return Ok(());
    }
    let mut bak = config_path.as_os_str().to_os_string();
    bak.push(".sm64mm-bak");
    let bak_path = PathBuf::from(bak);
    fs::copy(config_path, &bak_path).with_context(|| {
        format!(
            "Failed to back up {} to {}",
            config_path.display(),
            bak_path.display()
        )
    })?;
    Ok(())
}

/// Splits raw config bytes into `(content_without_eol, eol)` pairs, preserving exact bytes
/// and line endings (including CRLF, LF, or missing trailing newline on EOF).
fn split_lines_preserve_eol(bytes: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push((&bytes[start..content_end], &bytes[content_end..=i]));
            start = i + 1;
        }
        i += 1;
    }

    if start < bytes.len() {
        lines.push((&bytes[start..], &[]));
    }
    lines
}

fn detect_default_eol(lines: &[(&[u8], &[u8])]) -> &'static [u8] {
    for &(_, eol) in lines {
        if eol == b"\r\n" {
            return b"\r\n";
        }
        if eol == b"\n" {
            return b"\n";
        }
    }
    if cfg!(windows) {
        b"\r\n"
    } else {
        b"\n"
    }
}

fn parse_directive_value(line_bytes: &[u8], prefix: &str) -> Option<String> {
    let text = String::from_utf8_lossy(line_bytes);
    let trimmed = text.trim_start_matches([' ', '\t']);
    trimmed
        .strip_prefix(prefix)
        .map(|rest| rest.trim().to_string())
}

fn push_line_with_eol(out: &mut Vec<u8>, line: &str, default_eol: &[u8]) {
    out.extend_from_slice(line.as_bytes());
    out.extend_from_slice(default_eol);
}

fn update_single_config_bytes(
    existing: &[u8],
    prefix: &str,
    token: &str,
    enabled: bool,
) -> Vec<u8> {
    let lines = split_lines_preserve_eol(existing);
    let default_eol = detect_default_eol(&lines);

    if enabled {
        let mut found = false;
        let mut last_same_prefix_idx: Option<usize> = None;
        let mut kept: Vec<(&[u8], &[u8])> = Vec::with_capacity(lines.len());

        for &(content, eol) in &lines {
            if let Some(val) = parse_directive_value(content, prefix) {
                if val.eq_ignore_ascii_case(token) {
                    if !found {
                        found = true;
                        last_same_prefix_idx = Some(kept.len());
                        kept.push((content, eol));
                    }
                    continue;
                }
                last_same_prefix_idx = Some(kept.len());
            }
            kept.push((content, eol));
        }

        if found {
            let mut out = Vec::with_capacity(existing.len());
            for (content, eol) in kept {
                out.extend_from_slice(content);
                out.extend_from_slice(eol);
            }
            return out;
        }

        let mut out = Vec::with_capacity(existing.len() + prefix.len() + token.len() + 8);
        let new_line = format!("{prefix} {token}");
        match last_same_prefix_idx {
            Some(insert_after) => {
                for (idx, &(content, eol)) in kept.iter().enumerate() {
                    out.extend_from_slice(content);
                    if idx == insert_after && eol.is_empty() {
                        out.extend_from_slice(default_eol);
                    } else {
                        out.extend_from_slice(eol);
                    }
                    if idx == insert_after {
                        push_line_with_eol(&mut out, &new_line, default_eol);
                    }
                }
            }
            None => {
                for (idx, &(content, eol)) in kept.iter().enumerate() {
                    out.extend_from_slice(content);
                    if idx + 1 == kept.len() && eol.is_empty() {
                        out.extend_from_slice(default_eol);
                    } else {
                        out.extend_from_slice(eol);
                    }
                }
                push_line_with_eol(&mut out, &new_line, default_eol);
            }
        }
        out
    } else {
        let mut out = Vec::with_capacity(existing.len());
        for &(content, eol) in &lines {
            if let Some(val) = parse_directive_value(content, prefix) {
                if val.eq_ignore_ascii_case(token) {
                    continue;
                }
            }
            out.extend_from_slice(content);
            out.extend_from_slice(eol);
        }
        out
    }
}

fn dedup_tokens(tokens: &[String]) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in tokens {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let valid = validate_config_token(trimmed)?;
        let key = valid.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(valid.to_string());
        }
    }
    Ok(out)
}

fn apply_profile_config_bytes(
    existing: &[u8],
    enabled_tokens: &[String],
    enabled_dynos: &[String],
) -> Vec<u8> {
    enum Slot {
        Line(usize),
        Mods,
        Dynos,
    }

    let lines = split_lines_preserve_eol(existing);
    let default_eol = detect_default_eol(&lines);

    let mut slots: Vec<Slot> = Vec::with_capacity(lines.len() + 2);
    let mut placed_mods = false;
    let mut placed_dynos = false;

    for (idx, &(content, _)) in lines.iter().enumerate() {
        if parse_directive_value(content, "enable-mod:").is_some() {
            if !placed_mods {
                slots.push(Slot::Mods);
                placed_mods = true;
            }
            continue;
        }
        if parse_directive_value(content, "dynos-pack:").is_some() {
            if !placed_dynos {
                slots.push(Slot::Dynos);
                placed_dynos = true;
            }
            continue;
        }
        slots.push(Slot::Line(idx));
    }

    if !placed_mods && !enabled_tokens.is_empty() {
        slots.push(Slot::Mods);
    }
    if !placed_dynos && !enabled_dynos.is_empty() {
        slots.push(Slot::Dynos);
    }

    let mut out = Vec::with_capacity(existing.len() + 128);
    let mut ends_with_newline = true;

    for slot in slots {
        match slot {
            Slot::Line(idx) => {
                let (content, eol) = lines[idx];
                out.extend_from_slice(content);
                out.extend_from_slice(eol);
                ends_with_newline = !eol.is_empty() || content.is_empty();
            }
            Slot::Mods => {
                if !enabled_tokens.is_empty() && !ends_with_newline {
                    out.extend_from_slice(default_eol);
                    ends_with_newline = true;
                }
                for token in enabled_tokens {
                    push_line_with_eol(&mut out, &format!("enable-mod: {token}"), default_eol);
                    ends_with_newline = true;
                }
            }
            Slot::Dynos => {
                if !enabled_dynos.is_empty() && !ends_with_newline {
                    out.extend_from_slice(default_eol);
                    ends_with_newline = true;
                }
                for pack in enabled_dynos {
                    push_line_with_eol(&mut out, &format!("dynos-pack: {pack}"), default_eol);
                    ends_with_newline = true;
                }
            }
        }
    }

    out
}

/// Enables or disables a single mod (`enable-mod:`) or DynOS pack (`dynos-pack:`) in `sm64config.txt`.
/// Refuses to edit while SM64CoopDX is running, backs up to `.sm64mm-bak`, preserves all unrelated
/// lines/comments/ordering/line-endings, and writes atomically.
pub fn set_mod_enabled_in_config(
    config_path: &Path,
    target_kind: InstallTargetKind,
    enable_token: &str,
    enabled: bool,
) -> Result<()> {
    ensure_game_not_running()?;

    let prefix = match target_kind {
        InstallTargetKind::Mods => "enable-mod:",
        InstallTargetKind::DynosPack => "dynos-pack:",
        InstallTargetKind::Palettes => {
            anyhow::bail!("Palettes are not toggled via sm64config.txt.");
        }
    };
    let token = validate_config_token(enable_token)?;

    let exists = config_path.exists();
    if !exists && !enabled {
        return Ok(());
    }

    let existing = if exists {
        fs::read(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?
    } else {
        Vec::new()
    };

    let updated = update_single_config_bytes(&existing, prefix, token, enabled);
    if exists && updated == existing {
        return Ok(());
    }

    backup_config(config_path)?;
    write_bytes_atomic(config_path, &updated)?;
    invalidate_config_cache(config_path);
    Ok(())
}

/// Replaces only `enable-mod:` and `dynos-pack:` lines in `sm64config.txt` to match a profile.
/// Refuses to edit while SM64CoopDX is running, backs up to `.sm64mm-bak`, and writes atomically.
pub fn apply_profile_to_config(
    config_path: &Path,
    enabled_tokens: &[String],
    enabled_dynos: &[String],
) -> Result<()> {
    ensure_game_not_running()?;

    let clean_mods = dedup_tokens(enabled_tokens)?;
    let clean_dynos = dedup_tokens(enabled_dynos)?;

    let exists = config_path.exists();
    if !exists && clean_mods.is_empty() && clean_dynos.is_empty() {
        return Ok(());
    }

    let existing = if exists {
        fs::read(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?
    } else {
        Vec::new()
    };

    let updated = apply_profile_config_bytes(&existing, &clean_mods, &clean_dynos);
    if exists && updated == existing {
        return Ok(());
    }

    backup_config(config_path)?;
    write_bytes_atomic(config_path, &updated)?;
    invalidate_config_cache(config_path);
    Ok(())
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn should_skip_entry_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(".staging-")
        || lower.starts_with(".bak-")
        || lower == "desktop.ini"
        || lower == "."
        || lower == ".."
}

fn is_token_enabled(set: &HashSet<String>, token: &str) -> bool {
    set.contains(token) || set.iter().any(|item| item.eq_ignore_ascii_case(token))
}

/// Scans game and user `mods/` and `dynos/packs/` folders, merges catalogue manifest metadata,
/// parses Lua headers, computes real sizes, and marks enabled states from `sm64config.txt`.
pub fn scan_local_mods(status: &GameStatus, manifest: &[InstalledMod]) -> Vec<InstalledMod> {
    let config = status
        .config_path
        .as_deref()
        .map(read_config_info)
        .unwrap_or_default();

    let mut manifest_by_key: HashMap<String, usize> = HashMap::new();
    let mut manifest_by_path: HashMap<String, usize> = HashMap::new();
    for (idx, item) in manifest.iter().enumerate() {
        manifest_by_key.insert(item.local_key.to_ascii_lowercase(), idx);
        manifest_by_path.insert(normalize_path_key(&item.path), idx);
    }

    let mut scan_roots: Vec<(PathBuf, InstallTargetKind, bool)> = vec![
        (status.game_mods_dir.clone(), InstallTargetKind::Mods, true),
    ];
    if let Some(ref user_mods) = status.user_mods_dir {
        scan_roots.push((user_mods.clone(), InstallTargetKind::Mods, false));
    }
    scan_roots.push((
        status.install_dir.join("dynos").join("packs"),
        InstallTargetKind::DynosPack,
        true,
    ));
    if let Some(ref user_save) = status.user_save_dir {
        scan_roots.push((
            user_save.join("dynos").join("packs"),
            InstallTargetKind::DynosPack,
            false,
        ));
    }

    let mut seen_roots = HashSet::new();
    let mut seen_paths = HashSet::new();
    let mut mods = Vec::new();

    for (root, target_kind, is_in_game_dir) in scan_roots {
        if !root.is_dir() {
            continue;
        }
        // Canonicalize each scan root once instead of invoking GetFinalPathNameByHandleW per child.
        let root_norm = normalize_path_key(&root);
        let root_key = format!("{}|{root_norm}", target_kind.dir_rel());
        if !seen_roots.insert(root_key) {
            continue;
        }

        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().to_string();
            if should_skip_entry_name(&file_name) {
                continue;
            }

            let entry_path = entry.path();
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => match fs::symlink_metadata(&entry_path) {
                    Ok(meta) => meta.file_type(),
                    Err(_) => continue,
                },
            };
            let is_symlink = ft.is_symlink();
            let (is_dir, is_file) = if is_symlink {
                match fs::metadata(&entry_path) {
                    Ok(meta) => (meta.is_dir(), meta.is_file()),
                    Err(_) => continue,
                }
            } else {
                (ft.is_dir(), ft.is_file())
            };

            match target_kind {
                InstallTargetKind::Mods => {
                    let is_lua_file = is_file
                        && entry_path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"));
                    if !is_dir && !is_lua_file {
                        continue;
                    }
                }
                InstallTargetKind::DynosPack => {
                    if !is_dir {
                        continue;
                    }
                }
                InstallTargetKind::Palettes => continue,
            }

            let path_key = if is_symlink {
                normalize_path_key(&entry_path)
            } else {
                format!("{root_norm}\\{}", file_name.to_ascii_lowercase())
            };
            if !seen_paths.insert(path_key.clone()) {
                continue;
            }

            let lua_headers = match target_kind {
                InstallTargetKind::Mods if is_dir => {
                    let main_lua = entry_path.join("main.lua");
                    if main_lua.is_file() {
                        read_lua_headers_from_file(&main_lua)
                    } else {
                        LuaModHeaders::default()
                    }
                }
                InstallTargetKind::Mods => read_lua_headers_from_file(&entry_path),
                _ => LuaModHeaders::default(),
            };

            let enable_token = file_name.clone();
            let scope = if is_in_game_dir { "game" } else { "user" };
            let default_key = format!(
                "{}:{}:{}",
                target_kind.dir_rel(),
                scope,
                enable_token.to_ascii_lowercase()
            );

            let matched = manifest_by_path
                .get(&path_key)
                .or_else(|| manifest_by_key.get(&default_key.to_ascii_lowercase()))
                .map(|&idx| &manifest[idx]);

            let fallback_display = if !is_dir {
                entry_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&enable_token)
                    .to_string()
            } else {
                enable_token.clone()
            };

            let display_name = lua_headers
                .name
                .clone()
                .or_else(|| {
                    matched
                        .map(|m| m.display_name.clone())
                        .filter(|n| !n.trim().is_empty())
                })
                .unwrap_or(fallback_display);

            let description = lua_headers
                .description
                .clone()
                .or_else(|| matched.and_then(|m| m.description.clone()));

            let enabled = match target_kind {
                InstallTargetKind::Mods => is_token_enabled(&config.enabled_mods, &enable_token),
                InstallTargetKind::DynosPack => {
                    is_token_enabled(&config.enabled_dynos, &enable_token)
                }
                InstallTargetKind::Palettes => false,
            };

            let size_bytes = if is_file {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            } else {
                let dir_mtime = entry.metadata().ok().and_then(|m| m.modified().ok());
                let size_cache = MOD_SIZE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                let cached = size_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&path_key)
                    .copied();
                match cached {
                    Some((cached_mtime, cached_size))
                        if cached_mtime.is_some() && cached_mtime == dir_mtime =>
                    {
                        cached_size
                    }
                    _ => {
                        let computed = dir_size_bytes(&entry_path);
                        let mut cache = size_cache.lock().unwrap_or_else(|e| e.into_inner());
                        if cache.len() >= 256 {
                            cache.clear();
                        }
                        cache.insert(path_key.clone(), (dir_mtime, computed));
                        computed
                    }
                }
            };

            let (
                local_key,
                author,
                version,
                installed_version,
                latest_version,
                update_available,
                installed_at,
                resource_id,
                catalogue_slug,
                catalogue_url,
                icon_url,
                selected_filename,
                source,
                is_builtin,
                skipped_update_version,
                category_tag,
            ) = if let Some(m) = matched {
                let builtin = matches!(m.source, InstallSource::BuiltIn);
                (
                    m.local_key.clone(),
                    m.author.clone(),
                    m.version.clone(),
                    m.installed_version.clone(),
                    m.latest_version.clone(),
                    m.update_available,
                    m.installed_at,
                    m.resource_id,
                    m.catalogue_slug.clone(),
                    m.catalogue_url.clone(),
                    m.icon_url.clone(),
                    m.selected_filename.clone(),
                    m.source.clone(),
                    builtin,
                    m.skipped_update_version.clone(),
                    lua_headers
                        .category
                        .clone()
                        .or_else(|| m.category_tag.clone()),
                )
            } else if is_in_game_dir {
                (
                    default_key,
                    None,
                    None,
                    None,
                    None,
                    false,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    InstallSource::BuiltIn,
                    true,
                    None,
                    lua_headers.category.clone(),
                )
            } else {
                (
                    default_key,
                    None,
                    None,
                    None,
                    None,
                    false,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    InstallSource::LocalUnmanaged,
                    false,
                    None,
                    lua_headers.category.clone(),
                )
            };

            mods.push(InstalledMod {
                local_key,
                display_name,
                raw_lua_name: lua_headers.raw_name,
                description,
                author,
                version,
                installed_version,
                latest_version,
                update_available,
                target_kind,
                path: entry_path,
                is_dir,
                is_in_game_dir,
                is_builtin,
                enabled,
                enable_token,
                size_bytes,
                installed_at,
                resource_id,
                catalogue_slug,
                catalogue_url,
                icon_url,
                selected_filename,
                incompatible: lua_headers.incompatible,
                category_tag,
                source,
                skipped_update_version,
            });
        }
    }

    mods.sort_by(|a, b| {
        let kind_rank = |k: InstallTargetKind| match k {
            InstallTargetKind::Mods => 0u8,
            InstallTargetKind::DynosPack => 1u8,
            InstallTargetKind::Palettes => 2u8,
        };
        (
            kind_rank(a.target_kind),
            a.is_builtin,
            a.display_name.to_ascii_lowercase(),
            a.enable_token.to_ascii_lowercase(),
        )
            .cmp(&(
                kind_rank(b.target_kind),
                b.is_builtin,
                b.display_name.to_ascii_lowercase(),
                b.enable_token.to_ascii_lowercase(),
            ))
    });

    mods
}

/// Launches `sm64coopdx.exe` detached with the game install folder as working directory.
pub fn launch_game(status: &GameStatus, opts: &LaunchOptions) -> Result<u32> {
    if !status.exe_path.is_file() {
        anyhow::bail!(
            "sm64coopdx.exe not found at {}",
            status.exe_path.display()
        );
    }

    let mut cmd = Command::new(&status.exe_path);
    cmd.current_dir(&status.install_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if opts.console {
        cmd.arg("--console");
    }
    if opts.disable_mods {
        cmd.arg("--disable-mods");
    }
    if opts.skip_intro {
        cmd.arg("--skip-intro");
    }
    if opts.skip_update_check {
        cmd.arg("--skip-update-check");
    }
    for token in &opts.enable_mods {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            cmd.arg("--enable-mod").arg(trimmed);
        }
    }
    for arg in &opts.extra_args {
        if !arg.is_empty() {
            cmd.arg(arg);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    let child = cmd.spawn().with_context(|| {
        format!("Failed to launch {}", status.exe_path.display())
    })?;
    let pid = child.id();
    drop(child);
    Ok(pid)
}

const MIN_BASEROM_BYTES: u64 = 8 * 1024 * 1024;

/// Runs a read-only integrity check against the SM64CoopDX installation and user data directories.
pub fn verify_game_integrity(_settings: &AppSettings, status: &GameStatus) -> GameIntegrityReport {
    let install_dir = &status.install_dir;
    let mut items = Vec::with_capacity(8);

    // 1. sm64coopdx.exe
    let exe_path = install_dir.join("sm64coopdx.exe");
    items.push(match fs::metadata(&exe_path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => {
            let size = format_bytes(meta.len());
            match detect_exe_version(&exe_path) {
                Some(ver) => IntegrityCheckItem {
                    label: "sm64coopdx.exe".to_string(),
                    status: IntegrityCheckStatus::Ok,
                    detail: format!("{size}, version {ver}"),
                },
                None => IntegrityCheckItem {
                    label: "sm64coopdx.exe".to_string(),
                    status: IntegrityCheckStatus::Warning,
                    detail: format!("{size}, PE version info unreadable"),
                },
            }
        }
        Ok(meta) if meta.is_file() => IntegrityCheckItem {
            label: "sm64coopdx.exe".to_string(),
            status: IntegrityCheckStatus::Missing,
            detail: "File is empty (0 B)".to_string(),
        },
        _ => IntegrityCheckItem {
            label: "sm64coopdx.exe".to_string(),
            status: IntegrityCheckStatus::Missing,
            detail: format!("Not found in {}", install_dir.display()),
        },
    });

    // 2. discord_game_sdk.dll
    let discord_path = install_dir.join("discord_game_sdk.dll");
    items.push(match fs::metadata(&discord_path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => IntegrityCheckItem {
            label: "discord_game_sdk.dll".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("Present ({})", format_bytes(meta.len())),
        },
        Ok(meta) if meta.is_file() => IntegrityCheckItem {
            label: "discord_game_sdk.dll".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "File is empty (0 B)".to_string(),
        },
        _ => IntegrityCheckItem {
            label: "discord_game_sdk.dll".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Missing (Discord Rich Presence unavailable)".to_string(),
        },
    });

    // 3. coopdx_updater.exe
    let updater_path = install_dir.join("coopdx_updater.exe");
    items.push(match fs::metadata(&updater_path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => IntegrityCheckItem {
            label: "coopdx_updater.exe".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("Present ({})", format_bytes(meta.len())),
        },
        Ok(meta) if meta.is_file() => IntegrityCheckItem {
            label: "coopdx_updater.exe".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "File is empty (0 B)".to_string(),
        },
        _ => IntegrityCheckItem {
            label: "coopdx_updater.exe".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Missing bundled updater".to_string(),
        },
    });

    // 4. baserom.us.z64
    let rom_candidates = [
        status
            .user_save_dir
            .as_ref()
            .map(|d| (d.join("baserom.us.z64"), "AppData")),
        Some((install_dir.join("baserom.us.z64"), "game folder")),
    ];
    let found_rom = rom_candidates.into_iter().flatten().find_map(|(p, loc)| {
        fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (m.len(), loc))
    });
    items.push(match found_rom {
        Some((len, loc)) if len >= MIN_BASEROM_BYTES => IntegrityCheckItem {
            label: "baserom.us.z64".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("{} in {loc}", format_bytes(len)),
        },
        Some((len, loc)) => IntegrityCheckItem {
            label: "baserom.us.z64".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: format!(
                "Unexpected size ({}) in {loc}; expected ≥ 8 MB",
                format_bytes(len)
            ),
        },
        None => IntegrityCheckItem {
            label: "baserom.us.z64".to_string(),
            status: IntegrityCheckStatus::Missing,
            detail: "Not found in AppData or game folder".to_string(),
        },
    });

    // 5. mods/ directory (+ user_mods_dir status)
    let game_mods_info = count_readable_dir_entries(&status.game_mods_dir);
    let user_mods_note = match &status.user_mods_dir {
        Some(dir) => match count_readable_dir_entries(dir) {
            Some(n) => format!("AppData mods/ readable ({n} entries)"),
            None if dir.exists() => "AppData mods/ unreadable".to_string(),
            None => "AppData mods/ not created yet".to_string(),
        },
        None => "AppData mods/ path unavailable".to_string(),
    };
    items.push(match game_mods_info {
        Some(n) => IntegrityCheckItem {
            label: "mods/ directory".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("Game mods/ readable ({n} entries); {user_mods_note}"),
        },
        None if status.game_mods_dir.exists() => IntegrityCheckItem {
            label: "mods/ directory".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: format!("Game mods/ is not readable; {user_mods_note}"),
        },
        None => IntegrityCheckItem {
            label: "mods/ directory".to_string(),
            status: IntegrityCheckStatus::Missing,
            detail: format!("Game mods/ missing; {user_mods_note}"),
        },
    });

    // 6. dynos/packs/ directory
    let dynos_packs_dir = install_dir.join("dynos").join("packs");
    items.push(match count_readable_dir_entries(&dynos_packs_dir) {
        Some(n) => IntegrityCheckItem {
            label: "dynos/packs/".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("Readable ({n} entries)"),
        },
        None if dynos_packs_dir.exists() => IntegrityCheckItem {
            label: "dynos/packs/".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Directory exists but is not readable".to_string(),
        },
        None => IntegrityCheckItem {
            label: "dynos/packs/".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Missing in game folder".to_string(),
        },
    });

    // 7. palettes/ and lang/ directories
    let palettes_dir = install_dir.join("palettes");
    let lang_dir = install_dir.join("lang");
    let palettes_cnt = count_readable_dir_entries(&palettes_dir);
    let lang_cnt = count_readable_dir_entries(&lang_dir);
    items.push(match (palettes_cnt, lang_cnt) {
        (Some(p), Some(l)) => IntegrityCheckItem {
            label: "palettes/ & lang/".to_string(),
            status: IntegrityCheckStatus::Ok,
            detail: format!("palettes/ ({p}), lang/ ({l})"),
        },
        (Some(p), None) => IntegrityCheckItem {
            label: "palettes/ & lang/".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: format!("palettes/ ({p}); lang/ missing or unreadable"),
        },
        (None, Some(l)) => IntegrityCheckItem {
            label: "palettes/ & lang/".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: format!("palettes/ missing or unreadable; lang/ ({l})"),
        },
        (None, None) => IntegrityCheckItem {
            label: "palettes/ & lang/".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Both directories missing or unreadable".to_string(),
        },
    });

    // 8. sm64config.txt
    let cfg_candidates = [
        status
            .user_save_dir
            .as_ref()
            .map(|d| (d.join("sm64config.txt"), "AppData")),
        Some((install_dir.join("sm64config.txt"), "game folder")),
    ];
    let found_cfg = cfg_candidates
        .into_iter()
        .flatten()
        .find(|(p, _)| p.is_file());
    items.push(match found_cfg {
        Some((path, loc)) => match fs::metadata(&path).and_then(|m| {
            let len = m.len();
            File::open(&path).map(|_| len)
        }) {
            Ok(len) => IntegrityCheckItem {
                label: "sm64config.txt".to_string(),
                status: IntegrityCheckStatus::Ok,
                detail: format!("Readable in {loc} ({})", format_bytes(len)),
            },
            Err(err) => IntegrityCheckItem {
                label: "sm64config.txt".to_string(),
                status: IntegrityCheckStatus::Warning,
                detail: format!("Unreadable in {loc}: {err}"),
            },
        },
        None => IntegrityCheckItem {
            label: "sm64config.txt".to_string(),
            status: IntegrityCheckStatus::Warning,
            detail: "Not found yet (created on first game launch)".to_string(),
        },
    });

    let total_count = items.len();
    let passed_count = items
        .iter()
        .filter(|i| i.status == IntegrityCheckStatus::Ok)
        .count();
    let all_ok = passed_count == total_count;

    GameIntegrityReport {
        checked_at: chrono::Utc::now().timestamp(),
        items,
        passed_count,
        total_count,
        all_ok,
    }
}

fn count_readable_dir_entries(dir: &Path) -> Option<usize> {
    if !dir.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    Some(entries.flatten().count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DEFAULT_GAME_DIR;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sm64mm_game_test_{}_{}_{}",
            tag,
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_lua_headers_handles_diagnostics_colors_and_newlines() {
        let sample = "\u{feff}---@diagnostic disable: undefined-global\n\
            ---@diagnostic disable-next-line: unused-local\n\
            -- name: \\#ff0000\\Super\\#\\ \\\\#00ff88\\\\Arena\\\\#\\\\\n\
            -- incompatible: gamemode   arena gamemode\n\
            -- description: Line one\\nBy \\\\#ffd700\\\\SKELUX\\\\#dcdcdc\\\\\\n\\nEnjoy!\\nAll \\Hiders beware.\n\
            -- category: gamemode\n\
            -- pausable: false\n\
            \n\
            local x = 1\n\
            -- name: Should Not Override\n";

        let h = parse_lua_headers(sample);
        assert_eq!(h.raw_name.as_deref(), Some(r"\#ff0000\Super\#\ \\#00ff88\\Arena\\#\\"));
        assert_eq!(h.name.as_deref(), Some("Super Arena"));
        assert_eq!(h.incompatible, vec!["gamemode", "arena"]);
        assert_eq!(h.category.as_deref(), Some("gamemode"));
        assert_eq!(h.pausable, Some(false));
        assert_eq!(
            h.description.as_deref(),
            Some("Line one\nBy SKELUX\n\nEnjoy!\nAll \\Hiders beware.")
        );
    }

    #[test]
    fn config_roundtrip_preserves_crlf_comments_passwords_and_order() {
        let raw = b"# SM64CoopDX config\r\n\
            coop_player_name Mario\r\n\
            coopnet_password super-secret-pw\r\n\
            amount_of_players 16\r\n\
            enable-mod: arena\r\n\
            save-name: 0 SM64\r\n\
            dynos-pack: Fixed Smoke\r\n\
            djui_theme 1\r\n";

        let info = parse_config_info_bytes(raw);
        assert_eq!(info.max_players, Some(16));
        assert!(info.enabled_mods.contains("arena"));
        assert!(info.enabled_dynos.contains("Fixed Smoke"));

        // Add a mod
        let added = update_single_config_bytes(raw, "enable-mod:", "cheats.lua", true);
        let added_str = std::str::from_utf8(&added).unwrap();
        assert!(added_str.contains("enable-mod: arena\r\nenable-mod: cheats.lua\r\n"));
        assert!(added_str.contains("coopnet_password super-secret-pw\r\n"));
        assert!(added_str.contains("# SM64CoopDX config\r\n"));
        assert!(added_str.contains("save-name: 0 SM64\r\n"));
        assert!(added_str.contains("djui_theme 1\r\n"));
        // Verify no lone LF crept in
        assert_eq!(
            added_str.matches('\n').count(),
            added_str.matches("\r\n").count()
        );

        // Adding again is idempotent
        let added_twice = update_single_config_bytes(&added, "enable-mod:", "cheats.lua", true);
        assert_eq!(added_twice, added);

        // Remove the mod we added -> matches original byte-for-byte
        let removed = update_single_config_bytes(&added, "enable-mod:", "cheats.lua", false);
        assert_eq!(removed, raw);

        // DynOS pack removal
        let no_dynos = update_single_config_bytes(raw, "dynos-pack:", "Fixed Smoke", false);
        assert!(!String::from_utf8_lossy(&no_dynos).contains("dynos-pack:"));
        assert!(String::from_utf8_lossy(&no_dynos).contains("coopnet_password super-secret-pw\r\n"));
    }

    #[test]
    fn config_append_handles_missing_trailing_newline_and_file_backup() {
        let raw = b"amount_of_players 8\r\ncoopnet_password pw";
        let updated = update_single_config_bytes(raw, "enable-mod:", "star-road", true);
        assert_eq!(
            String::from_utf8(updated).unwrap(),
            "amount_of_players 8\r\ncoopnet_password pw\r\nenable-mod: star-road\r\n"
        );

        if is_game_running().is_none() {
            let dir = unique_temp_dir("cfgbak");
            let cfg = dir.join("sm64config.txt");
            let orig = b"amount_of_players 12\r\ncoopnet_password keepme\r\n";
            fs::write(&cfg, orig).unwrap();

            set_mod_enabled_in_config(&cfg, InstallTargetKind::Mods, "arena", true).unwrap();
            let bak = dir.join("sm64config.txt.sm64mm-bak");
            assert_eq!(fs::read(&bak).unwrap(), orig);
            let after = fs::read_to_string(&cfg).unwrap();
            assert!(after.contains("enable-mod: arena\r\n"));
            assert!(after.contains("coopnet_password keepme\r\n"));

            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn apply_profile_updates_only_mod_and_dynos_lines() {
        let raw = b"# header\r\n\
            coop_player_name Luigi\r\n\
            enable-mod: old-one\r\n\
            enable-mod: old-two\r\n\
            coopnet_password keep-secret\r\n\
            dynos-pack: Old Pack\r\n\
            djui_theme 2\r\n";

        let updated = apply_profile_config_bytes(
            raw,
            &["arena".to_string(), "cheats.lua".to_string()],
            &["Coop Cafe Pipe".to_string()],
        );
        let text = String::from_utf8(updated).unwrap();
        assert_eq!(
            text,
            "# header\r\n\
             coop_player_name Luigi\r\n\
             enable-mod: arena\r\n\
             enable-mod: cheats.lua\r\n\
             coopnet_password keep-secret\r\n\
             dynos-pack: Coop Cafe Pipe\r\n\
             djui_theme 2\r\n"
        );

        let cleared = apply_profile_config_bytes(&text.into_bytes(), &[], &[]);
        let cleared_text = String::from_utf8(cleared).unwrap();
        assert_eq!(
            cleared_text,
            "# header\r\n\
             coop_player_name Luigi\r\n\
             coopnet_password keep-secret\r\n\
             djui_theme 2\r\n"
        );
    }

    #[test]
    fn scan_local_mods_classifies_builtin_managed_unmanaged_dynos_and_skips_staging() {
        let root = unique_temp_dir("scan");
        let game_dir = root.join("game");
        let game_mods = game_dir.join("mods");
        let game_dynos = game_dir.join("dynos").join("packs");
        let user_dir = root.join("user");
        let user_mods = user_dir.join("mods");
        let user_dynos = user_dir.join("dynos").join("packs");

        fs::create_dir_all(game_mods.join("arena")).unwrap();
        fs::create_dir_all(game_mods.join(".staging-tmp")).unwrap();
        fs::create_dir_all(game_mods.join(".bak-old")).unwrap();
        fs::create_dir_all(game_dynos.join("Fixed Smoke")).unwrap();
        fs::create_dir_all(user_mods.join("cool-char")).unwrap();
        fs::create_dir_all(user_mods.join(".staging-123")).unwrap();
        fs::create_dir_all(user_dynos.join("My Pack")).unwrap();

        fs::write(
            game_mods.join("arena").join("main.lua"),
            "-- name: Arena\n-- incompatible: gamemode arena\n",
        )
        .unwrap();
        fs::write(
            game_mods.join("cheats.lua"),
            "-- name: Cheats\n-- description: Fun cheats\\nLine 2\n",
        )
        .unwrap();
        fs::write(game_mods.join("desktop.ini"), "[Shell]\n").unwrap();
        fs::write(game_mods.join("readme.txt"), "ignore me").unwrap();
        fs::write(game_dynos.join("Fixed Smoke").join("smoke.bin"), vec![0u8; 64]).unwrap();

        fs::write(
            user_mods.join("cool-char").join("main.lua"),
            "-- name: \\#00aaff\\Cool Char\\#\\\n",
        )
        .unwrap();
        fs::write(
            user_mods.join("local-tweaks.lua"),
            "-- name: Local Tweaks\n",
        )
        .unwrap();
        fs::write(user_dynos.join("My Pack").join("mesh.bin"), vec![1u8; 128]).unwrap();

        let cfg = user_dir.join("sm64config.txt");
        fs::write(
            &cfg,
            "amount_of_players 16\r\nenable-mod: cheats.lua\r\nenable-mod: cool-char\r\ndynos-pack: My Pack\r\n",
        )
        .unwrap();

        let status = GameStatus {
            install_dir: game_dir.clone(),
            exe_path: game_dir.join("sm64coopdx.exe"),
            is_valid: true,
            game_mods_dir: game_mods,
            user_save_dir: Some(user_dir.clone()),
            user_mods_dir: Some(user_mods.clone()),
            config_path: Some(cfg),
            effective_install_mods_dir: user_mods.clone(),
            ..GameStatus::default()
        };

        let managed = InstalledMod {
            local_key: "cat-999".to_string(),
            display_name: "Cool Char Old".to_string(),
            raw_lua_name: None,
            description: Some("Catalogue description".to_string()),
            author: Some("Tester".to_string()),
            version: Some("1.2.0".to_string()),
            installed_version: Some("1.2.0".to_string()),
            latest_version: Some("1.3.0".to_string()),
            update_available: true,
            target_kind: InstallTargetKind::Mods,
            path: user_mods.join("cool-char"),
            is_dir: true,
            is_in_game_dir: false,
            is_builtin: false,
            enabled: false,
            enable_token: "cool-char".to_string(),
            size_bytes: 0,
            installed_at: Some(1_700_000_000),
            resource_id: Some(999),
            catalogue_slug: Some("cool-char.999".to_string()),
            catalogue_url: Some("https://mods.sm64coopdx.com/mods/cool-char.999/".to_string()),
            icon_url: None,
            selected_filename: Some("cool-char.zip".to_string()),
            incompatible: vec![],
            category_tag: Some("cs".to_string()),
            source: InstallSource::Catalogue {
                resource_id: 999,
                slug: "cool-char.999".to_string(),
                url: "https://mods.sm64coopdx.com/mods/cool-char.999/".to_string(),
                icon_url: None,
                selected_file: Some("cool-char.zip".to_string()),
            },
            skipped_update_version: None,
        };

        let found = scan_local_mods(&status, &[managed]);
        assert_eq!(found.len(), 6);

        let arena = found.iter().find(|m| m.enable_token == "arena").unwrap();
        assert!(arena.is_builtin);
        assert!(arena.is_in_game_dir);
        assert!(!arena.enabled);
        assert_eq!(arena.source, InstallSource::BuiltIn);
        assert_eq!(arena.incompatible, vec!["gamemode", "arena"]);

        let cheats = found.iter().find(|m| m.enable_token == "cheats.lua").unwrap();
        assert!(cheats.is_builtin);
        assert!(cheats.enabled);
        assert_eq!(cheats.description.as_deref(), Some("Fun cheats\nLine 2"));

        let cool = found.iter().find(|m| m.enable_token == "cool-char").unwrap();
        assert_eq!(cool.local_key, "cat-999");
        assert!(!cool.is_builtin);
        assert!(cool.enabled);
        assert_eq!(cool.display_name, "Cool Char");
        assert_eq!(cool.description.as_deref(), Some("Catalogue description"));
        assert_eq!(cool.resource_id, Some(999));
        assert_eq!(cool.installed_version.as_deref(), Some("1.2.0"));
        assert_eq!(cool.category_tag.as_deref(), Some("cs"));

        let local = found.iter().find(|m| m.enable_token == "local-tweaks.lua").unwrap();
        assert!(!local.is_builtin);
        assert!(!local.enabled);
        assert_eq!(local.source, InstallSource::LocalUnmanaged);

        let fixed_smoke = found.iter().find(|m| m.enable_token == "Fixed Smoke").unwrap();
        assert_eq!(fixed_smoke.target_kind, InstallTargetKind::DynosPack);
        assert!(fixed_smoke.is_builtin);
        assert!(!fixed_smoke.enabled);
        assert_eq!(fixed_smoke.size_bytes, 64);

        let my_pack = found.iter().find(|m| m.enable_token == "My Pack").unwrap();
        assert_eq!(my_pack.target_kind, InstallTargetKind::DynosPack);
        assert!(!my_pack.is_builtin);
        assert!(my_pack.enabled);
        assert_eq!(my_pack.size_bytes, 128);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_real_game_dir_readonly() {
        let game_dir = Path::new(DEFAULT_GAME_DIR);
        if !game_dir.exists() {
            return;
        }
        let settings = AppSettings::default();
        let status = inspect_game(&settings);
        assert!(status.is_valid, "error: {:?}", status.validation_error);
        assert_eq!(status.detected_version.as_deref(), Some("v1.5.1"));
        assert!(status.has_baserom);
        assert_eq!(status.max_players, Some(16));

        let mods = scan_local_mods(&status, &[]);
        // Real install has 8 built-in mods + 2 built-in dynos packs (may be more if user added mods).
        assert!(mods.iter().any(|m| m.enable_token == "arena" && m.is_builtin));
        assert!(mods.iter().any(|m| m.enable_token == "star-road" && m.is_builtin));
        assert!(mods.iter().any(|m| m.enable_token == "cheats.lua" && m.is_builtin));
        assert!(mods.iter().any(|m| m.enable_token == "Fixed Smoke" && m.target_kind == InstallTargetKind::DynosPack));

        let report = verify_game_integrity(&settings, &status);
        assert_eq!(report.total_count, 8);
        assert_eq!(report.passed_count, 8, "items: {:?}", report.items);
        assert!(report.all_ok);

        let (iw, ih, rgba) =
            extract_exe_icon_rgba(&status.exe_path).expect("sm64coopdx.exe should have an icon");
        assert!(iw >= 32 && ih >= 32, "unexpected icon size: {iw}x{ih}");
        assert_eq!(rgba.len(), (iw * ih * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 200));
    }

    #[test]
    fn verify_game_integrity_reports_missing_warning_and_ok_on_temp_dirs() {
        let root = unique_temp_dir("integrity");
        let game_dir = root.join("game");
        let user_dir = root.join("user");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        let settings = AppSettings {
            game_dir: game_dir.clone(),
            ..AppSettings::default()
        };
        let status = GameStatus {
            install_dir: game_dir.clone(),
            exe_path: game_dir.join("sm64coopdx.exe"),
            is_valid: false,
            game_mods_dir: game_dir.join("mods"),
            user_save_dir: Some(user_dir.clone()),
            user_mods_dir: Some(user_dir.join("mods")),
            ..GameStatus::default()
        };

        // Missing everything
        let missing = verify_game_integrity(&settings, &status);
        assert_eq!(missing.total_count, 8);
        assert_eq!(missing.passed_count, 0);
        assert!(!missing.all_ok);
        let exe_item = missing.items.iter().find(|i| i.label == "sm64coopdx.exe").unwrap();
        assert_eq!(exe_item.status, IntegrityCheckStatus::Missing);
        let rom_item = missing.items.iter().find(|i| i.label == "baserom.us.z64").unwrap();
        assert_eq!(rom_item.status, IntegrityCheckStatus::Missing);
        let discord_item = missing
            .items
            .iter()
            .find(|i| i.label == "discord_game_sdk.dll")
            .unwrap();
        assert_eq!(discord_item.status, IntegrityCheckStatus::Warning);

        // Populate files (with valid PE from current test exe so version detection check runs,
        // or dummy non-PE exe which produces Warning, and undersized rom -> Warning)
        let self_exe = std::env::current_exe().unwrap();
        fs::write(game_dir.join("sm64coopdx.exe"), b"not-a-pe").unwrap();
        fs::write(game_dir.join("discord_game_sdk.dll"), vec![1u8; 32]).unwrap();
        fs::write(game_dir.join("coopdx_updater.exe"), vec![2u8; 32]).unwrap();
        fs::write(user_dir.join("baserom.us.z64"), vec![3u8; 1024]).unwrap(); // too small
        fs::create_dir_all(game_dir.join("mods")).unwrap();
        fs::create_dir_all(user_dir.join("mods")).unwrap();
        fs::create_dir_all(game_dir.join("dynos").join("packs")).unwrap();
        fs::create_dir_all(game_dir.join("palettes")).unwrap();
        fs::create_dir_all(game_dir.join("lang")).unwrap();
        fs::write(user_dir.join("sm64config.txt"), b"amount_of_players 16\r\n").unwrap();

        let partial = verify_game_integrity(&settings, &status);
        assert_eq!(partial.total_count, 8);
        assert_eq!(partial.passed_count, 6);
        assert!(!partial.all_ok);
        assert_eq!(
            partial.items.iter().find(|i| i.label == "sm64coopdx.exe").unwrap().status,
            IntegrityCheckStatus::Warning
        );
        assert_eq!(
            partial.items.iter().find(|i| i.label == "baserom.us.z64").unwrap().status,
            IntegrityCheckStatus::Warning
        );

        // Fix baserom size and put an embedded version string inside exe to test Ok path cleanly
        let mut fake_exe = fs::read(&self_exe).unwrap_or_default();
        fake_exe.extend_from_slice(b"v1.5.1' VERSION_TEXT=");
        fs::write(game_dir.join("sm64coopdx.exe"), fake_exe).unwrap();
        fs::write(user_dir.join("baserom.us.z64"), vec![0u8; MIN_BASEROM_BYTES as usize]).unwrap();

        let ok_report = verify_game_integrity(&settings, &status);
        assert_eq!(ok_report.total_count, 8);
        assert_eq!(ok_report.passed_count, 8, "items: {:?}", ok_report.items);
        assert!(ok_report.all_ok);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_config_info_cache_and_lua_early_stop_work() {
        let root = unique_temp_dir("cache_perf");
        let cfg = root.join("sm64config.txt");
        fs::write(&cfg, b"amount_of_players 8\r\nenable-mod: arena\r\n").unwrap();

        let first = read_config_info(&cfg);
        assert_eq!(first.max_players, Some(8));
        assert!(first.enabled_mods.contains("arena"));
        let second = read_config_info(&cfg);
        assert_eq!(second, first);

        if is_game_running().is_none() {
            set_mod_enabled_in_config(&cfg, InstallTargetKind::Mods, "cheats.lua", true).unwrap();
            let third = read_config_info(&cfg);
            assert!(third.enabled_mods.contains("cheats.lua"));
        }

        let lua_path = root.join("main.lua");
        let mut lua_data = String::from("\u{feff}-- name: Early Mod\n-- description: Top line\\nTwo\n\nlocal x = 1\n");
        lua_data.push_str("-- name: Ignored Later\n");
        lua_data.push_str(&"-- padding line\n".repeat(5000));
        fs::write(&lua_path, lua_data).unwrap();
        let headers = read_lua_headers_from_file(&lua_path);
        assert_eq!(headers.name.as_deref(), Some("Early Mod"));
        assert_eq!(headers.description.as_deref(), Some("Top line\nTwo"));

        invalidate_mod_size_cache();
        let _ = fs::remove_dir_all(&root);
    }
}
