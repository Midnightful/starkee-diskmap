#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

fn worst(sum: f64, largest: f64, smallest: f64, side: f64) -> f64 {
    let ratio = (sum / side).powi(2);
    (largest / ratio).max(ratio / smallest)
}

pub fn layout(bounds: Rect, items: &[(u32, u64)], mut emit: impl FnMut(u32, Rect)) {
    let total: f64 = items.iter().map(|(_, size)| *size as f64).sum();
    if total == 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return;
    }
    let (mut x, mut y, mut w, mut h) = (
        bounds.x as f64,
        bounds.y as f64,
        bounds.w as f64,
        bounds.h as f64,
    );
    let scale = w * h / total;
    let mut i = 0;
    while i < items.len() && items[i].1 > 0 && w > 0.0 && h > 0.0 {
        let side = w.min(h);
        let largest = items[i].1 as f64 * scale;
        let mut area = largest;
        let mut aspect = worst(area, largest, largest, side);
        let mut end = i + 1;
        while let Some(&(_, size)) = items.get(end) {
            if size == 0 {
                break;
            }
            let value = size as f64 * scale;
            let next = worst(area + value, largest, value, side);
            if next > aspect {
                break;
            }
            aspect = next;
            area += value;
            end += 1;
        }

        let horizontal = w < h;
        let strip = (area / side).min(if horizontal { h } else { w });
        let mut cursor = 0.0f64;
        for &(id, size) in &items[i..end] {
            let span = (size as f64 * scale / strip).min((side - cursor).max(0.0));
            let rect = if horizontal {
                Rect {
                    x: (x + cursor) as f32,
                    y: y as f32,
                    w: span as f32,
                    h: strip as f32,
                }
            } else {
                Rect {
                    x: x as f32,
                    y: (y + cursor) as f32,
                    w: strip as f32,
                    h: span as f32,
                }
            };
            emit(id, rect);
            cursor += span;
        }
        if horizontal {
            y += strip;
            h -= strip;
        } else {
            x += strip;
            w -= strip;
        }
        i = end;
    }
}
