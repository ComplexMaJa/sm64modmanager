#![allow(dead_code)]

use std::collections::HashSet;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, ComboBox, CornerRadius, CursorIcon, Id, Layout, Rect, Sense, Stroke,
    TextureHandle, Ui, pos2, vec2,
};

use crate::models::{
    InstallSource, InstallTargetKind, InstallTargetPref, InstalledMod, ModProfile, ProfileFilter,
    ProfileSort, ViewMode, WindowChromeMode, format_bytes, format_date_short, format_last_played,
    format_last_played_detailed, format_relative_time, strip_sm64_color_codes,
};
use crate::theme::{self, UiIcon};
use crate::ui::{self, InstalledFilter, UiAction, UiState};

// ---------------------------------------------------------------------------
// 1. Installed Mods View
// ---------------------------------------------------------------------------

pub fn render_installed_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let pad_x = 18.0;
    let total_size: u64 = state.installed_mods.iter().map(|m| m.size_bytes).sum();
    let game_running = state.game_status.is_running;

    // View-local search string kept in egui temp memory
    let filter_id = Id::new("installed_local_search");
    let mut local_search = ui
        .ctx()
        .data(|d| d.get_temp::<String>(filter_id))
        .unwrap_or_default();

    egui::ScrollArea::vertical()
        .id_salt("installed_scroll")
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
                        theme::draw_icon(ui.painter(), ir.center(), 19.0, UiIcon::Box, theme::INSTALL_TOP);
                        ui.label(
                            egui::RichText::new("Installed Mods")
                                .font(theme::font_extrabold(20.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui::draw_pill_chip(
                            ui,
                            &format!("{} mods • {}", state.installed_mods.len(), format_bytes(total_size)),
                            theme::INSTALLED_BADGE_BG,
                            theme::INSTALLED_BADGE_TEXT,
                            None,
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if neutral_icon_button(ui, UiIcon::Refresh, "Rescan", true) {
                                actions.push(UiAction::RescanGame);
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "Mods Folder", true) {
                                actions.push(UiAction::OpenFolder(
                                    state.game_status.effective_install_mods_dir.clone(),
                                ));
                            }
                        });
                    });

                    if game_running {
                        ui.add_space(8.0);
                        egui::Frame::NONE
                            .fill(theme::WARNING_BG)
                            .corner_radius(CornerRadius::same(11))
                            .stroke(Stroke::new(1.0_f32, theme::STAR_GOLD))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                    theme::draw_icon(ui.painter(), ir.center(), 14.0, UiIcon::Warning, theme::WARNING_TEXT);
                                    ui.label(
                                        egui::RichText::new(
                                            "SM64CoopDX is running — close the game before enabling, disabling, or removing mods.",
                                        )
                                        .font(theme::font_semibold(12.0))
                                        .color(theme::WARNING_TEXT),
                                    );
                                });
                            });
                    }

                    ui.add_space(10.0);

                    // Filter Pills + Local Search
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for f in InstalledFilter::ALL {
                            let cnt = state
                                .installed_mods
                                .iter()
                                .filter(|m| matches_installed_filter(m, f, state))
                                .count();
                            let active = state.installed_filter == f;
                            if filter_pill_button(ui, &format!("{} ({cnt})", f.label()), active) {
                                actions.push(UiAction::SetInstalledFilter(f));
                            }
                        }

                        ui.add_space(6.0);
                        let sw = (content_w * 0.28).clamp(150.0, 240.0);
                        let (sr, _) = ui.allocate_exact_size(vec2(sw, 28.0), Sense::hover());
                        ui.painter().rect_filled(sr, CornerRadius::same(8), theme::CARD_BG);
                        theme::stroke_inside(ui.painter(), sr, CornerRadius::same(8), Stroke::new(1.0_f32, theme::CARD_BORDER));
                        theme::draw_icon(ui.painter(), pos2(sr.left() + 13.0, sr.center().y), 12.0, UiIcon::Search, theme::TEXT_MUTED);
                        let er = Rect::from_min_max(pos2(sr.left() + 24.0, sr.top() + 3.0), pos2(sr.right() - 8.0, sr.bottom() - 3.0));
                        ui.put(
                            er,
                            egui::TextEdit::singleline(&mut local_search)
                                .id(Id::new("installed_search_box"))
                                .desired_width(er.width().max(60.0))
                                .frame(false)
                                .font(theme::font_regular(12.0))
                                .text_color(theme::TEXT_PRIMARY)
                                .hint_text(egui::RichText::new("Filter installed…").color(theme::TEXT_MUTED)),
                        );
                    });

                    ui.add_space(10.0);

                    // Collect enabled normalized tokens/names for exact Lua `-- incompatible:` conflict checks
                    let needle = local_search.trim().to_ascii_lowercase();
                    let enabled_keys: Vec<(String, String, String, Option<String>)> = state
                        .installed_mods
                        .iter()
                        .filter(|m| m.enabled)
                        .map(|m| {
                            (
                                m.local_key.clone(),
                                m.enable_token.trim().to_ascii_lowercase(),
                                strip_sm64_color_codes(&m.display_name).trim().to_ascii_lowercase(),
                                m.raw_lua_name
                                    .as_deref()
                                    .map(|r| strip_sm64_color_codes(r).trim().to_ascii_lowercase())
                                    .filter(|s| !s.is_empty()),
                            )
                        })
                        .collect();

                    let filtered: Vec<&InstalledMod> = state
                        .installed_mods
                        .iter()
                        .filter(|m| matches_installed_filter(m, state.installed_filter, state))
                        .filter(|m| {
                            if needle.is_empty() {
                                true
                            } else {
                                m.display_name.to_ascii_lowercase().contains(&needle)
                                    || m.author
                                        .as_deref()
                                        .unwrap_or("")
                                        .to_ascii_lowercase()
                                        .contains(&needle)
                                    || m.enable_token.to_ascii_lowercase().contains(&needle)
                            }
                        })
                        .collect();

                    if filtered.is_empty() {
                        let (title, body, btn) = if state.installed_mods.is_empty() {
                            (
                                "No mods found yet",
                                "Install mods from Discover or verify your SM64CoopDX folder in Settings.",
                                Some("Open Settings"),
                            )
                        } else {
                            (
                                "No mods match this filter",
                                "Try selecting All or clearing your local search text.",
                                Some("Show All"),
                            )
                        };
                        if ui::draw_empty_state(ui, UiIcon::Box, title, body, btn) {
                            if state.installed_mods.is_empty() {
                                actions.push(UiAction::Navigate(crate::models::NavSection::Settings));
                            } else {
                                local_search.clear();
                                actions.push(UiAction::SetInstalledFilter(InstalledFilter::All));
                            }
                        }
                    } else {
                        for m in filtered {
                            let conflicts = compute_conflicts(m, &enabled_keys);
                            let upd = m.resource_id.and_then(|rid| {
                                state.updates.iter().find(|u| u.resource_id == rid && !u.skipped)
                            });
                            render_installed_row(ui, content_w, m, upd, &conflicts, game_running, state, actions);
                            ui.add_space(8.0);
                        }
                    }

                    ui.add_space(18.0);
                });
            });
        });

    ui.ctx().data_mut(|d| d.insert_temp(filter_id, local_search));
}

fn matches_installed_filter(m: &InstalledMod, f: InstalledFilter, state: &UiState<'_>) -> bool {
    match f {
        InstalledFilter::All => true,
        InstalledFilter::Enabled => m.enabled,
        InstalledFilter::Disabled => !m.enabled,
        InstalledFilter::BuiltIn => m.is_builtin,
        InstalledFilter::LocalUnmanaged => matches!(m.source, InstallSource::LocalUnmanaged),
        InstalledFilter::Updates => {
            m.update_available
                || m.resource_id
                    .map(|rid| state.updates.iter().any(|u| u.resource_id == rid && !u.skipped))
                    .unwrap_or(false)
        }
    }
}

fn compute_conflicts(
    m: &InstalledMod,
    enabled: &[(String, String, String, Option<String>)],
) -> Vec<String> {
    if !m.enabled || m.incompatible.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for raw in &m.incompatible {
        let token = raw.trim().to_ascii_lowercase();
        let token_stem = token.strip_suffix(".lua").unwrap_or(&token);
        if token.is_empty() {
            continue;
        }
        for (other_key, other_tok, other_name, other_raw) in enabled {
            if other_key == &m.local_key {
                continue;
            }
            let other_tok_stem = other_tok.strip_suffix(".lua").unwrap_or(other_tok);
            let matched = other_tok == &token
                || other_tok_stem == token_stem
                || other_name == &token
                || other_raw.as_deref() == Some(token.as_str());
            if matched {
                hits.push(raw.trim().to_string());
                break;
            }
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

#[allow(clippy::too_many_arguments)]
fn render_installed_row(
    ui: &mut Ui,
    w: f32,
    m: &InstalledMod,
    upd: Option<&crate::models::UpdateCandidate>,
    conflicts: &[String],
    game_running: bool,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let rad = CornerRadius::same(13);
    egui::Frame::NONE
        .fill(theme::CARD_BG)
        .corner_radius(rad)
        .stroke(Stroke::new(
            1.0_f32,
            if !conflicts.is_empty() {
                theme::STAR_GOLD
            } else {
                theme::CARD_BORDER
            },
        ))
        .shadow(theme::card_shadow())
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(w - 24.0);
            ui.horizontal(|ui| {
                // Thumbnail (56x48)
                let (tr, _) = ui.allocate_exact_size(vec2(64.0, 48.0), Sense::hover());
                let tex = ui::get_or_request_thumb(state.thumb_textures, m.icon_url.as_deref(), actions)
                    .or(state.textures.placeholder_thumb.as_ref());
                if let Some(t) = tex {
                    theme::draw_cover_image_painter(ui.painter(), tr, t, CornerRadius::same(8), 1.0, 0.5, Color32::WHITE);
                } else {
                    ui.painter().rect_filled(tr, CornerRadius::same(8), theme::INFO_BG);
                    theme::draw_icon(ui.painter(), tr.center(), 20.0, UiIcon::Box, theme::INFO_TEXT);
                }

                ui.add_space(6.0);

                // Middle info column
                ui.vertical(|ui| {
                    let mid_max = (w - 370.0).max(160.0);
                    ui.set_max_width(mid_max);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        let title = strip_sm64_color_codes(&m.display_name);
                        ui.label(
                            egui::RichText::new(title)
                                .font(theme::font_bold(13.5))
                                .color(if m.enabled { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED }),
                        );

                        // Source badge
                        let (src_lbl, src_bg, src_fg) = if m.target_kind == InstallTargetKind::DynosPack {
                            ("DynOS", Color32::from_rgb(0xC7, 0xF2, 0xEE), Color32::from_rgb(0x11, 0x5E, 0x59))
                        } else if m.is_builtin {
                            ("Built-in", theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT)
                        } else if matches!(m.source, InstallSource::Catalogue { .. }) {
                            ("Managed", theme::INFO_BG, theme::INFO_TEXT)
                        } else {
                            ("Local", theme::NEUTRAL_BTN_BG, theme::TEXT_SECONDARY)
                        };
                        ui::draw_pill_chip(ui, src_lbl, src_bg, src_fg, None);

                        // Location badge
                        ui::draw_pill_chip(
                            ui,
                            if m.is_in_game_dir { "Game Dir" } else { "AppData" },
                            Color32::from_rgb(0xF1, 0xED, 0xE7),
                            theme::TEXT_SECONDARY,
                            None,
                        );

                        if let Some(u) = upd {
                            ui::draw_pill_chip(
                                ui,
                                &format!("Update → {}", u.latest_version),
                                theme::UPDATE_TOP,
                                theme::UPDATE_TEXT,
                                Some(UiIcon::Refresh),
                            );
                        }
                    });

                    // Secondary line: author, version, size
                    let mut parts: Vec<String> = Vec::new();
                    if let Some(a) = m.author.as_deref() {
                        let a = strip_sm64_color_codes(a);
                        if !a.trim().is_empty() {
                            parts.push(format!("by {}", a.trim()));
                        }
                    }
                    let ver = m.installed_version.as_deref().or(m.version.as_deref());
                    if let Some(v) = ver {
                        if !v.trim().is_empty() {
                            parts.push(v.trim().to_string());
                        }
                    }
                    parts.push(format_bytes(m.size_bytes));
                    ui.label(
                        egui::RichText::new(parts.join("  •  "))
                            .font(theme::font_regular(11.4))
                            .color(theme::TEXT_MUTED),
                    );

                    // Lua `-- incompatible:` conflict pill
                    if !conflicts.is_empty() {
                        ui::draw_pill_chip(
                            ui,
                            &format!("Incompatible with: {}", conflicts.join(", ")),
                            theme::WARNING_BG,
                            theme::WARNING_TEXT,
                            Some(UiIcon::Warning),
                        );
                    }
                });

                // Right actions stack
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

                    // Toggle switch (disabled when game is running)
                    let toggle_resp = draw_toggle_switch(ui, m.enabled, !game_running);
                    let tip = if game_running {
                        "Close SM64CoopDX to toggle mods"
                    } else if m.enabled {
                        "Disable mod"
                    } else {
                        "Enable mod"
                    };
                    if toggle_resp.on_hover_text(tip).clicked() && !game_running {
                        actions.push(UiAction::ToggleModEnabled {
                            local_key: m.local_key.clone(),
                            enabled: !m.enabled,
                        });
                    }

                    if !m.is_builtin {
                        let rem_resp = ui.add_enabled(
                            !game_running,
                            egui::Button::new(
                                egui::RichText::new("Remove")
                                    .font(theme::font_semibold(11.4))
                                    .color(if game_running { theme::DISABLED_TEXT } else { theme::ERROR_TEXT }),
                            )
                            .fill(if game_running { theme::DISABLED_BG } else { theme::ERROR_BG })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(7)),
                        );
                        if rem_resp
                            .on_hover_text(if game_running {
                                "Close SM64CoopDX to remove mods"
                            } else {
                                "Remove mod from disk"
                            })
                            .clicked()
                        {
                            actions.push(UiAction::RequestRemoveMod(m.clone()));
                        }
                    }

                    let folder = if m.is_dir {
                        m.path.clone()
                    } else {
                        m.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| m.path.clone())
                    };
                    if small_icon_action_btn(ui, UiIcon::Folder, "Open folder") {
                        actions.push(UiAction::OpenFolder(folder));
                    }

                    if let Some(rid) = m.resource_id {
                        let reinst_tip = if game_running {
                            "Close SM64CoopDX first"
                        } else {
                            "Reinstall mod"
                        };
                        if small_icon_action_btn_enabled(ui, UiIcon::Refresh, reinst_tip, !game_running) {
                            actions.push(UiAction::ReinstallMod(m.clone()));
                        }
                        if small_icon_action_btn(ui, UiIcon::Info, "View details") {
                            actions.push(UiAction::OpenModDetail(rid));
                        }
                    }

                    if let Some(u) = upd {
                        let (ur, _) = ui.allocate_exact_size(vec2(76.0, 26.0), Sense::hover());
                        let u_resp = ui::draw_gradient_cta(
                            ui,
                            ur,
                            "Update",
                            Some(UiIcon::Refresh),
                            theme::UPDATE_TOP,
                            theme::UPDATE_BOTTOM,
                            theme::UPDATE_TEXT,
                            !game_running,
                        );
                        let u_tip = if game_running {
                            "Close SM64CoopDX first"
                        } else {
                            "Update mod"
                        };
                        if u_resp.on_hover_text(u_tip).clicked() && !game_running {
                            actions.push(UiAction::RequestUpdateMod(u.clone()));
                        }
                    }
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 2. Updates View
// ---------------------------------------------------------------------------

pub fn render_updates_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let pad_x = 18.0;
    let active_updates: Vec<_> = state.updates.iter().filter(|u| !u.skipped).collect();
    let skipped_updates: Vec<_> = state.updates.iter().filter(|u| u.skipped).collect();

    egui::ScrollArea::vertical()
        .id_salt("updates_scroll")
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
                        theme::draw_icon(ui.painter(), ir.center(), 19.0, UiIcon::Refresh, theme::INSTALL_TOP);
                        ui.label(
                            egui::RichText::new("Mod Updates")
                                .font(theme::font_extrabold(20.0))
                                .color(theme::TEXT_PRIMARY),
                        );

                        let checked_str = match state.settings.last_update_check_ts {
                            Some(ts) => format!("Last checked {}", format_relative_time(ts)),
                            None => "Not checked yet".to_string(),
                        };
                        ui.label(
                            egui::RichText::new(checked_str)
                                .font(theme::font_regular(12.0))
                                .color(theme::TEXT_MUTED),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);

                            let upd_count = active_updates.len();
                            let game_running = state.game_status.is_running;
                            let (all_r, _) = ui.allocate_exact_size(vec2(142.0, 32.0), Sense::hover());
                            let all_resp = ui::draw_gradient_cta(
                                ui,
                                all_r,
                                &format!("Update All ({upd_count})"),
                                Some(UiIcon::Download),
                                theme::UPDATE_TOP,
                                theme::UPDATE_BOTTOM,
                                theme::UPDATE_TEXT,
                                upd_count > 0 && !game_running,
                            );
                            let all_tip = if game_running {
                                "Close SM64CoopDX first"
                            } else {
                                "Download and install all pending updates"
                            };
                            if all_resp.on_hover_text(all_tip).clicked() && upd_count > 0 && !game_running {
                                actions.push(UiAction::UpdateAll);
                            }

                            let chk_lbl = if state.checking_updates { "Checking…" } else { "Check for Updates" };
                            let (chk_r, _) = ui.allocate_exact_size(vec2(150.0, 32.0), Sense::hover());
                            if ui::draw_gradient_cta(
                                ui,
                                chk_r,
                                chk_lbl,
                                Some(UiIcon::Refresh),
                                theme::INSTALL_TOP,
                                theme::INSTALL_BOTTOM,
                                theme::TEXT_INVERSE,
                                !state.checking_updates,
                            )
                            .clicked()
                            {
                                actions.push(UiAction::CheckForUpdates);
                            }
                        });
                    });

                    // Non-fatal update_errors collapsible notice
                    if !state.update_errors.is_empty() {
                        ui.add_space(10.0);
                        egui::Frame::NONE
                            .fill(theme::WARNING_BG)
                            .corner_radius(CornerRadius::same(11))
                            .stroke(Stroke::new(1.0_f32, theme::STAR_GOLD))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                egui::CollapsingHeader::new(
                                    egui::RichText::new(format!(
                                        "{} mod(s) could not be checked for updates",
                                        state.update_errors.len()
                                    ))
                                    .font(theme::font_bold(12.0))
                                    .color(theme::WARNING_TEXT),
                                )
                                .id_salt("update_errors_collapse")
                                .show(ui, |ui| {
                                    for e in state.update_errors {
                                        ui.label(
                                            egui::RichText::new(format!("• {e}"))
                                                .font(theme::font_regular(11.4))
                                                .color(theme::WARNING_TEXT),
                                        );
                                    }
                                });
                            });
                    }

                    ui.add_space(12.0);

                    if active_updates.is_empty() {
                        egui::Frame::NONE
                            .fill(theme::CARD_BG)
                            .corner_radius(CornerRadius::same(14))
                            .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                            .shadow(theme::card_shadow())
                            .inner_margin(egui::Margin::same(16))
                            .show(ui, |ui| {
                                ui.set_width(content_w - 32.0);
                                ui.vertical_centered(|ui| {
                                    ui.add_space(16.0);
                                    let (cr, _) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::hover());
                                    ui.painter().circle_filled(cr.center(), 25.0, theme::SUCCESS_BG);
                                    theme::draw_icon(ui.painter(), cr.center(), 24.0, UiIcon::Check, theme::SUCCESS_TEXT);
                                    ui.add_space(10.0);
                                    ui.label(
                                        egui::RichText::new(if state.checking_updates {
                                            "Checking installed mods…"
                                        } else {
                                            "All mods are up to date"
                                        })
                                        .font(theme::font_bold(16.0))
                                        .color(theme::TEXT_PRIMARY),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Managed catalogue mods will appear here whenever a newer version is published on mods.sm64coopdx.com.",
                                        )
                                        .font(theme::font_regular(12.2))
                                        .color(theme::TEXT_SECONDARY),
                                    );
                                    ui.add_space(16.0);
                                });
                            });
                    } else {
                        for u in &active_updates {
                            render_update_card(ui, content_w, u, false, state, actions);
                            ui.add_space(8.0);
                        }
                    }

                    // Separate muted section for skipped updates
                    if !skipped_updates.is_empty() {
                        ui.add_space(18.0);
                        ui.label(
                            egui::RichText::new(format!("Skipped Updates ({})", skipped_updates.len()))
                                .font(theme::font_bold(14.0))
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                        for u in &skipped_updates {
                            render_update_card(ui, content_w, u, true, state, actions);
                            ui.add_space(8.0);
                        }
                    }

                    ui.add_space(18.0);
                });
            });
        });
}

fn render_update_card(
    ui: &mut Ui,
    w: f32,
    u: &crate::models::UpdateCandidate,
    skipped: bool,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let rad = CornerRadius::same(13);
    egui::Frame::NONE
        .fill(if skipped { Color32::from_rgb(0xF6, 0xF1, 0xEB) } else { theme::CARD_BG })
        .corner_radius(rad)
        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
        .shadow(theme::card_shadow())
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(w - 24.0);
            ui.horizontal(|ui| {
                let (tr, _) = ui.allocate_exact_size(vec2(64.0, 48.0), Sense::hover());
                let tex = ui::get_or_request_thumb(state.thumb_textures, u.icon_url.as_deref(), actions)
                    .or(state.textures.placeholder_thumb.as_ref());
                if let Some(t) = tex {
                    theme::draw_cover_image_painter(ui.painter(), tr, t, CornerRadius::same(8), 1.0, 0.5, Color32::WHITE);
                } else {
                    ui.painter().rect_filled(tr, CornerRadius::same(8), theme::WARNING_BG);
                }
                ui.add_space(6.0);

                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(strip_sm64_color_codes(&u.title))
                            .font(theme::font_bold(13.8))
                            .color(if skipped { theme::TEXT_MUTED } else { theme::TEXT_PRIMARY }),
                    );
                    ui.horizontal(|ui| {
                        let from = u.installed_version.as_deref().unwrap_or("Unknown");
                        ui::draw_pill_chip(
                            ui,
                            &format!("{from}  →  {}", u.latest_version),
                            if skipped { theme::NEUTRAL_BTN_BG } else { theme::UPDATE_TOP },
                            if skipped { theme::TEXT_SECONDARY } else { theme::UPDATE_TEXT },
                            Some(UiIcon::Refresh),
                        );
                        if let Some(ts) = u.updated_ts {
                            ui.label(
                                egui::RichText::new(format!("Updated {}", format_relative_time(ts)))
                                    .font(theme::font_regular(11.4))
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                    });
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    if skipped {
                        if neutral_icon_button(ui, UiIcon::Refresh, "Restore", true) {
                            actions.push(UiAction::UnskipUpdate(u.resource_id));
                        }
                    } else {
                        let game_running = state.game_status.is_running;
                        let (ur, _) = ui.allocate_exact_size(vec2(92.0, 30.0), Sense::hover());
                        let ur_resp = ui::draw_gradient_cta(
                            ui,
                            ur,
                            "Update",
                            Some(UiIcon::Download),
                            theme::UPDATE_TOP,
                            theme::UPDATE_BOTTOM,
                            theme::UPDATE_TEXT,
                            !game_running,
                        );
                        let ur_tip = if game_running {
                            "Close SM64CoopDX first"
                        } else {
                            "Download and install this update"
                        };
                        if ur_resp.on_hover_text(ur_tip).clicked() && !game_running {
                            actions.push(UiAction::RequestUpdateMod(u.clone()));
                        }
                        if neutral_icon_button(ui, UiIcon::Close, "Skip", true) {
                            actions.push(UiAction::SkipUpdate {
                                resource_id: u.resource_id,
                                version: u.latest_version.clone(),
                            });
                        }
                    }
                    if small_icon_action_btn(ui, UiIcon::Info, "Details") {
                        actions.push(UiAction::OpenModDetail(u.resource_id));
                    }
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 3. Profiles View (Warm-cream light adaptation of split list + inspector)
// ---------------------------------------------------------------------------

const PROFILES_PER_PAGE: usize = 10;

pub fn render_profiles_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let pad_x = 18.0;
    let content_w = (ui.available_width() - pad_x * 2.0).max(320.0);

    ui.add_space(12.0);

    // 1. Top Toolbar Card (Search pill + Sort + Filter + Grid/List + Create Profile)
    ui.horizontal(|ui| {
        ui.add_space(pad_x);
        render_profiles_toolbar(ui, content_w, state, actions);
    });
    ui.add_space(12.0);

    // Filter + sort real profiles
    let needle = state.profile_search.trim().to_ascii_lowercase();
    let mut visible: Vec<&ModProfile> = state
        .profiles
        .iter()
        .filter(|p| {
            if !needle.is_empty()
                && !p.name.to_ascii_lowercase().contains(&needle)
                && !p.description.to_ascii_lowercase().contains(&needle)
            {
                return false;
            }
            let is_active = state.settings.active_profile_id.as_deref() == Some(p.id.as_str());
            let total_enabled = p.enabled_tokens.len() + p.enabled_dynos.len();
            match state.profile_filter {
                ProfileFilter::All => true,
                ProfileFilter::Active => is_active,
                ProfileFilter::Inactive => !is_active,
                ProfileFilter::WithMods => total_enabled > 0,
                ProfileFilter::Empty => total_enabled == 0,
            }
        })
        .collect();

    let asc = state.profile_sort_asc;
    visible.sort_by(|a, b| {
        let ord = match state.profile_sort {
            ProfileSort::LastPlayed => match (a.last_played_at, b.last_played_at) {
                (Some(ta), Some(tb)) => {
                    if asc {
                        ta.cmp(&tb)
                    } else {
                        tb.cmp(&ta)
                    }
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            },
            ProfileSort::Name => {
                let o = a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase());
                if asc { o } else { o.reverse() }
            }
            ProfileSort::EnabledCount => {
                let o = (a.enabled_tokens.len() + a.enabled_dynos.len())
                    .cmp(&(b.enabled_tokens.len() + b.enabled_dynos.len()));
                if asc { o } else { o.reverse() }
            }
            ProfileSort::Created => {
                let o = a.created_at.cmp(&b.created_at);
                if asc { o } else { o.reverse() }
            }
            ProfileSort::Updated => {
                let o = a.updated_at.cmp(&b.updated_at);
                if asc { o } else { o.reverse() }
            }
        };
        ord.then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    // Pagination math
    let total_visible = visible.len();
    let total_pages = total_visible.div_ceil(PROFILES_PER_PAGE).max(1) as u32;
    let current_page = state.profile_page.clamp(1, total_pages);
    let page_start = ((current_page - 1) as usize) * PROFILES_PER_PAGE;
    let page_end = (page_start + PROFILES_PER_PAGE).min(total_visible);
    let page_slice = if page_start < total_visible {
        &visible[page_start..page_end]
    } else {
        &[]
    };

    // Resolve selected profile for the right Inspector card
    let selected_prof = state
        .selected_profile_id
        .and_then(|id| state.profiles.iter().find(|p| p.id == id))
        .or_else(|| page_slice.first().copied())
        .or_else(|| state.profiles.first());

    let stack_vertical = content_w < 860.0;
    let insp_w = if stack_vertical { content_w } else { 310.0 };
    let list_w = if stack_vertical {
        content_w
    } else {
        (content_w - insp_w - 14.0).max(460.0)
    };

    let has_active_filter = !state.profile_search.trim().is_empty()
        || state.profile_filter != ProfileFilter::All;

    egui::ScrollArea::vertical()
        .id_salt("profiles_main_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if stack_vertical {
                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    render_profiles_list_card(
                        ui,
                        list_w,
                        page_slice,
                        total_visible,
                        page_start,
                        page_end,
                        current_page,
                        total_pages,
                        has_active_filter,
                        selected_prof.map(|p| p.id.as_str()),
                        state,
                        actions,
                    );
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    render_profile_inspector_card(ui, insp_w, selected_prof, state, actions);
                });
            } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(pad_x);
                    render_profiles_list_card(
                        ui,
                        list_w,
                        page_slice,
                        total_visible,
                        page_start,
                        page_end,
                        current_page,
                        total_pages,
                        has_active_filter,
                        selected_prof.map(|p| p.id.as_str()),
                        state,
                        actions,
                    );
                    ui.add_space(14.0);
                    render_profile_inspector_card(ui, insp_w, selected_prof, state, actions);
                });
            }
            ui.add_space(18.0);
        });
}

fn render_profiles_toolbar(
    ui: &mut Ui,
    w: f32,
    state: &mut UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    egui::Frame::NONE
        .fill(theme::CARD_BG)
        .corner_radius(CornerRadius::same(14))
        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
        .shadow(theme::card_shadow())
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            let row_w = (w - 24.0).max(280.0);
            ui.set_width(row_w);

            // Reserve exact space for Sort, Filter, Grid/List toggle, and Create Profile CTA
            let fixed_w = 166.0 + 150.0 + 66.0 + 148.0 + 52.0;
            let search_w = (row_w - fixed_w).clamp(140.0, 360.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 6.0);

                // Strictly clipped inline search pill (exact Discover centering math)
                let (pill_rect, _) = ui.allocate_exact_size(vec2(search_w, 34.0), Sense::hover());
                ui.painter().rect_filled(pill_rect, CornerRadius::same(10), Color32::from_rgb(0xF6, 0xF3, 0xEF));
                theme::stroke_inside(
                    ui.painter(),
                    pill_rect,
                    CornerRadius::same(10),
                    Stroke::new(1.0_f32, theme::CARD_BORDER),
                );
                theme::draw_icon(
                    ui.painter(),
                    pos2(pill_rect.left() + 14.0, pill_rect.center().y),
                    13.0,
                    UiIcon::Search,
                    theme::TEXT_MUTED,
                );
                let right_pad = if state.profile_search.is_empty() { 10.0 } else { 28.0 };
                let edit_rect = Rect::from_min_max(
                    pos2(pill_rect.left() + 28.0, pill_rect.top() + 1.0),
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
                    egui::TextEdit::singleline(state.profile_search)
                        .id(Id::new("profiles_search_input"))
                        .desired_width(edit_rect.width().max(40.0))
                        .frame(false)
                        .margin(egui::Margin::ZERO)
                        .vertical_align(Align::Center)
                        .clip_text(true)
                        .font(theme::font_regular(12.2))
                        .text_color(theme::TEXT_PRIMARY)
                        .hint_text(
                            egui::RichText::new("Search profiles…").color(theme::TEXT_MUTED),
                        ),
                );
                if edit.has_focus() {
                    theme::stroke_inside(
                        ui.painter(),
                        pill_rect,
                        CornerRadius::same(10),
                        Stroke::new(1.4_f32, theme::NAV_ACTIVE_TOP),
                    );
                }
                if (edit.has_focus() || edit.lost_focus())
                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    state.profile_search.clear();
                    actions.push(UiAction::SetProfilePage(1));
                }
                if !state.profile_search.is_empty() {
                    let cr = Rect::from_center_size(
                        pos2(pill_rect.right() - 14.0, pill_rect.center().y),
                        vec2(18.0, 18.0),
                    );
                    let cresp = ui.interact(cr, Id::new("profiles_search_clear"), Sense::click());
                    if cresp.hovered() {
                        ui.painter().circle_filled(cr.center(), 8.5, theme::NEUTRAL_BTN_HOVER);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    theme::draw_icon(ui.painter(), cr.center(), 9.0, UiIcon::Close, theme::TEXT_SECONDARY);
                    if cresp.clicked() {
                        state.profile_search.clear();
                        actions.push(UiAction::SetProfilePage(1));
                    }
                }

                ui.add_space(2.0);

                // Sort dropdown
                let mut chosen_sort = state.profile_sort;
                ComboBox::from_id_salt("profiles_sort_combo")
                    .selected_text(
                        egui::RichText::new(format!("Sort: {}", state.profile_sort.label()))
                            .font(theme::font_semibold(11.8))
                            .color(theme::TEXT_PRIMARY),
                    )
                    .width(154.0)
                    .show_ui(ui, |ui| {
                        for s in ProfileSort::ALL {
                            ui.selectable_value(&mut chosen_sort, s, s.label());
                        }
                    });
                if chosen_sort != state.profile_sort {
                    actions.push(UiAction::SetProfileSort(chosen_sort));
                }

                // Filter dropdown
                let mut chosen_filter = state.profile_filter;
                ComboBox::from_id_salt("profiles_filter_combo")
                    .selected_text(
                        egui::RichText::new(format!("Filter: {}", state.profile_filter.label()))
                            .font(theme::font_semibold(11.8))
                            .color(theme::TEXT_PRIMARY),
                    )
                    .width(138.0)
                    .show_ui(ui, |ui| {
                        for f in ProfileFilter::ALL {
                            ui.selectable_value(&mut chosen_filter, f, f.label());
                        }
                    });
                if chosen_filter != state.profile_filter {
                    actions.push(UiAction::SetProfileFilter(chosen_filter));
                }

                // Grid / List segmented toggle
                render_profile_view_toggle(ui, state.profile_view_mode, actions);

                // Prominent bright-blue Create Profile button
                let (cr, _) = ui.allocate_exact_size(vec2(142.0, 34.0), Sense::hover());
                if ui::draw_gradient_cta_with_id(
                    ui,
                    Id::new("profiles_create_btn"),
                    cr,
                    "Create Profile",
                    Some(UiIcon::Plus),
                    theme::INSTALL_TOP,
                    theme::INSTALL_BOTTOM,
                    theme::TEXT_INVERSE,
                    true,
                )
                .clicked()
                {
                    actions.push(UiAction::OpenCreateProfileModal);
                }
            });
        });
}

fn render_profile_view_toggle(ui: &mut Ui, mode: ViewMode, actions: &mut Vec<UiAction>) {
    let (rect, _) = ui.allocate_exact_size(vec2(62.0, 32.0), Sense::hover());
    let left_r = Rect::from_min_size(rect.min, vec2(31.0, 32.0));
    let right_r = Rect::from_min_size(pos2(rect.left() + 31.0, rect.top()), vec2(31.0, 32.0));

    let g_resp = ui.interact(left_r, Id::new("profiles_toggle_grid"), Sense::click());
    let l_resp = ui.interact(right_r, Id::new("profiles_toggle_list"), Sense::click());
    let p = ui.painter();
    let is_grid = mode == ViewMode::Grid;
    let lr = CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 };
    let rr = CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 };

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
        actions.push(UiAction::SetProfileViewMode(ViewMode::Grid));
    }
    if l_resp.on_hover_text("List view").clicked() {
        actions.push(UiAction::SetProfileViewMode(ViewMode::List));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_profiles_list_card(
    ui: &mut Ui,
    w: f32,
    page_slice: &[&ModProfile],
    total_visible: usize,
    page_start: usize,
    page_end: usize,
    current_page: u32,
    total_pages: u32,
    has_active_filter: bool,
    selected_id: Option<&str>,
    state: &mut UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let rad = CornerRadius::same(16);
    ui.allocate_ui_with_layout(
        vec2(w, 0.0),
        Layout::top_down(Align::LEFT),
        |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(rad)
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::card_shadow())
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        let inner_w = (w - 30.0).max(240.0);
                        ui.set_width(inner_w);

                        if page_slice.is_empty() {
                            if has_active_filter {
                                if ui::draw_empty_state(
                                    ui,
                                    UiIcon::Search,
                                    "No profiles match your search",
                                    "Try clearing your search or switching Filter back to All Profiles.",
                                    Some("Reset Filters"),
                                ) {
                                    actions.push(UiAction::SetProfileFilter(ProfileFilter::All));
                                    actions.push(UiAction::SetProfilePage(1));
                                    ui.ctx().data_mut(|d| {
                                        d.insert_temp(Id::new("profiles_clear_search_req"), true);
                                    });
                                }
                            } else if ui::draw_empty_state(
                                ui,
                                UiIcon::Users,
                                "No profiles yet",
                                "Create a profile to save different SM64CoopDX mod sets without deleting any files.",
                                Some("Create Profile"),
                            ) {
                                actions.push(UiAction::OpenCreateProfileModal);
                            }
                        } else if state.profile_view_mode == ViewMode::List {
                            render_profiles_list_table(ui, inner_w, page_slice, selected_id, state, actions);
                        } else {
                            render_profiles_grid(ui, inner_w, page_slice, selected_id, state, actions);
                        }

                        ui.add_space(10.0);
                        let (sep, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
                        ui.painter().line_segment(
                            [sep.left_center(), sep.right_center()],
                            Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER),
                        );
                        ui.add_space(8.0);

                        // Footer: range count + Import JSON + pagination
                        ui.horizontal(|ui| {
                            let range_str = if total_visible == 0 {
                                "0 profiles".to_string()
                            } else {
                                format!("{}–{} of {} profiles", page_start + 1, page_end, total_visible)
                            };
                            ui.label(
                                egui::RichText::new(range_str)
                                    .font(theme::font_semibold(11.6))
                                    .color(theme::TEXT_MUTED),
                            );
                            ui.add_space(8.0);
                            if neutral_icon_button(ui, UiIcon::Upload, "Import JSON", true) {
                                actions.push(UiAction::ImportProfile);
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                                let next_en = current_page < total_pages;
                                if prof_page_btn(ui, ">", false, next_en, 28.0) {
                                    actions.push(UiAction::SetProfilePage(current_page + 1));
                                }
                                for n in (1..=total_pages).rev() {
                                    if total_pages > 7 && n != 1 && n != total_pages && n.abs_diff(current_page) > 1 {
                                        continue;
                                    }
                                    let is_cur = n == current_page;
                                    if prof_page_btn(ui, &n.to_string(), is_cur, !is_cur, 28.0) {
                                        actions.push(UiAction::SetProfilePage(n));
                                    }
                                }
                                let prev_en = current_page > 1;
                                if prof_page_btn(ui, "<", false, prev_en, 28.0) {
                                    actions.push(UiAction::SetProfilePage(current_page - 1));
                                }
                            });
                        });
                    });
                });
        },
    );

    if ui.ctx().data(|d| d.get_temp::<bool>(Id::new("profiles_clear_search_req")).unwrap_or(false)) {
        ui.ctx().data_mut(|d| d.remove::<bool>(Id::new("profiles_clear_search_req")));
        state.profile_search.clear();
    }
}

fn render_profiles_list_table(
    ui: &mut Ui,
    w: f32,
    rows: &[&ModProfile],
    selected_id: Option<&str>,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    // Responsive column widths leaving room for Launch + Edit + Copy + Delete (~190px)
    let actions_w = 186.0_f32;
    let status_w = 68.0_f32;
    let played_w = if w >= 660.0 { 96.0 } else { 78.0 };
    let mods_w = if w >= 660.0 { 90.0 } else { 68.0 };
    let name_col_w = (w - actions_w - status_w - played_w - mods_w - 20.0).max(160.0);

    ui.vertical(|ui| {
        ui.set_width(w);

        // Sortable Column Headers
        let (hdr_r, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
        let mut x = hdr_r.left();

        let mut col_hdr = |ui: &mut Ui, x_pos: f32, cw: f32, label: &str, sort_key: Option<ProfileSort>| {
            let r = Rect::from_min_size(pos2(x_pos, hdr_r.top()), vec2(cw, hdr_r.height()));
            if let Some(sk) = sort_key {
                let is_cur = state.profile_sort == sk;
                let resp = ui.interact(r, Id::new(("prof_col_hdr", label)), Sense::click());
                let fg = if is_cur || resp.hovered() {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_MUTED
                };
                let g = ui.painter().layout_no_wrap(label.to_string(), theme::font_bold(11.4), fg);
                let text_x = r.left() + 6.0;
                let text_w = g.size().x;
                ui.painter().galley(pos2(text_x, r.center().y - g.size().y * 0.5), g, fg);

                // Crisp vector sort triangle (avoids missing Unicode glyph box in Nunito)
                if is_cur {
                    let cx = text_x + text_w + 8.0;
                    let cy = r.center().y;
                    let pts = if state.profile_sort_asc {
                        vec![pos2(cx, cy - 2.5), pos2(cx + 3.5, cy + 2.5), pos2(cx - 3.5, cy + 2.5)]
                    } else {
                        vec![pos2(cx - 3.5, cy - 2.0), pos2(cx + 3.5, cy - 2.0), pos2(cx, cy + 2.5)]
                    };
                    ui.painter().add(egui::Shape::convex_polygon(pts, theme::NAV_ACTIVE_TOP, Stroke::NONE));
                }

                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    if is_cur {
                        actions.push(UiAction::ToggleProfileSortAsc);
                    } else {
                        actions.push(UiAction::SetProfileSort(sk));
                    }
                }
            } else {
                let g = ui.painter().layout_no_wrap(label.to_string(), theme::font_bold(11.4), theme::TEXT_MUTED);
                ui.painter().galley(pos2(r.left() + 6.0, r.center().y - g.size().y * 0.5), g, theme::TEXT_MUTED);
            }
        };

        col_hdr(ui, x, name_col_w, "Profile", Some(ProfileSort::Name));
        x += name_col_w + 4.0;
        col_hdr(ui, x, mods_w, "Enabled Mods", Some(ProfileSort::EnabledCount));
        x += mods_w + 4.0;
        col_hdr(ui, x, played_w, "Last Played", Some(ProfileSort::LastPlayed));
        x += played_w + 4.0;
        col_hdr(ui, x, status_w, "Status", None);

        ui.add_space(4.0);
        let game_running = state.game_status.is_running;
        let can_launch = state.game_status.is_valid && !game_running;
        let can_delete = state.profiles.len() > 1;

        for prof in rows {
            let is_selected = selected_id == Some(prof.id.as_str());
            let is_active = state.settings.active_profile_id.as_deref() == Some(prof.id.as_str());
            let total_enabled = prof.enabled_tokens.len() + prof.enabled_dynos.len();

            let (row_r, _) = ui.allocate_exact_size(vec2(w, 68.0), Sense::hover());
            let sel_r = Rect::from_min_max(row_r.min, pos2(row_r.right() - actions_w - 4.0, row_r.bottom()));
            let sel_resp = ui.interact(sel_r, Id::new(("prof_row_sel", &prof.id)), Sense::click());
            let p = ui.painter();
            let r_rad = CornerRadius::same(12);

            if is_selected {
                p.rect_filled(row_r, r_rad, Color32::from_rgb(0xEF, 0xF6, 0xFF));
                theme::stroke_inside(p, row_r, r_rad, Stroke::new(1.5_f32, theme::NAV_ACTIVE_TOP));
            } else if sel_resp.hovered() {
                p.rect_filled(row_r, r_rad, Color32::from_rgb(0xF8, 0xF5, 0xF0));
                theme::stroke_inside(p, row_r, r_rad, Stroke::new(1.0_f32, theme::CARD_BORDER_HOVER));
            } else {
                p.line_segment(
                    [pos2(row_r.left() + 8.0, row_r.bottom()), pos2(row_r.right() - 8.0, row_r.bottom())],
                    Stroke::new(1.0_f32, Color32::from_rgb(0xF1, 0xEB, 0xE3)),
                );
            }

            // Cover art thumbnail (`88x50`, 16:9)
            let thumb_r = Rect::from_min_size(pos2(row_r.left() + 9.0, row_r.center().y - 25.0), vec2(88.0, 50.0));
            draw_profile_cover(p, thumb_r, prof.image_path.as_deref(), state, CornerRadius::same(8));
            theme::stroke_inside(p, thumb_r, CornerRadius::same(8), Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0x1E, 0x29, 0x3B, 28)));

            // Profile name + 2-line muted description
            let tx = thumb_r.right() + 12.0;
            let tw = (row_r.left() + name_col_w - tx - 6.0).max(60.0);
            let mut n_job = LayoutJob::single_section(
                prof.name.clone(),
                TextFormat::simple(theme::font_bold(13.5), theme::TEXT_PRIMARY),
            );
            n_job.wrap.max_width = tw;
            n_job.wrap.max_rows = 1;
            n_job.wrap.overflow_character = Some('…');
            let ng = p.layout_job(n_job);
            p.galley(pos2(tx, row_r.top() + 11.0), ng, theme::TEXT_PRIMARY);

            let desc_txt = if prof.description.trim().is_empty() {
                "No description yet."
            } else {
                prof.description.trim()
            };
            let mut d_job = LayoutJob::single_section(
                desc_txt.to_string(),
                TextFormat::simple(theme::font_regular(11.0), theme::TEXT_SECONDARY),
            );
            d_job.wrap.max_width = tw;
            d_job.wrap.max_rows = 2;
            d_job.wrap.overflow_character = Some('…');
            let dg = p.layout_job(d_job);
            p.galley(pos2(tx, row_r.top() + 30.0), dg, theme::TEXT_SECONDARY);

            // Enabled count cell
            let mx = row_r.left() + name_col_w + 12.0;
            theme::draw_icon(p, pos2(mx + 6.0, row_r.center().y), 13.0, UiIcon::Layers, theme::TEXT_MUTED);
            let mg = p.layout_no_wrap(total_enabled.to_string(), theme::font_bold(12.2), theme::TEXT_PRIMARY);
            p.galley(pos2(mx + 18.0, row_r.center().y - mg.size().y * 0.5), mg, theme::TEXT_PRIMARY);

            // Last Played cell
            let lx = row_r.left() + name_col_w + mods_w + 12.0;
            theme::draw_icon(p, pos2(lx + 6.0, row_r.center().y), 12.5, UiIcon::Clock, theme::TEXT_MUTED);
            let lp = format_last_played(prof.last_played_at);
            let lpg = p.layout_no_wrap(lp, theme::font_semibold(11.4), theme::TEXT_SECONDARY);
            p.galley(pos2(lx + 18.0, row_r.center().y - lpg.size().y * 0.5), lpg, theme::TEXT_SECONDARY);

            // Status pill cell
            let sx = row_r.left() + name_col_w + mods_w + played_w + 14.0;
            if is_active {
                ui::paint_pill_chip(p, pos2(sx, row_r.center().y - 10.5), "Active", theme::SUCCESS_BG, theme::SUCCESS_TEXT, None, 21.0, 10.5, None);
            } else {
                ui::paint_pill_chip(p, pos2(sx, row_r.center().y - 10.5), "Inactive", theme::NEUTRAL_BTN_BG, theme::TEXT_MUTED, None, 21.0, 10.5, None);
            }

            if sel_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if sel_resp.clicked() {
                actions.push(UiAction::SetSelectedProfile(Some(prof.id.clone())));
            }

            // Right inline actions: Launch pill + Edit + Duplicate + Delete
            let mut bx = row_r.right() - 8.0;
            let by = row_r.center().y - 14.0;

            let del_r = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
            if profile_icon_btn(ui, Id::new(("prof_del", &prof.id)), del_r, UiIcon::Trash, true, can_delete, if can_delete { "Delete profile" } else { "Cannot delete the last profile" }) {
                actions.push(UiAction::DeleteProfile(prof.id.clone()));
            }
            bx -= 34.0;

            let dup_r = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
            if profile_icon_btn(ui, Id::new(("prof_dup", &prof.id)), dup_r, UiIcon::Copy, false, true, "Duplicate profile") {
                actions.push(UiAction::DuplicateProfile(prof.id.clone()));
            }
            bx -= 34.0;

            let edit_r = Rect::from_min_size(pos2(bx - 28.0, by), vec2(28.0, 28.0));
            if profile_icon_btn(ui, Id::new(("prof_edit", &prof.id)), edit_r, UiIcon::Edit, false, true, "Edit profile") {
                actions.push(UiAction::OpenEditProfileModal(prof.id.clone()));
            }
            bx -= 36.0;

            let launch_r = Rect::from_min_size(pos2(bx - 76.0, by), vec2(76.0, 28.0));
            if ui::draw_gradient_cta_with_id(
                ui,
                Id::new(("prof_row_launch", &prof.id)),
                launch_r,
                "Launch",
                Some(UiIcon::Play),
                theme::INSTALL_TOP,
                theme::INSTALL_BOTTOM,
                theme::TEXT_INVERSE,
                can_launch,
            )
            .on_hover_text(if game_running {
                "SM64CoopDX is already running"
            } else if !state.game_status.is_valid {
                "Configure a valid SM64CoopDX folder in Settings"
            } else {
                "Launch SM64CoopDX with this profile"
            })
            .clicked()
                && can_launch
            {
                actions.push(UiAction::LaunchProfile(prof.id.clone()));
            }

            ui.add_space(4.0);
        }
    });
}

fn render_profiles_grid(
    ui: &mut Ui,
    w: f32,
    rows: &[&ModProfile],
    selected_id: Option<&str>,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let cols = if w >= 740.0 { 3 } else { 2 };
    let gap = 12.0;
    let card_w = ((w - gap * ((cols - 1) as f32)) / (cols as f32)).floor();
    let game_running = state.game_status.is_running;
    let can_launch = state.game_status.is_valid && !game_running;
    let can_delete = state.profiles.len() > 1;

    ui.vertical(|ui| {
        ui.set_width(w);
        for chunk in rows.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            for prof in chunk {
                let is_selected = selected_id == Some(prof.id.as_str());
                let is_active = state.settings.active_profile_id.as_deref() == Some(prof.id.as_str());
                let total_enabled = prof.enabled_tokens.len() + prof.enabled_dynos.len();
                let rad = CornerRadius::same(13);
                let thumb_h = (card_w * 9.0 / 16.0).round().clamp(84.0, 128.0);
                let card_h = thumb_h + 126.0;

                let (card_r, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
                let body_r = Rect::from_min_max(card_r.min, pos2(card_r.right(), card_r.bottom() - 40.0));
                let sel_resp = ui.interact(body_r, Id::new(("prof_grid_sel", &prof.id)), Sense::click());
                let p = ui.painter();

                p.rect_filled(
                    card_r,
                    rad,
                    if is_selected { Color32::from_rgb(0xEF, 0xF6, 0xFF) } else { theme::CARD_BG },
                );
                let tr = Rect::from_min_size(card_r.min, vec2(card_w, thumb_h));
                draw_profile_cover(p, tr, prof.image_path.as_deref(), state, CornerRadius { nw: 13, ne: 13, sw: 0, se: 0 });

                if is_active {
                    ui::paint_pill_chip(p, pos2(tr.right() - 56.0, tr.top() + 8.0), "Active", theme::SUCCESS_BG, theme::SUCCESS_TEXT, None, 20.0, 10.0, None);
                }

                let inner_x = card_r.left() + 10.0;
                let inner_w = card_w - 20.0;
                let mut nj = LayoutJob::single_section(prof.name.clone(), TextFormat::simple(theme::font_bold(13.2), theme::TEXT_PRIMARY));
                nj.wrap.max_width = inner_w;
                nj.wrap.max_rows = 1;
                nj.wrap.overflow_character = Some('…');
                let ng = p.layout_job(nj);
                p.galley(pos2(inner_x, tr.bottom() + 8.0), ng, theme::TEXT_PRIMARY);

                let dtxt = if prof.description.trim().is_empty() { "No description yet." } else { prof.description.trim() };
                let mut dj = LayoutJob::single_section(dtxt.to_string(), TextFormat::simple(theme::font_regular(11.0), theme::TEXT_SECONDARY));
                dj.wrap.max_width = inner_w;
                dj.wrap.max_rows = 2;
                dj.wrap.overflow_character = Some('…');
                let dg = p.layout_job(dj);
                p.galley(pos2(inner_x, tr.bottom() + 27.0), dg, theme::TEXT_SECONDARY);

                let meta_y = tr.bottom() + 65.0;
                theme::draw_icon(p, pos2(inner_x + 5.0, meta_y), 11.5, UiIcon::Layers, theme::TEXT_MUTED);
                let mg = p.layout_no_wrap(format!("{total_enabled} mods"), theme::font_semibold(10.8), theme::TEXT_SECONDARY);
                p.galley(pos2(inner_x + 15.0, meta_y - mg.size().y * 0.5), mg, theme::TEXT_SECONDARY);
                let lp = format_last_played(prof.last_played_at);
                let lpg = p.layout_no_wrap(lp, theme::font_regular(10.5), theme::TEXT_MUTED);
                p.galley(pos2(card_r.right() - 10.0 - lpg.size().x, meta_y - lpg.size().y * 0.5), lpg, theme::TEXT_MUTED);

                theme::stroke_inside(
                    p,
                    card_r,
                    rad,
                    Stroke::new(
                        if is_selected { 1.5_f32 } else { 1.0_f32 },
                        if is_selected {
                            theme::NAV_ACTIVE_TOP
                        } else if sel_resp.hovered() {
                            theme::CARD_BORDER_HOVER
                        } else {
                            theme::CARD_BORDER
                        },
                    ),
                );

                if sel_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if sel_resp.clicked() {
                    actions.push(UiAction::SetSelectedProfile(Some(prof.id.clone())));
                }

                // Bottom action row
                let by = card_r.bottom() - 36.0;
                let mut bx = card_r.right() - 8.0;
                let del_r = Rect::from_min_size(pos2(bx - 26.0, by), vec2(26.0, 26.0));
                if profile_icon_btn(ui, Id::new(("pg_del", &prof.id)), del_r, UiIcon::Trash, true, can_delete, if can_delete { "Delete" } else { "Cannot delete the last profile" }) {
                    actions.push(UiAction::DeleteProfile(prof.id.clone()));
                }
                bx -= 31.0;
                let dup_r = Rect::from_min_size(pos2(bx - 26.0, by), vec2(26.0, 26.0));
                if profile_icon_btn(ui, Id::new(("pg_dup", &prof.id)), dup_r, UiIcon::Copy, false, true, "Duplicate") {
                    actions.push(UiAction::DuplicateProfile(prof.id.clone()));
                }
                bx -= 31.0;
                let ed_r = Rect::from_min_size(pos2(bx - 26.0, by), vec2(26.0, 26.0));
                if profile_icon_btn(ui, Id::new(("pg_edit", &prof.id)), ed_r, UiIcon::Edit, false, true, "Edit") {
                    actions.push(UiAction::OpenEditProfileModal(prof.id.clone()));
                }
                bx -= 32.0;
                let l_w = (bx - (card_r.left() + 8.0)).max(56.0);
                let l_r = Rect::from_min_size(pos2(card_r.left() + 8.0, by), vec2(l_w, 26.0));
                if ui::draw_gradient_cta_with_id(
                    ui,
                    Id::new(("pg_launch", &prof.id)),
                    l_r,
                    "Launch",
                    Some(UiIcon::Play),
                    theme::INSTALL_TOP,
                    theme::INSTALL_BOTTOM,
                    theme::TEXT_INVERSE,
                    can_launch,
                )
                .on_hover_text(if game_running {
                    "SM64CoopDX is already running"
                } else if !state.game_status.is_valid {
                    "Configure a valid SM64CoopDX folder in Settings"
                } else {
                    "Launch SM64CoopDX with this profile"
                })
                .clicked()
                    && can_launch
                {
                    actions.push(UiAction::LaunchProfile(prof.id.clone()));
                }
            }
        });
        ui.add_space(gap);
    }
    });
}

fn render_profile_inspector_card(
    ui: &mut Ui,
    w: f32,
    selected: Option<&ModProfile>,
    state: &UiState<'_>,
    actions: &mut Vec<UiAction>,
) {
    let rad = CornerRadius::same(16);
    ui.allocate_ui_with_layout(
        vec2(w, 0.0),
        Layout::top_down(Align::LEFT),
        |ui| {
            egui::Frame::NONE
                .fill(theme::CARD_BG)
                .corner_radius(rad)
                .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
                .shadow(theme::card_shadow())
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        let inner_w = (w - 30.0).max(200.0);
                        ui.set_width(inner_w);

            let Some(prof) = selected else {
                ui::draw_empty_state(
                    ui,
                    UiIcon::Users,
                    "No profile selected",
                    "Select or create a profile to inspect its details and launch directly.",
                    None,
                );
                return;
            };

            let is_active = state.settings.active_profile_id.as_deref() == Some(prof.id.as_str());
            let game_running = state.game_status.is_running;
            let can_launch = state.game_status.is_valid;
            let can_delete = state.profiles.len() > 1;
            let total_enabled = prof.enabled_tokens.len() + prof.enabled_dynos.len();

            // 16:9 Cover preview with floating top-right circular pencil button
            let cover_h = (inner_w * 9.0 / 16.0).round().clamp(132.0, 172.0);
            let (cover_r, _) = ui.allocate_exact_size(vec2(inner_w, cover_h), Sense::hover());
            let cover_rad = CornerRadius::same(12);
            draw_profile_cover(ui.painter(), cover_r, prof.image_path.as_deref(), state, cover_rad);
            theme::stroke_inside(
                ui.painter(),
                cover_r,
                cover_rad,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0x1E, 0x29, 0x3B, 30)),
            );

            let pencil_r = Rect::from_center_size(pos2(cover_r.right() - 20.0, cover_r.top() + 20.0), vec2(28.0, 28.0));
            let pen_resp = ui.interact(pencil_r, Id::new(("insp_pick_img", &prof.id)), Sense::click());
            ui.painter().circle_filled(
                pencil_r.center(),
                14.0,
                if pen_resp.hovered() {
                    Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 220)
                } else {
                    Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 160)
                },
            );
            theme::draw_icon(ui.painter(), pencil_r.center(), 12.5, UiIcon::Edit, Color32::WHITE);
            if pen_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if pen_resp.on_hover_text("Change cover picture").clicked() {
                actions.push(UiAction::PickProfileImage {
                    profile_id: Some(prof.id.clone()),
                });
            }

            ui.add_space(12.0);

            // Title row + Active pill (or clickable Set Active)
            ui.horizontal(|ui| {
                let title_max = inner_w - 86.0;
                let mut tj = LayoutJob::single_section(
                    prof.name.clone(),
                    TextFormat::simple(theme::font_extrabold(20.0), theme::TEXT_PRIMARY),
                );
                tj.wrap.max_width = title_max.max(80.0);
                tj.wrap.max_rows = 1;
                tj.wrap.overflow_character = Some('…');
                let tg = ui.painter().layout_job(tj);
                let (tr, _) = ui.allocate_exact_size(vec2(tg.size().x.min(title_max.max(80.0)), tg.size().y), Sense::hover());
                ui.painter().galley(tr.min, tg, theme::TEXT_PRIMARY);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if is_active {
                        ui::draw_pill_chip(ui, "Active", theme::SUCCESS_BG, theme::SUCCESS_TEXT, Some(UiIcon::Check));
                    } else {
                        let (sr, sresp) = ui.allocate_exact_size(vec2(72.0, 22.0), Sense::click());
                        ui.painter().rect_filled(
                            sr,
                            CornerRadius::same(11),
                            if sresp.hovered() { theme::INFO_BG } else { theme::NEUTRAL_BTN_BG },
                        );
                        let fg = if sresp.hovered() { theme::INFO_TEXT } else { theme::TEXT_SECONDARY };
                        let sg = ui.painter().layout_no_wrap("Set Active".to_string(), theme::font_semibold(10.4), fg);
                        ui.painter().galley(pos2(sr.center().x - sg.size().x * 0.5, sr.center().y - sg.size().y * 0.5), sg, fg);
                        if sresp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if sresp.clicked() {
                            actions.push(UiAction::SetActiveProfile(Some(prof.id.clone())));
                        }
                    }
                });
            });

            ui.add_space(4.0);
            if prof.description.trim().is_empty() {
                ui.label(
                    egui::RichText::new("No description yet.")
                        .italics()
                        .font(theme::font_regular(12.0))
                        .color(theme::TEXT_MUTED),
                );
            } else {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(prof.description.trim())
                            .font(theme::font_regular(12.0))
                            .color(theme::TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }

            ui.add_space(12.0);
            let (sep1, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
            ui.painter().line_segment([sep1.left_center(), sep1.right_center()], Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER));
            ui.add_space(10.0);

            // Clean metadata rows
            inspector_meta_row(ui, UiIcon::Layers, "Enabled Mods", &total_enabled.to_string(), true);
            inspector_meta_row(ui, UiIcon::Clock, "Last Played", &format_last_played_detailed(prof.last_played_at), false);
            inspector_meta_row(ui, UiIcon::Info, "Created", &format_date_short(prof.created_at), false);
            inspector_meta_row(ui, UiIcon::Refresh, "Last Updated", &format_date_short(prof.updated_at), false);

            // Missing tokens warning if any
            let installed_tokens: HashSet<String> = state
                .installed_mods
                .iter()
                .map(|m| m.enable_token.to_ascii_lowercase())
                .collect();
            let missing_count = prof
                .enabled_tokens
                .iter()
                .chain(prof.enabled_dynos.iter())
                .filter(|t| !installed_tokens.contains(&t.to_ascii_lowercase()))
                .count();
            if missing_count > 0 {
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(theme::WARNING_BG)
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!("{missing_count} token(s) not installed locally."))
                                .font(theme::font_semibold(11.0))
                                .color(theme::WARNING_TEXT),
                        );
                    });
            }

            ui.add_space(12.0);

            // Prominent full-width blue Launch with Profile button
            let (launch_r, _) = ui.allocate_exact_size(vec2(inner_w, 40.0), Sense::hover());
            if ui::draw_gradient_cta_with_id(
                ui,
                Id::new(("insp_launch_btn", &prof.id)),
                launch_r,
                "Launch with Profile",
                Some(UiIcon::Play),
                theme::INSTALL_TOP,
                theme::INSTALL_BOTTOM,
                theme::TEXT_INVERSE,
                can_launch && !game_running,
            )
            .on_hover_text(if game_running {
                "SM64CoopDX is already running"
            } else if !can_launch {
                "Configure a valid SM64CoopDX folder in Settings"
            } else {
                "Launch directly with --disable-mods --enable-mod ... without overwriting sm64config.txt"
            })
            .clicked()
                && can_launch
                && !game_running
            {
                actions.push(UiAction::LaunchProfile(prof.id.clone()));
            }

            ui.add_space(8.0);

            // Compact 3-button row: Edit | Duplicate | Delete
            let btn_gap = 6.0;
            let third_w = ((inner_w - btn_gap * 2.0) / 3.0).floor();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(btn_gap, 0.0);
                if neutral_icon_button_exact(ui, third_w, UiIcon::Edit, "Edit", true) {
                    actions.push(UiAction::OpenEditProfileModal(prof.id.clone()));
                }
                if neutral_icon_button_exact(ui, third_w, UiIcon::Copy, "Duplicate", true) {
                    actions.push(UiAction::DuplicateProfile(prof.id.clone()));
                }
                let del_resp = ui.add_enabled(
                    can_delete,
                    egui::Button::new(
                        egui::RichText::new("Delete")
                            .font(theme::font_bold(11.6))
                            .color(if can_delete { theme::TEXT_INVERSE } else { theme::DISABLED_TEXT }),
                    )
                    .fill(if can_delete { theme::LAUNCH_BOTTOM } else { theme::DISABLED_BG })
                    .stroke(Stroke::NONE)
                    .min_size(vec2(third_w, 30.0))
                    .corner_radius(CornerRadius::same(8)),
                );
                if del_resp
                    .on_hover_text(if can_delete { "Delete profile" } else { "Cannot delete the last profile" })
                    .clicked()
                    && can_delete
                {
                    actions.push(UiAction::DeleteProfile(prof.id.clone()));
                }
            });

            ui.add_space(10.0);
            let (sep2, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
            ui.painter().line_segment([sep2.left_center(), sep2.right_center()], Stroke::new(1.0_f32, theme::SIDEBAR_DIVIDER));
            ui.add_space(8.0);

            // Secondary utility row: Apply to sm64config.txt + Export JSON
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let apply_w = (inner_w - 102.0).max(120.0);
                let apply_resp = ui.add_enabled(
                    !game_running,
                    egui::Button::new(
                        egui::RichText::new("Apply to config")
                            .font(theme::font_semibold(11.2))
                            .color(if game_running { theme::DISABLED_TEXT } else { theme::SUCCESS_TEXT }),
                    )
                    .fill(if game_running { theme::DISABLED_BG } else { theme::SUCCESS_BG })
                    .stroke(Stroke::NONE)
                    .min_size(vec2(apply_w, 28.0))
                    .corner_radius(CornerRadius::same(8)),
                );
                if apply_resp
                    .on_hover_text(if game_running {
                        "Close SM64CoopDX before writing sm64config.txt"
                    } else {
                        "Persist this profile's enabled mods into sm64config.txt"
                    })
                    .clicked()
                    && !game_running
                {
                    actions.push(UiAction::ApplyProfile(prof.id.clone()));
                }
                if neutral_icon_button_exact(ui, 94.0, UiIcon::Download, "Export", true) {
                    actions.push(UiAction::ExportProfile(prof.id.clone()));
                }
            });
                    });
                });
        },
    );
}

pub(crate) fn draw_profile_cover(
    painter: &egui::Painter,
    rect: Rect,
    image_path: Option<&str>,
    state: &UiState<'_>,
    radius: CornerRadius,
) {
    let custom_tex: Option<&TextureHandle> = image_path
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .and_then(|p| state.profile_images.get(p));
    let fallback_tex = state
        .textures
        .placeholder_thumb
        .as_ref()
        .or(state.textures.sidebar_castle.as_ref());

    if let Some(tex) = custom_tex.or(fallback_tex) {
        theme::draw_cover_image_painter(painter, rect, tex, radius, 1.0, 0.5, Color32::WHITE);
    } else {
        theme::paint_v_gradient(painter, rect, radius, theme::TOP_SKY_TOP, theme::TOP_SKY_BOTTOM);
        theme::draw_icon(
            painter,
            rect.center(),
            (rect.height() * 0.42).clamp(16.0, 32.0),
            UiIcon::Star,
            theme::STAR_GOLD,
        );
    }
}

fn inspector_meta_row(ui: &mut Ui, icon: UiIcon, label: &str, value: &str, pill: bool) {
    ui.horizontal(|ui| {
        let (ir, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
        theme::draw_icon(ui.painter(), ir.center(), 12.5, icon, theme::TEXT_MUTED);
        ui.label(
            egui::RichText::new(label)
                .font(theme::font_semibold(11.8))
                .color(theme::TEXT_SECONDARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if pill {
                ui::draw_pill_chip(ui, value, theme::INSTALLED_BADGE_BG, theme::INSTALLED_BADGE_TEXT, None);
            } else {
                ui.label(
                    egui::RichText::new(value)
                        .font(theme::font_bold(11.8))
                        .color(theme::TEXT_PRIMARY),
                );
            }
        });
    });
    ui.add_space(5.0);
}

fn profile_icon_btn(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: UiIcon,
    danger: bool,
    enabled: bool,
    tip: &str,
) -> bool {
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let (bg, fg) = if !enabled {
        (theme::DISABLED_BG, theme::DISABLED_TEXT)
    } else if danger {
        if resp.hovered() {
            (theme::LAUNCH_HOVER_BOTTOM, Color32::WHITE)
        } else {
            (theme::ERROR_BG, theme::ERROR_TEXT)
        }
    } else if resp.hovered() {
        (theme::ICON_BTN_HOVER, theme::TEXT_PRIMARY)
    } else {
        (theme::ICON_BTN_BG, theme::ICON_BTN_FG)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    theme::draw_icon(ui.painter(), rect.center(), 12.5, icon, fg);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(tip).clicked() && enabled
}

fn prof_page_btn(ui: &mut Ui, label: &str, active: bool, enabled: bool, size: f32) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(size, 26.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let rad = CornerRadius::same(7);
    if active {
        theme::paint_v_gradient(p, r, rad, theme::NAV_ACTIVE_TOP, theme::NAV_ACTIVE_BOTTOM);
        let g = p.layout_no_wrap(label.to_string(), theme::font_bold(11.4), theme::TEXT_INVERSE);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_INVERSE);
    } else {
        let bg = if !enabled {
            theme::DISABLED_BG
        } else if resp.hovered() {
            theme::NAV_HOVER_BG
        } else {
            theme::ICON_BTN_BG
        };
        let fg = if !enabled { theme::DISABLED_TEXT } else { theme::TEXT_PRIMARY };
        p.rect_filled(r, rad, bg);
        let g = p.layout_no_wrap(label.to_string(), theme::font_semibold(11.4), fg);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

fn neutral_icon_button_exact(ui: &mut Ui, w: f32, icon: UiIcon, label: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let rad = CornerRadius::same(8);
    let bg = if !enabled {
        theme::DISABLED_BG
    } else if resp.hovered() {
        theme::NEUTRAL_BTN_HOVER
    } else {
        theme::NEUTRAL_BTN_BG
    };
    let fg = if !enabled { theme::DISABLED_TEXT } else { theme::NEUTRAL_BTN_TEXT };
    p.rect_filled(r, rad, bg);
    theme::stroke_inside(p, r, rad, Stroke::new(1.0_f32, theme::NEUTRAL_BTN_BORDER));
    let g = p.layout_no_wrap(label.to_string(), theme::font_semibold(11.6), fg);
    let total = g.size().x + 17.0;
    let x0 = r.center().x - total * 0.5;
    theme::draw_icon(p, pos2(x0 + 5.5, r.center().y), 11.5, icon, fg);
    p.galley(pos2(x0 + 17.0, r.center().y - g.size().y * 0.5), g, fg);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

pub(crate) fn compute_token_conflicts(
    m: &InstalledMod,
    enabled_tokens: &[String],
    installed_mods: &[InstalledMod],
) -> Vec<String> {
    if m.incompatible.is_empty() {
        return Vec::new();
    }
    let enabled_set: HashSet<String> = enabled_tokens
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .collect();
    let mut hits = Vec::new();
    for raw in &m.incompatible {
        let tok = raw.trim().to_ascii_lowercase();
        let tok_stem = tok.strip_suffix(".lua").unwrap_or(&tok);
        if tok.is_empty() {
            continue;
        }
        for other in installed_mods {
            if other.local_key == m.local_key {
                continue;
            }
            let ot = other.enable_token.trim().to_ascii_lowercase();
            if !enabled_set.contains(&ot) {
                continue;
            }
            let ot_stem = ot.strip_suffix(".lua").unwrap_or(&ot);
            let oname = strip_sm64_color_codes(&other.display_name).trim().to_ascii_lowercase();
            let oraw = other
                .raw_lua_name
                .as_deref()
                .map(|r| strip_sm64_color_codes(r).trim().to_ascii_lowercase());
            if ot == tok || ot_stem == tok_stem || oname == tok || oraw.as_deref() == Some(tok.as_str()) {
                hits.push(raw.trim().to_string());
                break;
            }
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

// ---------------------------------------------------------------------------
// 4. Settings View
// ---------------------------------------------------------------------------

pub fn render_settings_view(ui: &mut Ui, state: &mut UiState<'_>, actions: &mut Vec<UiAction>) {
    let pad_x = 18.0;
    let gs = state.game_status;

    // Keep text input synced cleanly with settings_draft.game_dir when Browse updates it externally
    let last_dir_id = Id::new("settings_last_synced_dir");
    let buf_id = Id::new("settings_game_dir_buf");
    let draft_dir_str = state.settings_draft.game_dir.display().to_string();
    let prev_synced = ui
        .ctx()
        .data(|d| d.get_temp::<String>(last_dir_id))
        .unwrap_or_default();
    let mut dir_buf = if prev_synced != draft_dir_str {
        ui.ctx().data_mut(|d| d.insert_temp(last_dir_id, draft_dir_str.clone()));
        draft_dir_str.clone()
    } else {
        ui.ctx()
            .data(|d| d.get_temp::<String>(buf_id))
            .unwrap_or_else(|| draft_dir_str.clone())
    };

    egui::ScrollArea::vertical()
        .id_salt("settings_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let content_w = (ui.available_width() - pad_x * 2.0).clamp(320.0, 920.0);
            ui.add_space(14.0);

            ui.horizontal(|ui| {
                ui.add_space(pad_x);
                ui.vertical(|ui| {
                    ui.set_width(content_w);

                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                        theme::draw_icon(ui.painter(), ir.center(), 19.0, UiIcon::Gear, theme::INSTALL_TOP);
                        ui.label(
                            egui::RichText::new("Settings")
                                .font(theme::font_extrabold(20.0))
                                .color(theme::TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(12.0);

                    // 1. Game Installation
                    settings_card(ui, content_w, "Game Installation", UiIcon::Folder, |ui| {
                        ui.label(
                            egui::RichText::new("SM64CoopDX Folder")
                                .font(theme::font_semibold(12.2))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.horizontal(|ui| {
                            let input_w = (content_w - 240.0).max(160.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut dir_buf)
                                    .desired_width(input_w)
                                    .font(theme::font_mono(11.6)),
                            );
                            if neutral_icon_button(ui, UiIcon::Check, "Save Path", !dir_buf.trim().is_empty()) {
                                let new_path = std::path::PathBuf::from(dir_buf.trim());
                                state.settings_draft.game_dir = new_path;
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "Browse…", true) {
                                actions.push(UiAction::PickGameDir);
                            }
                        });

                        ui.add_space(8.0);

                        // Live Validation Card
                        let (v_bg, v_border, v_fg, v_icon) = if gs.is_valid {
                            (theme::SUCCESS_BG, theme::INSTALLED_TOP, theme::SUCCESS_TEXT, UiIcon::Check)
                        } else {
                            (theme::ERROR_BG, theme::ERROR_TEXT, theme::ERROR_TEXT, UiIcon::Warning)
                        };
                        egui::Frame::NONE
                            .fill(v_bg)
                            .corner_radius(CornerRadius::same(10))
                            .stroke(Stroke::new(1.0_f32, theme::with_alpha(v_border, 90)))
                            .inner_margin(egui::Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                    theme::draw_icon(ui.painter(), ir.center(), 14.0, v_icon, v_fg);
                                    let msg = if gs.is_valid {
                                        match gs.detected_version.as_deref() {
                                            Some(v) if gs.is_latest_version == Some(true) => format!("Valid • {v} (Latest)"),
                                            Some(v) => format!("Valid • {v}"),
                                            None => "Valid SM64CoopDX installation".to_string(),
                                        }
                                    } else {
                                        gs.validation_error
                                            .clone()
                                            .unwrap_or_else(|| "sm64coopdx.exe not found in selected folder.".to_string())
                                    };
                                    ui.label(egui::RichText::new(msg).font(theme::font_bold(12.2)).color(v_fg));

                                    ui::draw_pill_chip(
                                        ui,
                                        if gs.has_baserom { "baserom.us.z64: Found" } else { "baserom.us.z64: Missing" },
                                        if gs.has_baserom { Color32::WHITE } else { theme::WARNING_BG },
                                        if gs.has_baserom { theme::SUCCESS_TEXT } else { theme::WARNING_TEXT },
                                        None,
                                    );

                                    if let Some(up) = gs.latest_upstream_version.as_deref() {
                                        ui::draw_pill_chip(
                                            ui,
                                            &format!("Upstream: {up}"),
                                            theme::INFO_BG,
                                            theme::INFO_TEXT,
                                            None,
                                        );
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if neutral_icon_button(ui, UiIcon::Refresh, "Check Game Update", true) {
                                        actions.push(UiAction::CheckGameUpdate);
                                    }
                                    if neutral_icon_button(ui, UiIcon::Search, "Rescan", true) {
                                        actions.push(UiAction::RescanGame);
                                    }
                                });
                            });

                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("Install Target")
                                .font(theme::font_semibold(12.2))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let prev = state.settings_draft.install_target;
                            ui.radio_value(
                                &mut state.settings_draft.install_target,
                                InstallTargetPref::UserAppData,
                                "User AppData (recommended — %APPDATA%\\sm64coopdx\\mods)",
                            );
                            ui.radio_value(
                                &mut state.settings_draft.install_target,
                                InstallTargetPref::GameDir,
                                "Game Directory (<game>\\mods)",
                            );
                            if state.settings_draft.install_target != prev {
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                        });

                        ui.add_space(4.0);
                        path_row(ui, "Game Mods:", &gs.game_mods_dir.display().to_string());
                        if let Some(p) = &gs.user_mods_dir {
                            path_row(ui, "AppData Mods:", &p.display().to_string());
                        }
                        if let Some(p) = &gs.config_path {
                            path_row(ui, "Config File:", &p.display().to_string());
                        }
                    });

                    ui.add_space(12.0);

                    // 2. Startup & Updates
                    settings_card(ui, content_w, "Startup & Updates", UiIcon::Refresh, |ui| {
                        ui.horizontal(|ui| {
                            let resp = draw_toggle_switch(ui, state.settings_draft.auto_check_updates, true);
                            ui.label(
                                egui::RichText::new("Check for mod updates on startup")
                                    .font(theme::font_semibold(12.2))
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if resp.clicked() {
                                state.settings_draft.auto_check_updates = !state.settings_draft.auto_check_updates;
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            let resp = draw_toggle_switch(ui, state.settings_draft.auto_check_game_version, true);
                            ui.label(
                                egui::RichText::new(
                                    "Check upstream SM64CoopDX version on startup (notify only — never auto-runs coopdx_updater.exe)",
                                )
                                .font(theme::font_semibold(12.2))
                                .color(theme::TEXT_PRIMARY),
                            );
                            if resp.clicked() {
                                state.settings_draft.auto_check_game_version = !state.settings_draft.auto_check_game_version;
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                        });
                    });

                    ui.add_space(12.0);

                    // 3. Downloads & Cache
                    settings_card(ui, content_w, "Downloads & Cache", UiIcon::Download, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Simultaneous downloads:")
                                    .font(theme::font_semibold(12.2))
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let cur = state.settings_draft.download_concurrency.clamp(1, 4);
                            if neutral_icon_button(ui, UiIcon::Minimize, "", cur > 1) {
                                state.settings_draft.download_concurrency = cur - 1;
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                            ui.label(
                                egui::RichText::new(cur.to_string())
                                    .font(theme::font_bold(13.0))
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if neutral_icon_button(ui, UiIcon::Plus, "", cur < 4) {
                                state.settings_draft.download_concurrency = cur + 1;
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Thumbnail & temp cache: {}",
                                    format_bytes(state.cache_size_bytes)
                                ))
                                .font(theme::font_semibold(12.2))
                                .color(theme::TEXT_SECONDARY),
                            );
                            if neutral_icon_button(ui, UiIcon::Trash, "Clear Cache", state.cache_size_bytes > 0) {
                                actions.push(UiAction::ClearCache);
                            }
                        });
                    });

                    ui.add_space(12.0);

                    // 4. Quick Folders
                    settings_card(ui, content_w, "Quick Folders", UiIcon::Folder, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                            if neutral_icon_button(ui, UiIcon::Folder, "Game Dir", true) {
                                actions.push(UiAction::OpenFolder(gs.install_dir.clone()));
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "Game Mods", true) {
                                actions.push(UiAction::OpenFolder(gs.game_mods_dir.clone()));
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "AppData Mods", gs.user_mods_dir.is_some()) {
                                if let Some(p) = &gs.user_mods_dir {
                                    actions.push(UiAction::OpenFolder(p.clone()));
                                }
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "Config / Save Dir", gs.user_save_dir.is_some()) {
                                if let Some(p) = &gs.user_save_dir {
                                    actions.push(UiAction::OpenFolder(p.clone()));
                                }
                            }
                            if neutral_icon_button(ui, UiIcon::Folder, "Manager Data Dir", true) {
                                actions.push(UiAction::OpenFolder(crate::storage::data_dir()));
                            }
                        });
                    });

                    ui.add_space(12.0);

                    // 5. Appearance & Window
                    settings_card(ui, content_w, "Appearance & Window", UiIcon::Sliders, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("UI Scale:")
                                    .font(theme::font_semibold(12.2))
                                    .color(theme::TEXT_SECONDARY),
                            );
                            for (pct, val) in [("90%", 0.90_f32), ("100%", 1.0_f32), ("110%", 1.10_f32), ("125%", 1.25_f32)] {
                                let active = (state.settings_draft.ui_scale - val).abs() < 0.02;
                                if filter_pill_button(ui, pct, active) {
                                    state.settings_draft.ui_scale = val;
                                    actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                                }
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new("Window Chrome:")
                                    .font(theme::font_semibold(12.2))
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let prev = state.settings_draft.window_chrome;
                            ui.radio_value(
                                &mut state.settings_draft.window_chrome,
                                WindowChromeMode::CustomSky,
                                "Custom Sky",
                            );
                            ui.radio_value(
                                &mut state.settings_draft.window_chrome,
                                WindowChromeMode::Native,
                                "Native Windows",
                            );
                            if state.settings_draft.window_chrome != prev {
                                actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                            }
                            ui.label(
                                egui::RichText::new("(restart to apply cleanly)")
                                    .font(theme::font_regular(11.0))
                                    .color(theme::TEXT_MUTED),
                            );
                        });

                        ui.add_space(6.0);
                        let prev_anim = state.settings_draft.reduce_animations;
                        ui.checkbox(&mut state.settings_draft.reduce_animations, "Reduce animations");
                        if state.settings_draft.reduce_animations != prev_anim {
                            actions.push(UiAction::SaveSettings(state.settings_draft.clone()));
                        }
                    });

                    ui.add_space(12.0);

                    // 6. About
                    settings_card(ui, content_w, "About", UiIcon::Info, |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "SM64CoopDX Mod Manager & Launcher  •  v{}",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .font(theme::font_bold(12.8))
                            .color(theme::TEXT_PRIMARY),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui.link("mods.sm64coopdx.com").clicked() {
                                actions.push(UiAction::OpenUrl("https://mods.sm64coopdx.com".to_string()));
                            }
                            ui.label(egui::RichText::new("•").color(theme::TEXT_MUTED));
                            if ui.link("sm64coopdx.com").clicked() {
                                actions.push(UiAction::OpenUrl("https://sm64coopdx.com".to_string()));
                            }
                        });
                        ui.label(
                            egui::RichText::new("Typography: Nunito (SIL Open Font License 1.1). Not affiliated with Nintendo or the SM64CoopDX team.")
                                .font(theme::font_regular(11.2))
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    ui.add_space(20.0);
                });
            });
        });

    ui.ctx().data_mut(|d| d.insert_temp(buf_id, dir_buf));
}

// ---------------------------------------------------------------------------
// Shared Manage View Widgets
// ---------------------------------------------------------------------------

fn settings_card(ui: &mut Ui, w: f32, title: &str, icon: UiIcon, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(theme::CARD_BG)
        .corner_radius(CornerRadius::same(14))
        .stroke(Stroke::new(1.0_f32, theme::CARD_BORDER))
        .shadow(theme::card_shadow())
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(w - 28.0);
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                theme::draw_icon(ui.painter(), ir.center(), 15.0, icon, theme::INSTALL_TOP);
                ui.label(
                    egui::RichText::new(title)
                        .font(theme::font_bold(14.5))
                        .color(theme::TEXT_PRIMARY),
                );
            });
            ui.add_space(8.0);
            add_contents(ui);
        });
}

fn path_row(ui: &mut Ui, label: &str, path: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(theme::font_semibold(11.2))
                .color(theme::TEXT_MUTED),
        );
        ui.label(
            egui::RichText::new(path)
                .font(theme::font_mono(10.8))
                .color(theme::TEXT_SECONDARY),
        );
    });
}

fn filter_pill_button(ui: &mut Ui, label: &str, active: bool) -> bool {
    let font = theme::font_semibold(11.8);
    let g = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, theme::TEXT_PRIMARY));
    let w = g.size().x + 20.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let p = ui.painter();
    let rad = CornerRadius::same(14);
    if active {
        theme::paint_v_gradient(p, r, rad, theme::NAV_ACTIVE_TOP, theme::NAV_ACTIVE_BOTTOM);
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_INVERSE);
    } else {
        p.rect_filled(r, rad, if resp.hovered() { theme::NAV_HOVER_BG } else { theme::CARD_BG });
        theme::stroke_inside(p, r, rad, Stroke::new(1.0_f32, theme::CARD_BORDER));
        p.galley(pos2(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme::TEXT_SECONDARY);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn neutral_icon_button(ui: &mut Ui, icon: UiIcon, label: &str, enabled: bool) -> bool {
    let has_lbl = !label.is_empty();
    let font = theme::font_semibold(11.6);
    let g = if has_lbl {
        Some(ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, theme::NEUTRAL_BTN_TEXT)))
    } else {
        None
    };
    let text_w = g.as_ref().map(|x| x.size().x + 6.0).unwrap_or(0.0);
    let w = 28.0 + text_w + if has_lbl { 6.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(
        vec2(w, 28.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let p = ui.painter();
    let rad = CornerRadius::same(8);
    let bg = if !enabled {
        theme::DISABLED_BG
    } else if resp.hovered() {
        theme::NEUTRAL_BTN_HOVER
    } else {
        theme::NEUTRAL_BTN_BG
    };
    let fg = if !enabled { theme::DISABLED_TEXT } else { theme::NEUTRAL_BTN_TEXT };
    p.rect_filled(r, rad, bg);
    theme::stroke_inside(p, r, rad, Stroke::new(1.0_f32, theme::NEUTRAL_BTN_BORDER));
    let cx = if has_lbl { r.left() + 14.0 } else { r.center().x };
    theme::draw_icon(p, pos2(cx, r.center().y), 12.5, icon, fg);
    if let Some(galley) = g {
        p.galley(pos2(r.left() + 26.0, r.center().y - galley.size().y * 0.5), galley, fg);
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

fn neutral_icon_button_wide(ui: &mut Ui, w: f32, icon: UiIcon, label: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    let p = ui.painter();
    let rad = CornerRadius::same(9);
    p.rect_filled(r, rad, if resp.hovered() { theme::NEUTRAL_BTN_HOVER } else { theme::NEUTRAL_BTN_BG });
    theme::stroke_inside(p, r, rad, Stroke::new(1.0_f32, theme::NEUTRAL_BTN_BORDER));
    let g = p.layout_no_wrap(label.to_string(), theme::font_bold(12.0), theme::NEUTRAL_BTN_TEXT);
    let total = g.size().x + 19.0;
    let x0 = r.center().x - total * 0.5;
    theme::draw_icon(p, pos2(x0 + 6.0, r.center().y), 12.5, icon, theme::NEUTRAL_BTN_TEXT);
    p.galley(pos2(x0 + 19.0, r.center().y - g.size().y * 0.5), g, theme::NEUTRAL_BTN_TEXT);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn small_icon_action_btn(ui: &mut Ui, icon: UiIcon, tip: &str) -> bool {
    small_icon_action_btn_enabled(ui, icon, tip, true)
}

fn small_icon_action_btn_enabled(ui: &mut Ui, icon: UiIcon, tip: &str, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(
        vec2(26.0, 26.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let p = ui.painter();
    let bg = if !enabled {
        theme::DISABLED_BG
    } else if resp.hovered() {
        theme::ICON_BTN_HOVER
    } else {
        theme::ICON_BTN_BG
    };
    let fg = if !enabled {
        theme::DISABLED_TEXT
    } else {
        theme::ICON_BTN_FG
    };
    p.rect_filled(r, CornerRadius::same(7), bg);
    theme::draw_icon(p, r.center(), 12.5, icon, fg);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(tip).clicked() && enabled
}

fn draw_toggle_switch(ui: &mut Ui, on: bool, enabled: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(
        vec2(40.0, 22.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let t = ui.ctx().animate_bool_with_time(resp.id, on, 0.12);
    let track = if !enabled {
        theme::DISABLED_BG
    } else {
        theme::lerp_color(Color32::from_rgb(0xCB, 0xD5, 0xE1), theme::INSTALLED_TOP, t)
    };
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(11), track);
    let knob_x = r.left() + 11.0 + t * 18.0;
    p.circle_filled(pos2(knob_x, r.center().y), 8.5, Color32::WHITE);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}
