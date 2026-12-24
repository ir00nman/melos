use crate::audio::player::PLAYER;
use crate::core::now_ms;
use crate::library::Library;
use crate::ui::brain::smooth01;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::immersion::spring_step;
use crate::ui::kit::{folder_tab_bar, search_input, FolderTab};
use crate::ui::rows::track_row;
use crate::ui::state::{LyricsTracker, NavState, PulseState, SideTab};
use crate::ui::theme::{font_medium, lerp_c, mul_alpha, with_alpha, Look, Palette, FS_BODY, R_LG, R_SM};
use egui::{Color32, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, ScrollArea, Sense, Ui, Vec2};
use std::sync::Arc;

enum PlainLyricRow {
    Gap(f32),
    Line(Arc<egui::Galley>, f32),
}

pub struct SidePanelState {
    pub queue_filter: String,
    pub dragging_idx: Option<usize>,
    pub drag_dy: f32,
    pub last_lyric_line: isize,
    pub last_lyric_mid: String,
    pub lyric_focus: f32,
    pub lyric_focus_vel: f32,
    pub lyric_focus_target: f32,
    pub lyric_scroll_y: f32,
    pub lyric_scroll_vel: f32,
    pub lyric_scroll_target: f32,
    pub lyric_scroll_init: bool,
    pub lyric_manual_until: i64,
    lyric_cache_key: (String, i32, i32),
    lyric_galleys: Vec<(Arc<egui::Galley>, f32)>,
    plain_cache_key: (String, i32, i32),
    plain_rows: Vec<PlainLyricRow>,
    pub last_side_tab: SideTab,
    pub last_queue_idx: isize,
}

impl SidePanelState {
    pub fn new() -> Self {
        Self {
            queue_filter: String::new(),
            dragging_idx: None,
            drag_dy: 0.0,
            last_lyric_line: -1,
            last_lyric_mid: String::new(),
            lyric_focus: -1.0,
            lyric_focus_vel: 0.0,
            lyric_focus_target: -1.0,
            lyric_scroll_y: 0.0,
            lyric_scroll_vel: 0.0,
            lyric_scroll_target: 0.0,
            lyric_scroll_init: false,
            lyric_manual_until: 0,
            lyric_cache_key: (String::new(), 0, 0),
            lyric_galleys: Vec::new(),
            plain_cache_key: (String::new(), 0, 0),
            plain_rows: Vec::new(),
            last_side_tab: SideTab::Queue,
            last_queue_idx: -1,
        }
    }

    pub fn is_animating(&self) -> bool {
        (self.lyric_focus - self.lyric_focus_target).abs() > 0.003
            || self.lyric_focus_vel.abs() > 0.008
            || (self.lyric_scroll_init
                && ((self.lyric_scroll_y - self.lyric_scroll_target).abs() > 0.35
                    || self.lyric_scroll_vel.abs() > 0.8))
    }

    fn reset_lyric_anim(&mut self) {
        self.last_lyric_line = -1;
        self.lyric_focus = -1.0;
        self.lyric_focus_vel = 0.0;
        self.lyric_focus_target = -1.0;
        self.lyric_scroll_y = 0.0;
        self.lyric_scroll_vel = 0.0;
        self.lyric_scroll_target = 0.0;
        self.lyric_scroll_init = false;
        self.lyric_manual_until = 0;
        self.lyric_cache_key.0.clear();
        self.lyric_galleys.clear();
        self.plain_cache_key.0.clear();
        self.plain_rows.clear();
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_side_panel(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    look: &Look,
    nav: &mut NavState,
    pulse: &PulseState,
    lyrics: &LyricsTracker,
    st: &mut SidePanelState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    chrome_alpha: f32,
    closable: bool,
    dt: f32,
) {
    if chrome_alpha <= 0.01 {
        return;
    }
    // Блокируем прокликивание пустых областей панели сквозь неё в Brain
    let _ = ui.interact(rect, Id::new("side_panel_bg"), Sense::click_and_drag());
    // Заливаем ТОЛЬКО тело под 42px полосой вкладок (чтобы в стеклянном режиме не было тройного наложения альфы)
    let ppp = ui.ctx().pixels_per_point().max(1.0);
    let tab_bot = ((rect.top() + 42.0) * ppp).round() / ppp;
    let card_col = mul_alpha(p.card, chrome_alpha);
    let body_bg = Rect::from_min_max(Pos2::new(rect.left(), tab_bot), rect.max);
    let cr_body = CornerRadius {
        nw: 0,
        ne: 0,
        sw: R_LG as u8,
        se: R_LG as u8,
    };
    if let Some(mut sh) = p.card_shadow() {
        sh.color = mul_alpha(sh.color, chrome_alpha);
        let sc = ui.painter_at(Rect::from_min_max(
            Pos2::new(rect.left() - 16.0, tab_bot),
            Pos2::new(rect.right() + 16.0, rect.bottom() + 18.0),
        ));
        sc.add(egui::Shape::from(sh.as_shape(body_bg, cr_body)));
    }
    ui.painter().rect_filled(body_bg, cr_body, card_col);
    if !p.dark {
        let bp = ui.painter_at(Rect::from_min_max(
            Pos2::new(rect.left() - 1.0, tab_bot + 1.0),
            Pos2::new(rect.right() + 1.0, rect.bottom() + 1.0),
        ));
        bp.rect_stroke(
            body_bg,
            cr_body,
            egui::Stroke::new(1.0_f32, mul_alpha(p.card_stroke().color, chrome_alpha)),
            egui::StrokeKind::Inside,
        );
    }

    let queue = PLAYER.queue();
    let q_badge = (!queue.is_empty()).then(|| queue.len().to_string());
    let tabs = [
        FolderTab {
            id: SideTab::Lyrics,
            label: "Текст",
            icon: Ic::Lyrics,
            badge: None,
        },
        FolderTab {
            id: SideTab::Queue,
            label: "Очередь",
            icon: Ic::Queue,
            badge: q_badge,
        },
    ];

    let mut sp_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    sp_ui.set_clip_rect(ui.clip_rect().intersect(rect));
    sp_ui.multiply_opacity(chrome_alpha);
    let mut tab = nav.side_tab;
    let mut closed = false;
    if folder_tab_bar(
        &mut sp_ui,
        p,
        atlas,
        &tabs,
        &mut tab,
        if closable { Some(&mut closed) } else { None },
    ) {
        nav.set_side_tab(tab);
    }
    if closed {
        nav.side_drawer = false;
    }

    if st.last_side_tab != nav.side_tab {
        st.last_side_tab = nav.side_tab;
        st.reset_lyric_anim();
        st.last_queue_idx = -1;
    }

    let body_r = Rect::from_min_max(
        Pos2::new(rect.left() + 10.0, rect.top() + 50.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 8.0),
    );
    let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body_r));
    body_ui.set_clip_rect(ui.clip_rect().intersect(body_r));
    body_ui.multiply_opacity(chrome_alpha);

    match nav.side_tab {
        SideTab::Lyrics => draw_lyrics_tab(&mut body_ui, p, lyrics, st, dt),
        SideTab::Queue => draw_queue_tab(&mut body_ui, p, look, nav, pulse, st, images, atlas),
    }
}

fn draw_lyrics_tab(
    ui: &mut Ui,
    p: &Palette,
    lyrics: &LyricsTracker,
    st: &mut SidePanelState,
    dt: f32,
) {
    if st.last_lyric_mid != lyrics.media_id {
        st.last_lyric_mid = lyrics.media_id.clone();
        st.reset_lyric_anim();
    }
    let track = PLAYER.current();
    if track.is_none() {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Текст появится у играющего трека")
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.muted),
            );
        });
        return;
    }
    if lyrics.loading {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Ищу текст…")
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.muted),
            );
        });
        return;
    }
    let Some(ref l) = lyrics.lyrics else {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Текст не найден")
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.muted),
            );
        });
        return;
    };

    if let Some(lines) = l.synced.as_ref().filter(|v| !v.is_empty()) {
        let now_ms_val = now_ms();
        let pos_ms = PLAYER.audible_time_ms() + 220;
        let cur: isize = lines
            .iter()
            .rposition(|ln| ln.start_ms <= pos_ms)
            .map(|i| i as isize)
            .unwrap_or(-1);
        let line_changed = cur != st.last_lyric_line;
        st.last_lyric_line = cur;

        let target_focus = cur as f32;
        st.lyric_focus_target = target_focus;
        if st.lyric_focus < -0.5 || (target_focus - st.lyric_focus).abs() > 4.0 {
            st.lyric_focus = target_focus;
            st.lyric_focus_vel = 0.0;
        } else {
            spring_step(
                &mut st.lyric_focus,
                &mut st.lyric_focus_vel,
                target_focus,
                9.5,
                dt,
            );
            if (st.lyric_focus - target_focus).abs() < 0.001 && st.lyric_focus_vel.abs() < 0.003 {
                st.lyric_focus = target_focus;
                st.lyric_focus_vel = 0.0;
            }
        }

        // При ручной прокрутке (колесо/тачпад/перетаскивание скроллбара) не мешаем пользователю 2.5 сек
        let viewport_rect = ui.available_rect_before_wrap();
        let ptr_in = ui.rect_contains_pointer(viewport_rect);
        let user_scrolling = ptr_in
            && ui.ctx().input(|i| {
                i.raw_scroll_delta.y.abs() > 0.5
                    || i.smooth_scroll_delta.y.abs() > 0.5
                    || i.pointer.primary_down()
            });
        if user_scrolling {
            st.lyric_manual_until = now_ms_val + 2500;
            st.lyric_scroll_vel = 0.0;
        }
        let auto_follow = cur >= 0 && now_ms_val >= st.lyric_manual_until;

        // Постоянный шрифт и кэш вёрстки для всех строк — рамки, ширина и переносы строк никогда не прыгают
        let avail_w = viewport_rect.width().max(80.0);
        let wrap_w = (avail_w - 32.0).max(60.0);
        let ppp = ui.ctx().pixels_per_point().max(1.0);
        let snap_px = |v: f32| (v * ppp).round() / ppp;
        let cache_key = (
            lyrics.media_id.clone(),
            wrap_w.round() as i32,
            (ppp * 100.0).round() as i32,
        );
        if st.lyric_cache_key != cache_key || st.lyric_galleys.len() != lines.len() {
            st.lyric_cache_key = cache_key;
            let font = FontId::new(FS_BODY, font_medium());
            st.lyric_galleys = lines
                .iter()
                .map(|line| {
                    let trimmed = line.text.trim();
                    let is_pause = trimmed.is_empty();
                    let txt = if is_pause { "♪" } else { trimmed };
                    let mut job = egui::text::LayoutJob::default();
                    job.wrap.max_width = wrap_w;
                    job.halign = egui::Align::Center;
                    job.append(
                        txt,
                        0.0,
                        egui::TextFormat {
                            font_id: font.clone(),
                            line_height: Some(23.0),
                            color: Color32::PLACEHOLDER,
                            ..Default::default()
                        },
                    );
                    let g = ui.painter().layout_job(job);
                    let row_h = g.size().y + if is_pause { 12.0 } else { 16.0 };
                    (g, row_h)
                })
                .collect();
        }
        let mut row_centers = Vec::with_capacity(st.lyric_galleys.len());
        let mut y_acc = 32.0_f32;
        for &(_, row_h) in &st.lyric_galleys {
            row_centers.push(y_acc + row_h * 0.5);
            y_acc += row_h;
        }
        let total_content_h = y_acc + 64.0;
        let max_scroll = (total_content_h - viewport_rect.height()).max(0.0);

        let mut drive_scroll = false;
        if auto_follow {
            let idx = (cur as usize).min(row_centers.len().saturating_sub(1));
            let desired = (row_centers[idx] - viewport_rect.height() * 0.45).clamp(0.0, max_scroll);
            st.lyric_scroll_target = desired;
            if !st.lyric_scroll_init || (desired - st.lyric_scroll_y).abs() > viewport_rect.height() * 2.5 {
                st.lyric_scroll_y = desired;
                st.lyric_scroll_vel = 0.0;
                st.lyric_scroll_init = true;
                drive_scroll = true;
            } else if (st.lyric_scroll_y - desired).abs() >= 0.25 || st.lyric_scroll_vel.abs() >= 0.5 {
                spring_step(
                    &mut st.lyric_scroll_y,
                    &mut st.lyric_scroll_vel,
                    desired,
                    8.0,
                    dt,
                );
                if (st.lyric_scroll_y - desired).abs() < 0.25 && st.lyric_scroll_vel.abs() < 0.5 {
                    st.lyric_scroll_y = desired;
                    st.lyric_scroll_vel = 0.0;
                }
                drive_scroll = true;
            } else if line_changed {
                drive_scroll = true;
            }
        }

        let mut sa = ScrollArea::vertical()
            .id_salt("side_lyrics_scroll")
            .auto_shrink([false, false]);
        if drive_scroll {
            sa = sa.vertical_scroll_offset(st.lyric_scroll_y);
        }
        let out = sa.show(ui, |ui| {
            // Нулевой item_spacing.y гарантирует точное совпадение row_centers с реальными координатами строк
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(32.0);
            let row_w = ui.available_width();
            for (i, (line, (galley, row_h))) in lines.iter().zip(st.lyric_galleys.iter()).enumerate() {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(row_w, *row_h), Sense::click());
                if r.bottom() < viewport_rect.top() - 4.0 || r.top() > viewport_rect.bottom() + 4.0 {
                    continue;
                }
                let dist = i as f32 - st.lyric_focus;
                let ad = dist.abs();
                let focus = smooth01(1.0 - ad);
                let dim_alpha = if dist < 0.0 {
                    (0.46 - 0.06 * (ad - 1.0).max(0.0)).clamp(0.20, 0.46)
                } else {
                    (0.54 - 0.07 * (ad - 1.0).max(0.0)).clamp(0.22, 0.54)
                };
                let top_k = ((r.bottom() - viewport_rect.top()) / 28.0).clamp(0.0, 1.0);
                let bot_k = ((viewport_rect.bottom() - r.top()) / 28.0).clamp(0.0, 1.0);
                let edge_k = smooth01(top_k.min(bot_k));
                let muted_col = with_alpha(p.muted, dim_alpha);
                let col = mul_alpha(lerp_c(muted_col, p.acc, focus), edge_k);

                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() && focus < 0.5 {
                    ui.painter().rect_filled(
                        r.shrink2(Vec2::new(6.0, 2.0)),
                        CornerRadius::same(R_SM as u8),
                        with_alpha(p.txt, 0.045 * edge_k),
                    );
                }
                let pos = Pos2::new(
                    snap_px(r.center().x - galley.rect.center().x),
                    snap_px(r.center().y - galley.rect.center().y),
                );
                ui.painter()
                    .galley_with_override_text_color(pos, Arc::clone(galley), col);
                if resp.clicked() {
                    st.lyric_manual_until = 0;
                    PLAYER.seek(line.start_ms);
                }
            }
            ui.add_space(64.0);
        });
        if !drive_scroll {
            st.lyric_scroll_y = out.state.offset.y;
            if !auto_follow {
                st.lyric_scroll_target = out.state.offset.y;
            }
            st.lyric_scroll_init = true;
        }
    } else {
        let viewport_rect = ui.available_rect_before_wrap();
        let avail_w = viewport_rect.width().max(80.0);
        let wrap_w = (avail_w - 32.0).max(60.0);
        let ppp = ui.ctx().pixels_per_point().max(1.0);
        let snap_px = |v: f32| (v * ppp).round() / ppp;
        let cache_key = (
            lyrics.media_id.clone(),
            wrap_w.round() as i32,
            (ppp * 100.0).round() as i32,
        );
        if st.plain_cache_key != cache_key {
            st.plain_cache_key = cache_key;
            let font = FontId::new(FS_BODY, font_medium());
            let mut rows = Vec::new();
            let mut prev_gap = true;
            for raw in l.plain.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
                let txt = raw.trim();
                if txt.is_empty() {
                    if !prev_gap {
                        rows.push(PlainLyricRow::Gap(14.0));
                        prev_gap = true;
                    }
                    continue;
                }
                prev_gap = false;
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = wrap_w;
                job.halign = egui::Align::Center;
                job.append(
                    txt,
                    0.0,
                    egui::TextFormat {
                        font_id: font.clone(),
                        line_height: Some(22.0),
                        color: Color32::PLACEHOLDER,
                        ..Default::default()
                    },
                );
                let g = ui.painter().layout_job(job);
                let row_h = g.size().y + 6.0;
                rows.push(PlainLyricRow::Line(g, row_h));
            }
            while matches!(rows.last(), Some(PlainLyricRow::Gap(_))) {
                rows.pop();
            }
            st.plain_rows = rows;
        }

        ScrollArea::vertical()
            .id_salt("side_lyrics_plain")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(20.0);
                let row_w = ui.available_width();
                for item in &st.plain_rows {
                    match item {
                        PlainLyricRow::Gap(h) => ui.add_space(*h),
                        PlainLyricRow::Line(galley, row_h) => {
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(row_w, *row_h),
                                Sense::hover(),
                            );
                            if r.bottom() < viewport_rect.top() - 4.0
                                || r.top() > viewport_rect.bottom() + 4.0
                            {
                                continue;
                            }
                            let top_k =
                                ((r.bottom() - viewport_rect.top()) / 24.0).clamp(0.0, 1.0);
                            let bot_k =
                                ((viewport_rect.bottom() - r.top()) / 24.0).clamp(0.0, 1.0);
                            let edge_k = smooth01(top_k.min(bot_k));
                            let col = with_alpha(p.txt, 0.90 * edge_k);
                            let pos = Pos2::new(
                                snap_px(r.center().x - galley.rect.center().x),
                                snap_px(r.center().y - galley.rect.center().y),
                            );
                            ui.painter()
                                .galley_with_override_text_color(pos, Arc::clone(galley), col);
                        }
                    }
                }
                ui.add_space(40.0);
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_queue_tab(
    ui: &mut Ui,
    p: &Palette,
    look: &Look,
    nav: &mut NavState,
    pulse: &PulseState,
    st: &mut SidePanelState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
) {
    let queue = PLAYER.queue();
    let cur_idx = PLAYER.index();
    if queue.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Очередь пуста")
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.muted),
            );
        });
        return;
    }

    let filter_id = Id::new("queue_filter");
    let show_filter = queue.len() > 4 || !st.queue_filter.is_empty();
    if show_filter {
        let (fresp, _) = search_input(
            ui,
            p,
            atlas,
            filter_id,
            &mut st.queue_filter,
            "Фильтр в очереди",
            36.0,
        );
        if nav.focus_filter_req && matches!(nav.current(), crate::ui::state::Screen::Home) {
            fresp.request_focus();
            nav.focus_filter_req = false;
        }
        let had_focus = fresp.has_focus()
            || fresp.lost_focus()
            || ui.ctx().memory(|m| m.had_focus_last_frame(filter_id));
        if nav.clear_filter_req && had_focus {
            st.queue_filter.clear();
            ui.ctx().memory_mut(|m| m.surrender_focus(filter_id));
            nav.clear_filter_req = false;
        }
        ui.add_space(6.0);
    }

    let q = st.queue_filter.trim().to_string();
    let draggable = q.is_empty() && queue.len() > 1;
    if !draggable || st.dragging_idx.is_some_and(|i| i >= queue.len()) {
        st.dragging_idx = None;
        st.drag_dy = 0.0;
    }
    let row_h = 52.0f32;
    let visible: Vec<(usize, &crate::core::model::Track)> = queue
        .iter()
        .enumerate()
        .filter(|(_, t)| q.is_empty() || Library::track_matches(t, &q))
        .collect();

    let scroll_to_cur = q.is_empty() && cur_idx >= 0 && cur_idx != st.last_queue_idx;
    if cur_idx >= 0 {
        st.last_queue_idx = cur_idx;
    }

    let mut drop_move: Option<(usize, usize)> = None;
    let mut jump_to: Option<usize> = None;
    let mut remove_idx: Option<usize> = None;

    ScrollArea::vertical()
        .id_salt("side_queue_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let list_top_y = ui.cursor().top();
            let ptr_y = ui.ctx().input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos())).map(|p| p.y);
            let target_slot: Option<usize> = st.dragging_idx.map(|from| {
                if let Some(py) = ptr_y {
                    let idx = ((py - list_top_y) / row_h).floor() as isize;
                    idx.clamp(0, queue.len() as isize - 1) as usize
                } else {
                    let delta = (st.drag_dy / row_h).round() as isize;
                    (from as isize + delta).clamp(0, queue.len() as isize - 1) as usize
                }
            });

            for &(orig_i, track) in &visible {
                let past = (orig_i as isize) < cur_idx;
                let is_dragged = st.dragging_idx == Some(orig_i);
                let row_top = ui.cursor().top();
                let is_vis = row_top + row_h >= ui.clip_rect().top() - 100.0
                    && row_top <= ui.clip_rect().bottom() + 100.0;
                if !is_vis && !(scroll_to_cur && orig_i as isize == cur_idx) && !is_dragged {
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 48.0), Sense::hover());
                    continue;
                }

                // Индикатор целевой позиции перетаскивания (работает и для прошлых, и для будущих треков)
                if let (Some(from), Some(to)) = (st.dragging_idx, target_slot) {
                    if to == orig_i && to < from {
                        let y = ui.cursor().top();
                        ui.painter().line_segment(
                            [
                                Pos2::new(ui.min_rect().left() + 20.0, y),
                                Pos2::new(ui.max_rect().right() - 6.0, y),
                            ],
                            egui::Stroke::new(2.0_f32, p.acc),
                        );
                    }
                }

                let row_resp = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    // Ручка перетаскивания (или пустой слот 18 px, чтобы строки не прыгали при фильтрации)
                    if draggable {
                        let (hr, hresp) = ui.allocate_exact_size(Vec2::new(18.0, 44.0), Sense::drag());
                        let hresp = hresp.on_hover_cursor(CursorIcon::Grab);
                        if hresp.drag_started() {
                            st.dragging_idx = Some(orig_i);
                            st.drag_dy = 0.0;
                        }
                        if hresp.dragged() && st.dragging_idx == Some(orig_i) {
                            st.drag_dy += hresp.drag_delta().y;
                        }
                        if hresp.drag_stopped() && st.dragging_idx == Some(orig_i) {
                            if let Some(to) = target_slot {
                                if to != orig_i {
                                    drop_move = Some((orig_i, to));
                                }
                            }
                            st.dragging_idx = None;
                            st.drag_dy = 0.0;
                        }
                        if is_dragged {
                            ui.painter().rect_filled(
                                hr,
                                CornerRadius::same(R_SM as u8),
                                with_alpha(p.acc, 0.20),
                            );
                        }
                        atlas.paint_icon(
                            ui.ctx(),
                            ui.painter(),
                            hr.center(),
                            13.0,
                            Ic::Grip,
                            if is_dragged {
                                p.acc
                            } else {
                                with_alpha(p.muted, if past { 0.35 } else { 0.55 })
                            },
                        );
                    } else if queue.len() > 1 {
                        ui.add_space(18.0);
                    }

                    let act = track_row(
                        ui,
                        track,
                        orig_i,
                        p,
                        look,
                        pulse,
                        images,
                        atlas,
                        true,
                        true,
                        false,
                        true,
                        if is_dragged {
                            0.35
                        } else if past {
                            0.55
                        } else {
                            1.0
                        },
                        &q,
                        None,
                    );
                    if act.play {
                        jump_to = Some(orig_i);
                    }
                    if act.remove {
                        remove_idx = Some(orig_i);
                    }
                });
                if scroll_to_cur && orig_i as isize == cur_idx {
                    row_resp.response.scroll_to_me(Some(egui::Align::Center));
                }

                if let (Some(from), Some(to)) = (st.dragging_idx, target_slot) {
                    if to == orig_i && to > from {
                        let y = ui.cursor().top();
                        ui.painter().line_segment(
                            [
                                Pos2::new(ui.min_rect().left() + 20.0, y),
                                Pos2::new(ui.max_rect().right() - 6.0, y),
                            ],
                            egui::Stroke::new(2.0_f32, p.acc),
                        );
                    }
                }
            }
            ui.add_space(16.0);
        });

    if st.dragging_idx.is_some() && !ui.input(|i| i.pointer.primary_down()) {
        st.dragging_idx = None;
        st.drag_dy = 0.0;
    }
    if let Some((from, to)) = drop_move {
        PLAYER.move_item(from, to);
    } else if let Some(idx) = jump_to {
        PLAYER.jump(idx);
    } else if let Some(idx) = remove_idx {
        PLAYER.remove_at(idx);
    }
}
