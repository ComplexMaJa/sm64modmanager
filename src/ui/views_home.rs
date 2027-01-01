#![allow(dead_code)]

use std::time::Duration;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, ComboBox, CornerRadius, CursorIcon, Id, Layout, Painter, Rect, Sense, Stroke,
    Ui, pos2, vec2,
};

use crate::models::{
    CategoryInfo, DownloadJobState, DownloadModeHint, NavSection, SortOrder, ViewMode,
    catalogue_categories, format_count, strip_sm64_color_codes,
};
use crate::theme::{self, UiIcon};
use crate::ui::{self, ActivePopover, UiAction, UiState};

// ---------------------------------------------------------------------------
// Public Entrypoints
// ---------------------------------------------------------------------------

pub fn render_library_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let avail_w = ui.available_width();
    let pad_x = 16.0;
    let content_w = (avail_w - pad_x * 2.0).max(320.0);

    // Hero floating cream card sits inside the 148px sky band right below the 56px top bar,
    // leaving the right ~30% open so the `?` block, gold coins, and hills shine through.
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(pad_x);
        let hero_w = if content_w >= 820.0 {
            (content_w * 0.69).clamp(540.0, 740.0)
        } else {
            content_w
        };
        render_hero_card(ui, hero_w, 122.0, state, actions);
    });
    ui.add_space(16.0);

    // Main scrollable cream canvas below the 204px sky backdrop.
    egui::ScrollArea::vertical()
        .id_salt("library_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(10.0);
            let scroll_w = (ui.available_width() - pad_x * 2.0).max(320.0);

            // Featured Mod Carousel Banner (collapses cleanly when empty & not loading)
            if !state.featured_mods.is_empty() || state.featured_loading {
                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    render_featured_banner(ui, scroll_w, 142.0, state, actions);
                });
                ui.add_space(12.0);
            }

            // Browse Mods Toolbar
            ui.horizontal(|ui| {
                ui.add_space(pad_x);
                render_browse_toolbar(ui, scroll_w, state, actions);
            });
            ui.add_space(10.0);

            // Responsive Mod Card Grid / List
            ui.horizontal(|ui| {
                ui.add_space(pad_x);
                ui.vertical(|ui| {
                    ui.set_width(scroll_w);
                    render_catalogue_items(ui, scroll_w, state, actions, true);
                });
            });

            // Footer link to Discover
            if state.catalogue_page.is_some() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    let (btn_r, _) = ui.allocate_exact_size(vec2(198.0, 34.0), Sense::hover());
                    let resp = ui.interact(btn_r, Id::new("lib_see_all_discover"), Sense::click());
                    let bg = if resp.hovered() {
                        theme::NEUTRAL_BTN_HOVER
                    } else {
                        theme::CARD_BG
                    };
                    let p = ui.painter();
                    let rad = CornerRadius::same(17);
                    theme::draw_subtle_shadow(p, btn_r, rad, theme::card_shadow());
                    p.rect_filled(btn_r, rad, bg);
                    theme::stroke_inside(
                        p,
                        btn_r,
                        rad,
                        Stroke::new(
                            1.0_f32,
                            if resp.hovered() {
                                theme::CARD_BORDER_HOVER
                            } else {
                                theme::CARD_BORDER
                            },
                        ),
                    );
                    let fg = if resp.hovered() {
                        theme::LINK_BLUE
                    } else {
                        theme::TEXT_PRIMARY
                    };
                    let g = p.layout_no_wrap(
                        "See all in Discover".to_string(),
                        theme::font_bold(12.2),
                        fg,
                    );
                    let tw = g.size().x + 18.0;
                    let tx = btn_r.center().x - tw * 0.5;
                    p.galley(pos2(tx, btn_r.center().y - g.size().y * 0.5), g, fg);
                    theme::draw_icon(
                        p,
                        pos2(tx + tw - 6.0, btn_r.center().y),
                        12.0,
                        UiIcon::ArrowRight,
                        fg,
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        actions.push(UiAction::Navigate(NavSection::Discover));
                    }
                });
            }

            ui.add_space(18.0);
        });
}

pub fn render_discover_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let pad_x = 18.0;
    egui::ScrollArea::vertical()
        .id_salt("discover_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let content_w = (ui.available_width() - pad_x * 2.0).max(320.0);
            ui.add_space(14.0);

            ui.horizontal(|ui| {
                ui.add_space(pad_x);
                ui.vertical(|ui| {
                    ui.set_width(content_w);

                    // Header row
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                        theme::draw_icon(ui.painter(), ir.center(), 19.0, UiIcon::Compass, theme::INSTALL_TOP);
                        ui.label(
                            egui::RichText::new("Discover Mods")
                                .font(theme::font_extrabold(20.0))
                                .color(theme::TEXT_PRIMARY),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            render_view_mode_toggle(ui, state, actions);
                            if state.catalogue_loading && state.catalogue_page.is_some() {
                                ui::draw_pill_chip(
                                    ui,
                                    "Refreshing…",
                                    theme::INFO_BG,
                                    theme::INFO_TEXT,
                                    Some(UiIcon::Refresh),
                                );
                            }
                        });
                    });

                    ui.add_space(10.0);

                    // Search & Filters Card
                    egui::Frame::NONE
                        .fill(theme::CARD_BG)
                        .corner_radius(CornerRadius::same(14))
                        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                        .shadow(theme::card_shadow())
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let row_inner_w = (content_w - 24.0).max(260.0);
                            ui.set_width(row_inner_w);

                            let has_filters = state.query.category_id.is_some()
                                || !state.query.keywords.trim().is_empty()
                                || state.query.featured_only
                                || state.query.sort != SortOrder::Popular
                                || state.query.creator.is_some();

                            // Reserve exact widths for fixed controls so the search pill NEVER clips or overlaps
                            // (Category ~198 + Sort ~168 + Featured 100 + optional Reset 88 + spacing gaps)
                            let fixed_controls_w = 198.0
                                + 168.0
                                + 100.0
                                + if has_filters { 88.0 } else { 0.0 }
                                + if has_filters { 56.0 } else { 44.0 };
                            let search_w = (row_inner_w - fixed_controls_w).clamp(140.0, 380.0);

                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(10.0, 6.0);

                                // Strictly clipped inline search pill synced with state.search_text
                                let (pill_rect, _) = ui.allocate_exact_size(vec2(search_w, 32.0), Sense::hover());
                                ui.painter().rect_filled(pill_rect, CornerRadius::same(9), Color32::from_rgb(0xF6, 0xF3, 0xEF));
                                theme::stroke_inside(
                                    ui.painter(),
                                    pill_rect,
                                    CornerRadius::same(9),
                                    Stroke::new(1.0_f32, theme::CARD_BORDER),
                                );
                                theme::draw_icon(
                                    ui.painter(),
                                    pos2(pill_rect.left() + 14.0, pill_rect.center().y),
                                    13.0,
                                    UiIcon::Search,
                                    theme::TEXT_MUTED,
                                );

                                let right_pad = if state.search_text.is_empty() { 10.0 } else { 28.0 };
                                let edit_rect = Rect::from_min_max(
                                    pos2(pill_rect.left() + 26.0, pill_rect.top() + 1.0),
                                    pos2(pill_rect.right() - right_pad, pill_rect.bottom() - 1.0),
                                );

                                let mut child_ui = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(edit_rect)
                                        .layout(Layout::left_to_right(Align::Center)),
                                );
                                child_ui.set_clip_rect(edit_rect);
                                let edit = child_ui.add_sized(
                                    edit_rect.size(),
                                    egui::TextEdit::singleline(state.search_text)
                                        .id(Id::new("discover_search_input"))
                                        .desired_width(edit_rect.width().max(40.0))
                                        .frame(false)
                                        .margin(egui::Margin::ZERO)
                                        .vertical_align(Align::Center)
                                        .clip_text(true)
                                        .font(theme::font_regular(12.2))
                                        .text_color(theme::TEXT_PRIMARY)
                                        .hint_text(
                                            egui::RichText::new("Search mods…")
                                                .color(theme::TEXT_MUTED),
                                        ),
                                );
                                if edit.has_focus() {
                                    theme::stroke_inside(
                                        ui.painter(),
                                        pill_rect,
                                        CornerRadius::same(9),
                                        Stroke::new(1.4_f32, theme::NAV_ACTIVE_TOP),
                                    );
                                }
                                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    actions.push(UiAction::SubmitSearch(state.search_text.trim().to_string()));
                                }
                                if (edit.has_focus() || edit.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                                {
                                    state.search_text.clear();
                                    actions.push(UiAction::ClearSearch);
                                }

                                if !state.search_text.is_empty() {
                                    let cr = Rect::from_center_size(
                                        pos2(pill_rect.right() - 14.0, pill_rect.center().y),
                                        vec2(18.0, 18.0),
                                    );
                                    let cresp = ui.interact(cr, Id::new("discover_search_clear"), Sense::click());
                                    if cresp.hovered() {
                                        ui.painter().circle_filled(cr.center(), 8.5, theme::NEUTRAL_BTN_HOVER);
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    theme::draw_icon(ui.painter(), cr.center(), 9.0, UiIcon::Close, theme::TEXT_SECONDARY);
                                    if cresp.clicked() {
                                        state.search_text.clear();
                                        actions.push(UiAction::ClearSearch);
                                    }
                                }

                                // Guaranteed crisp gap before Category dropdown
                                ui.add_space(4.0);

                                // Category dropdown (all 18 real categories, grouped)
                                render_category_dropdown(ui, "discover_category_combo", state.query.category_id, actions);

                                // Sort dropdown
                                render_sort_dropdown(ui, "discover_sort_combo", state.query.sort, actions);

                                // Featured Only toggle pill
                                let feat_on = state.query.featured_only;
                                let (fr, fresp) = ui.allocate_exact_size(vec2(100.0, 32.0), Sense::click());
                                let fbg = if feat_on {
                                    theme::FEATURED_PILL_BG
                                } else if fresp.hovered() {
                                    theme::NAV_HOVER_BG
                                } else {
                                    theme::CARD_BG
                                };
                                let ffg = if feat_on {
                                    theme::FEATURED_PILL_TEXT
                                } else {
                                    theme::TEXT_SECONDARY
                                };
                                ui.painter().rect_filled(fr, CornerRadius::same(9), fbg);
                                theme::stroke_inside(
                                    ui.painter(),
                                    fr,
                                    CornerRadius::same(9),
                                    Stroke::new(
                                        1.0_f32,
                                        if feat_on { theme::STAR_GOLD } else { theme::CARD_BORDER },
                                    ),
                                );
                                theme::draw_icon(
                                    ui.painter(),
                                    pos2(fr.left() + 14.0, fr.center().y),
                                    11.5,
                                    UiIcon::Star,
                                    if feat_on { theme::FEATURED_PILL_TEXT } else { theme::STAR_GOLD },
                                );
                                let fg_g = ui.painter().layout_no_wrap(
                                    "Featured".to_string(),
                                    theme::font_semibold(12.0),
                                    ffg,
                                );
                                ui.painter().galley(
                                    pos2(fr.left() + 26.0, fr.center().y - fg_g.size().y * 0.5),
                                    fg_g,
                                    ffg,
                                );
                                if fresp.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                if fresp.clicked() {
                                    actions.push(UiAction::ToggleFeaturedOnly);
                                }

                                // Reset Filters chip when any filter/query is active
                                if has_filters {
                                    let (rr, rresp) = ui.allocate_exact_size(vec2(82.0, 32.0), Sense::click());
                                    ui.painter().rect_filled(
                                        rr,
                                        CornerRadius::same(9),
                                        if rresp.hovered() { theme::ERROR_BG } else { theme::NEUTRAL_BTN_BG },
                                    );
                                    let rcol = if rresp.hovered() { theme::ERROR_TEXT } else { theme::TEXT_SECONDARY };
                                    theme::draw_icon(ui.painter(), pos2(rr.left() + 13.0, rr.center().y), 10.5, UiIcon::Close, rcol);
                                    let rg = ui.painter().layout_no_wrap("Reset".to_string(), theme::font_semibold(11.8), rcol);
                                    ui.painter().galley(pos2(rr.left() + 25.0, rr.center().y - rg.size().y * 0.5), rg, rcol);
                                    if rresp.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if rresp.clicked() {
                                        state.search_text.clear();
                                        actions.push(UiAction::ResetDiscoverFilters);
                                    }
                                }
                            });
                        });

                    ui.add_space(8.0);

                    // Real status summary line
                    ui.horizontal(|ui| {
                        let status_text = match state.catalogue_page {
                            Some(page) => {
                                let base = if let Some(total) = page.total_items {
                                    format!("Showing {} of {} mods", page.items.len(), format_count(total as u64))
                                } else {
                                    format!("Page {} of {}", page.page.max(1), page.total_pages.max(1))
                                };
                                let kw = state.query.keywords.trim();
                                if kw.is_empty() {
                                    base
                                } else {
                                    format!("{base}  •  Query: \"{kw}\"")
                                }
                            }
                            None if state.catalogue_loading => "Loading catalogue from mods.sm64coopdx.com…".to_string(),
                            None => "mods.sm64coopdx.com".to_string(),
                        };
                        ui.label(
                            egui::RichText::new(status_text)
                                .font(theme::font_semibold(11.8))
                                .color(theme::TEXT_SECONDARY),
                        );

                        if let Some(creator) = state.query.creator.as_deref() {
                            if !creator.trim().is_empty() {
                                ui::draw_pill_chip(
                                    ui,
                                    &format!("Creator: {creator}"),
                                    theme::INFO_BG,
                                    theme::INFO_TEXT,
                                    None,
                                );
                            }
                        }
                    });

                    ui.add_space(8.0);

                    // Catalogue Grid / List
                    render_catalogue_items(ui, content_w, state, actions, false);

                    // Real Pagination Bar
                    if let Some(page) = state.catalogue_page {
                        if page.total_pages > 1 {
                            ui.add_space(16.0);
                            render_pagination(ui, page.page, page.total_pages, actions);
                        }
                    }

                    ui.add_space(20.0);
                });
            });
        });
}

// ---------------------------------------------------------------------------
// Hero Card
// ---------------------------------------------------------------------------

fn render_hero_card(
    ui: &mut Ui,
    w: f32,
    h: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter();
    let rad = CornerRadius::same(18);

    theme::draw_subtle_shadow(p, rect, rad, theme::hero_shadow());
    p.rect_filled(rect, rad, theme::HERO_CARD_BG);
    // Subtle 1px inner top highlight matching ui-spec #6
    p.line_segment(
        [pos2(rect.left() + 18.0, rect.top() + 1.0), pos2(rect.right() - 18.0, rect.top() + 1.0)],
        Stroke::new(1.0_f32, theme::HERO_CARD_HIGHLIGHT),
    );
    theme::stroke_inside(p, rect, rad, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 190)));

    // Left hero emblem (96x96)
    let emblem_size = if w < 580.0 { 76.0 } else { 96.0 };
    let emb_rect = Rect::from_min_size(
        pos2(rect.left() + 14.0, rect.center().y - emblem_size * 0.5),
        vec2(emblem_size, emblem_size),
    );
    if let Some(emb) = state
        .textures
        .game_icon
        .as_ref()
        .or(state.textures.hero_emblem.as_ref())
    {
        let [tw, th] = emb.size();
        let (dw, dh) = if tw > 0 && th > 0 {
            let s = (emblem_size / tw as f32).min(emblem_size / th as f32);
            (tw as f32 * s, th as f32 * s)
        } else {
            (emblem_size, emblem_size)
        };
        let fit_rect = Rect::from_center_size(emb_rect.center(), vec2(dw, dh));
        egui::Image::from_texture((emb.id(), fit_rect.size())).paint_at(ui, fit_rect);
    } else {
        p.circle_filled(emb_rect.center(), emblem_size * 0.44, theme::LAUNCH_TOP);
        theme::draw_icon(p, emb_rect.center(), emblem_size * 0.42, UiIcon::Star, theme::STAR_GOLD);
    }

    // Right action stack (Launch split CTA + Manage Game)
    let btn_w = if w < 620.0 { 154.0 } else { 184.0 };
    let btn_x = rect.right() - 16.0 - btn_w;
    let stack_top = rect.center().y - 39.0;
    let launch_rect = Rect::from_min_size(pos2(btn_x, stack_top), vec2(btn_w, 38.0));
    let manage_rect = Rect::from_min_size(pos2(btn_x, stack_top + 46.0), vec2(btn_w, 32.0));

    // Center text & badges
    let text_x = emb_rect.right() + 14.0;
    let text_w = (btn_x - 16.0 - text_x).max(140.0);

    let title_g = p.layout_no_wrap(
        "SM64CoopDX".to_string(),
        theme::font_extrabold(23.5),
        theme::TEXT_PRIMARY,
    );
    p.galley(pos2(text_x, rect.top() + 15.0), title_g, theme::TEXT_PRIMARY);

    let tag_job = LayoutJob::single_section(
        "Multiplayer SM64 PC port with Lua mods, custom maps, and DynOS packs.".to_string(),
        TextFormat::simple(theme::font_regular(12.2), theme::TEXT_SECONDARY),
    );
    let mut tag_job = tag_job;
    tag_job.wrap.max_width = text_w;
    tag_job.wrap.max_rows = 2;
    tag_job.wrap.overflow_character = Some('…');
    let tag_g = p.layout_job(tag_job);
    p.galley(pos2(text_x, rect.top() + 45.0), tag_g, theme::TEXT_SECONDARY);

    // Status pills strictly derived from real GameStatus
    let gs = state.game_status;
    let mut bx = text_x;
    let by = rect.bottom() - 34.0;

    if gs.is_running {
        let bw = ui::paint_pill_chip(
            p,
            pos2(bx, by),
            "Running",
            theme::INFO_BG,
            theme::INFO_TEXT,
            Some(UiIcon::Activity),
            23.0,
            11.0,
            None,
        );
        bx += bw + 6.0;
    } else if gs.is_valid && gs.has_baserom {
        let bw = ui::paint_pill_chip(
            p,
            pos2(bx, by),
            "Installed",
            theme::INSTALLED_TOP,
            theme::TEXT_INVERSE,
            Some(UiIcon::Check),
            23.0,
            11.0,
            None,
        );
        bx += bw + 6.0;
    } else if gs.is_valid {
        let bw = ui::paint_pill_chip(
            p,
            pos2(bx, by),
            "Missing ROM",
            theme::WARNING_BG,
            theme::WARNING_TEXT,
            Some(UiIcon::Warning),
            23.0,
            11.0,
            None,
        );
        bx += bw + 6.0;
    } else {
        let bw = ui::paint_pill_chip(
            p,
            pos2(bx, by),
            "Missing",
            theme::ERROR_BG,
            theme::ERROR_TEXT,
            Some(UiIcon::Warning),
            23.0,
            11.0,
            None,
        );
        bx += bw + 6.0;
    }

    if let Some(ver) = gs.detected_version.as_deref() {
        let v = ver.trim();
        if !v.is_empty() && bx + 48.0 < btn_x - 8.0 {
            let v_disp = if v.starts_with('v') || v.starts_with('V') {
                v.to_string()
            } else {
                format!("v{v}")
            };
            let bw = ui::paint_pill_chip(
                p,
                pos2(bx, by),
                &v_disp,
                theme::HERO_META_VERSION_BG,
                theme::HERO_META_TEXT,
                None,
                23.0,
                11.0,
                Some((btn_x - 8.0 - bx).max(40.0)),
            );
            bx += bw + 6.0;
        }
    }

    if let Some(max_p) = gs.max_players {
        let label = format!("Up to {max_p} Players");
        if bx + 78.0 < btn_x - 8.0 {
            let _ = ui::paint_pill_chip(
                p,
                pos2(bx, by),
                &label,
                theme::HERO_META_PLAYERS_BG,
                theme::HERO_META_TEXT,
                Some(UiIcon::Users),
                23.0,
                11.0,
                Some((btn_x - 8.0 - bx).max(50.0)),
            );
        }
    }

    // Launch Split Button (chevron stays interactive even if exe missing so user can open folders)
    let can_launch = gs.is_valid;
    let launch_label = if gs.is_running { "Running" } else { "Launch" };
    let chev_w = 32.0;
    let main_rect = Rect::from_min_max(launch_rect.min, pos2(launch_rect.right() - chev_w, launch_rect.bottom()));
    let chev_rect = Rect::from_min_max(pos2(launch_rect.right() - chev_w, launch_rect.top()), launch_rect.max);

    let base_id = Id::new("hero_launch_split");
    let main_resp = ui.interact(
        main_rect,
        base_id.with("main"),
        if can_launch { Sense::click() } else { Sense::hover() },
    );
    let chev_resp = ui.interact(chev_rect, base_id.with("chev"), Sense::click());

    // Remember anchor rect for `modals::render_launch_menu_popover`
    ui.ctx()
        .data_mut(|d| d.insert_temp(Id::new("launch_menu_anchor_rect"), launch_rect));

    let p = ui.painter();
    let rad_l = CornerRadius { nw: 11, sw: 11, ne: 0, se: 0 };
    let rad_r = CornerRadius { nw: 0, sw: 0, ne: 11, se: 11 };

    let (mt, mb, my) = if !can_launch {
        (theme::DISABLED_BG, theme::DISABLED_BG, 0.0)
    } else if main_resp.is_pointer_button_down_on() {
        (theme::LAUNCH_PRESSED, theme::LAUNCH_PRESSED, 1.0)
    } else if main_resp.hovered() {
        (theme::LAUNCH_HOVER_TOP, theme::LAUNCH_HOVER_BOTTOM, 0.0)
    } else {
        (theme::LAUNCH_TOP, theme::LAUNCH_BOTTOM, 0.0)
    };
    let (ct, cb, cy) = if chev_resp.is_pointer_button_down_on() {
        (theme::LAUNCH_PRESSED, theme::LAUNCH_PRESSED, 1.0)
    } else if chev_resp.hovered() {
        (theme::LAUNCH_HOVER_TOP, theme::LAUNCH_HOVER_BOTTOM, 0.0)
    } else if can_launch {
        (theme::LAUNCH_CHEVRON_TOP, theme::LAUNCH_CHEVRON_BOTTOM, 0.0)
    } else {
        (theme::NEUTRAL_BTN_BG, theme::NEUTRAL_BTN_BG, 0.0)
    };

    theme::paint_v_gradient(p, main_rect.translate(vec2(0.0, my)), rad_l, mt, mb);
    theme::paint_v_gradient(p, chev_rect.translate(vec2(0.0, cy)), rad_r, ct, cb);
    p.line_segment(
        [pos2(chev_rect.left(), launch_rect.top() + 6.0), pos2(chev_rect.left(), launch_rect.bottom() - 6.0)],
        Stroke::new(1.0_f32, if can_launch { theme::SPLIT_DIVIDER } else { theme::NEUTRAL_BTN_BORDER }),
    );
    let mfg = if can_launch { theme::TEXT_INVERSE } else { theme::DISABLED_TEXT };
    let cfg = if can_launch { theme::TEXT_INVERSE } else { theme::NEUTRAL_BTN_TEXT };
    let lg = p.layout_no_wrap(launch_label.to_string(), theme::font_bold(13.8), mfg);
    let lw = lg.size().x + 19.0;
    let lx = main_rect.center().x - lw * 0.5;
    theme::draw_icon(
        p,
        pos2(lx + 6.0, main_rect.center().y + my),
        13.0,
        if gs.is_running { UiIcon::Activity } else { UiIcon::Play },
        mfg,
    );
    p.galley(pos2(lx + 19.0, main_rect.center().y - lg.size().y * 0.5 + my), lg, mfg);
    theme::draw_icon(p, chev_rect.center() + vec2(0.0, cy), 11.5, UiIcon::ChevronDown, cfg);

    if can_launch && main_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if chev_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let launch_tip = if !can_launch {
        gs.validation_error
            .as_deref()
            .unwrap_or("SM64CoopDX executable not found. Configure path in Settings.")
    } else if gs.is_running {
        "SM64CoopDX is currently running (click to launch another instance)"
    } else {
        "Launch SM64CoopDX"
    };
    if main_resp.on_hover_text(launch_tip).clicked() && can_launch {
        actions.push(UiAction::LaunchGame(crate::models::LaunchOptions::default()));
    }
    let launch_menu_open = matches!(state.active_popover, ActivePopover::LaunchMenu);
    let chev_r = if launch_menu_open {
        chev_resp
    } else {
        chev_resp.on_hover_text("Launch options")
    };
    if chev_r.clicked() {
        actions.push(UiAction::TogglePopover(if launch_menu_open {
            ActivePopover::None
        } else {
            ActivePopover::LaunchMenu
        }));
    }

    // Neutral Manage Game button
    let manage_resp = ui.interact(manage_rect, Id::new("hero_manage_game_btn"), Sense::click());
    let p = ui.painter();
    let m_rad = CornerRadius::same(10);
    p.rect_filled(
        manage_rect,
        m_rad,
        if manage_resp.hovered() {
            theme::NEUTRAL_BTN_HOVER
        } else {
            theme::NEUTRAL_BTN_BG
        },
    );
    theme::stroke_inside(p, manage_rect, m_rad, Stroke::new(1.0_f32, theme::NEUTRAL_BTN_BORDER));
    let mg = p.layout_no_wrap(
        "Manage Game".to_string(),
        theme::font_bold(12.2),
        theme::NEUTRAL_BTN_TEXT,
    );
    let mw = mg.size().x + 20.0;
    let mx = manage_rect.center().x - mw * 0.5;
    theme::draw_icon(p, pos2(mx + 6.5, manage_rect.center().y), 13.0, UiIcon::Gear, theme::NEUTRAL_BTN_TEXT);
    p.galley(pos2(mx + 20.0, manage_rect.center().y - mg.size().y * 0.5), mg, theme::NEUTRAL_BTN_TEXT);
    if manage_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if manage_resp.clicked() {
        actions.push(UiAction::Navigate(NavSection::Settings));
    }
}

// ---------------------------------------------------------------------------
// Featured Mod Carousel Banner
// ---------------------------------------------------------------------------

fn render_featured_banner(
    ui: &mut Ui,
    w: f32,
    h: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let rad = CornerRadius::same(16);

    if state.featured_mods.is_empty() {
        // Loading skeleton shimmer (only reached when featured_loading == true)
        let p = ui.painter();
        theme::draw_subtle_shadow(p, rect, rad, theme::card_shadow());
        theme::paint_progress_bar(p, rect, 0.0, true, state.now_sec);
        ui.ctx().request_repaint_after(Duration::from_millis(60));
        return;
    }

    let count = state.featured_mods.len();
    let idx = state.featured_index % count;
    let feat = &state.featured_mods[idx];

    let body_resp = ui.interact(rect, Id::new(("featured_banner_body", feat.id)), Sense::click());
    let hovered = ui.rect_contains_pointer(rect);

    // Gentle auto-advance every 7.0s (paused when hovered, unfocused, or reduce_animations)
    let focused = ui.ctx().input(|i| i.focused);
    if count > 1 && !hovered && !state.settings.reduce_animations && focused {
        let timer_id = Id::new("featured_last_advance");
        let last = ui.ctx().data(|d| d.get_temp::<f64>(timer_id)).unwrap_or(state.now_sec);
        if state.now_sec - last >= 7.0 {
            ui.ctx().data_mut(|d| d.insert_temp(timer_id, state.now_sec));
            actions.push(UiAction::SetFeaturedIndex((idx + 1) % count));
        } else {
            let wait = (7.0 - (state.now_sec - last)).clamp(0.1, 7.0);
            ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
        }
    }

    let thumb = ui::get_or_request_thumb(state.thumb_textures, feat.icon_url.as_deref(), actions);
    let p = ui.painter();
    theme::draw_subtle_shadow(p, rect, rad, theme::card_shadow());

    // Always paint crisp deep-blue-to-night gradient backdrop (never stretch tiny square icons!)
    theme::paint_h_gradient_stops(
        p,
        rect,
        rad,
        &[
            (0.0, theme::FEATURED_FALLBACK_LEFT),
            (0.56, theme::FEATURED_FALLBACK_MID),
            (1.0, theme::FEATURED_FALLBACK_RIGHT),
        ],
    );

    // Subtle decorative dusk hills + crisp vector sparkles on clipped banner canvas
    let clip_p = p.with_clip_rect(rect.shrink(0.5));
    clip_p.circle_filled(
        pos2(rect.left() + w * 0.63, rect.bottom() + 46.0),
        128.0,
        Color32::from_rgba_unmultiplied(0x0E, 0x3A, 0x6E, 105),
    );
    clip_p.circle_filled(
        pos2(rect.left() + w * 0.86, rect.bottom() + 58.0),
        142.0,
        Color32::from_rgba_unmultiplied(0x0A, 0x20, 0x48, 128),
    );
    // Soft moonlit glow halo behind showcase area
    clip_p.circle_filled(
        pos2(rect.right() - 210.0, rect.center().y - 10.0),
        74.0,
        Color32::from_rgba_unmultiplied(0x7A, 0xC2, 0xFA, 36),
    );
    // Crisp stars & 4-point sparkles in night sky right side
    for &(sx_off, sy_off, sr, sa) in &[
        (308.0_f32, 24.0_f32, 2.2_f32, 165_u8),
        (264.0, 42.0, 1.5, 130),
        (118.0, 22.0, 2.4, 190),
        (68.0, 34.0, 1.6, 150),
        (42.0, 19.0, 1.9, 170),
        (348.0, 56.0, 1.4, 115),
        (154.0, 18.0, 1.6, 145),
    ] {
        let sp = pos2(rect.right() - sx_off, rect.top() + sy_off);
        if sp.x > rect.left() + w * 0.42 {
            clip_p.circle_filled(sp, sr, Color32::from_rgba_unmultiplied(255, 250, 215, sa));
        }
    }
    for &(kx_off, ky_off, arm) in &[(94.0_f32, 30.0_f32, 6.0_f32), (288.0, 32.0, 4.5)] {
        let kp = pos2(rect.right() - kx_off, rect.top() + ky_off);
        let scol = Color32::from_rgba_unmultiplied(255, 246, 196, 180);
        clip_p.line_segment([pos2(kp.x - arm, kp.y), pos2(kp.x + arm, kp.y)], Stroke::new(1.2_f32, scol));
        clip_p.line_segment([pos2(kp.x, kp.y - arm), pos2(kp.x, kp.y + arm)], Stroke::new(1.2_f32, scol));
    }

    // Subtle left readability scrim
    theme::paint_h_gradient_stops(
        p,
        rect,
        rad,
        &[
            (0.0, Color32::from_rgba_unmultiplied(0x0B, 0x22, 0x46, 130)),
            (0.50, Color32::from_rgba_unmultiplied(0x0B, 0x22, 0x46, 48)),
            (1.0, Color32::from_rgba_unmultiplied(0x0B, 0x22, 0x46, 75)),
        ],
    );

    // Subtle crisp border on hover
    if hovered {
        theme::stroke_inside(p, rect, rad, Stroke::new(1.2_f32, theme::CARD_BORDER_HOVER));
    }

    // Right-side crisp unstretched rounded 96x96 mod showcase icon frame
    let cta_w = 122.0;
    let cta_h = 34.0;
    let cta_rect = Rect::from_min_size(
        pos2(rect.right() - 18.0 - cta_w, rect.bottom() - 56.0),
        vec2(cta_w, cta_h),
    );
    let show_icon_card = w >= 560.0;
    let icon_sz = if w >= 720.0 { 96.0 } else { 80.0 };
    let icon_rect = Rect::from_center_size(
        pos2(cta_rect.left() - 22.0 - icon_sz * 0.5, rect.center().y),
        vec2(icon_sz, icon_sz),
    );
    if show_icon_card {
        let irad = CornerRadius::same(14);
        theme::draw_subtle_shadow(p, icon_rect, irad, theme::hero_shadow());
        p.rect_filled(icon_rect, irad, Color32::from_rgba_unmultiplied(0x16, 0x35, 0x62, 220));
        if let Some(tex) = thumb.or(state.textures.placeholder_thumb.as_ref()) {
            theme::draw_cover_image_painter(p, icon_rect, tex, irad, 1.0, 0.5, Color32::WHITE);
        } else {
            theme::draw_icon(p, icon_rect.center(), 30.0, UiIcon::Star, theme::STAR_GOLD);
        }
        theme::stroke_inside(
            p,
            icon_rect,
            irad,
            Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 165)),
        );
    }

    // Left text block (strictly clears icon showcase frame)
    let left_x = rect.left() + 20.0;
    let right_limit = if show_icon_card {
        icon_rect.left() - 22.0
    } else {
        cta_rect.left() - 18.0
    };
    let text_max_w = (right_limit - left_x).clamp(180.0, 580.0);

    ui::paint_pill_chip(
        p,
        pos2(left_x, rect.top() + 14.0),
        "Featured Mod",
        theme::FEATURED_PILL_BG,
        theme::FEATURED_PILL_TEXT,
        Some(UiIcon::Star),
        21.0,
        10.5,
        None,
    );

    let title_clean = strip_sm64_color_codes(&feat.title);
    let mut t_job = LayoutJob::single_section(
        title_clean,
        TextFormat::simple(theme::font_extrabold(22.0), theme::TEXT_INVERSE),
    );
    t_job.wrap.max_width = text_max_w;
    t_job.wrap.max_rows = 1;
    t_job.wrap.overflow_character = Some('…');
    let tg = p.layout_job(t_job);
    p.galley(pos2(left_x, rect.top() + 42.0), tg, theme::TEXT_INVERSE);

    let desc_clean = strip_sm64_color_codes(&feat.tagline);
    let mut d_job = LayoutJob::single_section(
        desc_clean,
        TextFormat::simple(theme::font_regular(12.2), theme::BANNER_SUBTITLE),
    );
    d_job.wrap.max_width = text_max_w;
    d_job.wrap.max_rows = 2;
    d_job.wrap.overflow_character = Some('…');
    let dg = p.layout_job(d_job);
    p.galley(pos2(left_x, rect.top() + 70.0), dg, theme::BANNER_SUBTITLE);

    // Real category + version chips
    let mut cx = left_x;
    let cy = rect.bottom() - 32.0;
    if let Some(cat) = feat.category_name.as_deref() {
        let cat = cat.trim();
        if !cat.is_empty() {
            let cw = ui::paint_pill_chip(
                p,
                pos2(cx, cy),
                cat,
                theme::FEATURED_META_BG,
                theme::FEATURED_META_TEXT,
                None,
                20.0,
                10.2,
                Some(180.0),
            );
            cx += cw + 6.0;
        }
    }
    if let Some(ver) = feat.version.as_deref() {
        let ver = ver.trim();
        if !ver.is_empty() {
            let _ = ui::paint_pill_chip(
                p,
                pos2(cx, cy),
                ver,
                theme::FEATURED_META_BG,
                theme::FEATURED_META_TEXT,
                None,
                20.0,
                10.2,
                Some(120.0),
            );
        }
    }

    // Bottom-right CTA
    let installed_match = state.installed_match(feat);
    let update_match = state.update_match(feat);
    let active_job = state.active_job_for(feat.id);

    if let Some(job) = active_job {
        let r = CornerRadius::same(10);
        p.rect_filled(cta_rect, r, Color32::from_rgba_unmultiplied(255, 255, 255, 235));
        let lbl = match job.state {
            DownloadJobState::Extracting => "Extracting…",
            DownloadJobState::Queued => "Queued…",
            _ => "Installing…",
        };
        let g = p.layout_no_wrap(lbl.to_string(), theme::font_bold(11.8), theme::INFO_TEXT);
        p.galley(pos2(cta_rect.center().x - g.size().x * 0.5, cta_rect.center().y - g.size().y * 0.5), g, theme::INFO_TEXT);
    } else if let Some(upd) = update_match {
        let r = ui::draw_gradient_cta(
            ui,
            cta_rect,
            "Update",
            Some(UiIcon::Refresh),
            theme::UPDATE_TOP,
            theme::UPDATE_BOTTOM,
            theme::UPDATE_TEXT,
            true,
        );
        if r.clicked() {
            actions.push(UiAction::RequestUpdateMod(upd.clone()));
        }
    } else if installed_match.is_some() {
        let r = ui::draw_gradient_cta(
            ui,
            cta_rect,
            "Installed",
            Some(UiIcon::Check),
            theme::INSTALLED_TOP,
            theme::INSTALLED_BOTTOM,
            theme::TEXT_INVERSE,
            true,
        );
        if r.clicked() {
            actions.push(UiAction::OpenModDetail(feat.id));
        }
    } else if matches!(feat.download_mode, DownloadModeHint::ExternalGitHub) {
        let r = ui::draw_gradient_cta(
            ui,
            cta_rect,
            "View Page",
            Some(UiIcon::ExternalLink),
            Color32::WHITE,
            Color32::from_rgb(0xF1, 0xF5, 0xF9),
            theme::TEXT_PRIMARY,
            true,
        );
        if r.clicked() {
            actions.push(UiAction::OpenModDetail(feat.id));
        }
    } else {
        let r = ui::draw_gradient_cta(
            ui,
            cta_rect,
            "Install",
            Some(UiIcon::Download),
            Color32::WHITE,
            Color32::from_rgb(0xF1, 0xF5, 0xF9),
            theme::TEXT_PRIMARY,
            true,
        );
        if r.clicked() {
            actions.push(UiAction::RequestInstallMod(feat.clone()));
        }
    }

    // Carousel dot indicators (bottom-right)
    let mut dot_hit = false;
    if count > 1 {
        let show = count.min(7);
        let dot_gap = 12.0;
        let total_w = ((show - 1) as f32) * dot_gap;
        let start_x = rect.right() - 24.0 - total_w;
        let dot_y = rect.bottom() - 12.0;
        for i in 0..show {
            let dp = pos2(start_x + (i as f32) * dot_gap, dot_y);
            let dr = Rect::from_center_size(dp, vec2(11.0, 11.0));
            let dresp = ui.interact(dr, Id::new(("featured_dot", i)), Sense::click());
            let is_cur = i == idx;
            let rad_d = if is_cur { 4.0 } else if dresp.hovered() { 3.5 } else { 2.8 };
            let col = if is_cur {
                Color32::WHITE
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 130)
            };
            ui.painter().circle_filled(dp, rad_d, col);
            if dresp.hovered() {
                dot_hit = true;
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if dresp.clicked() {
                dot_hit = true;
                ui.ctx().data_mut(|d| d.insert_temp(Id::new("featured_last_advance"), state.now_sec));
                actions.push(UiAction::SetFeaturedIndex(i));
            }
        }
    }

    if body_resp.hovered() && !ui.rect_contains_pointer(cta_rect) && !dot_hit {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if body_resp.clicked() && !ui.rect_contains_pointer(cta_rect) && !dot_hit {
        actions.push(UiAction::OpenModDetail(feat.id));
    }
}

// ---------------------------------------------------------------------------
// Browse Mods Toolbar & Shared Dropdowns
// ---------------------------------------------------------------------------

fn render_browse_toolbar(
    ui: &mut Ui,
    w: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    ui.allocate_ui_with_layout(
        vec2(w, 34.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let (ir, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            theme::draw_icon(ui.painter(), ir.center(), 20.0, UiIcon::Cube, theme::INSTALL_TOP);
            ui.label(
                egui::RichText::new("Browse Mods")
                    .font(theme::font_extrabold(18.0))
                    .color(theme::TEXT_PRIMARY),
            );

            if let Some(page) = state.catalogue_page {
                let count_str = if let Some(total) = page.total_items {
                    format!("{} mods", format_count(total as u64))
                } else {
                    format!("Page {}/{}", page.page.max(1), page.total_pages.max(1))
                };
                ui.label(
                    egui::RichText::new(count_str)
                        .font(theme::font_semibold(11.8))
                        .color(theme::TEXT_MUTED),
                );
            }

            if state.catalogue_loading && state.catalogue_page.is_some() {
                ui::draw_pill_chip(ui, "Updating…", theme::INFO_BG, theme::INFO_TEXT, None);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                render_view_mode_toggle(ui, state, actions);
                render_sort_dropdown(ui, "browse_sort_combo", state.query.sort, actions);
                render_category_dropdown(ui, "browse_category_combo", state.query.category_id, actions);
            });
        },
    );
}

fn ordered_categories() -> Vec<(CategoryInfo, usize)> {
    let cats = catalogue_categories();
    let mut out = Vec::with_capacity(cats.len());

    fn push_children(
        all: &[CategoryInfo],
        parent: Option<u32>,
        depth: usize,
        out: &mut Vec<(CategoryInfo, usize)>,
    ) {
        for c in all {
            if c.parent_id == parent {
                out.push((c.clone(), depth));
                push_children(all, Some(c.id), depth + 1, out);
            }
        }
    }

    push_children(&cats, None, 0, &mut out);
    // Safety net for any category whose parent isn't present
    for c in cats {
        if !out.iter().any(|(x, _)| x.id == c.id) {
            out.push((c, 0));
        }
    }
    out
}

fn render_category_dropdown(
    ui: &mut Ui,
    id_salt: &str,
    selected: Option<u32>,
    actions: &mut Vec<UiAction>,
) {
    let cats = ordered_categories();
    let selected_label = selected
        .and_then(|id| cats.iter().find(|(c, _)| c.id == id).map(|(c, _)| c.name.as_str()))
        .unwrap_or("All");

    let mut chosen = selected;
    let prev = selected;
    ComboBox::from_id_salt(id_salt)
        .selected_text(
            egui::RichText::new(format!("Category: {selected_label}"))
                .font(theme::font_semibold(11.8))
                .color(theme::TEXT_PRIMARY),
        )
        .width(190.0)
        .height(340.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen, None, "All Categories");
            ui.separator();
            for (cat, depth) in &cats {
                let indent = match depth {
                    0 => "",
                    1 => "   ↳ ",
                    _ => "      ↳ ",
                };
                let label = match cat.count {
                    Some(cnt) => format!("{indent}{} ({cnt})", cat.name),
                    None => format!("{indent}{}", cat.name),
                };
                let text = if *depth == 0 {
                    egui::RichText::new(label).font(theme::font_semibold(12.0))
                } else {
                    egui::RichText::new(label).font(theme::font_regular(11.8)).color(theme::TEXT_SECONDARY)
                };
                ui.selectable_value(&mut chosen, Some(cat.id), text);
            }
        });

    if chosen != prev {
        actions.push(UiAction::SelectCategory(chosen));
    }
}

fn render_sort_dropdown(
    ui: &mut Ui,
    id_salt: &str,
    selected: SortOrder,
    actions: &mut Vec<UiAction>,
) {
    let mut chosen = selected;
    ComboBox::from_id_salt(id_salt)
        .selected_text(
            egui::RichText::new(format!("Sort: {}", selected.label()))
                .font(theme::font_semibold(11.8))
                .color(theme::TEXT_PRIMARY),
        )
        .width(156.0)
        .show_ui(ui, |ui| {
            for s in SortOrder::ALL {
                ui.selectable_value(&mut chosen, s, s.label());
            }
        });

    if chosen != selected {
        actions.push(UiAction::SelectSort(chosen));
    }
}

fn render_view_mode_toggle(ui: &mut Ui, state: &UiState<'_>, actions: &mut Vec<UiAction>) {
    let (rect, _) = ui.allocate_exact_size(vec2(62.0, 28.0), Sense::hover());
    let left_r = Rect::from_min_size(rect.min, vec2(31.0, 28.0));
    let right_r = Rect::from_min_size(pos2(rect.left() + 31.0, rect.top()), vec2(31.0, 28.0));

    let g_resp = ui.interact(left_r, ui.make_persistent_id("toggle_grid_btn"), Sense::click());
    let l_resp = ui.interact(right_r, ui.make_persistent_id("toggle_list_btn"), Sense::click());
    let p = ui.painter();

    let is_grid = state.view_mode == ViewMode::Grid;
    let lr = CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 };
    let rr = CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 };

    p.rect_filled(
        left_r,
        lr,
        if is_grid {
            theme::TOGGLE_ACTIVE_BG
        } else if g_resp.hovered() {
            theme::NAV_HOVER_BG
        } else {
            theme::CARD_BG
        },
    );
    p.rect_filled(
        right_r,
        rr,
        if !is_grid {
            theme::TOGGLE_ACTIVE_BG
        } else if l_resp.hovered() {
            theme::NAV_HOVER_BG
        } else {
            theme::CARD_BG
        },
    );
    theme::stroke_inside(
        p,
        left_r,
        lr,
        Stroke::new(1.0_f32, if is_grid { theme::TOGGLE_ACTIVE_BG } else { theme::TOGGLE_INACTIVE_BORDER }),
    );
    theme::stroke_inside(
        p,
        right_r,
        rr,
        Stroke::new(1.0_f32, if !is_grid { theme::TOGGLE_ACTIVE_BG } else { theme::TOGGLE_INACTIVE_BORDER }),
    );

    theme::draw_icon(
        p,
        left_r.center(),
        13.0,
        UiIcon::Grid,
        if is_grid { theme::TEXT_INVERSE } else { theme::TOGGLE_INACTIVE_TEXT },
    );
    theme::draw_icon(
        p,
        right_r.center(),
        13.0,
        UiIcon::List,
        if !is_grid { theme::TEXT_INVERSE } else { theme::TOGGLE_INACTIVE_TEXT },
    );

    if g_resp.hovered() || l_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if g_resp.on_hover_text("Grid view").clicked() {
        actions.push(UiAction::SetViewMode(ViewMode::Grid));
    }
    if l_resp.on_hover_text("List view").clicked() {
        actions.push(UiAction::SetViewMode(ViewMode::List));
    }
}

// ---------------------------------------------------------------------------
// Responsive Grid / List & Skeletons & Pagination
// ---------------------------------------------------------------------------

fn grid_columns_for_width(avail_w: f32) -> usize {
    if avail_w >= 1000.0 {
        5
    } else if avail_w >= 790.0 {
        4
    } else if avail_w >= 580.0 {
        3
    } else {
        2
    }
}

fn render_catalogue_items(
    ui: &mut Ui,
    w: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
    is_library_preview: bool,
) {
    if let Some(err) = state.catalogue_error {
        if state.catalogue_page.is_none() {
            if ui::draw_empty_state(
                ui,
                UiIcon::WifiOff,
                "Couldn't load catalogue",
                &format!("Unable to reach mods.sm64coopdx.com: {err}"),
                Some("Retry"),
            ) {
                actions.push(UiAction::RefreshCatalogue);
            }
            return;
        }
        // Soft inline banner if we already have cached page data
        egui::Frame::NONE
            .fill(theme::WARNING_BG)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Refresh failed: {err}"))
                            .font(theme::font_semibold(11.6))
                            .color(theme::WARNING_TEXT),
                    );
                    if ui.small_button("Retry").clicked() {
                        actions.push(UiAction::RefreshCatalogue);
                    }
                });
            });
        ui.add_space(8.0);
    }

    let Some(page) = state.catalogue_page else {
        if state.catalogue_loading {
            render_skeleton_grid(ui, w, state.now_sec);
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        } else if ui::draw_empty_state(
            ui,
            UiIcon::Compass,
            "Browse SM64CoopDX Mods",
            "Connect to load real community mods from mods.sm64coopdx.com.",
            Some("Load Catalogue"),
        ) {
            actions.push(UiAction::RefreshCatalogue);
        }
        return;
    };

    if page.items.is_empty() {
        let title = if is_library_preview {
            "No mods returned"
        } else {
            "No matching mods found"
        };
        let body = if is_library_preview {
            "Try selecting a different category or refreshing the catalogue."
        } else {
            "Try clearing your search or choosing a broader category."
        };
        let btn = if is_library_preview { "Refresh" } else { "Reset Filters" };
        if ui::draw_empty_state(ui, UiIcon::Search, title, body, Some(btn)) {
            if is_library_preview {
                actions.push(UiAction::RefreshCatalogue);
            } else {
                actions.push(UiAction::ResetDiscoverFilters);
            }
        }
        return;
    }

    match state.view_mode {
        ViewMode::Grid => {
            let cols = grid_columns_for_width(w);
            let gap = 12.0;
            let card_w = ((w - gap * ((cols - 1) as f32)) / (cols as f32)).floor();

            for chunk in page.items.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, gap);
                    for summary in chunk {
                        ui::draw_mod_card(
                            ui,
                            card_w,
                            summary,
                            state.installed_match(summary),
                            state.update_match(summary),
                            state.active_job_for(summary.id),
                            state,
                            actions,
                        );
                    }
                });
                ui.add_space(gap);
            }
        }
        ViewMode::List => {
            for summary in &page.items {
                ui::draw_mod_list_row(
                    ui,
                    w,
                    summary,
                    state.installed_match(summary),
                    state.update_match(summary),
                    state.active_job_for(summary.id),
                    state,
                    actions,
                );
                ui.add_space(8.0);
            }
        }
    }
}

fn render_skeleton_grid(ui: &mut Ui, w: f32, now_sec: f64) {
    let cols = grid_columns_for_width(w);
    let gap = 12.0;
    let card_w = ((w - gap * ((cols - 1) as f32)) / (cols as f32)).floor();
    let thumb_h = (card_w * 9.0 / 16.0).round();
    let card_h = thumb_h + 158.0;

    let pulse = (((now_sec * 2.2).sin() * 0.5 + 0.5) * 0.35 + 0.65) as f32;
    let shimmer_bg = theme::lerp_color(Color32::from_rgb(0xEF, 0xE8, 0xE0), Color32::from_rgb(0xE2, 0xDA, 0xD0), pulse);

    for _row in 0..2 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            for _col in 0..cols {
                let (rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
                let p = ui.painter();
                let rad = CornerRadius::same(14);
                p.rect_filled(rect, rad, theme::CARD_BG);
                theme::stroke_inside(p, rect, rad, Stroke::new(1.0_f32, theme::CARD_BORDER));

                let tr = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
                p.rect_filled(tr, CornerRadius { nw: 14, ne: 14, sw: 0, se: 0 }, shimmer_bg);
                paint_skeleton_bar(p, pos2(rect.left() + 10.0, tr.bottom() + 12.0), card_w * 0.72, 13.0, shimmer_bg);
                paint_skeleton_bar(p, pos2(rect.left() + 10.0, tr.bottom() + 32.0), card_w * 0.44, 10.0, shimmer_bg);
                paint_skeleton_bar(p, pos2(rect.left() + 10.0, tr.bottom() + 52.0), card_w - 20.0, 9.0, shimmer_bg);
                paint_skeleton_bar(p, pos2(rect.left() + 10.0, tr.bottom() + 66.0), card_w * 0.64, 9.0, shimmer_bg);
                paint_skeleton_bar(p, pos2(rect.left() + 10.0, tr.bottom() + 88.0), 64.0, 17.0, shimmer_bg);
                let br = Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 42.0), pos2(rect.right() - 10.0, rect.bottom() - 10.0));
                p.rect_filled(br, CornerRadius::same(9), shimmer_bg);
            }
        });
        ui.add_space(gap);
    }
}

fn paint_skeleton_bar(painter: &Painter, pos: egui::Pos2, w: f32, h: f32, color: Color32) {
    painter.rect_filled(Rect::from_min_size(pos, vec2(w, h)), CornerRadius::same(4), color);
}

fn render_pagination(ui: &mut Ui, current: u32, total: u32, actions: &mut Vec<UiAction>) {
    let cur = current.clamp(1, total);
    let mut pages: Vec<Option<u32>> = Vec::new();

    pages.push(Some(1));
    let win_start = cur.saturating_sub(2).max(2);
    let win_end = (cur + 2).min(total.saturating_sub(1));
    if win_start > 2 {
        pages.push(None);
    }
    for n in win_start..=win_end {
        pages.push(Some(n));
    }
    if win_end + 1 < total {
        pages.push(None);
    }
    if total > 1 {
        pages.push(Some(total));
    }

    ui.vertical_centered(|ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

            let prev_en = cur > 1;
            if pagination_btn(ui, "Prev", false, prev_en, 58.0) {
                actions.push(UiAction::GoToPage(cur - 1));
            }
            for entry in pages {
                match entry {
                    None => {
                        ui.label(
                            egui::RichText::new("…")
                                .font(theme::font_bold(12.5))
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    Some(n) => {
                        let is_cur = n == cur;
                        if pagination_btn(ui, &n.to_string(), is_cur, !is_cur, 34.0) {
                            actions.push(UiAction::GoToPage(n));
                        }
                    }
                }
            }
            let next_en = cur < total;
            if pagination_btn(ui, "Next", false, next_en, 58.0) {
                actions.push(UiAction::GoToPage(cur + 1));
            }
        });
    });
}

fn pagination_btn(ui: &mut Ui, label: &str, active: bool, enabled: bool, w: f32) -> bool {
    let (r, resp) = ui.allocate_exact_size(
        vec2(w, 30.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let p = ui.painter();
    let rad = CornerRadius::same(8);
    if active {
        theme::paint_v_gradient(p, r, rad, theme::NAV_ACTIVE_TOP, theme::NAV_ACTIVE_BOTTOM);
        let g = p.layout_no_wrap(label.to_string(), theme::font_bold(12.0), theme::TEXT_INVERSE);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_INVERSE);
    } else {
        let bg = if !enabled {
            theme::DISABLED_BG
        } else if resp.hovered() {
            theme::NAV_HOVER_BG
        } else {
            theme::CARD_BG
        };
        let fg = if !enabled { theme::DISABLED_TEXT } else { theme::TEXT_PRIMARY };
        p.rect_filled(r, rad, bg);
        theme::stroke_inside(
            p,
            r,
            rad,
            Stroke::new(
                1.0_f32,
                if resp.hovered() && enabled {
                    theme::CARD_BORDER_HOVER
                } else {
                    theme::CARD_BORDER
                },
            ),
        );
        let g = p.layout_no_wrap(label.to_string(), theme::font_semibold(12.0), fg);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}
