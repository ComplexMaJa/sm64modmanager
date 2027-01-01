#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};

pub const DEFAULT_GAME_DIR: &str = r"D:\Games\sm64coopdx_Windows";

/// Auto-detects an SM64CoopDX installation containing `sm64coopdx.exe` across common Windows
/// locations (falling back to an empty path so public builds carry no hardcoded machine path).
pub fn detect_default_game_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }
    candidates.push(PathBuf::from(r"D:\Games\sm64coopdx_Windows"));
    candidates.push(PathBuf::from(r"C:\Games\sm64coopdx_Windows"));
    candidates.push(PathBuf::from(r"C:\Games\sm64coopdx"));
    candidates.push(PathBuf::from(r"D:\Games\sm64coopdx"));
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join("Games").join("sm64coopdx_Windows"));
        candidates.push(home.join("Games").join("sm64coopdx"));
    }

    for candidate in candidates {
        if candidate.join("sm64coopdx.exe").is_file() {
            return candidate;
        }
    }
    PathBuf::new()
}
pub const CATALOGUE_BASE_URL: &str = "https://mods.sm64coopdx.com";
pub const UPSTREAM_VERSION_URL: &str =
    "https://raw.githubusercontent.com/coop-deluxe/sm64coopdx/refs/heads/main/src/pc/network/version.h";
pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/coop-deluxe/sm64coopdx/releases/latest";
pub const USER_AGENT: &str = "sm64coopdx-mod-manager/0.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NavSection {
    #[default]
    Library,
    Discover,
    Installed,
    Updates,
    Profiles,
    Settings,
}

impl NavSection {
    pub const ALL: [NavSection; 6] = [
        NavSection::Library,
        NavSection::Discover,
        NavSection::Installed,
        NavSection::Updates,
        NavSection::Profiles,
        NavSection::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NavSection::Library => "Library",
            NavSection::Discover => "Discover",
            NavSection::Installed => "Installed",
            NavSection::Updates => "Updates",
            NavSection::Profiles => "Profiles",
            NavSection::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    #[default]
    Popular,
    LastUpdated,
    Newest,
    Rating,
    Name,
}

impl SortOrder {
    pub const ALL: [SortOrder; 5] = [
        SortOrder::Popular,
        SortOrder::LastUpdated,
        SortOrder::Newest,
        SortOrder::Rating,
        SortOrder::Name,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortOrder::Popular => "Most Popular",
            SortOrder::LastUpdated => "Last Updated",
            SortOrder::Newest => "Newest",
            SortOrder::Rating => "Top Rated",
            SortOrder::Name => "Name (A–Z)",
        }
    }

    pub fn query_order(self) -> &'static str {
        match self {
            SortOrder::Popular => "download_count",
            SortOrder::LastUpdated => "last_update",
            SortOrder::Newest => "resource_date",
            SortOrder::Rating => "rating_weighted",
            SortOrder::Name => "title",
        }
    }

    pub fn query_direction(self) -> &'static str {
        match self {
            SortOrder::Name => "asc",
            _ => "desc",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryInfo {
    pub id: u32,
    pub slug: String,
    pub name: String,
    pub parent_id: Option<u32>,
    pub count: Option<u32>,
}

type CategoryEntry = (u32, &'static str, &'static str, Option<u32>, Option<u32>);

/// All 18 real XenForo Resource Manager categories verified from `mods.sm64coopdx.com`.
pub const CATALOGUE_CATEGORIES: &[CategoryEntry] = &[
    (19, "resources", "Resources", None, Some(18)),
    (2, "administrative-utility", "Administrative / Utility", None, Some(45)),
    (9, "rom-hacks", "Rom Hacks", None, Some(230)),
    (5, "game-modes", "Game Modes", None, Some(91)),
    (12, "game-mode-levels", "Game Mode Levels", Some(5), Some(38)),
    (4, "custom-characters", "Custom Characters", None, Some(718)),
    (14, "character-select", "Character Select", Some(4), Some(613)),
    (15, "with-moveset", "with Moveset", Some(14), Some(78)),
    (18, "command-legacy", "Command (Legacy)", Some(4), Some(3)),
    (16, "dynos", "DynOS", Some(4), Some(34)),
    (6, "game-modifiers", "Game Modifiers", None, Some(132)),
    (20, "widdlepets", "WiddlePets", Some(6), Some(64)),
    (17, "player-modifiers", "Player Modifiers", None, Some(62)),
    (10, "movesets", "Movesets", Some(17), Some(31)),
    (11, "animations", "Animations", Some(17), Some(9)),
    (7, "graphics-ui", "Graphics / UI", None, Some(34)),
    (3, "audio-music", "Audio / Music", None, Some(32)),
    (8, "joke", "Joke", None, Some(32)),
];

pub fn catalogue_categories() -> Vec<CategoryInfo> {
    CATALOGUE_CATEGORIES
        .iter()
        .map(|&(id, slug, name, parent_id, count)| CategoryInfo {
            id,
            slug: slug.to_string(),
            name: name.to_string(),
            parent_id,
            count,
        })
        .collect()
}

pub fn category_name(id: u32) -> Option<&'static str> {
    CATALOGUE_CATEGORIES
        .iter()
        .find(|entry| entry.0 == id)
        .map(|entry| entry.2)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DownloadModeHint {
    #[default]
    Unknown,
    Direct,
    MultiFile,
    ExternalGitHub,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModSummary {
    pub id: u32,
    pub slug: String,
    pub title: String,
    pub version: Option<String>,
    pub author: String,
    pub author_id: Option<u32>,
    pub tagline: String,
    pub category_id: Option<u32>,
    pub category_name: Option<String>,
    pub url: String,
    pub icon_url: Option<String>,
    pub created_ts: Option<i64>,
    pub updated_ts: Option<i64>,
    pub downloads: Option<u64>,
    pub rating: Option<f32>,
    pub rating_count: Option<u32>,
    pub featured: bool,
    pub download_mode: DownloadModeHint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModDetail {
    pub summary: ModSummary,
    pub description_html: String,
    pub description_text: String,
    pub views: Option<u64>,
    pub tags: Vec<String>,
    pub gallery_urls: Vec<String>,
    pub dependencies: Vec<ModDependency>,
    pub download_options: Vec<DownloadOption>,
    pub external_url: Option<String>,
    pub version_history: Vec<ModVersionEntry>,
    pub incompatible_hints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModVersionEntry {
    pub version: String,
    pub released_ts: Option<i64>,
    pub downloads: Option<u64>,
    pub download_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DependencyReason {
    Category,
    DescriptionLink,
    KnownLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DependencyStatus {
    Missing,
    Installed,
    VersionMismatch,
    ExternalOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDependency {
    pub resource_id: u32,
    pub slug: Option<String>,
    pub name: String,
    pub required_version: Option<String>,
    pub latest_version: Option<String>,
    pub reason: DependencyReason,
    pub url: String,
    pub status: DependencyStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadOption {
    pub id: String,
    pub filename: String,
    pub size_bytes: Option<u64>,
    pub url: String,
    pub is_github_asset: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CataloguePage {
    pub items: Vec<ModSummary>,
    pub page: u32,
    pub total_pages: u32,
    pub total_items: Option<u32>,
    pub is_search: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogueQuery {
    pub keywords: String,
    pub category_id: Option<u32>,
    pub sort: SortOrder,
    pub page: u32,
    pub featured_only: bool,
    pub creator: Option<String>,
}

impl Default for CatalogueQuery {
    fn default() -> Self {
        Self {
            keywords: String::new(),
            category_id: None,
            sort: SortOrder::Popular,
            page: 1,
            featured_only: false,
            creator: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InstallTargetKind {
    Mods,
    DynosPack,
    Palettes,
}

impl InstallTargetKind {
    pub fn dir_rel(self) -> &'static str {
        match self {
            InstallTargetKind::Mods => "mods",
            InstallTargetKind::DynosPack => "dynos/packs",
            InstallTargetKind::Palettes => "palettes",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            InstallTargetKind::Mods => "Mod",
            InstallTargetKind::DynosPack => "DynOS Pack",
            InstallTargetKind::Palettes => "Palette",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallSource {
    Catalogue {
        resource_id: u32,
        slug: String,
        url: String,
        icon_url: Option<String>,
        selected_file: Option<String>,
    },
    BuiltIn,
    LocalUnmanaged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledMod {
    pub local_key: String,
    pub display_name: String,
    pub raw_lua_name: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub version: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub target_kind: InstallTargetKind,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_in_game_dir: bool,
    pub is_builtin: bool,
    pub enabled: bool,
    pub enable_token: String,
    pub size_bytes: u64,
    pub installed_at: Option<i64>,
    pub resource_id: Option<u32>,
    pub catalogue_slug: Option<String>,
    pub catalogue_url: Option<String>,
    pub icon_url: Option<String>,
    pub selected_filename: Option<String>,
    pub incompatible: Vec<String>,
    pub category_tag: Option<String>,
    pub source: InstallSource,
    pub skipped_update_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameStatus {
    pub install_dir: PathBuf,
    pub exe_path: PathBuf,
    pub is_valid: bool,
    pub validation_error: Option<String>,
    pub detected_version: Option<String>,
    pub latest_upstream_version: Option<String>,
    pub is_latest_version: Option<bool>,
    pub max_players: Option<u32>,
    pub game_mods_dir: PathBuf,
    pub user_save_dir: Option<PathBuf>,
    pub user_mods_dir: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub is_running: bool,
    pub running_pid: Option<u32>,
    pub has_baserom: bool,
    pub effective_install_mods_dir: PathBuf,
}

impl Default for GameStatus {
    fn default() -> Self {
        let install_dir = detect_default_game_dir();
        let exe_path = install_dir.join("sm64coopdx.exe");
        let game_mods_dir = install_dir.join("mods");
        Self {
            install_dir,
            exe_path,
            is_valid: false,
            validation_error: None,
            detected_version: None,
            latest_upstream_version: None,
            is_latest_version: None,
            max_players: None,
            game_mods_dir: game_mods_dir.clone(),
            user_save_dir: None,
            user_mods_dir: None,
            config_path: None,
            is_running: false,
            running_pid: None,
            has_baserom: false,
            effective_install_mods_dir: game_mods_dir,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchOptions {
    pub console: bool,
    pub disable_mods: bool,
    pub skip_intro: bool,
    pub skip_update_check: bool,
    pub enable_mods: Vec<String>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfileSort {
    #[default]
    LastPlayed,
    Name,
    EnabledCount,
    Created,
    Updated,
}

impl ProfileSort {
    pub const ALL: [ProfileSort; 5] = [
        ProfileSort::LastPlayed,
        ProfileSort::Name,
        ProfileSort::EnabledCount,
        ProfileSort::Created,
        ProfileSort::Updated,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProfileSort::LastPlayed => "Last Played",
            ProfileSort::Name => "Name",
            ProfileSort::EnabledCount => "Enabled Mods",
            ProfileSort::Created => "Created",
            ProfileSort::Updated => "Last Updated",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfileFilter {
    #[default]
    All,
    Active,
    Inactive,
    WithMods,
    Empty,
}

impl ProfileFilter {
    pub const ALL: [ProfileFilter; 5] = [
        ProfileFilter::All,
        ProfileFilter::Active,
        ProfileFilter::Inactive,
        ProfileFilter::WithMods,
        ProfileFilter::Empty,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProfileFilter::All => "All",
            ProfileFilter::Active => "Active",
            ProfileFilter::Inactive => "Inactive",
            ProfileFilter::WithMods => "With Mods",
            ProfileFilter::Empty => "Empty",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled_tokens: Vec<String>,
    pub enabled_dynos: Vec<String>,
    pub image_path: Option<String>,
    pub last_played_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InstallTargetPref {
    #[default]
    UserAppData,
    GameDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WindowChromeMode {
    #[default]
    CustomSky,
    Native,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub game_dir: PathBuf,
    pub install_target: InstallTargetPref,
    pub auto_check_updates: bool,
    pub auto_check_game_version: bool,
    pub download_concurrency: usize,
    pub ui_scale: f32,
    pub window_chrome: WindowChromeMode,
    pub reduce_animations: bool,
    pub active_profile_id: Option<String>,
    pub last_update_check_ts: Option<i64>,
    pub skipped_updates: HashMap<u32, String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            game_dir: detect_default_game_dir(),
            install_target: InstallTargetPref::UserAppData,
            auto_check_updates: true,
            auto_check_game_version: true,
            download_concurrency: 2,
            ui_scale: 1.0,
            window_chrome: WindowChromeMode::CustomSky,
            reduce_animations: false,
            active_profile_id: None,
            last_update_check_ts: None,
            skipped_updates: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadJobState {
    Queued,
    Resolving,
    Downloading,
    Paused,
    Extracting,
    Completed,
    Failed(String),
    Cancelled,
}

impl DownloadJobState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            DownloadJobState::Completed | DownloadJobState::Failed(_) | DownloadJobState::Cancelled
        )
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self,
            DownloadJobState::Resolving
                | DownloadJobState::Downloading
                | DownloadJobState::Extracting
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadJob {
    pub job_id: u64,
    pub resource_id: Option<u32>,
    pub title: String,
    pub version: Option<String>,
    pub icon_url: Option<String>,
    pub url: String,
    pub selected_option: Option<DownloadOption>,
    pub is_update: bool,
    pub is_dependency: bool,
    pub parent_job_id: Option<u64>,
    pub target_dir_override: Option<PathBuf>,
    pub category_id: Option<u32>,
    pub state: DownloadJobState,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: f64,
    pub eta_seconds: Option<u64>,
    pub supports_range: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCandidate {
    pub local_key: String,
    pub resource_id: u32,
    pub title: String,
    pub installed_version: Option<String>,
    pub latest_version: String,
    pub updated_ts: Option<i64>,
    pub catalogue_url: String,
    pub icon_url: Option<String>,
    pub selected_filename: Option<String>,
    pub skipped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppNotification {
    pub id: u64,
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub created_at: i64,
    pub read: bool,
    pub action_resource_id: Option<u32>,
    pub action_folder: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppToast {
    pub id: u64,
    pub kind: NotificationKind,
    pub message: String,
    pub created_at_sec: f64,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingDependencyPrompt {
    pub parent_mod: ModDetail,
    pub parent_option: Option<DownloadOption>,
    pub dependencies: Vec<ModDependency>,
    pub resolving: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntegrityCheckStatus {
    Ok,
    Warning,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityCheckItem {
    pub label: String,
    pub status: IntegrityCheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameIntegrityReport {
    pub checked_at: i64,
    pub items: Vec<IntegrityCheckItem>,
    pub passed_count: usize,
    pub total_count: usize,
    pub all_ok: bool,
}

#[derive(Debug)]
pub enum AppEvent {
    CatalogueLoaded {
        req_id: u64,
        result: Result<CataloguePage, String>,
    },
    FeaturedLoaded(Result<Vec<ModSummary>, String>),
    ModDetailLoaded {
        resource_id: u32,
        result: Result<ModDetail, String>,
    },
    DownloadOptionsResolved {
        resource_id: u32,
        title: String,
        is_update: bool,
        result: Result<Vec<DownloadOption>, String>,
    },
    DependencyResolved {
        parent_id: u32,
        dependencies: Vec<ModDependency>,
    },
    ThumbnailLoaded {
        url: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    DownloadProgress(DownloadJob),
    ModInstalled {
        job_id: u64,
        mod_info: InstalledMod,
        is_update: bool,
    },
    ModRemoved {
        local_key: String,
        result: Result<(), String>,
    },
    UpdatesChecked {
        updates: Vec<UpdateCandidate>,
        checked_at: i64,
        errors: Vec<String>,
    },
    GameStatusUpdated(GameStatus),
    GameIntegrityChecked(GameIntegrityReport),
    LocalModsScanned(Vec<InstalledMod>),
    UpstreamGameVersion(Result<String, String>),
    Toast {
        kind: NotificationKind,
        message: String,
    },
    Notification(AppNotification),
    CacheCleared {
        freed_bytes: u64,
    },
    CacheSizeComputed(u64),
}

/// Normalize a free-form version string for case-insensitive equality checks.
/// Strips surrounding whitespace and a single leading `v`/`V` before a digit.
fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_v = match trimmed.as_bytes() {
        [b'v' | b'V', next, ..] if next.is_ascii_digit() => &trimmed[1..],
        _ => trimmed,
    };
    without_v.trim().to_ascii_lowercase()
}

/// Parse leading dotted numeric version segments plus optional prerelease tag.
/// Returns `None` when the string does not start with a numeric segment.
fn parse_numeric_version(raw: &str) -> Option<(Vec<u64>, Option<String>)> {
    let norm = normalize_version(raw);
    if norm.is_empty() {
        return None;
    }

    let first_non_ver = norm
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(norm.len());
    let num_part = norm[..first_non_ver].trim_end_matches('.');
    if num_part.is_empty() {
        return None;
    }

    let mut segments = Vec::new();
    for seg in num_part.split('.') {
        if seg.is_empty() {
            return None;
        }
        segments.push(seg.parse::<u64>().ok()?);
    }

    // Trim trailing zero segments so `1.2.0` compares equal to `1.2`.
    while segments.len() > 1 && segments.last() == Some(&0) {
        segments.pop();
    }

    let rest = norm[first_non_ver..]
        .trim_start_matches(['-', '_', ' ', '+'])
        .trim();
    let prerelease = if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    };
    Some((segments, prerelease))
}

/// Returns `true` when `latest` is present and differs from `installed` after normalization.
pub fn versions_differ(installed: Option<&str>, latest: Option<&str>) -> bool {
    let latest_norm = match latest.map(normalize_version).filter(|s| !s.is_empty()) {
        Some(v) => v,
        None => return false,
    };
    let installed_norm = match installed.map(normalize_version).filter(|s| !s.is_empty()) {
        Some(v) => v,
        None => return true,
    };
    installed_norm != latest_norm
}

/// Returns `true` when `latest` represents a newer version than `installed`.
///
/// - Uses dotted numeric comparison when both strings start with numeric segments
///   (e.g. `v1.2` vs `1.10`, `1.2.0` vs `1.2`, `1.0-beta` vs `1.0`).
/// - Returns `false` if either version is missing/empty (callers may use `versions_differ`
///   or timestamps when the installed version is unknown).
/// - Falls back to `versions_differ` when either version is non-numeric free-form text
///   (such as `archive (05/04/2023)`).
pub fn is_newer_version(installed: Option<&str>, latest: Option<&str>) -> bool {
    let (inst, lat) = match (
        installed.map(str::trim).filter(|s| !s.is_empty()),
        latest.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(i), Some(l)) => (i, l),
        _ => return false,
    };

    if normalize_version(inst) == normalize_version(lat) {
        return false;
    }

    match (parse_numeric_version(inst), parse_numeric_version(lat)) {
        (Some((i_nums, i_pre)), Some((l_nums, l_pre))) => {
            let max_len = i_nums.len().max(l_nums.len());
            for idx in 0..max_len {
                let a = i_nums.get(idx).copied().unwrap_or(0);
                let b = l_nums.get(idx).copied().unwrap_or(0);
                if b > a {
                    return true;
                }
                if b < a {
                    return false;
                }
            }
            match (i_pre, l_pre) {
                (Some(_), None) => true,  // stable > prerelease
                (None, Some(_)) => false, // prerelease < stable
                (Some(a), Some(b)) => a != b && b > a,
                (None, None) => false,
            }
        }
        _ => versions_differ(Some(inst), Some(lat)),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        let kb = b / KB;
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{kb:.0} KB")
        }
    } else if b < GB {
        let mb = b / MB;
        if mb < 100.0 {
            format!("{mb:.1} MB")
        } else {
            format!("{mb:.0} MB")
        }
    } else {
        format!("{:.2} GB", b / GB)
    }
}

pub fn format_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        let k = n as f64 / 1_000.0;
        if k < 10.0 {
            format!("{k:.1}K")
        } else {
            format!("{k:.0}K")
        }
    } else {
        let m = n as f64 / 1_000_000.0;
        if m < 10.0 {
            format!("{m:.1}M")
        } else {
            format!("{m:.0}M")
        }
    }
}

pub fn format_eta(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        format!("{m}m {s}s")
    } else {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        format!("{h}h {m}m")
    }
}

pub fn format_relative_time(ts: i64) -> String {
    let now = Utc::now().timestamp();
    let diff = now - ts;
    if diff < 0 {
        if let Some(dt) = Utc.timestamp_opt(ts, 0).single() {
            return dt.format("%Y-%m-%d").to_string();
        }
        return "just now".to_string();
    }
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3_600)
    } else if diff < 86_400 * 30 {
        format!("{}d ago", diff / 86_400)
    } else if let Some(dt) = Utc.timestamp_opt(ts, 0).single() {
        dt.format("%Y-%m-%d").to_string()
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

/// Formats a Unix timestamp as a short local calendar date (e.g. `"Nov 11, 2026"`).
pub fn format_date_short(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%b %-d, %Y").to_string())
        .unwrap_or_else(|| "—".to_string())
}

/// Formats an optional `last_played_at` timestamp compactly (`"Today"`, `"Yesterday"`, `"Dec 29, 2026"`, `"Never"`).
pub fn format_last_played(ts: Option<i64>) -> String {
    let Some(ts) = ts else {
        return "Never".to_string();
    };
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return "Never".to_string();
    };
    let today = Local::now().date_naive();
    let day = dt.date_naive();
    if day == today {
        "Today".to_string()
    } else if today.pred_opt() == Some(day) {
        "Yesterday".to_string()
    } else {
        dt.format("%b %-d, %Y").to_string()
    }
}

/// Formats an optional `last_played_at` timestamp with local clock time for today/yesterday.
pub fn format_last_played_detailed(ts: Option<i64>) -> String {
    let Some(ts) = ts else {
        return "Never".to_string();
    };
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return "Never".to_string();
    };
    let today = Local::now().date_naive();
    let day = dt.date_naive();
    if day == today {
        format!("Today, {}", dt.format("%H:%M"))
    } else if today.pred_opt() == Some(day) {
        format!("Yesterday, {}", dt.format("%H:%M"))
    } else {
        dt.format("%b %-d, %Y").to_string()
    }
}

/// Strips SM64CoopDX inline hex color markers such as `\#ff0000\`, `\#\`,
/// and double-backslash variants (`\\#rrggbb\\`, `\\#\\`).
pub fn strip_sm64_color_codes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let bs_start = i;
            let mut bs_len = 0;
            while i < bytes.len() && bytes[i] == b'\\' && bs_len < 2 {
                bs_len += 1;
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'#' {
                let mut j = i + 1;
                let mut hex_len = 0;
                while j < bytes.len() && bytes[j].is_ascii_hexdigit() && hex_len < 8 {
                    hex_len += 1;
                    j += 1;
                }
                let valid_hex_len = matches!(hex_len, 0 | 3 | 4 | 6 | 8);
                if valid_hex_len && j < bytes.len() && bytes[j] == b'\\' {
                    let mut end_bs = 0;
                    while j < bytes.len() && bytes[j] == b'\\' && end_bs < bs_len {
                        end_bs += 1;
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            out.push_str(&s[bs_start..i]);
            continue;
        }

        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Produces a Windows-safe folder or file stem without path traversal or reserved device names.
pub fn sanitize_folder_name(s: &str) -> String {
    let mut cleaned = String::with_capacity(s.len());
    let mut prev_sep = false;

    for ch in s.trim().chars() {
        let invalid = ch.is_control()
            || matches!(
                ch,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            );
        if invalid {
            if !prev_sep && !cleaned.is_empty() {
                cleaned.push('_');
                prev_sep = true;
            }
        } else if ch.is_whitespace() {
            if !prev_sep && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_sep = true;
            }
        } else {
            cleaned.push(ch);
            prev_sep = ch == '_';
        }
    }

    let trimmed = cleaned.trim_matches(|c: char| c == ' ' || c == '.' || c == '_');
    if trimmed.is_empty() {
        return "mod".to_string();
    }

    let upper_stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    let is_reserved = matches!(
        upper_stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );

    if is_reserved {
        format!("{trimmed}_mod")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_differ_normalizes_prefix_and_case() {
        assert!(!versions_differ(Some("v1.5.1"), Some("1.5.1")));
        assert!(!versions_differ(Some("V2.0"), Some("v2.0 ")));
        assert!(versions_differ(Some("v1.5.0"), Some("v1.5.1")));
        assert!(versions_differ(None, Some("1.0.0")));
        assert!(!versions_differ(Some("1.0.0"), None));
        assert!(!versions_differ(Some("1.0.0"), Some("  ")));
    }

    #[test]
    fn is_newer_version_handles_semver_and_freeform() {
        assert!(is_newer_version(Some("1.2"), Some("1.10")));
        assert!(!is_newer_version(Some("1.10"), Some("1.2")));
        assert!(is_newer_version(Some("v1.2"), Some("1.2.1")));
        assert!(!is_newer_version(Some("1.2.0"), Some("1.2")));
        assert!(is_newer_version(Some("1.0-beta"), Some("1.0")));
        assert!(!is_newer_version(Some("1.0"), Some("1.0-beta")));
        assert!(!is_newer_version(None, Some("1.0")));
        assert!(!is_newer_version(Some("1.0"), None));
        assert!(is_newer_version(
            Some("archive (05/04/2023)"),
            Some("archive (06/04/2023)")
        ));
        assert!(!is_newer_version(
            Some("archive (05/04/2023)"),
            Some("archive (05/04/2023)")
        ));
    }

    #[test]
    fn strip_sm64_color_codes_removes_single_and_double_escapes() {
        assert_eq!(
            strip_sm64_color_codes(r"\#ff0000\Red\#\ Normal"),
            "Red Normal"
        );
        assert_eq!(
            strip_sm64_color_codes(r"\\#00ff88\\Mint\\#\\ Pack"),
            "Mint Pack"
        );
        assert_eq!(strip_sm64_color_codes(r"Plain #123456 text"), "Plain #123456 text");
        assert_eq!(strip_sm64_color_codes(r"Path C:\mods\arena"), r"Path C:\mods\arena");
        assert_eq!(
            strip_sm64_color_codes(r"\#abc\Short\#\ \#112233ff\Alpha\#\"),
            "Short Alpha"
        );
    }

    #[test]
    fn sanitize_folder_name_handles_windows_rules() {
        assert_eq!(sanitize_folder_name(r#"My:Cool/Mod?*<>|"#), "My_Cool_Mod");
        assert_eq!(sanitize_folder_name("  spaced   name... "), "spaced name");
        assert_eq!(sanitize_folder_name("CON"), "CON_mod");
        assert_eq!(sanitize_folder_name("nul.txt"), "nul.txt_mod");
        assert_eq!(sanitize_folder_name("///..."), "mod");
        assert_eq!(sanitize_folder_name("[PET] Car"), "[PET] Car");
    }

    #[test]
    fn format_bytes_and_count_and_eta() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(44_879_052), "42.8 MB");
        assert_eq!(format_bytes(1_342_177_280), "1.25 GB");

        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_250), "1.2K");
        assert_eq!(format_count(42_300), "42K");
        assert_eq!(format_count(1_450_000), "1.4M");

        assert_eq!(format_eta(8), "8s");
        assert_eq!(format_eta(125), "2m 5s");
        assert_eq!(format_eta(3_665), "1h 1m");
    }

    #[test]
    fn catalogue_categories_has_all_18_entries() {
        let cats = catalogue_categories();
        assert_eq!(cats.len(), 18);
        assert_eq!(category_name(14), Some("Character Select"));
        assert_eq!(category_name(20), Some("WiddlePets"));
        assert_eq!(category_name(9999), None);
    }

    #[test]
    fn mod_profile_deserializes_legacy_json_without_new_fields() {
        let legacy = r#"{
            "id": "p1",
            "name": "Co-op Night",
            "description": "Friends pack",
            "enabled_tokens": ["arena"],
            "enabled_dynos": ["Fixed Smoke"],
            "created_at": 1700000000,
            "updated_at": 1700000100
        }"#;
        let prof: ModProfile = serde_json::from_str(legacy).unwrap();
        assert_eq!(prof.id, "p1");
        assert_eq!(prof.image_path, None);
        assert_eq!(prof.last_played_at, None);
    }

    #[test]
    fn time_helpers_format_just_now_dates_and_last_played() {
        let now = Utc::now().timestamp();
        assert_eq!(format_relative_time(now), "just now");
        assert_eq!(format_relative_time(now - 59), "just now");
        assert_eq!(format_relative_time(now - 60), "1m ago");

        assert_eq!(format_last_played(None), "Never");
        assert_eq!(format_last_played_detailed(None), "Never");
        assert_eq!(format_last_played(Some(now)), "Today");
        assert!(format_last_played_detailed(Some(now)).starts_with("Today, "));
        assert_eq!(format_last_played(Some(now - 86_400)), "Yesterday");
        assert!(format_last_played_detailed(Some(now - 86_400)).starts_with("Yesterday, "));

        let old_ts = Utc.with_ymd_and_hms(2025, 11, 11, 12, 0, 0).unwrap().timestamp();
        let formatted = format_date_short(old_ts);
        assert!(formatted.contains("2025"), "unexpected date: {formatted}");
        assert!(format_last_played(Some(old_ts)).contains("2025"));
    }

    #[test]
    fn detect_default_game_dir_returns_valid_or_empty_path() {
        let dir = detect_default_game_dir();
        if !dir.as_os_str().is_empty() {
            assert!(dir.join("sm64coopdx.exe").is_file());
        }
    }
}
