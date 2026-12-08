//! Startup & Services: what starts with Windows (Run keys, Startup folders,
//! sign-in and boot tasks) with an estimated impact and an on/off switch, and
//! a curated list of services with a recommendation each. Every change is a
//! History entry, so it can be undone.

use std::collections::{HashMap, HashSet};

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, TextureHandle, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::shellicon::Rgba;
use motiontool_core::startup::{self, Entry, Impact, Place, Recommend, ServiceAdvice};
use motiontool_core::system::{StartType, WindowsSystem};
use motiontool_core::{format, task};

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::{self, button_icon, card, checkbox_at, corner, one_line, page_title, para, pill, pill_icon, risk_color, section, skeleton, Glyph, Kind, AMBER};

#[derive(Default)]
pub struct StartupView {
    pub entries: Option<Vec<Entry>>,
    pub services: Vec<(ServiceAdvice, StartType)>,
    pub icons: HashMap<String, Rgba>,
    pub textures: HashMap<String, Option<TextureHandle>>,
    pub tab: usize,
    pub picked: HashSet<String>,
    started: bool,
}

pub fn impact_color(i: Impact, pal: &Palette) -> Color32 {
    match i {
        Impact::Low => pal.success,
        Impact::Medium => AMBER,
        Impact::High => pal.danger,
        Impact::Unknown => pal.faint,
    }
}

impl ToolApp {
    pub fn start_startup_list(&mut self) {
        if self.busy(JobKind::StartupList) {
            return;
        }
        self.startup.started = true;
        let task = task::spawn("startup list", self.waker(), |r| {
            r.progress(None, "Reading what starts with Windows…");
            let sys = WindowsSystem;
            let entries = startup::list(&sys);
            let services = startup::services(&sys).unwrap_or_default();
            let icons = crate::pages::uninstaller::icons_for(entries.iter().filter(|e| !e.missing).filter_map(|e| Some((e.id.clone(), e.exe.clone()?))).collect());
            Ok(JobResult::StartupListed { entries, services, icons })
        });
        self.jobs.push(Job { kind: JobKind::StartupList, task });
    }

    /// Called after History changes, so switches show the truth.
    pub fn refresh_startup(&mut self) {
        if self.startup.entries.is_some() {
            self.start_startup_list();
        }
    }

    pub fn startup_finished(&mut self, r: JobResult) {
        if let JobResult::StartupListed { entries, services, icons } = r {
            let names: HashSet<String> = services.iter().filter(|(s, now)| s.wanted(*now).is_some()).map(|(s, _)| s.name.clone()).collect();
            self.startup.picked.retain(|n| names.contains(n));
            self.startup.entries = Some(entries);
            self.startup.services = services;
            self.startup.icons = icons;
            self.startup.textures.clear();
        }
    }

    fn ask_toggle(&mut self, e: &Entry, enable: bool, now: f64) {
        let verb = if enable { "Turn on" } else { "Turn off" };
        let how = match e.place {
            Place::Task { .. } => "The scheduled task is enabled or disabled in Task Scheduler.",
            _ => "Like Task Manager: the entry stays where it is and Windows is told to skip it (or run it again). The app's own settings aren't touched.",
        };
        self.ask_settings(&format!("{verb} {} at startup", e.name), "startup", startup::toggle_actions(e, enable), how, now);
    }

    fn ask_remove_entry(&mut self, e: &Entry, now: f64) {
        self.ask_settings(&format!("Remove {} from startup", e.name), "startup", startup::remove_actions(e), "Its program no longer exists, so this entry does nothing. Removing it is recorded in History and can be undone.", now);
    }

    fn ask_services(&mut self, now: f64) {
        let actions: Vec<_> = self.startup.services.iter().filter(|(s, _)| self.startup.picked.contains(&s.name)).filter_map(|(s, now)| s.wanted(*now).map(|w| s.action(w))).collect();
        if actions.is_empty() {
            return;
        }
        self.ask_settings("Apply service recommendations", "services", actions, "Changes how these services start. Manual still lets Windows start a service when something needs it.", now);
        if let Some(d) = self.dialog.as_mut() {
            d.restore_point_available = self.elevated;
            d.restore_point = self.elevated && self.settings.auto_restore_point;
        }
    }
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    page_title(ui, &pal, "Startup", "What starts with Windows and how heavy it is, plus advice for Windows services. Every change can be undone from History.");
    if !app.startup.started {
        app.start_startup_list();
    }
    let on = app.startup.entries.as_ref().map(|e| e.iter().filter(|x| x.enabled && !x.missing).count()).unwrap_or(0);
    let todo = app.startup.services.iter().filter(|(s, n)| s.wanted(*n).is_some()).count();
    let labels = vec![if app.startup.entries.is_some() { format!("Startup apps ({on} on)") } else { "Startup apps".into() }, if todo > 0 { format!("Services ({todo} to review)") } else { "Services".into() }];
    if let Some(i) = crate::pages::optimise::segmented(ui, &pal, "startup-tabs", &labels, app.startup.tab, 460.0, reduced) {
        app.startup.tab = i;
    }
    ui.add_space(14.0);
    if app.startup.entries.is_none() {
        for i in 0..6 {
            card(ui, &pal, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                let p = ui.painter();
                skeleton(p, Rect::from_min_size(r.min, vec2(34.0, 34.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(r.min + vec2(48.0, 3.0), vec2(r.width() * (0.22 + 0.05 * (i % 3) as f32), 13.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(r.min + vec2(48.0, 23.0), vec2(r.width() * 0.4, 9.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(pos2(r.right() - 46.0, r.top() + 7.0), vec2(42.0, 22.0)), &pal, now, reduced);
            });
            ui.add_space(6.0);
        }
        if !reduced {
            ui.ctx().request_repaint();
        }
        return;
    }
    if app.startup.tab == 0 {
        apps_tab(app, ui, now);
    } else {
        services_tab(app, ui, now);
    }
}

fn apps_tab(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let mut entries = app.startup.entries.clone().unwrap_or_default();
    // On first, heaviest first; missing ones at the end.
    entries.sort_by_key(|e| (e.missing, !e.enabled, e.impact, e.name.to_lowercase()));
    let high = entries.iter().filter(|e| e.enabled && e.impact == Impact::High).count();
    let on = entries.iter().filter(|e| e.enabled && !e.missing).count();
    card(ui, &pal, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            for (big, small) in [(on.to_string(), "start with Windows".to_string()), (high.to_string(), "estimated high impact".to_string()), ((entries.len() - on).to_string(), "turned off or broken".to_string())] {
                ui.label(egui::RichText::new(big).font(semibold(22.0)).color(pal.text));
                ui.add_space(-14.0);
                ui.label(egui::RichText::new(small).font(regular(13.0)).color(pal.muted));
            }
        });
        ui.add_space(4.0);
        para(ui, "Impact is estimated from how much each program loads at start (its folder's size); Windows measures the real cost only during boot. Use Optimise › Benchmark before and after to see the difference.", 12.0, pal.faint);
    });
    let mut toggle: Option<(Entry, bool)> = None;
    let mut remove: Option<Entry> = None;
    let mut last_group = String::new();
    for (i, e) in entries.iter().enumerate() {
        let group = if e.missing { "Broken: program missing" } else if e.enabled { "On" } else { "Off" };
        if group != last_group {
            last_group = group.to_string();
            section(ui, &pal, group);
        }
        let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.02 * i.min(16) as f64, 0.35, reduced));
        if appear < 1.0 {
            ui.ctx().request_repaint();
        }
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 74.0), Sense::hover());
        let r = r.translate(vec2(0.0, 5.0 * (1.0 - appear))).shrink2(vec2(0.0, 3.0));
        let p = ui.painter().clone();
        p.rect_filled(r, corner(12.0), ui::card_fill(&pal).gamma_multiply(appear));
        p.rect_stroke(r, corner(12.0), Stroke::new(1.0, pal.border.gamma_multiply(appear)), StrokeKind::Inside);
        let icon = Rect::from_center_size(pos2(r.left() + 30.0, r.center().y), vec2(32.0, 32.0));
        match crate::pages::uninstaller::texture(ui.ctx(), &mut app.startup.textures, &app.startup.icons, &e.id) {
            Some(t) => {
                p.image(t.id(), icon, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(if e.enabled { appear } else { 0.5 * appear }));
            }
            None => {
                let base = crate::pages::apps::monogram_color(&e.name);
                p.rect_filled(icon, corner(8.0), mix(base, pal.background, if e.enabled { 0.1 } else { 0.5 }));
                p.text(icon.center(), Align2::CENTER_CENTER, crate::pages::apps::monogram(&e.name), semibold(12.5), Color32::WHITE);
            }
        }
        let text_x = r.left() + 58.0;
        let text_w = w - 58.0 - 200.0;
        let name = one_line(ui, &e.name, semibold(14.0), if e.enabled { pal.text } else { pal.muted }, text_w * 0.6);
        let nw = name.size().x;
        p.galley(pos2(text_x, r.top() + 9.0), name, pal.text);
        let who = [e.publisher.as_str(), e.description.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
        if !who.is_empty() {
            let g = one_line(ui, &who, regular(12.0), pal.muted, (text_w - nw - 12.0).max(40.0));
            p.galley(pos2(text_x + nw + 10.0, r.top() + 11.0), g, pal.muted);
        }
        let cmd = one_line(ui, &e.command, egui::FontId::monospace(11.0), pal.faint, text_w);
        p.galley(pos2(text_x, r.top() + 28.0), cmd, pal.faint);
        let mut x = text_x;
        let cy = r.bottom() - 13.0;
        x += pill(ui, &p, pos2(x, cy), e.place.label(), pal.muted, &pal) + 6.0;
        if e.place.needs_admin() && !app.elevated {
            pill_icon(ui, &p, pos2(x, cy), Some(Glyph::Shield), "Needs admin to change", AMBER, &pal);
        }
        // Right: impact, then the switch or Remove.
        let right = r.right() - 14.0;
        let impact = if e.missing { "Program missing".to_string() } else { format!("{} impact", e.impact.label()) };
        let iw = ui::text_width(ui, &impact, semibold(11.0)) + 16.0;
        let ix = right - 62.0 - iw;
        pill(ui, &p, pos2(ix, r.center().y), &impact, if e.missing { pal.danger } else { impact_color(e.impact, &pal) }, &pal);
        if e.loads > 0 {
            let _ = ui.interact(Rect::from_min_size(pos2(ix, r.center().y - 10.0), vec2(iw, 20.0)), Id::unique(("imp", &e.id)), Sense::hover()).on_hover_text(format!("Its folder holds {} it may load at start", format::bytes(e.loads)));
        }
        if e.missing && matches!(e.place, Place::Run { .. }) {
            let br = Rect::from_min_size(pos2(right - 80.0, r.center().y - 15.0), vec2(80.0, 30.0));
            if ui.put(br, |ui: &mut Ui| crate::ui::button(ui, &pal, "Remove", Kind::Secondary, true)).clicked() {
                remove = Some(e.clone());
            }
        } else {
            let sw = Rect::from_center_size(pos2(right - 22.0, r.center().y), vec2(44.0, 24.0));
            if switch(ui, &pal, sw, Id::unique(("sw", &e.id)), e.enabled, reduced) {
                toggle = Some((e.clone(), !e.enabled));
            }
        }
    }
    if let Some((e, en)) = toggle {
        app.ask_toggle(&e, en, now);
    }
    if let Some(e) = remove {
        app.ask_remove_entry(&e, now);
    }
}

/// An on/off switch that glides. Returns true when clicked.
pub fn switch(ui: &mut Ui, pal: &Palette, r: Rect, id: Id, on: bool, reduced: bool) -> bool {
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool_with_time(id, on, if reduced { 0.0 } else { 0.2 });
    let hover = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
    let p = ui.painter();
    let track = mix(mix(pal.text.gamma_multiply(0.18), pal.accent, t), Color32::WHITE, 0.06 * hover);
    p.rect_filled(r, corner(r.height() / 2.0), track);
    let knob_x = r.left() + r.height() / 2.0 + t * (r.width() - r.height());
    p.circle_filled(pos2(knob_x, r.center().y), r.height() / 2.0 - 3.0, Color32::WHITE);
    resp.clicked()
}

fn services_tab(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let services = app.startup.services.clone();
    let todo: Vec<String> = services.iter().filter(|(s, n)| s.wanted(*n).is_some()).map(|(s, _)| s.name.clone()).collect();
    let picked = app.startup.picked.iter().filter(|n| todo.contains(n)).count();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if picked == 0 { "Apply selected".to_string() } else { format!("Apply selected ({picked})") };
        if button_icon(ui, &pal, Some(Glyph::Bolt), &label, Kind::Primary, picked > 0).clicked() {
            app.ask_services(now);
        }
        if crate::ui::button(ui, &pal, "Select all recommendations", Kind::Ghost, !todo.is_empty()).clicked() {
            app.startup.picked.extend(todo.iter().cloned());
        }
    });
    ui.add_space(6.0);
    if todo.is_empty() {
        ui.add_space(6.0);
        ui::banner(ui, &pal, Glyph::Check, pal.success, "Every service matches the recommendation", "Nothing to change here. The list shows why each one is set the way it is.", None);
    }
    let mut last = String::new();
    let mut flips = Vec::new();
    for (i, (s, nowst)) in services.iter().enumerate() {
        if s.category != last {
            last = s.category.clone();
            section(ui, &pal, &last);
        }
        let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.015 * i.min(20) as f64, 0.35, reduced));
        if appear < 1.0 {
            ui.ctx().request_repaint();
        }
        let wanted = s.wanted(*nowst);
        let selected = app.startup.picked.contains(&s.name);
        let sel_t = ui.ctx().animate_bool_with_time(Id::unique(("svc-sel", &s.name)), selected && wanted.is_some(), if reduced { 0.0 } else { 0.18 });
        egui::Frame::new()
            .fill(mix(ui::card_fill(&pal), pal.accent, 0.08 * sel_t).gamma_multiply(appear))
            .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * sel_t)))
            .corner_radius(corner(12.0))
            .inner_margin(egui::Margin { left: 16, right: 16, top: 11, bottom: 11 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let top = ui.cursor().min;
                let width = ui.available_width();
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    ui.vertical(|ui| {
                        ui.set_width(width - 32.0 - 230.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&s.title).font(semibold(14.0)).color(pal.text));
                            ui.label(egui::RichText::new(&s.name).font(egui::FontId::monospace(11.0)).color(pal.faint));
                        });
                        para(ui, &s.why, 12.5, pal.muted);
                    });
                });
                if wanted.is_some() {
                    let cb = Rect::from_center_size(pos2(top.x + 10.0, top.y + 11.0), vec2(18.0, 18.0));
                    if checkbox_at(ui, &pal, cb, Id::unique(("svc-cb", &s.name)), selected, reduced) {
                        flips.push(s.name.clone());
                    }
                } else {
                    crate::ui::glyph(ui.painter(), Glyph::Check, pos2(top.x + 10.0, top.y + 11.0), 12.0, pal.success);
                }
                let right = top.x + width;
                let p = ui.painter();
                let now_text = nowst.label();
                let (advice, col) = match (wanted, s.recommend) {
                    (Some(w), _) => (format!("→ {}", w.label()), pal.accent),
                    (None, Recommend::Keep) => ("Keep as it is".to_string(), pal.muted),
                    (None, _) => ("Matches".to_string(), pal.success),
                };
                let aw = ui::text_width(ui, &advice, semibold(11.0)) + 16.0;
                pill(ui, p, pos2(right - aw, top.y + 11.0), &advice, col, &pal);
                p.text(pos2(right - aw - 10.0, top.y + 11.0), Align2::RIGHT_CENTER, now_text, regular(12.5), pal.text);
                let nw = ui::text_width(ui, now_text, regular(12.5));
                let rw = ui::text_width(ui, s.risk.label(), semibold(11.0)) + 16.0;
                pill(ui, p, pos2(right - aw - 10.0 - nw - 12.0 - rw, top.y + 11.0), s.risk.label(), risk_color(s.risk, &pal), &pal);
            });
        ui.add_space(8.0);
    }
    for n in flips {
        if !app.startup.picked.remove(&n) {
            app.startup.picked.insert(n);
        }
    }
}

#[cfg(feature = "testhook")]
impl ToolApp {
    /// The testhook's way in: the preview for turning an entry off.
    pub fn test_toggle_startup(&mut self, name: &str, now: f64) {
        if let Some(e) = self.startup.entries.as_ref().and_then(|l| l.iter().find(|e| e.name == name).cloned()) {
            self.ask_toggle(&e, false, now);
        }
    }
}
