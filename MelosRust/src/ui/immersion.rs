use crate::audio::player::PLAYER;
use crate::core::model::Track;
use crate::core::now_ms;
use crate::ui::brain::{smooth01, BrainEngine, DotCoverState};
use crate::ui::icons::IconAtlas;
use crate::ui::images::ImageCache;
use crate::ui::state::{ImmersionState, LyricsTracker, PulseState};
use crate::ui::theme::{font_bold, lerp_c, with_alpha, Accent, Look, Palette, FS_DISPLAY};
use egui::epaint::{Mesh, Vertex};
use egui::{Color32, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Ui, Vec2};
use std::sync::Arc;

// ── 3 сменных визуальных образа иммерсивного режима (Аврора, Эхо, Орбита) + Backdrop + CoverGlow + PaletteWave ──

#[derive(Clone, Copy, Default)]
struct CleanRing {
    born: i64,
    dur: f32,
    color_idx: usize,
    strength: f32,
    active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BackdropDotsKey {
    left_px: i32,
    top_px: i32,
    width_px: i32,
    height_px: i32,
    ppp_100: i32,
    base_col: Color32,
}

struct BackdropDotsCache {
    key: BackdropDotsKey,
    cols: usize,
    rows: usize,
    start_x: f32,
    start_y: f32,
    step: f32,
    mesh: Arc<Mesh>,
}

pub struct ImmersionFxState {
    rings: [CleanRing; 4],
    weights: [f32; 3],
    active_mode: usize,
    aurora_turn: usize,
    aurora_glow: [f32; 2],
    last_track_id: String,
    // Значение -1 гарантирует, что самый первый дроп в сессии тоже переключит образ и даст кольцо
    last_drop_seq: i64,
    last_section_at: i64,
    last_down_at: i64,
    last_kick_at: i64,
    orbit_angle: f32,

    // Состояние плавного скролла 5-строчных титров (критически демпфированная пружина)
    lyrics_track_id: String,
    lyrics_scroll: f32,
    lyrics_scroll_vel: f32,
    lyrics_scroll_target: f32,
    lyrics_appear: f32,
    lyrics_was_visible: bool,
    lyrics_cache_key: (String, i32, i32),
    lyrics_galleys: Vec<Arc<egui::Galley>>,
    last_lyrics_rects: Vec<Rect>,

    // CoverGlow + PaletteWave (строго при Accent::Auto)
    last_cover_color: Option<Color32>,
    last_glow_cols: [Color32; 3],
    cover_glow_alpha: f32,
    wave_color: Option<Color32>,
    wave_start: i64,

    // Backdrop: точечная матрица с битовой волной + 3 дрейфующих пятна
    bd_beat_at: i64,
    bd_blob_turn: usize,
    bd_blob_glow: [f32; 3],
    bd_dots_cache: Option<BackdropDotsCache>,
}

impl ImmersionFxState {
    pub fn new() -> Self {
        Self {
            rings: [CleanRing::default(); 4],
            weights: [1.0, 0.0, 0.0],
            active_mode: 0,
            aurora_turn: 0,
            aurora_glow: [0.0, 0.0],
            last_track_id: String::new(),
            last_drop_seq: -1,
            last_section_at: 0,
            last_down_at: 0,
            last_kick_at: 0,
            orbit_angle: 0.0,
            lyrics_track_id: String::new(),
            lyrics_scroll: -1.0,
            lyrics_scroll_vel: 0.0,
            lyrics_scroll_target: -1.0,
            lyrics_appear: 0.0,
            lyrics_was_visible: false,
            lyrics_cache_key: (String::new(), 0, 0),
            lyrics_galleys: Vec::new(),
            last_lyrics_rects: Vec::new(),
            last_cover_color: None,
            last_glow_cols: [Color32::TRANSPARENT; 3],
            cover_glow_alpha: 0.0,
            wave_color: None,
            wave_start: 0,
            bd_beat_at: 0,
            bd_blob_turn: 0,
            bd_blob_glow: [0.0; 3],
            bd_dots_cache: None,
        }
    }

    pub fn clear_inactive(&mut self) {
        for r in &mut self.rings {
            r.active = false;
        }
        self.lyrics_was_visible = false;
        self.lyrics_appear = 0.0;
        self.lyrics_scroll_vel = 0.0;
        self.last_lyrics_rects.clear();
    }

    pub fn is_animating(&self, look: &Look) -> bool {
        let now = now_ms();
        let glow_target = if look.accent == Accent::Auto && !look.cover_palette.is_empty() {
            1.0
        } else {
            0.0
        };
        let beat_wave = now - self.bd_beat_at < 950;
        let lyrics_moving = self.lyrics_was_visible
            && ((self.lyrics_scroll - self.lyrics_scroll_target).abs() > 0.002
                || self.lyrics_scroll_vel.abs() > 0.005
                || self.lyrics_appear < 1.0);
        let active_rings = self
            .rings
            .iter()
            .any(|r| r.active && ((now - r.born) as f32 / 1000.0) < r.dur);
        self.wave_color.is_some()
            || (self.cover_glow_alpha - glow_target).abs() > 0.008
            || (look.motion && beat_wave)
            || active_rings
            || lyrics_moving
    }

    pub fn in_lyrics_hit(&self, pos: Pos2) -> bool {
        self.last_lyrics_rects.iter().any(|r| r.contains(pos))
    }

    fn spawn_ring(&mut self, now: i64, strength: f32, color_idx: usize, dur: f32) {
        let slot = self
            .rings
            .iter()
            .position(|r| !r.active)
            .unwrap_or_else(|| {
                self.rings
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| r.born)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.rings[slot] = CleanRing {
            born: now,
            dur,
            color_idx,
            strength,
            active: true,
        };
    }

    /// Фоновая точечная матрица (Backdrop) + два угловых свечения от обложки (CoverGlow, только при Accent::Auto).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_backdrop_and_glow(
        &mut self,
        ui: &Ui,
        win_rect: Rect,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        imm: &ImmersionState,
        brain: &mut BrainEngine,
        dt: f32,
    ) {
        let dt = dt.clamp(0.001, 0.1);
        let now = now_ms();
        let halo_id = brain.halo_tex(ui.ctx()).id();
        let painter = ui.painter_at(win_rect);
        let playing = PLAYER.status() == crate::audio::engine::DeckStatus::Playing;
        let animate = look.motion && playing && (look.brain || p.covered);
        let w = win_rect.width();
        let h = win_rect.height();

        let auto_cover = look.accent == Accent::Auto && p.covered;
        let target_glow = if auto_cover { 1.0 } else { 0.0 };
        if look.motion {
            self.cover_glow_alpha += (target_glow - self.cover_glow_alpha) * (1.0 - (-dt * 1.4).exp());
        } else {
            self.cover_glow_alpha = target_glow;
        }
        if p.covered {
            self.last_glow_cols = [p.glow, p.glow2, p.glow3];
        }

        // Отслеживаем смену цвета обложки только в режиме Accent::Auto
        if look.accent == Accent::Auto {
            if let Some(cc) = look.cover_color {
                if self.last_cover_color != Some(cc) {
                    if self.last_cover_color.is_some() && look.motion {
                        self.wave_color = Some(cc);
                        self.wave_start = now;
                    }
                    self.last_cover_color = Some(cc);
                }
            } else {
                self.last_cover_color = None;
            }
        } else {
            self.last_cover_color = None;
            self.wave_color = None;
        }

        if pulse.kick_at != self.bd_beat_at && now - pulse.kick_at < 220 {
            self.bd_beat_at = pulse.kick_at;
            self.bd_blob_turn = (self.bd_blob_turn + 1) % 3;
        }

        if self.cover_glow_alpha > 0.01 && self.last_glow_cols[0].a() > 0 {
            let fxb = p.fx_boost();
            let amb_mul = if fxb >= 0.0 { 1.0 + 0.28 * fxb } else { 1.0 + 0.80 * fxb };
            let flash_mul = if fxb >= 0.0 { 1.0 + 1.25 * fxb } else { 1.0 + 1.05 * fxb };
            let time_s = if animate { (now % 10_000_000) as f32 / 1000.0 } else { 0.0 };
            for i in 0..3 {
                let tg = if i == self.bd_blob_turn { 1.0 } else { 0.0 };
                let k = if tg > self.bd_blob_glow[i] {
                    1.0 - (-dt * 4.5).exp()
                } else {
                    1.0 - (-dt * 2.2).exp()
                };
                self.bd_blob_glow[i] += (tg - self.bd_blob_glow[i]) * k;
            }
            // В светлой теме — лёгкая пастельная акварель по алебастровому фону; без зависимости от contrast01()
            let theme_k = if p.dark { 1.0 } else { 0.36 };
            let calm_k = 1.0 - 0.6 * pulse.st_calm;
            let beat_power = if look.motion { pulse.bass * 0.09 * flash_mul } else { 0.0 };
            let blob_r = w.max(h) * 0.60;
            let cols = self.last_glow_cols;
            let base_as = [0.24_f32, 0.19, 0.18];
            let anchors = [
                (0.22 + 0.08 * (time_s * 0.13).sin(), 0.30 + 0.10 * (time_s * 0.11).cos()),
                (0.80 + 0.07 * (time_s * 0.09).cos(), 0.25 + 0.08 * (time_s * 0.15).sin()),
                (0.55 + 0.10 * (time_s * 0.07).sin(), 0.92 + 0.06 * (time_s * 0.12).cos()),
            ];
            let mut m = Mesh::with_texture(halo_id);
            m.vertices.reserve(24);
            m.indices.reserve(54);
            for i in 0..3 {
                let a = ((base_as[i] * amb_mul + beat_power * self.bd_blob_glow[i]) * theme_k * calm_k * self.cover_glow_alpha).clamp(0.0, 0.50);
                if a > 0.003 {
                    add_halo_oct(
                        &mut m,
                        win_rect.left() + w * anchors[i].0,
                        win_rect.top() + h * anchors[i].1,
                        blob_r,
                        with_alpha(cols[i], a),
                    );
                }
            }
            if !m.indices.is_empty() {
                painter.add(Shape::mesh(m));
            }
        }

        // 2) Точечное поле 22 px (точные квадраты по физическим пикселям; статическая сетка кэшируется,
        //    а в иммерсивном полноэкранном режиме волна расходится прямо от центра Мозга)
        if look.brain && w > 1.0 && h > 1.0 {
            let ppp = ui.ctx().pixels_per_point().max(1.0);
            let step = (22.0 * ppp).round() / ppp;
            let imm_d = imm.depth;
            let beat = if look.motion && playing {
                pulse.beat(now)
            } else {
                0.0
            };
            let fxb = p.fx_boost();
            let amb_mul = if fxb >= 0.0 { 1.0 + 0.35 * fxb } else { 1.0 + 0.85 * fxb };
            let wave_mul = 1.0 + 0.95 * fxb;
            let k = if p.dark { 1.0 } else { 0.85 };
            let dot_tint = if p.covered {
                if p.dark {
                    lerp_c(p.txt, p.glow, 0.65)
                } else {
                    lerp_c(p.txt, p.acc, 0.42)
                }
            } else {
                p.txt
            };
            let base_alpha = if p.covered {
                0.048 + 0.024 * imm_d
            } else if p.dark {
                0.036 + 0.018 * imm_d
            } else {
                0.048 + 0.018 * imm_d
            };
            let base_col = with_alpha(dot_tint, base_alpha * amb_mul * k);
            let base_sz = (1.7 * ppp).round().max(1.0) / ppp;
            let snap_px = |v: f32, sz: f32| ((v - sz * 0.5) * ppp).round() / ppp;

            let cache_key = BackdropDotsKey {
                left_px: (win_rect.left() * ppp).round() as i32,
                top_px: (win_rect.top() * ppp).round() as i32,
                width_px: (w * ppp).round() as i32,
                height_px: (h * ppp).round() as i32,
                ppp_100: (ppp * 100.0).round() as i32,
                base_col,
            };
            let rebuild_cache = self
                .bd_dots_cache
                .as_ref()
                .is_none_or(|c| c.key != cache_key);
            if rebuild_cache {
                let start_x = win_rect.left() + step * 0.5;
                let start_y = win_rect.top() + step * 0.5;
                let mut cols = 0usize;
                let mut tx = start_x;
                while tx < win_rect.right() {
                    cols += 1;
                    tx += step;
                }
                let mut rows = 0usize;
                let mut ty = start_y;
                while ty < win_rect.bottom() {
                    rows += 1;
                    ty += step;
                }
                let total = cols * rows;
                let mut base_mesh = Mesh::default();
                base_mesh.vertices.reserve(total * 4);
                base_mesh.indices.reserve(total * 6);
                let mut y = start_y;
                for _ in 0..rows {
                    let y0 = snap_px(y, base_sz);
                    let mut x = start_x;
                    for _ in 0..cols {
                        add_pixel_rect(&mut base_mesh, snap_px(x, base_sz), y0, base_sz, base_col);
                        x += step;
                    }
                    y += step;
                }
                self.bd_dots_cache = Some(BackdropDotsCache {
                    key: cache_key,
                    cols,
                    rows,
                    start_x,
                    start_y,
                    step,
                    mesh: Arc::new(base_mesh),
                });
            }

            if let Some(ref cache) = self.bd_dots_cache {
                if !cache.mesh.indices.is_empty() {
                    // Статическую сетку всегда отдаём без клонирования (0 копий вершин)
                    painter.add(Shape::Mesh(Arc::clone(&cache.mesh)));
                    if beat > 0.01 {
                        let band = 40.0 + 26.0 * imm.drop_level;
                        let (wave_center, travel_r) =
                            backdrop_wave_geometry(win_rect, imm, band);
                        let cx = wave_center.x;
                        let cy = wave_center.y;
                        let front = (1.0 - beat) * travel_r;
                        let outer = front + band;
                        let inner = (front - band).max(0.0);
                        let outer_sq = outer * outer;
                        let inner_sq = inner * inner;
                        let lit_sz = ((1.7 * (1.3 + 0.25 * imm.drop_level + 0.25 * fxb.max(0.0))) * ppp)
                            .round()
                            .max(2.0)
                            / ppp;
                        let lit_col = with_alpha(
                            p.acc,
                            ((0.05 + (0.22 + 0.16 * imm.drop_level) * beat) * wave_mul * k).clamp(0.0, 0.95),
                        );

                        // Рисуем поверх только подсвеченные точки в узком кольце волны (~150 шт вместо 4000)
                        let mut wave_mesh = Mesh::default();
                        let inv_step = 1.0 / cache.step.max(1.0);
                        let row_lo = (((cy - outer - cache.start_y) * inv_step).floor() as isize)
                            .clamp(0, cache.rows.saturating_sub(1) as isize)
                            as usize;
                        let row_hi = (((cy + outer - cache.start_y) * inv_step).ceil() as isize)
                            .clamp(0, cache.rows.saturating_sub(1) as isize)
                            as usize;
                        let col_lo = (((cx - outer - cache.start_x) * inv_step).floor() as isize)
                            .clamp(0, cache.cols.saturating_sub(1) as isize)
                            as usize;
                        let col_hi = (((cx + outer - cache.start_x) * inv_step).ceil() as isize)
                            .clamp(0, cache.cols.saturating_sub(1) as isize)
                            as usize;

                        for row in row_lo..=row_hi {
                            let y = cache.start_y + row as f32 * cache.step;
                            let dy = y - cy;
                            let dy2 = dy * dy;
                            if dy2 > outer_sq {
                                continue;
                            }
                            let y0 = snap_px(y, lit_sz);
                            for col in col_lo..=col_hi {
                                let x = cache.start_x + col as f32 * cache.step;
                                let dx = x - cx;
                                let d2 = dx * dx + dy2;
                                if d2 >= inner_sq && d2 <= outer_sq {
                                    add_pixel_rect(
                                        &mut wave_mesh,
                                        snap_px(x, lit_sz),
                                        y0,
                                        lit_sz,
                                        lit_col,
                                    );
                                }
                            }
                        }
                        if !wave_mesh.indices.is_empty() {
                            painter.add(Shape::mesh(wave_mesh));
                        }
                    }
                }
            }
        }

        if self.cover_glow_alpha > 0.01 && self.last_glow_cols[0].a() > 0 {
            let fxb = p.fx_boost();
            let amb_mul = if fxb >= 0.0 { 1.0 + 0.28 * fxb } else { 1.0 + 0.80 * fxb };
            let light_k = if p.dark { 1.0 } else { 0.38 };
            let a_main = (0.14 * amb_mul * light_k * self.cover_glow_alpha).clamp(0.0, 0.32);
            let a_sec = (0.11 * amb_mul * light_k * self.cover_glow_alpha).clamp(0.0, 0.26);
            let r1 = w.max(h) * 0.86;
            let r2 = r1 * 0.80;
            let mut m = Mesh::with_texture(halo_id);
            m.vertices.reserve(16);
            m.indices.reserve(36);
            add_halo_oct(
                &mut m,
                win_rect.left() + w * 0.86,
                win_rect.top() + h * 0.10,
                r1,
                with_alpha(self.last_glow_cols[0], a_main),
            );
            add_halo_oct(
                &mut m,
                win_rect.left() + w * 0.08,
                win_rect.top() + h * 0.95,
                r2,
                with_alpha(self.last_glow_cols[1], a_sec),
            );
            painter.add(Shape::mesh(m));
        }
    }

    /// Волна-перекраска при смене палитры (только при Accent::Auto):
    /// в обычном режиме — от обложки в PlayerBar, в полноэкранном режиме плеера — от центра Мозга.
    pub fn draw_palette_wave(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        imm: &ImmersionState,
    ) {
        let Some(wc) = self.wave_color else { return };
        if !look.motion || look.accent != Accent::Auto {
            self.wave_color = None;
            return;
        }
        let u = (now_ms() - self.wave_start) as f32 / 920.0;
        if u >= 1.0 {
            self.wave_color = None;
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("palette_wave_fx"),
        ));
        let fxb = p.fx_boost();
        let flash_mul = if fxb >= 0.0 { 1.0 + 1.20 * fxb } else { 1.0 + 1.0 * fxb };
        let origin = palette_wave_origin(win_rect, look, pulse, imm);
        let max_r = (origin.x - win_rect.left())
            .max(win_rect.right() - origin.x)
            .hypot((origin.y - win_rect.top()).max(win_rect.bottom() - origin.y));
        let ease = 1.0 - (1.0 - u).powi(3);
        let rad = max_r * ease;
        let fill_a = ((1.0 - u) * (1.0 - u) * 0.09 * flash_mul).clamp(0.0, 0.26);
        let ring_a = ((1.0 - u) * (1.0 - u) * 0.22 * flash_mul).clamp(0.0, 0.56);
        let mut mesh = Mesh::default();
        if rad > 1.0 && fill_a > 0.002 {
            add_disc_mesh(&mut mesh, origin.x, origin.y, rad, with_alpha(wc, fill_a), 64);
        }
        if rad > 1.0 && ring_a > 0.002 {
            let sw = (28.0 + 10.0 * fxb.max(0.0)) * (1.0 - u * 0.6);
            add_ring_mesh(
                &mut mesh,
                origin.x,
                origin.y,
                rad,
                sw,
                (sw * 0.25).clamp(1.5, 6.0),
                with_alpha(wc, ring_a),
                96,
            );
        }
        if !mesh.indices.is_empty() {
            painter.add(Shape::mesh(mesh));
        }
    }

    /// 3 чистых визуальных образа в иммерсивном режиме (Аврора / Эхо / Орбита).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_immersion_fx(
        &mut self,
        ui: &Ui,
        win_rect: Rect,
        p: &Palette,
        pulse: &PulseState,
        imm: &ImmersionState,
        brain: &mut BrainEngine,
        dt: f32,
    ) {
        let d = imm.depth;
        if d <= 0.005 {
            return;
        }
        let w = win_rect.width();
        let h = win_rect.height();
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let halo_id = brain.halo_tex(ui.ctx()).id();
        let now = now_ms();
        let dt = dt.clamp(0.001, 0.1);

        let tid = PLAYER.current().map(|t| t.media_id).unwrap_or_default();
        if tid != self.last_track_id {
            self.last_track_id = tid.clone();
            let hash = tid
                .bytes()
                .fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
            self.active_mode = hash % 3;
            self.last_drop_seq = pulse.drop_seq as i64;
            self.last_section_at = pulse.section_at;
            for r in &mut self.rings {
                r.active = false;
            }
        }

        let drop = imm.drop_level;
        let tension = pulse.tension.max(pulse.st_tension).clamp(0.0, 1.0);
        let inhale = pulse.st_inhale.clamp(0.0, 1.0);
        let calm = pulse.st_calm.clamp(0.0, 1.0);
        let bass = pulse.bass.clamp(0.0, 1.0);
        let treble = pulse.treble.clamp(0.0, 1.0);
        let energy = pulse.energy.clamp(0.0, 1.0);
        let time_sec = (now % 10_000_000) as f32 / 1000.0;
        // В светлом режиме графические режимы (Эхо / Орбита) рисуются чистой тушью на бумаге,
        // а Аврора и вспышка используют светлые пастельные оттенки p.glow без серой грязи.
        let glow_col = |idx: usize| -> Color32 {
            match idx % 3 {
                0 => p.glow,
                1 => p.glow2,
                _ => p.glow3,
            }
        };

        let col = |idx: usize| -> Color32 {
            match idx % 3 {
                0 => p.acc,
                1 => p.c2,
                _ => p.c3,
            }
        };

        let bc = imm.resolved_brain_center(win_rect, true);
        let cx = bc.x;
        let cy = bc.y;
        let max_r = (cx - win_rect.left())
            .max(win_rect.right() - cx)
            .hypot((cy - win_rect.top()).max(win_rect.bottom() - cy));

        if pulse.kick_at != self.last_kick_at && now - pulse.kick_at < 220 {
            self.last_kick_at = pulse.kick_at;
            self.aurora_turn = 1 - self.aurora_turn;
        }
        let a_att = 1.0 - (-dt * 4.2).exp();
        let a_rel = 1.0 - (-dt * 2.0).exp();
        for i in 0..2 {
            let tg = if i == self.aurora_turn { 1.0 } else { 0.0 };
            self.aurora_glow[i] += (tg - self.aurora_glow[i])
                * if tg > self.aurora_glow[i] { a_att } else { a_rel };
        }

        let cur_seq = pulse.drop_seq as i64;
        if cur_seq != self.last_drop_seq {
            if self.last_drop_seq >= 0 {
                self.active_mode = (self.active_mode + 1) % 3;
                self.spawn_ring(now, 0.95, (pulse.drop_seq % 3) as usize, 1.9);
            }
            self.last_drop_seq = cur_seq;
        }
        if pulse.section_at != self.last_section_at && now - pulse.section_at < 500 {
            self.last_section_at = pulse.section_at;
            if drop < 0.2 {
                self.active_mode = (self.active_mode + 1) % 3;
            }
        }
        if pulse.down_at != self.last_down_at && now - pulse.down_at < 250 {
            self.last_down_at = pulse.down_at;
            if self.active_mode == 1 && (drop > 0.25 || energy > 0.68) {
                self.spawn_ring(now, 0.55 + 0.40 * drop, ((now / 1500) % 3) as usize, 1.7);
            }
        }

        let fade_k = 1.0 - (-dt * 1.4).exp();
        for i in 0..3 {
            let target = if i == self.active_mode { 1.0 } else { 0.0 };
            self.weights[i] += (target - self.weights[i]) * fade_k;
        }

        let painter = ui.painter_at(win_rect);

        // Режим 0: Аврора — два мягких радиальных поля, дышат по очереди + цветная вспышка на дропе
        let fxb = p.fx_boost();
        let fx_pos = fxb.max(0.0);
        let amb_mul = if fxb >= 0.0 { 1.0 + 0.25 * fxb } else { 1.0 + 0.90 * fxb };
        let flash_mul = if fxb >= 0.0 { 1.0 + 1.25 * fxb } else { 1.0 + 1.05 * fxb };
        let ring_mul = 1.0 + 0.95 * fxb;

        // Цветная полноэкранная вспышка от центра Brain на дропах и сильных бочках (усиливается «Яркостью эффектов»)
        let drop_flash = (drop * 0.85 + pulse.punch(now) * 0.30 * (0.4 + 0.6 * energy)).clamp(0.0, 1.0);
        if drop_flash > 0.02 && d > 0.01 {
            let glow_k = if p.dark { 1.0 } else { 0.82 };
            let flash_a = (drop_flash * (0.07 + 0.14 * fx_pos) * if fxb < 0.0 { 1.0 + fxb } else { 1.0 } * d * glow_k).clamp(0.0, 0.34);
            if flash_a > 0.004 {
                let mut fm = Mesh::with_texture(halo_id);
                fm.vertices.reserve(16);
                fm.indices.reserve(36);
                add_halo_oct(&mut fm, cx, cy, max_r * (0.85 + 0.20 * drop_flash), with_alpha(glow_col(0), flash_a));
                add_halo_oct(
                    &mut fm,
                    cx + (time_sec * 0.4).sin() * w * 0.12,
                    cy + (time_sec * 0.3).cos() * h * 0.10,
                    max_r * 0.65,
                    with_alpha(glow_col(1), flash_a * 0.72),
                );
                painter.add(Shape::mesh(fm));
            }
        }

        let w_aurora = self.weights[0] * d * if p.dark { 1.0 } else { 0.80 };
        if w_aurora > 0.01 {
            let mod_k = (1.0 - 0.5 * inhale) * (1.0 - 0.45 * calm);
            let base_a = (0.08 + 0.07 * drop) * amb_mul * w_aurora * mod_k;
            let pulse_a = (0.08 * bass + 0.09 * drop) * flash_mul * w_aurora * mod_k;
            let r1 = w.min(h) * (0.56 + 0.16 * drop);
            let o1x = cx + (time_sec * 0.20).sin() * w * 0.04;
            let o1y = cy + (time_sec * 0.17).cos() * h * 0.04;
            let a1 = (base_a + pulse_a * self.aurora_glow[0]).clamp(0.0, 0.30 + 0.22 * fx_pos);

            let r2 = w.min(h) * (0.52 + 0.14 * drop);
            let o2x = win_rect.left() + w * 0.78 + (time_sec * 0.14).cos() * w * 0.05;
            let o2y = win_rect.top() + h * 0.52 + (time_sec * 0.18).sin() * h * 0.08;
            let a2 = (base_a * 0.75 + pulse_a * 0.85 * self.aurora_glow[1]).clamp(0.0, 0.26 + 0.20 * fx_pos);

            let mut m = Mesh::with_texture(halo_id);
            m.vertices.reserve(16);
            m.indices.reserve(36);
            add_halo_oct(&mut m, o1x, o1y, r1, with_alpha(glow_col(0), a1));
            add_halo_oct(&mut m, o2x, o2y, r2, with_alpha(glow_col(1), a2));
            painter.add(Shape::mesh(m));
        }

        // Режим 1: Эхо — одиночные тонкие кольца-волны от центра Brain (одним лёгким Mesh без тесселяции egui)
        let w_echo = (self.weights[1] + 0.30 * drop) * d;
        if w_echo > 0.01 {
            let mut ring_mesh = Mesh::default();
            for ring in &mut self.rings {
                if !ring.active {
                    continue;
                }
                let age = (now - ring.born) as f32 / 1000.0;
                if age < 0.0 {
                    continue;
                }
                let u = age / ring.dur;
                if u >= 1.0 {
                    ring.active = false;
                    continue;
                }
                let ease_out = 1.0 - (1.0 - u).powi(3);
                let rad = w.min(h) * 0.14 + max_r * 0.92 * ease_out;
                let env = if u < 0.08 {
                    u / 0.08
                } else {
                    1.0 - (u - 0.08) / 0.92
                }
                .clamp(0.0, 1.0);
                let a = (env * env * 0.22 * flash_mul * ring.strength * w_echo.min(1.0)).clamp(0.0, 0.62);
                if a > 0.002 {
                    add_ring_mesh(
                        &mut ring_mesh,
                        cx,
                        cy,
                        rad,
                        1.3 + 0.9 * fx_pos,
                        0.8 + 0.7 * fx_pos,
                        with_alpha(col(ring.color_idx), a),
                        96,
                    );
                }
            }
            if !ring_mesh.indices.is_empty() {
                painter.add(Shape::mesh(ring_mesh));
            }
        }

        // Режим 2: Орбита — две спектральные дуги вокруг ядра (бас и верха), одним Mesh без Vec-аллокаций
        let w_orbit = self.weights[2] * d;
        if w_orbit > 0.01 {
            self.orbit_angle += dt
                * (0.16 + 0.36 * drop + 0.16 * tension)
                * (1.0 - 0.75 * inhale)
                * (1.0 - 0.45 * calm);
            let arc_alpha = (0.10 + 0.15 * drop) * ring_mul * w_orbit * (1.0 - 0.5 * calm);
            let radii = [w.min(h) * 0.32, w.min(h) * 0.41];
            let levels = [bass, treble];
            let dirs = [1.0_f32, -0.68];
            let sw = 1.2 + 0.5 * drop + 0.8 * fx_pos;
            let mut orbit_mesh = Mesh::default();
            orbit_mesh.vertices.reserve(2 * 29 * 4);
            orbit_mesh.indices.reserve(2 * 28 * 18);
            for i in 0..2 {
                let r = radii[i] * (1.0 + 0.04 * levels[i] + 0.04 * drop - 0.04 * inhale);
                let sweep = (55.0 + 72.0 * levels[i] + 32.0 * drop).to_radians();
                let start = self.orbit_angle * dirs[i] + (i as f32 * 150.0).to_radians();
                let c = with_alpha(col(i), arc_alpha.clamp(0.0, 0.28 + 0.24 * fx_pos));
                add_arc_mesh(&mut orbit_mesh, cx, cy, r, start, sweep, sw, 0.8 + 0.6 * fx_pos, c, 28);
            }
            if !orbit_mesh.indices.is_empty() {
                painter.add(Shape::mesh(orbit_mesh));
            }
        }
    }

    /// Полноэкранный хост обложки, когда «Мозг» выключен: плавно уезжает влево под титры.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_immersion_cover_host(
        ui: &mut Ui,
        win_rect: Rect,
        track: &Track,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        imm: &mut ImmersionState,
        dot_cover: &mut DotCoverState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
        portal_clip: Option<Rect>,
    ) {
        let w = win_rect.width();
        let h = win_rect.height();
        let cover_sz = (w * 0.32).clamp(172.0, 272.0) * (1.0 + 0.06 * imm.drop_level);
        let imm_ease = smooth01(imm.depth);
        let st = imm.stage_rect;
        let (st_cx, st_cy) = if st.width() > 10.0 && st.height() > 10.0 {
            (st.center().x, st.center().y)
        } else {
            (win_rect.center().x, win_rect.center().y)
        };
        let full_cx = win_rect.left() + w * (0.50 - 0.24 * imm.layout_left);
        let full_cy = win_rect.top() + h * 0.48;
        let cx = st_cx + (full_cx - st_cx) * imm_ease;
        let cy = st_cy + (full_cy - st_cy) * imm_ease;
        imm.brain_center = Some(Pos2::new(cx, cy));

        let url = track
            .big_cover_url
            .as_deref()
            .or(track.small_cover_url.as_deref());
        if let Some(clip) = portal_clip {
            let mut clipped = ui.new_child(egui::UiBuilder::new().max_rect(clip));
            clipped.set_clip_rect(clip);
            dot_cover.draw(
                &mut clipped,
                Pos2::new(cx, cy),
                cover_sz,
                url,
                p,
                look,
                pulse,
                images,
                atlas,
            );
        } else {
            dot_cover.draw(
                ui,
                Pos2::new(cx, cy),
                cover_sz,
                url,
                p,
                look,
                pulse,
                images,
                atlas,
            );
        }
    }

    /// 5-строчные синхронные караоке-титры в правых 42% окна в иммерсивном режиме. Возвращает true при клике по строке.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_immersion_lyrics(
        &mut self,
        ui: &mut Ui,
        win_rect: Rect,
        p: &Palette,
        pulse: &PulseState,
        imm: &ImmersionState,
        lyrics: &LyricsTracker,
        dt: f32,
    ) -> bool {
        self.last_lyrics_rects.clear();
        if imm.depth <= 0.22 {
            self.lyrics_was_visible = false;
            return false;
        }
        let Some(ref lyr) = lyrics.lyrics else {
            self.lyrics_was_visible = false;
            return false;
        };
        let Some(ref synced) = lyr.synced else {
            self.lyrics_was_visible = false;
            return false;
        };
        let clean: Vec<(i64, &str)> = synced
            .iter()
            .filter_map(|l| {
                let s = l.text.trim();
                if s.is_empty() {
                    None
                } else {
                    Some((l.start_ms, s))
                }
            })
            .collect();
        if clean.is_empty() {
            self.lyrics_was_visible = false;
            return false;
        }

        let pos_ms = PLAYER.audible_time_ms();
        let cur_idx = clean
            .iter()
            .rposition(|(ms, _)| *ms <= pos_ms + 220)
            .map(|i| i as isize)
            .unwrap_or(-1);
        let show_intro = cur_idx < 0 && clean[0].0 >= pos_ms && (clean[0].0 - pos_ms) <= 5000;
        if cur_idx < 0 && !show_intro {
            self.lyrics_was_visible = false;
            return false;
        }

        if self.lyrics_track_id != lyrics.media_id {
            self.lyrics_track_id = lyrics.media_id.clone();
            self.lyrics_scroll = cur_idx as f32;
            self.lyrics_scroll_vel = 0.0;
            self.lyrics_scroll_target = cur_idx as f32;
            self.lyrics_appear = 0.0;
            self.lyrics_cache_key.0.clear();
            self.lyrics_galleys.clear();
        }
        let first_visible = !self.lyrics_was_visible;
        self.lyrics_was_visible = true;
        self.lyrics_appear = (self.lyrics_appear + dt / 0.60).min(1.0);

        let target = cur_idx as f32;
        self.lyrics_scroll_target = target;
        if first_visible || (target - self.lyrics_scroll).abs() > 4.0 {
            self.lyrics_scroll = target;
            self.lyrics_scroll_vel = 0.0;
        } else {
            // Критически демпфированная пружина: гладкий старт без рывка, непрерывная скорость при быстрых строках
            spring_step(
                &mut self.lyrics_scroll,
                &mut self.lyrics_scroll_vel,
                target,
                8.5,
                dt,
            );
            if (self.lyrics_scroll - target).abs() < 0.0008 && self.lyrics_scroll_vel.abs() < 0.002 {
                self.lyrics_scroll = target;
                self.lyrics_scroll_vel = 0.0;
            }
        }

        let vis = ((imm.depth - 0.22) / 0.48).clamp(0.0, 1.0);
        let eased = smooth01(vis) * ease_lux(self.lyrics_appear);
        if eased <= 0.01 {
            return false;
        }

        let box_w = (win_rect.width() * 0.42).min(560.0);
        let box_h = 420.0_f32.min(win_rect.height() - 64.0);
        let shift_x = (1.0 - eased) * 24.0;
        let area = Rect::from_min_size(
            Pos2::new(
                win_rect.right() - box_w + shift_x,
                win_rect.center().y - box_h * 0.5,
            ),
            Vec2::new(box_w, box_h),
        );
        let ppp = ui.ctx().pixels_per_point().max(1.0);
        let snap_px = |v: f32| (v * ppp).round() / ppp;
        let text_left = snap_px(area.left() + 16.0);
        let max_text_w = (area.width() - 44.0).max(80.0);

        let cache_key = (
            lyrics.media_id.clone(),
            max_text_w.round() as i32,
            (ppp * 100.0).round() as i32,
        );
        if self.lyrics_cache_key != cache_key || self.lyrics_galleys.len() != clean.len() {
            self.lyrics_cache_key = cache_key;
            let font = FontId::new(FS_DISPLAY, font_bold());
            self.lyrics_galleys = ui.ctx().fonts(|fonts| {
                clean
                    .iter()
                    .map(|(_, line)| {
                        let mut job = egui::text::LayoutJob::default();
                        job.wrap.max_width = max_text_w;
                        job.wrap.max_rows = 3;
                        job.wrap.overflow_character = Some('…');
                        job.append(
                            line,
                            0.0,
                            egui::TextFormat {
                                font_id: font.clone(),
                                extra_letter_spacing: -0.3,
                                line_height: Some(30.0),
                                color: Color32::WHITE,
                                ..Default::default()
                            },
                        );
                        fonts.layout_job(job)
                    })
                    .collect()
            });
        }

        let s = self.lyrics_scroll;
        let anchor = (s.round() as isize).clamp(0, clean.len() as isize - 1) as usize;
        let lo = anchor.saturating_sub(4);
        let hi = (anchor + 4).min(clean.len() - 1);

        let painter = ui.painter_at(area);
        let drop = imm.drop_level;
        let _ = pulse;

        // Строки не меняют масштаб и границы (scale = 1.0) — плавно меняются только позиция и прозрачность
        let mut items = Vec::with_capacity(hi - lo + 1);
        for idx in lo..=hi {
            let dist = idx as f32 - s;
            let ad = dist.abs();
            let focus = smooth01(1.0 - ad);
            let a_prev = if p.dark { 0.36 } else { 0.48 };
            let a_next = if p.dark { 0.44 } else { 0.54 };
            let a_far_prev = if p.dark { 0.14 } else { 0.22 };
            let a_far_next = if p.dark { 0.17 } else { 0.26 };
            let raw_alpha = if ad <= 1.0 {
                1.0 - (1.0 - if dist < 0.0 { a_prev } else { a_next }) * smooth01(ad)
            } else if ad <= 2.0 {
                let from = if dist < 0.0 { a_prev } else { a_next };
                let to = if dist < 0.0 { a_far_prev } else { a_far_next };
                from + (to - from) * smooth01(ad - 1.0)
            } else {
                (if dist < 0.0 { a_far_prev } else { a_far_next })
                    * (1.0 - smooth01((ad - 2.0) / 0.90))
            };
            let base_alpha =
                (raw_alpha * (1.0 - (1.0 - focus) * 0.24 * drop) * eased).clamp(0.0, 1.0);
            let base_h = self.lyrics_galleys[idx].size().y;
            items.push((idx, clean[idx].0, base_alpha, base_h));
        }

        let gap = 16.0_f32;
        let mut centers = vec![0.0_f32; items.len()];
        if !items.is_empty() {
            centers[0] = items[0].3 * 0.5;
            for k in 1..items.len() {
                centers[k] = centers[k - 1] + items[k - 1].3 * 0.5 + gap + items[k].3 * 0.5;
            }
        }
        let rel = s - lo as f32;
        let focal_y = if items.is_empty() {
            0.0
        } else if rel <= 0.0 {
            centers[0] + rel * (items[0].3 + gap)
        } else if rel >= (items.len() - 1) as f32 {
            let last = items.len() - 1;
            centers[last] + (rel - last as f32) * (items[last].3 + gap)
        } else {
            let i0 = rel.floor() as usize;
            let i1 = (i0 + 1).min(items.len() - 1);
            let f = rel - i0 as f32;
            centers[i0] * (1.0 - f) + centers[i1] * f
        };

        let mid_y = area.center().y;
        let edge_fade_px = 48.0_f32;
        let mut clicked_any = false;
        let half_gap = gap * 0.5;
        for (k, &(idx, start_ms, base_alpha, base_h)) in items.iter().enumerate() {
            let galley = &self.lyrics_galleys[idx];
            let center_y = mid_y + (centers[k] - focal_y);
            let top_y = snap_px(center_y - base_h * 0.5);
            let bot_y = top_y + base_h;

            let top_k = ((bot_y - area.top()) / edge_fade_px).clamp(0.0, 1.0);
            let bot_k = ((area.bottom() - top_y) / edge_fade_px).clamp(0.0, 1.0);
            let edge_k = smooth01(top_k.min(bot_k));
            let final_alpha = (base_alpha * edge_k).clamp(0.0, 1.0);
            if final_alpha <= 0.005 {
                continue;
            }

            let col = with_alpha(p.txt, final_alpha);
            // Используем Shape::Text (galley_with_override_text_color), чтобы смена размера атласа шрифтов в середине кадра не ломала UV
            painter.galley_with_override_text_color(
                Pos2::new(text_left, top_y),
                Arc::clone(galley),
                col,
            );

            // Смежные непересекающиеся хитбоксы по всей ширине колонки титров
            let hit = Rect::from_min_max(
                Pos2::new(text_left - 10.0, top_y - half_gap),
                Pos2::new((text_left + galley.size().x + 10.0).min(area.right()), bot_y + half_gap),
            )
            .intersect(area);
            if hit.height() <= 4.0 || hit.width() <= 4.0 {
                continue;
            }
            self.last_lyrics_rects.push(hit);
            let resp = ui.interact(hit, ui.id().with(("imm_lyr", idx)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                PLAYER.seek(start_ms);
                clicked_any = true;
            }
        }
        clicked_any
    }
}

/// Аналитический шаг критически демпфированной пружины (без перелёта и без скачка скорости).
pub fn spring_step(pos: &mut f32, vel: &mut f32, target: f32, omega: f32, dt: f32) {
    let dt = dt.clamp(0.0, 0.05);
    if dt <= 0.0 {
        return;
    }
    let x0 = *pos - target;
    let v0 = *vel;
    let e = (-omega * dt).exp();
    let c1 = x0;
    let c2 = v0 + omega * x0;
    *pos = target + (c1 + c2 * dt) * e;
    *vel = (c2 - omega * (c1 + c2 * dt)) * e;
}

pub fn ease_lux(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let mut u = t;
    for _ in 0..6 {
        let omt = 1.0 - u;
        let x = 3.0 * omt * omt * u * 0.16 + 3.0 * omt * u * u * 0.30 + u * u * u;
        let dx = 3.0 * omt * omt * 0.16
            + 6.0 * omt * u * (0.30 - 0.16)
            + 3.0 * u * u * (1.0 - 0.30);
        if dx.abs() < 1e-6 {
            break;
        }
        u = (u - (x - t) / dx).clamp(0.0, 1.0);
    }
    let omt = 1.0 - u;
    (3.0 * omt * omt * u + 3.0 * omt * u * u + u * u * u).clamp(0.0, 1.0)
}

/// Центр и дальность пробега полноэкранной битовой волны:
/// в обычном окне — от центра экрана `(0.5w, 0.42h)`, в полноэкранном режиме плеера — строго от центра Мозга.
pub fn backdrop_wave_geometry(win_rect: Rect, imm: &ImmersionState, band: f32) -> (Pos2, f32) {
    let w = win_rect.width();
    let h = win_rect.height();
    let default_center = Pos2::new(win_rect.left() + w * 0.5, win_rect.top() + h * 0.42);
    let default_r = w.max(h) * 0.9;
    if imm.depth <= 0.005 {
        return (default_center, default_r);
    }
    let bc = imm.resolved_brain_center(win_rect, true);
    let blend = smooth01((imm.depth * 3.0).clamp(0.0, 1.0));
    let cx = default_center.x + (bc.x - default_center.x) * blend;
    let cy = default_center.y + (bc.y - default_center.y) * blend;
    let far_r = (cx - win_rect.left())
        .max(win_rect.right() - cx)
        .hypot((cy - win_rect.top()).max(win_rect.bottom() - cy))
        + band;
    let travel_r = default_r + (far_r - default_r) * blend;
    (Pos2::new(cx, cy), travel_r)
}

/// Источник цветовой волны смены палитры: в полноэкранном режиме плеера — центр Мозга, иначе обложка в PlayerBar.
pub fn palette_wave_origin(
    win_rect: Rect,
    look: &Look,
    pulse: &PulseState,
    imm: &ImmersionState,
) -> Pos2 {
    if imm.depth > 0.25 {
        imm.resolved_brain_center(win_rect, look.brain)
    } else {
        pulse.anchor_cover.unwrap_or_else(|| {
            Pos2::new(win_rect.left() + 80.0, win_rect.bottom() - 46.0)
        })
    }
}

#[inline]
fn add_pixel_rect(mesh: &mut Mesh, x0: f32, y0: f32, size: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let x1 = x0 + size;
    let y1 = y0 + size;
    mesh.vertices.push(Vertex { pos: Pos2::new(x0, y0), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1, y0), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1, y1), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x0, y1), uv: Pos2::ZERO, color });
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Описанный вокруг единичного круга правильный восьмиугольник (`tan(22.5°) = √2 - 1`).
/// Срезает ~17.2% полностью прозрачных угловых пикселей `halo_tex` без какого-либо обрезания свечения.
const OCT_T: f32 = std::f32::consts::SQRT_2 - 1.0;
const HALO_OCT_VERTS: [(f32, f32); 8] = [
    (-OCT_T, -1.0),
    (OCT_T, -1.0),
    (1.0, -OCT_T),
    (1.0, OCT_T),
    (OCT_T, 1.0),
    (-OCT_T, 1.0),
    (-1.0, OCT_T),
    (-1.0, -OCT_T),
];

#[inline]
pub(crate) fn add_halo_oct(mesh: &mut Mesh, cx: f32, cy: f32, rad: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    for &(ox, oy) in &HALO_OCT_VERTS {
        mesh.vertices.push(Vertex {
            pos: Pos2::new(cx + ox * rad, cy + oy * rad),
            uv: Pos2::new(0.5 + ox * 0.5, 0.5 + oy * 0.5),
            color,
        });
    }
    mesh.indices.extend_from_slice(&[
        base, base + 1, base + 2,
        base, base + 2, base + 3,
        base, base + 3, base + 4,
        base, base + 4, base + 5,
        base, base + 5, base + 6,
        base, base + 6, base + 7,
    ]);
}

fn add_disc_mesh(mesh: &mut Mesh, cx: f32, cy: f32, rad: f32, color: Color32, segs: usize) {
    let segs = segs.max(12);
    let center_idx = mesh.vertices.len() as u32;
    mesh.vertices.reserve(segs + 1);
    mesh.indices.reserve(segs * 3);
    mesh.vertices.push(Vertex {
        pos: Pos2::new(cx, cy),
        uv: Pos2::ZERO,
        color,
    });
    let step = std::f32::consts::TAU / segs as f32;
    for i in 0..segs {
        let a = i as f32 * step;
        mesh.vertices.push(Vertex {
            pos: Pos2::new(cx + a.cos() * rad, cy + a.sin() * rad),
            uv: Pos2::ZERO,
            color,
        });
    }
    for i in 0..segs as u32 {
        let next = if i + 1 == segs as u32 { 0 } else { i + 1 };
        mesh.indices
            .extend_from_slice(&[center_idx, center_idx + 1 + i, center_idx + 1 + next]);
    }
}

/// Плавное антиалиасированное кольцо в одном `Mesh` (4 радиальные полосы: прозрачный край → тело → прозрачный край).
#[allow(clippy::too_many_arguments)]
fn add_ring_mesh(
    mesh: &mut Mesh,
    cx: f32,
    cy: f32,
    rad: f32,
    thickness: f32,
    feather: f32,
    color: Color32,
    segs: usize,
) {
    let segs = segs.max(24);
    let half = thickness * 0.5;
    let r1 = (rad - half).max(0.0);
    let r0 = (r1 - feather).max(0.0);
    let r2 = rad + half;
    let r3 = r2 + feather;
    let base = mesh.vertices.len() as u32;
    mesh.vertices.reserve(segs * 4);
    mesh.indices.reserve(segs * 18);
    let step = std::f32::consts::TAU / segs as f32;
    for i in 0..segs {
        let a = i as f32 * step;
        let (s, c) = a.sin_cos();
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r0, cy + s * r0), uv: Pos2::ZERO, color: Color32::TRANSPARENT });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r1, cy + s * r1), uv: Pos2::ZERO, color });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r2, cy + s * r2), uv: Pos2::ZERO, color });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r3, cy + s * r3), uv: Pos2::ZERO, color: Color32::TRANSPARENT });
    }
    let n = segs as u32;
    for i in 0..n {
        let j = (i + 1) % n;
        let a = base + i * 4;
        let b = base + j * 4;
        mesh.indices.extend_from_slice(&[
            a, b, b + 1, a, b + 1, a + 1,
            a + 1, b + 1, b + 2, a + 1, b + 2, a + 2,
            a + 2, b + 2, b + 3, a + 2, b + 3, a + 3,
        ]);
    }
}

/// Плавная антиалиасированная дуга (для Орбиты) в одном `Mesh`.
#[allow(clippy::too_many_arguments)]
fn add_arc_mesh(
    mesh: &mut Mesh,
    cx: f32,
    cy: f32,
    rad: f32,
    start: f32,
    sweep: f32,
    thickness: f32,
    feather: f32,
    color: Color32,
    segs: usize,
) {
    let segs = segs.max(8);
    let half = thickness * 0.5;
    let r1 = (rad - half).max(0.0);
    let r0 = (r1 - feather).max(0.0);
    let r2 = rad + half;
    let r3 = r2 + feather;
    let base = mesh.vertices.len() as u32;
    for k in 0..=segs {
        let u = k as f32 / segs as f32;
        let ang = start + sweep * u;
        let (s, c) = ang.sin_cos();
        // Мягкое затухание на самых концах дуги
        let end_k = if k == 0 || k == segs { 0.0 } else { 1.0 };
        let col_mid = if end_k == 0.0 { Color32::TRANSPARENT } else { color };
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r0, cy + s * r0), uv: Pos2::ZERO, color: Color32::TRANSPARENT });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r1, cy + s * r1), uv: Pos2::ZERO, color: col_mid });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r2, cy + s * r2), uv: Pos2::ZERO, color: col_mid });
        mesh.vertices.push(Vertex { pos: Pos2::new(cx + c * r3, cy + s * r3), uv: Pos2::ZERO, color: Color32::TRANSPARENT });
    }
    for i in 0..segs as u32 {
        let a = base + i * 4;
        let b = base + (i + 1) * 4;
        mesh.indices.extend_from_slice(&[
            a, b, b + 1, a, b + 1, a + 1,
            a + 1, b + 1, b + 2, a + 1, b + 2, a + 2,
            a + 2, b + 2, b + 3, a + 2, b + 3, a + 3,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::{backdrop_wave_geometry, ease_lux, palette_wave_origin, HALO_OCT_VERTS};
    use crate::ui::state::{ImmersionState, PulseState};
    use crate::ui::theme::Look;
    use egui::{Pos2, Rect, Vec2};

    #[test]
    fn ease_lux_is_monotonic_and_smooth() {
        assert_eq!(ease_lux(0.0), 0.0);
        assert_eq!(ease_lux(1.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=100 {
            let y = ease_lux(i as f32 / 100.0);
            assert!(y >= prev, "ease_lux not monotonic at {i}%: {y} < {prev}");
            prev = y;
        }
        assert!(ease_lux(0.25) > 0.60, "expected fast take-off at 0.25: {}", ease_lux(0.25));
        let late_step = ease_lux(0.95) - ease_lux(0.90);
        let early_step = ease_lux(0.15) - ease_lux(0.10);
        assert!(
            late_step < early_step,
            "expected smooth deceleration: late={late_step}, early={early_step}"
        );
    }

    #[test]
    fn backdrop_wave_radiates_from_brain_center_in_fullscreen() {
        let win = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
        let mut imm = ImmersionState::new();
        let band = 40.0;

        // В обычном окне волна идёт от стандартного центра экрана (0.5w, 0.42h)
        imm.depth = 0.0;
        let (c0, _) = backdrop_wave_geometry(win, &imm, band);
        assert!((c0.x - 720.0).abs() < 0.01);
        assert!((c0.y - 378.0).abs() < 0.01);

        // В полноэкранном режиме без титров — от центра Мозга (0.50w, 0.48h)
        imm.depth = 1.0;
        imm.layout_left = 0.0;
        imm.brain_center = Some(imm.compute_host_center(win, true));
        let (c1, r1) = backdrop_wave_geometry(win, &imm, band);
        assert!((c1.x - 720.0).abs() < 0.01);
        assert!((c1.y - 432.0).abs() < 0.01);
        let corner_dist_1 = 720.0_f32.hypot(900.0 - 432.0);
        assert!(r1 >= corner_dist_1 + band - 0.1);

        // В полноэкранном режиме с титрами (Мозг смещён влево на 0.25w) — строго от центра Мозга
        imm.layout_left = 1.0;
        imm.brain_center = Some(imm.compute_host_center(win, true));
        let (c2, r2) = backdrop_wave_geometry(win, &imm, band);
        assert!((c2.x - 360.0).abs() < 0.01);
        assert!((c2.y - 432.0).abs() < 0.01);
        let far_corner = (1440.0 - 360.0_f32).hypot(900.0 - 432.0);
        assert!(r2 >= far_corner + band - 0.1);
    }

    #[test]
    fn palette_wave_radiates_from_brain_center_in_fullscreen() {
        let win = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
        let mut look = Look::load();
        look.brain = true;
        let mut pulse = PulseState::new();
        pulse.anchor_cover = Some(Pos2::new(64.0, 840.0));
        let mut imm = ImmersionState::new();

        // Обычный режим — от обложки в PlayerBar
        imm.depth = 0.0;
        assert_eq!(palette_wave_origin(win, &look, &pulse, &imm), Pos2::new(64.0, 840.0));

        // Полноэкранный иммерсивный режим — от центра Мозга
        imm.depth = 1.0;
        imm.layout_left = 1.0;
        let expected = imm.compute_host_center(win, look.brain);
        imm.brain_center = Some(expected);
        assert_eq!(palette_wave_origin(win, &look, &pulse, &imm), expected);
    }

    #[test]
    fn halo_octagon_circumscribes_unit_circle_without_clipping() {
        for i in 0..HALO_OCT_VERTS.len() {
            let (x0, y0) = HALO_OCT_VERTS[i];
            let (x1, y1) = HALO_OCT_VERTS[(i + 1) % HALO_OCT_VERTS.len()];
            // Все UV строго в [0, 1]
            assert!((0.0..=1.0).contains(&(0.5 + x0 * 0.5)));
            assert!((0.0..=1.0).contains(&(0.5 + y0 * 0.5)));
            // Расстояние от центра (0, 0) до каждой стороны восьмиугольника == 1.0
            let cross = (x0 * y1 - y0 * x1).abs();
            let edge_len = (x1 - x0).hypot(y1 - y0);
            let dist = cross / edge_len;
            assert!((dist - 1.0).abs() < 1e-5, "edge {i} dist from origin = {dist}");
        }
    }
}
