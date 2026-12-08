//! Squarified treemap layout (Bruls, Huizing, van Wijk): rectangles as close
//! to square as possible, so sizes are easy to compare by eye.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn area(&self) -> f32 {
        self.w * self.h
    }
    pub fn shrink(&self, by: f32) -> Rect {
        Rect {
            x: self.x + by,
            y: self.y + by,
            w: (self.w - 2.0 * by).max(0.0),
            h: (self.h - 2.0 * by).max(0.0),
        }
    }
}

/// Lays out `items` (key, weight), largest first for the best result, inside
/// `area`. Items with no weight get no rectangle.
pub fn squarify<K: Copy>(items: &[(K, f64)], area: Rect) -> Vec<(K, Rect)> {
    let items: Vec<(K, f64)> = items.iter().copied().filter(|(_, w)| *w > 0.0).collect();
    let total: f64 = items.iter().map(|(_, w)| w).sum();
    let mut out = Vec::with_capacity(items.len());
    if total <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
        return out;
    }
    let scale = area.w as f64 * area.h as f64 / total;
    let areas: Vec<f64> = items.iter().map(|(_, w)| w * scale).collect();
    let mut rest = area;
    let mut i = 0;
    while i < items.len() {
        let side = rest.w.min(rest.h) as f64;
        // Grow the row while it makes the worst aspect ratio better.
        let mut j = i + 1;
        let mut best = worst(&areas[i..j], side);
        while j < items.len() {
            let w = worst(&areas[i..j + 1], side);
            if w > best {
                break;
            }
            best = w;
            j += 1;
        }
        let row: f64 = areas[i..j].iter().sum();
        if rest.w >= rest.h {
            // A column on the left.
            let cw = if rest.h > 0.0 {
                (row / rest.h as f64) as f32
            } else {
                0.0
            };
            let cw = if j == items.len() {
                rest.w
            } else {
                cw.min(rest.w)
            };
            let mut y = rest.y;
            for k in i..j {
                let h = if row > 0.0 {
                    (areas[k] / row) as f32 * rest.h
                } else {
                    0.0
                };
                let h = if k + 1 == j { rest.y + rest.h - y } else { h };
                out.push((items[k].0, Rect::new(rest.x, y, cw, h)));
                y += h;
            }
            rest = Rect::new(rest.x + cw, rest.y, rest.w - cw, rest.h);
        } else {
            // A row on top.
            let rh = if rest.w > 0.0 {
                (row / rest.w as f64) as f32
            } else {
                0.0
            };
            let rh = if j == items.len() {
                rest.h
            } else {
                rh.min(rest.h)
            };
            let mut x = rest.x;
            for k in i..j {
                let w = if row > 0.0 {
                    (areas[k] / row) as f32 * rest.w
                } else {
                    0.0
                };
                let w = if k + 1 == j { rest.x + rest.w - x } else { w };
                out.push((items[k].0, Rect::new(x, rest.y, w, rh)));
                x += w;
            }
            rest = Rect::new(rest.x, rest.y + rh, rest.w, rest.h - rh);
        }
        i = j;
    }
    out
}

/// The worst (largest) aspect ratio in a row of areas laid along `side`.
fn worst(row: &[f64], side: f64) -> f64 {
    let s: f64 = row.iter().sum();
    let (mut mx, mut mn) = (f64::MIN, f64::MAX);
    for &a in row {
        mx = mx.max(a);
        mn = mn.min(a);
    }
    if s <= 0.0 || mn <= 0.0 {
        return f64::MAX;
    }
    let s2 = s * s;
    let w2 = side * side;
    (w2 * mx / s2).max(s2 / (w2 * mn))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_the_area_without_overlap() {
        let items: Vec<(u32, f64)> = vec![
            (1, 6.0),
            (2, 6.0),
            (3, 4.0),
            (4, 3.0),
            (5, 2.0),
            (6, 2.0),
            (7, 1.0),
        ];
        let area = Rect::new(10.0, 20.0, 600.0, 400.0);
        let out = squarify(&items, area);
        assert_eq!(out.len(), 7);
        let total: f32 = out.iter().map(|(_, r)| r.area()).sum();
        assert!((total - area.area()).abs() < 1.0, "{total}");
        // Areas proportional to weight.
        for (k, r) in &out {
            let w = items.iter().find(|(i, _)| i == k).unwrap().1 as f32;
            assert!((r.area() / area.area() - w / 24.0).abs() < 0.01);
            assert!(
                r.x >= 10.0 - 0.01
                    && r.y >= 20.0 - 0.01
                    && r.x + r.w <= 610.01
                    && r.y + r.h <= 420.01
            );
        }
        for (i, (_, a)) in out.iter().enumerate() {
            for (_, b) in &out[i + 1..] {
                let ox = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                let oy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                assert!(ox <= 0.01 || oy <= 0.01, "{a:?} overlaps {b:?}");
            }
        }
        // Squarified: nothing very thin.
        assert!(out.iter().all(|(_, r)| r.w.max(r.h) / r.w.min(r.h) < 4.0));
    }

    #[test]
    fn empty_and_zero() {
        assert!(squarify::<u32>(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
        assert_eq!(
            squarify(&[(1u32, 0.0), (2, 5.0)], Rect::new(0.0, 0.0, 10.0, 10.0)).len(),
            1
        );
        assert!(squarify(&[(1u32, 5.0)], Rect::new(0.0, 0.0, 0.0, 10.0)).is_empty());
    }
}
