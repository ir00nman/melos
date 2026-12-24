use crate::ui::brain::{smooth01, BrainEdgeView};
use crate::ui::state::{ImmersionState, PulseState};
use crate::ui::theme::{lerp_c, with_alpha, Look, Palette};
use crate::core::now_ms;
use egui::epaint::{Mesh, Vertex};
use egui::{Color32, Pos2, Rect, Shape, Vec2};

const MAX_MITER: f32 = 2.1;

/// Мягкая дымка точно вдоль внешних граней 3D-икосаэдра Мозга (или периметра обложки).
///
/// Исправлены старые баги ленточной дымки:
/// 1) Вместо 30 отдельных прямоугольников с двойной альфой на углах строится единая сшитая
///    замкнутая лента по 2D выпуклому контуру внешних вершин — нет пересечений, ушей и скачков.
/// 2) Внешняя нормаль строго ориентирована наружу от обхода против часовой стрелки (без 180° флипа).
/// 3) Внутренние рёбра, ушедшие вглубь силуэта, не мигают; отдельная мягкая аура добавляется
///    только к реально отрывающимся или подсвеченным внешним рёбрам.
pub struct PerimeterHaze {
    env: f32,
    afterglow: f32,
    last_track_id: String,
    hull: Vec<Pos2>,
}

impl Default for PerimeterHaze {
    fn default() -> Self {
        Self::new()
    }
}

impl PerimeterHaze {
    pub fn new() -> Self {
        Self {
            env: 0.0,
            afterglow: 0.0,
            last_track_id: String::new(),
            hull: Vec::with_capacity(24),
        }
    }

    pub fn is_active(&self, look: &Look) -> bool {
        look.perimeter_haze || self.env > 0.002
    }

    pub fn is_fading(&self) -> bool {
        self.env > 0.002
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.afterglow = 0.0;
    }

    /// Строит плавную дымку вдоль реальных внешних граней Мозга или квадрата обложки.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        win_rect: Rect,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        imm: &ImmersionState,
        track_id: &str,
        playing: bool,
        outer_verts: &[Pos2],
        outer_edges: &[BrainEdgeView],
        dt: f32,
    ) -> Shape {
        let dt = dt.clamp(0.001, 0.1);
        let now = now_ms();

        if track_id != self.last_track_id.as_str() {
            self.last_track_id = track_id.to_string();
            self.afterglow = 0.0;
        }

        if !look.motion {
            self.reset();
            return Shape::Noop;
        }

        let w = win_rect.width();
        let h = win_rect.height();
        let valid = w > 1.0 && h > 1.0 && win_rect.is_finite();
        let target = if look.perimeter_haze && playing && valid {
            1.0 - 0.65 * pulse.outro.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rate = if target > self.env { 3.8 } else { 2.2 };
        self.env += (target - self.env) * (1.0 - (-dt * rate).exp());
        if target == 0.0 && self.env < 0.002 {
            self.env = 0.0;
        }
        if !valid || self.env <= 0.002 {
            self.afterglow = 0.0;
            return Shape::Noop;
        }

        let beat_hit = pulse.punch(now).clamp(0.0, 1.0);
        let target_glow = beat_hit
            .max(imm.drop_level.clamp(0.0, 1.0) * 0.78)
            .clamp(0.0, 1.0);
        if target_glow > self.afterglow {
            self.afterglow += (target_glow - self.afterglow) * (1.0 - (-dt * 9.0).exp());
        } else {
            self.afterglow *= (-dt / 1.25).exp();
        }
        if self.afterglow < 0.002 {
            self.afterglow = 0.0;
        }

        let center = imm.resolved_brain_center(win_rect, look.brain);
        let fxb = p.fx_boost();
        let fx_mul = if fxb >= 0.0 {
            1.0 + 0.60 * fxb
        } else {
            1.0 + 0.70 * fxb
        };
        let theme_k = if p.dark { 1.0 } else { 0.52 };
        let calm_k = 1.0 - 0.45 * pulse.st_calm.clamp(0.0, 1.0);
        let alpha_cap = if p.dark { 0.11 } else { 0.06 };
        let peak_a = ((0.024 + 0.056 * self.afterglow) * fx_mul * calm_k * theme_k * self.env)
            .clamp(0.0, alpha_cap);
        if peak_a <= 0.002 {
            return Shape::Noop;
        }

        let c_primary = if p.covered {
            p.glow
        } else if p.dark {
            Color32::from_rgb(0xC8, 0xCE, 0xDA)
        } else {
            Color32::from_rgb(0xB4, 0xBE, 0xD0)
        };
        let c_secondary = if p.covered { p.glow2 } else { c_primary };

        let in_pad = 16.0 + 8.0 * self.afterglow;
        let out_pad = 36.0 + 28.0 * self.afterglow;
        let lyrics_left = imm.layout_left;

        // Строим замкнутый внешний полигон (выпуклая оболочка внешних вершин Мозга или квадрат обложки)
        self.hull.clear();
        if look.brain {
            if outer_verts.len() >= 3 {
                convex_hull_ccw(outer_verts, &mut self.hull);
            }
        } else {
            let cover_sz = (w * 0.32).clamp(172.0, 272.0) * (1.0 + 0.06 * imm.drop_level);
            let hs = cover_sz * 0.5;
            self.hull.extend_from_slice(&[
                Pos2::new(center.x - hs, center.y - hs),
                Pos2::new(center.x + hs, center.y - hs),
                Pos2::new(center.x + hs, center.y + hs),
                Pos2::new(center.x - hs, center.y + hs),
            ]);
            // Экранные координаты Y вниз — проверяем ориентацию внутри append_closed_hull_haze
        }

        let mut mesh = Mesh::default();
        if self.hull.len() >= 3 {
            append_closed_hull_haze(
                &mut mesh,
                &self.hull,
                center,
                c_primary,
                c_secondary,
                peak_a,
                alpha_cap,
                in_pad,
                out_pad,
                win_rect,
                lyrics_left,
            );
        }

        // Дополнительная деликатная аура только на отрывающихся / ярко подсвеченных внешних рёбрах
        if look.brain && !outer_edges.is_empty() {
            let max_r = outer_edges
                .iter()
                .map(|e| (e.mid - center).length())
                .fold(1.0_f32, f32::max);
            for e in outer_edges {
                let active = (e.disp.clamp(0.0, 1.0) * 1.4).max(e.glow.clamp(0.0, 1.0));
                if active <= 0.22 {
                    continue;
                }
                let r_norm = ((e.mid - center).length() / max_r).clamp(0.0, 1.0);
                let rim_k = smooth01((r_norm - 0.58) / 0.28);
                let a = (peak_a * 0.65 * (active - 0.22) * rim_k).clamp(0.0, alpha_cap * 0.72);
                if a <= 0.002 {
                    continue;
                }
                let blend = (0.5 + 0.5 * ((e.mid.x - center.x) / max_r).clamp(-1.0, 1.0)) * 0.65;
                let tint = lerp_c(c_primary, c_secondary, blend);
                append_tapered_edge_aura(
                    &mut mesh,
                    e,
                    center,
                    tint,
                    a,
                    alpha_cap,
                    in_pad * 0.65,
                    out_pad * 0.72,
                    win_rect,
                    lyrics_left,
                );
            }
        }

        if mesh.indices.is_empty() {
            Shape::Noop
        } else {
            Shape::mesh(mesh)
        }
    }
}

/// Строит замкнутую сшитую 5-слойную ленту-дымку точно вдоль рёбер выпуклого полигона (без перекрытий).
#[allow(clippy::too_many_arguments)]
fn append_closed_hull_haze(
    mesh: &mut Mesh,
    hull: &[Pos2],
    center: Pos2,
    c_primary: Color32,
    c_secondary: Color32,
    alpha: f32,
    alpha_cap: f32,
    in_pad: f32,
    out_pad: f32,
    win_rect: Rect,
    layout_left: f32,
) {
    let n = hull.len();
    if n < 3 {
        return;
    }
    // Вычисляем внешние нормали каждого ребра, ориентируя строго ОТ центра полигона
    let mut edge_normals: Vec<Vec2> = Vec::with_capacity(n);
    let mut max_r = 1.0_f32;
    for i in 0..n {
        let a = hull[i];
        let b = hull[(i + 1) % n];
        let ev = b - a;
        let len = ev.length();
        let norm = if len > 1e-4 {
            let mut nn = Vec2::new(-ev.y, ev.x) / len;
            let mid = Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            if nn.dot(mid - center) < 0.0 {
                nn = -nn;
            }
            nn
        } else {
            Vec2::new(0.0, -1.0)
        };
        max_r = max_r.max((a - center).length());
        edge_normals.push(norm);
    }

    let n_stops = [-in_pad, -in_pad * 0.44, 0.0, out_pad * 0.40, out_pad];
    let n_bell = [0.0_f32, 0.46, 1.0, 0.42, 0.0];
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(n * n_stops.len());
    mesh.indices.reserve(n * (n_stops.len() - 1) * 6);

    for i in 0..n {
        let v = hull[i];
        let n_prev = edge_normals[(i + n - 1) % n];
        let n_next = edge_normals[i];
        let mut miter = n_prev + n_next;
        let ml = miter.length();
        if ml > 1e-4 {
            miter /= ml;
            let denom = miter.dot(n_next).abs().max(1.0 / MAX_MITER);
            miter *= (1.0 / denom).min(MAX_MITER);
        } else {
            miter = n_next;
        }
        let blend = (0.5 + 0.5 * ((v.x - center.x) / max_r).clamp(-1.0, 1.0)) * 0.65;
        let tint = lerp_c(c_primary, c_secondary, blend);
        for (ri, &off) in n_stops.iter().enumerate() {
            let pos = v + miter * off;
            let col = if n_bell[ri] <= 0.0 {
                Color32::TRANSPARENT
            } else {
                let atten = lyrics_alpha_atten(pos.x, win_rect, layout_left);
                with_alpha(tint, (alpha * n_bell[ri] * atten).clamp(0.0, alpha_cap))
            };
            mesh.vertices.push(Vertex {
                pos,
                uv: Pos2::ZERO,
                color: col,
            });
        }
    }

    let rings = n_stops.len() as u32;
    for i in 0..n as u32 {
        let next_i = (i + 1) % n as u32;
        for r in 0..(rings - 1) {
            let a = base + i * rings + r;
            let b = base + next_i * rings + r;
            let c = a + 1;
            let d = b + 1;
            mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
    }
}

/// Мягкая сужающаяся к концам аура вдоль одного активного внешнего ребра (без торчащих «ушей»).
#[allow(clippy::too_many_arguments)]
fn append_tapered_edge_aura(
    mesh: &mut Mesh,
    e: &BrainEdgeView,
    center: Pos2,
    color: Color32,
    alpha: f32,
    alpha_cap: f32,
    in_pad: f32,
    out_pad: f32,
    win_rect: Rect,
    layout_left: f32,
) {
    let ev = e.p1 - e.p0;
    let len = ev.length();
    if len < 8.0 || !e.p0.is_finite() || !e.p1.is_finite() {
        return;
    }
    let dir = ev / len;
    let mut n_out = Vec2::new(-dir.y, dir.x);
    if n_out.dot(e.mid - center) < 0.0 {
        n_out = -n_out;
    }
    let half = len * 0.5;
    let end_pad = (len * 0.14).clamp(4.0, 12.0);
    let t_stops = [-(half + end_pad), -half * 0.72, 0.0, half * 0.72, half + end_pad];
    let t_bell = [0.0_f32, 0.78, 1.0, 0.78, 0.0];
    let n_stops = [-in_pad, 0.0, out_pad];
    let n_bell = [0.0_f32, 1.0, 0.0];

    let base = mesh.vertices.len() as u32;
    for (ni, &n_off) in n_stops.iter().enumerate() {
        for (ti, &t_off) in t_stops.iter().enumerate() {
            let pos = e.mid + dir * t_off + n_out * n_off;
            let b = n_bell[ni] * t_bell[ti];
            let col = if b <= 0.0 {
                Color32::TRANSPARENT
            } else {
                let atten = lyrics_alpha_atten(pos.x, win_rect, layout_left);
                with_alpha(color, (alpha * b * atten).clamp(0.0, alpha_cap))
            };
            mesh.vertices.push(Vertex {
                pos,
                uv: Pos2::ZERO,
                color: col,
            });
        }
    }
    for ni in 0..2u32 {
        for ti in 0..4u32 {
            let a = base + ni * 5 + ti;
            let b = a + 1;
            let c = a + 5;
            let d = c + 1;
            mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
    }
}

/// Выпуклая оболочка (Andrew's monotone chain) для множества 2D-вершин внешней сферы Brain.
fn convex_hull_ccw(pts: &[Pos2], out: &mut Vec<Pos2>) {
    let mut sorted: Vec<Pos2> = pts.iter().copied().filter(|p| p.is_finite()).collect();
    if sorted.len() < 3 {
        return;
    }
    sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
    sorted.dedup_by(|a, b| (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5);
    if sorted.len() < 3 {
        return;
    }
    let cross = |o: Pos2, a: Pos2, b: Pos2| (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
    let mut lower = Vec::with_capacity(sorted.len());
    for &p in &sorted {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper = Vec::with_capacity(sorted.len());
    for &p in sorted.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    out.extend(lower);
    out.extend(upper);
}

/// Плавно приглушает дымку в правой половине экрана, когда там показаны титры.
fn lyrics_alpha_atten(x: f32, win_rect: Rect, layout_left: f32) -> f32 {
    if layout_left <= 0.01 || win_rect.width() <= 1.0 {
        return 1.0;
    }
    let u = ((x - win_rect.left()) / win_rect.width()).clamp(0.0, 1.0);
    let fade = smooth01((u - 0.44) / 0.20);
    1.0 - fade * 0.68 * layout_left.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{Accent, PaletteAnimator, ThemeMode};

    fn test_look(brain: bool) -> Look {
        Look {
            theme: ThemeMode::Dark,
            accent: Accent::Blue,
            motion: true,
            contrast: 0,
            fx_brightness: 3,
            brain,
            immersion: true,
            fullscreen_click_exit: true,
            perimeter_haze: true,
            preferred_service: "ynd".to_string(),
            sidebar_collapsed: false,
            pinned_services: Vec::new(),
            sync_shift_ms: 0,
            cover_color: None,
            cover_palette: Vec::new(),
        }
    }

    #[test]
    fn hull_edge_haze_welds_outer_polygon_without_spikes_or_opaque_edges() {
        let mut haze = PerimeterHaze::new();
        let look = test_look(true);
        let p = PaletteAnimator::new().update(&look, true, 0.016);
        let pulse = PulseState::new();
        let mut imm = ImmersionState::new();
        imm.depth = 1.0;
        let win = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let center = Pos2::new(640.0, 345.0);
        // Шестиугольник внешних вершин + пара внутренних точек (внутренние должны отсеяться оболочкой)
        let mut verts: Vec<Pos2> = (0..6)
            .map(|i| {
                let a = i as f32 * std::f32::consts::TAU / 6.0;
                Pos2::new(center.x + a.cos() * 200.0, center.y + a.sin() * 200.0)
            })
            .collect();
        verts.push(Pos2::new(center.x + 20.0, center.y - 10.0));
        verts.push(Pos2::new(center.x - 30.0, center.y + 15.0));

        let mut shape = Shape::Noop;
        for _ in 0..40 {
            shape = haze.build(win, &p, &look, &pulse, &imm, "t1", true, &verts, &[], 0.05);
        }
        let Shape::Mesh(mesh) = shape else {
            panic!("expected mesh shape");
        };
        assert_eq!(mesh.vertices.len(), 6 * 5);
        // Внутренний и внешний ободы строго прозрачны, координаты конечны и без «выстрелов»
        for i in 0..6 {
            assert_eq!(mesh.vertices[i * 5].color.a(), 0);
            assert_eq!(mesh.vertices[i * 5 + 4].color.a(), 0);
            for r in 0..5 {
                let v = mesh.vertices[i * 5 + r];
                assert!(v.pos.is_finite());
                assert!((v.pos - center).length() < 320.0);
            }
        }
    }

    #[test]
    fn active_outer_edge_aura_stays_bounded() {
        let mut haze = PerimeterHaze::new();
        let look = test_look(true);
        let p = PaletteAnimator::new().update(&look, true, 0.016);
        let pulse = PulseState::new();
        let mut imm = ImmersionState::new();
        imm.depth = 1.0;
        let win = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let p0 = Pos2::new(480.0, 200.0);
        let p1 = Pos2::new(620.0, 180.0);
        let edge = BrainEdgeView {
            p0,
            p1,
            mid: Pos2::new(550.0, 190.0),
            glow: 0.9,
            disp: 0.5,
        };
        let mut shape = Shape::Noop;
        for _ in 0..30 {
            shape = haze.build(win, &p, &look, &pulse, &imm, "t2", true, &[p0, p1, Pos2::new(550.0, 480.0)], &[edge], 0.05);
        }
        let Shape::Mesh(mesh) = shape else {
            panic!("expected mesh shape");
        };
        assert!(mesh.vertices.len() > 15);
        for v in &mesh.vertices {
            assert!(v.pos.is_finite());
            assert!(v.color.a() <= 30, "alpha exceeded cap: {}", v.color.a());
        }
    }
}
