#![allow(dead_code)]

use egui::{
    Area, Color32, Context, CornerRadius, CursorIcon, Id, Key, Modifiers, Order, Rect,
    ResizeDirection, Sense, Stroke, StrokeKind, Ui, ViewportCommand, pos2, vec2,
};

use crate::models::{
    DownloadJob, DownloadJobState, IntegrityCheckStatus, LaunchOptions, NavSection,
    NotificationKind, format_bytes, format_eta, format_relative_time,
};
use crate::theme::{self, ThemeTextures, UiIcon};
use crate::ui::{self, ActivePopover, UiAction, UiState};

// ---------------------------------------------------------------------------
// Frameless Window Resize Handles & Crisp Outer Frame
// ---------------------------------------------------------------------------

pub fn render_resize_handles(ctx: &Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        return;
    }
    let screen = ctx.screen_rect();
    let edge = 5.0_f32;
    let corner = 12.0_f32;

    if let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) {
        let on_l = pos.x <= screen.left() + edge;
        let on_r = pos.x >= screen.right() - edge;
        let on_t = pos.y <= screen.top() + edge;
        let on_b = pos.y >= screen.bottom() - edge;

        let near_l = pos.x <= screen.left() + corner;
        let near_r = pos.x >= screen.right() - corner;
        let near_t = pos.y <= screen.top() + corner;
        let near_b = pos.y >= screen.bottom() - corner;

        let dir = if (on_l && near_t) || (on_t && near_l) {
            Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe))
        } else if (on_r && near_t) || (on_t && near_r) {
            Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw))
        } else if (on_l && near_b) || (on_b && near_l) {
            Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw))
        } else if (on_r && near_b) || (on_b && near_r) {
            Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe))
        } else if on_l {
            Some((ResizeDirection::West, CursorIcon::ResizeHorizontal))
        } else if on_r {
            Some((ResizeDirection::East, CursorIcon::ResizeHorizontal))
        } else if on_t {
            Some((ResizeDirection::North, CursorIcon::ResizeVertical))
        } else if on_b {
            Some((ResizeDirection::South, CursorIcon::ResizeVertical))
        } else {
            None
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
            }
        }
    }

    // Subtle translucent 1px window border when unmaximized so blue header hits the edge cleanly
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::new("window_border")));
    painter.rect_stroke(
        screen,
        CornerRadius::ZERO,
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0x1E, 0x29, 0x3B, 0x28)),
        StrokeKind::Inside,
    );
}

// ---------------------------------------------------------------------------
// Left Sidebar (`SidePanel::left` — call BEFORE bottom dock so castle is flush)
// ---------------------------------------------------------------------------

pub fn render_sidebar(ctx: &Context, state: &UiState<'_>, actions: &mut Vec<UiAction>) {
    let win_w = ctx.screen_rect().width();
    let sidebar_w = if win_w < 1080.0 { 192.0 } else { 210.0 };
    let update_count = state.active_update_count();
    let installed_count = state.installed_mods.len();

    let mut status_pill_rect = Rect::NOTHING;

    egui::SidePanel::left("sm64_sidebar")
        .exact_width(sidebar_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(theme::SIDEBAR_BG))
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let panel_w = full.width();
            let p = ui.painter();

            // 1. Sky Brand Header (`76px`, edge-to-edge full panel width + 2px right bridge for fractional DPI rounding)
            let header_rect = Rect::from_min_size(full.min, vec2(panel_w, 76.0));
            let header_fill = Rect::from_min_max(
                header_rect.min,
                pos2(header_rect.right() + 2.0, header_rect.bottom()),
            );
            let seam_p = p.with_clip_rect(header_fill.expand2(vec2(1.0, 0.0)));
            theme::paint_v_gradient(
                &seam_p,
                header_fill,
                CornerRadius::ZERO,
                theme::SIDEBAR_SKY_TOP,
                Color32::from_rgb(0x68, 0xB6, 0xFD),
            );
            seam_p.line_segment(
                [header_fill.left_bottom(), header_fill.right_bottom()],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x80)),
            );

            // Allow dragging frameless window from sidebar sky header
            if state.custom_chrome {
                let drag_r = ui.interact(header_rect, Id::new("sidebar_drag"), Sense::click_and_drag());
                if drag_r.drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag_r.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
                }
            }

            let brand_g = p.layout_no_wrap("SM64CoopDX".to_string(), theme::font_extrabold(14.5), theme::TEXT_INVERSE);
            let sub_g = p.layout_no_wrap("Mod Manager".to_string(), theme::font_semibold(11.5), theme::SIDEBAR_SUBTITLE);
            let text_w = brand_g.size().x.max(sub_g.size().x);
            let star_sz = 40.0;
            let gap = 10.0;
            let group_w = star_sz + gap + text_w;
            let start_x = (header_rect.center().x - group_w * 0.5).round();
            let star_rect = Rect::from_min_size(
                pos2(start_x, (header_rect.center().y - star_sz * 0.5).round()),
                vec2(star_sz, star_sz),
            );
            if let Some(star) = state.textures.app_star.as_ref() {
                egui::Image::from_texture((star.id(), star_rect.size())).paint_at(ui, star_rect);
            } else {
                theme::draw_icon(p, star_rect.center(), 32.0, UiIcon::Star, theme::STAR_GOLD);
            }

            let title_x = star_rect.right() + gap;
            let line_gap = 1.0;
            let brand_h = brand_g.size().y;
            let text_h = brand_h + line_gap + sub_g.size().y;
            let text_top = (header_rect.center().y - text_h * 0.5).round();
            p.galley(pos2(title_x, text_top), brand_g, theme::TEXT_INVERSE);
            p.galley(pos2(title_x, text_top + brand_h + line_gap), sub_g, theme::SIDEBAR_SUBTITLE);

            // 2. Decorative Castle Hills pinned flush bottom-left (rendered before status pill)
            let castle_rect = Rect::from_min_size(
                pos2(full.left(), full.bottom() - panel_w),
                vec2(panel_w, panel_w),
            );
            if let Some(castle) = state.textures.sidebar_castle.as_ref() {
                egui::Image::from_texture((castle.id(), castle_rect.size())).paint_at(ui, castle_rect);
                // Smooth cream fade overlay over the top 44% so pale image top melts into sidebar cream
                let fade_rect = Rect::from_min_size(
                    castle_rect.min,
                    vec2(castle_rect.width(), castle_rect.height() * 0.44),
                );
                theme::paint_v_gradient(
                    p,
                    fade_rect,
                    CornerRadius::ZERO,
                    theme::SIDEBAR_BG,
                    theme::with_alpha(theme::SIDEBAR_BG, 0),
                );
            }

            // 3. Navigation Items with smooth sliding blue capsule
            let nav_top = header_rect.bottom() + 14.0;
            let nav_h = 40.0;
            let nav_gap = 4.0;
            let nav_pad = 12.0;
            let nav_w = panel_w - nav_pad * 2.0;

            let active_idx = NavSection::ALL
                .iter()
                .position(|&s| s == state.active_nav)
                .unwrap_or(0) as f32;
            let anim_dur = if state.settings.reduce_animations { 0.0 } else { 0.18 };
            let anim_idx = ctx.animate_value_with_time(Id::new("nav_pill_y"), active_idx, anim_dur);
            let pill_y = nav_top + anim_idx * (nav_h + nav_gap);
            let pill_rect = Rect::from_min_size(pos2(full.left() + nav_pad, pill_y), vec2(nav_w, nav_h));
            theme::paint_v_gradient(
                p,
                pill_rect,
                CornerRadius::same(10),
                theme::NAV_ACTIVE_TOP,
                theme::NAV_ACTIVE_BOTTOM,
            );

            for (i, section) in NavSection::ALL.iter().copied().enumerate() {
                let item_rect = Rect::from_min_size(
                    pos2(full.left() + nav_pad, nav_top + (i as f32) * (nav_h + nav_gap)),
                    vec2(nav_w, nav_h),
                );
                let resp = ui.interact(item_rect, Id::new(("nav_item", i)), Sense::click());
                let is_active = section == state.active_nav;

                if !is_active && resp.hovered() {
                    p.rect_filled(item_rect, CornerRadius::same(10), theme::NAV_HOVER_BG);
                }
                if resp.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    actions.push(UiAction::Navigate(section));
                }

                let icon = match section {
                    NavSection::Library => UiIcon::Home,
                    NavSection::Discover => UiIcon::Compass,
                    NavSection::Installed => UiIcon::Box,
                    NavSection::Updates => UiIcon::Refresh,
                    NavSection::Profiles => UiIcon::Users,
                    NavSection::Settings => UiIcon::Gear,
                };
                let fg = if is_active { theme::TEXT_INVERSE } else { theme::TEXT_PRIMARY };
                let ic_col = if is_active { theme::TEXT_INVERSE } else { theme::NAV_INACTIVE_ICON };

                theme::draw_icon(p, pos2(item_rect.left() + 18.0, item_rect.center().y), 16.5, icon, ic_col);
                let label_g = p.layout_no_wrap(section.label().to_string(), theme::font_bold(13.0), fg);
                p.galley(pos2(item_rect.left() + 38.0, item_rect.center().y - label_g.size().y * 0.5), label_g, fg);

                // Count badges (Updates red badge hidden when 0!)
                let badge = match section {
                    NavSection::Installed if installed_count > 0 => {
                        Some((installed_count.to_string(), theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT))
                    }
                    NavSection::Updates if update_count > 0 => {
                        Some((update_count.to_string(), theme::UPDATES_RED, theme::TEXT_INVERSE))
                    }
                    _ => None,
                };
                if let Some((txt, bg, tfg)) = badge {
                    let final_bg = if is_active { Color32::from_rgba_unmultiplied(255, 255, 255, 220) } else { bg };
                    let final_fg = if is_active { theme::NAV_ACTIVE_TOP } else { tfg };
                    let g2 = p.layout_no_wrap(txt, theme::font_bold(10.5), final_fg);
                    let bw = (g2.size().x + 12.0).max(20.0);
                    let br = Rect::from_center_size(
                        pos2(item_rect.right() - 10.0 - bw * 0.5, item_rect.center().y),
                        vec2(bw, 19.0),
                    );
                    p.rect_filled(br, CornerRadius::same(10), final_bg);
                    p.galley(pos2(br.center().x - g2.size().x * 0.5, br.center().y - g2.size().y * 0.5), g2, final_fg);
                }
            }

            // 4. Floating Game Status Pill overlapping lower castle artwork
            let pill_rect = Rect::from_min_size(
                pos2(full.left() + 12.0, full.bottom() - 62.0),
                vec2(panel_w - 24.0, 50.0),
            );
            status_pill_rect = pill_rect;
            let status_resp = ui.interact(pill_rect, Id::new("sidebar_game_status"), Sense::click());
            let sh_rad = CornerRadius::same(12);
            theme::draw_subtle_shadow(p, pill_rect, sh_rad, theme::pill_shadow());
            let bg = if status_resp.hovered() {
                Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0xFA)
            } else {
                theme::STATUS_PILL_BG
            };
            p.rect_filled(pill_rect, sh_rad, bg);
            theme::stroke_inside(p, pill_rect, sh_rad, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0xE0, 0xE7, 0xDC, 0xD0)));

            let gs = state.game_status;
            let (dot_bg, dot_fg, dot_icon) = if gs.is_valid && gs.has_baserom {
                (theme::INSTALLED_TOP, theme::TEXT_INVERSE, UiIcon::Check)
            } else if gs.is_valid {
                (theme::UPDATE_TOP, theme::UPDATE_TEXT, UiIcon::Warning)
            } else {
                (theme::UPDATES_RED, theme::TEXT_INVERSE, UiIcon::Close)
            };
            let dot_c = pos2(pill_rect.left() + 20.0, pill_rect.center().y);
            p.circle_filled(dot_c, 12.0, dot_bg);
            theme::draw_icon(p, dot_c, 12.0, dot_icon, dot_fg);

            let version_line = if gs.is_valid {
                match gs.detected_version.as_deref() {
                    Some(v) if !v.trim().is_empty() => {
                        let v_disp = if v.starts_with('v') || v.starts_with('V') {
                            v.to_string()
                        } else {
                            format!("v{v}")
                        };
                        if gs.is_latest_version == Some(true) {
                            format!("{v_disp} (Latest)")
                        } else {
                            v_disp
                        }
                    }
                    _ => "Installed".to_string(),
                }
            } else {
                "Game not found".to_string()
            };
            let title_g = p.layout_no_wrap("SM64CoopDX".to_string(), theme::font_bold(12.2), theme::TEXT_PRIMARY);
            let ver_g = p.layout_no_wrap(version_line, theme::font_semibold(10.8), theme::TEXT_SECONDARY);
            p.galley(pos2(pill_rect.left() + 39.0, pill_rect.center().y - 14.0), title_g, theme::TEXT_PRIMARY);
            p.galley(pos2(pill_rect.left() + 39.0, pill_rect.center().y + 1.0), ver_g, theme::TEXT_SECONDARY);
            theme::draw_icon(p, pos2(pill_rect.right() - 14.0, pill_rect.center().y), 11.5, UiIcon::ChevronRight, theme::TEXT_MUTED);

            if status_resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if status_resp.clicked() {
                let open = matches!(state.active_popover, ActivePopover::SidebarGameStatus);
                actions.push(UiAction::TogglePopover(if open {
                    ActivePopover::None
                } else {
                    ActivePopover::SidebarGameStatus
                }));
            }

            // Right divider ONLY along the cream body (never cutting through the blue sky header!)
            p.line_segment(
                [pos2(full.right(), header_rect.bottom()), pos2(full.right(), (full.bottom() - panel_w).max(header_rect.bottom()))],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0x2B, 0x24, 0x1D, 0x1C)),
            );
        });

    if matches!(state.active_popover, ActivePopover::SidebarGameStatus) && status_pill_rect.is_positive() {
        render_sidebar_game_status_popover(ctx, status_pill_rect, state, actions);
    }
}

fn render_sidebar_game_status_popover(
    ctx: &Context,
    anchor: Rect,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let w = 312.0;
    let screen = ctx.screen_rect();
    let max_x = (screen.right() - w - 10.0).max(8.0);
    let pos_x = (anchor.right() + 10.0).min(max_x);
    let pos_y = anchor.bottom().min(screen.bottom() - 10.0);
    let gs = state.game_status;

    let resp = Area::new(Id::new("sidebar_game_status_popover"))
        .order(Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(pos_x, pos_y))
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    let inner_w = w - 28.0;
                    ui.set_width(inner_w);

                    // Header row
                    let (dot_bg, dot_fg, dot_icon) = if gs.is_valid && gs.has_baserom {
                        (theme::INSTALLED_TOP, theme::TEXT_INVERSE, UiIcon::Check)
                    } else if gs.is_valid {
                        (theme::UPDATE_TOP, theme::UPDATE_TEXT, UiIcon::Warning)
                    } else {
                        (theme::UPDATES_RED, theme::TEXT_INVERSE, UiIcon::Close)
                    };
                    ui.horizontal(|ui| {
                        let (dr, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                        ui.painter().circle_filled(dr.center(), 12.0, dot_bg);
                        theme::draw_icon(ui.painter(), dr.center(), 12.5, dot_icon, dot_fg);
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new("SM64CoopDX Status")
                                .font(theme::font_bold(14.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (cr, cresp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                            if cresp.hovered() {
                                ui.painter().circle_filled(cr.center(), 11.0, theme::NAV_HOVER_BG);
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            theme::draw_icon(ui.painter(), cr.center(), 10.5, UiIcon::Close, theme::TEXT_SECONDARY);
                            if cresp.on_hover_text("Close").clicked() {
                                actions.push(UiAction::TogglePopover(ActivePopover::None));
                            }
                        });
                    });

                    ui.add_space(8.0);

                    // Compact status card
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(0xF8, 0xF5, 0xF1))
                        .corner_radius(CornerRadius::same(10))
                        .stroke(Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(inner_w - 20.0);

                            // Installation
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Installation").font(theme::font_semibold(11.5)).color(theme::TEXT_SECONDARY));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let (txt, bg, fg) = if gs.is_valid {
                                        ("Valid", theme::SUCCESS_BG, theme::SUCCESS_TEXT)
                                    } else {
                                        ("Missing", theme::ERROR_BG, theme::ERROR_TEXT)
                                    };
                                    ui::draw_pill_chip(ui, txt, bg, fg, None);
                                });
                            });
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(gs.install_dir.display().to_string())
                                        .font(theme::font_mono(10.0))
                                        .color(theme::TEXT_MUTED),
                                )
                                .truncate(),
                            );

                            ui.add_space(6.0);

                            // Version vs upstream
                            let local_ver = gs.detected_version.as_deref().unwrap_or("Unknown");
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Version").font(theme::font_semibold(11.5)).color(theme::TEXT_SECONDARY));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let (lbl, col) = if state.checking_game_update {
                                        ("Checking…".to_string(), theme::INFO_TEXT)
                                    } else if let Some(up) = gs.latest_upstream_version.as_deref() {
                                        if gs.is_latest_version == Some(true) {
                                            (format!("Up to date ({up})"), theme::SUCCESS_TEXT)
                                        } else {
                                            (format!("{local_ver} → {up}"), theme::WARNING_TEXT)
                                        }
                                    } else {
                                        (format!("{local_ver} • Not checked"), theme::TEXT_MUTED)
                                    };
                                    ui.label(egui::RichText::new(lbl).font(theme::font_semibold(11.0)).color(col));
                                });
                            });

                            ui.add_space(4.0);

                            // Base ROM
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Base ROM").font(theme::font_semibold(11.5)).color(theme::TEXT_SECONDARY));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let (txt, bg, fg) = if gs.has_baserom {
                                        ("Found", theme::SUCCESS_BG, theme::SUCCESS_TEXT)
                                    } else {
                                        ("Missing", theme::ERROR_BG, theme::ERROR_TEXT)
                                    };
                                    ui::draw_pill_chip(ui, txt, bg, fg, None);
                                });
                            });
                        });

                    ui.add_space(10.0);

                    // Action buttons: Check Updates & Verify Integrity (keep popover open!)
                    let btn_gap = 8.0;
                    let btn_w = ((inner_w - btn_gap) * 0.5).floor();
                    let btn_h = 34.0;
                    let (row_rect, _) = ui.allocate_exact_size(vec2(inner_w, btn_h), Sense::hover());
                    let check_rect = Rect::from_min_size(row_rect.min, vec2(btn_w, btn_h));
                    let verify_rect = Rect::from_min_size(pos2(check_rect.right() + btn_gap, row_rect.top()), vec2(btn_w, btn_h));

                    let check_lbl = if state.checking_game_update { "Checking…" } else { "Check Updates" };
                    if ui::draw_gradient_cta_with_id(
                        ui,
                        Id::new("sidebar_pop_check_updates"),
                        check_rect,
                        check_lbl,
                        Some(UiIcon::Refresh),
                        theme::INSTALL_TOP,
                        theme::INSTALL_BOTTOM,
                        theme::TEXT_INVERSE,
                        !state.checking_game_update,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::CheckGameUpdate);
                    }

                    let verify_lbl = if state.verifying_integrity { "Verifying…" } else { "Verify Integrity" };
                    if ui::draw_gradient_cta_with_id(
                        ui,
                        Id::new("sidebar_pop_verify_integrity"),
                        verify_rect,
                        verify_lbl,
                        Some(UiIcon::Check),
                        theme::INSTALLED_TOP,
                        theme::INSTALLED_BOTTOM,
                        theme::TEXT_INVERSE,
                        !state.verifying_integrity,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::VerifyGameIntegrity);
                    }

                    // Optional integrity checklist report
                    if let Some(rep) = state.integrity_report {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let (bg, fg) = if rep.all_ok {
                                (theme::SUCCESS_BG, theme::SUCCESS_TEXT)
                            } else {
                                (theme::WARNING_BG, theme::WARNING_TEXT)
                            };
                            ui::draw_pill_chip(
                                ui,
                                &format!("{} / {} passed", rep.passed_count, rep.total_count),
                                bg,
                                fg,
                                Some(if rep.all_ok { UiIcon::Check } else { UiIcon::Warning }),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(format_relative_time(rep.checked_at))
                                        .font(theme::font_regular(10.2))
                                        .color(theme::TEXT_MUTED),
                                );
                            });
                        });
                        ui.add_space(6.0);
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(0xFA, 0xF8, 0xF5))
                            .corner_radius(CornerRadius::same(10))
                            .stroke(Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(inner_w - 16.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("integrity_items_scroll")
                                    .max_height(190.0)
                                    .show(ui, |ui| {
                                        for item in &rep.items {
                                            let (ic, col) = match item.status {
                                                IntegrityCheckStatus::Ok => (UiIcon::Check, theme::SUCCESS_TEXT),
                                                IntegrityCheckStatus::Warning => (UiIcon::Warning, theme::WARNING_TEXT),
                                                IntegrityCheckStatus::Missing => (UiIcon::Close, theme::ERROR_TEXT),
                                            };
                                            ui.horizontal_top(|ui| {
                                                let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                                theme::draw_icon(ui.painter(), ir.center(), 11.5, ic, col);
                                                ui.vertical(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(&item.label)
                                                            .font(theme::font_bold(11.3))
                                                            .color(theme::TEXT_PRIMARY),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(&item.detail)
                                                            .font(theme::font_regular(10.2))
                                                            .color(theme::TEXT_MUTED),
                                                    );
                                                });
                                            });
                                            ui.add_space(4.0);
                                        }
                                    });
                            });
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    // Bottom compact links (these close the popover)
                    let link_btn = |ui: &mut Ui, id_salt: &str, ic: UiIcon, lbl: &str| -> bool {
                        let (r, resp) = ui.allocate_exact_size(vec2((inner_w - 8.0) * 0.5, 26.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(7), theme::NAV_HOVER_BG);
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let fg = theme::TEXT_SECONDARY;
                        let g = ui.painter().layout_no_wrap(lbl.to_string(), theme::font_semibold(11.3), fg);
                        let cw = 13.0 + 5.0 + g.size().x;
                        let x0 = r.center().x - cw * 0.5;
                        theme::draw_icon(ui.painter(), pos2(x0 + 6.5, r.center().y), 12.0, ic, fg);
                        ui.painter().galley(pos2(x0 + 18.0, r.center().y - g.size().y * 0.5), g, fg);
                        let _ = id_salt;
                        resp.clicked()
                    };

                    ui.horizontal(|ui| {
                        if link_btn(ui, "open_game", UiIcon::Folder, "Open Game Folder") {
                            actions.push(UiAction::OpenFolder(gs.install_dir.clone()));
                            actions.push(UiAction::TogglePopover(ActivePopover::None));
                        }
                        if link_btn(ui, "game_settings", UiIcon::Gear, "Game Settings") {
                            actions.push(UiAction::Navigate(NavSection::Settings));
                            actions.push(UiAction::TogglePopover(ActivePopover::None));
                        }
                    });
                });
        });

    close_popover_on_escape_or_outside(ctx, &resp.response, anchor, actions);
}

// ---------------------------------------------------------------------------
// Top Bar & Continuous Sky Backdrop (rendered at top of central canvas)
// ---------------------------------------------------------------------------

pub fn render_top_bar(
    ui: &mut Ui,
    sky_height: f32,
    textures: &ThemeTextures,
    state: &mut UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let ctx = ui.ctx().clone();
    let origin = ui.cursor().min;
    let width = ui.available_width();
    let sky_rect = Rect::from_min_size(origin, vec2(width, sky_height));
    let bar_rect = Rect::from_min_size(origin, vec2(width, 56.0));

    // Reserve only the 56px top bar height so the Library hero floats right over the remaining sky band!
    let (_bar_alloc, _) = ui.allocate_exact_size(vec2(width, 56.0), Sense::hover());

    // Paint continuous sky backdrop (`sky_height` tall).
    // On secondary tabs (`sky_height <= 64.0`), avoid slicing the `?` block / hills in half:
    // paint a clean sunny blue sky gradient matching the sidebar header instead.
    let p = ui.painter();
    if sky_height <= 64.0 {
        theme::paint_v_gradient(
            p,
            sky_rect,
            CornerRadius::ZERO,
            theme::SIDEBAR_SKY_TOP,
            Color32::from_rgb(0x68, 0xB6, 0xFD),
        );
        p.line_segment(
            [sky_rect.left_bottom(), sky_rect.right_bottom()],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0xC8, 0xDF, 0xF7, 0xC0)),
        );
    } else {
        theme::paint_v_gradient(p, sky_rect, CornerRadius::ZERO, theme::TOP_SKY_TOP, theme::TOP_SKY_BOTTOM);
        if let Some(sky) = textures.hero_sky.as_ref() {
            theme::draw_cover_image_painter(
                p,
                sky_rect,
                sky,
                CornerRadius::ZERO,
                1.0,
                1.0,
                Color32::WHITE,
            );
        }
    }

    // Reserve layout positions for window controls (right), avatar, bell, game pill, search pill
    let win_ctrl_w = if state.custom_chrome { 108.0 } else { 0.0 };
    let pad_l = 16.0;
    let pad_r = if state.custom_chrome { 0.0 } else { 14.0 };

    // Drag-to-move empty sky strip behind top bar controls
    if state.custom_chrome {
        let drag_r = ui.interact(bar_rect, Id::new("topbar_drag"), Sense::click_and_drag());
        if drag_r.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag_r.double_clicked() {
            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
        }
    }

    let cy = bar_rect.center().y;
    let pill_h = 36.0;
    let pill_r = CornerRadius::same(18);

    // Game selector pill (left)
    let game_w = 162.0;
    let game_rect = Rect::from_center_size(pos2(bar_rect.left() + pad_l + game_w * 0.5, cy), vec2(game_w, pill_h));
    let game_resp = ui.interact(game_rect, Id::new("topbar_game_pill"), Sense::click());
    p.rect_filled(game_rect, pill_r, if game_resp.hovered() { theme::TOP_PILL_BG_HOVER } else { theme::TOP_PILL_BG });
    theme::stroke_inside(p, game_rect, pill_r, Stroke::new(1.0_f32, theme::TOP_PILL_BORDER));

    let emblem_rect = Rect::from_center_size(pos2(game_rect.left() + 20.0, cy), vec2(24.0, 24.0));
    if let Some(icon) = textures.game_icon.as_ref() {
        let [tw, th] = icon.size();
        let (dw, dh) = if tw > 0 && th > 0 {
            let s = (24.0 / tw as f32).min(24.0 / th as f32);
            (tw as f32 * s, th as f32 * s)
        } else {
            (24.0, 24.0)
        };
        let fit_rect = Rect::from_center_size(emblem_rect.center(), vec2(dw, dh));
        egui::Image::from_texture((icon.id(), fit_rect.size())).paint_at(ui, fit_rect);
    } else if let Some(emb) = textures.hero_emblem.as_ref() {
        egui::Image::from_texture((emb.id(), emblem_rect.size()))
            .corner_radius(CornerRadius::same(12))
            .paint_at(ui, emblem_rect);
    } else {
        p.circle_filled(emblem_rect.center(), 11.0, theme::LAUNCH_TOP);
    }
    let game_lbl = p.layout_no_wrap("SM64CoopDX".to_string(), theme::font_bold(12.8), theme::TEXT_PRIMARY);
    p.galley(pos2(emblem_rect.right() + 7.0, cy - game_lbl.size().y * 0.5), game_lbl, theme::TEXT_PRIMARY);
    theme::draw_icon(p, pos2(game_rect.right() - 14.0, cy), 11.0, UiIcon::ChevronDown, theme::TEXT_SECONDARY);
    if game_resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
    if game_resp.clicked() {
        let open = matches!(state.active_popover, ActivePopover::GameStatus);
        actions.push(UiAction::TogglePopover(if open { ActivePopover::None } else { ActivePopover::GameStatus }));
    }

    // Right-side controls anchored from right edge
    let mut rx = bar_rect.right() - pad_r;
    if state.custom_chrome {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let ctrl_y0 = bar_rect.top() + 10.0;
        let defs = [
            (UiIcon::Close, "Close", true, 0usize),
            (if maximized { UiIcon::Restore } else { UiIcon::Maximize }, if maximized { "Restore" } else { "Maximize" }, false, 1usize),
            (UiIcon::Minimize, "Minimize", false, 2usize),
        ];
        for (ic, tip, is_close, idx) in defs {
            let r = Rect::from_min_size(pos2(rx - 36.0, ctrl_y0), vec2(34.0, 30.0));
            let resp = ui.interact(r, Id::new(("win_ctrl", idx)), Sense::click());
            let fg = if resp.hovered() && is_close {
                p.rect_filled(r, CornerRadius::same(7), theme::CLOSE_HOVER_RED);
                theme::TEXT_INVERSE
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(7), Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x88));
                theme::TEXT_PRIMARY
            } else {
                p.rect_filled(r, CornerRadius::same(7), Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x4A));
                theme::TEXT_PRIMARY
            };
            theme::draw_icon(p, r.center(), 12.0, ic, fg);
            if resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.on_hover_text(tip).clicked() {
                match idx {
                    0 => ctx.send_viewport_cmd(ViewportCommand::Close),
                    1 => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    _ => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                }
            }
            rx -= 36.0;
        }
        rx -= 10.0;
    }
    let _ = win_ctrl_w;

    // Local Profile Switcher pill (56x36)
    let prof_rect = Rect::from_center_size(pos2(rx - 28.0, cy), vec2(56.0, pill_h));
    let prof_resp = ui.interact(prof_rect, Id::new("topbar_profile_pill"), Sense::click());
    p.rect_filled(prof_rect, pill_r, if prof_resp.hovered() { theme::TOP_PILL_BG_HOVER } else { theme::TOP_PILL_BG });
    theme::stroke_inside(p, prof_rect, pill_r, Stroke::new(1.0_f32, theme::TOP_PILL_BORDER));

    let av_rect = Rect::from_center_size(pos2(prof_rect.left() + 18.0, cy), vec2(26.0, 26.0));
    if let Some(emb) = textures.hero_emblem.as_ref() {
        egui::Image::from_texture((emb.id(), av_rect.size()))
            .corner_radius(CornerRadius::same(13))
            .paint_at(ui, av_rect);
    } else {
        p.circle_filled(av_rect.center(), 12.0, theme::NAV_ACTIVE_TOP);
        theme::draw_icon(p, av_rect.center(), 13.0, UiIcon::Users, theme::TEXT_INVERSE);
    }
    theme::draw_icon(p, pos2(prof_rect.right() - 11.0, cy), 10.5, UiIcon::ChevronDown, theme::TEXT_SECONDARY);
    let active_prof_name = state
        .active_profile()
        .map(|pr| pr.name.as_str())
        .unwrap_or("Default");
    if prof_resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
    if prof_resp.on_hover_text(format!("Local Profile: {active_prof_name}")).clicked() {
        let open = matches!(state.active_popover, ActivePopover::ProfileSwitcher);
        actions.push(UiAction::TogglePopover(if open { ActivePopover::None } else { ActivePopover::ProfileSwitcher }));
    }
    rx = prof_rect.left() - 8.0;

    // Notifications Bell button (36x36)
    let bell_rect = Rect::from_center_size(pos2(rx - 18.0, cy), vec2(36.0, 36.0));
    let bell_resp = ui.interact(bell_rect, Id::new("topbar_bell_btn"), Sense::click());
    p.rect_filled(bell_rect, pill_r, if bell_resp.hovered() { theme::TOP_PILL_BG_HOVER } else { theme::TOP_PILL_BG });
    theme::stroke_inside(p, bell_rect, pill_r, Stroke::new(1.0_f32, theme::TOP_PILL_BORDER));
    theme::draw_icon(p, bell_rect.center(), 16.0, UiIcon::Bell, theme::TEXT_PRIMARY);
    let unread = state.unread_notification_count();
    if unread > 0 {
        let dot = pos2(bell_rect.right() - 8.0, bell_rect.top() + 8.0);
        p.circle_filled(dot, 4.5, theme::UPDATES_RED);
        p.circle_stroke(dot, 4.5, Stroke::new(1.2_f32, theme::CARD_BG));
    }
    if bell_resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
    if bell_resp.on_hover_text("Notifications").clicked() {
        let open = matches!(state.active_popover, ActivePopover::Notifications);
        actions.push(UiAction::TogglePopover(if open { ActivePopover::None } else { ActivePopover::Notifications }));
    }
    rx = bell_rect.left() - 12.0;

    // Search pill (flex center, min 180, max 460)
    let search_left = game_rect.right() + 14.0;
    let max_avail = (rx - search_left).max(160.0);
    let search_w = max_avail.min(460.0);
    let search_rect = Rect::from_center_size(
        pos2(search_left + search_w * 0.5, cy),
        vec2(search_w, pill_h),
    );
    p.rect_filled(search_rect, pill_r, theme::TOP_PILL_BG);
    theme::stroke_inside(p, search_rect, pill_r, Stroke::new(1.0_f32, theme::TOP_PILL_BORDER));
    theme::draw_icon(p, pos2(search_rect.left() + 16.0, cy), 14.5, UiIcon::Search, theme::TEXT_SECONDARY);

    let right_slot = if !state.search_text.is_empty() { 30.0 } else { 54.0 };
    let input_rect = Rect::from_min_max(
        pos2(search_rect.left() + 34.0, search_rect.top() + 2.0),
        pos2(search_rect.right() - right_slot, search_rect.bottom() - 2.0),
    );
    let search_id = Id::new("global_search_input");
    let ctrl_k = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K) || i.consume_key(Modifiers::CTRL, Key::K));
    if ctrl_k || state.focus_search_requested {
        ctx.memory_mut(|m| m.request_focus(search_id));
    }

    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(input_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child_ui.set_clip_rect(input_rect);
    let edit_resp = child_ui.add_sized(
        input_rect.size(),
        egui::TextEdit::singleline(state.search_text)
            .id(search_id)
            .frame(false)
            .margin(egui::Margin::ZERO)
            .clip_text(true)
            .desired_width(input_rect.width())
            .vertical_align(egui::Align::Center)
            .font(theme::font_regular(12.8))
            .text_color(theme::TEXT_PRIMARY)
            .hint_text(egui::RichText::new("Search mods, creators, or tags...").color(theme::TEXT_MUTED)),
    );

    let p = ui.painter();
    if edit_resp.has_focus() {
        theme::stroke_inside(p, search_rect, pill_r, Stroke::new(1.5_f32, theme::NAV_ACTIVE_TOP));
    }
    if edit_resp.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
        actions.push(UiAction::SubmitSearch(state.search_text.trim().to_string()));
    }
    if (edit_resp.has_focus() || edit_resp.lost_focus()) && ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.search_text.clear();
        actions.push(UiAction::ClearSearch);
        edit_resp.surrender_focus();
    }

    if state.search_text.is_empty() {
        let kc_rect = Rect::from_center_size(pos2(search_rect.right() - 28.0, cy), vec2(40.0, 21.0));
        p.rect_filled(kc_rect, CornerRadius::same(6), theme::KEYCAP_BG);
        let kc_g = p.layout_no_wrap("Ctrl K".to_string(), theme::font_bold(10.0), theme::KEYCAP_TEXT);
        p.galley(pos2(kc_rect.center().x - kc_g.size().x * 0.5, kc_rect.center().y - kc_g.size().y * 0.5), kc_g, theme::KEYCAP_TEXT);
    } else {
        let clr_rect = Rect::from_center_size(pos2(search_rect.right() - 16.0, cy), vec2(22.0, 22.0));
        let clr_resp = ui.interact(clr_rect, Id::new("search_clear_btn"), Sense::click());
        if clr_resp.hovered() {
            p.circle_filled(clr_rect.center(), 10.0, theme::KEYCAP_BG);
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        theme::draw_icon(p, clr_rect.center(), 10.5, UiIcon::Close, theme::TEXT_SECONDARY);
        if clr_resp.clicked() {
            state.search_text.clear();
            actions.push(UiAction::ClearSearch);
        }
    }

    // Popovers anchored to top bar pills
    match state.active_popover {
        ActivePopover::Notifications => render_notifications_popover(&ctx, bell_rect, state, actions),
        ActivePopover::ProfileSwitcher => render_profile_popover(&ctx, prof_rect, state, actions),
        ActivePopover::GameStatus => render_game_status_popover(&ctx, game_rect, state, actions),
        _ => {}
    }
}

fn render_notifications_popover(
    ctx: &Context,
    anchor: Rect,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let w = 340.0;
    let pos = pos2((anchor.right() - w).max(8.0), anchor.bottom() + 6.0);
    let resp = Area::new(Id::new("notifications_popover"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(w - 24.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Notifications").font(theme::font_bold(14.0)).color(theme::TEXT_PRIMARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !state.notifications.is_empty() {
                                if ui.small_button("Clear").clicked() {
                                    actions.push(UiAction::ClearNotifications);
                                }
                                if state.unread_notification_count() > 0 && ui.small_button("Mark all read").clicked() {
                                    actions.push(UiAction::MarkAllNotificationsRead);
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    if state.notifications.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(16.0);
                            ui.label(egui::RichText::new("No notifications yet.").font(theme::font_regular(12.0)).color(theme::TEXT_MUTED));
                            ui.add_space(16.0);
                        });
                    } else {
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for n in state.notifications.iter().rev().take(25) {
                                let (bg, fg, ic) = match n.kind {
                                    NotificationKind::Success => (theme::SUCCESS_BG, theme::SUCCESS_TEXT, UiIcon::Check),
                                    NotificationKind::Info => (theme::INFO_BG, theme::INFO_TEXT, UiIcon::Info),
                                    NotificationKind::Warning => (theme::WARNING_BG, theme::WARNING_TEXT, UiIcon::Warning),
                                    NotificationKind::Error => (theme::ERROR_BG, theme::ERROR_TEXT, UiIcon::Warning),
                                };
                                egui::Frame::NONE
                                    .fill(if n.read { Color32::TRANSPARENT } else { Color32::from_rgb(0xF6, 0xFA, 0xFF) })
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.horizontal_top(|ui| {
                                            let (ir, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                                            ui.painter().circle_filled(ir.center(), 11.0, bg);
                                            theme::draw_icon(ui.painter(), ir.center(), 11.5, ic, fg);
                                            ui.vertical(|ui| {
                                                ui.horizontal(|ui| {
                                                    ui.label(egui::RichText::new(&n.title).font(theme::font_bold(12.0)).color(theme::TEXT_PRIMARY));
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        ui.label(egui::RichText::new(format_relative_time(n.created_at)).font(theme::font_regular(10.0)).color(theme::TEXT_MUTED));
                                                    });
                                                });
                                                ui.label(egui::RichText::new(&n.body).font(theme::font_regular(11.3)).color(theme::TEXT_SECONDARY));
                                                if n.action_folder.is_some() || n.action_resource_id.is_some() {
                                                    ui.horizontal(|ui| {
                                                        if let Some(folder) = &n.action_folder {
                                                            if ui.small_button("Open Folder").clicked() {
                                                                actions.push(UiAction::OpenFolder(folder.clone()));
                                                                actions.push(UiAction::TogglePopover(ActivePopover::None));
                                                            }
                                                        }
                                                        if let Some(rid) = n.action_resource_id {
                                                            if ui.small_button("Details").clicked() {
                                                                actions.push(UiAction::OpenModDetail(rid));
                                                                actions.push(UiAction::TogglePopover(ActivePopover::None));
                                                            }
                                                        }
                                                    });
                                                }
                                            });
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        });
                    }
                });
        });

    close_popover_on_escape_or_outside(ctx, &resp.response, anchor, actions);
}

fn render_profile_popover(
    ctx: &Context,
    anchor: Rect,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let w = 260.0;
    let pos = pos2((anchor.right() - w).max(8.0), anchor.bottom() + 6.0);
    let resp = Area::new(Id::new("profile_switcher_popover"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(w - 20.0);
                    ui.label(egui::RichText::new("Local Mod Profiles").font(theme::font_bold(13.0)).color(theme::TEXT_PRIMARY));
                    ui.add_space(6.0);

                    let draw_row = |ui: &mut Ui, id_key: &str, name: &str, subtitle: &str, is_active: bool| -> bool {
                        let (r, resp) = ui.allocate_exact_size(vec2(w - 20.0, 38.0), Sense::click());
                        if is_active {
                            ui.painter().rect_filled(r, CornerRadius::same(9), theme::INFO_BG);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(9), theme::NAV_HOVER_BG);
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let name_g = ui.painter().layout_no_wrap(name.to_string(), theme::font_bold(12.2), theme::TEXT_PRIMARY);
                        let sub_g = ui.painter().layout_no_wrap(subtitle.to_string(), theme::font_regular(10.5), theme::TEXT_MUTED);
                        ui.painter().galley(pos2(r.left() + 10.0, r.top() + 5.0), name_g, theme::TEXT_PRIMARY);
                        ui.painter().galley(pos2(r.left() + 10.0, r.top() + 20.0), sub_g, theme::TEXT_MUTED);
                        if is_active {
                            theme::draw_icon(ui.painter(), pos2(r.right() - 14.0, r.center().y), 13.0, UiIcon::Check, theme::INFO_TEXT);
                        }
                        let _ = id_key;
                        resp.clicked()
                    };

                    if state.profiles.is_empty() {
                        let enabled_now = state.installed_mods.iter().filter(|m| m.enabled).count();
                        if draw_row(ui, "current", "Current Config (sm64config.txt)", &format!("{enabled_now} enabled"), true) {
                            actions.push(UiAction::SetActiveProfile(None));
                            actions.push(UiAction::TogglePopover(ActivePopover::None));
                        }
                    } else {
                        for prof in state.profiles {
                            let active = state.settings.active_profile_id.as_deref() == Some(prof.id.as_str());
                            let total = prof.enabled_tokens.len() + prof.enabled_dynos.len();
                            if draw_row(ui, &prof.id, &prof.name, &format!("{total} enabled"), active) {
                                actions.push(UiAction::SetActiveProfile(Some(prof.id.clone())));
                                actions.push(UiAction::TogglePopover(ActivePopover::None));
                            }
                        }
                    }

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    let (btn_r, _) = ui.allocate_exact_size(vec2(w - 20.0, 30.0), Sense::hover());
                    if ui::draw_gradient_cta(ui, btn_r, "Manage Profiles", Some(UiIcon::Users), theme::INSTALL_TOP, theme::INSTALL_BOTTOM, theme::TEXT_INVERSE, true).clicked() {
                        actions.push(UiAction::Navigate(NavSection::Profiles));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                });
        });

    close_popover_on_escape_or_outside(ctx, &resp.response, anchor, actions);
}

fn render_game_status_popover(
    ctx: &Context,
    anchor: Rect,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let w = 290.0;
    let screen = ctx.screen_rect();
    let x = anchor.left().clamp(8.0, screen.right() - w - 8.0);
    let y = anchor.bottom() + 6.0;
    let gs = state.game_status;

    let resp = Area::new(Id::new("game_status_popover"))
        .order(Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(w - 24.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("SM64CoopDX Installation").font(theme::font_bold(13.2)).color(theme::TEXT_PRIMARY));
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(gs.install_dir.display().to_string())
                            .font(theme::font_mono(10.5))
                            .color(theme::TEXT_MUTED),
                    );
                    if let Some(v) = gs.detected_version.as_deref() {
                        ui.label(egui::RichText::new(format!("Version: {v}")).font(theme::font_semibold(11.5)).color(theme::TEXT_SECONDARY));
                    }
                    if let Some(err) = gs.validation_error.as_deref() {
                        ui.label(egui::RichText::new(err).font(theme::font_regular(11.2)).color(theme::ERROR_TEXT));
                    }
                    ui.add_space(8.0);

                    let item = |ui: &mut Ui, ic: UiIcon, lbl: &str| -> bool {
                        let (r, resp) = ui.allocate_exact_size(vec2(w - 24.0, 28.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(7), theme::NAV_HOVER_BG);
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        theme::draw_icon(ui.painter(), pos2(r.left() + 14.0, r.center().y), 13.5, ic, theme::TEXT_SECONDARY);
                        let g = ui.painter().layout_no_wrap(lbl.to_string(), theme::font_semibold(12.0), theme::TEXT_PRIMARY);
                        ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y * 0.5), g, theme::TEXT_PRIMARY);
                        resp.clicked()
                    };

                    if gs.is_valid && item(ui, UiIcon::Play, "Launch Game") {
                        actions.push(UiAction::LaunchGame(LaunchOptions::default()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if item(ui, UiIcon::Folder, "Open Game Folder") {
                        actions.push(UiAction::OpenFolder(gs.install_dir.clone()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if item(ui, UiIcon::Folder, "Open Active Mods Folder") {
                        actions.push(UiAction::OpenFolder(gs.effective_install_mods_dir.clone()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if item(ui, UiIcon::Refresh, "Rescan Game") {
                        actions.push(UiAction::RescanGame);
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if item(ui, UiIcon::Gear, "Game Settings") {
                        actions.push(UiAction::Navigate(NavSection::Settings));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                });
        });

    close_popover_on_escape_or_outside(ctx, &resp.response, anchor, actions);
}

fn close_popover_on_escape_or_outside(
    ctx: &Context,
    popover_resp: &egui::Response,
    anchor: Rect,
    actions: &mut Vec<UiAction>,
) {
    let escape_pressed = ctx.input(|i| i.key_pressed(Key::Escape));
    let clicked_outside = popover_resp.clicked_elsewhere()
        && !ctx.input(|i| {
            i.pointer.any_pressed()
                && anchor.contains(i.pointer.interact_pos().unwrap_or(pos2(-999.0, -999.0)))
        });
    if escape_pressed || clicked_outside {
        actions.push(UiAction::TogglePopover(ActivePopover::None));
    }
}

// ---------------------------------------------------------------------------
// Bottom Docked Activity & Queue Bar (spans main canvas width only!)
// ---------------------------------------------------------------------------

pub fn render_bottom_dock(ctx: &Context, state: &UiState<'_>, actions: &mut Vec<UiAction>) {
    let active_jobs: Vec<&DownloadJob> = state
        .jobs
        .iter()
        .filter(|j| matches!(j.state, DownloadJobState::Resolving | DownloadJobState::Downloading | DownloadJobState::Extracting | DownloadJobState::Paused))
        .collect();
    let queued_jobs: Vec<&DownloadJob> = state
        .jobs
        .iter()
        .filter(|j| matches!(j.state, DownloadJobState::Queued))
        .collect();
    let failed_jobs: Vec<&DownloadJob> = state
        .jobs
        .iter()
        .filter(|j| matches!(j.state, DownloadJobState::Failed(_)))
        .collect();

    let expanded = !active_jobs.is_empty() || !queued_jobs.is_empty() || !failed_jobs.is_empty();
    let dock_h = if expanded { 82.0 } else { 36.0 };

    egui::TopBottomPanel::bottom("sm64_bottom_dock")
        .exact_height(dock_h)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(theme::DOCK_BG))
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter();
            p.line_segment([full.left_top(), full.right_top()], Stroke::new(1.0_f32, theme::DOCK_BORDER));

            if !expanded {
                let dot_c = pos2(full.left() + 20.0, full.center().y);
                p.circle_filled(dot_c, 3.5, theme::INSTALLED_TOP);
                let g = p.layout_no_wrap(
                    "Ready  •  No active downloads".to_string(),
                    theme::font_semibold(11.5),
                    theme::TEXT_MUTED,
                );
                p.galley(pos2(dot_c.x + 10.0, full.center().y - g.size().y * 0.5), g, theme::TEXT_MUTED);

                let q_rect = Rect::from_center_size(pos2(full.right() - 62.0, full.center().y), vec2(96.0, 24.0));
                let q_resp = ui.interact(q_rect, Id::new("dock_idle_queue_btn"), Sense::click());
                p.rect_filled(q_rect, CornerRadius::same(12), if q_resp.hovered() { theme::ICON_BTN_HOVER } else { theme::CARD_BG });
                theme::stroke_inside(p, q_rect, CornerRadius::same(12), Stroke::new(1.0_f32, theme::DOCK_CARD_BORDER));
                let pending = active_jobs.len() + queued_jobs.len();
                let q_lbl = format!("Queue ({pending})");
                let qg = p.layout_no_wrap(q_lbl, theme::font_bold(11.0), theme::TEXT_SECONDARY);
                p.galley(pos2(q_rect.center().x - qg.size().x * 0.5, q_rect.center().y - qg.size().y * 0.5), qg, theme::TEXT_SECONDARY);
                if q_resp.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                let tip = if state.jobs.is_empty() { "Open download queue" } else { "View download history" };
                if q_resp.on_hover_text(tip).clicked() {
                    let open = matches!(state.active_popover, ActivePopover::QueueDrawer);
                    actions.push(UiAction::TogglePopover(if open { ActivePopover::None } else { ActivePopover::QueueDrawer }));
                }
                if matches!(state.active_popover, ActivePopover::QueueDrawer) {
                    render_queue_popover(ctx, q_rect, state, actions);
                }
                return;
            }

            // Expanded 82px bar matching reference image
            let pad_x = 14.0;
            let queue_w = if full.width() >= 900.0 { 290.0 } else { 220.0 };
            let gap = 12.0;
            let act_w = (full.width() - pad_x * 2.0 - queue_w - gap).max(260.0);

            let act_rect = Rect::from_min_size(pos2(full.left() + pad_x, full.top() + 8.0), vec2(act_w, 66.0));
            let queue_rect = Rect::from_min_size(pos2(act_rect.right() + gap, full.top() + 8.0), vec2(queue_w, 66.0));

            let card_r = CornerRadius::same(14);
            // Left Activity card
            theme::draw_subtle_shadow(p, act_rect, card_r, theme::card_shadow());
            p.rect_filled(act_rect, card_r, theme::CARD_BG);
            theme::stroke_inside(p, act_rect, card_r, Stroke::new(1.0_f32, theme::DOCK_CARD_BORDER));

            theme::draw_icon(p, pos2(act_rect.left() + 18.0, act_rect.top() + 14.0), 13.0, UiIcon::Activity, theme::INFO_TEXT);
            let hdr_g = p.layout_no_wrap("Activity".to_string(), theme::font_bold(11.5), theme::TEXT_PRIMARY);
            p.galley(pos2(act_rect.left() + 30.0, act_rect.top() + 6.5), hdr_g, theme::TEXT_PRIMARY);
            let counts_str = if !failed_jobs.is_empty() && active_jobs.is_empty() {
                format!("•  {} failed, {} queued", failed_jobs.len(), queued_jobs.len())
            } else {
                format!("•  {} active, {} queued", active_jobs.len(), queued_jobs.len())
            };
            let cg = p.layout_no_wrap(counts_str, theme::font_regular(11.0), theme::TEXT_MUTED);
            p.galley(pos2(act_rect.left() + 84.0, act_rect.top() + 7.0), cg, theme::TEXT_MUTED);

            // Pick primary job to spotlight in Activity card
            let primary = active_jobs
                .first()
                .copied()
                .or_else(|| queued_jobs.first().copied())
                .or_else(|| failed_jobs.first().copied());

            if let Some(job) = primary {
                let thumb_rect = Rect::from_min_size(pos2(act_rect.left() + 12.0, act_rect.top() + 24.0), vec2(36.0, 34.0));
                let tex = ui::get_or_request_thumb(state.thumb_textures, job.icon_url.as_deref(), actions)
                    .or(state.textures.placeholder_thumb.as_ref());
                if let Some(t) = tex {
                    theme::draw_cover_image_painter(p, thumb_rect, t, CornerRadius::same(7), 1.0, 0.5, Color32::WHITE);
                } else {
                    p.rect_filled(thumb_rect, CornerRadius::same(7), theme::INFO_BG);
                }

                // Action buttons on right (`28x28`)
                let mut bx = act_rect.right() - 10.0;
                let by = act_rect.top() + 26.0;
                let icon_btn = |ui: &mut Ui, id: Id, pos_r: Rect, ic: UiIcon, is_danger: bool, tip: &str| -> bool {
                    let resp = ui.interact(pos_r, id, Sense::click());
                    let (bg, fg) = if resp.hovered() && is_danger {
                        (theme::ERROR_BG, theme::ERROR_TEXT)
                    } else if resp.hovered() {
                        (theme::ICON_BTN_HOVER, theme::ICON_BTN_FG)
                    } else {
                        (theme::ICON_BTN_BG, theme::ICON_BTN_FG)
                    };
                    ui.painter().rect_filled(pos_r, CornerRadius::same(8), bg);
                    theme::draw_icon(ui.painter(), pos_r.center(), 12.5, ic, fg);
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    resp.on_hover_text(tip).clicked()
                };

                if !job.state.is_terminal() {
                    let cancel_r = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
                    if icon_btn(ui, Id::new(("dock_cancel", job.job_id)), cancel_r, UiIcon::Close, true, "Cancel download") {
                        actions.push(UiAction::CancelJob(job.job_id));
                    }
                    bx -= 34.0;
                }
                if matches!(job.state, DownloadJobState::Failed(_) | DownloadJobState::Cancelled) {
                    let retry_r = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
                    if icon_btn(ui, Id::new(("dock_retry", job.job_id)), retry_r, UiIcon::Refresh, false, "Retry download") {
                        actions.push(UiAction::RetryJob(job.job_id));
                    }
                    bx -= 34.0;
                }
                // Pause/Resume ONLY rendered when HTTP Range resume is genuinely supported!
                if job.supports_range && matches!(job.state, DownloadJobState::Downloading | DownloadJobState::Paused) {
                    let is_paused = matches!(job.state, DownloadJobState::Paused);
                    let pr = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
                    let ic = if is_paused { UiIcon::Play } else { UiIcon::Pause };
                    let tip = if is_paused { "Resume download" } else { "Pause download" };
                    if icon_btn(ui, Id::new(("dock_pause", job.job_id)), pr, ic, false, tip) {
                        actions.push(if is_paused {
                            UiAction::ResumeJob(job.job_id)
                        } else {
                            UiAction::PauseJob(job.job_id)
                        });
                    }
                    bx -= 34.0;
                }

                let text_x = thumb_rect.right() + 10.0;
                let text_right = bx - 8.0;
                let text_w = (text_right - text_x).max(80.0);
                let p = ui.painter();

                let title_line = match job.version.as_deref() {
                    Some(v) if !v.is_empty() => format!("{}  {}", job.title, v),
                    _ => job.title.clone(),
                };
                let mut t_job = egui::text::LayoutJob::single_section(
                    title_line,
                    egui::TextFormat::simple(theme::font_bold(12.2), theme::TEXT_PRIMARY),
                );
                t_job.wrap.max_width = text_w;
                t_job.wrap.max_rows = 1;
                t_job.wrap.overflow_character = Some('…');
                let tg = p.layout_job(t_job);
                p.galley(pos2(text_x, act_rect.top() + 23.0), tg, theme::TEXT_PRIMARY);

                let (status_str, raw_pct, indet, right_meta) = match &job.state {
                    DownloadJobState::Queued => ("Queued…".to_string(), 0.0, false, String::new()),
                    DownloadJobState::Resolving => ("Resolving download…".to_string(), 0.0, true, String::new()),
                    DownloadJobState::Extracting => ("Extracting archive…".to_string(), 0.0, true, String::new()),
                    DownloadJobState::Paused => {
                        let p_val = job.total_bytes.filter(|&t| t > 0).map(|t| (job.downloaded_bytes as f64 / t as f64) as f32).unwrap_or(0.0);
                        ("Paused".to_string(), p_val, false, format_bytes(job.downloaded_bytes))
                    }
                    DownloadJobState::Failed(err) => (format!("Failed: {err}"), 0.0, false, String::new()),
                    DownloadJobState::Downloading => match job.total_bytes.filter(|&t| t > 0) {
                        Some(t) => {
                            let pct = (job.downloaded_bytes as f64 / t as f64).clamp(0.0, 1.0) as f32;
                            let s = format!("Downloading… {} / {} ({}%)", format_bytes(job.downloaded_bytes), format_bytes(t), (pct * 100.0).round() as u32);
                            let spd = if job.speed_bps > 1.0 {
                                match job.eta_seconds {
                                    Some(eta) => format!("{}/s • {} left", format_bytes(job.speed_bps as u64), format_eta(eta)),
                                    None => format!("{}/s", format_bytes(job.speed_bps as u64)),
                                }
                            } else {
                                String::new()
                            };
                            (s, pct, false, spd)
                        }
                        None => (
                            format!("Downloading… {}", format_bytes(job.downloaded_bytes)),
                            0.0,
                            true,
                            if job.speed_bps > 1.0 { format!("{}/s", format_bytes(job.speed_bps as u64)) } else { String::new() },
                        ),
                    },
                    _ => (String::new(), 1.0, false, String::new()),
                };

                let sg_col = if matches!(job.state, DownloadJobState::Failed(_)) {
                    theme::ERROR_TEXT
                } else {
                    theme::TEXT_SECONDARY
                };
                let mut sg_job = egui::text::LayoutJob::single_section(status_str, egui::TextFormat::simple(theme::font_regular(11.0), sg_col));
                sg_job.wrap.max_width = (text_w - if right_meta.is_empty() { 0.0 } else { 115.0 }).max(40.0);
                sg_job.wrap.max_rows = 1;
                sg_job.wrap.overflow_character = Some('…');
                let sg = p.layout_job(sg_job);
                p.galley(pos2(text_x, act_rect.top() + 39.0), sg, sg_col);

                if !right_meta.is_empty() {
                    let mg = p.layout_no_wrap(right_meta, theme::font_semibold(10.8), theme::TEXT_SECONDARY);
                    p.galley(pos2(text_right - mg.size().x, act_rect.top() + 39.5), mg, theme::TEXT_SECONDARY);
                }

                // Smooth exponential progress bar lerp
                let anim_pct = if state.settings.reduce_animations || indet {
                    raw_pct
                } else {
                    ctx.animate_value_with_time(Id::new(("dock_prog", job.job_id)), raw_pct, 0.14)
                };
                let bar_rect = Rect::from_min_max(pos2(text_x, act_rect.bottom() - 10.0), pos2(text_right, act_rect.bottom() - 4.0));
                if matches!(job.state, DownloadJobState::Failed(_)) {
                    p.rect_filled(bar_rect, CornerRadius::same(3), theme::ERROR_BG);
                } else {
                    theme::paint_progress_bar(p, bar_rect, anim_pct, indet, state.now_sec);
                }
            }

            // Right Queue card (clickable to open Queue popover)
            let p = ui.painter();
            let q_resp = ui.interact(queue_rect, Id::new("dock_queue_card"), Sense::click());
            theme::draw_subtle_shadow(p, queue_rect, card_r, theme::card_shadow());
            p.rect_filled(queue_rect, card_r, theme::CARD_BG);
            theme::stroke_inside(
                p,
                queue_rect,
                card_r,
                Stroke::new(1.0_f32, if q_resp.hovered() { theme::CARD_BORDER_HOVER } else { theme::DOCK_CARD_BORDER }),
            );
            if q_resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if q_resp.clicked() {
                let open = matches!(state.active_popover, ActivePopover::QueueDrawer);
                actions.push(UiAction::TogglePopover(if open { ActivePopover::None } else { ActivePopover::QueueDrawer }));
            }

            theme::draw_icon(p, pos2(queue_rect.left() + 18.0, queue_rect.top() + 14.0), 12.5, UiIcon::Layers, theme::TEXT_SECONDARY);
            let qh = format!("Queue ({})", active_jobs.len() + queued_jobs.len());
            let qhg = p.layout_no_wrap(qh, theme::font_bold(11.5), theme::TEXT_PRIMARY);
            p.galley(pos2(queue_rect.left() + 30.0, queue_rect.top() + 6.5), qhg, theme::TEXT_PRIMARY);

            for (idx, qj) in queued_jobs.iter().take(2).enumerate() {
                let ry = queue_rect.top() + 26.0 + (idx as f32) * 19.0;
                let tr = Rect::from_min_size(pos2(queue_rect.left() + 12.0, ry), vec2(17.0, 15.0));
                let qt = ui::get_or_request_thumb(state.thumb_textures, qj.icon_url.as_deref(), actions)
                    .or(state.textures.placeholder_thumb.as_ref());
                if let Some(t) = qt {
                    theme::draw_cover_image_painter(p, tr, t, CornerRadius::same(4), 1.0, 0.5, Color32::WHITE);
                } else {
                    p.rect_filled(tr, CornerRadius::same(4), theme::PROGRESS_TRACK);
                }
                let mut qjob = egui::text::LayoutJob::single_section(qj.title.clone(), egui::TextFormat::simple(theme::font_semibold(10.8), theme::TEXT_PRIMARY));
                qjob.wrap.max_width = queue_rect.width() - 96.0;
                qjob.wrap.max_rows = 1;
                qjob.wrap.overflow_character = Some('…');
                let qtg = p.layout_job(qjob);
                p.galley(pos2(tr.right() + 7.0, ry + 0.5), qtg, theme::TEXT_PRIMARY);

                let qst = p.layout_no_wrap("Queued".to_string(), theme::font_regular(10.2), theme::TEXT_MUTED);
                p.galley(pos2(queue_rect.right() - 10.0 - qst.size().x, ry + 1.0), qst, theme::TEXT_MUTED);
            }

            if queued_jobs.is_empty() {
                let empty_g = p.layout_no_wrap(
                    if failed_jobs.is_empty() { "No other queued items" } else { "Click to view details" }.to_string(),
                    theme::font_regular(11.0),
                    theme::TEXT_MUTED,
                );
                p.galley(pos2(queue_rect.left() + 14.0, queue_rect.top() + 34.0), empty_g, theme::TEXT_MUTED);
            }

            if matches!(state.active_popover, ActivePopover::QueueDrawer) {
                render_queue_popover(ctx, queue_rect, state, actions);
            }

            // Keep smooth shimmer animation alive when active jobs run
            if !active_jobs.is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        });
}

fn render_queue_popover(
    ctx: &Context,
    anchor: Rect,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let w = 380.0;
    let h_est = 280.0;
    let x = (anchor.right() - w).max(8.0);
    let y = (anchor.top() - h_est - 8.0).max(60.0);

    let resp = Area::new(Id::new("queue_drawer_popover"))
        .order(Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(w - 24.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Download Queue").font(theme::font_bold(14.0)).color(theme::TEXT_PRIMARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if state.jobs.iter().any(|j| j.state.is_terminal()) && ui.small_button("Clear Finished").clicked() {
                                actions.push(UiAction::ClearFinishedJobs);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    if state.jobs.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(16.0);
                            ui.label(egui::RichText::new("Queue is empty.").font(theme::font_regular(12.0)).color(theme::TEXT_MUTED));
                            ui.add_space(16.0);
                        });
                    } else {
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for j in state.jobs.iter().rev() {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(w - 110.0);
                                        ui.label(egui::RichText::new(&j.title).font(theme::font_bold(12.0)).color(theme::TEXT_PRIMARY));
                                        let st_txt = match &j.state {
                                            DownloadJobState::Queued => "Queued".to_string(),
                                            DownloadJobState::Resolving => "Resolving…".to_string(),
                                            DownloadJobState::Downloading => format!("Downloading {}", format_bytes(j.downloaded_bytes)),
                                            DownloadJobState::Paused => "Paused".to_string(),
                                            DownloadJobState::Extracting => "Extracting…".to_string(),
                                            DownloadJobState::Completed => "Completed".to_string(),
                                            DownloadJobState::Cancelled => "Cancelled".to_string(),
                                            DownloadJobState::Failed(e) => format!("Failed: {e}"),
                                        };
                                        let st_col = match j.state {
                                            DownloadJobState::Completed => theme::SUCCESS_TEXT,
                                            DownloadJobState::Failed(_) => theme::ERROR_TEXT,
                                            _ => theme::TEXT_SECONDARY,
                                        };
                                        ui.label(egui::RichText::new(st_txt).font(theme::font_regular(10.8)).color(st_col));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if !j.state.is_terminal() && ui.small_button("×").on_hover_text("Cancel").clicked() {
                                            actions.push(UiAction::CancelJob(j.job_id));
                                        }
                                        if j.supports_range && matches!(j.state, DownloadJobState::Downloading | DownloadJobState::Paused) {
                                            let is_paused = matches!(j.state, DownloadJobState::Paused);
                                            let lbl = if is_paused { "▶" } else { "⏸" };
                                            let tip = if is_paused { "Resume" } else { "Pause" };
                                            if ui.small_button(lbl).on_hover_text(tip).clicked() {
                                                actions.push(if is_paused {
                                                    UiAction::ResumeJob(j.job_id)
                                                } else {
                                                    UiAction::PauseJob(j.job_id)
                                                });
                                            }
                                        }
                                        if matches!(j.state, DownloadJobState::Failed(_) | DownloadJobState::Cancelled) && ui.small_button("↻").on_hover_text("Retry").clicked() {
                                            actions.push(UiAction::RetryJob(j.job_id));
                                        }
                                    });
                                });
                                ui.add_space(4.0);
                            }
                        });
                    }
                });
        });

    close_popover_on_escape_or_outside(ctx, &resp.response, anchor, actions);
}
