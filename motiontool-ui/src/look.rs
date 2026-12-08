//! The look: the Motion suite's shared themes (`motion-theme`), a soft
//! crossfade when the theme changes, and the window backdrop (Mica on Windows
//! 11 with dark themes, a themed solid window otherwise). Same behaviour as
//! MotionMonitor, MotionHub and the rest of the suite.

use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, Color32};
use motion_theme::Theme;
use motion_ui::anim;
use motion_ui::style::{mix, Palette};
use motiontool_core::settings::{Animations, Settings};

const THEME_FADE_SECS: f64 = 0.4;

pub struct Look {
    pub themes: Vec<Theme>,
    pub pal: Palette,
    target: Palette,
    fade_from: Option<(Palette, f64)>,
    pub glass: bool,
    hwnd: isize,
    suite_rx: Receiver<motion_theme::suite::Suite>,
}

impl Look {
    pub fn new(ctx: &egui::Context, hwnd: isize, settings: &mut Settings) -> Look {
        let (themes, _problems) = motion_theme::load_themes();
        if settings.follow_suite {
            if let Some(suite) = motion_theme::suite::load() {
                if let Some(theme) = suite.theme.filter(|t| themes.iter().any(|x| &x.id == t)) {
                    settings.theme = theme;
                }
                if let Some(a) = suite.animations.as_deref().and_then(Animations::parse_suite) {
                    settings.animations = a;
                }
            }
        }
        let pal = palette_for(&themes, settings);
        let (tx, suite_rx) = channel();
        let wake = ctx.clone();
        motion_theme::suite::watch(move |s| {
            let _ = tx.send(s);
            wake.request_repaint();
        });
        let mut look = Look { themes, target: pal.clone(), pal, fade_from: None, glass: false, hwnd, suite_rx };
        look.pal.apply_to(ctx);
        look.apply_backdrop(ctx, settings);
        look
    }

    pub fn theme_changed(&mut self, ctx: &egui::Context, settings: &Settings, reduced: bool) {
        let now = ctx.input(|i| i.time);
        self.fade_from = (!reduced).then(|| (self.pal.clone(), now));
        self.target = palette_for(&self.themes, settings);
        if self.fade_from.is_none() {
            self.pal = self.target.clone();
            self.pal.apply_to(ctx);
        }
        self.apply_backdrop(ctx, settings);
        ctx.request_repaint();
    }

    /// Mica only under dark themes (over Mica Windows draws the caption dark
    /// whatever we ask); light themes get a solid window with a matching title bar.
    pub fn apply_backdrop(&mut self, ctx: &egui::Context, settings: &Settings) {
        if self.hwnd == 0 {
            return;
        }
        let pal = &self.target;
        let theme = if pal.dark { egui::SystemTheme::Dark } else { egui::SystemTheme::Light };
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(theme));
        let want = settings.glass && pal.dark && motion_ui::winprefs::transparency_enabled();
        self.glass = motion_ui::win::set_mica(self.hwnd, want, pal.dark);
        if !self.glass {
            let (bg, fg) = (pal.background, pal.text);
            motion_ui::win::style_title_bar(self.hwnd, pal.dark, [bg.r(), bg.g(), bg.b()], [fg.r(), fg.g(), fg.b()]);
        }
    }

    /// Steps the crossfade and follows suite.toml. Returns true when settings changed.
    pub fn update(&mut self, ctx: &egui::Context, settings: &mut Settings, reduced: bool, now: f64) -> bool {
        let mut changed = false;
        while let Ok(suite) = self.suite_rx.try_recv() {
            if !settings.follow_suite {
                continue;
            }
            if let Some(theme) = suite.theme.filter(|t| *t != settings.theme && self.themes.iter().any(|x| &x.id == t)) {
                settings.theme = theme;
                self.theme_changed(ctx, settings, reduced);
                changed = true;
            }
            if let Some(a) = suite.animations.as_deref().and_then(Animations::parse_suite) {
                if a != settings.animations {
                    settings.animations = a;
                    changed = true;
                }
            }
        }
        if let Some((from, since)) = &self.fade_from {
            let t = anim::ease_in_out_cubic(anim::progress(now, *since, THEME_FADE_SECS, false));
            self.pal = blend(from, &self.target, t);
            if t >= 1.0 {
                self.pal = self.target.clone();
                self.fade_from = None;
            } else {
                ctx.request_repaint();
            }
            self.pal.apply_to(ctx);
        }
        changed
    }

    pub fn content_fill(&self) -> Color32 {
        if self.glass {
            self.pal.background.gamma_multiply(0.86)
        } else {
            self.pal.background
        }
    }

    pub fn sidebar_fill(&self) -> Color32 {
        if self.glass {
            mix(self.pal.background, self.pal.surface, 0.2).gamma_multiply(0.55)
        } else {
            mix(self.pal.background, self.pal.surface, 0.28)
        }
    }
}

pub fn blend(a: &Palette, b: &Palette, t: f32) -> Palette {
    let m = |x: Color32, y: Color32| mix(x, y, t);
    Palette {
        dark: if t < 0.5 { a.dark } else { b.dark },
        background: m(a.background, b.background),
        glass: m(a.glass, b.glass),
        surface: m(a.surface, b.surface),
        text: m(a.text, b.text),
        muted: m(a.muted, b.muted),
        faint: m(a.faint, b.faint),
        accent: m(a.accent, b.accent),
        on_accent: m(a.on_accent, b.on_accent),
        selection: m(a.selection, b.selection),
        selection_text: m(a.selection_text, b.selection_text),
        selection_muted: m(a.selection_muted, b.selection_muted),
        border: m(a.border, b.border),
        danger: m(a.danger, b.danger),
        success: m(a.success, b.success),
        shadow: m(a.shadow, b.shadow),
        radius: a.radius + (b.radius - a.radius) * t,
        bold_selection: if t < 0.5 { a.bold_selection } else { b.bold_selection },
    }
}

/// Accent colours offered in Settings (besides the theme's own). The first is MotionTool's emerald.
pub const ACCENTS: [[u8; 3]; 10] = [
    [16, 185, 129],
    [59, 130, 246],
    [124, 92, 255],
    [34, 178, 230],
    [61, 214, 140],
    [255, 196, 61],
    [255, 145, 64],
    [255, 92, 108],
    [255, 94, 168],
    [210, 98, 255],
];

pub fn palette_for(themes: &[Theme], settings: &Settings) -> Palette {
    let mut pal = Palette::from_theme(motion_theme::find(themes, &settings.theme));
    if let Some(c) = settings.accent.as_deref().and_then(parse_hex) {
        pal.accent = Color32::from_rgb(c[0], c[1], c[2]);
        let lum = 0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32;
        pal.on_accent = if lum > 165.0 { Color32::from_rgb(24, 22, 30) } else { Color32::WHITE };
    }
    pal
}

/// Shares theme + animations with the other Motion apps, only when they changed.
pub fn write_suite(settings: &Settings) {
    if crate::test_offscreen() {
        return;
    }
    let current = motion_theme::suite::load().unwrap_or_default();
    let suite = motion_theme::suite::Suite {
        theme: Some(settings.theme.clone()),
        animations: Some(settings.animations.suite_str().to_string()),
        written_by: Some(crate::APP_NAME.to_string()),
    };
    if current.theme != suite.theme || current.animations != suite.animations {
        let _ = motion_theme::suite::save(&suite);
    }
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}
