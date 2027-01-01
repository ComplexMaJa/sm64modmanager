#![allow(dead_code)]

use chrono::{TimeZone, Utc};
use egui::{
    Align, Area, Color32, Context, CornerRadius, CursorIcon, Id, Key, Layout, Order, Rect, Sense,
    Stroke, Ui, pos2, vec2,
};

use crate::models::{
    DependencyReason, DependencyStatus, DownloadJobState, DownloadModeHint, InstallSource,
    InstallTargetKind, LaunchOptions, ModDetail, PendingDependencyPrompt, format_bytes,
    format_count, format_relative_time, strip_sm64_color_codes,
};
use crate::theme::{self, UiIcon};
use crate::ui::{
    self, ActivePopover, DetailTab, ModalState, ProfileEditorMode, ProfileEditorState, UiAction,
    UiState,
};

// ---------------------------------------------------------------------------
// Public Entrypoint
// ---------------------------------------------------------------------------

/// Renders active modals (`ProfileEditor`, `ModDetail`, `DependencyPrompt`, `FilePicker`,
/// `ConfirmRemove`) and the hero `LaunchMenu` popover.
///
/// Note: `Notifications`, `ProfileSwitcher`, `GameStatus`, `QueueDrawer`, and `CardMenu`
/// are already anchored and rendered by `chrome.rs` and `ui/mod.rs` to avoid duplicate areas.
pub fn render_modals_and_popovers(
    ctx: &Context,
    state: &mut UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    // LaunchMenu popover (anchored to hero Launch split button rect saved by views_home)
    if matches!(state.active_popover, ActivePopover::LaunchMenu) {
        render_launch_menu_popover(ctx, state, actions);
    }

    let has_profile_editor = state.profile_editor.is_some();
    if matches!(state.modal, ModalState::None) && !has_profile_editor {
        ctx.animate_bool_with_time(Id::new("modal_open_anim"), false, 0.0);
        return;
    }

    let screen = ctx.screen_rect();
    let scrim_id = Id::new("modal_scrim_area");
    let anim_dur = if state.settings.reduce_animations { 0.0 } else { 0.16 };
    let t = ctx.animate_bool_with_time(Id::new("modal_open_anim"), true, anim_dur);

    // Dimmed click-catching backdrop.
    // Keep strictly on Order::Middle (above panels on Background, below all modal cards on Foreground)
    // so egui area reordering after a backdrop click can never paint the scrim on top of a modal.
    Area::new(scrim_id)
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let a = (t * 0x73 as f32).round() as u8;
            ui.painter()
                .rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, a));
            if resp.clicked() {
                if has_profile_editor {
                    actions.push(UiAction::CloseProfileEditor);
                } else {
                    actions.push(UiAction::DismissModal);
                }
            }
        });

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        if has_profile_editor {
            actions.push(UiAction::CloseProfileEditor);
        } else {
            actions.push(UiAction::DismissModal);
        }
        return;
    }

    let slide_y = if state.settings.reduce_animations {
        0.0
    } else {
        (1.0 - t) * 10.0
    };

    if has_profile_editor {
        render_profile_editor_modal(ctx, slide_y, state, actions);
        return;
    }

    match state.modal {
        ModalState::None => {}
        ModalState::ModDetail {
            resource_id,
            gallery_index,
            tab,
        } => render_mod_detail_modal(ctx, *resource_id, *gallery_index, *tab, slide_y, state, actions),
        ModalState::DependencyPrompt(prompt) => {
            render_dependency_modal(ctx, prompt, slide_y, state, actions);
        }
        ModalState::FilePicker {
            resource_id,
            title,
            url,
            icon_url,
            version,
            category_id,
            is_update,
            existing_local_key,
            options,
        } => {
            render_file_picker_modal(
                ctx,
                *resource_id,
                title,
                url,
                icon_url.as_deref(),
                version.as_deref(),
                *category_id,
                *is_update,
                existing_local_key.as_deref(),
                options,
                slide_y,
                actions,
            );
        }
        ModalState::ConfirmRemove(m) => {
            render_confirm_remove_modal(ctx, m, slide_y, actions);
        }
    }
}

// ---------------------------------------------------------------------------
// 0. Create / Edit Profile Modal
// ---------------------------------------------------------------------------

fn render_profile_editor_modal(
    ctx: &Context,
    slide_y: f32,
    state: &mut UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = (screen.width() * 0.90).clamp(520.0, 700.0);
    let h = (screen.height() * 0.86).clamp(480.0, 620.0);
    let pos = pos2(
        screen.center().x - w * 0.5,
        screen.center().y - h * 0.5 + slide_y,
    );

    // Pull immutable references outside the mutable borrow of `state.profile_editor`
    let installed_mods = state.installed_mods;
    let profile_images = state.profile_images;
    let placeholder = state
        .textures
        .placeholder_thumb
        .as_ref()
        .or(state.textures.sidebar_castle.as_ref());

    let Some(editor) = state.profile_editor.as_deref_mut() else {
        return;
    };

    Area::new(Id::new("modal_profile_editor"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            modal_shell(ui, w, h, 18, |ui| {
                let cw = w - 32.0;
                let is_create = matches!(editor.mode, ProfileEditorMode::Create);
                let title = if is_create { "Create Profile" } else { "Edit Profile" };

                // Header
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(title)
                            .font(theme::font_extrabold(19.0))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_x_button(ui) {
                            actions.push(UiAction::CloseProfileEditor);
                        }
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);

                // Top section: 216x122 Cover preview left + Name & Description right
                let img_w = 216.0_f32;
                let img_h = 122.0_f32;
                let fields_w = (cw - img_w - 16.0).max(200.0);

                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(img_w);
                        let (cov_r, _) = ui.allocate_exact_size(vec2(img_w, img_h), Sense::hover());
                        let cov_rad = CornerRadius::same(12);
                        let tex = editor
                            .image_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|s| profile_images.get(s))
                            .or(placeholder);
                        if let Some(t) = tex {
                            theme::draw_cover_image_painter(ui.painter(), cov_r, t, cov_rad, 1.0, 0.5, Color32::WHITE);
                        } else {
                            theme::paint_v_gradient(ui.painter(), cov_r, cov_rad, theme::TOP_SKY_TOP, theme::TOP_SKY_BOTTOM);
                            theme::draw_icon(ui.painter(), cov_r.center(), 28.0, UiIcon::Star, theme::STAR_GOLD);
                        }
                        theme::stroke_inside(ui.painter(), cov_r, cov_rad, Stroke::new(1.0_f32, theme::CARD_BORDER));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let choose_w = if editor.image_path.is_some() { 132.0 } else { img_w };
                            if modal_secondary_btn(ui, choose_w, UiIcon::Folder, "Choose Image…") {
                                actions.push(UiAction::PickProfileImage { profile_id: None });
                            }
                            if editor.image_path.is_some()
                                && modal_secondary_btn(ui, img_w - 138.0, UiIcon::Close, "Remove")
                            {
                                actions.push(UiAction::ClearProfileImage { profile_id: None });
                            }
                        });
                    });

                    ui.add_space(16.0);

                    ui.vertical(|ui| {
                        ui.set_width(fields_w);
                        ui.label(
                            egui::RichText::new("Profile Name")
                                .font(theme::font_bold(12.2))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut editor.name)
                                .id(Id::new("profile_editor_name"))
                                .desired_width(fields_w)
                                .font(theme::font_semibold(13.0))
                                .margin(egui::Margin::symmetric(10, 7))
                                .hint_text("e.g. PvP Night, Vanilla+, Friends…"),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new("Description")
                                .font(theme::font_bold(12.2))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::TextEdit::multiline(&mut editor.description)
                                .id(Id::new("profile_editor_desc"))
                                .desired_rows(3)
                                .desired_width(fields_w)
                                .font(theme::font_regular(12.2))
                                .margin(egui::Margin::symmetric(10, 7))
                                .hint_text("Optional note describing this mod setup"),
                        );
                    });
                });

                ui.add_space(12.0);

                // Middle section: Searchable Enabled Mods & DynOS Packs checklist
                let total_sel = editor.enabled_tokens.len() + editor.enabled_dynos.len();
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Enabled Mods & DynOS Packs")
                            .font(theme::font_bold(14.0))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui::draw_pill_chip(
                        ui,
                        &format!("{total_sel} selected"),
                        theme::INFO_BG,
                        theme::INFO_TEXT,
                        None,
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Clear").clicked() {
                            editor.enabled_tokens.clear();
                            editor.enabled_dynos.clear();
                        }
                        if ui.small_button("Select All").clicked() {
                            for m in installed_mods {
                                let target = if m.target_kind == InstallTargetKind::DynosPack {
                                    &mut editor.enabled_dynos
                                } else if m.target_kind == InstallTargetKind::Mods {
                                    &mut editor.enabled_tokens
                                } else {
                                    continue;
                                };
                                if !target.iter().any(|t| t.eq_ignore_ascii_case(&m.enable_token)) {
                                    target.push(m.enable_token.clone());
                                }
                            }
                        }
                    });
                });
                ui.add_space(6.0);

                // Compact search box for checklist
                let (sr, _) = ui.allocate_exact_size(vec2(cw, 30.0), Sense::hover());
                ui.painter().rect_filled(sr, CornerRadius::same(9), Color32::from_rgb(0xF6, 0xF3, 0xEF));
                theme::stroke_inside(ui.painter(), sr, CornerRadius::same(9), Stroke::new(1.0_f32, theme::CARD_BORDER));
                theme::draw_icon(ui.painter(), pos2(sr.left() + 14.0, sr.center().y), 12.5, UiIcon::Search, theme::TEXT_MUTED);
                let er = Rect::from_min_max(pos2(sr.left() + 28.0, sr.top() + 1.0), pos2(sr.right() - 10.0, sr.bottom() - 1.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(er).layout(Layout::left_to_right(Align::Center)));
                child.set_clip_rect(er);
                child.add_sized(
                    er.size(),
                    egui::TextEdit::singleline(&mut editor.mod_search)
                        .id(Id::new("profile_editor_mod_search"))
                        .frame(false)
                        .margin(egui::Margin::ZERO)
                        .vertical_align(Align::Center)
                        .clip_text(true)
                        .desired_width(er.width().max(40.0))
                        .hint_text("Filter installed mods…"),
                );
                ui.add_space(6.0);

                // Scrollable grouped checklist
                let list_h = (h - 332.0).max(120.0);
                let needle = editor.mod_search.trim().to_ascii_lowercase();
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0xFB, 0xF9, 0xF7))
                    .corner_radius(CornerRadius::same(12))
                    .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(cw - 20.0);
                        egui::ScrollArea::vertical()
                            .id_salt("profile_editor_mods_scroll")
                            .max_height(list_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let lua_mods: Vec<_> = installed_mods
                                    .iter()
                                    .filter(|m| m.target_kind == InstallTargetKind::Mods)
                                    .filter(|m| {
                                        needle.is_empty()
                                            || m.display_name.to_ascii_lowercase().contains(&needle)
                                            || m.enable_token.to_ascii_lowercase().contains(&needle)
                                    })
                                    .collect();
                                let dynos_packs: Vec<_> = installed_mods
                                    .iter()
                                    .filter(|m| m.target_kind == InstallTargetKind::DynosPack)
                                    .filter(|m| {
                                        needle.is_empty()
                                            || m.display_name.to_ascii_lowercase().contains(&needle)
                                            || m.enable_token.to_ascii_lowercase().contains(&needle)
                                    })
                                    .collect();

                                render_editor_mod_group(ui, "Lua Mods", &lua_mods, false, installed_mods, editor);
                                ui.add_space(8.0);
                                ui.separator();
                                ui.add_space(6.0);
                                render_editor_mod_group(ui, "DynOS Packs", &dynos_packs, true, installed_mods, editor);
                                ui.add_space(8.0);
                            });
                    });

                ui.add_space(12.0);

                // Footer: Cancel / Create Profile or Save Changes
                let can_save = !editor.name.trim().is_empty();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    let save_lbl = if is_create { "Create Profile" } else { "Save Changes" };
                    let (sr, _) = ui.allocate_exact_size(vec2(146.0, 34.0), Sense::hover());
                    if ui::draw_gradient_cta_with_id(
                        ui,
                        Id::new("profile_editor_save_btn"),
                        sr,
                        save_lbl,
                        Some(UiIcon::Check),
                        theme::INSTALL_TOP,
                        theme::INSTALL_BOTTOM,
                        theme::TEXT_INVERSE,
                        can_save,
                    )
                    .on_hover_text(if can_save { save_lbl } else { "Enter a profile name" })
                    .clicked()
                        && can_save
                    {
                        actions.push(UiAction::SaveProfileEditor);
                    }
                    if modal_secondary_btn(ui, 92.0, UiIcon::Close, "Cancel") {
                        actions.push(UiAction::CloseProfileEditor);
                    }
                });
            });
        });
}

fn render_editor_mod_group(
    ui: &mut Ui,
    heading: &str,
    mods: &[&crate::models::InstalledMod],
    is_dynos: bool,
    all_installed: &[crate::models::InstalledMod],
    editor: &mut ProfileEditorState,
) {
    ui.label(
        egui::RichText::new(format!("{heading} ({})", mods.len()))
            .font(theme::font_bold(12.0))
            .color(theme::TEXT_SECONDARY),
    );
    ui.add_space(4.0);
    if mods.is_empty() {
        ui.label(
            egui::RichText::new("No matching items installed.")
                .font(theme::font_regular(11.4))
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    for m in mods {
        let mut checked = if is_dynos {
            editor.enabled_dynos.iter().any(|t| t.eq_ignore_ascii_case(&m.enable_token))
        } else {
            editor.enabled_tokens.iter().any(|t| t.eq_ignore_ascii_case(&m.enable_token))
        };
        let conflicts = if checked && !is_dynos {
            crate::ui::views_manage::compute_token_conflicts(m, &editor.enabled_tokens, all_installed)
        } else {
            Vec::new()
        };

        ui.horizontal(|ui| {
            let label = strip_sm64_color_codes(&m.display_name);
            if ui
                .checkbox(&mut checked, egui::RichText::new(label).font(theme::font_semibold(12.0)))
                .changed()
            {
                let target = if is_dynos {
                    &mut editor.enabled_dynos
                } else {
                    &mut editor.enabled_tokens
                };
                if checked {
                    if !target.iter().any(|t| t.eq_ignore_ascii_case(&m.enable_token)) {
                        target.push(m.enable_token.clone());
                    }
                } else {
                    target.retain(|t| !t.eq_ignore_ascii_case(&m.enable_token));
                }
            }

            let (src_lbl, src_bg, src_fg) = if m.is_builtin {
                ("Built-in", theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT)
            } else if matches!(m.source, InstallSource::Catalogue { .. }) {
                ("Managed", theme::INFO_BG, theme::INFO_TEXT)
            } else {
                ("Local", theme::NEUTRAL_BTN_BG, theme::TEXT_SECONDARY)
            };
            ui::draw_pill_chip(ui, src_lbl, src_bg, src_fg, None);

            if !conflicts.is_empty() {
                ui::draw_pill_chip(
                    ui,
                    &format!("Conflict: {}", conflicts.join(", ")),
                    theme::WARNING_BG,
                    theme::WARNING_TEXT,
                    Some(UiIcon::Warning),
                );
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format_bytes(m.size_bytes))
                        .font(theme::font_mono(10.4))
                        .color(theme::TEXT_MUTED),
                );
            });
        });
    }
}

// ---------------------------------------------------------------------------
// 1. Mod Detail Modal
// ---------------------------------------------------------------------------

fn render_mod_detail_modal(
    ctx: &Context,
    resource_id: u32,
    gallery_index: usize,
    tab: DetailTab,
    slide_y: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = (screen.width() * 0.88).clamp(560.0, 860.0);
    let h = (screen.height() * 0.84).clamp(420.0, 640.0);
    let pos = pos2(
        screen.center().x - w * 0.5,
        screen.center().y - h * 0.5 + slide_y,
    );

    Area::new(Id::new("modal_mod_detail"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            modal_shell(ui, w, h, 18, |ui| {
                // Close button pinned top-right
                let content_w = w - 32.0;
                let detail = state.mod_detail_cache.get(&resource_id);

                if detail.is_none() {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Mod Details")
                                .font(theme::font_bold(16.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if close_x_button(ui) {
                                actions.push(UiAction::DismissModal);
                            }
                        });
                    });
                    ui.add_space(20.0);
                    if let Some(err) = state.mod_detail_error {
                        if ui::draw_empty_state(
                            ui,
                            UiIcon::WifiOff,
                            "Couldn't load mod details",
                            err,
                            Some("Retry"),
                        ) {
                            actions.push(UiAction::OpenModDetail(resource_id));
                        }
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.add_space(40.0);
                            let (bar_r, _) = ui.allocate_exact_size(vec2(240.0, 8.0), Sense::hover());
                            theme::paint_progress_bar(ui.painter(), bar_r, 0.0, true, state.now_sec);
                            ui.add_space(12.0);
                            ui.label(
                                egui::RichText::new("Loading mod details…")
                                    .font(theme::font_semibold(13.0))
                                    .color(theme::TEXT_SECONDARY),
                            );
                        });
                        ctx.request_repaint_after(std::time::Duration::from_millis(60));
                    }
                    return;
                }

                let detail = detail.unwrap();
                let s = &detail.summary;

                // Top header bar with title + close `×`
                ui.horizontal(|ui| {
                    ui.set_width(content_w);
                    ui.vertical(|ui| {
                        ui.set_max_width(content_w - 44.0);
                        ui.label(
                            egui::RichText::new(strip_sm64_color_codes(&s.title))
                                .font(theme::font_extrabold(20.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("by ")
                                    .font(theme::font_regular(12.0))
                                    .color(theme::TEXT_MUTED),
                            );
                            ui.label(
                                egui::RichText::new(&s.author)
                                    .font(theme::font_bold(12.0))
                                    .color(theme::LINK_BLUE),
                            );
                            if let Some(cat) = s.category_name.as_deref() {
                                if !cat.trim().is_empty() {
                                    let (bg, fg) = theme::tag_colors(cat);
                                    ui::draw_pill_chip(ui, cat, bg, fg, None);
                                }
                            }
                            if s.featured {
                                ui::draw_pill_chip(
                                    ui,
                                    "Featured",
                                    theme::FEATURED_PILL_BG,
                                    theme::FEATURED_PILL_TEXT,
                                    Some(UiIcon::Star),
                                );
                            }
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        if close_x_button(ui) {
                            actions.push(UiAction::DismissModal);
                        }
                    });
                });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);

                // Two-column split: Left 62% (gallery + tabs), Right 38% (sticky CTA + metadata)
                let gap = 16.0;
                let left_w = ((content_w - gap) * 0.62).floor();
                let right_w = (content_w - gap - left_w).max(200.0);
                let body_h = (h - 118.0).max(220.0);

                ui.horizontal_top(|ui| {
                    // Left Column
                    ui.vertical(|ui| {
                        ui.set_width(left_w);
                        egui::ScrollArea::vertical()
                            .id_salt(("detail_left_scroll", resource_id))
                            .max_height(body_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(left_w - 8.0);
                                render_detail_gallery(ui, left_w - 8.0, detail, gallery_index, state, actions);
                                ui.add_space(12.0);

                                // Tabs
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                                    let tabs = [
                                        (DetailTab::Overview, "Overview".to_string()),
                                        (
                                            DetailTab::Dependencies,
                                            if detail.dependencies.is_empty() {
                                                "Dependencies".to_string()
                                            } else {
                                                format!("Dependencies ({})", detail.dependencies.len())
                                            },
                                        ),
                                        (
                                            DetailTab::History,
                                            if detail.version_history.is_empty() {
                                                "History".to_string()
                                            } else {
                                                format!("History ({})", detail.version_history.len())
                                            },
                                        ),
                                    ];
                                    for (t_val, lbl) in tabs {
                                        if detail_tab_pill(ui, &lbl, tab == t_val) {
                                            actions.push(UiAction::SetDetailTab(t_val));
                                        }
                                    }
                                });
                                ui.add_space(10.0);

                                match tab {
                                    DetailTab::Overview => {
                                        render_detail_overview(ui, detail, actions);
                                    }
                                    DetailTab::Dependencies => {
                                        render_detail_dependencies(ui, detail, actions);
                                    }
                                    DetailTab::History => {
                                        render_detail_history(ui, detail, actions);
                                    }
                                }
                                ui.add_space(20.0);
                            });
                    });

                    ui.add_space(gap);

                    // Right Sticky Column (CTA + real metadata rows)
                    ui.vertical(|ui| {
                        ui.set_width(right_w);
                        egui::ScrollArea::vertical()
                            .id_salt(("detail_right_scroll", resource_id))
                            .max_height(body_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                render_detail_sidebar(ui, right_w - 6.0, detail, state, actions);
                                ui.add_space(16.0);
                            });
                    });
                });
            });
        });
}

fn render_detail_gallery(
    ui: &mut Ui,
    w: f32,
    detail: &ModDetail,
    gallery_index: usize,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let urls: Vec<&str> = if !detail.gallery_urls.is_empty() {
        detail.gallery_urls.iter().map(String::as_str).collect()
    } else if let Some(icon) = detail.summary.icon_url.as_deref() {
        vec![icon]
    } else {
        Vec::new()
    };

    let idx = if urls.is_empty() {
        0
    } else {
        gallery_index % urls.len()
    };
    let h = (w * 0.44).clamp(150.0, 220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let rad = CornerRadius::same(12);

    let tex = urls
        .get(idx)
        .copied()
        .and_then(|u| ui::get_or_request_thumb(state.thumb_textures, Some(u), actions))
        .or(state.textures.placeholder_thumb.as_ref());

    if let Some(t) = tex {
        theme::draw_cover_image_painter(ui.painter(), rect, t, rad, 1.0, 0.5, Color32::WHITE);
    } else {
        theme::paint_v_gradient(ui.painter(), rect, rad, theme::FEATURED_FALLBACK_LEFT, theme::FEATURED_FALLBACK_RIGHT);
        theme::draw_icon(ui.painter(), rect.center(), 36.0, UiIcon::Cube, Color32::from_rgba_unmultiplied(255, 255, 255, 160));
    }
    theme::stroke_inside(ui.painter(), rect, rad, Stroke::new(1.0_f32, theme::CARD_BORDER));

    if urls.len() > 1 {
        let prev_r = Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(28.0, 28.0));
        let next_r = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(28.0, 28.0));
        let p_resp = ui.interact(prev_r, Id::new("detail_gal_prev"), Sense::click());
        let n_resp = ui.interact(next_r, Id::new("detail_gal_next"), Sense::click());

        for (r, resp, ic) in [(prev_r, &p_resp, UiIcon::ArrowLeft), (next_r, &n_resp, UiIcon::ArrowRight)] {
            ui.painter().circle_filled(
                r.center(),
                13.0,
                if resp.hovered() {
                    Color32::from_rgba_unmultiplied(15, 23, 42, 200)
                } else {
                    Color32::from_rgba_unmultiplied(15, 23, 42, 130)
                },
            );
            theme::draw_icon(ui.painter(), r.center(), 12.0, ic, Color32::WHITE);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
        if p_resp.clicked() {
            actions.push(UiAction::SetDetailGalleryIndex(if idx == 0 { urls.len() - 1 } else { idx - 1 }));
        }
        if n_resp.clicked() {
            actions.push(UiAction::SetDetailGalleryIndex((idx + 1) % urls.len()));
        }

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
            for (i, u) in urls.iter().enumerate() {
                let (tr, resp) = ui.allocate_exact_size(vec2(56.0, 34.0), Sense::click());
                let ttex = ui::get_or_request_thumb(state.thumb_textures, Some(u), actions);
                if let Some(t) = ttex {
                    theme::draw_cover_image_painter(ui.painter(), tr, t, CornerRadius::same(6), 1.0, 0.5, Color32::WHITE);
                } else {
                    ui.painter().rect_filled(tr, CornerRadius::same(6), theme::PROGRESS_TRACK);
                }
                if i == idx {
                    theme::stroke_inside(ui.painter(), tr, CornerRadius::same(6), Stroke::new(2.0_f32, theme::NAV_ACTIVE_TOP));
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    actions.push(UiAction::SetDetailGalleryIndex(i));
                }
            }
        });
    }
}

fn render_detail_overview(ui: &mut Ui, detail: &ModDetail, actions: &mut Vec<UiAction>) {
    if !detail.incompatible_hints.is_empty() {
        egui::Frame::NONE
            .fill(theme::WARNING_BG)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Incompatibility notes: {}",
                        detail.incompatible_hints.join(", ")
                    ))
                    .font(theme::font_semibold(11.6))
                    .color(theme::WARNING_TEXT),
                );
            });
        ui.add_space(8.0);
    }

    let text = strip_sm64_color_codes(&detail.description_text);
    if text.trim().is_empty() {
        ui.label(
            egui::RichText::new(strip_sm64_color_codes(&detail.summary.tagline))
                .font(theme::font_regular(12.8))
                .color(theme::TEXT_SECONDARY),
        );
    } else {
        for para in text.split('\n') {
            let trimmed = para.trim();
            if trimmed.is_empty() {
                ui.add_space(5.0);
                continue;
            }
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                if ui.link(trimmed).clicked() {
                    actions.push(UiAction::OpenUrl(trimmed.to_string()));
                }
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                    let mut buf = String::new();
                    for tok in trimmed.split_whitespace() {
                        if tok.starts_with("https://") || tok.starts_with("http://") {
                            if !buf.is_empty() {
                                ui.label(egui::RichText::new(buf.trim_end()).font(theme::font_regular(12.5)).color(theme::TEXT_SECONDARY));
                                buf.clear();
                            }
                            let clean = tok.trim_end_matches(['.', ',', ')', ';', ':']);
                            if ui.link(clean).clicked() {
                                actions.push(UiAction::OpenUrl(clean.to_string()));
                            }
                        } else {
                            if !buf.is_empty() {
                                buf.push(' ');
                            }
                            buf.push_str(tok);
                        }
                    }
                    if !buf.is_empty() {
                        ui.label(egui::RichText::new(buf).font(theme::font_regular(12.5)).color(theme::TEXT_SECONDARY));
                    }
                });
            }
        }
    }

    if !detail.tags.is_empty() {
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new("Tags")
                .font(theme::font_bold(12.0))
                .color(theme::TEXT_MUTED),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for tag in &detail.tags {
                let (bg, fg) = theme::tag_colors(tag);
                ui::draw_pill_chip(ui, tag, bg, fg, None);
            }
        });
    }
}

fn render_detail_dependencies(ui: &mut Ui, detail: &ModDetail, actions: &mut Vec<UiAction>) {
    if detail.dependencies.is_empty() {
        ui.label(
            egui::RichText::new("No declared dependencies for this mod.")
                .font(theme::font_regular(12.5))
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    for dep in &detail.dependencies {
        let (lbl, bg, fg) = dep_status_badge(dep.status);
        egui::Frame::NONE
            .fill(Color32::from_rgb(0xFA, 0xF7, 0xF3))
            .corner_radius(CornerRadius::same(10))
            .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::draw_pill_chip(ui, lbl, bg, fg, None);
                    ui.label(
                        egui::RichText::new(&dep.name)
                            .font(theme::font_bold(12.4))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Open").clicked() {
                            actions.push(UiAction::OpenUrl(dep.url.clone()));
                        }
                        ui.label(
                            egui::RichText::new(dep_reason_label(dep.reason))
                                .font(theme::font_regular(11.0))
                                .color(theme::TEXT_MUTED),
                        );
                    });
                });
            });
        ui.add_space(6.0);
    }
}

fn render_detail_history(ui: &mut Ui, detail: &ModDetail, actions: &mut Vec<UiAction>) {
    if detail.version_history.is_empty() {
        ui.label(
            egui::RichText::new("No version history entries returned for this mod.")
                .font(theme::font_regular(12.5))
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    for v in &detail.version_history {
        egui::Frame::NONE
            .fill(Color32::from_rgb(0xFA, 0xF7, 0xF3))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&v.version)
                            .font(theme::font_bold(12.2))
                            .color(theme::TEXT_PRIMARY),
                    );
                    if let Some(ts) = v.released_ts {
                        ui.label(
                            egui::RichText::new(format_date(ts))
                                .font(theme::font_regular(11.4))
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    if let Some(dl) = v.downloads {
                        ui.label(
                            egui::RichText::new(format!("{} downloads", format_count(dl)))
                                .font(theme::font_regular(11.4))
                                .color(theme::TEXT_SECONDARY),
                        );
                    }
                    if let Some(url) = v.download_url.as_deref() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Download").clicked() {
                                actions.push(UiAction::OpenUrl(url.to_string()));
                            }
                        });
                    }
                });
            });
        ui.add_space(5.0);
    }
}

fn render_detail_sidebar(
    ui: &mut Ui,
    w: f32,
    detail: &ModDetail,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let s = &detail.summary;
    let inst = state.installed_match(s);
    let upd = state.update_match(s);
    let job = state.active_job_for(s.id);

    // Sticky CTA Card
    egui::Frame::NONE
        .fill(Color32::from_rgb(0xFA, 0xF6, 0xF1))
        .corner_radius(CornerRadius::same(14))
        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(w - 24.0);
            let btn_w = w - 24.0;

            if let Some(j) = job {
                let (bar_r, _) = ui.allocate_exact_size(vec2(btn_w, 8.0), Sense::hover());
                let (pct, indet, txt) = match &j.state {
                    DownloadJobState::Downloading => match j.total_bytes.filter(|&t| t > 0) {
                        Some(t) => {
                            let p = (j.downloaded_bytes as f64 / t as f64).clamp(0.0, 1.0) as f32;
                            (p, false, format!("Downloading {}%", (p * 100.0).round() as u32))
                        }
                        None => (0.0, true, "Downloading…".to_string()),
                    },
                    DownloadJobState::Extracting => (0.0, true, "Extracting…".to_string()),
                    DownloadJobState::Resolving => (0.0, true, "Resolving…".to_string()),
                    _ => (0.0, false, "Queued…".to_string()),
                };
                ui.label(egui::RichText::new(txt).font(theme::font_bold(12.2)).color(theme::INFO_TEXT));
                theme::paint_progress_bar(ui.painter(), bar_r, pct, indet, state.now_sec);
            } else if let Some(u) = upd {
                let game_running = state.game_status.is_running;
                let (r, _) = ui.allocate_exact_size(vec2(btn_w, 38.0), Sense::hover());
                let resp = ui::draw_gradient_cta(
                    ui,
                    r,
                    &format!("Update to {}", u.latest_version),
                    Some(UiIcon::Refresh),
                    theme::UPDATE_TOP,
                    theme::UPDATE_BOTTOM,
                    theme::UPDATE_TEXT,
                    !game_running,
                );
                let tip = if game_running {
                    "Close SM64CoopDX first"
                } else {
                    "Download and install this update"
                };
                if resp.on_hover_text(tip).clicked() && !game_running {
                    actions.push(UiAction::RequestUpdateMod(u.clone()));
                }
            } else if let Some(m) = inst {
                let game_running = state.game_status.is_running;
                ui::draw_pill_chip(ui, "Installed", theme::SUCCESS_BG, theme::SUCCESS_TEXT, Some(UiIcon::Check));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let (rr, _) = ui.allocate_exact_size(vec2((btn_w - 6.0) * 0.5, 32.0), Sense::hover());
                    let reinst_resp = ui::draw_gradient_cta(
                        ui,
                        rr,
                        "Reinstall",
                        Some(UiIcon::Refresh),
                        theme::INSTALL_TOP,
                        theme::INSTALL_BOTTOM,
                        theme::TEXT_INVERSE,
                        !game_running,
                    );
                    let reinst_tip = if game_running {
                        "Close SM64CoopDX first"
                    } else {
                        "Reinstall mod"
                    };
                    if reinst_resp.on_hover_text(reinst_tip).clicked() && !game_running {
                        actions.push(UiAction::ReinstallMod(m.clone()));
                    }
                    if !m.is_builtin {
                        let rem_r = ui.add_enabled(
                            !state.game_status.is_running,
                            egui::Button::new(
                                egui::RichText::new("Remove")
                                    .font(theme::font_bold(12.0))
                                    .color(theme::ERROR_TEXT),
                            )
                            .fill(theme::ERROR_BG)
                            .min_size(vec2((btn_w - 6.0) * 0.5, 32.0))
                            .corner_radius(CornerRadius::same(9)),
                        );
                        if rem_r
                            .on_hover_text(if state.game_status.is_running {
                                "Close SM64CoopDX to remove mods"
                            } else {
                                "Remove mod from disk"
                            })
                            .clicked()
                        {
                            actions.push(UiAction::RequestRemoveMod(m.clone()));
                        }
                    }
                });
            } else {
                let (r, _) = ui.allocate_exact_size(vec2(btn_w, 38.0), Sense::hover());
                if ui::draw_gradient_cta(
                    ui,
                    r,
                    "Install Mod",
                    Some(UiIcon::Download),
                    theme::INSTALL_TOP,
                    theme::INSTALL_BOTTOM,
                    theme::TEXT_INVERSE,
                    true,
                )
                .clicked()
                {
                    actions.push(UiAction::RequestInstallDetail(detail.clone()));
                }
            }

            ui.add_space(8.0);
            if modal_secondary_btn(ui, btn_w, UiIcon::ExternalLink, "Open Website") {
                actions.push(UiAction::OpenUrl(s.url.clone()));
            }
            if let Some(ext) = detail.external_url.as_deref() {
                ui.add_space(4.0);
                let ext_lbl = if ext.to_ascii_lowercase().contains("github.com") {
                    "Open Release Page"
                } else {
                    "External Download"
                };
                if modal_secondary_btn_tip(
                    ui,
                    btn_w,
                    UiIcon::ExternalLink,
                    ext_lbl,
                    "Opens the external download/release page in your web browser",
                ) {
                    actions.push(UiAction::OpenUrl(ext.to_string()));
                }
            }
        });

    ui.add_space(10.0);

    // Metadata Card (strictly omit any absent row!)
    egui::Frame::NONE
        .fill(Color32::from_rgb(0xFA, 0xF6, 0xF1))
        .corner_radius(CornerRadius::same(14))
        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(w - 24.0);
            ui.label(
                egui::RichText::new("Details")
                    .font(theme::font_bold(13.0))
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            let mut any = false;
            if let Some(v) = s.version.as_deref().filter(|x| !x.trim().is_empty()) {
                meta_row(ui, "Version", v);
                any = true;
            }
            if let Some(dl) = s.downloads {
                meta_row(ui, "Downloads", &format_count(dl));
                any = true;
            }
            if let Some(r) = s.rating {
                let txt = match s.rating_count {
                    Some(rc) => format!("★ {r:.1} ({})", format_count(rc as u64)),
                    None => format!("★ {r:.1}"),
                };
                meta_row(ui, "Rating", &txt);
                any = true;
            }
            if let Some(views) = detail.views {
                meta_row(ui, "Views", &format_count(views));
                any = true;
            }
            if let Some(ts) = s.created_ts {
                meta_row(ui, "First Release", &format_date(ts));
                any = true;
            }
            if let Some(ts) = s.updated_ts {
                meta_row(ui, "Last Update", &format_relative_time(ts));
                any = true;
            }
            let host = match s.download_mode {
                DownloadModeHint::ExternalGitHub => Some("GitHub Release"),
                DownloadModeHint::MultiFile => Some("Multi-file archive"),
                DownloadModeHint::Direct => Some("Direct download"),
                DownloadModeHint::Unknown => None,
            };
            if let Some(h_lbl) = host {
                meta_row(ui, "Format / Host", h_lbl);
                any = true;
            }
            if !any {
                ui.label(
                    egui::RichText::new("No extra metadata reported.")
                        .font(theme::font_regular(11.4))
                        .color(theme::TEXT_MUTED),
                );
            }
        });
}

// ---------------------------------------------------------------------------
// 2. Dependency Checker Modal
// ---------------------------------------------------------------------------

fn render_dependency_modal(
    ctx: &Context,
    prompt: &PendingDependencyPrompt,
    slide_y: f32,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = (screen.width() * 0.82).clamp(460.0, 580.0);
    let pos = pos2(screen.center().x - w * 0.5, screen.center().y - 220.0 + slide_y);

    let missing_count = prompt
        .dependencies
        .iter()
        .filter(|d| matches!(d.status, DependencyStatus::Missing | DependencyStatus::VersionMismatch))
        .count();

    Area::new(Id::new("modal_dependency_prompt"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            modal_shell(ui, w, 0.0, 16, |ui| {
                let cw = w - 32.0;
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Required Dependencies")
                            .font(theme::font_extrabold(18.0))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_x_button(ui) {
                            actions.push(UiAction::DismissModal);
                        }
                    });
                });
                ui.add_space(6.0);

                // Parent mod card
                let ps = &prompt.parent_mod.summary;
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0xF7, 0xF3, 0xEE))
                    .corner_radius(CornerRadius::same(11))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(cw - 20.0);
                        ui.horizontal(|ui| {
                            let (tr, _) = ui.allocate_exact_size(vec2(52.0, 36.0), Sense::hover());
                            let tex = ui::get_or_request_thumb(state.thumb_textures, ps.icon_url.as_deref(), actions)
                                .or(state.textures.placeholder_thumb.as_ref());
                            if let Some(t) = tex {
                                theme::draw_cover_image_painter(ui.painter(), tr, t, CornerRadius::same(6), 1.0, 0.5, Color32::WHITE);
                            }
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(strip_sm64_color_codes(&ps.title))
                                        .font(theme::font_bold(13.0))
                                        .color(theme::TEXT_PRIMARY),
                                );
                                ui.label(
                                    egui::RichText::new(format!("by {}", ps.author))
                                        .font(theme::font_regular(11.2))
                                        .color(theme::TEXT_MUTED),
                                );
                            });
                        });
                    });

                ui.add_space(10.0);

                if prompt.resolving {
                    let (bar_r, _) = ui.allocate_exact_size(vec2(cw, 6.0), Sense::hover());
                    theme::paint_progress_bar(ui.painter(), bar_r, 0.0, true, state.now_sec);
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("Checking dependency versions and local installs…")
                            .font(theme::font_regular(11.8))
                            .color(theme::TEXT_SECONDARY),
                    );
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                    ui.add_space(8.0);
                }

                // Dependency table
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    for dep in &prompt.dependencies {
                        let (lbl, bg, fg) = dep_status_badge(dep.status);
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(0xFB, 0xF9, 0xF7))
                            .corner_radius(CornerRadius::same(9))
                            .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(cw - 24.0);
                                ui.horizontal(|ui| {
                                    ui::draw_pill_chip(ui, lbl, bg, fg, None);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new(&dep.name)
                                                .font(theme::font_bold(12.2))
                                                .color(theme::TEXT_PRIMARY),
                                        );
                                        let req_lat = match (&dep.required_version, &dep.latest_version) {
                                            (Some(r), Some(l)) => format!("Req: {r}  •  Latest: {l}"),
                                            (Some(r), None) => format!("Req: {r}"),
                                            (None, Some(l)) => format!("Latest: {l}"),
                                            (None, None) => "Version unspecified".to_string(),
                                        };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{req_lat}  •  {}",
                                                dep_reason_label(dep.reason)
                                            ))
                                            .font(theme::font_regular(10.8))
                                            .color(theme::TEXT_MUTED),
                                        );
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("Link").clicked() {
                                            actions.push(UiAction::OpenUrl(dep.url.clone()));
                                        }
                                    });
                                });
                            });
                        ui.add_space(5.0);
                    }
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let primary_lbl = if prompt.resolving {
                        "Resolving…".to_string()
                    } else {
                        format!("Install All ({missing_count})")
                    };
                    let (ir, _) = ui.allocate_exact_size(vec2(150.0, 34.0), Sense::hover());
                    if ui::draw_gradient_cta(
                        ui,
                        ir,
                        &primary_lbl,
                        Some(UiIcon::Download),
                        theme::INSTALL_TOP,
                        theme::INSTALL_BOTTOM,
                        theme::TEXT_INVERSE,
                        !prompt.resolving && missing_count > 0,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ConfirmInstallDependencies {
                            parent: prompt.parent_mod.clone(),
                            parent_option: prompt.parent_option.clone(),
                            install_missing: true,
                        });
                    }

                    if modal_secondary_btn(ui, 82.0, UiIcon::Close, "Cancel") {
                        actions.push(UiAction::DismissModal);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let skip_resp = ui.link(
                            egui::RichText::new("Skip & Install Parent Only")
                                .font(theme::font_semibold(11.4))
                                .color(theme::WARNING_TEXT),
                        );
                        if skip_resp
                            .on_hover_text("Warning: this mod may fail to load without its declared dependencies.")
                            .clicked()
                        {
                            actions.push(UiAction::ConfirmInstallDependencies {
                                parent: prompt.parent_mod.clone(),
                                parent_option: prompt.parent_option.clone(),
                                install_missing: false,
                            });
                        }
                    });
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 3. File / Asset Picker Modal
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_file_picker_modal(
    ctx: &Context,
    resource_id: u32,
    title: &str,
    url: &str,
    icon_url: Option<&str>,
    version: Option<&str>,
    category_id: Option<u32>,
    is_update: bool,
    existing_local_key: Option<&str>,
    options: &[crate::models::DownloadOption],
    slide_y: f32,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = (screen.width() * 0.80).clamp(420.0, 540.0);
    let pos = pos2(screen.center().x - w * 0.5, screen.center().y - 190.0 + slide_y);

    Area::new(Id::new("modal_file_picker"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            modal_shell(ui, w, 0.0, 16, |ui| {
                let cw = w - 32.0;
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Select File to Download")
                            .font(theme::font_extrabold(17.5))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_x_button(ui) {
                            actions.push(UiAction::DismissModal);
                        }
                    });
                });
                ui.label(
                    egui::RichText::new(strip_sm64_color_codes(title))
                        .font(theme::font_semibold(12.2))
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(10.0);

                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for opt in options {
                        let (r, resp) = ui.allocate_exact_size(vec2(cw - 8.0, 50.0), Sense::click());
                        let p = ui.painter();
                        let rad = CornerRadius::same(10);
                        p.rect_filled(
                            r,
                            rad,
                            if resp.hovered() {
                                theme::INFO_BG
                            } else {
                                Color32::from_rgb(0xFA, 0xF7, 0xF3)
                            },
                        );
                        theme::stroke_inside(
                            p,
                            r,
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

                        let (b_lbl, b_bg, b_fg) = if opt.is_github_asset {
                            ("GitHub Release", theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT)
                        } else {
                            ("Hosted File", theme::INFO_BG, theme::INFO_TEXT)
                        };
                        let bgal = p.layout_no_wrap(b_lbl.to_string(), theme::font_semibold(10.0), b_fg);
                        let badge_w = bgal.size().x + 15.0;

                        theme::draw_icon(p, pos2(r.left() + 20.0, r.center().y), 16.0, UiIcon::Download, theme::INFO_TEXT);
                        let max_name_w = (r.width() - 38.0 - badge_w - 22.0).max(80.0);
                        let mut fn_job = egui::text::LayoutJob::single_section(
                            opt.filename.clone(),
                            egui::TextFormat::simple(theme::font_bold(12.4), theme::TEXT_PRIMARY),
                        );
                        fn_job.wrap.max_width = max_name_w;
                        fn_job.wrap.max_rows = 1;
                        fn_job.wrap.break_anywhere = true;
                        fn_job.wrap.overflow_character = Some('…');
                        let fg = p.layout_job(fn_job);
                        p.galley(pos2(r.left() + 38.0, r.top() + 8.0), fg, theme::TEXT_PRIMARY);

                        let sub = opt
                            .size_bytes
                            .map(format_bytes)
                            .unwrap_or_else(|| "Size unknown".to_string());
                        let sg = p.layout_no_wrap(sub, theme::font_regular(11.0), theme::TEXT_MUTED);
                        p.galley(pos2(r.left() + 38.0, r.top() + 27.0), sg, theme::TEXT_MUTED);

                        ui::paint_pill_chip(
                            p,
                            pos2(r.right() - badge_w - 10.0, r.center().y - 10.0),
                            b_lbl,
                            b_bg,
                            b_fg,
                            None,
                            20.0,
                            10.0,
                            None,
                        );

                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            actions.push(UiAction::SelectDownloadOption {
                                resource_id,
                                title: title.to_string(),
                                url: url.to_string(),
                                icon_url: icon_url.map(str::to_string),
                                version: version.map(str::to_string),
                                category_id,
                                is_update,
                                existing_local_key: existing_local_key.map(str::to_string),
                                option: opt.clone(),
                            });
                        }
                        ui.add_space(6.0);
                    }
                });

                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if modal_secondary_btn(ui, 88.0, UiIcon::Close, "Cancel") {
                        actions.push(UiAction::DismissModal);
                    }
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 4. Confirm Remove Modal
// ---------------------------------------------------------------------------

fn render_confirm_remove_modal(
    ctx: &Context,
    m: &crate::models::InstalledMod,
    slide_y: f32,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = (screen.width() * 0.78).clamp(380.0, 460.0);
    let pos = pos2(screen.center().x - w * 0.5, screen.center().y - 120.0 + slide_y);

    Area::new(Id::new("modal_confirm_remove"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            modal_shell(ui, w, 0.0, 16, |ui| {
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                    ui.painter().circle_filled(ir.center(), 16.0, theme::ERROR_BG);
                    theme::draw_icon(ui.painter(), ir.center(), 16.0, UiIcon::Trash, theme::ERROR_TEXT);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("Remove Mod?")
                                .font(theme::font_extrabold(17.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.label(
                            egui::RichText::new(strip_sm64_color_codes(&m.display_name))
                                .font(theme::font_bold(12.8))
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                });

                ui.add_space(10.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(0xFA, 0xF5, 0xF1))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(m.path.display().to_string())
                                .font(theme::font_mono(10.8))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.label(
                            egui::RichText::new(format!("Size on disk: {}", format_bytes(m.size_bytes)))
                                .font(theme::font_semibold(11.4))
                                .color(theme::TEXT_MUTED),
                        );
                    });

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("This permanently deletes the mod files from disk.")
                        .font(theme::font_regular(12.0))
                        .color(theme::ERROR_TEXT),
                );
                ui.add_space(12.0);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (rem_r, _) = ui.allocate_exact_size(vec2(124.0, 34.0), Sense::hover());
                    if ui::draw_gradient_cta(
                        ui,
                        rem_r,
                        "Remove Mod",
                        Some(UiIcon::Trash),
                        theme::LAUNCH_TOP,
                        theme::LAUNCH_BOTTOM,
                        theme::TEXT_INVERSE,
                        true,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ConfirmRemoveMod(m.local_key.clone()));
                    }
                    if modal_secondary_btn(ui, 88.0, UiIcon::Close, "Cancel") {
                        actions.push(UiAction::DismissModal);
                    }
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 5. Launch Menu Popover
// ---------------------------------------------------------------------------

fn render_launch_menu_popover(
    ctx: &Context,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let screen = ctx.screen_rect();
    let w = 236.0;
    let anchor = ctx
        .data(|d| d.get_temp::<Rect>(Id::new("launch_menu_anchor_rect")))
        .unwrap_or_else(|| Rect::from_min_size(pos2(screen.right() - w - 32.0, 140.0), vec2(180.0, 38.0)));
    let pos = pos2((anchor.right() - w).clamp(8.0, screen.right() - w - 8.0), anchor.bottom() + 6.0);
    let can_launch = state.game_status.is_valid;

    let resp = Area::new(Id::new("hero_launch_menu_popover"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(CornerRadius::same(13))
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::modal_shadow())
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(w - 12.0);
                    let row = |ui: &mut Ui, ic: UiIcon, lbl: &str, enabled: bool| -> bool {
                        let (r, resp) = ui.allocate_exact_size(
                            vec2(w - 12.0, 30.0),
                            if enabled { Sense::click() } else { Sense::hover() },
                        );
                        if enabled && resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(8), theme::NAV_HOVER_BG);
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let fg = if enabled { theme::TEXT_PRIMARY } else { theme::DISABLED_TEXT };
                        theme::draw_icon(ui.painter(), pos2(r.left() + 14.0, r.center().y), 13.0, ic, if enabled { theme::TEXT_SECONDARY } else { theme::DISABLED_TEXT });
                        let g = ui.painter().layout_no_wrap(lbl.to_string(), theme::font_semibold(12.0), fg);
                        ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y * 0.5), g, fg);
                        enabled && resp.clicked()
                    };

                    if row(ui, UiIcon::Play, "Launch SM64CoopDX", can_launch) {
                        actions.push(UiAction::LaunchGame(LaunchOptions::default()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if row(ui, UiIcon::Activity, "Launch with Console (--console)", can_launch) {
                        actions.push(UiAction::LaunchGame(LaunchOptions {
                            console: true,
                            ..LaunchOptions::default()
                        }));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if row(ui, UiIcon::Layers, "Launch Vanilla (--disable-mods)", can_launch) {
                        actions.push(UiAction::LaunchGame(LaunchOptions {
                            disable_mods: true,
                            ..LaunchOptions::default()
                        }));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if row(ui, UiIcon::ArrowRight, "Skip Intro (--skip-intro)", can_launch) {
                        actions.push(UiAction::LaunchGame(LaunchOptions {
                            skip_intro: true,
                            ..LaunchOptions::default()
                        }));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }

                    ui.add_space(3.0);
                    ui.separator();
                    ui.add_space(3.0);

                    if row(ui, UiIcon::Folder, "Open Game Folder", true) {
                        actions.push(UiAction::OpenFolder(state.game_status.install_dir.clone()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                    if row(ui, UiIcon::Folder, "Open Mods Folder", true) {
                        actions.push(UiAction::OpenFolder(state.game_status.effective_install_mods_dir.clone()));
                        actions.push(UiAction::TogglePopover(ActivePopover::None));
                    }
                });
        });

    let pressed_escape = ctx.input(|i| i.key_pressed(Key::Escape));
    let clicked_outside = resp.response.clicked_elsewhere()
        && !ctx.input(|i| {
            i.pointer.any_pressed()
                && anchor.contains(i.pointer.interact_pos().unwrap_or(pos2(-999.0, -999.0)))
        });
    if pressed_escape || clicked_outside {
        actions.push(UiAction::TogglePopover(ActivePopover::None));
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn modal_shell(ui: &mut Ui, w: f32, h: f32, radius: u8, content: impl FnOnce(&mut Ui)) {
    // Absorb clicks/drags across the modal card surface so empty areas never pass through to the scrim.
    ui.scope_builder(egui::UiBuilder::new().sense(Sense::click_and_drag()), |ui| {
        egui::Frame::NONE
            .fill(theme::CARD_BG)
            .corner_radius(CornerRadius::same(radius))
            .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
            .shadow(theme::modal_shadow())
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(w - 32.0);
                if h > 0.0 {
                    ui.set_height(h - 32.0);
                }
                content(ui);
            });
    });
}

fn close_x_button(ui: &mut Ui) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    ui.painter().rect_filled(
        r,
        CornerRadius::same(8),
        if resp.hovered() { theme::ERROR_BG } else { theme::ICON_BTN_BG },
    );
    theme::draw_icon(
        ui.painter(),
        r.center(),
        12.0,
        UiIcon::Close,
        if resp.hovered() { theme::ERROR_TEXT } else { theme::ICON_BTN_FG },
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text("Close (Esc)").clicked()
}

fn detail_tab_pill(ui: &mut Ui, label: &str, active: bool) -> bool {
    let g = ui.fonts(|f| f.layout_no_wrap(label.to_string(), theme::font_bold(12.0), theme::TEXT_PRIMARY));
    let w = g.size().x + 22.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let p = ui.painter();
    let rad = CornerRadius::same(9);
    if active {
        theme::paint_v_gradient(p, r, rad, theme::NAV_ACTIVE_TOP, theme::NAV_ACTIVE_BOTTOM);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_INVERSE);
    } else {
        p.rect_filled(r, rad, if resp.hovered() { theme::NAV_HOVER_BG } else { theme::ICON_BTN_BG });
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_SECONDARY);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn modal_secondary_btn(ui: &mut Ui, w: f32, icon: UiIcon, label: &str) -> bool {
    modal_secondary_btn_tip(ui, w, icon, label, "")
}

fn modal_secondary_btn_tip(ui: &mut Ui, w: f32, icon: UiIcon, label: &str, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    let p = ui.painter();
    let rad = CornerRadius::same(9);
    p.rect_filled(r, rad, if resp.hovered() { theme::NEUTRAL_BTN_HOVER } else { theme::NEUTRAL_BTN_BG });
    theme::stroke_inside(p, r, rad, Stroke::new(1.0_f32, theme::NEUTRAL_BTN_BORDER));
    let g = p.layout_no_wrap(label.to_string(), theme::font_bold(11.8), theme::NEUTRAL_BTN_TEXT);
    let tw = g.size().x + 18.0;
    let tx = r.center().x - tw * 0.5;
    theme::draw_icon(p, pos2(tx + 5.5, r.center().y), 12.0, icon, theme::NEUTRAL_BTN_TEXT);
    p.galley(pos2(tx + 18.0, r.center().y - g.size().y * 0.5), g, theme::NEUTRAL_BTN_TEXT);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if tip.is_empty() {
        resp.clicked()
    } else {
        resp.on_hover_text(tip).clicked()
    }
}

fn meta_row(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(key)
                .font(theme::font_semibold(11.6))
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value)
                    .font(theme::font_bold(11.8))
                    .color(theme::TEXT_PRIMARY),
            );
        });
    });
    ui.add_space(4.0);
}

fn dep_status_badge(status: DependencyStatus) -> (&'static str, Color32, Color32) {
    match status {
        DependencyStatus::Installed => ("Installed", theme::SUCCESS_BG, theme::SUCCESS_TEXT),
        DependencyStatus::Missing => ("Missing", theme::INFO_BG, theme::INFO_TEXT),
        DependencyStatus::VersionMismatch => ("Mismatch", theme::WARNING_BG, theme::WARNING_TEXT),
        DependencyStatus::ExternalOnly => ("External Only", theme::WARNING_BG, theme::WARNING_TEXT),
    }
}

fn dep_reason_label(reason: DependencyReason) -> &'static str {
    match reason {
        DependencyReason::Category => "Category requirement",
        DependencyReason::DescriptionLink => "Description link",
        DependencyReason::KnownLibrary => "Known library",
    }
}

fn format_date(ts: i64) -> String {
    Utc.timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| format_relative_time(ts))
}
