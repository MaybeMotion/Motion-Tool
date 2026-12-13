//! Settings: appearance (suite themes, accent, glass, animations) and safety
//! (dry run, permanent delete, automatic restore points, admin at launch).

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui};
use motion_ui::style::{mix, regular, semibold, Palette};
use motion_ui::widgets::{row, segmented, toggle};
use motiontool_core::settings::Animations;
use motiontool_core::{elevation, paths};

use crate::app::ToolApp;
use crate::look::{hex, parse_hex, ACCENTS};
use motion_ui::widgets::divider;

use crate::ui::{self, card, corner, section};

pub fn show(app: &mut ToolApp, ui: &mut Ui, _now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    ui::page_title(ui, &pal, "Settings", "How MotionTool looks, and how careful it is.");

    // ---------------------------------------------------------------- safety
    section(ui, &pal, "Safety");
    let mut changed = false;
    card(ui, &pal, |ui| {
        row(ui, &pal, "Dry run", "Preview everything and change nothing. Every action still shows its full before → after list.", |ui| {
            changed |= toggle(ui, &pal, &mut app.settings.dry_run, reduced).changed();
        });
        divider(ui, &pal);
        row(ui, &pal, "Restore point before changes", "Before tweaks, batch uninstalls and profile runs. Strongly recommended.", |ui| {
            changed |= toggle(ui, &pal, &mut app.settings.auto_restore_point, reduced).changed();
        });
        divider(ui, &pal);
        row(
            ui,
            &pal,
            "Allow permanent delete",
            "Offer \"Delete permanently\" next to \"Move to Recycle Bin\". Off: everything goes to the Recycle Bin.",
            |ui| {
                changed |= toggle(ui, &pal, &mut app.settings.allow_permanent_delete, reduced).changed();
            },
        );
        divider(ui, &pal);
        row(ui, &pal, "Ask for admin at start", "Shows the Windows admin prompt when MotionTool opens. Say No to run read-only.", |ui| {
            changed |= toggle(ui, &pal, &mut app.settings.elevate_at_launch, reduced).changed();
        });
    });

    // ---------------------------------------------------------------- desktop
    section(ui, &pal, "Desktop");
    card(ui, &pal, |ui| {
        row(ui, &pal, "Recycle Bin always top right", "After every desktop arrangement and restore, on the main screen. It's never part of the sort.", |ui| {
            changed |= toggle(ui, &pal, &mut app.settings.desktop.recycle_top_right, reduced).changed();
        });
    });

    // ---------------------------------------------------------------- appearance
    section(ui, &pal, "Appearance");
    card(ui, &pal, |ui| {
        ui.add_space(14.0);
        ui.label(egui::RichText::new("Theme").font(semibold(14.5)).color(pal.text));
        ui.add_space(2.0);
        ui.label(egui::RichText::new("The Motion suite's shared themes. Your own go in %APPDATA%\\Motion\\themes.").font(regular(12.5)).color(pal.muted));
        ui.add_space(10.0);
        let themes = app.look.themes.clone();
        let per_row = ((ui.available_width() + 10.0) / 150.0).floor().max(1.0) as usize;
        let tile_w = (ui.available_width() - 10.0 * (per_row as f32 - 1.0)) / per_row as f32;
        let mut pick = None;
        for chunk in themes.chunks(per_row) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for t in chunk {
                    let tp = Palette::from_theme(t);
                    let (r, resp) = ui.allocate_exact_size(vec2(tile_w, 74.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let on = app.settings.theme == t.id;
                    let hover = ui.ctx().animate_bool_with_time(Id::unique(("theme-tile", &t.id)), resp.hovered(), 0.14);
                    let sel = ui.ctx().animate_bool_with_time(Id::unique(("theme-sel", &t.id)), on, if reduced { 0.0 } else { 0.22 });
                    let r = r.shrink(1.0 - hover);
                    let p = ui.painter();
                    p.rect_filled(r, corner(12.0), tp.background);
                    let bar = Rect::from_min_size(r.min + vec2(12.0, 14.0), vec2(r.width() * 0.45, 8.0));
                    p.rect_filled(bar, corner(4.0), tp.text.gamma_multiply(0.85));
                    p.rect_filled(Rect::from_min_size(bar.min + vec2(0.0, 14.0), vec2(r.width() * 0.3, 6.0)), corner(3.0), tp.muted.gamma_multiply(0.7));
                    p.circle_filled(pos2(r.right() - 20.0, r.top() + 20.0), 8.0, tp.accent);
                    p.text(pos2(r.left() + 12.0, r.bottom() - 14.0), Align2::LEFT_CENTER, &t.name, semibold(12.5), tp.text);
                    let ring = mix(pal.border, pal.accent, sel);
                    p.rect_stroke(r, corner(12.0), Stroke::new(1.0 + 1.5 * sel, ring), StrokeKind::Outside);
                    if resp.clicked() && !on {
                        pick = Some(t.id.clone());
                    }
                }
            });
            ui.add_space(10.0);
        }
        if let Some(id) = pick {
            app.settings.theme = id;
            app.look.theme_changed(ui.ctx(), &app.settings, reduced);
            changed = true;
        }
        ui.add_space(6.0);
        divider(ui, &pal);

        row(ui, &pal, "Accent colour", "The theme's own, or one of these.", |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let mut choice: Option<Option<String>> = None;
            for c in ACCENTS.iter().rev() {
                if swatch(ui, &pal, Color32::from_rgb(c[0], c[1], c[2]), app.settings.accent.as_deref().and_then(parse_hex) == Some(*c), reduced).clicked() {
                    choice = Some(Some(hex(*c)));
                }
            }
            let theme_accent = crate::look::palette_for(&app.look.themes, &motiontool_core::settings::Settings { accent: None, ..app.settings.clone() }).accent;
            if swatch(ui, &pal, theme_accent, app.settings.accent.is_none(), reduced).on_hover_text("Theme default").clicked() {
                choice = Some(None);
            }
            if let Some(c) = choice {
                app.settings.accent = c;
                app.look.theme_changed(ui.ctx(), &app.settings, reduced);
                changed = true;
            }
        });
        divider(ui, &pal);
        row(ui, &pal, "Glass", "Windows 11's Mica backdrop behind dark themes.", |ui| {
            if toggle(ui, &pal, &mut app.settings.glass, reduced).changed() {
                app.look.apply_backdrop(ui.ctx(), &app.settings);
                changed = true;
            }
        });
        divider(ui, &pal);
        row(ui, &pal, "Animations", "Auto follows Windows' \"Animation effects\" setting.", |ui| {
            let mut i = match app.settings.animations {
                Animations::Auto => 0,
                Animations::Full => 1,
                Animations::Reduced => 2,
            };
            if segmented(ui, &pal, "anims", &["Auto", "Full", "Reduced"], &mut i, reduced) {
                app.settings.animations = [Animations::Auto, Animations::Full, Animations::Reduced][i];
                changed = true;
            }
        });
        divider(ui, &pal);
        row(ui, &pal, "Match the Motion suite", "Use and share the theme picked in MotionHub and the other Motion apps.", |ui| {
            changed |= toggle(ui, &pal, &mut app.settings.follow_suite, reduced).changed();
        });
    });

    // ---------------------------------------------------------------- about
    section(ui, &pal, "About");
    card(ui, &pal, |ui| {
        row(ui, &pal, &format!("MotionTool {}", crate::VERSION), &format!("{} · {}", app.windows_label, if elevation::is_elevated() { "running as administrator" } else { "not running as administrator" }), |ui| {
            if ui::button(ui, &pal, "Open log", ui::Kind::Ghost, true).clicked() {
                open_path(&paths::log_file());
            }
            if ui::button(ui, &pal, "Open data folder", ui::Kind::Secondary, true).clicked() {
                let _ = std::fs::create_dir_all(paths::data_dir());
                open_path(&paths::data_dir());
            }
        });
    });

    if changed {
        app.settings_changed();
    }
}

fn swatch(ui: &mut Ui, pal: &Palette, c: Color32, on: bool, reduced: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("on"), on, if reduced { 0.0 } else { 0.2 });
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    let p = ui.painter();
    p.circle_filled(r.center(), 9.0 + hover, c);
    if t > 0.0 {
        p.circle_stroke(r.center(), 11.5, Stroke::new(2.0 * t, pal.text.gamma_multiply(t)));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn open_path(p: &std::path::Path) {
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}
