use eframe::egui;

/// Generates a crisp RGBA anti-aliased emblem for JinwooEncoder:
/// dark slate squircle, glowing cyan rim, and smooth geometric "J" + play arrow.
pub fn generate_logo_rgba(size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let ss = 4u32;
    let inv = 1.0 / (ss as f32);

    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = ((px as f32) + (sx as f32 + 0.5) * inv) / (size as f32);
                    let v = ((py as f32) + (sy as f32 + 0.5) * inv) / (size as f32);
                    let s = sample_logo(u, v);
                    acc[0] += s[0] * s[3];
                    acc[1] += s[1] * s[3];
                    acc[2] += s[2] * s[3];
                    acc[3] += s[3];
                }
            }
            let samples = (ss * ss) as f32;
            let a = (acc[3] / samples).clamp(0.0, 1.0);
            let idx = ((py * size + px) * 4) as usize;
            if a > 0.001 {
                out[idx] = ((acc[0] / acc[3].max(1e-6)).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = ((acc[1] / acc[3].max(1e-6)).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = ((acc[2] / acc[3].max(1e-6)).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    out
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt()
}

/// Smooth U/J lower arc centered at (cx, cy) with radius r, spanning lower half (y >= cy)
/// with left tip ending smoothly around x = cx - r * 0.92.
fn sd_j_arc(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let ang = dy.atan2(dx); // 0 is right (+x), +pi/2 is down (+y), pi is left (-x)
    if (0.0..=2.72).contains(&ang) {
        (dx.hypot(dy) - r).abs()
    } else if ang < 0.0 {
        (px - (cx + r)).hypot(py - cy)
    } else {
        let ex = cx + r * 2.72f32.cos();
        let ey = cy + r * 2.72f32.sin();
        (px - ex).hypot(py - ey)
    }
}

fn sd_triangle(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    let e0x = bx - ax;
    let e0y = by - ay;
    let e1x = cx - bx;
    let e1y = cy - by;
    let e2x = ax - cx;
    let e2y = ay - cy;

    let v0x = px - ax;
    let v0y = py - ay;
    let v1x = px - bx;
    let v1y = py - by;
    let v2x = px - cx;
    let v2y = py - cy;

    let pq0 = (v0x - e0x * ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y)).clamp(0.0, 1.0)).powi(2)
        + (v0y - e0y * ((v0x * e0x + v0y * e0y) / (e0x * e0x + e0y * e0y)).clamp(0.0, 1.0)).powi(2);
    let pq1 = (v1x - e1x * ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y)).clamp(0.0, 1.0)).powi(2)
        + (v1y - e1y * ((v1x * e1x + v1y * e1y) / (e1x * e1x + e1y * e1y)).clamp(0.0, 1.0)).powi(2);
    let pq2 = (v2x - e2x * ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y)).clamp(0.0, 1.0)).powi(2)
        + (v2y - e2y * ((v2x * e2x + v2y * e2y) / (e2x * e2x + e2y * e2y)).clamp(0.0, 1.0)).powi(2);

    let s = (e0x * e2y - e0y * e2x).signum();
    let d0 = s * (v0x * e0y - v0y * e0x);
    let d1 = s * (v1x * e1y - v1y * e1x);
    let d2 = s * (v2x * e2y - v2y * e2x);

    let min_pq = pq0.min(pq1).min(pq2).sqrt();
    if d0 > 0.0 && d1 > 0.0 && d2 > 0.0 {
        -min_pq
    } else {
        min_pq
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn sample_logo(u: f32, v: f32) -> [f32; 4] {
    let x = u * 2.0 - 1.0;
    let y = v * 2.0 - 1.0;

    let badge_d = sd_rounded_box(x, y, 0.88, 0.88, 0.28);
    if badge_d > 0.015 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    let diag = ((x + y) * 0.25 + 0.5).clamp(0.0, 1.0);
    let glow = (1.0 - ((x + 0.35).powi(2) + (y + 0.35).powi(2)).sqrt() * 0.72).clamp(0.0, 1.0);
    let mut r = lerp(0.052, 0.092, 1.0 - diag) + glow * 0.04;
    let mut g = lerp(0.080, 0.145, 1.0 - diag) + glow * 0.11;
    let mut b = lerp(0.130, 0.235, 1.0 - diag) + glow * 0.15;

    // Crisp cyan border rim
    if badge_d > -0.068 {
        let rim_t = ((badge_d + 0.068) / 0.068).clamp(0.0, 1.0);
        let rim_alpha = (1.0 - (badge_d / 0.015).max(0.0)).clamp(0.0, 1.0);
        r = lerp(r, 0.133, rim_t * rim_alpha);
        g = lerp(g, 0.827, rim_t * rim_alpha);
        b = lerp(b, 0.933, rim_t * rim_alpha);
    }

    // Corner viewfinder ticks
    let notch1 = sd_segment(x, y, -0.58, -0.56, -0.40, -0.56)
        .min(sd_segment(x, y, -0.58, -0.56, -0.58, -0.38))
        - 0.024;
    let notch2 = sd_segment(x, y, 0.58, 0.56, 0.40, 0.56)
        .min(sd_segment(x, y, 0.58, 0.56, 0.58, 0.38))
        - 0.024;
    if notch1 < 0.0 || notch2 < 0.0 {
        r = lerp(r, 0.13, 0.55);
        g = lerp(g, 0.78, 0.55);
        b = lerp(b, 0.90, 0.55);
    }

    // Smooth geometric "J" (top bar + vertical stem + smooth circular lower hook)
    let j_top_bar = sd_segment(x, y, -0.14, -0.44, 0.16, -0.44) - 0.09;
    let j_stem = sd_segment(x, y, 0.12, -0.44, 0.12, 0.16) - 0.09;
    let j_arc = sd_j_arc(x, y, -0.14, 0.16, 0.26) - 0.09;
    let j_dist = j_top_bar.min(j_stem).min(j_arc);

    if j_dist < 0.0 {
        let jt = ((-y + 0.52) * 0.95).clamp(0.0, 1.0);
        r = lerp(0.04, 0.45, jt);
        g = lerp(0.73, 0.95, jt);
        b = lerp(0.87, 1.00, jt);
    }

    // Crisp Play Arrow on the right
    let play_d = sd_triangle(x, y, 0.32, -0.22, 0.32, 0.18, 0.64, -0.02) - 0.015;
    if play_d < 0.0 {
        r = 0.96;
        g = 0.99;
        b = 1.00;
    }

    let badge_alpha = if badge_d < 0.0 {
        1.0
    } else {
        (1.0 - badge_d / 0.015).clamp(0.0, 1.0)
    };
    [r, g, b, badge_alpha]
}

pub fn window_icon() -> egui::IconData {
    let size = 64u32;
    egui::IconData {
        rgba: generate_logo_rgba(size),
        width: size,
        height: size,
    }
}

pub fn load_toolbar_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let size = 64usize;
    let rgba = generate_logo_rgba(size as u32);
    let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &rgba);
    ctx.load_texture("jinwoo_logo", image, egui::TextureOptions::LINEAR)
}
