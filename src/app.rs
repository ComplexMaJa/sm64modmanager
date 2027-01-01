use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use crate::catalogue::CatalogueClient;
use crate::game;
use crate::installer::{InstallRequest, InstallerEngine};
use crate::models::{
    sanitize_folder_name, strip_sm64_color_codes, versions_differ, AppEvent, AppNotification,
    AppSettings, AppToast, CataloguePage, CatalogueQuery, DependencyStatus, DownloadJob,
    DownloadOption, GameIntegrityReport, GameStatus, InstallTargetKind, InstalledMod,
    LaunchOptions, ModDependency,
    ModDetail, ModProfile, ModSummary, NavSection, NotificationKind, PendingDependencyPrompt,
    ProfileFilter, ProfileSort, UpdateCandidate, ViewMode, WindowChromeMode, CATALOGUE_BASE_URL,
};
use crate::storage;
use crate::theme::{self, ThemeTextures};
use crate::ui::{
    self, ActivePopover, InstalledFilter, ModalState, ProfileEditorMode, ProfileEditorState,
    UiAction, UiState,
};

const MAX_THUMB_TEXTURES: usize = 180;
const MAX_THUMB_UPLOADS_PER_FRAME: usize = 4;
const MAX_FINISHED_JOBS: usize = 25;
const MAX_NOTIFICATIONS: usize = 100;
const GAME_POLL_FOCUSED_SEC: u64 = 4;
const GAME_POLL_UNFOCUSED_SEC: u64 = 10;
const DEFAULT_TOAST_DURATION_SEC: f64 = 4.0;
const ERROR_TOAST_DURATION_SEC: f64 = 6.0;

enum InternalEvent {
    GameIconLoaded(Option<(u32, u32, Vec<u8>)>),
    ProfileImageLoaded {
        path: String,
        rgba: Option<(u32, u32, Vec<u8>)>,
    },
}

struct PendingDownloadMeta {
    resource_id: u32,
    title: String,
    url: String,
    icon_url: Option<String>,
    version: Option<String>,
    category_id: Option<u32>,
    is_update: bool,
    is_dependency: bool,
    parent_job_id: Option<u64>,
    existing_local_key: Option<String>,
    preferred_filename: Option<String>,
}

struct PendingDepCheck {
    detail: ModDetail,
    is_update: bool,
    existing_local_key: Option<String>,
    open_prompt_on_missing: bool,
}

struct FilePickerEntry {
    resource_id: u32,
    title: String,
    url: String,
    icon_url: Option<String>,
    version: Option<String>,
    category_id: Option<u32>,
    is_update: bool,
    is_dependency: bool,
    parent_job_id: Option<u64>,
    existing_local_key: Option<String>,
    options: Vec<DownloadOption>,
}

pub struct ModManagerApp {
    runtime: Arc<tokio::runtime::Runtime>,
    catalogue: CatalogueClient,
    installer: InstallerEngine,
    event_tx: mpsc::UnboundedSender<AppEvent>,
    event_rx: mpsc::UnboundedReceiver<AppEvent>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    internal_rx: mpsc::UnboundedReceiver<InternalEvent>,
    poll_settings_tx: watch::Sender<(AppSettings, Option<String>)>,
    window_focused: Arc<AtomicBool>,

    textures: ThemeTextures,
    thumb_textures: HashMap<String, TextureHandle>,
    thumb_lru_order: VecDeque<String>,
    thumb_inflight: HashSet<String>,
    thumb_failed: HashSet<String>,
    pending_thumb_uploads: VecDeque<(String, u32, u32, Vec<u8>)>,

    custom_chrome: bool,
    active_nav: NavSection,
    view_mode: ViewMode,
    settings: AppSettings,
    settings_draft: AppSettings,
    game_status: GameStatus,

    library_page: Option<CataloguePage>,
    library_loading: bool,
    library_error: Option<String>,
    library_query: CatalogueQuery,
    active_library_req_id: u64,

    catalogue_page: Option<CataloguePage>,
    catalogue_loading: bool,
    catalogue_error: Option<String>,
    next_catalogue_req_id: u64,
    active_catalogue_req_id: u64,
    catalogue_req_targets: HashMap<u64, bool>,

    featured_mods: Vec<ModSummary>,
    featured_index: usize,
    featured_loading: bool,

    query: CatalogueQuery,
    search_text: String,

    installed_mods: Vec<InstalledMod>,
    installed_by_rid: HashMap<u32, usize>,
    installed_filter: InstalledFilter,

    updates: Vec<UpdateCandidate>,
    updates_by_rid: HashMap<u32, usize>,
    checking_updates: bool,
    update_errors: Vec<String>,

    profiles: Vec<ModProfile>,
    selected_profile_id: Option<String>,
    profile_images: HashMap<String, TextureHandle>,
    profile_images_inflight: HashSet<String>,
    profile_images_failed: HashSet<String>,
    profile_search: String,
    prev_profile_search: String,
    profile_sort: ProfileSort,
    profile_sort_asc: bool,
    profile_filter: ProfileFilter,
    profile_view_mode: ViewMode,
    profile_page: u32,
    profile_editor: Option<ProfileEditorState>,
    profile_name_draft: String,
    profile_desc_draft: String,
    rename_profile_draft: String,
    editing_profile_rename: Option<String>,

    jobs: Vec<DownloadJob>,
    active_job_by_rid: HashMap<u32, usize>,
    next_job_id: u64,
    job_id_by_resource: HashMap<u32, u64>,
    pending_downloads: HashMap<u32, PendingDownloadMeta>,
    pending_install_after_detail: HashMap<u32, (bool, Option<String>)>,
    pending_dep_checks: HashMap<u32, PendingDepCheck>,
    resolved_deps_cache: HashSet<u32>,
    file_picker_queue: VecDeque<FilePickerEntry>,
    active_file_picker_meta: Option<(bool, Option<u64>)>,

    notifications: Vec<AppNotification>,
    next_notification_id: u64,
    toasts: Vec<AppToast>,
    next_toast_id: u64,

    modal: ModalState,
    mod_detail_cache: HashMap<u32, ModDetail>,
    mod_detail_loading: Option<u32>,
    mod_detail_error: Option<String>,
    active_popover: ActivePopover,

    cache_size_bytes: u64,
    checking_game_update: bool,
    manual_game_update_check: bool,
    verifying_integrity: bool,
    integrity_report: Option<GameIntegrityReport>,
    focus_search_requested: bool,
    game_poll_inflight: Arc<AtomicBool>,
    now_sec: f64,
}

fn emit_event(tx: &mpsc::UnboundedSender<AppEvent>, ctx: &Context, evt: AppEvent) {
    let _ = tx.send(evt);
    ctx.request_repaint();
}

#[derive(PartialEq, Eq)]
struct GameStatusSig {
    is_valid: bool,
    is_running: bool,
    detected_version: Option<String>,
    max_players: Option<u32>,
    has_baserom: bool,
    config_path: Option<std::path::PathBuf>,
    effective_install_mods_dir: std::path::PathBuf,
}

fn game_status_signature(gs: &GameStatus) -> GameStatusSig {
    GameStatusSig {
        is_valid: gs.is_valid,
        is_running: gs.is_running,
        detected_version: gs.detected_version.clone(),
        max_players: gs.max_players,
        has_baserom: gs.has_baserom,
        config_path: gs.config_path.clone(),
        effective_install_mods_dir: gs.effective_install_mods_dir.clone(),
    }
}

impl ModManagerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        theme::configure_visuals(&ctx);

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .thread_name("sm64mm-rt")
                .enable_all()
                .build()
                .expect("Failed to create tokio runtime"),
        );

        let (event_tx, event_rx) = mpsc::unbounded_channel::<AppEvent>();
        let (internal_tx, internal_rx) = mpsc::unbounded_channel::<InternalEvent>();
        let (eng_tx, mut eng_rx) = mpsc::unbounded_channel::<AppEvent>();
        {
            let tx_fwd = event_tx.clone();
            let ctx_fwd = ctx.clone();
            runtime.spawn(async move {
                while let Some(first) = eng_rx.recv().await {
                    let _ = tx_fwd.send(first);
                    while let Ok(evt) = eng_rx.try_recv() {
                        let _ = tx_fwd.send(evt);
                    }
                    ctx_fwd.request_repaint();
                }
            });
        }

        let settings = storage::load_settings();
        let custom_chrome = settings.window_chrome == WindowChromeMode::CustomSky;
        ctx.set_zoom_factor(settings.ui_scale.clamp(0.85, 1.5));

        let manifest = storage::load_manifest();
        let mut profiles = storage::load_profiles();
        let notifications = storage::load_notifications();
        let next_notification_id = notifications.iter().map(|n| n.id).max().unwrap_or(0) + 1;

        let game_status = game::inspect_game(&settings);
        let installed_mods = game::scan_local_mods(&game_status, &manifest);

        // Seed a single editable Default profile from currently enabled config tokens if none exist.
        if profiles.is_empty() {
            let now_ts = Utc::now().timestamp();
            let enabled_tokens: Vec<String> = installed_mods
                .iter()
                .filter(|m| m.enabled && m.target_kind == InstallTargetKind::Mods)
                .map(|m| m.enable_token.clone())
                .collect();
            let enabled_dynos: Vec<String> = installed_mods
                .iter()
                .filter(|m| m.enabled && m.target_kind == InstallTargetKind::DynosPack)
                .map(|m| m.enable_token.clone())
                .collect();
            let default_profile = ModProfile {
                id: "default".to_string(),
                name: "Default".to_string(),
                description: "Initial snapshot of currently enabled SM64CoopDX mods.".to_string(),
                enabled_tokens,
                enabled_dynos,
                created_at: now_ts,
                updated_at: now_ts,
                image_path: None,
                last_played_at: None,
            };
            profiles.push(default_profile);
            if let Err(err) = storage::save_profiles(&profiles) {
                warn!("Failed to persist initial default profile: {err:#}");
            }
        }

        let selected_profile_id = settings
            .active_profile_id
            .clone()
            .filter(|id| profiles.iter().any(|p| p.id == *id))
            .or_else(|| profiles.first().map(|p| p.id.clone()));

        let thumb_cache_dir = storage::cache_dir();
        let catalogue = CatalogueClient::new(thumb_cache_dir.clone())
            .expect("Failed to initialize CatalogueClient");
        let installer = InstallerEngine::new(
            storage::temp_dir(),
            settings.download_concurrency.clamp(1, 4),
            eng_tx,
        )
        .expect("Failed to initialize InstallerEngine");

        // Instant stale-while-revalidate startup cache (<2ms local JSON read).
        let cached_library_page = catalogue.load_cached_library_page();
        let cached_featured = catalogue.load_cached_featured().unwrap_or_default();
        let initial_catalogue_page = cached_library_page.clone();

        let (poll_settings_tx, mut poll_settings_rx) =
            watch::channel((settings.clone(), game_status.latest_upstream_version.clone()));
        let window_focused = Arc::new(AtomicBool::new(true));
        let game_poll_inflight = Arc::new(AtomicBool::new(false));
        {
            let tx_poll = event_tx.clone();
            let ctx_poll = ctx.clone();
            let focused_flag = Arc::clone(&window_focused);
            let inflight_flag = Arc::clone(&game_poll_inflight);
            let mut last_sig = game_status_signature(&game_status);
            runtime.spawn(async move {
                loop {
                    let wait_secs = if focused_flag.load(Ordering::Acquire) {
                        GAME_POLL_FOCUSED_SEC
                    } else {
                        GAME_POLL_UNFOCUSED_SEC
                    };
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    if inflight_flag
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        continue;
                    }
                    let (cur_settings, prev_upstream) = poll_settings_rx.borrow_and_update().clone();
                    let status_res = tokio::task::spawn_blocking(move || {
                        let mut status = game::inspect_game(&cur_settings);
                        status.latest_upstream_version = prev_upstream;
                        if let (Some(det), Some(up)) = (
                            status.detected_version.as_deref(),
                            status.latest_upstream_version.as_deref(),
                        ) {
                            status.is_latest_version = Some(!versions_differ(Some(det), Some(up)));
                        }
                        status
                    })
                    .await;
                    inflight_flag.store(false, Ordering::Release);
                    if let Ok(status) = status_res {
                        let sig = game_status_signature(&status);
                        if sig != last_sig {
                            last_sig = sig;
                            emit_event(&tx_poll, &ctx_poll, AppEvent::GameStatusUpdated(status));
                        }
                    }
                }
            });
        }

        let textures = ThemeTextures::load(&ctx);
        let now_sec = ctx.input(|i| i.time);

        let mut app = Self {
            runtime,
            catalogue,
            installer,
            event_tx,
            event_rx,
            internal_tx,
            internal_rx,
            poll_settings_tx,
            window_focused,
            textures,
            thumb_textures: HashMap::new(),
            thumb_lru_order: VecDeque::new(),
            thumb_inflight: HashSet::new(),
            thumb_failed: HashSet::new(),
            pending_thumb_uploads: VecDeque::new(),
            custom_chrome,
            active_nav: NavSection::Library,
            view_mode: ViewMode::Grid,
            settings_draft: settings.clone(),
            settings,
            game_status,
            library_page: cached_library_page,
            library_loading: false,
            library_error: None,
            library_query: CatalogueQuery::default(),
            active_library_req_id: 0,
            catalogue_page: initial_catalogue_page,
            catalogue_loading: false,
            catalogue_error: None,
            next_catalogue_req_id: 1,
            active_catalogue_req_id: 0,
            catalogue_req_targets: HashMap::new(),
            featured_mods: cached_featured,
            featured_index: 0,
            featured_loading: false,
            query: CatalogueQuery::default(),
            search_text: String::new(),
            installed_mods,
            installed_by_rid: HashMap::new(),
            installed_filter: InstalledFilter::All,
            updates: Vec::new(),
            updates_by_rid: HashMap::new(),
            checking_updates: false,
            update_errors: Vec::new(),
            profiles,
            selected_profile_id,
            profile_images: HashMap::new(),
            profile_images_inflight: HashSet::new(),
            profile_images_failed: HashSet::new(),
            profile_search: String::new(),
            prev_profile_search: String::new(),
            profile_sort: ProfileSort::LastPlayed,
            profile_sort_asc: false,
            profile_filter: ProfileFilter::All,
            profile_view_mode: ViewMode::List,
            profile_page: 1,
            profile_editor: None,
            profile_name_draft: String::new(),
            profile_desc_draft: String::new(),
            rename_profile_draft: String::new(),
            editing_profile_rename: None,
            jobs: Vec::new(),
            active_job_by_rid: HashMap::new(),
            next_job_id: 1,
            job_id_by_resource: HashMap::new(),
            pending_downloads: HashMap::new(),
            pending_install_after_detail: HashMap::new(),
            pending_dep_checks: HashMap::new(),
            resolved_deps_cache: HashSet::new(),
            file_picker_queue: VecDeque::new(),
            active_file_picker_meta: None,
            notifications,
            next_notification_id,
            toasts: Vec::new(),
            next_toast_id: 1,
            modal: ModalState::None,
            mod_detail_cache: HashMap::new(),
            mod_detail_loading: None,
            mod_detail_error: None,
            active_popover: ActivePopover::None,
            cache_size_bytes: 0,
            checking_game_update: false,
            manual_game_update_check: false,
            verifying_integrity: false,
            integrity_report: None,
            focus_search_requested: false,
            game_poll_inflight,
            now_sec,
        };
        app.rebuild_installed_index();

        // Best-effort orphan draft-*.png cleanup on background thread.
        let images_dir = storage::profile_images_dir();
        let referenced_images: Vec<String> = app
            .profiles
            .iter()
            .filter_map(|p| p.image_path.clone())
            .collect();
        app.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(entries) = std::fs::read_dir(&images_dir) {
                    let referenced: HashSet<std::path::PathBuf> = referenced_images
                        .iter()
                        .filter_map(|p| std::fs::canonicalize(p).ok())
                        .collect();
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let is_orphan_draft = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("draft-") && n.ends_with(".png"));
                        if is_orphan_draft {
                            let canon =
                                std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                            if !referenced.contains(&canon) {
                                let _ = std::fs::remove_file(&path);
                            }
                        }
                    }
                }
            })
            .await;
        });

        // Extract actual SM64CoopDX icon asynchronously off the UI thread.
        app.refresh_game_icon(&ctx);

        // Load any persisted custom profile cover images asynchronously.
        let initial_images: Vec<String> = app
            .profiles
            .iter()
            .filter_map(|p| p.image_path.clone())
            .collect();
        for img_path in initial_images {
            app.ensure_profile_image_loaded(&ctx, &img_path);
        }

        // Fire startup async tasks without blocking frame 1.
        app.spawn_fetch_catalogue(&ctx, true);
        app.spawn_fetch_featured(&ctx);
        app.spawn_compute_cache_size(&ctx);
        if app.settings.auto_check_game_version {
            app.spawn_fetch_upstream_game_version(&ctx, false);
        }
        if app.settings.auto_check_updates {
            app.spawn_check_updates(&ctx, false);
        }

        app
    }

    // -----------------------------------------------------------------------
    // Helper utilities
    // -----------------------------------------------------------------------

    fn refresh_game_icon(&mut self, ctx: &Context) {
        if !self.game_status.is_valid {
            self.textures.set_game_icon(ctx, None);
            return;
        }
        let exe_path = self.game_status.exe_path.clone();
        let tx = self.internal_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let icon = tokio::task::spawn_blocking(move || game::extract_exe_icon_rgba(&exe_path))
                .await
                .unwrap_or(None);
            let _ = tx.send(InternalEvent::GameIconLoaded(icon));
            ctx.request_repaint();
        });
    }

    fn rebuild_installed_index(&mut self) {
        self.installed_by_rid.clear();
        for (idx, m) in self.installed_mods.iter().enumerate() {
            if let Some(rid) = m.resource_id {
                self.installed_by_rid.entry(rid).or_insert(idx);
            }
        }
    }

    fn rebuild_updates_index(&mut self) {
        self.updates_by_rid.clear();
        for (idx, u) in self.updates.iter().enumerate() {
            if !u.skipped {
                self.updates_by_rid.entry(u.resource_id).or_insert(idx);
            }
        }
    }

    fn rebuild_jobs_index(&mut self) {
        self.active_job_by_rid.clear();
        for (idx, j) in self.jobs.iter().enumerate().rev() {
            if !j.state.is_terminal() {
                if let Some(rid) = j.resource_id {
                    self.active_job_by_rid.entry(rid).or_insert(idx);
                }
            }
        }
    }

    fn sync_poll_settings(&self) {
        let _ = self.poll_settings_tx.send((
            self.settings.clone(),
            self.game_status.latest_upstream_version.clone(),
        ));
    }

    fn alloc_job_id(&mut self) -> u64 {
        let id = self.next_job_id;
        self.next_job_id += 1;
        id
    }

    fn alloc_notification_id(&mut self) -> u64 {
        let id = self.next_notification_id;
        self.next_notification_id += 1;
        id
    }

    fn push_toast(&mut self, kind: NotificationKind, message: impl Into<String>) {
        let duration_sec = match kind {
            NotificationKind::Error => ERROR_TOAST_DURATION_SEC,
            _ => DEFAULT_TOAST_DURATION_SEC,
        };
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(AppToast {
            id,
            kind,
            message: message.into(),
            created_at_sec: self.now_sec,
            duration_sec,
        });
        if self.toasts.len() > 12 {
            let drain = self.toasts.len() - 12;
            self.toasts.drain(0..drain);
        }
    }

    fn push_notification(&mut self, mut note: AppNotification) {
        note.id = self.alloc_notification_id();
        self.notifications.push(note);
        if self.notifications.len() > MAX_NOTIFICATIONS {
            let drain = self.notifications.len() - MAX_NOTIFICATIONS;
            self.notifications.drain(0..drain);
        }
        if let Err(err) = storage::save_notifications(&self.notifications) {
            warn!("Failed to save notifications: {err:#}");
        }
    }

    fn refresh_local_mods_sync(&mut self) {
        let manifest = storage::load_manifest();
        self.installed_mods = game::scan_local_mods(&self.game_status, &manifest);
        self.sync_update_flags_on_installed();
        self.rebuild_installed_index();
    }

    fn sync_update_flags_on_installed(&mut self) {
        self.rebuild_updates_index();
        for m in &mut self.installed_mods {
            let matched = m
                .resource_id
                .and_then(|rid| self.updates.iter().find(|u| u.resource_id == rid))
                .or_else(|| self.updates.iter().find(|u| u.local_key == m.local_key));
            if let Some(upd) = matched {
                m.latest_version = Some(upd.latest_version.clone());
                m.update_available = !upd.skipped;
                m.skipped_update_version = if upd.skipped {
                    Some(upd.latest_version.clone())
                } else {
                    None
                };
            } else {
                m.update_available = false;
                m.skipped_update_version = None;
            }
        }
    }

    fn has_active_job_for(&self, resource_id: u32) -> bool {
        self.active_job_by_rid.contains_key(&resource_id)
            || self.pending_downloads.contains_key(&resource_id)
            || self.pending_install_after_detail.contains_key(&resource_id)
            || self.pending_dep_checks.contains_key(&resource_id)
    }

    fn block_if_game_running(&mut self) -> bool {
        if self.game_status.is_running {
            self.push_toast(
                NotificationKind::Warning,
                "Close SM64CoopDX before modifying installed mods.",
            );
            return true;
        }
        if let Some(pid) = game::is_game_running() {
            self.game_status.is_running = true;
            self.game_status.running_pid = Some(pid);
            self.push_toast(
                NotificationKind::Warning,
                "Close SM64CoopDX before modifying installed mods.",
            );
            return true;
        }
        false
    }

    fn is_resource_installed(&self, resource_id: u32) -> bool {
        self.installed_mods
            .iter()
            .any(|m| m.resource_id == Some(resource_id))
    }

    fn save_profiles_with_toast(&mut self) {
        if let Err(err) = storage::save_profiles(&self.profiles) {
            self.push_toast(
                NotificationKind::Error,
                format!("Failed to save profiles: {err}"),
            );
        }
    }

    fn ensure_profile_image_loaded(&mut self, ctx: &Context, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty()
            || self.profile_images.contains_key(trimmed)
            || self.profile_images_inflight.contains(trimmed)
            || self.profile_images_failed.contains(trimmed)
        {
            return;
        }
        let owned = trimmed.to_string();
        self.profile_images_inflight.insert(owned.clone());
        let tx = self.internal_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let path_for_io = owned.clone();
            let rgba = tokio::task::spawn_blocking(move || {
                match storage::load_profile_image_rgba(Path::new(&path_for_io)) {
                    Ok(img) => Some(img),
                    Err(err) => {
                        warn!("Failed to load profile cover image {path_for_io}: {err:#}");
                        None
                    }
                }
            })
            .await
            .unwrap_or(None);
            let _ = tx.send(InternalEvent::ProfileImageLoaded { path: owned, rgba });
            ctx.request_repaint();
        });
    }

    fn reload_profile_image(&mut self, ctx: &Context, path: &str) {
        let trimmed = path.trim();
        self.profile_images.remove(trimmed);
        self.profile_images_inflight.remove(trimmed);
        self.profile_images_failed.remove(trimmed);
        self.ensure_profile_image_loaded(ctx, trimmed);
    }

    fn cleanup_editor_draft_image(&mut self) {
        if let Some(ref editor) = self.profile_editor {
            if let Some(ref img) = editor.image_path {
                let is_temp_draft = Path::new(img)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("draft-"));
                if is_temp_draft {
                    self.profile_images.remove(img);
                    self.profile_images_failed.remove(img);
                    storage::delete_profile_image(img);
                }
            }
        }
    }

    fn save_settings_persist(&mut self) {
        if let Err(err) = storage::save_settings(&self.settings) {
            self.push_toast(
                NotificationKind::Error,
                format!("Failed to save settings: {err}"),
            );
        }
    }

    // -----------------------------------------------------------------------
    // Async Task Spawners
    // -----------------------------------------------------------------------

    fn spawn_fetch_catalogue(&mut self, ctx: &Context, for_library: bool) {
        let req_id = self.next_catalogue_req_id;
        self.next_catalogue_req_id += 1;
        self.catalogue_req_targets.insert(req_id, for_library);

        let query = if for_library {
            self.active_library_req_id = req_id;
            self.library_loading = true;
            self.library_error = None;
            self.library_query.clone()
        } else {
            self.active_catalogue_req_id = req_id;
            self.catalogue_loading = true;
            self.catalogue_error = None;
            self.query.clone()
        };

        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let result = client.fetch_listing(&query).await.map_err(|e| format!("{e:#}"));
            emit_event(&tx, &ctx, AppEvent::CatalogueLoaded { req_id, result });
        });
    }

    fn spawn_fetch_featured(&mut self, ctx: &Context) {
        self.featured_loading = true;
        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let result = client.fetch_featured().await.map_err(|e| format!("{e:#}"));
            emit_event(&tx, &ctx, AppEvent::FeaturedLoaded(result));
        });
    }

    fn spawn_fetch_detail(
        &mut self,
        ctx: &Context,
        resource_id: u32,
        slug_hint: Option<String>,
        url_hint: Option<String>,
        show_loading_in_modal: bool,
    ) {
        if show_loading_in_modal {
            self.mod_detail_loading = Some(resource_id);
            self.mod_detail_error = None;
        }
        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let result = client
                .fetch_detail(resource_id, slug_hint.as_deref(), url_hint.as_deref())
                .await
                .map_err(|e| format!("{e:#}"));
            emit_event(
                &tx,
                &ctx,
                AppEvent::ModDetailLoaded {
                    resource_id,
                    result,
                },
            );
        });
    }

    fn spawn_resolve_dependencies(
        &mut self,
        ctx: &Context,
        parent_id: u32,
        deps: Vec<ModDependency>,
    ) {
        let client = self.catalogue.clone();
        let installed = self.installed_mods.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let resolved = client.resolve_dependencies_metadata(deps, &installed).await;
            emit_event(
                &tx,
                &ctx,
                AppEvent::DependencyResolved {
                    parent_id,
                    dependencies: resolved,
                },
            );
        });
    }

    fn spawn_resolve_download_options(&mut self, ctx: &Context, meta: PendingDownloadMeta) {
        let resource_id = meta.resource_id;
        let title = meta.title.clone();
        let mod_url = meta.url.clone();
        let is_update = meta.is_update;
        self.pending_downloads.insert(resource_id, meta);

        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let result = client
                .resolve_download_options(&mod_url, Some(resource_id), &title)
                .await
                .map_err(|e| format!("{e:#}"));
            emit_event(
                &tx,
                &ctx,
                AppEvent::DownloadOptionsResolved {
                    resource_id,
                    title,
                    is_update,
                    result,
                },
            );
        });
    }

    fn spawn_fetch_thumb(&mut self, ctx: &Context, url: String) {
        let url = url.trim().to_string();
        if url.is_empty()
            || self.thumb_textures.contains_key(&url)
            || self.thumb_inflight.contains(&url)
            || self.thumb_failed.contains(&url)
        {
            return;
        }
        self.thumb_inflight.insert(url.clone());

        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match client.fetch_thumbnail(&url).await {
                Ok((width, height, rgba)) => {
                    emit_event(
                        &tx,
                        &ctx,
                        AppEvent::ThumbnailLoaded {
                            url,
                            width,
                            height,
                            rgba,
                        },
                    );
                }
                Err(err) => {
                    warn!("Thumbnail fetch failed for {url}: {err:#}");
                    emit_event(
                        &tx,
                        &ctx,
                        AppEvent::ThumbnailLoaded {
                            url,
                            width: 0,
                            height: 0,
                            rgba: Vec::new(),
                        },
                    );
                }
            }
        });
    }

    fn spawn_fetch_upstream_game_version(&mut self, ctx: &Context, manual: bool) {
        if self.checking_game_update {
            return;
        }
        self.checking_game_update = true;
        self.manual_game_update_check = manual;
        let client = self.catalogue.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let result = client
                .fetch_upstream_game_version()
                .await
                .map_err(|e| format!("{e:#}"));
            emit_event(&tx, &ctx, AppEvent::UpstreamGameVersion(result));
        });
    }

    fn spawn_verify_game_integrity(&mut self, ctx: &Context) {
        if self.verifying_integrity {
            return;
        }
        self.verifying_integrity = true;
        let settings = self.settings.clone();
        let status = self.game_status.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                game::verify_game_integrity(&settings, &status)
            })
            .await;
            match res {
                Ok(report) => {
                    emit_event(&tx, &ctx, AppEvent::GameIntegrityChecked(report));
                }
                Err(err) => {
                    emit_event(
                        &tx,
                        &ctx,
                        AppEvent::Toast {
                            kind: NotificationKind::Error,
                            message: format!("Integrity check failed: {err}"),
                        },
                    );
                }
            }
        });
    }

    fn spawn_check_updates(&mut self, ctx: &Context, manual: bool) {
        if self.checking_updates {
            return;
        }
        let tracked_count = self
            .installed_mods
            .iter()
            .filter(|m| m.resource_id.is_some() && !m.is_builtin)
            .count();
        if tracked_count == 0 {
            if manual {
                self.push_toast(
                    NotificationKind::Info,
                    "No catalogue-tracked mods installed to check.",
                );
            }
            self.updates.clear();
            self.update_errors.clear();
            self.settings.last_update_check_ts = Some(Utc::now().timestamp());
            self.settings_draft.last_update_check_ts = self.settings.last_update_check_ts;
            self.save_settings_persist();
            return;
        }

        self.checking_updates = true;
        self.update_errors.clear();
        let client = self.catalogue.clone();
        let installed = self.installed_mods.clone();
        let skipped = self.settings.skipped_updates.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let (updates, errors) = client.check_for_updates(&installed, &skipped).await;
            emit_event(
                &tx,
                &ctx,
                AppEvent::UpdatesChecked {
                    updates,
                    checked_at: Utc::now().timestamp(),
                    errors,
                },
            );
        });
    }

    fn spawn_game_rescan(&mut self, ctx: &Context, also_scan_mods: bool) {
        if self
            .game_poll_inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let settings = self.settings.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        let inflight = Arc::clone(&self.game_poll_inflight);
        let prev_upstream = self.game_status.latest_upstream_version.clone();

        self.runtime.spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                let mut status = game::inspect_game(&settings);
                status.latest_upstream_version = prev_upstream;
                if let (Some(det), Some(up)) = (
                    status.detected_version.as_deref(),
                    status.latest_upstream_version.as_deref(),
                ) {
                    status.is_latest_version = Some(!versions_differ(Some(det), Some(up)));
                }
                let mods = if also_scan_mods {
                    let manifest = storage::load_manifest();
                    Some(game::scan_local_mods(&status, &manifest))
                } else {
                    None
                };
                (status, mods)
            })
            .await;

            inflight.store(false, Ordering::Release);
            if let Ok((status, mods)) = result {
                emit_event(&tx, &ctx, AppEvent::GameStatusUpdated(status));
                if let Some(scanned) = mods {
                    emit_event(&tx, &ctx, AppEvent::LocalModsScanned(scanned));
                }
            }
        });
    }

    fn spawn_compute_cache_size(&mut self, ctx: &Context) {
        let thumbs_dir = storage::cache_dir();
        let temp_dir = storage::temp_dir();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let size = tokio::task::spawn_blocking(move || {
                storage::dir_size_bytes(&thumbs_dir)
                    .saturating_add(storage::dir_size_bytes(&temp_dir))
            })
            .await
            .unwrap_or(0);
            emit_event(&tx, &ctx, AppEvent::CacheSizeComputed(size));
        });
    }

    fn spawn_clear_cache(&mut self, ctx: &Context) {
        let thumbs_dir = storage::cache_dir();
        let temp_dir = storage::temp_dir();
        let clear_temp = !self.jobs.iter().any(|j| !j.state.is_terminal());
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let mut freed = storage::clear_cache_dir(&thumbs_dir)?;
                if clear_temp {
                    freed = freed.saturating_add(storage::clear_cache_dir(&temp_dir)?);
                }
                Ok::<(u64, bool), anyhow::Error>((freed, clear_temp))
            })
            .await;
            match res {
                Ok(Ok((freed_bytes, cleared_temp))) => {
                    emit_event(&tx, &ctx, AppEvent::CacheCleared { freed_bytes });
                    if !cleared_temp {
                        emit_event(
                            &tx,
                            &ctx,
                            AppEvent::Toast {
                                kind: NotificationKind::Info,
                                message: "Kept temp files for active download(s).".to_string(),
                            },
                        );
                    }
                }
                Ok(Err(err)) => {
                    emit_event(
                        &tx,
                        &ctx,
                        AppEvent::Toast {
                            kind: NotificationKind::Error,
                            message: format!("Failed to clear cache: {err}"),
                        },
                    );
                }
                Err(err) => {
                    emit_event(
                        &tx,
                        &ctx,
                        AppEvent::Toast {
                            kind: NotificationKind::Error,
                            message: format!("Cache cleanup task failed: {err}"),
                        },
                    );
                }
            }
        });
    }

    fn spawn_remove_mod(&mut self, ctx: &Context, mod_info: InstalledMod) {
        let local_key = mod_info.local_key.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || InstallerEngine::remove_mod(&mod_info))
                .await
                .map_err(|e| format!("Removal task failed: {e}"))
                .and_then(|r| r.map_err(|e| format!("{e:#}")));
            emit_event(&tx, &ctx, AppEvent::ModRemoved { local_key, result: res });
        });
    }

    // -----------------------------------------------------------------------
    // Smart Install & Dependency Flow
    // -----------------------------------------------------------------------

    fn start_install_from_summary(&mut self, ctx: &Context, summary: ModSummary) {
        if self.has_active_job_for(summary.id) {
            self.push_toast(
                NotificationKind::Info,
                format!("{} is already queued or downloading.", strip_sm64_color_codes(&summary.title)),
            );
            return;
        }
        if self.is_resource_installed(summary.id) {
            self.push_toast(
                NotificationKind::Info,
                format!("{} is already installed. Use Reinstall in its menu to replace.", strip_sm64_color_codes(&summary.title)),
            );
            return;
        }
        if let Some(detail) = self.mod_detail_cache.get(&summary.id).cloned() {
            self.begin_install_from_detail(ctx, detail, false, None);
        } else {
            self.pending_install_after_detail
                .insert(summary.id, (false, None));
            self.push_toast(
                NotificationKind::Info,
                format!("Checking {}…", strip_sm64_color_codes(&summary.title)),
            );
            self.spawn_fetch_detail(
                ctx,
                summary.id,
                Some(summary.slug),
                Some(summary.url),
                false,
            );
        }
    }

    fn begin_install_from_detail(
        &mut self,
        ctx: &Context,
        detail: ModDetail,
        is_update: bool,
        existing_local_key: Option<String>,
    ) {
        let rid = detail.summary.id;
        if self.has_active_job_for(rid) {
            self.push_toast(
                NotificationKind::Info,
                format!(
                    "{} is already queued or downloading.",
                    strip_sm64_color_codes(&detail.summary.title)
                ),
            );
            return;
        }
        if !is_update && existing_local_key.is_none() && self.is_resource_installed(rid) {
            self.push_toast(
                NotificationKind::Info,
                format!(
                    "{} is already installed. Use Reinstall in its menu to replace.",
                    strip_sm64_color_codes(&detail.summary.title)
                ),
            );
            return;
        }

        self.mod_detail_cache.insert(rid, detail.clone());

        if !is_update && existing_local_key.is_none() && !detail.dependencies.is_empty() {
            let deps = detail.dependencies.clone();
            self.pending_dep_checks.insert(
                rid,
                PendingDepCheck {
                    detail,
                    is_update,
                    existing_local_key,
                    open_prompt_on_missing: true,
                },
            );
            self.spawn_resolve_dependencies(ctx, rid, deps);
            return;
        }

        let meta = PendingDownloadMeta {
            resource_id: rid,
            title: strip_sm64_color_codes(&detail.summary.title),
            url: detail.summary.url,
            icon_url: detail.summary.icon_url,
            version: detail.summary.version,
            category_id: detail.summary.category_id,
            is_update,
            is_dependency: false,
            parent_job_id: None,
            existing_local_key,
            preferred_filename: None,
        };
        self.spawn_resolve_download_options(ctx, meta);
    }

    fn handle_confirm_install_dependencies(
        &mut self,
        ctx: &Context,
        parent: ModDetail,
        parent_option: Option<DownloadOption>,
        install_missing: bool,
    ) {
        self.modal = ModalState::None;

        let mut queued_dep_count = 0usize;
        if install_missing {
            let mut seen_ids = HashSet::new();
            for dep in &parent.dependencies {
                if !matches!(
                    dep.status,
                    DependencyStatus::Missing
                        | DependencyStatus::VersionMismatch
                        | DependencyStatus::ExternalOnly
                ) {
                    continue;
                }
                if !seen_ids.insert(dep.resource_id) {
                    continue;
                }
                if dep.status == DependencyStatus::ExternalOnly {
                    let msg = format!(
                        "Dependency '{}' requires manual external download.",
                        dep.name
                    );
                    self.push_toast(NotificationKind::Warning, msg.clone());
                    self.push_notification(AppNotification {
                        id: 0,
                        kind: NotificationKind::Warning,
                        title: format!("External dependency: {}", dep.name),
                        body: format!(
                            "Open {} in your browser to download it manually.",
                            dep.url
                        ),
                        created_at: Utc::now().timestamp(),
                        read: false,
                        action_resource_id: Some(dep.resource_id),
                        action_folder: None,
                    });
                    continue;
                }
                if self.is_resource_installed(dep.resource_id)
                    && dep.status != DependencyStatus::VersionMismatch
                {
                    continue;
                }
                if self.has_active_job_for(dep.resource_id) {
                    continue;
                }

                queued_dep_count += 1;
                let existing_key = self
                    .installed_mods
                    .iter()
                    .find(|m| m.resource_id == Some(dep.resource_id))
                    .map(|m| m.local_key.clone());

                let cached = self.mod_detail_cache.get(&dep.resource_id);
                let dep_meta = PendingDownloadMeta {
                    resource_id: dep.resource_id,
                    title: strip_sm64_color_codes(&dep.name),
                    url: cached
                        .map(|d| d.summary.url.clone())
                        .unwrap_or_else(|| dep.url.clone()),
                    icon_url: cached.and_then(|d| d.summary.icon_url.clone()),
                    version: dep
                        .latest_version
                        .clone()
                        .or_else(|| cached.and_then(|d| d.summary.version.clone())),
                    category_id: cached.and_then(|d| d.summary.category_id),
                    is_update: dep.status == DependencyStatus::VersionMismatch,
                    is_dependency: true,
                    parent_job_id: None,
                    existing_local_key: existing_key,
                    preferred_filename: None,
                };
                self.spawn_resolve_download_options(ctx, dep_meta);
            }
        }

        if queued_dep_count > 0 {
            self.push_toast(
                NotificationKind::Info,
                format!("Queued {queued_dep_count} dependency download(s) + {}.", strip_sm64_color_codes(&parent.summary.title)),
            );
        }

        if let Some(opt) = parent_option {
            self.enqueue_download(
                Some(parent.summary.id),
                strip_sm64_color_codes(&parent.summary.title),
                parent.summary.version,
                parent.summary.icon_url,
                Some(parent.summary.url),
                parent.summary.category_id,
                false,
                false,
                None,
                None,
                opt,
            );
        } else {
            let parent_meta = PendingDownloadMeta {
                resource_id: parent.summary.id,
                title: strip_sm64_color_codes(&parent.summary.title),
                url: parent.summary.url,
                icon_url: parent.summary.icon_url,
                version: parent.summary.version,
                category_id: parent.summary.category_id,
                is_update: false,
                is_dependency: false,
                parent_job_id: None,
                existing_local_key: None,
                preferred_filename: None,
            };
            self.spawn_resolve_download_options(ctx, parent_meta);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_download(
        &mut self,
        resource_id: Option<u32>,
        title: String,
        version: Option<String>,
        icon_url: Option<String>,
        catalogue_url: Option<String>,
        category_id: Option<u32>,
        is_update: bool,
        is_dependency: bool,
        parent_job_id: Option<u64>,
        existing_local_key: Option<String>,
        option: DownloadOption,
    ) -> u64 {
        let job_id = self.alloc_job_id();
        if let Some(rid) = resource_id {
            self.job_id_by_resource.insert(rid, job_id);
        }
        let req = InstallRequest {
            job_id,
            resource_id,
            title,
            version,
            icon_url,
            catalogue_url,
            selected_option: option,
            is_update,
            is_dependency,
            parent_job_id,
            category_id,
            game_status: self.game_status.clone(),
            existing_local_key,
            target_dir_override: None,
        };
        self.installer.enqueue(req);
        job_id
    }

    fn push_file_picker_or_show(&mut self, entry: FilePickerEntry) {
        if matches!(self.modal, ModalState::FilePicker { .. }) {
            self.file_picker_queue.push_back(entry);
        } else {
            self.active_file_picker_meta = Some((entry.is_dependency, entry.parent_job_id));
            self.modal = ModalState::FilePicker {
                resource_id: entry.resource_id,
                title: entry.title,
                url: entry.url,
                icon_url: entry.icon_url,
                version: entry.version,
                category_id: entry.category_id,
                is_update: entry.is_update,
                existing_local_key: entry.existing_local_key,
                options: entry.options,
            };
        }
    }

    fn advance_file_picker_queue(&mut self) {
        if !matches!(self.modal, ModalState::None) {
            return;
        }
        if let Some(next) = self.file_picker_queue.pop_front() {
            self.active_file_picker_meta = Some((next.is_dependency, next.parent_job_id));
            self.modal = ModalState::FilePicker {
                resource_id: next.resource_id,
                title: next.title,
                url: next.url,
                icon_url: next.icon_url,
                version: next.version,
                category_id: next.category_id,
                is_update: next.is_update,
                existing_local_key: next.existing_local_key,
                options: next.options,
            };
        } else {
            self.active_file_picker_meta = None;
        }
    }

    fn upsert_job(&mut self, job: DownloadJob) {
        if let Some(existing) = self.jobs.iter_mut().find(|j| j.job_id == job.job_id) {
            *existing = job;
        } else {
            self.jobs.push(job);
        }

        // Trim oldest terminal jobs beyond MAX_FINISHED_JOBS while preserving all non-terminal jobs.
        let terminal_count = self.jobs.iter().filter(|j| j.state.is_terminal()).count();
        if terminal_count > MAX_FINISHED_JOBS {
            let mut to_remove = terminal_count - MAX_FINISHED_JOBS;
            self.jobs.retain(|j| {
                if to_remove > 0 && j.state.is_terminal() {
                    to_remove -= 1;
                    false
                } else {
                    true
                }
            });
        }
        self.rebuild_jobs_index();
    }

    // -----------------------------------------------------------------------
    // Event Pump (drains all AppEvent variants without blocking)
    // -----------------------------------------------------------------------

    fn drain_events(&mut self, ctx: &Context) {
        while let Ok(ievt) = self.internal_rx.try_recv() {
            match ievt {
                InternalEvent::GameIconLoaded(icon) => {
                    self.textures.set_game_icon(ctx, icon);
                }
                InternalEvent::ProfileImageLoaded { path, rgba } => {
                    self.profile_images_inflight.remove(&path);
                    match rgba {
                        Some((w, h, bytes))
                            if w > 0
                                && h > 0
                                && bytes.len()
                                    == (w as usize).saturating_mul(h as usize).saturating_mul(4) =>
                        {
                            let img = ColorImage::from_rgba_unmultiplied(
                                [w as usize, h as usize],
                                &bytes,
                            );
                            let tex = ctx.load_texture(
                                format!("profile_cover:{path}"),
                                img,
                                TextureOptions::LINEAR,
                            );
                            self.profile_images.insert(path, tex);
                        }
                        _ => {
                            self.profile_images_failed.insert(path);
                        }
                    }
                }
            }
        }

        while let Ok(evt) = self.event_rx.try_recv() {
            match evt {
                AppEvent::CatalogueLoaded { req_id, result } => {
                    let Some(for_library) = self.catalogue_req_targets.remove(&req_id) else {
                        continue;
                    };
                    if for_library {
                        if req_id != self.active_library_req_id {
                            continue;
                        }
                        self.library_loading = false;
                        match result {
                            Ok(page) => {
                                self.library_error = None;
                                if self.catalogue_page.is_none()
                                    && self.query == self.library_query
                                {
                                    self.catalogue_page = Some(page.clone());
                                }
                                self.library_page = Some(page);
                            }
                            Err(err) => {
                                warn!("Library catalogue load error: {err}");
                                self.library_error = Some(err);
                            }
                        }
                    } else {
                        if req_id != self.active_catalogue_req_id {
                            continue;
                        }
                        self.catalogue_loading = false;
                        match result {
                            Ok(page) => {
                                self.catalogue_error = None;
                                self.catalogue_page = Some(page);
                            }
                            Err(err) => {
                                warn!("Catalogue load error: {err}");
                                self.catalogue_error = Some(err);
                            }
                        }
                    }
                }
                AppEvent::FeaturedLoaded(result) => {
                    self.featured_loading = false;
                    match result {
                        Ok(items) => {
                            self.featured_mods = items;
                            if self.featured_index >= self.featured_mods.len() {
                                self.featured_index = 0;
                            }
                            ctx.data_mut(|d| {
                                d.insert_temp(egui::Id::new("featured_last_advance"), self.now_sec);
                            });
                        }
                        Err(err) => {
                            warn!("Featured mods load error: {err}");
                        }
                    }
                }
                AppEvent::ModDetailLoaded {
                    resource_id,
                    result,
                } => {
                    let is_modal_target = self.mod_detail_loading == Some(resource_id);
                    if is_modal_target {
                        self.mod_detail_loading = None;
                    }
                    let install_intent = self.pending_install_after_detail.remove(&resource_id);

                    match result {
                        Ok(detail) => {
                            if is_modal_target {
                                self.mod_detail_error = None;
                            }
                            let deps_to_resolve = if !detail.dependencies.is_empty()
                                && !self.resolved_deps_cache.contains(&resource_id)
                            {
                                Some(detail.dependencies.clone())
                            } else {
                                None
                            };
                            self.mod_detail_cache.insert(resource_id, detail.clone());

                            if let Some((is_update, existing_key)) = install_intent {
                                self.begin_install_from_detail(
                                    ctx,
                                    detail,
                                    is_update,
                                    existing_key,
                                );
                            } else if let Some(deps) = deps_to_resolve {
                                self.spawn_resolve_dependencies(ctx, resource_id, deps);
                            }
                        }
                        Err(err) => {
                            warn!("Detail fetch failed for mod #{resource_id}: {err}");
                            if is_modal_target {
                                self.mod_detail_error = Some(err.clone());
                            }
                            if install_intent.is_some() {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Failed to load mod details: {err}"),
                                );
                            }
                        }
                    }
                }
                AppEvent::DownloadOptionsResolved {
                    resource_id,
                    title,
                    is_update: _,
                    result,
                } => {
                    let Some(meta) = self.pending_downloads.remove(&resource_id) else {
                        continue;
                    };
                    match result {
                        Ok(options) if options.is_empty() => {
                            let msg = format!("No downloadable files found for {title}.");
                            self.push_toast(NotificationKind::Error, msg.clone());
                            self.push_notification(AppNotification {
                                id: 0,
                                kind: NotificationKind::Error,
                                title: format!("Download unavailable: {title}"),
                                body: format!("Visit {} to download manually.", meta.url),
                                created_at: Utc::now().timestamp(),
                                read: false,
                                action_resource_id: Some(resource_id),
                                action_folder: None,
                            });
                        }
                        Ok(mut options) if options.len() == 1 => {
                            let opt = options.remove(0);
                            self.enqueue_download(
                                Some(resource_id),
                                meta.title,
                                meta.version,
                                meta.icon_url,
                                Some(meta.url),
                                meta.category_id,
                                meta.is_update,
                                meta.is_dependency,
                                meta.parent_job_id,
                                meta.existing_local_key,
                                opt,
                            );
                        }
                        Ok(options) => {
                            if let Some(pref) = meta.preferred_filename.as_deref() {
                                if let Some(matched) = options
                                    .iter()
                                    .find(|o| o.filename.eq_ignore_ascii_case(pref))
                                    .cloned()
                                {
                                    self.enqueue_download(
                                        Some(resource_id),
                                        meta.title,
                                        meta.version,
                                        meta.icon_url,
                                        Some(meta.url),
                                        meta.category_id,
                                        meta.is_update,
                                        meta.is_dependency,
                                        meta.parent_job_id,
                                        meta.existing_local_key,
                                        matched,
                                    );
                                    continue;
                                }
                            }
                            self.push_file_picker_or_show(FilePickerEntry {
                                resource_id,
                                title: meta.title,
                                url: meta.url,
                                icon_url: meta.icon_url,
                                version: meta.version,
                                category_id: meta.category_id,
                                is_update: meta.is_update,
                                is_dependency: meta.is_dependency,
                                parent_job_id: meta.parent_job_id,
                                existing_local_key: meta.existing_local_key,
                                options,
                            });
                        }
                        Err(err) => {
                            warn!("Download resolve failed for {title}: {err}");
                            self.push_toast(
                                NotificationKind::Error,
                                format!("Cannot download {title}: {err}"),
                            );
                            self.push_notification(AppNotification {
                                id: 0,
                                kind: NotificationKind::Warning,
                                title: format!("Manual download needed: {title}"),
                                body: err,
                                created_at: Utc::now().timestamp(),
                                read: false,
                                action_resource_id: Some(resource_id),
                                action_folder: None,
                            });
                        }
                    }
                }
                AppEvent::DependencyResolved {
                    parent_id,
                    dependencies,
                } => {
                    self.resolved_deps_cache.insert(parent_id);
                    if let Some(cached) = self.mod_detail_cache.get_mut(&parent_id) {
                        cached.dependencies = dependencies.clone();
                    }

                    if let ModalState::DependencyPrompt(ref mut prompt) = self.modal {
                        if prompt.parent_mod.summary.id == parent_id {
                            prompt.dependencies = dependencies.clone();
                            prompt.resolving = false;
                        }
                    }

                    if let Some(check) = self.pending_dep_checks.remove(&parent_id) {
                        let mut parent = check.detail;
                        parent.dependencies = dependencies.clone();
                        let needs_prompt = check.open_prompt_on_missing
                            && dependencies.iter().any(|d| {
                                matches!(
                                    d.status,
                                    DependencyStatus::Missing
                                        | DependencyStatus::VersionMismatch
                                        | DependencyStatus::ExternalOnly
                                )
                            });

                        if needs_prompt {
                            self.modal = ModalState::DependencyPrompt(PendingDependencyPrompt {
                                parent_mod: parent,
                                parent_option: None,
                                dependencies,
                                resolving: false,
                            });
                        } else {
                            let meta = PendingDownloadMeta {
                                resource_id: parent.summary.id,
                                title: strip_sm64_color_codes(&parent.summary.title),
                                url: parent.summary.url,
                                icon_url: parent.summary.icon_url,
                                version: parent.summary.version,
                                category_id: parent.summary.category_id,
                                is_update: check.is_update,
                                is_dependency: false,
                                parent_job_id: None,
                                existing_local_key: check.existing_local_key,
                                preferred_filename: None,
                            };
                            self.spawn_resolve_download_options(ctx, meta);
                        }
                    }
                }
                AppEvent::ThumbnailLoaded {
                    url,
                    width,
                    height,
                    rgba,
                } => {
                    self.thumb_inflight.remove(&url);
                    if width == 0 || height == 0 || rgba.is_empty() {
                        self.thumb_failed.insert(url);
                        continue;
                    }
                    let expected = (width as usize)
                        .saturating_mul(height as usize)
                        .saturating_mul(4);
                    if rgba.len() != expected {
                        self.thumb_failed.insert(url);
                        continue;
                    }
                    self.pending_thumb_uploads
                        .push_back((url, width, height, rgba));
                }
                AppEvent::DownloadProgress(job) => {
                    self.upsert_job(job);
                }
                AppEvent::ModInstalled {
                    job_id,
                    mod_info,
                    is_update: _,
                } => {
                    info!(job_id, mod_name = %mod_info.display_name, "Refreshing local mods after install");
                    if let Some(rid) = mod_info.resource_id {
                        self.job_id_by_resource.remove(&rid);
                        self.updates.retain(|u| u.resource_id != rid);
                        self.rebuild_updates_index();
                        let removed_skip = self.settings.skipped_updates.remove(&rid).is_some();
                        self.settings_draft.skipped_updates.remove(&rid);
                        if removed_skip {
                            self.save_settings_persist();
                        }
                    }
                    if let Some(icon_url) = mod_info.icon_url.clone() {
                        self.spawn_fetch_thumb(ctx, icon_url);
                    }
                    // Clear resolved deps cache so newly installed libraries flip green immediately.
                    self.resolved_deps_cache.clear();
                    self.spawn_game_rescan(ctx, true);
                }
                AppEvent::ModRemoved { local_key, result } => match result {
                    Ok(()) => {
                        self.updates.retain(|u| u.local_key != local_key);
                        self.rebuild_updates_index();
                        self.resolved_deps_cache.clear();
                        self.spawn_game_rescan(ctx, true);
                        self.push_toast(NotificationKind::Success, "Mod removed.");
                    }
                    Err(err) => {
                        error!("Failed to remove mod {local_key}: {err}");
                        self.push_toast(
                            NotificationKind::Error,
                            format!("Failed to remove mod: {err}"),
                        );
                    }
                },
                AppEvent::UpdatesChecked {
                    updates,
                    checked_at,
                    errors,
                } => {
                    self.checking_updates = false;
                    self.updates = updates;
                    self.update_errors = errors;
                    self.settings.last_update_check_ts = Some(checked_at);
                    self.settings_draft.last_update_check_ts = Some(checked_at);
                    self.save_settings_persist();
                    self.sync_update_flags_on_installed();

                    let active_count = self.updates.iter().filter(|u| !u.skipped).count();
                    if active_count > 0 {
                        self.push_notification(AppNotification {
                            id: 0,
                            kind: NotificationKind::Info,
                            title: format!("{active_count} mod update(s) available"),
                            body: "Open the Updates tab to review and install the latest versions."
                                .to_string(),
                            created_at: checked_at,
                            read: false,
                            action_resource_id: None,
                            action_folder: None,
                        });
                    }
                }
                AppEvent::GameStatusUpdated(status) => {
                    self.game_status = status;
                }
                AppEvent::LocalModsScanned(mods) => {
                    self.installed_mods = mods;
                    self.sync_update_flags_on_installed();
                    self.rebuild_installed_index();
                }
                AppEvent::UpstreamGameVersion(result) => {
                    self.checking_game_update = false;
                    let manual = std::mem::take(&mut self.manual_game_update_check);
                    match result {
                        Ok(latest) => {
                            self.game_status.latest_upstream_version = Some(latest.clone());
                            if let Some(detected) = self.game_status.detected_version.as_deref() {
                                let is_latest = !versions_differ(Some(detected), Some(&latest));
                                self.game_status.is_latest_version = Some(is_latest);
                                if manual {
                                    if is_latest {
                                        self.push_toast(
                                            NotificationKind::Success,
                                            format!("SM64CoopDX is up to date ({latest})."),
                                        );
                                    } else {
                                        self.push_toast(
                                            NotificationKind::Warning,
                                            format!("Update available: {detected} → {latest}"),
                                        );
                                    }
                                }
                            } else {
                                self.game_status.is_latest_version = None;
                                if manual {
                                    self.push_toast(
                                        NotificationKind::Info,
                                        format!("Latest upstream release: {latest}"),
                                    );
                                }
                            }
                            self.sync_poll_settings();
                        }
                        Err(err) => {
                            warn!("Upstream SM64CoopDX version check failed: {err}");
                            if manual {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Failed to check SM64CoopDX version: {err}"),
                                );
                            }
                        }
                    }
                }
                AppEvent::GameIntegrityChecked(report) => {
                    self.verifying_integrity = false;
                    let (kind, msg) = if report.all_ok {
                        (
                            NotificationKind::Success,
                            format!(
                                "Integrity check passed ({}/{} checks OK).",
                                report.passed_count, report.total_count
                            ),
                        )
                    } else {
                        (
                            NotificationKind::Warning,
                            format!(
                                "Integrity check: {}/{} checks passed.",
                                report.passed_count, report.total_count
                            ),
                        )
                    };
                    self.push_toast(kind, msg);
                    self.integrity_report = Some(report);
                }
                AppEvent::Toast { kind, message } => {
                    self.push_toast(kind, message);
                }
                AppEvent::Notification(note) => {
                    self.push_notification(note);
                }
                AppEvent::CacheCleared { freed_bytes } => {
                    self.thumb_textures.clear();
                    self.thumb_lru_order.clear();
                    self.thumb_inflight.clear();
                    self.thumb_failed.clear();
                    self.pending_thumb_uploads.clear();
                    self.spawn_compute_cache_size(ctx);
                    self.push_toast(
                        NotificationKind::Success,
                        format!("Cleared {} of cache.", crate::models::format_bytes(freed_bytes)),
                    );
                }
                AppEvent::CacheSizeComputed(size) => {
                    self.cache_size_bytes = size;
                }
            }
        }

        // Upload at most MAX_THUMB_UPLOADS_PER_FRAME textures per frame to prevent OpenGL hitches.
        let mut uploaded = 0usize;
        while uploaded < MAX_THUMB_UPLOADS_PER_FRAME {
            let Some((url, width, height, rgba)) = self.pending_thumb_uploads.pop_front() else {
                break;
            };
            let img =
                ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
            let handle = ctx.load_texture(format!("thumb:{url}"), img, TextureOptions::LINEAR);
            if self.thumb_textures.contains_key(&url) {
                self.thumb_lru_order.retain(|u| u != &url);
            }
            self.thumb_textures.insert(url.clone(), handle);
            self.thumb_lru_order.push_back(url);
            while self.thumb_lru_order.len() > MAX_THUMB_TEXTURES {
                if let Some(evicted) = self.thumb_lru_order.pop_front() {
                    self.thumb_textures.remove(&evicted);
                }
            }
            uploaded += 1;
        }
        if !self.pending_thumb_uploads.is_empty() {
            ctx.request_repaint();
        }
    }

    // -----------------------------------------------------------------------
    // Action Dispatcher (wires EVERY UiAction variant)
    // -----------------------------------------------------------------------

    fn handle_actions(&mut self, ctx: &Context, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::Navigate(nav) => {
                    self.active_nav = nav;
                    self.active_popover = ActivePopover::None;
                    if nav == NavSection::Discover
                        && self.catalogue_page.is_none()
                        && !self.catalogue_loading
                    {
                        self.spawn_fetch_catalogue(ctx, false);
                    } else if nav == NavSection::Installed {
                        self.spawn_game_rescan(ctx, true);
                    } else if nav == NavSection::Settings {
                        self.spawn_compute_cache_size(ctx);
                    }
                }
                UiAction::SetViewMode(mode) => {
                    self.view_mode = mode;
                }
                UiAction::SelectCategory(cat) => {
                    let for_lib = self.active_nav == NavSection::Library;
                    if for_lib {
                        self.library_query.category_id = cat;
                        self.library_query.page = 1;
                    } else {
                        self.query.category_id = cat;
                        self.query.page = 1;
                    }
                    self.spawn_fetch_catalogue(ctx, for_lib);
                }
                UiAction::SelectSort(sort) => {
                    let for_lib = self.active_nav == NavSection::Library;
                    if for_lib {
                        self.library_query.sort = sort;
                        self.library_query.page = 1;
                    } else {
                        self.query.sort = sort;
                        self.query.page = 1;
                    }
                    self.spawn_fetch_catalogue(ctx, for_lib);
                }
                UiAction::ToggleFeaturedOnly => {
                    self.query.featured_only = !self.query.featured_only;
                    self.query.page = 1;
                    self.spawn_fetch_catalogue(ctx, false);
                }
                UiAction::SubmitSearch(raw) => {
                    let trimmed = raw.trim().to_string();
                    self.search_text = trimmed.clone();
                    self.query.keywords = trimmed;
                    self.query.page = 1;
                    if !self.query.keywords.is_empty() && self.active_nav != NavSection::Discover {
                        self.active_nav = NavSection::Discover;
                    }
                    self.spawn_fetch_catalogue(ctx, false);
                }
                UiAction::ClearSearch => {
                    self.search_text.clear();
                    self.query.keywords.clear();
                    self.query.page = 1;
                    self.spawn_fetch_catalogue(ctx, false);
                }
                UiAction::GoToPage(page) => {
                    let for_lib = self.active_nav == NavSection::Library;
                    if for_lib {
                        self.library_query.page = page.max(1);
                    } else {
                        self.query.page = page.max(1);
                    }
                    self.spawn_fetch_catalogue(ctx, for_lib);
                }
                UiAction::RefreshCatalogue => {
                    self.thumb_failed.clear();
                    let for_lib = self.active_nav == NavSection::Library;
                    self.spawn_fetch_catalogue(ctx, for_lib);
                    if for_lib {
                        self.spawn_fetch_featured(ctx);
                    }
                }
                UiAction::OpenModDetail(resource_id) => {
                    self.active_popover = ActivePopover::None;
                    self.modal = ModalState::ModDetail {
                        resource_id,
                        gallery_index: 0,
                        tab: ui::DetailTab::Overview,
                    };
                    if let Some(cached) = self.mod_detail_cache.get(&resource_id).cloned() {
                        self.mod_detail_loading = None;
                        self.mod_detail_error = None;
                        if !cached.dependencies.is_empty()
                            && !self.resolved_deps_cache.contains(&resource_id)
                        {
                            self.spawn_resolve_dependencies(
                                ctx,
                                resource_id,
                                cached.dependencies,
                            );
                        }
                    } else {
                        let summary_hint = self
                            .library_page
                            .as_ref()
                            .and_then(|p| p.items.iter().find(|s| s.id == resource_id))
                            .or_else(|| {
                                self.catalogue_page
                                    .as_ref()
                                    .and_then(|p| p.items.iter().find(|s| s.id == resource_id))
                            })
                            .or_else(|| self.featured_mods.iter().find(|s| s.id == resource_id));
                        let slug_hint = summary_hint.map(|s| s.slug.clone());
                        let url_hint = summary_hint.map(|s| s.url.clone()).or_else(|| {
                            self.installed_mods
                                .iter()
                                .find(|m| m.resource_id == Some(resource_id))
                                .and_then(|m| m.catalogue_url.clone())
                        });
                        self.spawn_fetch_detail(ctx, resource_id, slug_hint, url_hint, true);
                    }
                }
                UiAction::RequestInstallMod(summary) => {
                    self.start_install_from_summary(ctx, summary);
                }
                UiAction::RequestInstallDetail(detail) => {
                    self.begin_install_from_detail(ctx, detail, false, None);
                }
                UiAction::RequestUpdateMod(upd) => {
                    if self.block_if_game_running() {
                        continue;
                    }
                    if self.has_active_job_for(upd.resource_id) {
                        self.push_toast(
                            NotificationKind::Info,
                            format!("{} is already updating.", upd.title),
                        );
                        continue;
                    }
                    let existing_mod = self
                        .installed_mods
                        .iter()
                        .find(|m| m.local_key == upd.local_key || m.resource_id == Some(upd.resource_id));
                    let meta = PendingDownloadMeta {
                        resource_id: upd.resource_id,
                        title: strip_sm64_color_codes(&upd.title),
                        url: upd.catalogue_url,
                        icon_url: upd.icon_url,
                        version: Some(upd.latest_version),
                        category_id: None,
                        is_update: true,
                        is_dependency: false,
                        parent_job_id: None,
                        existing_local_key: existing_mod
                            .map(|m| m.local_key.clone())
                            .or(Some(upd.local_key)),
                        preferred_filename: upd.selected_filename,
                    };
                    self.spawn_resolve_download_options(ctx, meta);
                }
                UiAction::UpdateAll => {
                    if self.block_if_game_running() {
                        continue;
                    }
                    let pending: Vec<UpdateCandidate> = self
                        .updates
                        .iter()
                        .filter(|u| !u.skipped)
                        .cloned()
                        .collect();
                    if pending.is_empty() {
                        self.push_toast(NotificationKind::Info, "No pending updates to install.");
                        continue;
                    }
                    let mut seen = HashSet::new();
                    let mut queued = 0usize;
                    for upd in pending {
                        if !seen.insert(upd.resource_id) || self.has_active_job_for(upd.resource_id) {
                            continue;
                        }
                        let existing_mod = self.installed_mods.iter().find(|m| {
                            m.local_key == upd.local_key || m.resource_id == Some(upd.resource_id)
                        });
                        let meta = PendingDownloadMeta {
                            resource_id: upd.resource_id,
                            title: strip_sm64_color_codes(&upd.title),
                            url: upd.catalogue_url,
                            icon_url: upd.icon_url,
                            version: Some(upd.latest_version),
                            category_id: None,
                            is_update: true,
                            is_dependency: false,
                            parent_job_id: None,
                            existing_local_key: existing_mod
                                .map(|m| m.local_key.clone())
                                .or(Some(upd.local_key)),
                            preferred_filename: upd.selected_filename,
                        };
                        self.spawn_resolve_download_options(ctx, meta);
                        queued += 1;
                    }
                    if queued > 0 {
                        self.push_toast(
                            NotificationKind::Info,
                            format!("Queued {queued} mod update(s)."),
                        );
                    }
                }
                UiAction::SkipUpdate {
                    resource_id,
                    version,
                } => {
                    self.settings
                        .skipped_updates
                        .insert(resource_id, version.clone());
                    self.settings_draft
                        .skipped_updates
                        .insert(resource_id, version.clone());
                    for u in &mut self.updates {
                        if u.resource_id == resource_id
                            && !versions_differ(Some(&u.latest_version), Some(&version))
                        {
                            u.skipped = true;
                        }
                    }
                    self.sync_update_flags_on_installed();
                    self.save_settings_persist();
                    self.push_toast(NotificationKind::Info, format!("Skipped update {version}."));
                }
                UiAction::UnskipUpdate(resource_id) => {
                    self.settings.skipped_updates.remove(&resource_id);
                    self.settings_draft.skipped_updates.remove(&resource_id);
                    for u in &mut self.updates {
                        if u.resource_id == resource_id {
                            u.skipped = false;
                        }
                    }
                    self.sync_update_flags_on_installed();
                    self.save_settings_persist();
                }
                UiAction::CheckForUpdates => {
                    self.spawn_check_updates(ctx, true);
                }
                UiAction::CheckGameUpdate => {
                    self.spawn_fetch_upstream_game_version(ctx, true);
                }
                UiAction::VerifyGameIntegrity => {
                    self.spawn_verify_game_integrity(ctx);
                }
                UiAction::RequestRemoveMod(mod_info) => {
                    if mod_info.is_builtin {
                        self.push_toast(
                            NotificationKind::Warning,
                            "Built-in game mods cannot be removed.",
                        );
                        continue;
                    }
                    self.modal = ModalState::ConfirmRemove(mod_info);
                }
                UiAction::ConfirmRemoveMod(local_key) => {
                    self.modal = ModalState::None;
                    if self.block_if_game_running() {
                        continue;
                    }
                    if let Some(mod_info) = self
                        .installed_mods
                        .iter()
                        .find(|m| m.local_key == local_key)
                        .cloned()
                    {
                        if mod_info.is_builtin {
                            self.push_toast(
                                NotificationKind::Warning,
                                "Built-in game mods cannot be removed.",
                            );
                        } else {
                            self.spawn_remove_mod(ctx, mod_info);
                        }
                    }
                }
                UiAction::ReinstallMod(installed) => {
                    if self.block_if_game_running() {
                        continue;
                    }
                    let Some(rid) = installed.resource_id else {
                        self.push_toast(
                            NotificationKind::Warning,
                            "Only catalogue-installed mods can be reinstalled automatically.",
                        );
                        continue;
                    };
                    if self.has_active_job_for(rid) {
                        self.push_toast(
                            NotificationKind::Info,
                            format!("{} is already queued.", installed.display_name),
                        );
                        continue;
                    }
                    let url = installed
                        .catalogue_url
                        .clone()
                        .unwrap_or_else(|| format!("{CATALOGUE_BASE_URL}/mods/{rid}/"));
                    let meta = PendingDownloadMeta {
                        resource_id: rid,
                        title: installed.display_name,
                        url,
                        icon_url: installed.icon_url,
                        version: installed.installed_version.or(installed.version),
                        category_id: None,
                        is_update: false,
                        is_dependency: false,
                        parent_job_id: None,
                        existing_local_key: Some(installed.local_key),
                        preferred_filename: installed.selected_filename,
                    };
                    self.spawn_resolve_download_options(ctx, meta);
                }
                UiAction::ToggleModEnabled { local_key, enabled } => {
                    let Some(config_path) = self.game_status.config_path.clone() else {
                        self.push_toast(
                            NotificationKind::Warning,
                            "sm64config.txt was not found. Launch the game once to generate it.",
                        );
                        continue;
                    };
                    let Some(m) = self
                        .installed_mods
                        .iter()
                        .find(|m| m.local_key == local_key)
                        .cloned()
                    else {
                        continue;
                    };
                    match game::set_mod_enabled_in_config(
                        &config_path,
                        m.target_kind,
                        &m.enable_token,
                        enabled,
                    ) {
                        Ok(()) => {
                            self.refresh_local_mods_sync();
                            let verb = if enabled { "Enabled" } else { "Disabled" };
                            self.push_toast(
                                NotificationKind::Success,
                                format!("{verb} {}", m.display_name),
                            );
                        }
                        Err(err) => {
                            self.push_toast(NotificationKind::Error, format!("{err}"));
                        }
                    }
                }
                UiAction::LaunchGame(opts) => {
                    if !self.game_status.is_valid {
                        self.push_toast(
                            NotificationKind::Error,
                            "SM64CoopDX executable not found. Check Settings.",
                        );
                        continue;
                    }
                    match game::launch_game(&self.game_status, &opts) {
                        Ok(pid) => {
                            self.game_status.is_running = true;
                            self.game_status.running_pid = Some(pid);
                            self.push_toast(
                                NotificationKind::Success,
                                "Launched SM64CoopDX!",
                            );
                        }
                        Err(err) => {
                            self.push_toast(
                                NotificationKind::Error,
                                format!("Failed to launch game: {err}"),
                            );
                        }
                    }
                }
                UiAction::LaunchProfile(profile_id) => {
                    if !self.game_status.is_valid {
                        self.push_toast(
                            NotificationKind::Error,
                            "SM64CoopDX executable not found. Check Settings.",
                        );
                        continue;
                    }
                    if self.game_status.is_running || game::is_game_running().is_some() {
                        self.game_status.is_running = true;
                        self.push_toast(
                            NotificationKind::Warning,
                            "SM64CoopDX is already running.",
                        );
                        continue;
                    }
                    let Some(prof) = self
                        .profiles
                        .iter()
                        .find(|p| p.id == profile_id)
                        .cloned()
                    else {
                        self.push_toast(NotificationKind::Error, "Profile not found.");
                        continue;
                    };

                    // Warn if profile's DynOS packs differ from the active sm64config.txt.
                    if let Some(ref cfg_path) = self.game_status.config_path {
                        let active_dynos: HashSet<String> = game::read_config_info(cfg_path)
                            .enabled_dynos
                            .into_iter()
                            .map(|s| s.to_ascii_lowercase())
                            .collect();
                        let profile_dynos: HashSet<String> = prof
                            .enabled_dynos
                            .iter()
                            .map(|s| s.to_ascii_lowercase())
                            .collect();
                        if active_dynos != profile_dynos {
                            self.push_toast(
                                NotificationKind::Warning,
                                "Launched Lua mods directly; use Apply to switch DynOS packs in sm64config.txt.",
                            );
                        }
                    }

                    let opts = LaunchOptions {
                        console: false,
                        disable_mods: true,
                        skip_intro: false,
                        skip_update_check: true,
                        enable_mods: prof.enabled_tokens.clone(),
                        extra_args: Vec::new(),
                    };
                    match game::launch_game(&self.game_status, &opts) {
                        Ok(pid) => {
                            self.game_status.is_running = true;
                            self.game_status.running_pid = Some(pid);
                            let now_ts = Utc::now().timestamp();
                            if let Some(p) = self.profiles.iter_mut().find(|p| p.id == profile_id) {
                                p.last_played_at = Some(now_ts);
                            }
                            self.save_profiles_with_toast();
                            self.push_toast(
                                NotificationKind::Success,
                                format!("Launched profile \"{}\"!", prof.name),
                            );
                        }
                        Err(err) => {
                            self.push_toast(
                                NotificationKind::Error,
                                format!("Failed to launch profile: {err}"),
                            );
                        }
                    }
                }
                UiAction::ApplyProfile(profile_id) => {
                    self.apply_profile_internal(&profile_id);
                }
                UiAction::CreateProfile { name, description } => {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        self.push_toast(
                            NotificationKind::Warning,
                            "Profile name cannot be empty.",
                        );
                        continue;
                    }
                    let now_ts = Utc::now().timestamp();
                    let enabled_tokens: Vec<String> = self
                        .installed_mods
                        .iter()
                        .filter(|m| m.enabled && m.target_kind == InstallTargetKind::Mods)
                        .map(|m| m.enable_token.clone())
                        .collect();
                    let enabled_dynos: Vec<String> = self
                        .installed_mods
                        .iter()
                        .filter(|m| m.enabled && m.target_kind == InstallTargetKind::DynosPack)
                        .map(|m| m.enable_token.clone())
                        .collect();
                    let id = format!(
                        "prof-{}-{}",
                        Utc::now().timestamp_millis(),
                        self.profiles.len() + 1
                    );
                    self.profiles.push(ModProfile {
                        id: id.clone(),
                        name: trimmed.to_string(),
                        description: description.trim().to_string(),
                        enabled_tokens,
                        enabled_dynos,
                        created_at: now_ts,
                        updated_at: now_ts,
                        image_path: None,
                        last_played_at: None,
                    });
                    self.selected_profile_id = Some(id);
                    self.profile_name_draft.clear();
                    self.profile_desc_draft.clear();
                    self.save_profiles_with_toast();
                    self.push_toast(
                        NotificationKind::Success,
                        format!("Created profile \"{trimmed}\"."),
                    );
                }
                UiAction::DuplicateProfile(id) => {
                    let Some(src) = self.profiles.iter().find(|p| p.id == id).cloned() else {
                        continue;
                    };
                    let now_ts = Utc::now().timestamp();
                    let new_id = format!(
                        "prof-{}-{}",
                        Utc::now().timestamp_millis(),
                        self.profiles.len() + 1
                    );
                    let copy_name = format!("{} (Copy)", src.name);
                    let cloned_image = src.image_path.as_deref().and_then(|img| {
                        match storage::copy_profile_image(Path::new(img), &new_id) {
                            Ok(dest) => {
                                let s = dest.to_string_lossy().to_string();
                                self.ensure_profile_image_loaded(ctx, &s);
                                Some(s)
                            }
                            Err(err) => {
                                warn!("Failed to copy profile cover image: {err:#}");
                                None
                            }
                        }
                    });
                    self.profiles.push(ModProfile {
                        id: new_id.clone(),
                        name: copy_name.clone(),
                        description: src.description,
                        enabled_tokens: src.enabled_tokens,
                        enabled_dynos: src.enabled_dynos,
                        created_at: now_ts,
                        updated_at: now_ts,
                        image_path: cloned_image,
                        last_played_at: None,
                    });
                    self.selected_profile_id = Some(new_id);
                    self.save_profiles_with_toast();
                    self.push_toast(
                        NotificationKind::Success,
                        format!("Duplicated as \"{copy_name}\"."),
                    );
                }
                UiAction::RenameProfile { id, new_name } => {
                    let trimmed = new_name.trim();
                    if trimmed.is_empty() {
                        self.push_toast(
                            NotificationKind::Warning,
                            "Profile name cannot be empty.",
                        );
                        continue;
                    }
                    if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
                        p.name = trimmed.to_string();
                        p.updated_at = Utc::now().timestamp();
                    }
                    self.editing_profile_rename = None;
                    self.rename_profile_draft.clear();
                    self.save_profiles_with_toast();
                    self.push_toast(
                        NotificationKind::Success,
                        format!("Renamed profile to \"{trimmed}\"."),
                    );
                }
                UiAction::DeleteProfile(id) => {
                    if let Some(removed) = self.profiles.iter().find(|p| p.id == id) {
                        if let Some(ref img) = removed.image_path {
                            self.profile_images.remove(img);
                            self.profile_images_failed.remove(img);
                            storage::delete_profile_image(img);
                        }
                    }
                    self.profiles.retain(|p| p.id != id);
                    if let Some(ref editor) = self.profile_editor {
                        if matches!(&editor.mode, ProfileEditorMode::Edit(ed_id) if ed_id == &id) {
                            self.profile_editor = None;
                        }
                    }
                    if self.selected_profile_id.as_deref() == Some(id.as_str()) {
                        self.selected_profile_id = self.profiles.first().map(|p| p.id.clone());
                    }
                    if self.settings.active_profile_id.as_deref() == Some(id.as_str()) {
                        self.settings.active_profile_id = None;
                        self.settings_draft.active_profile_id = None;
                        self.save_settings_persist();
                    }
                    if self.editing_profile_rename.as_deref() == Some(id.as_str()) {
                        self.editing_profile_rename = None;
                    }
                    self.save_profiles_with_toast();
                    self.push_toast(NotificationKind::Info, "Profile deleted.");
                }
                UiAction::ToggleProfileMod {
                    profile_id,
                    token,
                    is_dynos,
                    enabled,
                } => {
                    if let Some(p) = self.profiles.iter_mut().find(|p| p.id == profile_id) {
                        let list = if is_dynos {
                            &mut p.enabled_dynos
                        } else {
                            &mut p.enabled_tokens
                        };
                        if enabled {
                            if !list.iter().any(|t| t.eq_ignore_ascii_case(&token)) {
                                list.push(token);
                            }
                        } else {
                            list.retain(|t| !t.eq_ignore_ascii_case(&token));
                        }
                        p.updated_at = Utc::now().timestamp();
                        self.save_profiles_with_toast();
                    }
                }
                UiAction::ExportProfile(id) => {
                    let Some(prof) = self.profiles.iter().find(|p| p.id == id).cloned() else {
                        continue;
                    };
                    let filename = format!("{}.json", sanitize_folder_name(&prof.name));
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Export Mod Profile")
                        .set_file_name(&filename)
                        .add_filter("JSON Profile", &["json"])
                        .save_file()
                    {
                        match storage::write_json_atomic(&path, &prof) {
                            Ok(()) => {
                                self.push_toast(
                                    NotificationKind::Success,
                                    format!("Exported \"{}\".", prof.name),
                                );
                            }
                            Err(err) => {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Export failed: {err}"),
                                );
                            }
                        }
                    }
                }
                UiAction::ImportProfile => {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Import Mod Profile")
                        .add_filter("JSON Profile", &["json"])
                        .pick_file()
                    {
                        match std::fs::read(&path)
                            .map_err(|e| format!("{e}"))
                            .and_then(|bytes| {
                                serde_json::from_slice::<ModProfile>(&bytes)
                                    .map_err(|e| format!("{e}"))
                            }) {
                            Ok(mut prof) => {
                                if prof.name.trim().is_empty() {
                                    prof.name = "Imported Profile".to_string();
                                }
                                if self.profiles.iter().any(|p| p.id == prof.id)
                                    || prof.id.trim().is_empty()
                                {
                                    prof.id = format!(
                                        "prof-{}-{}",
                                        Utc::now().timestamp_millis(),
                                        self.profiles.len() + 1
                                    );
                                }
                                prof.updated_at = Utc::now().timestamp();
                                if let Some(img) = prof.image_path.take() {
                                    let allowed_dir = std::fs::canonicalize(storage::profile_images_dir()).ok();
                                    let candidate = std::fs::canonicalize(&img).ok();
                                    let inside_images_dir = match (allowed_dir, candidate) {
                                        (Some(dir), Some(cand)) => {
                                            cand.starts_with(&dir) && cand.is_file()
                                        }
                                        _ => false,
                                    };
                                    if inside_images_dir {
                                        self.ensure_profile_image_loaded(ctx, &img);
                                        prof.image_path = Some(img);
                                    }
                                }
                                let name = prof.name.clone();
                                let id = prof.id.clone();
                                self.profiles.push(prof);
                                self.selected_profile_id = Some(id);
                                self.save_profiles_with_toast();
                                self.push_toast(
                                    NotificationKind::Success,
                                    format!("Imported profile \"{name}\"."),
                                );
                            }
                            Err(err) => {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Invalid profile JSON: {err}"),
                                );
                            }
                        }
                    }
                }
                UiAction::PickGameDir => {
                    let mut dialog = rfd::FileDialog::new().set_title("Select SM64CoopDX Folder");
                    if self.settings.game_dir.exists() {
                        dialog = dialog.set_directory(&self.settings.game_dir);
                    }
                    if let Some(picked) = dialog.pick_folder() {
                        let mut updated = self.settings.clone();
                        updated.game_dir = picked;
                        self.apply_settings(ctx, updated);
                    }
                }
                UiAction::RescanGame => {
                    self.spawn_game_rescan(ctx, true);
                    self.push_toast(NotificationKind::Info, "Rescanned SM64CoopDX installation.");
                }
                UiAction::SaveSettings(new_settings) => {
                    self.apply_settings(ctx, new_settings);
                }
                UiAction::ClearCache => {
                    self.spawn_clear_cache(ctx);
                }
                UiAction::OpenFolder(path) => {
                    if let Err(err) = open::that(&path) {
                        self.push_toast(
                            NotificationKind::Error,
                            format!("Could not open folder: {err}"),
                        );
                    }
                }
                UiAction::OpenUrl(url) => {
                    if let Err(err) = open::that(&url) {
                        self.push_toast(
                            NotificationKind::Error,
                            format!("Could not open link: {err}"),
                        );
                    }
                }
                UiAction::CancelJob(job_id) => {
                    self.installer.cancel_job(job_id);
                }
                UiAction::PauseJob(job_id) => {
                    self.installer.pause_job(job_id);
                }
                UiAction::ResumeJob(job_id) => {
                    self.installer.resume_job(job_id);
                }
                UiAction::RetryJob(job_id) => {
                    self.installer.retry_job(job_id);
                }
                UiAction::ClearFinishedJobs => {
                    self.jobs.retain(|j| !j.state.is_terminal());
                    self.rebuild_jobs_index();
                }
                UiAction::MarkAllNotificationsRead => {
                    for n in &mut self.notifications {
                        n.read = true;
                    }
                    let _ = storage::save_notifications(&self.notifications);
                }
                UiAction::ClearNotifications => {
                    self.notifications.clear();
                    let _ = storage::save_notifications(&self.notifications);
                }
                UiAction::SetActiveProfile(opt_id) => match opt_id {
                    Some(id) => {
                        self.apply_profile_internal(&id);
                    }
                    None => {
                        self.settings.active_profile_id = None;
                        self.settings_draft.active_profile_id = None;
                        self.save_settings_persist();
                        self.push_toast(
                            NotificationKind::Info,
                            "Using live sm64config.txt mode.",
                        );
                    }
                },
                UiAction::ConfirmInstallDependencies {
                    parent,
                    parent_option,
                    install_missing,
                } => {
                    self.handle_confirm_install_dependencies(
                        ctx,
                        parent,
                        parent_option,
                        install_missing,
                    );
                }
                UiAction::SelectDownloadOption {
                    resource_id,
                    title,
                    url,
                    icon_url,
                    version,
                    category_id,
                    is_update,
                    existing_local_key,
                    option,
                } => {
                    let (is_dependency, parent_job_id) =
                        self.active_file_picker_meta.take().unwrap_or((false, None));
                    self.modal = ModalState::None;
                    self.enqueue_download(
                        Some(resource_id),
                        title,
                        version,
                        icon_url,
                        Some(url),
                        category_id,
                        is_update,
                        is_dependency,
                        parent_job_id,
                        existing_local_key,
                        option,
                    );
                    self.advance_file_picker_queue();
                }
                UiAction::DismissModal => {
                    let was_picker = matches!(self.modal, ModalState::FilePicker { .. });
                    self.modal = ModalState::None;
                    self.mod_detail_loading = None;
                    self.mod_detail_error = None;
                    if was_picker {
                        self.active_file_picker_meta = None;
                        self.advance_file_picker_queue();
                    }
                }
                UiAction::TogglePopover(pop) => {
                    self.active_popover = pop;
                }
                UiAction::RequestThumb(url) => {
                    self.spawn_fetch_thumb(ctx, url);
                }
                UiAction::SetInstalledFilter(filter) => {
                    self.installed_filter = filter;
                }
                UiAction::SetSelectedProfile(id) => {
                    self.selected_profile_id = id;
                    self.editing_profile_rename = None;
                }
                UiAction::SetDetailGalleryIndex(idx) => {
                    if let ModalState::ModDetail {
                        ref mut gallery_index,
                        ..
                    } = self.modal
                    {
                        *gallery_index = idx;
                    }
                }
                UiAction::SetDetailTab(tab) => {
                    if let ModalState::ModDetail {
                        tab: ref mut cur_tab,
                        ..
                    } = self.modal
                    {
                        *cur_tab = tab;
                    }
                }
                UiAction::ResetDiscoverFilters => {
                    self.search_text.clear();
                    self.query = CatalogueQuery::default();
                    self.spawn_fetch_catalogue(ctx, false);
                }
                UiAction::SetFeaturedIndex(idx) => {
                    if !self.featured_mods.is_empty() {
                        self.featured_index = idx % self.featured_mods.len();
                        ctx.data_mut(|d| {
                            d.insert_temp(egui::Id::new("featured_last_advance"), self.now_sec);
                        });
                    }
                }
                UiAction::StartRenameProfile(opt_id) => {
                    if let Some(ref id) = opt_id {
                        self.rename_profile_draft = self
                            .profiles
                            .iter()
                            .find(|p| &p.id == id)
                            .map(|p| p.name.clone())
                            .unwrap_or_default();
                    } else {
                        self.rename_profile_draft.clear();
                    }
                    self.editing_profile_rename = opt_id;
                }
                UiAction::OpenCreateProfileModal => {
                    self.active_popover = ActivePopover::None;
                    let enabled_tokens: Vec<String> = self
                        .installed_mods
                        .iter()
                        .filter(|m| m.enabled && m.target_kind == InstallTargetKind::Mods)
                        .map(|m| m.enable_token.clone())
                        .collect();
                    let enabled_dynos: Vec<String> = self
                        .installed_mods
                        .iter()
                        .filter(|m| m.enabled && m.target_kind == InstallTargetKind::DynosPack)
                        .map(|m| m.enable_token.clone())
                        .collect();
                    self.cleanup_editor_draft_image();
                    self.profile_editor = Some(ProfileEditorState {
                        mode: ProfileEditorMode::Create,
                        name: String::new(),
                        description: String::new(),
                        image_path: None,
                        enabled_tokens,
                        enabled_dynos,
                        mod_search: String::new(),
                    });
                }
                UiAction::OpenEditProfileModal(id) => {
                    self.active_popover = ActivePopover::None;
                    let Some(prof) = self.profiles.iter().find(|p| p.id == id).cloned() else {
                        self.push_toast(NotificationKind::Error, "Profile not found.");
                        continue;
                    };
                    self.cleanup_editor_draft_image();
                    if let Some(ref img) = prof.image_path {
                        self.ensure_profile_image_loaded(ctx, img);
                    }
                    self.profile_editor = Some(ProfileEditorState {
                        mode: ProfileEditorMode::Edit(prof.id),
                        name: prof.name,
                        description: prof.description,
                        image_path: prof.image_path,
                        enabled_tokens: prof.enabled_tokens,
                        enabled_dynos: prof.enabled_dynos,
                        mod_search: String::new(),
                    });
                }
                UiAction::CloseProfileEditor => {
                    self.cleanup_editor_draft_image();
                    self.profile_editor = None;
                }
                UiAction::SaveProfileEditor => {
                    let Some(editor) = self.profile_editor.take() else {
                        continue;
                    };
                    let trimmed_name = editor.name.trim().to_string();
                    if trimmed_name.is_empty() {
                        self.profile_editor = Some(editor);
                        self.push_toast(
                            NotificationKind::Warning,
                            "Profile name cannot be empty.",
                        );
                        continue;
                    }
                    let now_ts = Utc::now().timestamp();
                    match editor.mode {
                        ProfileEditorMode::Create => {
                            let new_id = format!(
                                "prof-{}-{}",
                                Utc::now().timestamp_millis(),
                                self.profiles.len() + 1
                            );
                            let mut image_copy_failed = false;
                            let final_image = editor.image_path.as_deref().and_then(|draft_img| {
                                match storage::copy_profile_image(Path::new(draft_img), &new_id) {
                                    Ok(dest) => {
                                        let dest_str = dest.to_string_lossy().to_string();
                                        if dest_str != draft_img {
                                            self.profile_images.remove(draft_img);
                                            self.profile_images_failed.remove(draft_img);
                                            storage::delete_profile_image(draft_img);
                                        }
                                        self.reload_profile_image(ctx, &dest_str);
                                        Some(dest_str)
                                    }
                                    Err(err) => {
                                        warn!("Failed to finalize profile cover image: {err:#}");
                                        self.profile_images.remove(draft_img);
                                        self.profile_images_failed.remove(draft_img);
                                        storage::delete_profile_image(draft_img);
                                        image_copy_failed = true;
                                        None
                                    }
                                }
                            });
                            if image_copy_failed {
                                self.push_toast(
                                    NotificationKind::Warning,
                                    "Could not save cover image; profile created without it.",
                                );
                            }
                            let is_first = self.profiles.is_empty();
                            self.profiles.push(ModProfile {
                                id: new_id.clone(),
                                name: trimmed_name.clone(),
                                description: editor.description.trim().to_string(),
                                enabled_tokens: editor.enabled_tokens,
                                enabled_dynos: editor.enabled_dynos,
                                created_at: now_ts,
                                updated_at: now_ts,
                                image_path: final_image,
                                last_played_at: None,
                            });
                            self.selected_profile_id = Some(new_id.clone());
                            if is_first {
                                self.settings.active_profile_id = Some(new_id.clone());
                                self.settings_draft.active_profile_id = Some(new_id);
                                self.save_settings_persist();
                            }
                            self.save_profiles_with_toast();
                            self.push_toast(
                                NotificationKind::Success,
                                format!("Created profile \"{trimmed_name}\"."),
                            );
                        }
                        ProfileEditorMode::Edit(id) => {
                            let finalized_image =
                                editor.image_path.as_deref().map(|img| {
                                    let is_draft = Path::new(img)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n.starts_with("draft-"));
                                    if !is_draft {
                                        return img.to_string();
                                    }
                                    match storage::copy_profile_image(Path::new(img), &id) {
                                        Ok(dest) => {
                                            let dest_str = dest.to_string_lossy().to_string();
                                            if dest_str != img {
                                                self.profile_images.remove(img);
                                                self.profile_images_failed.remove(img);
                                                storage::delete_profile_image(img);
                                            }
                                            self.reload_profile_image(ctx, &dest_str);
                                            dest_str
                                        }
                                        Err(err) => {
                                            warn!("Failed to finalize edited profile cover: {err:#}");
                                            img.to_string()
                                        }
                                    }
                                });
                            let mut old_to_delete: Option<String> = None;
                            let mut found = false;
                            if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
                                if p.image_path != finalized_image {
                                    old_to_delete = p.image_path.clone();
                                }
                                p.name = trimmed_name.clone();
                                p.description = editor.description.trim().to_string();
                                p.image_path = finalized_image;
                                p.enabled_tokens = editor.enabled_tokens;
                                p.enabled_dynos = editor.enabled_dynos;
                                p.updated_at = now_ts;
                                found = true;
                            }
                            if let Some(old_img) = old_to_delete {
                                self.profile_images.remove(&old_img);
                                self.profile_images_failed.remove(&old_img);
                                storage::delete_profile_image(&old_img);
                            }
                            if found {
                                self.save_profiles_with_toast();
                                self.push_toast(
                                    NotificationKind::Success,
                                    format!("Saved profile \"{trimmed_name}\"."),
                                );
                            }
                        }
                    }
                }
                UiAction::PickProfileImage { profile_id } => {
                    let Some(picked) = rfd::FileDialog::new()
                        .set_title("Choose Profile Cover Image")
                        .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                        .pick_file()
                    else {
                        continue;
                    };

                    if let Some(pid) = profile_id {
                        match storage::save_profile_image(&pid, &picked) {
                            Ok(saved_path) => {
                                let saved_str = saved_path.to_string_lossy().to_string();
                                let mut old_img = None;
                                if let Some(p) = self.profiles.iter_mut().find(|p| p.id == pid) {
                                    if p.image_path.as_deref() != Some(saved_str.as_str()) {
                                        old_img = p.image_path.clone();
                                    }
                                    p.image_path = Some(saved_str.clone());
                                    p.updated_at = Utc::now().timestamp();
                                }
                                if let Some(old) = old_img {
                                    self.profile_images.remove(&old);
                                    self.profile_images_failed.remove(&old);
                                    storage::delete_profile_image(&old);
                                }
                                self.reload_profile_image(ctx, &saved_str);
                                self.save_profiles_with_toast();
                                self.push_toast(
                                    NotificationKind::Success,
                                    "Cover image updated.",
                                );
                            }
                            Err(err) => {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Could not save cover image: {err}"),
                                );
                            }
                        }
                    } else if let Some(ref editor) = self.profile_editor {
                        let key = format!("draft-{}", Utc::now().timestamp_millis());
                        let prev_draft = editor.image_path.clone();
                        match storage::save_profile_image(&key, &picked) {
                            Ok(saved_path) => {
                                let saved_str = saved_path.to_string_lossy().to_string();
                                if let Some(old) = prev_draft {
                                    let old_is_draft = Path::new(&old)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n.starts_with("draft-"));
                                    if old_is_draft && old != saved_str {
                                        self.profile_images.remove(&old);
                                        self.profile_images_failed.remove(&old);
                                        storage::delete_profile_image(&old);
                                    }
                                }
                                if let Some(ref mut ed_mut) = self.profile_editor {
                                    ed_mut.image_path = Some(saved_str.clone());
                                }
                                self.reload_profile_image(ctx, &saved_str);
                            }
                            Err(err) => {
                                self.push_toast(
                                    NotificationKind::Error,
                                    format!("Could not save cover image: {err}"),
                                );
                            }
                        }
                    }
                }
                UiAction::ClearProfileImage { profile_id } => {
                    if let Some(pid) = profile_id {
                        let mut removed = None;
                        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == pid) {
                            removed = p.image_path.take();
                            p.updated_at = Utc::now().timestamp();
                        }
                        if let Some(old) = removed {
                            self.profile_images.remove(&old);
                            self.profile_images_failed.remove(&old);
                            storage::delete_profile_image(&old);
                            self.save_profiles_with_toast();
                            self.push_toast(NotificationKind::Info, "Cover image removed.");
                        }
                    } else if let Some(ref mut editor) = self.profile_editor {
                        if let Some(old) = editor.image_path.take() {
                            let old_is_draft = Path::new(&old)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with("draft-"));
                            if old_is_draft {
                                self.profile_images.remove(&old);
                                self.profile_images_failed.remove(&old);
                                storage::delete_profile_image(&old);
                            }
                        }
                    }
                }
                UiAction::SetProfileSort(sort) => {
                    if self.profile_sort == sort {
                        self.profile_sort_asc = !self.profile_sort_asc;
                    } else {
                        self.profile_sort = sort;
                        self.profile_sort_asc = matches!(sort, ProfileSort::Name);
                    }
                    self.profile_page = 1;
                }
                UiAction::ToggleProfileSortAsc => {
                    self.profile_sort_asc = !self.profile_sort_asc;
                    self.profile_page = 1;
                }
                UiAction::SetProfileFilter(filter) => {
                    self.profile_filter = filter;
                    self.profile_page = 1;
                }
                UiAction::SetProfileViewMode(mode) => {
                    self.profile_view_mode = mode;
                }
                UiAction::SetProfilePage(page) => {
                    self.profile_page = page.max(1);
                }
            }
        }
    }

    fn apply_profile_internal(&mut self, profile_id: &str) -> bool {
        let Some(prof) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            self.push_toast(NotificationKind::Error, "Profile not found.");
            return false;
        };
        let Some(config_path) = self.game_status.config_path.clone() else {
            self.push_toast(
                NotificationKind::Warning,
                "sm64config.txt not found. Launch SM64CoopDX once to generate it.",
            );
            return false;
        };
        match game::apply_profile_to_config(&config_path, &prof.enabled_tokens, &prof.enabled_dynos) {
            Ok(()) => {
                self.settings.active_profile_id = Some(prof.id.clone());
                self.settings_draft.active_profile_id = Some(prof.id.clone());
                self.save_settings_persist();
                self.refresh_local_mods_sync();
                self.push_toast(
                    NotificationKind::Success,
                    format!("Applied profile \"{}\".", prof.name),
                );
                true
            }
            Err(err) => {
                self.push_toast(NotificationKind::Error, format!("{err}"));
                false
            }
        }
    }

    fn apply_settings(&mut self, ctx: &Context, mut new_settings: AppSettings) {
        new_settings.download_concurrency = new_settings.download_concurrency.clamp(1, 4);
        new_settings.ui_scale = new_settings.ui_scale.clamp(0.85, 1.5);

        let dir_or_target_changed = new_settings.game_dir != self.settings.game_dir
            || new_settings.install_target != self.settings.install_target;
        let concurrency_changed =
            new_settings.download_concurrency != self.settings.download_concurrency;
        let scale_changed = (new_settings.ui_scale - self.settings.ui_scale).abs() > 0.005;
        let chrome_changed = new_settings.window_chrome != self.settings.window_chrome;

        self.settings = new_settings.clone();
        self.settings_draft = new_settings;
        self.save_settings_persist();

        if concurrency_changed {
            self.installer
                .set_concurrency(self.settings.download_concurrency);
        }
        if scale_changed {
            ctx.set_zoom_factor(self.settings.ui_scale);
        }
        if dir_or_target_changed {
            self.integrity_report = None;
            let prev_upstream = self.game_status.latest_upstream_version.clone();
            self.game_status = game::inspect_game(&self.settings);
            self.game_status.latest_upstream_version = prev_upstream;
            if let (Some(det), Some(up)) = (
                self.game_status.detected_version.as_deref(),
                self.game_status.latest_upstream_version.as_deref(),
            ) {
                self.game_status.is_latest_version = Some(!versions_differ(Some(det), Some(up)));
            }
            self.refresh_local_mods_sync();
            self.refresh_game_icon(ctx);
        }
        self.sync_poll_settings();
        if chrome_changed {
            self.push_toast(
                NotificationKind::Info,
                "Restart the app to apply the window chrome change.",
            );
        }
    }
}

impl eframe::App for ModManagerApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.now_sec = ctx.input(|i| i.time);

        // Drain async events from catalogue, installer, thumbnail fetcher, and game scanner.
        self.drain_events(ctx);

        // Expire old toasts cleanly.
        let now = self.now_sec;
        self.toasts
            .retain(|t| now - t.created_at_sec <= t.duration_sec + 0.4);

        // Keep background poll cadence synced with focus state without waking the GPU while idle.
        self.window_focused
            .store(ctx.input(|i| i.focused), Ordering::Release);

        // Global F5 shortcut refreshes current view.
        let mut actions = Vec::new();
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            match self.active_nav {
                NavSection::Library | NavSection::Discover => {
                    actions.push(UiAction::RefreshCatalogue);
                }
                NavSection::Installed => actions.push(UiAction::RescanGame),
                NavSection::Updates => actions.push(UiAction::CheckForUpdates),
                NavSection::Settings => {
                    actions.push(UiAction::RescanGame);
                    self.spawn_compute_cache_size(ctx);
                }
                NavSection::Profiles => actions.push(UiAction::RescanGame),
            }
        }

        if self.profile_search != self.prev_profile_search {
            self.prev_profile_search = self.profile_search.clone();
            self.profile_page = 1;
        }

        // Render UI panels in exact ui-core order (#20).
        {
            let is_library = self.active_nav == NavSection::Library;
            let mut state = UiState {
                active_nav: self.active_nav,
                view_mode: self.view_mode,
                settings: &self.settings,
                game_status: &self.game_status,
                textures: &self.textures,
                thumb_textures: &self.thumb_textures,
                catalogue_page: if is_library {
                    self.library_page.as_ref()
                } else {
                    self.catalogue_page.as_ref()
                },
                catalogue_loading: if is_library {
                    self.library_loading
                } else {
                    self.catalogue_loading
                },
                catalogue_error: if is_library {
                    self.library_error.as_deref()
                } else {
                    self.catalogue_error.as_deref()
                },
                featured_mods: &self.featured_mods,
                featured_index: self.featured_index,
                featured_loading: self.featured_loading,
                query: if is_library {
                    &self.library_query
                } else {
                    &self.query
                },
                search_text: &mut self.search_text,
                installed_mods: &self.installed_mods,
                installed_by_rid: &self.installed_by_rid,
                installed_filter: self.installed_filter,
                updates: &self.updates,
                updates_by_rid: &self.updates_by_rid,
                checking_updates: self.checking_updates,
                update_errors: &self.update_errors,
                profiles: &self.profiles,
                selected_profile_id: self.selected_profile_id.as_deref(),
                profile_images: &self.profile_images,
                profile_search: &mut self.profile_search,
                profile_sort: self.profile_sort,
                profile_sort_asc: self.profile_sort_asc,
                profile_filter: self.profile_filter,
                profile_view_mode: self.profile_view_mode,
                profile_page: self.profile_page,
                profile_editor: self.profile_editor.as_mut(),
                profile_name_draft: &mut self.profile_name_draft,
                profile_desc_draft: &mut self.profile_desc_draft,
                rename_profile_draft: &mut self.rename_profile_draft,
                editing_profile_rename: self.editing_profile_rename.as_deref(),
                jobs: &self.jobs,
                active_job_by_rid: &self.active_job_by_rid,
                notifications: &self.notifications,
                toasts: &self.toasts,
                modal: &self.modal,
                mod_detail_cache: &self.mod_detail_cache,
                mod_detail_loading: self.mod_detail_loading,
                mod_detail_error: self.mod_detail_error.as_deref(),
                active_popover: &self.active_popover,
                cache_size_bytes: self.cache_size_bytes,
                checking_game_update: self.checking_game_update,
                verifying_integrity: self.verifying_integrity,
                integrity_report: self.integrity_report.as_ref(),
                focus_search_requested: self.focus_search_requested,
                now_sec: self.now_sec,
                settings_draft: &mut self.settings_draft,
                custom_chrome: self.custom_chrome,
            };

            ui::chrome::render_sidebar(ctx, &state, &mut actions);
            ui::chrome::render_bottom_dock(ctx, &state, &mut actions);

            let sky_height = if self.active_nav == NavSection::Library {
                204.0
            } else {
                56.0
            };

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(theme::CANVAS_BG))
                .show(ctx, |ui| {
                    ui::chrome::render_top_bar(ui, sky_height, &self.textures, &mut state, &mut actions);
                    state.focus_search_requested = false;

                    match self.active_nav {
                        NavSection::Library => {
                            ui::views_home::render_library_view(ui, &mut state, &mut actions);
                        }
                        NavSection::Discover => {
                            ui::views_home::render_discover_view(ui, &mut state, &mut actions);
                        }
                        NavSection::Installed => {
                            ui::views_manage::render_installed_view(ui, &mut state, &mut actions);
                        }
                        NavSection::Updates => {
                            ui::views_manage::render_updates_view(ui, &mut state, &mut actions);
                        }
                        NavSection::Profiles => {
                            ui::views_manage::render_profiles_view(ui, &mut state, &mut actions);
                        }
                        NavSection::Settings => {
                            ui::views_manage::render_settings_view(ui, &mut state, &mut actions);
                        }
                    }
                });

            ui::modals::render_modals_and_popovers(ctx, &mut state, &mut actions);
            ui::draw_toasts(ctx, &self.toasts, self.now_sec, self.settings.reduce_animations);

            if self.custom_chrome {
                ui::chrome::render_resize_handles(ctx);
            }
        }

        // One-shot search focus request is consumed after rendering the top bar.
        self.focus_search_requested = false;

        if !actions.is_empty() {
            self.handle_actions(ctx, actions);
        }
    }
}
