//! An icon's dominant colour, for the rainbow sort.
//!
//! Transparent pixels and near-grey ones (outlines, shadows, white paper) are
//! ignored; the remaining pixels vote for a hue, weighted by how vivid they
//! are. An icon with too little colour counts as grey and goes at the end,
//! light before dark.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Colour {
    /// `hue` in degrees (0 = red), `sat` and `light` 0–1.
    Hue { hue: f32, sat: f32, light: f32 },
    Grey { light: f32 },
}

/// Hues are counted from just before red, so pinkish reds (350°) sit with the reds.
const START: f32 = 345.0;
/// Twelve 30° bands for "group gaps".
const BAND: f32 = 30.0;

impl Colour {
    fn turned(hue: f32) -> f32 {
        (hue - START).rem_euclid(360.0)
    }

    /// Rainbow order, greys last (light to dark).
    pub fn order(&self, other: &Colour) -> Ordering {
        match (self, other) {
            (Colour::Hue { hue: a, light: la, .. }, Colour::Hue { hue: b, light: lb, .. }) => Self::turned(*a).total_cmp(&Self::turned(*b)).then_with(|| lb.total_cmp(la)),
            (Colour::Hue { .. }, Colour::Grey { .. }) => Ordering::Less,
            (Colour::Grey { .. }, Colour::Hue { .. }) => Ordering::Greater,
            (Colour::Grey { light: a }, Colour::Grey { light: b }) => b.total_cmp(a),
        }
    }

    /// 0–11 for the colour bands, 12 for greys.
    pub fn band(&self) -> u8 {
        match self {
            Colour::Hue { hue, .. } => ((Self::turned(*hue) / BAND) as u8).min(11),
            Colour::Grey { .. } => 12,
        }
    }

    /// Back to RGB (0–255), for the preview's swatches.
    pub fn rgb(&self) -> [u8; 3] {
        let (h, s, l) = match *self {
            Colour::Hue { hue, sat, light } => (hue, sat.max(0.45), light.clamp(0.35, 0.65)),
            Colour::Grey { light } => (0.0, 0.0, light),
        };
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
        let m = l - c / 2.0;
        let (r, g, b) = match (h / 60.0) as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        [((r + m) * 255.0).round() as u8, ((g + m) * 255.0).round() as u8, ((b + m) * 255.0).round() as u8]
    }
}

/// HSL of one pixel (0–255 each): (hue°, saturation, lightness, chroma).
fn hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let c = max - min;
    let l = (max + min) / 2.0;
    if c < 1e-6 {
        return (0.0, 0.0, l, 0.0);
    }
    let s = c / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == r {
        60.0 * ((g - b) / c).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / c + 2.0)
    } else {
        60.0 * ((r - g) / c + 4.0)
    };
    (h, s.min(1.0), l, c)
}

/// The dominant colour of straight (not premultiplied) RGBA pixels.
pub fn dominant(rgba: &[u8]) -> Colour {
    const BINS: usize = 36;
    let mut votes = [0f32; BINS];
    let mut hue_x = [0f32; BINS];
    let mut hue_y = [0f32; BINS];
    let mut light = [0f32; BINS];
    let (mut opaque, mut coloured, mut grey_light) = (0f32, 0f32, 0f32);
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3] as f32 / 255.0;
        if a < 0.5 {
            continue;
        }
        opaque += a;
        let (h, s, l, c) = hsl(px[0], px[1], px[2]);
        grey_light += l * a;
        // Near-grey: little chroma, or almost black / white.
        if c < 0.16 || s < 0.2 || !(0.08..=0.94).contains(&l) {
            continue;
        }
        let w = a * s * c;
        let bin = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
        votes[bin] += w;
        hue_x[bin] += w * h.to_radians().cos();
        hue_y[bin] += w * h.to_radians().sin();
        light[bin] += w * l;
        coloured += a;
    }
    if opaque <= 0.0 {
        return Colour::Grey { light: 0.5 };
    }
    if coloured / opaque < 0.12 {
        return Colour::Grey { light: grey_light / opaque };
    }
    // The strongest bin together with its neighbours (a hue split over two bins still wins).
    let score = |i: usize| votes[(i + BINS - 1) % BINS] + votes[i] + votes[(i + 1) % BINS];
    let best = (0..BINS).max_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap_or(0);
    let (mut x, mut y, mut w, mut l) = (0f32, 0f32, 0f32, 0f32);
    for i in [(best + BINS - 1) % BINS, best, (best + 1) % BINS] {
        x += hue_x[i];
        y += hue_y[i];
        w += votes[i];
        l += light[i];
    }
    let hue = y.atan2(x).to_degrees().rem_euclid(360.0);
    Colour::Hue { hue, sat: (w / coloured.max(1e-6)).clamp(0.0, 1.0), light: if w > 0.0 { l / w } else { 0.5 } }
}
