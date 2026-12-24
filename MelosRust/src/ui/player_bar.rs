use crate::audio::engine::DeckStatus;
use crate::audio::player::{RepeatMode, PLAYER};
use crate::core::now_ms;
use crate::library::LIBRARY;
use crate::ui::brain::BrainEngine;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{icon_btn, paint_cover, round_filled_btn, text_trunc};
use crate::ui::state::{
    post_ui, smart_open_artist, smart_open_track_in_album, split_artists, ImmersionState, NavState,
    PulseState, Screen, Sheet, SideTab, UiCmd,
};
use crate::ui::theme::{
    fmt_ms, font_bold, font_medium, font_semibold, lerp_c, mul_alpha, with_alpha, Look, Palette,
    FS_BODY, FS_SM, FS_TITLE, R_BTN, R_LG, R_MD, R_SM,
};
use egui::epaint::{Mesh, Vertex};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, Sense, Shape,
    Ui, Vec2,
};

pub struct PlayerBarState {
    pub drag_frac: Option<f32>,
    pub seek_h: f32,
    marquee_id: String,
    marquee_t: f32,
}

impl PlayerBarState {
    pub fn new() -> Self {
        Self {
            drag_frac: None,
            seek_h: 4.0,
            marquee_id: String::new(),
            marquee_t: 0.0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_player_bar(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    look: &Look,
    nav: &mut NavState,
    pulse: &mut PulseState,
    st: &mut PlayerBarState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    show_side_toggle: bool,
    chrome_alpha: f32,
    dt: f32,
) {
    if chrome_alpha <= 0.01 {
        return;
    }
    // Блокируем прокликивание пустых областей бара плеера сквозь него в Brain
    let _ = ui.interact(rect, Id::new("player_bar_bg"), Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let card_col = mul_alpha(p.card, chrome_alpha);
    let cr_bar = CornerRadius::same(R_LG as u8);
    if let Some(mut sh) = p.card_shadow() {
        sh.color = mul_alpha(sh.color, chrome_alpha);
        ui.painter().add(egui::Shape::from(sh.as_shape(rect, cr_bar)));
    }
    ui.painter().rect_filled(rect, cr_bar, card_col);
    if !p.dark {
        ui.painter().rect_stroke(
            rect,
            cr_bar,
            egui::Stroke::new(1.0_f32, mul_alpha(p.card_stroke().color, chrome_alpha)),
            egui::StrokeKind::Inside,
        );
    }

    let tight = rect.width() < 860.0;
    let inner = rect.shrink2(Vec2::new(14.0, 6.0));
    let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    bar_ui.multiply_opacity(chrome_alpha);
    let seek_rect = Rect::from_min_max(inner.min, Pos2::new(inner.right(), inner.top() + 24.0));
    draw_seek(&mut bar_ui, seek_rect, p, st, 1.0, dt);

    let row_rect = Rect::from_min_max(
        Pos2::new(inner.left(), seek_rect.bottom() + 2.0),
        inner.max,
    );
    let cy = row_rect.center().y;
    let center_w = if tight { 216.0 } else { 248.0 };
    let side_w = ((row_rect.width() - center_w) * 0.5).max(120.0);

    let left_rect = Rect::from_min_max(
        row_rect.min,
        Pos2::new(row_rect.left() + side_w, row_rect.bottom()),
    );
    let center_rect = Rect::from_center_size(
        Pos2::new(row_rect.center().x, cy),
        Vec2::new(center_w, row_rect.height()),
    );
    let right_rect = Rect::from_min_max(
        Pos2::new(row_rect.right() - side_w, row_rect.top()),
        row_rect.max,
    );

    let track = PLAYER.current();
    let cover_url = track.as_ref().and_then(|t| t.small_cover());
    let cov_sz = if tight { 48.0 } else { 58.0 };
    let (text_left, burst_origin) = if track.is_some() {
        let cov_rect = Rect::from_min_size(
            Pos2::new(left_rect.left(), cy - cov_sz * 0.5),
            Vec2::splat(cov_sz),
        );
        pulse.anchor_cover = Some(cov_rect.center());
        let cov_resp = bar_ui
            .interact(cov_rect, Id::new("pb_cover"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Полноэкранный режим");
        paint_cover(
            &ctx,
            bar_ui.painter(),
            cov_rect,
            R_MD,
            false,
            cover_url,
            Ic::Note,
            images,
            atlas,
            p,
        );
        if cov_resp.clicked() {
            nav.go(Screen::Home);
            post_ui(UiCmd::EnterImmersion(true));
        }
        (
            cov_rect.right() + if tight { 9.0 } else { 12.0 },
            cov_rect.center(),
        )
    } else {
        let anchor = Pos2::new(left_rect.left() + 20.0, cy);
        pulse.anchor_cover = Some(anchor);
        (left_rect.left() + 4.0, anchor)
    };

    let btns_w = if track.is_some() {
        if tight { 40.0 } else { 78.0 }
    } else {
        0.0
    };
    let text_right = (left_rect.right() - btns_w - 6.0).max(text_left + 40.0);

    if let Some(ref t) = track {
        if st.marquee_id != t.media_id {
            st.marquee_id = t.media_id.clone();
            st.marquee_t = 0.0;
        }
        let title_r = Rect::from_min_max(
            Pos2::new(text_left, cy - 20.0),
            Pos2::new(text_right, cy - 1.0),
        );
        let t_resp = bar_ui
            .interact(title_r, Id::new(("pb_title", &t.media_id)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let t_col = if t_resp.hovered() { p.acc } else { p.txt };
        let t_str = t.full_title();
        let t_font = FontId::new(FS_BODY, font_semibold());
        let t_galley = bar_ui
            .painter()
            .layout_no_wrap(t_str.clone(), t_font.clone(), t_col);
        let avail_tw = title_r.width();

        // Плавная бегущая строка (до 2 прокруток на трек, только во время воспроизведения и вне иммерсивного)
        let is_playing_bar = PLAYER.status() == DeckStatus::Playing && chrome_alpha > 0.5;
        let gap = 36.0_f32;
        let cycle = t_galley.size().x + gap;
        let speed = 28.0_f32;
        let hold = 1.8_f32;
        let total_dur = hold + cycle / speed;
        let max_marquee = total_dur * 2.0;
        if t_galley.size().x > avail_tw + 2.0 && look.motion && is_playing_bar && st.marquee_t < max_marquee {
            st.marquee_t = (st.marquee_t + dt.clamp(0.001, 0.05)).min(max_marquee);
            let local_t = st.marquee_t % total_dur;
            let off = if local_t < hold {
                0.0
            } else {
                (local_t - hold) * speed
            };
            let clip_p = bar_ui.painter_at(title_r);
            clip_p.text(
                Pos2::new(text_left - off, title_r.center().y),
                Align2::LEFT_CENTER,
                &t_str,
                t_font.clone(),
                t_col,
            );
            clip_p.text(
                Pos2::new(text_left - off + cycle, title_r.center().y),
                Align2::LEFT_CENTER,
                &t_str,
                t_font,
                t_col,
            );
            ctx.request_repaint();
        } else {
            text_trunc(
                bar_ui.painter(),
                Pos2::new(text_left, title_r.center().y),
                Align2::LEFT_CENTER,
                &t_str,
                t_font,
                t_col,
                avail_tw,
            );
        }
        if t_resp.clicked() {
            smart_open_track_in_album(t.clone(), look.preferred_service.clone());
        }

        let artists = split_artists(&t.artists_str());
        let mut ax = text_left;
        let ay = cy + 11.0;
        let a_font = FontId::new(FS_SM, FontFamily::Proportional);
        let sep_w = bar_ui
            .painter()
            .layout_no_wrap(", ".into(), a_font.clone(), p.muted)
            .size()
            .x;
        for (idx, name) in artists.iter().enumerate() {
            let need_sep = idx > 0;
            let after_sep = ax + if need_sep { sep_w } else { 0.0 };
            let avail = (text_right - after_sep).max(0.0);
            if avail < 16.0 {
                break;
            }
            if need_sep {
                bar_ui.painter().text(
                    Pos2::new(ax, ay),
                    Align2::LEFT_CENTER,
                    ", ",
                    a_font.clone(),
                    p.muted,
                );
                ax = after_sep;
            }
            let w = bar_ui
                .painter()
                .layout_no_wrap(name.clone(), a_font.clone(), p.muted)
                .size()
                .x
                .min(avail);
            let ar = Rect::from_min_max(Pos2::new(ax, ay - 9.0), Pos2::new(ax + w, ay + 9.0));
            let a_resp = bar_ui
                .interact(ar, Id::new(("pb_art", &t.media_id, idx)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let ac = if a_resp.hovered() { p.txt } else { p.muted };
            text_trunc(
                bar_ui.painter(),
                Pos2::new(ax, ay),
                Align2::LEFT_CENTER,
                name,
                a_font.clone(),
                ac,
                avail,
            );
            if a_resp.clicked() {
                smart_open_artist(name, Some(t.clone()), look.preferred_service.clone());
            }
            ax += w;
        }

        // Скруглённо-квадратные кнопки Лайк (с тряской при ошибке) и Дизлайк (разбитое сердечко)
        let liked = PLAYER.is_liked(&t.media_id);
        let disliked = LIBRARY.is_disliked(t);
        let fail_age = now_ms() - PLAYER.like_failed_at();
        let shake_dx = if (0..420).contains(&fail_age) {
            let u = fail_age as f32 / 420.0;
            ctx.request_repaint();
            (u * 28.0).sin() * 4.5 * (1.0 - u)
        } else {
            0.0
        };
        let bx = left_rect.right() - btns_w;
        let mut btn_ui = bar_ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(
            Pos2::new(bx + shake_dx, cy - 18.0),
            Pos2::new(left_rect.right() + shake_dx, cy + 18.0),
        )));
        btn_ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_btn(
                ui,
                p,
                atlas,
                if liked { Ic::HeartOn } else { Ic::Heart },
                36.0,
                17.0,
                false,
                if liked { Some(p.acc) } else { None },
                false,
                Some(if liked {
                    "Убрать из избранного"
                } else {
                    "В избранное"
                }),
            )
            .clicked()
            {
                PLAYER.toggle_like(t.clone());
                if !liked {
                    post_ui(UiCmd::BrainHeart);
                    pulse.fire_burst(burst_origin, p.acc, 1.0);
                }
            }
            if !tight
                && icon_btn(
                    ui,
                    p,
                    atlas,
                    if disliked { Ic::DislikeOn } else { Ic::Dislike },
                    36.0,
                    17.0,
                    false,
                    if disliked { Some(p.acc) } else { None },
                    false,
                    Some(if disliked {
                        "Убрать из «Не нравится»"
                    } else {
                        "Не нравится"
                    }),
                )
                .clicked()
                {
                    PLAYER.toggle_dislike(t.clone());
                }
        });
    } else {
        bar_ui.painter().text(
            Pos2::new(text_left, cy),
            Align2::LEFT_CENTER,
            "Не играет",
            FontId::new(FS_BODY, font_medium()),
            p.muted,
        );
    }

    draw_transport(&mut bar_ui, center_rect, p, look, pulse, atlas, tight);

    let mut right_ui = bar_ui.new_child(egui::UiBuilder::new().max_rect(right_rect));
    right_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = if tight { 2.0 } else { 4.0 };

        // Выдвижная правая панель на узких окнах
        if show_side_toggle {
            let ic = if nav.side_tab == SideTab::Lyrics {
                Ic::Lyrics
            } else {
                Ic::Queue
            };
            if icon_btn(
                ui,
                p,
                atlas,
                ic,
                34.0,
                17.0,
                nav.side_drawer,
                None,
                false,
                Some("Очередь и текст"),
            )
            .clicked()
            {
                nav.side_drawer = !nav.side_drawer;
            }
        }

        // Эквалайзер
        let eq_open = nav.sheet == Some(Sheet::Eq);
        if icon_btn(
            ui,
            p,
            atlas,
            Ic::Eq,
            34.0,
            17.0,
            eq_open,
            None,
            false,
            Some("Эквалайзер"),
        )
        .clicked()
        {
            nav.sheet = if nav.sheet == Some(Sheet::Eq) {
                None
            } else {
                Some(Sheet::Eq)
            };
        }
    });
}

fn draw_transport(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    look: &Look,
    pulse: &mut PulseState,
    atlas: &mut IconAtlas,
    tight: bool,
) {
    let status = PLAYER.status();
    let playing = status == DeckStatus::Playing;
    let loading = matches!(status, DeckStatus::Opening | DeckStatus::Buffering);
    let shuffle = PLAYER.shuffle();
    let repeat = PLAYER.repeat();
    let play_sz = if tight { 44.0 } else { 48.0 };
    let ring_pad = 10.0;
    let now = now_ms();

    let mut t_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    t_ui.horizontal_centered(|ui| {
        let gap = if tight { 2.0 } else { 6.0 };
        ui.spacing_mut().item_spacing.x = gap;
        let total = 34.0 * 4.0 + (play_sz + ring_pad) + gap * 4.0;
        let pad = ((rect.width() - total) * 0.5).max(0.0);
        if pad > gap {
            ui.add_space(pad - gap);
        }

        if icon_btn(
            ui,
            p,
            atlas,
            Ic::Shuffle,
            34.0,
            16.5,
            shuffle,
            None,
            false,
            Some("Перемешать"),
        )
        .clicked()
        {
            PLAYER.set_shuffle(!shuffle);
        }
        if icon_btn(
            ui,
            p,
            atlas,
            Ic::Prev,
            34.0,
            18.0,
            false,
            Some(p.txt),
            false,
            Some("Предыдущий"),
        )
        .clicked()
        {
            PLAYER.prev();
        }

        // Круглая кнопка Play/Pause + точечное реактивное кольцо на pulse.punch(now)
        let (box_r, _) = ui.allocate_exact_size(Vec2::splat(play_sz + ring_pad), Sense::hover());
        let n = 26usize;
        let r0 = play_sz * 0.5 + ring_pad * 0.28;
        let punch = if playing && look.motion {
            pulse.punch(now).clamp(0.0, 1.0)
        } else {
            0.0
        };
        for i in 0..n {
            let a = (i as f32 / n as f32) * std::f32::consts::TAU;
            let orbit = if loading {
                (a - pulse.time_sec * 5.0).rem_euclid(std::f32::consts::TAU)
            } else {
                0.0
            };
            let alpha = if loading {
                (1.0 - orbit / 2.4).clamp(0.0, 1.0)
            } else if playing {
                0.22 + punch * 0.65
            } else {
                0.12
            };
            let rr = r0 + if playing { punch * 2.5 } else { 0.0 };
            let dot_pos = Pos2::new(
                box_r.center().x + a.cos() * rr,
                box_r.center().y + a.sin() * rr,
            );
            let col = lerp_c(p.acc, p.c2, i as f32 / n as f32);
            ui.painter().rect_filled(
                Rect::from_center_size(dot_pos, Vec2::splat(2.3)),
                CornerRadius::same(1),
                with_alpha(col, alpha),
            );
        }
        let play_r = Rect::from_center_size(box_r.center(), Vec2::splat(play_sz));
        let mut p_ui = ui.new_child(egui::UiBuilder::new().max_rect(play_r));
        if round_filled_btn(
            &mut p_ui,
            atlas,
            if playing || loading { Ic::Pause } else { Ic::Play },
            play_sz,
            22.0,
            p.acc,
            p.acc_ink,
            true,
            Some(if playing {
                "Пауза"
            } else if loading {
                "Отменить загрузку"
            } else {
                "Играть"
            }),
        )
        .clicked()
        {
            PLAYER.toggle();
        }

        // Кнопка «Следующий» реагирует на нажатие щупальцем мозга (tentacle_press 0..1)
        let tp = pulse.tentacle_press.clamp(0.0, 1.0);
        let next_tint = if tp > 0.02 {
            lerp_c(p.txt, p.acc, tp)
        } else {
            p.txt
        };
        let next_icon_sz = 18.0 * (1.0 - 0.16 * tp);
        let next_resp = icon_btn(
            ui,
            p,
            atlas,
            Ic::Next,
            34.0,
            next_icon_sz,
            tp > 0.15,
            Some(next_tint),
            false,
            Some("Следующий"),
        );
        pulse.next_btn_pos = Some(next_resp.rect.center());
        if next_resp.clicked() {
            PLAYER.next();
        }

        let rep_ic = if repeat == RepeatMode::One {
            Ic::RepeatOne
        } else {
            Ic::Repeat
        };
        if icon_btn(
            ui,
            p,
            atlas,
            rep_ic,
            34.0,
            16.5,
            repeat != RepeatMode::Off,
            None,
            false,
            Some("Повтор"),
        )
        .clicked()
        {
            PLAYER.set_repeat(repeat.next());
        }
    });
}

pub fn draw_seek(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    st: &mut PlayerBarState,
    alpha: f32,
    dt: f32,
) {
    let time = PLAYER.time_ms();
    let len = PLAYER.length_ms();
    let status = PLAYER.status();
    let track = PLAYER.current();
    let loading = matches!(status, DeckStatus::Opening | DeckStatus::Buffering);
    let live = track.is_some() && len <= 0 && !loading;
    let cy = rect.center().y;

    let time_w = 46.0;
    let bar_rect = Rect::from_min_max(
        Pos2::new(rect.left() + time_w + 10.0, rect.top()),
        Pos2::new(rect.right() - time_w - 10.0, rect.bottom()),
    );
    let resp = ui.interact(bar_rect, Id::new("pb_seek"), Sense::click_and_drag());
    if !live {
        let _ = resp.clone().on_hover_cursor(CursorIcon::PointingHand);
    }

    let hover_frac = resp.hover_pos().and_then(|pos| {
        if bar_rect.width() > 1.0 {
            Some(((pos.x - bar_rect.left()) / bar_rect.width()).clamp(0.0, 1.0))
        } else {
            None
        }
    });

    if !live && len > 0 && bar_rect.width() > 1.0 {
        if resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let f = (pos.x - bar_rect.left()) / bar_rect.width();
                if f.is_finite() {
                    st.drag_frac = Some(f.clamp(0.0, 1.0));
                }
            }
        } else if resp.drag_stopped() {
            if let Some(f) = st.drag_frac.take() {
                PLAYER.seek((f * len as f32) as i64);
            }
        } else if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let f = (pos.x - bar_rect.left()) / bar_rect.width();
                if f.is_finite() {
                    PLAYER.seek((f.clamp(0.0, 1.0) * len as f32) as i64);
                }
            }
        } else if !ui.input(|i| i.pointer.primary_down()) {
            st.drag_frac = None;
        }
    } else {
        st.drag_frac = None;
    }

    let frac = st.drag_frac.unwrap_or_else(|| {
        if len > 0 {
            (time as f32 / len as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    let shown_time = st
        .drag_frac
        .map(|f| (f * len as f32) as i64)
        .unwrap_or(time);

    let num_font = FontId::new(FS_SM, FontFamily::Proportional);
    ui.painter().text(
        Pos2::new(rect.left() + time_w, cy),
        Align2::RIGHT_CENTER,
        fmt_ms(shown_time),
        num_font.clone(),
        with_alpha(p.txt, 0.78 * alpha),
    );
    ui.painter().text(
        Pos2::new(rect.right() - time_w, cy),
        Align2::LEFT_CENTER,
        if live {
            "LIVE".to_string()
        } else if loading && len <= 0 {
            "--:--".to_string()
        } else {
            fmt_ms(len)
        },
        num_font,
        with_alpha(
            if live { p.critical } else { p.txt },
            (if live { 1.0 } else { 0.78 }) * alpha,
        ),
    );

    // Плавная анимация толщины полосы прогресса (4 ↔ 6 px)
    let active_bar = hover_frac.is_some() || st.drag_frac.is_some();
    let target_h = if active_bar { 6.0 } else { 4.0 };
    st.seek_h += (target_h - st.seek_h) * (1.0 - (-dt.clamp(0.001, 0.1) * 18.0).exp());
    if (st.seek_h - target_h).abs() > 0.05 {
        ui.ctx().request_repaint();
    }
    let h = st.seek_h;
    let r = CornerRadius::same((h * 0.5).ceil() as u8);
    let track_r = Rect::from_min_max(
        Pos2::new(bar_rect.left(), cy - h * 0.5),
        Pos2::new(bar_rect.right(), cy + h * 0.5),
    );
    ui.painter()
        .rect_filled(track_r, r, with_alpha(p.txt, 0.16 * alpha));

    if live {
        ui.painter()
            .rect_filled(track_r, r, with_alpha(p.acc, 0.55 * alpha));
    } else {
        if let Some(hf) = hover_frac {
            if hf > frac {
                let hr = Rect::from_min_max(
                    track_r.min,
                    Pos2::new(bar_rect.left() + bar_rect.width() * hf, track_r.bottom()),
                );
                ui.painter()
                    .rect_filled(hr, r, with_alpha(p.txt, 0.14 * alpha));
            }
        }
        let fill_w = bar_rect.width() * frac;
        if fill_w > 0.5 {
            let fr = Rect::from_min_max(
                track_r.min,
                Pos2::new(bar_rect.left() + fill_w, track_r.bottom()),
            );
            let c_left = with_alpha(p.acc, alpha);
            let c_right = with_alpha(lerp_c(p.acc, p.c2, 0.6), alpha);
            if c_left == c_right || fill_w < h * 1.5 {
                ui.painter().rect_filled(fr, r, c_left);
            } else {
                // Горизонтальный градиент p.acc → lerp(p.acc, p.c2, 0.6) в едином неперекрывающемся меше капсулы
                let cr_r = h * 0.5;
                let x0 = fr.left() + cr_r;
                let x1 = (fr.right() - cr_r).max(x0);
                let mut m = Mesh::default();
                let segs = 6usize;
                // Левый полукруг (от π/2 до 3π/2)
                let lc_idx = m.vertices.len() as u32;
                m.vertices.push(Vertex { pos: Pos2::new(x0, cy), uv: Pos2::ZERO, color: c_left });
                for k in 0..=segs {
                    let ang = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (k as f32 / segs as f32);
                    m.vertices.push(Vertex {
                        pos: Pos2::new(x0 + ang.cos() * cr_r, cy + ang.sin() * cr_r),
                        uv: Pos2::ZERO,
                        color: c_left,
                    });
                }
                for k in 0..segs as u32 {
                    m.indices.extend_from_slice(&[lc_idx, lc_idx + 1 + k, lc_idx + 2 + k]);
                }
                // Центральный градиентный прямоугольник
                let q = m.vertices.len() as u32;
                m.vertices.push(Vertex { pos: Pos2::new(x0, fr.top()), uv: Pos2::ZERO, color: c_left });
                m.vertices.push(Vertex { pos: Pos2::new(x1, fr.top()), uv: Pos2::ZERO, color: c_right });
                m.vertices.push(Vertex { pos: Pos2::new(x1, fr.bottom()), uv: Pos2::ZERO, color: c_right });
                m.vertices.push(Vertex { pos: Pos2::new(x0, fr.bottom()), uv: Pos2::ZERO, color: c_left });
                m.indices.extend_from_slice(&[q, q + 1, q + 2, q, q + 2, q + 3]);
                // Правый полукруг (от -π/2 до π/2)
                let rc_idx = m.vertices.len() as u32;
                m.vertices.push(Vertex { pos: Pos2::new(x1, cy), uv: Pos2::ZERO, color: c_right });
                for k in 0..=segs {
                    let ang = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (k as f32 / segs as f32);
                    m.vertices.push(Vertex {
                        pos: Pos2::new(x1 + ang.cos() * cr_r, cy + ang.sin() * cr_r),
                        uv: Pos2::ZERO,
                        color: c_right,
                    });
                }
                for k in 0..segs as u32 {
                    m.indices.extend_from_slice(&[rc_idx, rc_idx + 1 + k, rc_idx + 2 + k]);
                }
                ui.painter().add(Shape::mesh(m));
            }
        }
        if active_bar {
            let kr = 6.0;
            let kx = (bar_rect.left() + fill_w).clamp(bar_rect.left() + kr, bar_rect.right() - kr);
            ui.painter()
                .circle_filled(Pos2::new(kx, cy), 10.0, with_alpha(p.acc, 0.25 * alpha));
            ui.painter().circle_filled(
                Pos2::new(kx, cy),
                kr,
                with_alpha(if p.dark { Color32::WHITE } else { p.txt }, alpha),
            );
        }
        // Плавающая подсказка времени при наведении или скраббинге
        let tip_layer = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            Id::new("seek_tip"),
        ));
        if let Some(df) = st.drag_frac.filter(|_| len > 0) {
            let at = fmt_ms((df * len as f32) as i64);
            let tr = Rect::from_center_size(
                Pos2::new(bar_rect.center().x, bar_rect.top() - 28.0),
                Vec2::new(82.0, 32.0),
            );
            let tip_bg = with_alpha(p.card2, 1.0);
            let tip_cr = CornerRadius::same(R_BTN as u8);
            tip_layer.add(egui::Shape::from(p.popup_shadow().as_shape(tr, tip_cr)));
            tip_layer.rect(tr, tip_cr, tip_bg, p.popup_stroke(), egui::StrokeKind::Inside);
            tip_layer.text(
                tr.center(),
                Align2::CENTER_CENTER,
                at,
                FontId::new(FS_TITLE, font_semibold()),
                p.acc,
            );
        } else if let Some(hf) = hover_frac.filter(|_| len > 0) {
            let at = fmt_ms((hf * len as f32) as i64);
            let tx = (bar_rect.left() + hf * bar_rect.width())
                .clamp(bar_rect.left() + 26.0, bar_rect.right() - 26.0);
            let tr = Rect::from_center_size(
                Pos2::new(tx, bar_rect.top() - 18.0),
                Vec2::new(50.0, 22.0),
            );
            let tip_bg = with_alpha(p.card2, 1.0);
            let tip_cr = CornerRadius::same(R_SM as u8);
            tip_layer.add(egui::Shape::from(p.popup_shadow().as_shape(tr, tip_cr)));
            tip_layer.rect(tr, tip_cr, tip_bg, p.popup_stroke(), egui::StrokeKind::Inside);
            tip_layer.text(
                tr.center(),
                Align2::CENTER_CENTER,
                at,
                FontId::new(FS_SM, font_medium()),
                p.txt,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_mini_player(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    look: &Look,
    pulse: &mut PulseState,
    imm: &mut ImmersionState,
    brain: &mut BrainEngine,
    st: &mut PlayerBarState,
    atlas: &mut IconAtlas,
    dt: f32,
) {
    let track = PLAYER.current();
    let playing = PLAYER.status() == DeckStatus::Playing;

    let top_safe = if cfg!(target_os = "macos") { 26.0 } else { 8.0 };
    let controls_h = 72.0;
    let safe_h = rect.height().max(1.0);
    let safe_w = rect.width().max(1.0);
    let text_scale = if safe_h < 220.0 { 0.52 } else { 0.65 };
    let text_reserve = 18.0 * 2.5 * text_scale + 10.0;
    let core_zone = (safe_h - top_safe - controls_h - text_reserve).max(48.0);
    let center_y = ((top_safe + core_zone * 0.5) / safe_h).clamp(0.22, 0.50);
    let base_span = safe_w.min(safe_h * 0.92).max(1.0);
    let scale_k = ((core_zone * 0.48) / (base_span * 0.36)).clamp(0.32, 0.92);

    if look.brain {
        brain.draw(
            ui,
            rect,
            p,
            look,
            pulse,
            imm,
            dt,
            false,
            Vec2::new(0.5, center_y),
            scale_k,
            1.0,
            controls_h,
            text_scale,
            true,
            false,
            false,
            None,
            1.0,
        );
    }

    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + top_safe),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 4.0),
    );
    let tr_rect = Rect::from_min_max(
        Pos2::new(inner.left(), (inner.bottom() - 40.0).max(inner.top())),
        inner.max,
    );
    let seek_rect = Rect::from_min_max(
        Pos2::new(inner.left(), (tr_rect.top() - 26.0).max(inner.top())),
        Pos2::new(inner.right(), tr_rect.top()),
    );

    if !look.brain {
        let stage_r = Rect::from_min_max(
            Pos2::new(inner.left() + 8.0, inner.top()),
            Pos2::new(inner.right() - 8.0, seek_rect.top().max(inner.top() + 24.0)),
        );
        if let Some(ref t) = track {
            let artists = t.artists_str();
            let has_artists = !artists.trim().is_empty();
            let title_y = if has_artists {
                stage_r.center().y - 9.0
            } else {
                stage_r.center().y
            };
            text_trunc(
                ui.painter(),
                Pos2::new(stage_r.center().x, title_y),
                Align2::CENTER_CENTER,
                &t.full_title(),
                FontId::new(FS_TITLE, font_bold()),
                p.txt,
                stage_r.width().max(20.0),
            );
            if has_artists {
                text_trunc(
                    ui.painter(),
                    Pos2::new(stage_r.center().x, stage_r.center().y + 11.0),
                    Align2::CENTER_CENTER,
                    &artists,
                    FontId::new(FS_SM, FontFamily::Proportional),
                    p.muted,
                    stage_r.width().max(20.0),
                );
            }
        } else {
            text_trunc(
                ui.painter(),
                stage_r.center(),
                Align2::CENTER_CENTER,
                "Melos",
                FontId::new(FS_TITLE, font_bold()),
                p.txt,
                stage_r.width().max(20.0),
            );
        }
    }

    draw_seek(ui, seek_rect, p, st, 1.0, dt);

    let mut tr_ui = ui.new_child(egui::UiBuilder::new().max_rect(tr_rect));
    tr_ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let total = 40.0 * 4.0 + 34.0;
        let pad = ((tr_rect.width() - total) * 0.5).max(0.0);
        if pad > 0.0 {
            ui.add_space(pad);
        }

        let liked = track
            .as_ref()
            .map(|t| PLAYER.is_liked(&t.media_id))
            .unwrap_or(false);
        let disliked = track
            .as_ref()
            .map(|t| LIBRARY.is_disliked(t))
            .unwrap_or(false);
        let has_track = track.is_some();
        let idle_tint = with_alpha(p.txt, 0.86);
        let dim_tint = with_alpha(p.txt, 0.28);

        let like_clicked = ui
            .add_enabled_ui(has_track, |ui| {
                icon_btn(
                    ui,
                    p,
                    atlas,
                    if liked { Ic::HeartOn } else { Ic::Heart },
                    40.0,
                    20.0,
                    false,
                    Some(if !has_track {
                        dim_tint
                    } else if liked {
                        p.acc
                    } else {
                        idle_tint
                    }),
                    false,
                    has_track.then_some(if liked {
                        "Убрать из избранного"
                    } else {
                        "В избранное"
                    }),
                )
            })
            .inner
            .clicked();
        if like_clicked {
            if let Some(ref t) = track {
                PLAYER.toggle_like(t.clone());
                if !liked {
                    post_ui(UiCmd::BrainHeart);
                }
            }
        }
        if icon_btn(
            ui,
            p,
            atlas,
            Ic::Prev,
            40.0,
            21.0,
            false,
            Some(idle_tint),
            false,
            Some("Предыдущий"),
        )
        .clicked()
        {
            PLAYER.prev();
        }
        if round_filled_btn(
            ui,
            atlas,
            if playing { Ic::Pause } else { Ic::Play },
            34.0,
            19.0,
            p.acc,
            p.acc_ink,
            true,
            Some(if playing { "Пауза" } else { "Играть" }),
        )
        .clicked()
        {
            PLAYER.toggle();
        }
        let next_r = icon_btn(
            ui,
            p,
            atlas,
            Ic::Next,
            40.0,
            21.0,
            false,
            Some(idle_tint),
            false,
            Some("Следующий"),
        );
        pulse.next_btn_pos = Some(next_r.rect.center());
        if next_r.clicked() {
            PLAYER.next();
        }
        let dislike_clicked = ui
            .add_enabled_ui(has_track, |ui| {
                icon_btn(
                    ui,
                    p,
                    atlas,
                    if disliked { Ic::DislikeOn } else { Ic::Dislike },
                    40.0,
                    20.0,
                    false,
                    Some(if !has_track {
                        dim_tint
                    } else if disliked {
                        p.acc
                    } else {
                        idle_tint
                    }),
                    false,
                    has_track.then_some(if disliked {
                        "Убрать из «Не нравится»"
                    } else {
                        "Не нравится"
                    }),
                )
            })
            .inner
            .clicked();
        if dislike_clicked {
            if let Some(ref t) = track {
                PLAYER.toggle_dislike(t.clone());
            }
        }
    });
}
