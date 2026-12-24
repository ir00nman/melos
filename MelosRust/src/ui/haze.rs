use crate::core::now_ms;
use crate::ui::brain::smooth01;
use crate::ui::state::{ImmersionState, PulseState};
use crate::ui::theme::{lerp_c, with_alpha, Look, Palette};
use egui::epaint::{Mesh, Vertex};
use egui::{Color32, Pos2, Rect, Shape};

const SEGMENTS: usize = 96;

/// Спокойная некрутящаяся дымка по периметру Мозга или обложки.
/// Без вращающихся 3D-рёбер, прожекторных лучей и стробоскопических полос.
pub struct PerimeterHaze {
    env: f32,
    afterglow: f32,
    last_track_id: String,
    last_beat_at: i64,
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
            last_beat_at: 0,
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
        self.last_beat_at = 0;
    }

    /// Строит плавное радиальное кольцо-дымку вокруг силуэта Мозга (или обложки).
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
        dt: f32,
    ) -> Shape {
        let dt = dt.clamp(0.001, 0.1);
        let now = now_ms();

        if track_id != self.last_track_id.as_str() {
            self.last_track_id = track_id.to_string();
            self.afterglow = 0.0;
            self.last_beat_at = 0;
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
        let rate = if target > self.env { 3.6 } else { 2.2 };
        self.env += (target - self.env) * (1.0 - (-dt * rate).exp());
        if target == 0.0 && self.env < 0.002 {
            self.env = 0.0;
        }
        if !valid || self.env <= 0.002 {
            self.afterglow = 0.0;
            return Shape::Noop;
        }

        // Медленное дыхание в такт на месте — без вращения и без мельтешения
        let beat_hit = pulse.punch(now).clamp(0.0, 1.0);
        if pulse.kick_at > self.last_beat_at && now - pulse.kick_at < 200 {
            self.last_beat_at = pulse.kick_at;
        }
        let target_glow = beat_hit
            .max(imm.drop_level.clamp(0.0, 1.0) * 0.72)
            .clamp(0.0, 1.0);
        if target_glow > self.afterglow {
            self.afterglow += (target_glow - self.afterglow) * (1.0 - (-dt * 8.0).exp());
        } else {
            self.afterglow *= (-dt / 1.15).exp();
        }
        if self.afterglow < 0.002 {
            self.afterglow = 0.0;
        }

        let center = imm.resolved_brain_center(win_rect, look.brain);
        let imm_ease = smooth01(imm.depth);
        let base_r = if look.brain {
            let imm_scale = 1.0 + 0.08 * imm_ease * (0.35 + 0.65 * imm.drop_level);
            w.min(h * 0.92) * 0.36 * 1.12 * imm_scale
        } else {
            let cover_sz = (w * 0.32).clamp(172.0, 272.0) * (1.0 + 0.06 * imm.drop_level);
            cover_sz * 0.62
        };

        let fxb = p.fx_boost();
        let fx_mul = if fxb >= 0.0 {
            1.0 + 0.55 * fxb
        } else {
            1.0 + 0.70 * fxb
        };
        let theme_k = if p.dark { 1.0 } else { 0.72 };
        let calm_k = 1.0 - 0.45 * pulse.st_calm.clamp(0.0, 1.0);
        let alpha_cap = if p.dark { 0.16 } else { 0.12 };
        let peak_a = ((0.038 + 0.068 * self.afterglow) * fx_mul * calm_k * theme_k * self.env)
            .clamp(0.0, alpha_cap);
        if peak_a <= 0.002 {
            return Shape::Noop;
        }

        let c_primary = if p.covered {
            p.glow
        } else if p.dark {
            Color32::from_rgb(0xC8, 0xCE, 0xDA)
        } else {
            Color32::from_rgb(0xB8, 0xC2, 0xD4)
        };
        let c_secondary = if p.covered { p.glow2 } else { c_primary };

        let spread = 1.0 + 0.09 * self.afterglow;
        let radii = [
            base_r * 0.68,
            base_r * 0.90,
            base_r * 1.04 * spread,
            base_r * 1.24 * spread,
            base_r * 1.56 * spread,
        ];
        let bells = [0.0_f32, 0.42, 1.0, 0.36, 0.0];
        let mut mesh = Mesh::default();
        mesh.vertices.reserve(SEGMENTS * radii.len());
        mesh.indices.reserve(SEGMENTS * (radii.len() - 1) * 6);

        let lyrics_left = imm.layout_left;
        for (ri, &r) in radii.iter().enumerate() {
            let bell = bells[ri];
            for si in 0..SEGMENTS {
                let ang = (si as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
                let (s, c) = ang.sin_cos();
                let pos = Pos2::new(center.x + c * r, center.y + s * r);
                let col = if bell <= 0.0 {
                    Color32::TRANSPARENT
                } else {
                    // Статичный мягкий градиент по окружности (без вращения)
                    let blend = 0.5 + 0.5 * c;
                    let tint = lerp_c(c_primary, c_secondary, blend * 0.65);
                    let atten = lyrics_alpha_atten(pos.x, win_rect, lyrics_left);
                    with_alpha(tint, (peak_a * bell * atten).clamp(0.0, alpha_cap))
                };
                mesh.vertices.push(Vertex {
                    pos,
                    uv: Pos2::ZERO,
                    color: col,
                });
            }
        }

        let n_seg = SEGMENTS as u32;
        for ri in 0..(radii.len() - 1) as u32 {
            let r0 = ri * n_seg;
            let r1 = (ri + 1) * n_seg;
            for si in 0..n_seg {
                let next = (si + 1) % n_seg;
                let a = r0 + si;
                let b = r0 + next;
                let c = r1 + si;
                let d = r1 + next;
                mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
            }
        }

        Shape::mesh(mesh)
    }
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

    #[test]
    fn perimeter_haze_is_symmetric_non_rotating_and_bounded() {
        let mut haze = PerimeterHaze::new();
        let look = Look {
            theme: ThemeMode::Dark,
            accent: Accent::Blue,
            motion: true,
            contrast: 0,
            fx_brightness: 3,
            brain: true,
            immersion: true,
            fullscreen_click_exit: true,
            perimeter_haze: true,
            preferred_service: "ynd".to_string(),
            sidebar_collapsed: false,
            pinned_services: Vec::new(),
            sync_shift_ms: 0,
            cover_color: None,
            cover_palette: Vec::new(),
        };
        let p = PaletteAnimator::new().update(&look, true, 0.016);
        let pulse = PulseState::new();
        let mut imm = ImmersionState::new();
        imm.depth = 1.0;
        let win = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut s = Shape::Noop;
        for _ in 0..40 {
            s = haze.build(win, &p, &look, &pulse, &imm, "t1", true, 0.05);
        }
        let Shape::Mesh(mesh) = s else {
            panic!("expected mesh shape when haze is enabled and playing");
        };
        assert_eq!(mesh.vertices.len(), SEGMENTS * 5);
        // Внутренний и внешний ободы строго прозрачны
        for si in 0..SEGMENTS {
            assert_eq!(mesh.vertices[si].color.a(), 0);
            assert_eq!(mesh.vertices[SEGMENTS * 4 + si].color.a(), 0);
        }
        // Повторный кадр без ударов даёт ту же самую геометрию (ничего не вращается)
        let s2 = haze.build(win, &p, &look, &pulse, &imm, "t1", true, 0.25);
        let Shape::Mesh(mesh2) = s2 else {
            panic!("expected mesh shape");
        };
        for i in 0..mesh.vertices.len() {
            assert!((mesh.vertices[i].pos.x - mesh2.vertices[i].pos.x).abs() < 0.01);
            assert!((mesh.vertices[i].pos.y - mesh2.vertices[i].pos.y).abs() < 0.01);
        }
    }
}
