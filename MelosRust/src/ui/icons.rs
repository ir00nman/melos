use egui::{Color32, ColorImage, Context, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ic {
    Play,
    Pause,
    Next,
    Prev,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartOn,
    Dislike,
    DislikeOn,
    Search,
    Gear,
    Plus,
    X,
    Left,
    Right,
    Home,
    Clock,
    Download,
    Queue,
    Lyrics,
    Moon,
    ChevronDown,
    Eq,
    Volume,
    Mute,
    Folder,
    Wave,
    Radio,
    Chip,
    Disc,
    User,
    List,
    Note,
    Link,
    Share,
    PlayNext,
    More,
    Refresh,
    Speed,
    Check,
    Shield,
    Hex,
    Pin,
    Sidebar,
    MelosLogo,
    ArrowUpTop,
    ArrowDownBottom,
    Grip,
}

pub struct IconAtlas {
    icons: HashMap<Ic, TextureHandle>,
    logos: HashMap<&'static str, TextureHandle>,
    cover_glow_a: Option<TextureHandle>,
    cover_glow_b: Option<TextureHandle>,
    cover_patterns: HashMap<u8, TextureHandle>,
    cover_heart: Option<TextureHandle>,
}

impl IconAtlas {
    pub fn new() -> Self {
        Self {
            icons: HashMap::new(),
            logos: HashMap::new(),
            cover_glow_a: None,
            cover_glow_b: None,
            cover_patterns: HashMap::new(),
            cover_heart: None,
        }
    }

    pub fn has_logo(&self, id: &str) -> bool {
        matches!(id, "ynd" | "ytm" | "sc" | "vk" | "spotify")
    }

    pub fn get_icon(&mut self, ctx: &Context, id: Ic) -> &TextureHandle {
        self.icons.entry(id).or_insert_with(|| {
            let svg = icon_svg(id);
            let px = if id == Ic::HeartOn { 192 } else { 64 };
            rasterize_svg(ctx, &format!("ic_{id:?}"), &svg, px)
        })
    }

    pub fn get_logo(&mut self, ctx: &Context, service_id: &str) -> Option<&TextureHandle> {
        let key: &'static str = match service_id {
            "ynd" => "ynd",
            "ytm" => "ytm",
            "sc" => "sc",
            "vk" => "vk",
            "spotify" => "spotify",
            _ => return None,
        };
        Some(self.logos.entry(key).or_insert_with(|| {
            let svg = service_logo_svg(key);
            rasterize_svg(ctx, &format!("logo_{key}"), svg, 64)
        }))
    }

    pub fn paint_icon(
        &mut self,
        ctx: &Context,
        painter: &egui::Painter,
        center: Pos2,
        size: f32,
        id: Ic,
        tint: Color32,
    ) {
        let tex = self.get_icon(ctx, id);
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
    }

    pub fn paint_logo(
        &mut self,
        ctx: &Context,
        painter: &egui::Painter,
        center: Pos2,
        size: f32,
        service_id: &str,
        alpha: f32,
    ) -> bool {
        let Some(tex) = self.get_logo(ctx, service_id) else {
            return false;
        };
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        let av = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = Color32::from_rgba_premultiplied(av, av, av, av);
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
        true
    }

    pub fn cover_placeholder_textures(
        &mut self,
        ctx: &Context,
        fallback: Ic,
    ) -> (egui::TextureId, egui::TextureId, egui::TextureId) {
        let kind: u8 = match fallback {
            Ic::Note => 0,
            Ic::Disc => 1,
            Ic::List => 2,
            Ic::Wave | Ic::Radio => 3,
            Ic::User => 4,
            Ic::Heart | Ic::HeartOn => 6,
            _ => 5,
        };
        let glow_a = self.cover_glow_a.get_or_insert_with(|| {
            let img = build_cover_glow_image(128, 0.24, 0.22, 0.92, 1.85);
            ctx.load_texture("cover_glow_a", img, TextureOptions::LINEAR)
        });
        let glow_b = self.cover_glow_b.get_or_insert_with(|| {
            let img = build_cover_glow_image(128, 0.80, 0.82, 0.85, 2.0);
            ctx.load_texture("cover_glow_b", img, TextureOptions::LINEAR)
        });
        let pat = self.cover_patterns.entry(kind).or_insert_with(|| {
            let img = build_cover_pattern_image(kind, 256);
            ctx.load_texture(format!("cover_pat_{kind}"), img, TextureOptions::LINEAR)
        });
        (glow_a.id(), glow_b.id(), pat.id())
    }

    pub fn cover_heart_texture(&mut self, ctx: &Context) -> egui::TextureId {
        let tex = self.cover_heart.get_or_insert_with(|| {
            let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="4.3 5.23 15.4 15.4" width="384" height="384"><path d="M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.3a4.3 4.3 0 0 1 7.5 2.5C19.5 15.4 12 20 12 20z" fill="#FFFFFF"/></svg>"##;
            rasterize_svg(ctx, "cover_heart_full", svg, 384)
        });
        tex.id()
    }
}

pub fn build_cover_glow_image(
    sz: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    power: f32,
) -> ColorImage {
    let mut pixels = Vec::with_capacity(sz * sz);
    let inv = 1.0 / sz.max(1) as f32;
    let rad = radius.max(0.01);
    for y in 0..sz {
        let v = (y as f32 + 0.5) * inv;
        for x in 0..sz {
            let u = (x as f32 + 0.5) * inv;
            let d = ((u - cx).hypot(v - cy) / rad).clamp(0.0, 1.0);
            let a = (1.0 - d).powf(power);
            let av = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels.push(Color32::from_rgba_premultiplied(av, av, av, av));
        }
    }
    ColorImage {
        size: [sz, sz],
        pixels,
    }
}

#[inline]
fn smooth_dot(dist: f32, rad: f32, aa: f32) -> f32 {
    let t = ((rad + aa - dist) / (2.0 * aa)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn smooth_ring(r: f32, target: f32, half_w: f32, aa: f32) -> f32 {
    smooth_dot((r - target).abs(), half_w, aa)
}

pub fn build_cover_pattern_image(kind: u8, sz: usize) -> ColorImage {
    let mut pixels = Vec::with_capacity(sz * sz);
    let inv = 1.0 / sz.max(1) as f32;
    let aa = inv * 1.35;
    let eq_heights = [0.38_f32, 0.62, 0.48, 0.80, 0.56, 0.72, 0.44, 0.64, 0.34];

    for y in 0..sz {
        let v = (y as f32 + 0.5) * inv;
        let dy = v - 0.5;
        for x in 0..sz {
            let u = (x as f32 + 0.5) * inv;
            let dx = u - 0.5;
            let r = dx.hypot(dy);
            let angle = dy.atan2(dx);

            let diag = (1.0 - (u + v) * 0.5).clamp(0.0, 1.0);
            let sheen = 0.05 * diag * diag;

            let cf_t = ((r - 0.14) / 0.14).clamp(0.0, 1.0);
            let center_fade = cf_t * cf_t * (3.0 - 2.0 * cf_t);

            let mut pat = 0.0_f32;
            match kind {
                // Track (Ic::Note): Melos dot-matrix field + two concentric dotted orbital rings
                0 => {
                    let cols = 16.0_f32;
                    let gx = (u * cols).floor() + 0.5;
                    let gy = (v * cols).floor() + 0.5;
                    let d = (u - gx / cols).hypot(v - gy / cols);
                    let edge_fade = (1.0 - (r / 0.62).powf(2.2)).clamp(0.0, 1.0);
                    let dot = smooth_dot(d, 0.0085, aa) * 0.32 * edge_fade * center_fade;
                    pat = pat.max(dot);

                    for &(orb_r, n_dots, amp) in &[(0.27_f32, 28_usize, 0.55_f32), (0.39, 40, 0.42)] {
                        if (r - orb_r).abs() < 0.03 {
                            let step = std::f32::consts::TAU / n_dots as f32;
                            let idx = (angle.rem_euclid(std::f32::consts::TAU) / step).round();
                            let a_dot = idx * step;
                            let px = 0.5 + a_dot.cos() * orb_r;
                            let py = 0.5 + a_dot.sin() * orb_r;
                            let od = smooth_dot((u - px).hypot(v - py), 0.0115, aa) * amp;
                            pat = pat.max(od);
                        }
                    }
                }
                // Album (Ic::Disc): minimalist vinyl with fine concentric grooves & specular sheen + corner halftone
                1 => {
                    if (0.20..=0.465).contains(&r) {
                        let wave = 0.5 + 0.5 * ((r - 0.20) * 145.0).cos();
                        let groove = wave.powf(3.0);
                        let spec = 0.32 + 0.68 * (2.0 * angle + 1.1).cos().abs().powf(2.4);
                        pat = pat.max(groove * spec * 0.44);
                    }
                    pat = pat.max(smooth_ring(r, 0.455, 0.0045, aa) * 0.52);
                    pat = pat.max(smooth_ring(r, 0.215, 0.0045, aa) * 0.48);

                    if r > 0.45 {
                        let cols = 12.0_f32;
                        let gx = (u * cols).floor() + 0.5;
                        let gy = (v * cols).floor() + 0.5;
                        let d = (u - gx / cols).hypot(v - gy / cols);
                        let ht = smooth_dot(d, 0.009, aa) * 0.28;
                        pat = pat.max(ht);
                    }
                }
                // Playlist (Ic::List): 9 editorial dot-matrix equalizer columns
                2 => {
                    let n = eq_heights.len();
                    for (i, &h_norm) in eq_heights.iter().enumerate() {
                        let cu = 0.18 + (i as f32 / (n - 1) as f32) * 0.64;
                        if (u - cu).abs() <= 0.036 {
                            let half_h = h_norm * 0.34;
                            let step_y = 0.044_f32;
                            let rows = (half_h / step_y).floor() as i32;
                            let ry = ((v - 0.5) / step_y).round() as i32;
                            if ry.abs() <= rows {
                                let cy_dot = 0.5 + ry as f32 * step_y;
                                let d = (u - cu).hypot(v - cy_dot);
                                let col_fade = 1.0 - (ry.abs() as f32 / (rows.max(1) as f32 + 1.0)) * 0.35;
                                let dot = smooth_dot(d, 0.014, aa) * 0.58 * col_fade * (0.22 + 0.78 * center_fade);
                                pat = pat.max(dot);
                            }
                        }
                    }
                }
                // Radio / Wave (Ic::Wave | Ic::Radio): 3 harmonic sine-wave dot ribbons + subtle resonance rings
                3 => {
                    pat = pat.max(smooth_ring(r, 0.30, 0.0035, aa) * 0.34);
                    pat = pat.max(smooth_ring(r, 0.42, 0.0035, aa) * 0.24);
                    let waves = [
                        (0.085_f32, 2.2_f32, 0.0_f32, 0.62_f32),
                        (0.060, 3.1, 1.35, 0.44),
                        (0.045, 1.7, 2.60, 0.32),
                    ];
                    let cols = 26.0_f32;
                    let gx = ((u - 0.08) / 0.84 * cols).round();
                    if (0.0..=cols).contains(&gx) {
                        let dot_u = 0.08 + gx / cols * 0.84;
                        let env = ((gx / cols) * std::f32::consts::PI).sin();
                        for &(amp, freq, phase, alpha) in &waves {
                            let dot_v = 0.5 + amp * env * (dot_u * std::f32::consts::TAU * freq + phase).sin();
                            let d = (u - dot_u).hypot(v - dot_v);
                            let dot = smooth_dot(d, 0.011, aa) * alpha * (0.25 + 0.75 * center_fade);
                            pat = pat.max(dot);
                        }
                    }
                }
                // Artist (Ic::User): studio spotlight glow + concentric halo rings + radial halftone backdrop
                4 => {
                    let spot_d = (u - 0.5).hypot(v - 0.30);
                    let spot = (1.0 - (spot_d / 0.48).clamp(0.0, 1.0)).powf(2.0) * 0.26;
                    pat = pat.max(spot);
                    for &(hr, alpha) in &[(0.25_f32, 0.46_f32), (0.34, 0.34), (0.43, 0.22)] {
                        pat = pat.max(smooth_ring(r, hr, 0.0035, aa) * alpha);
                    }
                    let cols = 18.0_f32;
                    let gx = (u * cols).floor() + 0.5;
                    let gy = (v * cols).floor() + 0.5;
                    let d = (u - gx / cols).hypot(v - gy / cols);
                    let radial = (1.0 - (r / 0.58).powf(1.8)).clamp(0.0, 1.0);
                    pat = pat.max(smooth_dot(d, 0.0075, aa) * 0.30 * radial * center_fade);
                }
                // Likes (Ic::Heart / Ic::HeartOn): radial dot-matrix aura + concentric rings framing a large open center for the heart
                6 => {
                    for &(hr, alpha) in &[(0.34_f32, 0.34_f32), (0.44, 0.22)] {
                        pat = pat.max(smooth_ring(r, hr, 0.0035, aa) * alpha);
                    }
                    let cols = 16.0_f32;
                    let gx = (u * cols).floor() + 0.5;
                    let gy = (v * cols).floor() + 0.5;
                    let d = (u - gx / cols).hypot(v - gy / cols);
                    let open_t = ((r - 0.24) / 0.12).clamp(0.0, 1.0);
                    let open_fade = open_t * open_t * (3.0 - 2.0 * open_t);
                    let radial = (1.0 - (r / 0.62).powf(2.0)).clamp(0.0, 1.0);
                    pat = pat.max(smooth_dot(d, 0.0085, aa) * 0.32 * radial * open_fade);
                }
                // Folder / Local / Other: architectural dot-matrix lattice + corner frame markers
                _ => {
                    let cols = 14.0_f32;
                    let gx = (u * cols).floor() + 0.5;
                    let gy = (v * cols).floor() + 0.5;
                    let d = (u - gx / cols).hypot(v - gy / cols);
                    let edge_fade = (1.0 - (r / 0.60).powf(2.4)).clamp(0.0, 1.0);
                    pat = pat.max(smooth_dot(d, 0.009, aa) * 0.34 * edge_fade * center_fade);

                    let ax = (u - 0.5).abs();
                    let ay = (v - 0.5).abs();
                    let in_corner_x = (0.26..=0.38).contains(&ax) && (ay - 0.38).abs() < 0.006;
                    let in_corner_y = (0.26..=0.38).contains(&ay) && (ax - 0.38).abs() < 0.006;
                    if in_corner_x || in_corner_y {
                        pat = pat.max(0.46);
                    }
                }
            }

            let out = (pat + sheen).clamp(0.0, 1.0);
            let av = (out * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels.push(Color32::from_rgba_premultiplied(av, av, av, av));
        }
    }

    ColorImage {
        size: [sz, sz],
        pixels,
    }
}

fn rasterize_svg(ctx: &Context, name: &str, svg: &str, px: u32) -> TextureHandle {
    let opt = resvg::usvg::Options::default();
    let img = if let Ok(tree) = resvg::usvg::Tree::from_str(svg, &opt) {
        let mut pixmap = tiny_skia::Pixmap::new(px, px).unwrap();
        let sz = tree.size();
        let sx = px as f32 / sz.width().max(1.0);
        let sy = px as f32 / sz.height().max(1.0);
        let tf = tiny_skia::Transform::from_scale(sx, sy);
        resvg::render(&tree, tf, &mut pixmap.as_mut());
        // tiny-skia уже выдаёт sRGB-преумноженный RGBA — передаём напрямую в ColorImage без гамма-раздутия краёв
        let pixels = pixmap
            .data()
            .chunks_exact(4)
            .map(|ch| Color32::from_rgba_premultiplied(ch[0], ch[1], ch[2], ch[3]))
            .collect();
        ColorImage {
            size: [px as usize, px as usize],
            pixels,
        }
    } else {
        ColorImage::new([px as usize, px as usize], Color32::TRANSPARENT)
    };
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

fn linear_svg(paths: &[&str]) -> String {
    let mut s = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">"##,
    );
    for p in paths {
        if let Some(d) = p.strip_prefix("F:") {
            s.push_str(&format!(r##"<path d="{d}" fill="#FFFFFF"/>"##));
        } else {
            s.push_str(&format!(
                r##"<path d="{p}" fill="none" stroke="#FFFFFF" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"##
            ));
        }
    }
    s.push_str("</svg>");
    s
}

fn icon_svg(id: Ic) -> String {
    match id {
        Ic::MelosLogo => String::from(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024"><path fill="#FFFFFF" fill-rule="evenodd" d="M849.5,469.0 A86.0,86.0 0 0 1 849.5,555.0 L718.0,782.8 A86.0,86.0 0 0 1 643.5,825.8 L380.5,825.8 A86.0,86.0 0 0 1 306.0,782.8 L174.5,555.0 A86.0,86.0 0 0 1 174.5,469.0 L306.0,241.2 A86.0,86.0 0 0 1 380.5,198.2 L643.5,198.2 A86.0,86.0 0 0 1 718.0,241.2 Z M741.3,443.6 A34.0,34.0 0 0 1 800.2,443.6 L829.9,495.0 A34.0,34.0 0 0 1 829.9,529.0 L685.7,778.8 A34.0,34.0 0 0 1 656.2,795.8 L596.9,795.8 A34.0,34.0 0 0 1 567.4,744.8 Z M456.6,744.8 A34.0,34.0 0 0 1 427.1,795.8 L367.8,795.8 A34.0,34.0 0 0 1 338.3,778.8 L194.1,529.0 A34.0,34.0 0 0 1 194.1,495.0 L223.8,443.6 A34.0,34.0 0 0 1 282.7,443.6 Z M338.1,347.6 A34.0,34.0 0 0 1 308.7,296.6 L338.3,245.2 A34.0,34.0 0 0 1 367.8,228.2 L656.2,228.2 A34.0,34.0 0 0 1 685.7,245.2 L715.3,296.6 A34.0,34.0 0 0 1 685.9,347.6 Z M541.4,729.8 A34.0,34.0 0 0 1 482.6,729.8 L308.7,428.6 A34.0,34.0 0 0 1 338.1,377.6 L685.9,377.6 A34.0,34.0 0 0 1 715.3,428.6 Z"/></svg>"##,
        ),
        Ic::Play => linear_svg(&["F:M8 5.5v13a1 1 0 0 0 1.5.86l10.4-6.5a1 1 0 0 0 0-1.72L9.5 4.64A1 1 0 0 0 8 5.5z"]),
        Ic::Pause => linear_svg(&["F:M7 5h3.2v14H7zM13.8 5H17v14h-3.2z"]),
        Ic::Next => linear_svg(&["F:M5 6.2v11.6a.9.9 0 0 0 1.4.75l8.3-5.8a.9.9 0 0 0 0-1.5L6.4 5.45A.9.9 0 0 0 5 6.2z", "M18.5 5.5v13"]),
        Ic::Prev => linear_svg(&["F:M19 6.2v11.6a.9.9 0 0 1-1.4.75l-8.3-5.8a.9.9 0 0 1 0-1.5l8.3-5.8A.9.9 0 0 1 19 6.2z", "M5.5 5.5v13"]),
        Ic::Shuffle => linear_svg(&["M3 7h3.5c4 0 5.5 10 10 10H21", "M3 17h3.5c1.6 0 2.7-1.6 3.6-3.4", "M14 10.4C15 8.6 16 7 17.5 7H21", "M18.5 4.5L21 7l-2.5 2.5", "M18.5 14.5L21 17l-2.5 2.5"]),
        Ic::Repeat => linear_svg(&["M4 11V9a3 3 0 0 1 3-3h12", "M16 3l3 3-3 3", "M20 13v2a3 3 0 0 1-3 3H5", "M8 21l-3-3 3-3"]),
        Ic::RepeatOne => linear_svg(&["M4 11V9a3 3 0 0 1 3-3h12", "M16 3l3 3-3 3", "M20 13v2a3 3 0 0 1-3 3H5", "M8 21l-3-3 3-3", "M11.5 10.5l1-.8v4.6"]),
        Ic::Heart => linear_svg(&["M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.3a4.3 4.3 0 0 1 7.5 2.5C19.5 15.4 12 20 12 20z"]),
        Ic::HeartOn => linear_svg(&["F:M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.3a4.3 4.3 0 0 1 7.5 2.5C19.5 15.4 12 20 12 20z"]),
        // Разбитое сердечко для дизлайка — контур с трещиной и заливка из двух половинок
        Ic::Dislike => linear_svg(&[
            "M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.3a4.3 4.3 0 0 1 7.5 2.5C19.5 15.4 12 20 12 20z",
            "M12 7.3L9.8 11.4L13.9 13.1L12 19.6",
        ]),
        Ic::DislikeOn => linear_svg(&[
            "F:M11.2 19.8C11.2 19.8 4.2 15.4 4.2 9.8A4.3 4.3 0 0 1 11.3 7.1L9.0 11.4L12.7 13.2L11.2 19.8z",
            "F:M12.7 7.1A4.3 4.3 0 0 1 19.8 9.8C19.8 15.4 12.8 19.8 12.8 19.8L14.6 12.6L11.1 10.9L12.7 7.1z",
        ]),
        Ic::Search => linear_svg(&["M10.5 4a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13z", "M15.5 15.5L20 20"]),
        Ic::Gear => linear_svg(&["M12 9.2a2.8 2.8 0 1 1 0 5.6 2.8 2.8 0 0 1 0-5.6z", "M12 5.4a6.6 6.6 0 1 1 0 13.2 6.6 6.6 0 0 1 0-13.2z", "M12 2.6v1.6M12 19.8v1.6M2.6 12h1.6M19.8 12h1.6M5.4 5.4l1.1 1.1M17.5 17.5l1.1 1.1M5.4 18.6l1.1-1.1M17.5 6.5l1.1-1.1"]),
        Ic::Plus => linear_svg(&["M12 5v14M5 12h14"]),
        Ic::X => linear_svg(&["M6 6l12 12M18 6L6 18"]),
        Ic::Left => linear_svg(&["M15 5l-7 7 7 7"]),
        Ic::Right => linear_svg(&["M9 5l7 7-7 7"]),
        Ic::Home => linear_svg(&["M4 10.5L12 4l8 6.5V19a1 1 0 0 1-1 1h-4.5v-5.5h-5V20H5a1 1 0 0 1-1-1z"]),
        Ic::Clock => linear_svg(&["M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17z", "M12 7.5V12l3 2"]),
        Ic::Download => linear_svg(&["M12 4v11", "M7 10.5l5 5 5-5", "M5 19.5h14"]),
        Ic::Queue => linear_svg(&["M4 6h12M4 11h12M4 16h7", "M15.2 14.2v5.6l4.6-2.8z"]),
        Ic::Lyrics => linear_svg(&["M5 6.5h14M5 11h10M5 15.5h12M5 20h6"]),
        Ic::Moon => linear_svg(&["M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"]),
        Ic::ChevronDown => linear_svg(&["M6 9.5l6 6 6-6"]),
        Ic::Eq => linear_svg(&["M6 4v16M12 4v16M18 4v16", "M4 13h4v2.6H4zM10 7h4v2.6h-4zM16 15h4v2.6h-4z"]),
        Ic::Volume => linear_svg(&["M12 5.5v13l-4.5-4H4V9.5h3.5z", "M15.5 9a4 4 0 0 1 0 6", "M18 6.5a7.5 7.5 0 0 1 0 11"]),
        Ic::Mute => linear_svg(&["M12 5.5v13l-4.5-4H4V9.5h3.5z", "M16 9.5l5 5M21 9.5l-5 5"]),
        Ic::Folder => linear_svg(&["M3.5 7a2 2 0 0 1 2-2h4l2 2.2h7a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"]),
        Ic::Wave => linear_svg(&["M2.5 15c2.5-8 5-8 7.5 0s5 8 7.5 0c1-3 2-4.6 4-5"]),
        Ic::Radio => linear_svg(&["M12 12m-1.6 0a1.6 1.6 0 1 0 3.2 0 1.6 1.6 0 1 0-3.2 0", "M8.2 8.2a5.4 5.4 0 0 0 0 7.6M15.8 8.2a5.4 5.4 0 0 1 0 7.6", "M5.3 5.3a9.5 9.5 0 0 0 0 13.4M18.7 5.3a9.5 9.5 0 0 1 0 13.4"]),
        Ic::Chip => linear_svg(&["M6 6h12v12H6z", "M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"]),
        Ic::Disc => linear_svg(&["M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17z", "M12 10a2 2 0 1 1 0 4 2 2 0 0 1 0-4z"]),
        Ic::User => linear_svg(&["M12 4.5a3.8 3.8 0 1 1 0 7.6 3.8 3.8 0 0 1 0-7.6z", "M4.5 20c.8-3.8 3.8-5.6 7.5-5.6s6.7 1.8 7.5 5.6"]),
        Ic::List => linear_svg(&["M8 6.5h12M8 12h12M8 17.5h12", "M5.5 6.5h.01M5.5 12h.01M5.5 17.5h.01"]),
        Ic::Note => linear_svg(&["M9 18V5.5l10-2V16", "M9 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM19 16a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0z"]),
        Ic::Link => linear_svg(&["M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1", "M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"]),
        Ic::Share => linear_svg(&["M5 13v5a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-5", "M16 7.5L12 3.5L8 7.5", "M12 3.5V15"]),
        Ic::PlayNext => linear_svg(&["M4 6h10M4 11h10M4 16h6", "F:M14 13.5v7l6-3.5z"]),
        Ic::More => linear_svg(&["M6.5 12m-1.2 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0", "M12 12m-1.2 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0", "M17.5 12m-1.2 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0"]),
        Ic::Refresh => linear_svg(&["M20 11a8 8 0 1 0-2.4 5.7M20 4v7h-7"]),
        Ic::Speed => linear_svg(&["M4.5 16a8 8 0 1 1 15 0", "M12 13l4-4.5"]),
        Ic::Check => linear_svg(&["M4.5 12.6l5 5L19.5 7"]),
        Ic::Shield => linear_svg(&["M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6z"]),
        Ic::Hex => linear_svg(&["M19.5 12L15.75 18.5H8.25L4.5 12L8.25 5.5H15.75z"]),
        Ic::Pin => linear_svg(&["M9.6 3.5h4.8l-.6 5.6 2.8 2.8H7.4l2.8-2.8-.6-5.6z", "M12 11.9V20.5"]),
        Ic::Sidebar => linear_svg(&["M5.5 4.5h13a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2v-11a2 2 0 0 1 2-2z", "M9.5 4.5v15"]),
        Ic::ArrowUpTop => linear_svg(&["M12 19V5", "M6.5 10.5L12 5L17.5 10.5"]),
        Ic::ArrowDownBottom => linear_svg(&["M12 5v14", "M6.5 13.5L12 19L17.5 13.5"]),
        Ic::Grip => linear_svg(&[
            "F:M9 5.5a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7zM15 5.5a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7zM9 10.65a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7zM15 10.65a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7zM9 15.8a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7zM15 15.8a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 1 0 0-2.7z",
        ]),
    }
}

fn service_logo_svg(id: &str) -> &'static str {
    match id {
        "ynd" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 144 144"><path fill="#110503" d="M41 0h62a41 41 0 0 1 41 41v62a41 41 0 0 1-41 41H41A41 41 0 0 1 0 103V41A41 41 0 0 1 41 0z"/><path fill="#FFEE00" d="m130.863 57.739-.468-2.327-19.788-3.457 11.498-15.557-1.337-1.462-16.913 8.11 2.139-21.54-1.738-.997-10.295 17.418L82.395 12H80.39l2.74 25.064-29.08-23.269-2.474.732 22.396 28.122-44.323-14.76-2.006 2.261L67.22 52.686l-54.618 4.521-.602 3.39 56.757 6.184-47.33 39.157 2.005 2.726 56.356-30.648-11.164 53.983h3.41l21.592-50.792 13.17 39.756 2.34-1.795-5.415-40.42 20.524 23.268 1.337-2.128-15.711-28.853 21.928 8.111.201-2.46-19.655-14.493 18.518-4.454Z"/></svg>"##,
        "sc" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FF5500" d="M6 0h12a6 6 0 0 1 6 6v12a6 6 0 0 1-6 6H6a6 6 0 0 1-6-6V6a6 6 0 0 1 6-6z"/><g transform="translate(3.36 2.8) scale(0.72)"><path fill="#FFFFFF" d="M23.999 14.165c-.052 1.796-1.612 3.169-3.4 3.169h-8.18a.68.68 0 0 1-.675-.683V7.862a.747.747 0 0 1 .452-.724s.75-.513 2.333-.513a5.364 5.364 0 0 1 2.763.755 5.433 5.433 0 0 1 2.57 3.54c.282-.08.574-.121.868-.12.884 0 1.73.358 2.347.992s.948 1.49.922 2.373ZM10.721 8.421c.247 2.98.427 5.697 0 8.672a.264.264 0 0 1-.53 0c-.395-2.946-.22-5.718 0-8.672a.264.264 0 0 1 .53 0ZM9.072 9.448c.285 2.659.37 4.986-.006 7.655a.277.277 0 0 1-.55 0c-.331-2.63-.256-5.020 0-7.655a.277.277 0 0 1 .556 0Zm-1.663-.257c.27 2.726.39 5.171 0 7.904a.266.266 0 0 1-.532 0c-.38-2.69-.257-5.21 0-7.904a.266.266 0 0 1 .532 0Zm-1.647.77a26.108 26.108 0 0 1-.008 7.147.272.272 0 0 1-.542 0 27.955 27.955 0 0 1 0-7.147.275.275 0 0 1 .55 0Zm-1.67 1.769c.421 1.865.228 3.5-.029 5.388a.257.257 0 0 1-.514 0c-.21-1.858-.398-3.549 0-5.389a.272.272 0 0 1 .543 0Zm-1.655-.273c.388 1.897.26 3.508-.01 5.412-.026.28-.514.283-.54 0-.244-1.878-.347-3.54-.01-5.412a.283.283 0 0 1 .56 0Zm-1.668.911c.4 1.268.257 2.292-.026 3.572a.257.257 0 0 1-.514 0c-.241-1.262-.354-2.312-.023-3.572a.283.283 0 0 1 .563 0Z"/></g></svg>"##,
        "vk" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" d="M4 6h16v12H4z"/><path fill="#0077FF" fill-rule="evenodd" d="m9.489.004.729-.003h3.564l.73.003.914.01.433.007.418.011.403.014.388.016.374.021.36.025.345.03.333.033c1.74.196 2.933.616 3.833 1.516.9.9 1.32 2.092 1.516 3.833l.034.333.029.346.025.36.02.373.025.588.012.41.013.644.009.915.004.98-.001 3.313-.003.73-.01.914-.007.433-.011.418-.014.403-.016.388-.021.374-.025.36-.03.345-.033.333c-.196 1.74-.616 2.933-1.516 3.833-.9.9-2.092 1.32-3.833 1.516l-.333.034-.346.029-.36.025-.373.02-.588.025-.41.012-.644.013-.915.009-.98.004-3.313-.001-.73-.003-.914-.01-.433-.007-.418-.011-.403-.014-.388-.016-.374-.021-.36-.025-.345-.03-.333-.033c-1.74-.196-2.933-.616-3.833-1.516-.9-.9-1.32-2.092-1.516-3.833l-.034-.333-.029-.346-.025-.36-.02-.373-.025-.588-.012-.41-.013-.644-.009-.915-.004-.98.001-3.313.003-.73.01-.914.007-.433.011-.418.014-.403.016-.388.021-.374.025-.36.03-.345.033-.333c.196-1.74.616-2.933 1.516-3.833.9-.9 2.092-1.32 3.833-1.516l.333-.034.346-.029.36-.025.373-.02.588-.025.41-.012.644-.013.915-.009ZM6.79 7.3H4.05c.13 6.24 3.25 9.99 8.72 9.99h.31v-3.57c2.01.2 3.53 1.67 4.14 3.57h2.84c-.78-2.84-2.83-4.41-4.11-5.01 1.28-.74 3.08-2.54 3.51-4.98h-2.58c-.56 1.98-2.22 3.78-3.8 3.95V7.3H10.5v6.92c-1.6-.4-3.62-2.34-3.71-6.92Z"/></svg>"##,
        "ytm" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FF0000" d="M6 0h12a6 6 0 0 1 6 6v12a6 6 0 0 1-6 6H6a6 6 0 0 1-6-6V6a6 6 0 0 1 6-6z"/><path fill="#FFFFFF" fill-rule="evenodd" d="M12 4.5a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15zm0 1.4a6.1 6.1 0 1 1 0 12.2 6.1 6.1 0 0 1 0-12.2z"/><path fill="#FFFFFF" d="M10 8.5l6 3.5-6 3.5z"/></svg>"##,
        "spotify" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#1DB954" d="M6 0h12a6 6 0 0 1 6 6v12a6 6 0 0 1-6 6H6a6 6 0 0 1-6-6V6a6 6 0 0 1 6-6z"/><g transform="translate(2.4 2.4) scale(0.8)"><path fill="#FFFFFF" d="M19.1 10.65c-3.85-2.29-10.2-2.5-13.88-1.38a1.12 1.12 0 0 1-.65-2.15c4.23-1.28 11.24-1.03 15.68 1.6a1.12 1.12 0 0 1-1.15 1.93zM17.9 14.08a.94.94 0 0 1-1.29.31c-3.22-1.98-8.13-2.55-11.94-1.4a.94.94 0 1 1-.54-1.8c4.35-1.32 9.77-.68 13.46 1.59.44.27.58.85.31 1.3zM16.51 17.37a.75.75 0 0 1-1.03.25c-2.82-1.72-6.37-2.11-10.55-1.16a.75.75 0 0 1-.33-1.46c4.57-1.04 8.5-.59 11.66 1.34.36.22.47.68.25 1.03z"/></g></svg>"##,
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_placeholder_generators_produce_valid_artwork() {
        let glow = build_cover_glow_image(128, 0.24, 0.22, 0.92, 1.85);
        assert_eq!(glow.size, [128, 128]);
        assert!(glow.pixels.iter().any(|c| c.a() > 200));
        for px in &glow.pixels {
            assert_eq!(px.r(), px.a());
            assert_eq!(px.g(), px.a());
            assert_eq!(px.b(), px.a());
        }

        let mut prev_hashes = Vec::new();
        for kind in 0..=6 {
            let pat = build_cover_pattern_image(kind, 256);
            assert_eq!(pat.size, [256, 256]);
            let non_zero = pat.pixels.iter().filter(|c| c.a() > 10).count();
            assert!(non_zero > 500, "kind {kind} pattern too empty: {non_zero}");
            for px in &pat.pixels {
                assert_eq!(px.r(), px.a());
                assert_eq!(px.g(), px.a());
                assert_eq!(px.b(), px.a());
            }
            let sig: Vec<u8> = pat.pixels.iter().step_by(97).map(|c| c.a()).collect();
            assert!(!prev_hashes.contains(&sig), "kind {kind} duplicate pattern");
            prev_hashes.push(sig);
        }
    }
}
