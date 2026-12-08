//! Draws the MotionTool logo: a rounded emerald-to-blue square holding a
//! white speedometer arc with its needle swung towards "fast", and the suite's
//! little "motion" circle at the needle's tip. Plain Rust with no
//! dependencies, so it's shared by the app (window icon, sidebar) and by
//! `build.rs` (the .exe's icon).

pub const TOP_LEFT: [f32; 3] = [16.0, 185.0, 129.0];
pub const BOTTOM_RIGHT: [f32; 3] = [59.0, 130.0, 246.0];

/// RGBA pixels (straight alpha), `size` x `size`.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let centre = (s * 0.5, s * 0.58);
    let arc_r = s * 0.27;
    let thick = (s * 0.045).max(0.9);
    // The arc is open at the bottom: 240° from lower-left round to lower-right.
    let gap_half = 60f32.to_radians();
    // Needle towards the upper right ("fast").
    let needle_a = (-35f32).to_radians();
    let tip = (centre.0 + needle_a.cos() * arc_r * 0.78, centre.1 + needle_a.sin() * arc_r * 0.78);
    let hub_r = s * 0.06;
    let dot_r = s * 0.07;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let outside = rounded_box((px, py), (s * 0.5, s * 0.5), (s * 0.5, s * 0.5), s * 0.24);
            let bg_alpha = (0.5 - outside).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }
            let t = ((px + py) / (2.0 * s)).clamp(0.0, 1.0);
            let mut col = [0.0f32; 3];
            for i in 0..3 {
                col[i] = TOP_LEFT[i] + (BOTTOM_RIGHT[i] - TOP_LEFT[i]) * t;
            }
            let glow = (1.0 - ((px / s).powi(2) + (py / s).powi(2)).sqrt() * 1.4).clamp(0.0, 1.0) * 0.18;
            for v in col.iter_mut() {
                *v += (255.0 - *v) * glow;
            }

            // Arc: distance to the circle, but only outside the bottom gap.
            let (dx, dy) = (px - centre.0, py - centre.1);
            let ang = dy.atan2(dx); // 0 = right, +π/2 = down
            let from_bottom = (ang - std::f32::consts::FRAC_PI_2).abs();
            let from_bottom = from_bottom.min(std::f32::consts::TAU - from_bottom);
            let arc = if from_bottom > gap_half {
                ((dx * dx + dy * dy).sqrt() - arc_r).abs() - thick
            } else {
                // Round caps at both ends.
                let a1 = std::f32::consts::FRAC_PI_2 + gap_half;
                let a2 = std::f32::consts::FRAC_PI_2 - gap_half;
                let c1 = (centre.0 + a1.cos() * arc_r, centre.1 + a1.sin() * arc_r);
                let c2 = (centre.0 + a2.cos() * arc_r, centre.1 + a2.sin() * arc_r);
                let d1 = ((px - c1.0).powi(2) + (py - c1.1).powi(2)).sqrt();
                let d2 = ((px - c2.0).powi(2) + (py - c2.1).powi(2)).sqrt();
                d1.min(d2) - thick
            };
            let needle = segment((px, py), centre, tip) - thick * 1.05;
            let hub = (dx * dx + dy * dy).sqrt() - hub_r;
            let dot = ((px - tip.0).powi(2) + (py - tip.1).powi(2)).sqrt() - dot_r;
            let d = arc.min(needle).min(hub).min(dot);
            let fg = (0.5 - d).clamp(0.0, 1.0);
            for v in col.iter_mut() {
                *v += (255.0 - *v) * fg;
            }

            let i = ((y * size + x) * 4) as usize;
            out[i] = col[0] as u8;
            out[i + 1] = col[1] as u8;
            out[i + 2] = col[2] as u8;
            out[i + 3] = (bg_alpha * 255.0) as u8;
        }
    }
    out
}

/// Signed distance (pixels) from `p` to a rounded box centred on `c`.
pub fn rounded_box(p: (f32, f32), c: (f32, f32), half: (f32, f32), r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - (half.0 - r);
    let qy = (p.1 - c.1).abs() - (half.1 - r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

fn segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (ex, ey) = (b.0 - a.0, b.1 - a.1);
    let (vx, vy) = (p.0 - a.0, p.1 - a.1);
    let t = ((vx * ex + vy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
    ((vx - ex * t).powi(2) + (vy - ey * t).powi(2)).sqrt()
}
