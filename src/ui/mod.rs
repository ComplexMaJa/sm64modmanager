#![allow(dead_code)]

pub mod chrome;
pub mod modals;
pub mod views_home;
pub mod views_manage;

use std::collections::HashMap;
use std::path::PathBuf;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align2, Area, Color32, Context, CornerRadius, CursorIcon, Id, Order, Painter, Pos2, Rect,
    Response, Sense, Stroke, TextureHandle, Ui, Vec2, pos2, vec2,
};

use crate::models::{
    AppNotification, AppSettings, AppToast, CataloguePage, CatalogueQuery, DownloadJob,
    DownloadJobState, DownloadOption, GameIntegrityReport, GameStatus, InstalledMod,
    LaunchOptions, ModDetail, ModProfile, ModSummary, NavSection, NotificationKind,
    PendingDependencyPrompt, ProfileFilter, ProfileSort, SortOrder, UpdateCandidate, ViewMode,
    format_count, strip_sm64_color_codes,
};
use crate::theme::{self, ThemeTextures, UiIcon};

// ---------------------------------------------------------------------------
// Shared UI Contract (used by chrome, views_home, views_manage, modals, app)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstalledFilter {
    #[default]
    All,
    Enabled,
    Disabled,
    BuiltIn,
    LocalUnmanaged,
    Updates,
}

impl InstalledFilter {
    pub const ALL: [InstalledFilter; 6] = [
        InstalledFilter::All,
        InstalledFilter::Enabled,
        InstalledFilter::Disabled,
        InstalledFilter::BuiltIn,
        InstalledFilter::LocalUnmanaged,
        InstalledFilter::Updates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            InstalledFilter::All => "All",
            InstalledFilter::Enabled => "Enabled",
            InstalledFilter::Disabled => "Disabled",
            InstalledFilter::BuiltIn => "Built-in",
            InstalledFilter::LocalUnmanaged => "Local",
            InstalledFilter::Updates => "Updates",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Overview,
    Dependencies,
    History,
}

impl DetailTab {
    pub fn label(self) -> &'static str {
        match self {
            DetailTab::Overview => "Overview",
            DetailTab::Dependencies => "Dependencies",
            DetailTab::History => "History",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileEditorMode {
    Create,
    Edit(String),
}

#[derive(Debug, Clone)]
pub struct ProfileEditorState {
    pub mode: ProfileEditorMode,
    pub name: String,
    pub description: String,
    pub image_path: Option<String>,
    pub enabled_tokens: Vec<String>,
    pub enabled_dynos: Vec<String>,
    pub mod_search: String,
}

#[derive(Debug, Clone, Default)]
pub enum ModalState {
    #[default]
    None,
    ModDetail {
        resource_id: u32,
        gallery_index: usize,
        tab: DetailTab,
    },
    DependencyPrompt(PendingDependencyPrompt),
    FilePicker {
        resource_id: u32,
        title: String,
        url: String,
        icon_url: Option<String>,
        version: Option<String>,
        category_id: Option<u32>,
        is_update: bool,
        existing_local_key: Option<String>,
        options: Vec<DownloadOption>,
    },
    ConfirmRemove(InstalledMod),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ActivePopover {
    #[default]
    None,
    Notifications,
    ProfileSwitcher,
    GameStatus,
    SidebarGameStatus,
    QueueDrawer,
    LaunchMenu,
    CardMenu(String),
}

#[derive(Debug, Clone)]
pub enum UiAction {
    Navigate(NavSection),
    SetViewMode(ViewMode),
    SelectCategory(Option<u32>),
    SelectSort(SortOrder),
    ToggleFeaturedOnly,
    SubmitSearch(String),
    ClearSearch,
    GoToPage(u32),
    RefreshCatalogue,
    OpenModDetail(u32),
    RequestInstallMod(ModSummary),
    RequestInstallDetail(ModDetail),
    RequestUpdateMod(UpdateCandidate),
    UpdateAll,
    SkipUpdate {
        resource_id: u32,
        version: String,
    },
    UnskipUpdate(u32),
    CheckForUpdates,
    CheckGameUpdate,
    VerifyGameIntegrity,
    RequestRemoveMod(InstalledMod),
    ConfirmRemoveMod(String),
    ReinstallMod(InstalledMod),
    ToggleModEnabled {
        local_key: String,
        enabled: bool,
    },
    LaunchGame(LaunchOptions),
    LaunchProfile(String),
    ApplyProfile(String),
    CreateProfile {
        name: String,
        description: String,
    },
    DuplicateProfile(String),
    RenameProfile {
        id: String,
        new_name: String,
    },
    DeleteProfile(String),
    ToggleProfileMod {
        profile_id: String,
        token: String,
        is_dynos: bool,
        enabled: bool,
    },
    ExportProfile(String),
    ImportProfile,
    PickGameDir,
    RescanGame,
    SaveSettings(AppSettings),
    ClearCache,
    OpenFolder(PathBuf),
    OpenUrl(String),
    CancelJob(u64),
    PauseJob(u64),
    ResumeJob(u64),
    RetryJob(u64),
    ClearFinishedJobs,
    MarkAllNotificationsRead,
    ClearNotifications,
    SetActiveProfile(Option<String>),
    ConfirmInstallDependencies {
        parent: ModDetail,
        parent_option: Option<DownloadOption>,
        install_missing: bool,
    },
    SelectDownloadOption {
        resource_id: u32,
        title: String,
        url: String,
        icon_url: Option<String>,
        version: Option<String>,
        category_id: Option<u32>,
        is_update: bool,
        existing_local_key: Option<String>,
        option: DownloadOption,
    },
    DismissModal,
    TogglePopover(ActivePopover),
    RequestThumb(String),
    SetInstalledFilter(InstalledFilter),
    SetSelectedProfile(Option<String>),
    SetDetailGalleryIndex(usize),
    SetDetailTab(DetailTab),
    ResetDiscoverFilters,
    SetFeaturedIndex(usize),
    StartRenameProfile(Option<String>),
    OpenCreateProfileModal,
    OpenEditProfileModal(String),
    CloseProfileEditor,
    SaveProfileEditor,
    PickProfileImage {
        profile_id: Option<String>,
    },
    ClearProfileImage {
        profile_id: Option<String>,
    },
    SetProfileSort(ProfileSort),
    ToggleProfileSortAsc,
    SetProfileFilter(ProfileFilter),
    SetProfileViewMode(ViewMode),
    SetProfilePage(u32),
}

pub struct UiState<'a> {
    pub active_nav: NavSection,
    pub view_mode: ViewMode,
    pub settings: &'a AppSettings,
    pub game_status: &'a GameStatus,
    pub textures: &'a ThemeTextures,
    pub thumb_textures: &'a HashMap<String, TextureHandle>,
    pub catalogue_page: Option<&'a CataloguePage>,
    pub catalogue_loading: bool,
    pub catalogue_error: Option<&'a str>,
    pub featured_mods: &'a [ModSummary],
    pub featured_index: usize,
    pub featured_loading: bool,
    pub query: &'a CatalogueQuery,
    pub search_text: &'a mut String,
    pub installed_mods: &'a [InstalledMod],
    pub installed_by_rid: &'a HashMap<u32, usize>,
    pub installed_filter: InstalledFilter,
    pub updates: &'a [UpdateCandidate],
    pub updates_by_rid: &'a HashMap<u32, usize>,
    pub checking_updates: bool,
    pub update_errors: &'a [String],
    pub profiles: &'a [ModProfile],
    pub selected_profile_id: Option<&'a str>,
    pub profile_name_draft: &'a mut String,
    pub profile_desc_draft: &'a mut String,
    pub rename_profile_draft: &'a mut String,
    pub editing_profile_rename: Option<&'a str>,
    pub jobs: &'a [DownloadJob],
    pub active_job_by_rid: &'a HashMap<u32, usize>,
    pub notifications: &'a [AppNotification],
    pub toasts: &'a [AppToast],
    pub modal: &'a ModalState,
    pub mod_detail_cache: &'a HashMap<u32, ModDetail>,
    pub mod_detail_loading: Option<u32>,
    pub mod_detail_error: Option<&'a str>,
    pub active_popover: &'a ActivePopover,
    pub cache_size_bytes: u64,
    pub focus_search_requested: bool,
    pub now_sec: f64,
    pub settings_draft: &'a mut AppSettings,
    pub custom_chrome: bool,
    pub checking_game_update: bool,
    pub verifying_integrity: bool,
    pub integrity_report: Option<&'a GameIntegrityReport>,
    pub profile_images: &'a HashMap<String, TextureHandle>,
    pub profile_search: &'a mut String,
    pub profile_sort: ProfileSort,
    pub profile_sort_asc: bool,
    pub profile_filter: ProfileFilter,
    pub profile_view_mode: ViewMode,
    pub profile_page: u32,
    pub profile_editor: Option<&'a mut ProfileEditorState>,
}

impl<'a> UiState<'a> {
    pub fn unread_notification_count(&self) -> usize {
        self.notifications.iter().filter(|n| !n.read).count()
    }

    pub fn active_update_count(&self) -> usize {
        self.updates.iter().filter(|u| !u.skipped).count()
    }

    pub fn installed_match(&self, summary: &ModSummary) -> Option<&'a InstalledMod> {
        self.installed_by_rid
            .get(&summary.id)
            .and_then(|&idx| self.installed_mods.get(idx))
    }

    pub fn update_match(&self, summary: &ModSummary) -> Option<&'a UpdateCandidate> {
        self.updates_by_rid
            .get(&summary.id)
            .and_then(|&idx| self.updates.get(idx))
    }

    pub fn active_job_for(&self, resource_id: u32) -> Option<&'a DownloadJob> {
        self.active_job_by_rid
            .get(&resource_id)
            .and_then(|&idx| self.jobs.get(idx))
    }

    pub fn active_profile(&self) -> Option<&'a ModProfile> {
        let active_id = self.settings.active_profile_id.as_deref()?;
        self.profiles.iter().find(|p| p.id == active_id)
    }
}

// ---------------------------------------------------------------------------
// Reusable UI Helpers & Widgets
// ---------------------------------------------------------------------------

pub fn get_or_request_thumb<'a>(
    thumb_textures: &'a HashMap<String, TextureHandle>,
    url: Option<&str>,
    actions: &mut Vec<UiAction>,
) -> Option<&'a TextureHandle> {
    let url = url?.trim();
    if url.is_empty() {
        return None;
    }
    if let Some(tex) = thumb_textures.get(url) {
        Some(tex)
    } else {
        actions.push(UiAction::RequestThumb(url.to_string()));
        None
    }
}

pub fn draw_pill_chip(
    ui: &mut Ui,
    text: &str,
    bg: Color32,
    fg: Color32,
    icon: Option<UiIcon>,
) -> Response {
    let font = theme::font_semibold(10.5);
    let galley = ui.fonts(|f| f.layout_no_wrap(text.to_string(), font, fg));
    let icon_space = if icon.is_some() { 15.0 } else { 0.0 };
    let pad_x = 8.0;
    let h = 20.0;
    let w = pad_x * 2.0 + icon_space + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(10), bg);
        let mut text_x = rect.left() + pad_x;
        if let Some(ic) = icon {
            theme::draw_icon(p, pos2(text_x + 5.0, rect.center().y), 10.5, ic, fg);
            text_x += icon_space;
        }
        p.galley(pos2(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

#[allow(clippy::too_many_arguments)]
pub fn paint_pill_chip(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    bg: Color32,
    fg: Color32,
    icon: Option<UiIcon>,
    height: f32,
    font_size: f32,
    max_width: Option<f32>,
) -> f32 {
    let font = theme::font_semibold(font_size);
    let icon_space = if icon.is_some() { font_size + 3.5 } else { 0.0 };
    let pad_x = 7.5;
    let avail_text = max_width.map(|mw| (mw - pad_x * 2.0 - icon_space).max(8.0));

    let galley = if let Some(max_w) = avail_text {
        let mut job = LayoutJob::single_section(
            text.to_string(),
            TextFormat::simple(font, fg),
        );
        job.wrap.max_width = max_w;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('…');
        painter.layout_job(job)
    } else {
        painter.layout_no_wrap(text.to_string(), font, fg)
    };

    let w = (pad_x * 2.0 + icon_space + galley.size().x).min(max_width.unwrap_or(f32::INFINITY));
    let rect = Rect::from_min_size(pos, vec2(w, height));
    painter.rect_filled(rect, CornerRadius::same((height * 0.5).ceil() as u8), bg);

    let mut x = rect.left() + pad_x;
    if let Some(ic) = icon {
        theme::draw_icon(painter, pos2(x + font_size * 0.45, rect.center().y), font_size, ic, fg);
        x += icon_space;
    }
    painter.galley(pos2(x, rect.center().y - galley.size().y * 0.5), galley, fg);
    w
}

#[allow(clippy::too_many_arguments)]
pub fn draw_gradient_cta_with_id(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    text: &str,
    icon: Option<UiIcon>,
    top: Color32,
    bottom: Color32,
    text_color: Color32,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let (t_col, b_col, fg, y_off) = if !enabled {
            (theme::DISABLED_BG, theme::DISABLED_BG, theme::DISABLED_TEXT, 0.0)
        } else if resp.is_pointer_button_down_on() {
            (
                theme::lerp_color(top, Color32::BLACK, 0.14),
                theme::lerp_color(bottom, Color32::BLACK, 0.14),
                text_color,
                1.0,
            )
        } else if resp.hovered() {
            (
                theme::lerp_color(top, Color32::WHITE, 0.08),
                theme::lerp_color(bottom, Color32::WHITE, 0.06),
                text_color,
                0.0,
            )
        } else {
            (top, bottom, text_color, 0.0)
        };

        let draw_rect = rect.translate(vec2(0.0, y_off));
        let r = CornerRadius::same((draw_rect.height() * 0.28).clamp(7.0, 12.0) as u8);
        theme::paint_v_gradient(p, draw_rect, r, t_col, b_col);

        let font = theme::font_bold(if draw_rect.height() >= 36.0 { 13.5 } else { 12.0 });
        let galley = p.layout_no_wrap(text.to_string(), font, fg);
        let icon_sz = if draw_rect.height() >= 36.0 { 14.0 } else { 12.5 };
        let icon_gap = if icon.is_some() { 6.0 } else { 0.0 };
        let icon_w = if icon.is_some() { icon_sz } else { 0.0 };
        let content_w = icon_w + icon_gap + galley.size().x;
        let mut x = draw_rect.center().x - content_w * 0.5;
        if let Some(ic) = icon {
            theme::draw_icon(p, pos2(x + icon_sz * 0.5, draw_rect.center().y), icon_sz, ic, fg);
            x += icon_sz + icon_gap;
        }
        p.galley(pos2(x, draw_rect.center().y - galley.size().y * 0.5), galley, fg);
    }

    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

#[allow(clippy::too_many_arguments)]
pub fn draw_gradient_cta(
    ui: &mut Ui,
    rect: Rect,
    text: &str,
    icon: Option<UiIcon>,
    top: Color32,
    bottom: Color32,
    text_color: Color32,
    enabled: bool,
) -> Response {
    let id = ui.make_persistent_id(("grad_cta", rect.left().to_bits(), rect.top().to_bits(), text));
    draw_gradient_cta_with_id(ui, id, rect, text, icon, top, bottom, text_color, enabled)
}

#[allow(clippy::too_many_arguments)]
pub fn draw_split_cta_with_id(
    ui: &mut Ui,
    base_id: Id,
    rect: Rect,
    text: &str,
    icon: Option<UiIcon>,
    top: Color32,
    bottom: Color32,
    divider: Color32,
    text_color: Color32,
    enabled: bool,
) -> (Response, Response) {
    let chev_w = (rect.height() * 0.85).clamp(26.0, 34.0);
    let main_rect = Rect::from_min_max(rect.min, pos2(rect.right() - chev_w, rect.bottom()));
    let chev_rect = Rect::from_min_max(pos2(rect.right() - chev_w, rect.top()), rect.max);

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let main_resp = ui.interact(main_rect, base_id.with("main"), sense);
    let chev_resp = ui.interact(chev_rect, base_id.with("chev"), sense);

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let rad = (rect.height() * 0.28).clamp(7.0, 12.0) as u8;
        let main_r = CornerRadius { nw: rad, sw: rad, ne: 0, se: 0 };
        let chev_r = CornerRadius { nw: 0, sw: 0, ne: rad, se: rad };

        let (mt, mb, my) = if !enabled {
            (theme::DISABLED_BG, theme::DISABLED_BG, 0.0)
        } else if main_resp.is_pointer_button_down_on() {
            (theme::lerp_color(top, Color32::BLACK, 0.14), theme::lerp_color(bottom, Color32::BLACK, 0.14), 1.0)
        } else if main_resp.hovered() {
            (theme::lerp_color(top, Color32::WHITE, 0.09), theme::lerp_color(bottom, Color32::WHITE, 0.06), 0.0)
        } else {
            (top, bottom, 0.0)
        };

        let (ct, cb, cy) = if !enabled {
            (theme::DISABLED_BG, theme::DISABLED_BG, 0.0)
        } else if chev_resp.is_pointer_button_down_on() {
            (theme::lerp_color(top, Color32::BLACK, 0.20), theme::lerp_color(bottom, Color32::BLACK, 0.20), 1.0)
        } else if chev_resp.hovered() {
            (theme::lerp_color(top, Color32::WHITE, 0.02), theme::lerp_color(bottom, Color32::BLACK, 0.03), 0.0)
        } else {
            (theme::lerp_color(top, Color32::BLACK, 0.07), theme::lerp_color(bottom, Color32::BLACK, 0.07), 0.0)
        };

        let fg = if enabled { text_color } else { theme::DISABLED_TEXT };
        let mr = main_rect.translate(vec2(0.0, my));
        let cr = chev_rect.translate(vec2(0.0, cy));

        theme::paint_v_gradient(p, mr, main_r, mt, mb);
        theme::paint_v_gradient(p, cr, chev_r, ct, cb);
        p.line_segment(
            [pos2(rect.right() - chev_w, rect.top() + 5.0), pos2(rect.right() - chev_w, rect.bottom() - 5.0)],
            Stroke::new(1.0_f32, divider),
        );

        let font = theme::font_bold(if rect.height() >= 36.0 { 13.5 } else { 12.0 });
        let galley = p.layout_no_wrap(text.to_string(), font, fg);
        let icon_sz = if rect.height() >= 36.0 { 13.5 } else { 12.0 };
        let icon_gap = if icon.is_some() { 6.0 } else { 0.0 };
        let icon_w = if icon.is_some() { icon_sz } else { 0.0 };
        let content_w = icon_w + icon_gap + galley.size().x;
        let mut x = mr.center().x - content_w * 0.5;
        if let Some(ic) = icon {
            theme::draw_icon(p, pos2(x + icon_sz * 0.5, mr.center().y), icon_sz, ic, fg);
            x += icon_sz + icon_gap;
        }
        p.galley(pos2(x, mr.center().y - galley.size().y * 0.5), galley, fg);
        theme::draw_icon(p, cr.center(), 11.5, UiIcon::ChevronDown, fg);
    }

    if enabled && (main_resp.hovered() || chev_resp.hovered()) {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    (main_resp, chev_resp)
}

#[allow(clippy::too_many_arguments)]
pub fn draw_split_cta(
    ui: &mut Ui,
    rect: Rect,
    text: &str,
    icon: Option<UiIcon>,
    top: Color32,
    bottom: Color32,
    divider: Color32,
    text_color: Color32,
    enabled: bool,
) -> (Response, Response) {
    let base_id = ui.make_persistent_id(("split_cta", rect.left().to_bits(), rect.top().to_bits(), text));
    draw_split_cta_with_id(ui, base_id, rect, text, icon, top, bottom, divider, text_color, enabled)
}

fn layout_clamped(painter: &Painter, text: &str, font: egui::FontId, color: Color32, max_w: f32, max_rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_string(), TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(10.0);
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = false;
    job.wrap.overflow_character = Some('…');
    painter.layout_job(job)
}

fn summary_tags(summary: &ModSummary) -> Vec<String> {
    let mut tags = Vec::with_capacity(2);
    if let Some(cat) = summary.category_name.as_deref() {
        let trimmed = cat.trim();
        if !trimmed.is_empty() {
            tags.push(trimmed.to_string());
        }
    }
    if summary.featured && tags.len() < 2 {
        tags.push("Featured".to_string());
    } else if tags.len() < 2 {
        match summary.download_mode {
            crate::models::DownloadModeHint::ExternalGitHub => tags.push("GitHub".to_string()),
            crate::models::DownloadModeHint::MultiFile => tags.push("Multi-file".to_string()),
            _ => {}
        }
    }
    tags
}

fn card_badge_overlay(installed: Option<&InstalledMod>) -> Option<(&'static str, Color32, Color32)> {
    let m = installed?;
    if !m.enabled {
        Some(("Disabled", theme::WARNING_BG, theme::WARNING_TEXT))
    } else if m.is_builtin {
        Some(("Built-in", theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT))
    } else if matches!(m.source, crate::models::InstallSource::LocalUnmanaged) {
        Some(("Local", theme::INFO_BG, theme::INFO_TEXT))
    } else {
        None
    }
}

fn draw_card_menu_popover(
    ctx: &Context,
    anchor: Rect,
    installed: &InstalledMod,
    game_running: bool,
    actions: &mut Vec<UiAction>,
) {
    let area_pos = pos2((anchor.right() - 168.0).max(8.0), anchor.bottom() + 4.0);
    let resp = Area::new(Id::new(("card_menu_popover", &installed.local_key)))
        .order(Order::Foreground)
        .fixed_pos(area_pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(11))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::pill_shadow())
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(156.0);
                    let menu_item = |ui: &mut Ui, icon: UiIcon, label: &str, color: Color32| -> bool {
                        let (r, resp) = ui.allocate_exact_size(vec2(156.0, 28.0), Sense::click());
                        if resp.hovered() {
                            let bg = if color == theme::ERROR_TEXT {
                                theme::ERROR_BG
                            } else {
                                theme::NAV_HOVER_BG
                            };
                            ui.painter().rect_filled(r, CornerRadius::same(7), bg);
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        theme::draw_icon(ui.painter(), pos2(r.left() + 14.0, r.center().y), 13.0, icon, color);
                        let g = ui.painter().layout_no_wrap(label.to_string(), theme::font_semibold(12.0), color);
                        ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y * 0.5), g, color);
                        resp.clicked()
                    };

                    if let Some(rid) = installed.resource_id {
                        if menu_item(ui, UiIcon::Info, "Details", theme::TEXT_PRIMARY) {
                            actions.push(UiAction::OpenModDetail(rid));
                            actions.push(UiAction::TogglePopover(ActivePopover::None));
                        }
                    }
                    let toggle_lbl = if installed.enabled { "Disable" } else { "Enable" };
                    if menu_item(ui, if installed.enabled { UiIcon::Pause } else { UiIcon::Check }, toggle_lbl, theme::TEXT_PRIMARY) {
                        actions.push(UiAction::ToggleModEnabled {
                            local_key: installed.local_key.clone(),
                            enabled: !installed.enabled,
                        });
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    let folder = if installed.is_dir {
                        installed.path.clone()
                    } else {
                        installed.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| installed.path.clone())
                    };
                    if menu_item(ui, UiIcon::Folder, "Open Folder", theme::TEXT_PRIMARY) {
                        actions.push(UiAction::OpenFolder(folder));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if installed.resource_id.is_some()
                        && menu_item(ui, UiIcon::Refresh, "Reinstall", theme::TEXT_PRIMARY)
                    {
                        actions.push(UiAction::ReinstallMod(installed.clone()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if !installed.is_builtin {
                        ui.add_space(2.0);
                        let (sep, _) = ui.allocate_exact_size(vec2(156.0, 1.0), Sense::hover());
                        ui.painter().line_segment([sep.left_center(), sep.right_center()], Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER));
                        ui.add_space(2.0);
                        if game_running {
                            let (r, resp) = ui.allocate_exact_size(vec2(156.0, 28.0), Sense::hover());
                            theme::draw_icon(ui.painter(), pos2(r.left() + 14.0, r.center().y), 13.0, UiIcon::Trash, theme::DISABLED_TEXT);
                            let g = ui.painter().layout_no_wrap("Remove".to_string(), theme::font_semibold(12.0), theme::DISABLED_TEXT);
                            ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y * 0.5), g, theme::DISABLED_TEXT);
                            resp.on_hover_text("Close SM64CoopDX before removing mods");
                        } else if menu_item(ui, UiIcon::Trash, "Remove", theme::ERROR_TEXT) {
                            actions.push(UiAction::RequestRemoveMod(installed.clone()));
                            actions.push(UiAction::TogglePopover(ActivePopover::None));
                        }
                    }
                });
        });

    let escape_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let clicked_outside = resp.response.clicked_elsewhere()
        && !ctx.input(|i| {
            i.pointer.any_pressed()
                && anchor.contains(i.pointer.interact_pos().unwrap_or(pos2(-999.0, -999.0)))
        });
    if escape_pressed || clicked_outside {
        actions.push(UiAction::TogglePopover(ActivePopover::None));
    }
}

/// Renders a polished reference-matched vertical mod card.
///
/// Anti-fabrication: rating stars and download counts are omitted completely when absent,
/// collapsing that row cleanly while keeping the bottom CTA aligned across the row.
#[allow(clippy::too_many_arguments)]
pub fn draw_mod_card(
    ui: &mut Ui,
    card_w: f32,
    summary: &ModSummary,
    installed_match: Option<&InstalledMod>,
    update_match: Option<&UpdateCandidate>,
    active_job: Option<&DownloadJob>,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let thumb_h = (card_w * 9.0 / 16.0).round();
    let has_stats = summary.rating.is_some() || summary.downloads.is_some();
    let card_h = if has_stats { thumb_h + 158.0 } else { thumb_h + 138.0 };

    let (base_rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
    let card_id = ui.make_persistent_id(("mod_card", summary.id));

    let body_click_rect = Rect::from_min_max(base_rect.min, pos2(base_rect.right(), base_rect.bottom() - 44.0));
    let body_resp = ui.interact(body_click_rect, card_id.with("body"), Sense::click());
    let hover_any = ui.rect_contains_pointer(base_rect);

    let anim_dur = if state.settings.reduce_animations { 0.0 } else { 0.14 };
    let t = ui.ctx().animate_bool_with_time(card_id.with("hover"), hover_any, anim_dur);
    let ease = 1.0 - (1.0 - t).powi(3);
    let lift = -2.0 * ease;
    let rect = base_rect.translate(vec2(0.0, lift));

    // Fetch thumbnail outside visibility check so scroll-near loads start smoothly
    let real_thumb = get_or_request_thumb(state.thumb_textures, summary.icon_url.as_deref(), actions);
    let thumb_to_draw = real_thumb.or(state.textures.placeholder_thumb.as_ref());

    if ui.is_rect_visible(base_rect.expand(4.0)) {
        let p = ui.painter();
        let rad = CornerRadius::same(14);

        // Interpolated shadow & border
        let sh = egui::epaint::Shadow {
            offset: [0, (2.0 + 2.0 * ease).round() as i8],
            blur: (8.0 + 6.0 * ease).round() as u8,
            spread: 0,
            color: theme::lerp_color(
                Color32::from_rgba_unmultiplied(0x2B, 0x24, 0x1D, 0x14),
                Color32::from_rgba_unmultiplied(0x25, 0x71, 0xE9, 0x24),
                ease,
            ),
        };
        theme::draw_subtle_shadow(p, rect, rad, sh);
        p.rect_filled(rect, rad, theme::CARD_BG);

        // 16:9 top thumbnail clipped cleanly to top corners
        let thumb_rect = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
        let thumb_rad = CornerRadius { nw: 14, ne: 14, sw: 0, se: 0 };
        if let Some(tex) = thumb_to_draw {
            let zoom = 1.0 + 0.035 * ease;
            theme::draw_cover_image_painter(p, thumb_rect, tex, thumb_rad, zoom, 0.5, Color32::WHITE);
        } else {
            theme::paint_v_gradient(p, thumb_rect, thumb_rad, theme::TOP_SKY_TOP, theme::TOP_SKY_BOTTOM);
            theme::draw_icon(p, thumb_rect.center(), 30.0, UiIcon::Cube, Color32::from_rgba_unmultiplied(255, 255, 255, 130));
        }

        // Optional status badge (Disabled / Built-in / Local) top-right
        if let Some((badge_txt, badge_bg, badge_fg)) = card_badge_overlay(installed_match) {
            let g = p.layout_no_wrap(badge_txt.to_string(), theme::font_semibold(10.0), badge_fg);
            let bw = g.size().x + 12.0;
            let bp = pos2(thumb_rect.right() - bw - 7.0, thumb_rect.top() + 7.0);
            paint_pill_chip(p, bp, badge_txt, badge_bg, badge_fg, None, 18.0, 10.0, None);
        }

        let pad_x = 10.0;
        let inner_w = (card_w - pad_x * 2.0).max(40.0);
        let mut y = thumb_rect.bottom() + 9.0;

        // Title (1 line ellipsis)
        let title_clean = strip_sm64_color_codes(&summary.title);
        let title_g = layout_clamped(p, &title_clean, theme::font_bold(13.0), theme::TEXT_PRIMARY, inner_w, 1);
        p.galley(pos2(rect.left() + pad_x, y), title_g, theme::TEXT_PRIMARY);
        y += 17.5;

        // Author line
        let mut author_job = LayoutJob::default();
        author_job.append("by ", 0.0, TextFormat::simple(theme::font_regular(11.0), theme::TEXT_MUTED));
        author_job.append(&summary.author, 0.0, TextFormat::simple(theme::font_semibold(11.0), theme::LINK_BLUE));
        author_job.wrap.max_width = inner_w;
        author_job.wrap.max_rows = 1;
        author_job.wrap.overflow_character = Some('…');
        let author_g = p.layout_job(author_job);
        p.galley(pos2(rect.left() + pad_x, y), author_g, theme::TEXT_MUTED);
        y += 16.5;

        // 2-line clamped description
        let desc_clean = strip_sm64_color_codes(&summary.tagline);
        let desc_g = layout_clamped(p, &desc_clean, theme::font_regular(11.2), theme::TEXT_SECONDARY, inner_w, 2);
        p.galley(pos2(rect.left() + pad_x, y), desc_g, theme::TEXT_SECONDARY);
        y += 33.0;

        // Up to 2 pastel tag chips
        let tags = summary_tags(summary);
        if !tags.is_empty() {
            let mut cx = rect.left() + pad_x;
            for tag in tags.iter().take(2) {
                let (bg, fg) = theme::tag_colors(tag);
                let avail = (rect.right() - pad_x) - cx;
                if avail < 36.0 {
                    break;
                }
                let cw = paint_pill_chip(p, pos2(cx, y), tag, bg, fg, None, 19.0, 10.0, Some(avail));
                cx += cw + 5.0;
            }
            y += 24.0;
        }

        // Real stats row (COLLAPSED completely when both rating and downloads are absent)
        if has_stats {
            let mut sx = rect.left() + pad_x;
            let sy = y + 8.0;
            if let Some(rating) = summary.rating {
                theme::draw_icon(p, pos2(sx + 5.5, sy), 11.0, UiIcon::Star, theme::STAR_GOLD);
                sx += 14.0;
                let r_str = if let Some(rc) = summary.rating_count {
                    format!("{rating:.1} ({})", format_count(rc as u64))
                } else {
                    format!("{rating:.1}")
                };
                let rg = p.layout_no_wrap(r_str, theme::font_semibold(10.8), theme::TEXT_PRIMARY);
                let rw = rg.size().x;
                p.galley(pos2(sx, sy - rg.size().y * 0.5), rg, theme::TEXT_PRIMARY);
                sx += rw + 10.0;
            }
            if let Some(dl) = summary.downloads {
                if sx + 38.0 < rect.right() - pad_x {
                    theme::draw_icon(p, pos2(sx + 5.0, sy), 10.5, UiIcon::Download, theme::TEXT_MUTED);
                    sx += 13.5;
                    let dg = p.layout_no_wrap(format_count(dl), theme::font_semibold(10.8), theme::TEXT_SECONDARY);
                    p.galley(pos2(sx, sy - dg.size().y * 0.5), dg, theme::TEXT_SECONDARY);
                }
            }
        }

        // Card outer border
        let border_col = theme::lerp_color(theme::CARD_BORDER, theme::CARD_BORDER_HOVER, ease);
        theme::stroke_inside(p, rect, rad, Stroke::new(1.0_f32, border_col));
    }

    if body_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if body_resp.clicked() {
        actions.push(UiAction::OpenModDetail(summary.id));
    }
    body_resp.on_hover_text(strip_sm64_color_codes(&summary.title));

    // Bottom CTA anchored strictly flush to card bottom
    let cta_rect = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.bottom() - 42.0),
        pos2(rect.right() - 10.0, rect.bottom() - 10.0),
    );

    if let Some(job) = active_job {
        draw_inline_job_cta(ui, cta_rect, job, state.now_sec);
    } else if let Some(upd) = update_match {
        let label = if card_w >= 200.0 {
            match &upd.installed_version {
                Some(iv) if !iv.is_empty() && iv.len() <= 8 && upd.latest_version.len() <= 8 => {
                    format!("Update {iv} → {}", upd.latest_version)
                }
                _ => "Update".to_string(),
            }
        } else {
            "Update".to_string()
        };
        let r = draw_gradient_cta_with_id(
            ui,
            card_id.with("cta_update"),
            cta_rect,
            &label,
            Some(UiIcon::Refresh),
            theme::UPDATE_TOP,
            theme::UPDATE_BOTTOM,
            theme::UPDATE_TEXT,
            true,
        );
        let tip = match &upd.installed_version {
            Some(iv) => format!("Update from {iv} to {}", upd.latest_version),
            None => format!("Update to {}", upd.latest_version),
        };
        if r.on_hover_text(tip).clicked() {
            actions.push(UiAction::RequestUpdateMod(upd.clone()));
        }
    } else if let Some(inst) = installed_match {
        let (main_r, chev_r) = draw_split_cta_with_id(
            ui,
            card_id.with("cta_installed"),
            cta_rect,
            "Installed",
            Some(UiIcon::Check),
            theme::INSTALLED_TOP,
            theme::INSTALLED_BOTTOM,
            theme::SPLIT_DIVIDER,
            theme::TEXT_INVERSE,
            true,
        );
        if main_r.on_hover_text("View mod details").clicked() {
            actions.push(UiAction::OpenModDetail(summary.id));
        }
        let is_open = matches!(state.active_popover, ActivePopover::CardMenu(k) if k == &inst.local_key);
        let chev_rect = chev_r.rect;
        if chev_r.on_hover_text("Mod actions").clicked() {
            actions.push(UiAction::TogglePopover(if is_open {
                ActivePopover::None
            } else {
                ActivePopover::CardMenu(inst.local_key.clone())
            }));
        }
        if is_open {
            draw_card_menu_popover(ui.ctx(), chev_rect, inst, state.game_status.is_running, actions);
        }
    } else {
        let r = draw_gradient_cta_with_id(
            ui,
            card_id.with("cta_install"),
            cta_rect,
            "Install",
            Some(UiIcon::Download),
            theme::INSTALL_TOP,
            theme::INSTALL_BOTTOM,
            theme::TEXT_INVERSE,
            true,
        );
        if r.clicked() {
            actions.push(UiAction::RequestInstallMod(summary.clone()));
        }
    }
}

fn draw_inline_job_cta(ui: &mut Ui, rect: Rect, job: &DownloadJob, now_sec: f64) {
    let p = ui.painter();
    let r = CornerRadius::same(9);
    p.rect_filled(rect, r, theme::INFO_BG);
    theme::stroke_inside(p, rect, r, Stroke::new(1.0_f32, theme::CARD_BORDER_HOVER));

    let bar_rect = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.bottom() - 9.0),
        pos2(rect.right() - 8.0, rect.bottom() - 4.0),
    );
    let (label, progress, indet) = match &job.state {
        DownloadJobState::Queued => ("Queued…".to_string(), 0.0, false),
        DownloadJobState::Resolving => ("Resolving…".to_string(), 0.0, true),
        DownloadJobState::Paused => {
            let pct = job
                .total_bytes
                .filter(|&t| t > 0)
                .map(|t| (job.downloaded_bytes as f64 / t as f64) as f32)
                .unwrap_or(0.0);
            (format!("Paused ({}%)", (pct * 100.0).round() as u32), pct, false)
        }
        DownloadJobState::Downloading => match job.total_bytes.filter(|&t| t > 0) {
            Some(t) => {
                let pct = (job.downloaded_bytes as f64 / t as f64).clamp(0.0, 1.0) as f32;
                (format!("{}%", (pct * 100.0).round() as u32), pct, false)
            }
            None => ("Downloading…".to_string(), 0.0, true),
        },
        DownloadJobState::Extracting => ("Extracting…".to_string(), 0.0, true),
        _ => ("Working…".to_string(), 0.0, true),
    };

    let g = p.layout_no_wrap(label, theme::font_bold(11.0), theme::INFO_TEXT);
    p.galley(pos2(rect.center().x - g.size().x * 0.5, rect.top() + 5.0), g, theme::INFO_TEXT);
    theme::paint_progress_bar(p, bar_rect, progress, indet, now_sec);
}

/// Renders a sleek horizontal mod list row (72px tall).
#[allow(clippy::too_many_arguments)]
pub fn draw_mod_list_row(
    ui: &mut Ui,
    row_w: f32,
    summary: &ModSummary,
    installed_match: Option<&InstalledMod>,
    update_match: Option<&UpdateCandidate>,
    active_job: Option<&DownloadJob>,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let row_h = 72.0;
    let (rect, _) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
    let id = ui.make_persistent_id(("mod_row", summary.id));
    let body_rect = Rect::from_min_max(rect.min, pos2(rect.right() - 160.0, rect.bottom()));
    let body_resp = ui.interact(body_rect, id.with("body"), Sense::click());
    let hovered = ui.rect_contains_pointer(rect);
    let anim_dur = if state.settings.reduce_animations { 0.0 } else { 0.12 };
    let ease = ui.ctx().animate_bool_with_time(id.with("hover"), hovered, anim_dur);

    let real_thumb = get_or_request_thumb(state.thumb_textures, summary.icon_url.as_deref(), actions);
    let thumb_tex = real_thumb.or(state.textures.placeholder_thumb.as_ref());

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let rad = CornerRadius::same(12);
        theme::draw_subtle_shadow(p, rect, rad, theme::card_shadow());
        p.rect_filled(rect, rad, theme::CARD_BG);
        theme::stroke_inside(
            p,
            rect,
            rad,
            Stroke::new(1.0_f32, theme::lerp_color(theme::CARD_BORDER, theme::CARD_BORDER_HOVER, ease)),
        );

        let thumb_rect = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 7.0), vec2(102.0, 58.0));
        if let Some(tex) = thumb_tex {
            theme::draw_cover_image_painter(p, thumb_rect, tex, CornerRadius::same(8), 1.0 + 0.03 * ease, 0.5, Color32::WHITE);
        } else {
            theme::paint_v_gradient(p, thumb_rect, CornerRadius::same(8), theme::TOP_SKY_TOP, theme::TOP_SKY_BOTTOM);
        }

        let text_x = thumb_rect.right() + 12.0;
        let has_mid_col = row_w >= 620.0;
        let mid_col_w = if has_mid_col { 176.0 } else { 0.0 };
        let mid_right = rect.right() - 166.0;
        let mid_left = mid_right - mid_col_w;
        let text_max_w = (if has_mid_col { mid_left - 14.0 } else { rect.right() - 170.0 } - text_x).max(80.0);

        let title = strip_sm64_color_codes(&summary.title);
        let tg = layout_clamped(p, &title, theme::font_bold(13.5), theme::TEXT_PRIMARY, text_max_w, 1);
        p.galley(pos2(text_x, rect.top() + 9.0), tg, theme::TEXT_PRIMARY);

        let mut meta_job = LayoutJob::default();
        meta_job.append("by ", 0.0, TextFormat::simple(theme::font_regular(11.2), theme::TEXT_MUTED));
        meta_job.append(&summary.author, 0.0, TextFormat::simple(theme::font_semibold(11.2), theme::LINK_BLUE));
        if let Some(v) = summary.version.as_deref() {
            if !v.is_empty() {
                meta_job.append(&format!("  •  {v}"), 0.0, TextFormat::simple(theme::font_regular(11.0), theme::TEXT_MUTED));
            }
        }
        meta_job.wrap.max_width = text_max_w;
        meta_job.wrap.max_rows = 1;
        meta_job.wrap.overflow_character = Some('…');
        let mg = p.layout_job(meta_job);
        p.galley(pos2(text_x, rect.top() + 27.0), mg, theme::TEXT_MUTED);

        let desc = strip_sm64_color_codes(&summary.tagline);
        let dg = layout_clamped(p, &desc, theme::font_regular(11.5), theme::TEXT_SECONDARY, text_max_w, 1);
        p.galley(pos2(text_x, rect.top() + 45.0), dg, theme::TEXT_SECONDARY);

        // Middle column: real pastel category chip + real rating/downloads (no blank gap!)
        if has_mid_col {
            let tags = summary_tags(summary);
            let has_stats = summary.rating.is_some() || summary.downloads.is_some();
            if let Some(tag) = tags.first() {
                let (bg, fg) = theme::tag_colors(tag);
                let chip_y = if has_stats { rect.top() + 14.0 } else { rect.center().y - 10.0 };
                paint_pill_chip(p, pos2(mid_left, chip_y), tag, bg, fg, None, 20.0, 10.0, Some(mid_col_w));
            }
            if has_stats {
                let mut sx = mid_left;
                let sy = rect.top() + 46.0;
                if let Some(rating) = summary.rating {
                    theme::draw_icon(p, pos2(sx + 5.5, sy), 11.0, UiIcon::Star, theme::STAR_GOLD);
                    sx += 14.0;
                    let r_str = if let Some(rc) = summary.rating_count {
                        format!("{rating:.1} ({})", format_count(rc as u64))
                    } else {
                        format!("{rating:.1}")
                    };
                    let rg = p.layout_no_wrap(r_str, theme::font_semibold(10.8), theme::TEXT_PRIMARY);
                    let rw = rg.size().x;
                    p.galley(pos2(sx, sy - rg.size().y * 0.5), rg, theme::TEXT_PRIMARY);
                    sx += rw + 10.0;
                }
                if let Some(dl) = summary.downloads {
                    theme::draw_icon(p, pos2(sx + 5.0, sy), 10.5, UiIcon::Download, theme::TEXT_MUTED);
                    sx += 13.5;
                    let dg = p.layout_no_wrap(format_count(dl), theme::font_semibold(10.8), theme::TEXT_SECONDARY);
                    p.galley(pos2(sx, sy - dg.size().y * 0.5), dg, theme::TEXT_SECONDARY);
                }
            }
        }
    }

    if body_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if body_resp.clicked() {
        actions.push(UiAction::OpenModDetail(summary.id));
    }

    let cta_rect = Rect::from_center_size(pos2(rect.right() - 82.0, rect.center().y), vec2(140.0, 34.0));
    if let Some(job) = active_job {
        draw_inline_job_cta(ui, cta_rect, job, state.now_sec);
    } else if let Some(upd) = update_match {
        let r = draw_gradient_cta_with_id(ui, id.with("cta_update"), cta_rect, "Update", Some(UiIcon::Refresh), theme::UPDATE_TOP, theme::UPDATE_BOTTOM, theme::UPDATE_TEXT, true);
        if r.clicked() {
            actions.push(UiAction::RequestUpdateMod(upd.clone()));
        }
    } else if let Some(inst) = installed_match {
        let (main_r, chev_r) = draw_split_cta_with_id(ui, id.with("cta_installed"), cta_rect, "Installed", Some(UiIcon::Check), theme::INSTALLED_TOP, theme::INSTALLED_BOTTOM, theme::SPLIT_DIVIDER, theme::TEXT_INVERSE, true);
        if main_r.clicked() {
            actions.push(UiAction::OpenModDetail(summary.id));
        }
        let is_open = matches!(state.active_popover, ActivePopover::CardMenu(k) if k == &inst.local_key);
        let chev_rect = chev_r.rect;
        if chev_r.on_hover_text("Mod actions").clicked() {
            actions.push(UiAction::TogglePopover(if is_open {
                ActivePopover::None
            } else {
                ActivePopover::CardMenu(inst.local_key.clone())
            }));
        }
        if is_open {
            draw_card_menu_popover(ui.ctx(), chev_rect, inst, state.game_status.is_running, actions);
        }
    } else {
        let r = draw_gradient_cta_with_id(ui, id.with("cta_install"), cta_rect, "Install", Some(UiIcon::Download), theme::INSTALL_TOP, theme::INSTALL_BOTTOM, theme::TEXT_INVERSE, true);
        if r.clicked() {
            actions.push(UiAction::RequestInstallMod(summary.clone()));
        }
    }
}

/// Renders warm, clear empty / offline / error state panels with optional CTA button.
pub fn draw_empty_state(
    ui: &mut Ui,
    icon: UiIcon,
    title: &str,
    body: &str,
    button_label: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space(28.0);
        let (icon_rect, _) = ui.allocate_exact_size(vec2(54.0, 54.0), Sense::hover());
        ui.painter().circle_filled(icon_rect.center(), 26.0, Color32::from_rgb(0xF1, 0xEA, 0xE2));
        theme::draw_icon(ui.painter(), icon_rect.center(), 26.0, icon, theme::TEXT_MUTED);
        ui.add_space(10.0);
        ui.label(egui::RichText::new(title).font(theme::font_bold(16.0)).color(theme::TEXT_PRIMARY));
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(egui::RichText::new(body).font(theme::font_regular(12.5)).color(theme::TEXT_SECONDARY))
                .wrap(),
        );
        if let Some(lbl) = button_label {
            ui.add_space(12.0);
            let (btn_r, _) = ui.allocate_exact_size(vec2(148.0, 34.0), Sense::hover());
            let r = draw_gradient_cta(
                ui,
                btn_r,
                lbl,
                None,
                theme::INSTALL_TOP,
                theme::INSTALL_BOTTOM,
                theme::TEXT_INVERSE,
                true,
            );
            clicked = r.clicked();
        }
        ui.add_space(28.0);
    });
    clicked
}

/// Renders animated slide+fade toast notifications above the bottom-right dock corner.
pub fn draw_toasts(ctx: &Context, toasts: &[AppToast], now_sec: f64, reduce_animations: bool) {
    if toasts.is_empty() {
        return;
    }
    let screen = ctx.screen_rect();
    let mut base_y = screen.bottom() - 94.0;
    let mut animating = false;

    for toast in toasts.iter().rev().take(4) {
        let elapsed = (now_sec - toast.created_at_sec).max(0.0);
        let dur = toast.duration_sec.max(1.0);
        if elapsed > dur + 0.3 {
            continue;
        }

        let alpha = if reduce_animations {
            if elapsed > dur { 0.0 } else { 1.0 }
        } else if elapsed < 0.18 {
            animating = true;
            (elapsed / 0.18) as f32
        } else if elapsed > dur {
            animating = true;
            (1.0 - (elapsed - dur) / 0.25).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        if alpha <= 0.01 {
            continue;
        }

        let slide_x = if reduce_animations { 0.0 } else { (1.0 - alpha) * 20.0 };
        let (bg, fg, icon) = match toast.kind {
            NotificationKind::Success => (theme::SUCCESS_BG, theme::SUCCESS_TEXT, UiIcon::Check),
            NotificationKind::Info => (theme::INFO_BG, theme::INFO_TEXT, UiIcon::Info),
            NotificationKind::Warning => (theme::WARNING_BG, theme::WARNING_TEXT, UiIcon::Warning),
            NotificationKind::Error => (theme::ERROR_BG, theme::ERROR_TEXT, UiIcon::Warning),
        };
        let a = (alpha * 248.0) as u8;
        let card_w = 310.0_f32.min(screen.width() - 32.0);
        let card_h = 42.0;
        let pos = pos2(screen.right() - card_w - 16.0 + slide_x, base_y - card_h);

        Area::new(Id::new(("toast", toast.id)))
            .order(Order::Tooltip)
            .fixed_pos(pos)
            .interactable(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
                let p = ui.painter();
                let rad = CornerRadius::same(11);
                theme::draw_subtle_shadow(p, rect, rad, theme::pill_shadow());
                p.rect_filled(rect, rad, theme::with_alpha(theme::CARD_BG, a));
                theme::stroke_inside(p, rect, rad, Stroke::new(1.0_f32, theme::with_alpha(fg, (alpha * 70.0) as u8)));

                let badge_c = pos2(rect.left() + 22.0, rect.center().y);
                p.circle_filled(badge_c, 12.0, theme::with_alpha(bg, a));
                theme::draw_icon(p, badge_c, 12.5, icon, theme::with_alpha(fg, a));

                let g = layout_clamped(
                    p,
                    &toast.message,
                    theme::font_semibold(12.0),
                    theme::with_alpha(theme::TEXT_PRIMARY, a),
                    card_w - 48.0,
                    2,
                );
                p.galley(pos2(rect.left() + 40.0, rect.center().y - g.size().y * 0.5), g, theme::with_alpha(theme::TEXT_PRIMARY, a));
            });

        base_y -= card_h + 8.0;
    }

    if animating {
        ctx.request_repaint();
    } else if !toasts.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

#[allow(dead_code)]
fn _unused(_: Align2, _: Vec2) {}
