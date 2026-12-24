use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::core::model::{NodeItem, NodeKind, Track};
use crate::core::{now_ms, toast_short, SETTINGS};
use crate::download::{DownloadState, DOWNLOADS, DOWNLOAD_INDEX};
use crate::library::LIBRARY;
use crate::platform::{copy_to_clipboard, open_url};
use crate::search::norm;
use crate::services::SERVICES;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{icon_btn, is_likes_node, paint_bars, paint_cover, secondary_btn, text_trunc_highlighted};
use crate::ui::state::{
    post_ui, smart_open_artist, smart_open_track_in_album, split_artists, PulseState, Screen,
    UiCmd, PINS,
};
use crate::ui::theme::{
    fmt_ms, font_medium, font_semibold, lerp_c, service_name_in, tracks_count, with_alpha, Look,
    Palette, FS_BODY, FS_SM, R_BTN, R_LG, R_MD, R_SM,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Pos2, Rect, Sense,
    Shadow, Stroke, Ui, Vec2,
};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};

// Антидребезг случайного двойного клика по одной и той же строке трека.
static LAST_ROW_PLAY: Lazy<Mutex<(i64, String)>> = Lazy::new(|| Mutex::new((0, String::new())));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Service,
    Title,
    Artist,
    Album,
    Duration,
}

impl SortKey {
    pub const ALL: [SortKey; 5] = [
        SortKey::Service,
        SortKey::Title,
        SortKey::Artist,
        SortKey::Album,
        SortKey::Duration,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Service => "По умолчанию",
            SortKey::Title => "Название",
            SortKey::Artist => "Исполнитель",
            SortKey::Album => "Альбом",
            SortKey::Duration => "Длительность",
        }
    }

    fn code(self) -> &'static str {
        match self {
            SortKey::Service => "service",
            SortKey::Title => "title",
            SortKey::Artist => "artist",
            SortKey::Album => "album",
            SortKey::Duration => "duration",
        }
    }

    fn from_code(s: &str) -> Self {
        match s {
            "title" => SortKey::Title,
            "artist" => SortKey::Artist,
            "album" => SortKey::Album,
            "duration" => SortKey::Duration,
            _ => SortKey::Service,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackSort {
    pub key: SortKey,
    pub asc: bool,
}

impl Default for TrackSort {
    fn default() -> Self {
        Self {
            key: SortKey::Service,
            asc: true,
        }
    }
}

impl TrackSort {
    pub fn load(store_key: &str) -> Self {
        let Some(raw) = SETTINGS.string(&format!("sort:{store_key}")) else {
            return Self::default();
        };
        let mut parts = raw.split(':');
        let key = SortKey::from_code(parts.next().unwrap_or("service"));
        let asc = parts.next().map(|v| v != "0").unwrap_or(true);
        Self { key, asc }
    }

    pub fn save(self, store_key: &str) {
        SETTINGS.put_str(
            &format!("sort:{store_key}"),
            format!("{}:{}", self.key.code(), if self.asc { "1" } else { "0" }),
        );
    }
}

pub fn sort_tracks(tracks: &mut [Track], sort: TrackSort) {
    if sort.key == SortKey::Service {
        return;
    }
    tracks.sort_by(|a, b| {
        let ord = match sort.key {
            SortKey::Service => std::cmp::Ordering::Equal,
            SortKey::Title => norm(&a.full_title())
                .cmp(&norm(&b.full_title()))
                .then_with(|| norm(&a.artists_str()).cmp(&norm(&b.artists_str()))),
            SortKey::Artist => norm(&a.artists_str())
                .cmp(&norm(&b.artists_str()))
                .then_with(|| norm(&a.full_title()).cmp(&norm(&b.full_title()))),
            SortKey::Album => norm(a.album_name.as_deref().unwrap_or(""))
                .cmp(&norm(b.album_name.as_deref().unwrap_or("")))
                .then_with(|| {
                    a.index_in_album
                        .unwrap_or(9999)
                        .cmp(&b.index_in_album.unwrap_or(9999))
                })
                .then_with(|| norm(&a.full_title()).cmp(&norm(&b.full_title()))),
            SortKey::Duration => a
                .duration_ms
                .cmp(&b.duration_ms)
                .then_with(|| norm(&a.full_title()).cmp(&norm(&b.full_title()))),
        };
        if sort.asc { ord } else { ord.reverse() }
    });
}

pub fn sort_pill_width(ui: &Ui, p: &Palette, sort: TrackSort) -> f32 {
    let label = if sort.key == SortKey::Service {
        sort.key.label().to_string()
    } else {
        format!("{} {}", sort.key.label(), if sort.asc { "↑" } else { "↓" })
    };
    let font = FontId::new(FS_BODY, font_medium());
    let tw = ui
        .painter()
        .layout_no_wrap(label, font, p.txt)
        .size()
        .x;
    tw + 52.0
}

pub fn sort_pill(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    id: Id,
    sort: &mut TrackSort,
    open_flag: &mut bool,
) -> bool {
    let mut changed = false;
    let active = sort.key != SortKey::Service;
    let label = if !active {
        sort.key.label().to_string()
    } else {
        format!("{} {}", sort.key.label(), if sort.asc { "↑" } else { "↓" })
    };
    let font = FontId::new(FS_BODY, if active { font_semibold() } else { font_medium() });
    let tw = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), p.txt)
        .size()
        .x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tw + 52.0, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if *open_flag {
        p.card2
    } else if active {
        with_alpha(p.acc, if p.dark { 0.20 } else { 0.14 })
    } else if resp.hovered() {
        with_alpha(p.txt, if p.dark { 0.11 } else { 0.08 })
    } else {
        with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 })
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);

    let ink = if active { p.acc } else { p.txt };
    atlas.paint_icon(
        ui.ctx(),
        ui.painter(),
        Pos2::new(rect.left() + 14.0, rect.center().y),
        13.5,
        Ic::List,
        if active { p.acc } else { p.muted },
    );
    ui.painter().text(
        Pos2::new(rect.left() + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        &label,
        font,
        ink,
    );
    atlas.paint_icon(
        ui.ctx(),
        ui.painter(),
        Pos2::new(rect.right() - 13.0, rect.center().y),
        13.0,
        Ic::ChevronDown,
        if active { p.acc } else { p.muted },
    );
    if resp.clicked() {
        *open_flag = !*open_flag;
    }
    if *open_flag {
        if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            *open_flag = false;
            return changed;
        }
        let pop_w = 186.0f32.max(rect.width());
        let pop_h = SortKey::ALL.len() as f32 * 30.0 + 16.0;
        let screen_r = ui.ctx().screen_rect();
        let below_y = rect.bottom() + 4.0;
        let pos_y = if below_y + pop_h <= screen_r.bottom() - 8.0 {
            below_y
        } else {
            (rect.top() - pop_h - 4.0).max(screen_r.top() + 8.0)
        };
        let pos = Pos2::new((rect.right() - pop_w).max(8.0), pos_y);
        let area = egui::Area::new(id.with("sort_pop"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(with_alpha(p.card2, 1.0))
                    .stroke(p.popup_stroke())
                    .shadow(p.popup_shadow())
                    .corner_radius(CornerRadius::same(R_MD as u8))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(pop_w - 12.0);
                        for k in SortKey::ALL {
                            let on = sort.key == k;
                            let (ir, irsp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 30.0),
                                Sense::click(),
                            );
                            let irsp = irsp.on_hover_cursor(CursorIcon::PointingHand);
                            let ibg = if on {
                                with_alpha(p.acc, 0.16)
                            } else if irsp.hovered() {
                                with_alpha(p.txt, 0.07)
                            } else {
                                Color32::TRANSPARENT
                            };
                            if ibg.a() > 0 {
                                ui.painter()
                                    .rect_filled(ir, CornerRadius::same(R_SM as u8), ibg);
                            }
                            ui.painter().text(
                                Pos2::new(ir.left() + 10.0, ir.center().y),
                                Align2::LEFT_CENTER,
                                k.label(),
                                FontId::new(FS_BODY, if on { font_semibold() } else { font_medium() }),
                                if on { p.acc } else { p.txt },
                            );
                            if on {
                                if k == SortKey::Service {
                                    atlas.paint_icon(
                                        ui.ctx(),
                                        ui.painter(),
                                        Pos2::new(ir.right() - 12.0, ir.center().y),
                                        13.0,
                                        Ic::Check,
                                        p.acc,
                                    );
                                } else {
                                    ui.painter().text(
                                        Pos2::new(ir.right() - 10.0, ir.center().y),
                                        Align2::RIGHT_CENTER,
                                        if sort.asc { "↑" } else { "↓" },
                                        FontId::new(FS_BODY, font_semibold()),
                                        p.acc,
                                    );
                                }
                            }
                            if irsp.clicked() {
                                if sort.key == k && k != SortKey::Service {
                                    // Повторный клик по активному ключу меняет направление без закрытия меню
                                    sort.asc = !sort.asc;
                                } else {
                                    sort.key = k;
                                    sort.asc = true;
                                    *open_flag = false;
                                }
                                changed = true;
                            }
                        }
                    });
            });
        // Подложка на Order::Middle блокирует прокликивание под меню, но всегда ниже sort_pop (Order::Foreground).
        let pop_rect = area.response.rect;
        let screen_r = ui.ctx().screen_rect();
        egui::Area::new(id.with("sort_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen_r.min)
            .show(ui.ctx(), |ui| {
                let (_, scrim_resp) =
                    ui.allocate_exact_size(screen_r.size(), Sense::click_and_drag());
                if scrim_resp.is_pointer_button_down_on()
                    && ui.ctx().input(|i| i.pointer.any_pressed())
                {
                    let in_pop = ui
                        .ctx()
                        .input(|i| i.pointer.interact_pos())
                        .is_some_and(|pos| pop_rect.contains(pos));
                    if !in_pop {
                        *open_flag = false;
                    }
                }
            });
    }
    changed
}

pub fn save_to_device(tracks: Vec<Track>) {
    if tracks.is_empty() {
        return;
    }
    if let Some(dir) = crate::download::Downloads::choose_folder_for_download() {
        let name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("папку")
            .to_string();
        let n = tracks.len();
        DOWNLOADS.download_many(tracks, Some(dir));
        toast_short(format!("Сохраняю {} в {name}", tracks_count(n)));
    }
}

/// Всегда открывает диалог выбора папки (можно создать новую папку под плейлист) и скачивает выбранные треки туда,
/// не перезаписывая основную папку загрузок в настройках.
pub fn save_playlist_to_folder(tracks: Vec<Track>) -> bool {
    if tracks.is_empty() {
        return false;
    }
    let start_dir = crate::download::Downloads::folder();
    if let Some(dir) = crate::platform::pick_folder(&start_dir) {
        let name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("папку")
            .to_string();
        let n = tracks.len();
        DOWNLOADS.download_many_to_custom_folder(tracks, dir);
        toast_short(format!("Сохраняю {} в «{name}»", tracks_count(n)));
        true
    } else {
        false
    }
}

// ── Файловое выделение треков (рамка перетаскиванием + Shift/Cmd-довыделение отдельными пачками) ──

struct MarqueeDrag {
    start: Pos2,
    current: Pos2,
    additive: bool,
    base_selected: Vec<Track>,
}

#[derive(Default)]
struct TrackSelection {
    selected: Vec<Track>,
    selected_ids: HashSet<String>,
    frame_rows: Vec<(Rect, Track)>,
    drag_candidate: Option<(Pos2, bool)>,
    marquee: Option<MarqueeDrag>,
    just_finished_marquee: bool,
    bar_rect: Option<Rect>,
}

impl TrackSelection {
    fn rebuild_ids(&mut self) {
        self.selected_ids.clear();
        for t in &self.selected {
            self.selected_ids.insert(t.media_id.clone());
        }
    }

    fn toggle(&mut self, track: &Track) {
        if self.selected_ids.contains(&track.media_id) {
            self.selected.retain(|t| t.media_id != track.media_id);
            self.selected_ids.remove(&track.media_id);
        } else {
            self.selected_ids.insert(track.media_id.clone());
            self.selected.push(track.clone());
        }
    }

    fn clear(&mut self) {
        self.selected.clear();
        self.selected_ids.clear();
        self.drag_candidate = None;
        self.marquee = None;
        self.bar_rect = None;
    }

    fn apply_marquee(&mut self, rect: Rect) {
        let Some(ref m) = self.marquee else { return };
        let mut next: Vec<Track> = if m.additive {
            m.base_selected.clone()
        } else {
            Vec::new()
        };
        let mut seen: HashSet<String> = next.iter().map(|t| t.media_id.clone()).collect();
        for (row_r, tr) in &self.frame_rows {
            if row_r.intersects(rect) && seen.insert(tr.media_id.clone()) {
                next.push(tr.clone());
            }
        }
        self.selected = next;
        self.rebuild_ids();
    }

    fn select_all_visible(&mut self) {
        let mut seen: HashSet<String> = self.selected_ids.clone();
        for (_, tr) in &self.frame_rows {
            if seen.insert(tr.media_id.clone()) {
                self.selected.push(tr.clone());
            }
        }
        self.rebuild_ids();
    }
}

static TRACK_SELECTION: Lazy<Mutex<TrackSelection>> =
    Lazy::new(|| Mutex::new(TrackSelection::default()));

pub fn begin_selection_frame() {
    let mut s = TRACK_SELECTION.lock();
    s.frame_rows.clear();
    // Сохраняем s.bar_rect прошлого кадра для корректного hit-test кликов по плавающей панели!
    if s.marquee.is_none() {
        s.just_finished_marquee = false;
    }
}

pub fn selection_count() -> usize {
    TRACK_SELECTION.lock().selected.len()
}

pub fn selected_tracks() -> Vec<Track> {
    TRACK_SELECTION.lock().selected.clone()
}

pub fn clear_selection() {
    TRACK_SELECTION.lock().clear();
}

pub fn has_visible_rows() -> bool {
    !TRACK_SELECTION.lock().frame_rows.is_empty()
}

pub fn select_all_visible() {
    TRACK_SELECTION.lock().select_all_visible();
}

/// Обрабатывает рамку выделения (drag-marquee) и рисует компактную панель действий при наличии выделенных треков.
pub fn finish_selection_frame(
    ctx: &egui::Context,
    stage_rect: Rect,
    p: &Palette,
    atlas: &mut IconAtlas,
    allow_marquee: bool,
    show_bar: bool,
) {
    // ВАЖНО: ctx.dragged_id() и ctx.is_context_menu_open() нельзя вызывать внутри ctx.input(|i| ...),
    // т.к. is_context_menu_open() берёт write-lock на egui::ContextImpl поверх read-lock → deadlock на 1-м кадре.
    let dragged_id = ctx.dragged_id();
    let ctx_menu_open = ctx.is_context_menu_open();
    let (primary_pressed, primary_down, primary_released, ptr_pos, mods) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
            i.modifiers,
        )
    });
    let additive_mod = mods.shift || mods.command || mods.ctrl;

    let mut active_marquee_rect: Option<Rect> = None;
    {
        let mut s = TRACK_SELECTION.lock();
        if !allow_marquee {
            s.drag_candidate = None;
            s.marquee = None;
        } else {
            // Запускаем потенциальную рамку при нажатии в области Stage (если не тащим Grip-ручку, слайдер или меню)
            if primary_pressed && dragged_id.is_none() && !ctx_menu_open {
                if let Some(pos) = ptr_pos {
                    let on_bar = s.bar_rect.is_some_and(|b| b.contains(pos));
                    if stage_rect.contains(pos) && !on_bar && !s.frame_rows.is_empty() {
                        s.drag_candidate = Some((pos, additive_mod));
                    }
                }
            }

            if primary_down {
                if let Some(pos) = ptr_pos {
                    let clamped = pos.clamp(stage_rect.min, stage_rect.max);
                    if s.marquee.is_none() {
                        if let Some((start, additive)) = s.drag_candidate {
                            if dragged_id.is_some() {
                                s.drag_candidate = None;
                            } else if start.distance(clamped) > 8.0 {
                                let base = if additive {
                                    s.selected.clone()
                                } else {
                                    Vec::new()
                                };
                                s.marquee = Some(MarqueeDrag {
                                    start,
                                    current: clamped,
                                    additive,
                                    base_selected: base,
                                });
                            }
                        }
                    }
                    if let Some(ref mut m) = s.marquee {
                        m.current = clamped;
                        let mr = Rect::from_two_pos(m.start, m.current);
                        active_marquee_rect = Some(mr);
                    }
                    if let Some(mr) = active_marquee_rect {
                        s.apply_marquee(mr);
                    }
                }
            }

            if primary_released || !primary_down {
                if s.marquee.is_some() {
                    s.marquee = None;
                    s.just_finished_marquee = true;
                } else if primary_released && !additive_mod && !s.selected.is_empty() {
                    if let (Some((start, _)), Some(pos)) = (s.drag_candidate, ptr_pos) {
                        let on_bar = s.bar_rect.is_some_and(|b| b.contains(pos));
                        let on_row = s.frame_rows.iter().any(|(r, _)| r.contains(pos));
                        if start.distance(pos) <= 8.0 && stage_rect.contains(pos) && !on_bar && !on_row {
                            s.clear();
                        }
                    }
                }
                s.drag_candidate = None;
            }
        }
    }

    // Полупрозрачная рамка выделения поверх Stage (как в Finder на macOS)
    if let Some(mr) = active_marquee_rect {
        egui::Area::new(Id::new("track_marquee_overlay"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .fixed_pos(mr.min)
            .show(ctx, |ui| {
                let r = Rect::from_min_size(mr.min, mr.size());
                ui.painter().rect(
                    r,
                    CornerRadius::same(4),
                    with_alpha(p.acc, if p.dark { 0.14 } else { 0.12 }),
                    Stroke::new(1.0_f32, with_alpha(p.acc, 0.75)),
                    egui::StrokeKind::Inside,
                );
            });
    }

    // Плавающая компактная панель действий внизу Stage, пока есть выделенные треки
    let sel_count = selection_count();
    if show_bar && sel_count > 0 {
        let bar_h = 44.0_f32;
        let max_w = (stage_rect.width() - 28.0).clamp(240.0, 560.0);
        let compact_bar = max_w < 410.0;
        let save_lbl = if compact_bar {
            "В папку…"
        } else {
            "Сохранить в папку…"
        };
        let queue_lbl = if compact_bar { "Очередь" } else { "В очередь" };
        let count_lbl = if compact_bar {
            format!("{sel_count}")
        } else {
            format!("Выбрано: {}", tracks_count(sel_count))
        };
        let bar_pos = Pos2::new(
            stage_rect.center().x - max_w * 0.5,
            (stage_rect.bottom() - bar_h - 14.0).max(stage_rect.top() + 8.0),
        );
        let mut do_save = false;
        let mut do_queue = false;
        let mut do_clear = false;

        let area_resp = egui::Area::new(Id::new("track_selection_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(bar_pos)
            .show(ctx, |ui| {
                let shadow = Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(if p.dark { 130 } else { 38 }),
                };
                egui::Frame::NONE
                    .fill(with_alpha(p.card2, 1.0))
                    .stroke(Stroke::new(1.0_f32, with_alpha(p.txt, 0.10)))
                    .shadow(shadow)
                    .corner_radius(CornerRadius::same(R_LG as u8))
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(max_w - 24.0);
                        ui.set_max_width(max_w - 24.0);
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                egui::RichText::new(&count_lbl)
                                    .font(FontId::new(FS_BODY, font_semibold()))
                                    .color(p.txt),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if icon_btn(
                                    ui,
                                    p,
                                    atlas,
                                    Ic::X,
                                    32.0,
                                    14.5,
                                    false,
                                    None,
                                    false,
                                    Some("Снять выделение (Esc)"),
                                )
                                .clicked()
                                {
                                    do_clear = true;
                                }
                                if secondary_btn(ui, p, atlas, queue_lbl, Some(Ic::Queue), false)
                                    .clicked()
                                {
                                    do_queue = true;
                                }
                                // Компактная акцентная кнопка 32px «Сохранить в папку…»
                                let font = FontId::new(FS_BODY, font_semibold());
                                let g = ui
                                    .painter()
                                    .layout_no_wrap(save_lbl.to_string(), font.clone(), p.acc_ink);
                                let sz = Vec2::new(g.size().x + 22.0 + 24.0, 32.0);
                                let (br, bresp) = ui.allocate_exact_size(sz, Sense::click());
                                let bresp = bresp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Ctrl+S / ⌘S — выбрать папку и скачать локальный плейлист");
                                let bg = if bresp.hovered() {
                                    let [r, g_c, b, _] = crate::ui::theme::to_straight_srgba(p.acc);
                                    let lum = (0.299 * r as f32 + 0.587 * g_c as f32 + 0.114 * b as f32) / 255.0;
                                    if lum > 0.72 {
                                        lerp_c(p.acc, Color32::BLACK, 0.12)
                                    } else {
                                        lerp_c(p.acc, Color32::WHITE, 0.08)
                                    }
                                } else {
                                    p.acc
                                };
                                ui.painter().rect_filled(br, CornerRadius::same(R_BTN as u8), bg);
                                atlas.paint_icon(
                                    ctx,
                                    ui.painter(),
                                    Pos2::new(br.left() + 19.5, br.center().y),
                                    15.0,
                                    Ic::Download,
                                    p.acc_ink,
                                );
                                ui.painter().text(
                                    Pos2::new(br.left() + 34.0, br.center().y),
                                    Align2::LEFT_CENTER,
                                    save_lbl,
                                    font,
                                    p.acc_ink,
                                );
                                if bresp.clicked() {
                                    do_save = true;
                                }
                            });
                        });
                    });
            });

        TRACK_SELECTION.lock().bar_rect = Some(area_resp.response.rect);

        if do_save {
            let tracks = selected_tracks();
            if save_playlist_to_folder(tracks) {
                clear_selection();
            }
        } else if do_queue {
            let tracks = selected_tracks();
            PLAYER.enqueue(tracks);
            clear_selection();
        } else if do_clear {
            clear_selection();
        }
    } else {
        TRACK_SELECTION.lock().bar_rect = None;
    }
}

pub struct TrackRowAction {
    pub play: bool,
    pub remove: bool,
    pub move_top: bool,
    pub move_bottom: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn track_row(
    ui: &mut Ui,
    track: &Track,
    index: usize,
    p: &Palette,
    look: &Look,
    pulse: &PulseState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    show_cover: bool,
    dense: bool,
    show_like: bool,
    can_remove: bool,
    dim_alpha: f32,
    highlight_query: &str,
    extra_badge: Option<(&str, &[String], &str, bool, u32)>, // (quality_label, service_ids, best_sid, original, best_kbps)
) -> TrackRowAction {
    track_row_inner(
        ui,
        track,
        index,
        p,
        look,
        pulse,
        images,
        atlas,
        show_cover,
        dense,
        show_like,
        can_remove,
        false,
        dim_alpha,
        highlight_query,
        extra_badge,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn track_row_collection(
    ui: &mut Ui,
    track: &Track,
    index: usize,
    p: &Palette,
    look: &Look,
    pulse: &PulseState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    show_cover: bool,
    dense: bool,
    show_like: bool,
    can_remove: bool,
    dim_alpha: f32,
    highlight_query: &str,
    extra_badge: Option<(&str, &[String], &str, bool, u32)>,
) -> TrackRowAction {
    track_row_inner(
        ui,
        track,
        index,
        p,
        look,
        pulse,
        images,
        atlas,
        show_cover,
        dense,
        show_like,
        can_remove,
        true,
        dim_alpha,
        highlight_query,
        extra_badge,
    )
}

#[allow(clippy::too_many_arguments)]
fn track_row_inner(
    ui: &mut Ui,
    track: &Track,
    index: usize,
    p: &Palette,
    look: &Look,
    pulse: &PulseState,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    show_cover: bool,
    dense: bool,
    show_like: bool,
    can_remove: bool,
    collection_move: bool,
    dim_alpha: f32,
    highlight_query: &str,
    extra_badge: Option<(&str, &[String], &str, bool, u32)>,
) -> TrackRowAction {
    let mut action = TrackRowAction {
        play: false,
        remove: false,
        move_top: false,
        move_bottom: false,
    };
    let h = if dense { 48.0 } else { 54.0 };
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    // Отсечение невидимых строк вне viewport: исключает трэшинг LRU-кэша обложек и лишние перерисовки
    if !ui.is_rect_visible(rect.expand(80.0)) {
        return action;
    }
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (is_selected, marquee_busy, sel_count) = {
        let mut s = TRACK_SELECTION.lock();
        if !dense {
            s.frame_rows.push((rect, track.clone()));
        }
        (
            s.selected_ids.contains(&track.media_id),
            s.marquee.is_some() || s.just_finished_marquee,
            s.selected.len(),
        )
    };

    let current = PLAYER.current();
    let is_cur = current.as_ref().map(|c| c.media_id.as_str()) == Some(track.media_id.as_str());
    let playing = PLAYER.status() == DeckStatus::Playing;
    let liked = PLAYER.is_liked(&track.media_id);
    let disliked = LIBRARY.is_disliked(track);

    let ptr_in = ui
        .ctx()
        .pointer_hover_pos()
        .map(|pos| rect.contains(pos))
        .unwrap_or(false);
    let hovered = resp.hovered() || ptr_in;

    let bg = if is_selected {
        with_alpha(p.acc, if p.dark { 0.18 } else { 0.15 })
    } else if is_cur {
        with_alpha(p.acc, 0.11)
    } else if hovered {
        with_alpha(p.txt, 0.05)
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(R_MD as u8), bg);
    }
    if is_selected {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(R_MD as u8),
            Stroke::new(1.0_f32, with_alpha(p.acc, 0.52)),
            egui::StrokeKind::Inside,
        );
        let strip = Rect::from_center_size(
            Pos2::new(rect.left() + 2.5, rect.center().y),
            Vec2::new(3.0, (rect.height() - 18.0).max(16.0)),
        );
        ui.painter()
            .rect_filled(strip, CornerRadius::same(2), p.acc);
    }

    let cy = rect.center().y;
    let mut x = rect.left() + 8.0;
    let mut consumed_click = false;

    if show_cover {
        let csz = if dense { 34.0 } else { 40.0 };
        let cr = Rect::from_min_size(Pos2::new(x, cy - csz * 0.5), Vec2::splat(csz));
        paint_cover(
            ui.ctx(),
            ui.painter(),
            cr,
            R_SM,
            false,
            track.small_cover(),
            Ic::Note,
            images,
            atlas,
            p,
        );
        if is_cur {
            ui.painter().rect_filled(
                cr,
                CornerRadius::same(R_SM as u8),
                Color32::from_black_alpha(120),
            );
            paint_bars(ui.painter(), cr.center(), playing, Color32::WHITE, pulse.time_sec);
        }
        let cov_resp = ui
            .interact(cr, ui.id().with(("tr_cov", &track.media_id, index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if cov_resp.clicked() {
            post_ui(UiCmd::Go(Screen::Track(track.clone())));
            consumed_click = true;
        }
        x += csz + 10.0;
    } else {
        let nr = Rect::from_min_size(Pos2::new(x, cy - 12.0), Vec2::new(26.0, 24.0));
        if is_cur {
            paint_bars(ui.painter(), nr.center(), playing, p.acc, pulse.time_sec);
        } else {
            ui.painter().text(
                nr.center(),
                Align2::CENTER_CENTER,
                format!("{}", index + 1),
                FontId::new(FS_SM, FontFamily::Proportional),
                with_alpha(p.muted, dim_alpha),
            );
        }
        x += 34.0;
    }

    let mut rx = rect.right() - 8.0;
    let dur_str = if track.duration_ms > 0 {
        fmt_ms(track.duration_ms)
    } else {
        "LIVE".into()
    };
    let dur_col = if track.duration_ms > 0 {
        with_alpha(p.muted, dim_alpha)
    } else {
        p.critical
    };
    let dur_font = FontId::new(FS_SM, FontFamily::Proportional);
    let dur_w = ui
        .painter()
        .layout_no_wrap(dur_str.clone(), dur_font.clone(), dur_col)
        .size()
        .x;
    ui.painter()
        .text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, dur_str, dur_font, dur_col);
    rx -= dur_w.max(36.0) + 10.0;

    match DOWNLOADS.state_of(&track.media_id) {
        Some(DownloadState::Running { progress, .. }) => {
            ui.painter().text(
                Pos2::new(rx, cy),
                Align2::RIGHT_CENTER,
                format!("{}%", (progress * 100.0) as i32),
                FontId::new(FS_SM, font_medium()),
                p.acc,
            );
            rx -= 34.0;
        }
        _ => {
            if DOWNLOAD_INDEX.has(&track.media_id) {
                atlas.paint_icon(
                    ui.ctx(),
                    ui.painter(),
                    Pos2::new(rx - 7.0, cy),
                    13.5,
                    Ic::Check,
                    p.ok,
                );
            }
            rx -= 20.0;
        }
    }

    if let Some((qlabel, svcs, best_sid, original, best_kbps)) = extra_badge {
        if rx - x > 210.0 {
            let logo_w = svcs.len() as f32 * 17.0;
            for (si, sid) in svcs.iter().rev().enumerate() {
                let a = if sid == best_sid { 1.0 } else { 0.45 };
                atlas.paint_logo(
                    ui.ctx(),
                    ui.painter(),
                    Pos2::new(rx - 7.0 - si as f32 * 17.0, cy),
                    13.5,
                    sid,
                    a,
                );
            }
            rx -= logo_w + 6.0;
            let qf = FontId::new(FS_SM, font_medium());
            let qw = ui
                .painter()
                .layout_no_wrap(qlabel.to_string(), qf.clone(), p.muted)
                .size()
                .x;
            let qcol = if best_kbps >= 1411 || qlabel.contains("FLAC") || qlabel.contains("Hi-Res") {
                p.acc
            } else {
                p.muted
            };
            ui.painter()
                .text(Pos2::new(rx, cy), Align2::RIGHT_CENTER, qlabel, qf, qcol);
            rx -= qw + 8.0;
            if original && rx - x > 200.0 {
                let of = FontId::new(FS_SM, font_semibold());
                let ot = "✓ оригинал";
                let ow = ui.painter().layout_no_wrap(ot.into(), of.clone(), p.ok).size().x;
                let pill_r = Rect::from_min_max(
                    Pos2::new(rx - ow - 12.0, cy - 10.0),
                    Pos2::new(rx, cy + 10.0),
                );
                ui.painter()
                    .rect_filled(pill_r, CornerRadius::same(6), with_alpha(p.ok, 0.14));
                ui.painter()
                    .text(pill_r.center(), Align2::CENTER_CENTER, ot, of, p.ok);
                rx -= ow + 18.0;
            }
        }
    }

    // Фиксированный слот 36 px сохраняет ровность колонок без наведения.
    if show_like {
        let fail_age = now_ms() - PLAYER.like_failed_at();
        let shake_dx = if is_cur && (0..420).contains(&fail_age) {
            let u = fail_age as f32 / 420.0;
            ui.ctx().request_repaint();
            (u * 28.0).sin() * 4.0 * (1.0 - u)
        } else {
            0.0
        };
        let lr = Rect::from_center_size(Pos2::new(rx - 18.0 + shake_dx, cy), Vec2::splat(32.0));
        if hovered || liked {
            let mut l_ui = ui.new_child(egui::UiBuilder::new().max_rect(lr));
            if icon_btn(
                &mut l_ui,
                p,
                atlas,
                if liked { Ic::HeartOn } else { Ic::Heart },
                32.0,
                15.0,
                liked,
                None,
                false,
                None,
            )
            .clicked()
            {
                PLAYER.toggle_like(track.clone());
                if !liked {
                    post_ui(UiCmd::BrainHeart);
                }
                consumed_click = true;
            }
        }
        rx -= 36.0;
    }

    if hovered {
        if can_remove {
            let rr = Rect::from_center_size(Pos2::new(rx - 15.0, cy), Vec2::splat(28.0));
            let mut r_ui = ui.new_child(egui::UiBuilder::new().max_rect(rr));
            if icon_btn(
                &mut r_ui,
                p,
                atlas,
                Ic::X,
                28.0,
                13.5,
                false,
                Some(p.muted),
                false,
                Some("Убрать"),
            )
            .clicked()
            {
                action.remove = true;
                consumed_click = true;
            }
            rx -= 30.0;
        }
        let is_dl = DOWNLOAD_INDEX.has(&track.media_id);
        let is_dl_running = matches!(
            DOWNLOADS.state_of(&track.media_id),
            Some(DownloadState::Running { .. })
        );
        if !is_dl && !is_dl_running {
            let dl_r = Rect::from_center_size(Pos2::new(rx - 15.0, cy), Vec2::splat(28.0));
            let mut dl_ui = ui.new_child(egui::UiBuilder::new().max_rect(dl_r));
            if icon_btn(
                &mut dl_ui,
                p,
                atlas,
                Ic::Download,
                28.0,
                14.5,
                false,
                None,
                false,
                Some("Сохранить на устройство"),
            )
            .clicked()
            {
                save_to_device(vec![track.clone()]);
                consumed_click = true;
            }
            rx -= 30.0;
        }
        if collection_move {
            let bot_r = Rect::from_center_size(Pos2::new(rx - 15.0, cy), Vec2::splat(28.0));
            let mut bot_ui = ui.new_child(egui::UiBuilder::new().max_rect(bot_r));
            if icon_btn(
                &mut bot_ui,
                p,
                atlas,
                Ic::ArrowDownBottom,
                28.0,
                14.5,
                false,
                None,
                false,
                Some("Вниз коллекции"),
            )
            .clicked()
            {
                action.move_bottom = true;
                consumed_click = true;
            }
            rx -= 30.0;
            let top_r = Rect::from_center_size(Pos2::new(rx - 15.0, cy), Vec2::splat(28.0));
            let mut top_ui = ui.new_child(egui::UiBuilder::new().max_rect(top_r));
            if icon_btn(
                &mut top_ui,
                p,
                atlas,
                Ic::ArrowUpTop,
                28.0,
                14.5,
                false,
                None,
                false,
                Some("Вверх коллекции"),
            )
            .clicked()
            {
                action.move_top = true;
                consumed_click = true;
            }
            rx -= 32.0;
        }
    } else if can_remove {
        rx -= 30.0;
    }

    let text_w = (rx - x - 6.0).max(40.0);
    let title_col = with_alpha(if is_cur { p.acc } else { p.txt }, dim_alpha);
    let full_t = track.full_title();
    text_trunc_highlighted(
        ui.painter(),
        Pos2::new(x, cy - 8.5),
        Align2::LEFT_CENTER,
        &full_t,
        highlight_query,
        FS_BODY,
        font_medium(),
        title_col,
        p.acc,
        text_w,
    );
    let sub = if dense {
        track.artists_str()
    } else {
        match track.album_name.as_deref().filter(|s| !s.is_empty()) {
            Some(alb) if !track.artists_str().is_empty() => format!("{} · {alb}", track.artists_str()),
            Some(alb) => alb.to_string(),
            None => track.artists_str(),
        }
    };
    text_trunc_highlighted(
        ui.painter(),
        Pos2::new(x, cy + 9.5),
        Align2::LEFT_CENTER,
        &sub,
        highlight_query,
        FS_SM,
        FontFamily::Proportional,
        with_alpha(p.muted, dim_alpha),
        p.acc,
        text_w,
    );

    if resp.clicked() && !consumed_click && !marquee_busy {
        let mods = ui.input(|i| i.modifiers);
        if mods.shift || mods.command || mods.ctrl {
            TRACK_SELECTION.lock().toggle(track);
        } else {
            let now = now_ms();
            let mut last = LAST_ROW_PLAY.lock();
            if last.1 != track.media_id || now - last.0 >= 400 {
                *last = (now, track.media_id.clone());
                drop(last);
                action.play = true;
                post_ui(UiCmd::BrainAbsorb);
            }
        }
    }

    // Контекстное меню трека (related_paths вычисляем лениво — только когда меню реально открыто)
    resp.context_menu(|ui| {
        if sel_count > 0 {
            if ui
                .button(format!("Сохранить выбранные ({sel_count}) в папку…"))
                .clicked()
            {
                let tracks = selected_tracks();
                if save_playlist_to_folder(tracks) {
                    clear_selection();
                }
                ui.close_menu();
            }
            if ui.button("Снять выделение").clicked() {
                clear_selection();
                ui.close_menu();
            }
            ui.separator();
        }
        let rels = SERVICES
            .by_id(&track.service_id)
            .map(|s| s.related_paths(&NodeItem::from_track(track.clone())))
            .unwrap_or_default();
        if ui.button("Сыграть следующим").clicked() {
            PLAYER.play_next(track.clone());
            toast_short("Сыграет следующим");
            ui.close_menu();
        }
        if ui.button("Добавить в очередь").clicked() {
            PLAYER.enqueue(vec![track.clone()]);
            toast_short("Добавлено в очередь");
            ui.close_menu();
        }
        ui.separator();
        if collection_move {
            if ui.button("Вверх коллекции").clicked() {
                action.move_top = true;
                ui.close_menu();
            }
            if ui.button("Вниз коллекции").clicked() {
                action.move_bottom = true;
                ui.close_menu();
            }
            ui.separator();
        }
        if ui
            .button(if liked {
                "Убрать из избранного"
            } else {
                "В избранное"
            })
            .clicked()
        {
            PLAYER.toggle_like(track.clone());
            ui.close_menu();
        }
        if ui
            .button(if disliked {
                "Убрать из «Не нравится»"
            } else {
                "Не нравится"
            })
            .clicked()
        {
            PLAYER.toggle_dislike(track.clone());
            ui.close_menu();
        }
        if ui.button("Сохранить на устройство…").clicked() {
            save_to_device(vec![track.clone()]);
            ui.close_menu();
        }
        let first_artist = track
            .artist_names
            .iter()
            .find(|s| !s.trim().is_empty())
            .cloned()
            .or_else(|| split_artists(&track.artists_str()).into_iter().next());
        if let Some(art) = first_artist {
            if ui
                .button(format!(
                    "Исполнитель · {}",
                    crate::ui::state::preferred_service_name(&look.preferred_service)
                ))
                .clicked()
            {
                smart_open_artist(&art, Some(track.clone()), look.preferred_service.clone());
                ui.close_menu();
            }
        }
        if ui
            .button(format!(
                "В альбоме · {}",
                crate::ui::state::preferred_service_name(&look.preferred_service)
            ))
            .clicked()
        {
            smart_open_track_in_album(track.clone(), look.preferred_service.clone());
            ui.close_menu();
        }
        for r in rels
            .iter()
            .filter(|r| !matches!(r.kind, NodeKind::Artist | NodeKind::Album))
        {
            if ui.button(&r.name).clicked() {
                post_ui(UiCmd::Go(Screen::OpenPath {
                    path: r.path.clone(),
                    title: r.name.clone(),
                }));
                ui.close_menu();
            }
        }
        if let Some(ref url) = track.service_url {
            if ui.button("Копировать ссылку").clicked() {
                if copy_to_clipboard(url) {
                    toast_short("Ссылка скопирована");
                } else {
                    crate::core::toast_error("Не удалось скопировать ссылку");
                }
                ui.close_menu();
            }
            if url.starts_with("http") && ui.button("Открыть в браузере").clicked() {
                open_url(url);
                ui.close_menu();
            }
        }
        if can_remove && ui.button("Убрать").clicked() {
            action.remove = true;
            ui.close_menu();
        }
    });

    action
}

pub fn node_card(
    ui: &mut Ui,
    node: &NodeItem,
    p: &Palette,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    copied_until: &mut HashMap<String, i64>,
) -> bool {
    let mut clicked = false;
    let card_w = 150.0;
    let card_h = 216.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
    if !ui.is_rect_visible(rect.expand(80.0)) {
        return false;
    }
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ptr_in = ui
        .ctx()
        .pointer_hover_pos()
        .map(|pos| rect.contains(pos))
        .unwrap_or(false);
    let hovered = resp.hovered() || ptr_in;

    if hovered {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(R_MD as u8),
            with_alpha(p.txt, 0.05),
        );
    }

    let cov_r = Rect::from_min_size(Pos2::new(rect.left() + 8.0, rect.top() + 8.0), Vec2::splat(134.0));
    let round = node.kind == NodeKind::Artist;
    let fb = if is_likes_node(node) {
        Ic::HeartOn
    } else {
        match node.kind {
            NodeKind::Artist => Ic::User,
            NodeKind::Album => Ic::Disc,
            NodeKind::Playlist => Ic::List,
            NodeKind::Radio => Ic::Wave,
            _ => Ic::Folder,
        }
    };
    paint_cover(
        ui.ctx(),
        ui.painter(),
        cov_r,
        R_MD,
        round,
        node.best_cover(),
        fb,
        images,
        atlas,
        p,
    );

    let share_url = node
        .service_url
        .as_deref()
        .filter(|u| u.starts_with("http"))
        .map(|s| s.to_string());
    let mut share_consumed = false;
    let is_copied = copied_until
        .get(&node.path)
        .map(|&t| now_ms() < t)
        .unwrap_or(false);

    if node.kind == NodeKind::Radio {
        let br = Rect::from_min_size(Pos2::new(cov_r.right() - 36.0, cov_r.bottom() - 36.0), Vec2::splat(30.0));
        ui.painter().circle_filled(br.center(), 15.0, p.acc);
        atlas.paint_icon(ui.ctx(), ui.painter(), br.center(), 14.0, Ic::Play, p.acc_ink);
    } else if node.kind == NodeKind::Playlist && share_url.is_some() && (hovered || is_copied) {
        let br = Rect::from_min_size(Pos2::new(cov_r.right() - 36.0, cov_r.bottom() - 36.0), Vec2::splat(30.0));
        let s_resp = ui
            .interact(br, ui.id().with(("nc_share", &node.path)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if is_copied {
                "Ссылка скопирована"
            } else {
                "Поделиться ссылкой"
            });
        let bg = if is_copied {
            p.acc
        } else {
            Color32::from_black_alpha(178)
        };
        ui.painter()
            .rect_filled(br, CornerRadius::same(R_BTN as u8), bg);
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            br.center(),
            14.0,
            if is_copied { Ic::Check } else { Ic::Share },
            if is_copied { p.acc_ink } else { Color32::WHITE },
        );
        if s_resp.clicked() {
            if let Some(ref u) = share_url {
                if copy_to_clipboard(u) {
                    copied_until.insert(node.path.clone(), now_ms() + 1500);
                    toast_short("Ссылка на плейлист скопирована");
                } else {
                    crate::core::toast_error("Не удалось скопировать ссылку");
                }
            }
            share_consumed = true;
        }
    }

    let mut name_job = egui::text::LayoutJob::default();
    name_job.wrap.max_width = 134.0;
    name_job.wrap.max_rows = 2;
    name_job.wrap.overflow_character = Some('…');
    name_job.append(
        &node.name,
        0.0,
        egui::TextFormat {
            font_id: FontId::new(FS_BODY, font_medium()),
            color: p.txt,
            ..Default::default()
        },
    );
    let name_galley = ui.painter().layout_job(name_job);
    let name_h = name_galley.size().y;
    let name_top = cov_r.bottom() + 7.0;
    ui.painter()
        .galley(Pos2::new(rect.left() + 8.0, name_top), name_galley, p.txt);

    if let Some(ref sub) = node.summary {
        if !sub.is_empty() {
            let sub_top = name_top + name_h + 2.0;
            let avail_h = (rect.bottom() - 6.0 - sub_top).max(0.0);
            if avail_h >= 13.0 {
                let mut sub_job = egui::text::LayoutJob::default();
                sub_job.wrap.max_width = 134.0;
                sub_job.wrap.max_rows = if avail_h >= 28.0 { 2 } else { 1 };
                sub_job.wrap.overflow_character = Some('…');
                sub_job.append(
                    sub,
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::new(FS_SM, FontFamily::Proportional),
                        color: p.muted,
                        ..Default::default()
                    },
                );
                let sub_galley = ui.painter().layout_job(sub_job);
                ui.painter()
                    .galley(Pos2::new(rect.left() + 8.0, sub_top), sub_galley, p.muted);
            }
        }
    }

    if resp.clicked() && !share_consumed {
        clicked = true;
    }

    let svc_name = SERVICES
        .by_id(&node.service_id)
        .map(|s| service_name_in(s.name()).to_string())
        .unwrap_or_else(|| "браузере".into());
    resp.context_menu(|ui| {
        if let Some(ref u) = share_url {
            if ui.button("Поделиться ссылкой").clicked() {
                if copy_to_clipboard(u) {
                    copied_until.insert(node.path.clone(), now_ms() + 1500);
                    toast_short(if node.kind == NodeKind::Playlist {
                        "Ссылка на плейлист скопирована"
                    } else {
                        "Ссылка скопирована"
                    });
                } else {
                    crate::core::toast_error("Не удалось скопировать ссылку");
                }
                ui.close_menu();
            }
            if ui.button(format!("Открыть в {svc_name}")).clicked() {
                open_url(u);
                ui.close_menu();
            }
        }
        let pinned = PINS.is_pinned(&node.path);
        if ui.button(if pinned { "Открепить" } else { "Закрепить" }).clicked() {
            let now = PINS.toggle(node);
            if now {
                toast_short("Закреплено в быстром поиске (⌘K)");
            }
            ui.close_menu();
        }
    });

    clicked
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    fn mk(id: &str) -> Track {
        Track {
            id: id.into(),
            service_id: "ynd".into(),
            media_id: format!("ynd_{id}"),
            node_path: format!("ynd/track-{id}"),
            title: format!("Song {id}"),
            subtitle: None,
            artist_ids: vec![],
            artist_names: vec!["Artist".into()],
            duration_ms: 180_000,
            sources: vec![],
            album_id: None,
            album_name: None,
            small_cover_url: None,
            big_cover_url: None,
            service_url: None,
            genre: None,
            explicit: false,
            index_in_album: None,
            year: None,
            gain_db: None,
            peak: None,
            extra: HashMap::new(),
        }
    }

    #[test]
    fn marquee_and_shift_select_disjoint_batches_without_middle_items() {
        let mut sel = TrackSelection::default();
        for i in 0..8 {
            let r = Rect::from_min_size(Pos2::new(0.0, i as f32 * 54.0), Vec2::new(400.0, 54.0));
            sel.frame_rows.push((r, mk(&i.to_string())));
        }

        // 1) Первая пачка рамкой: треки 0..=1
        sel.marquee = Some(MarqueeDrag {
            start: Pos2::new(10.0, 10.0),
            current: Pos2::new(200.0, 80.0),
            additive: false,
            base_selected: Vec::new(),
        });
        sel.apply_marquee(Rect::from_two_pos(Pos2::new(10.0, 10.0), Pos2::new(200.0, 80.0)));
        let ids1: Vec<&str> = sel.selected.iter().map(|t| t.media_id.as_str()).collect();
        assert_eq!(ids1, vec!["ynd_0", "ynd_1"]);

        // 2) Вторая отдельная пачка с Shift (additive = true): треки 5..=6 (треки 2,3,4 НЕ берутся!)
        let base = sel.selected.clone();
        sel.marquee = Some(MarqueeDrag {
            start: Pos2::new(10.0, 5.0 * 54.0 + 10.0),
            current: Pos2::new(200.0, 6.0 * 54.0 + 20.0),
            additive: true,
            base_selected: base,
        });
        sel.apply_marquee(Rect::from_two_pos(
            Pos2::new(10.0, 5.0 * 54.0 + 10.0),
            Pos2::new(200.0, 6.0 * 54.0 + 20.0),
        ));
        let ids2: Vec<&str> = sel.selected.iter().map(|t| t.media_id.as_str()).collect();
        assert_eq!(ids2, vec!["ynd_0", "ynd_1", "ynd_5", "ynd_6"]);

        // 3) Shift+клик по отдельному треку #3 добавляет только #3 (не #2 и не #4), повторный снимает #3
        sel.toggle(&mk("3"));
        let ids3: Vec<&str> = sel.selected.iter().map(|t| t.media_id.as_str()).collect();
        assert_eq!(ids3, vec!["ynd_0", "ynd_1", "ynd_5", "ynd_6", "ynd_3"]);
        sel.toggle(&mk("3"));
        let ids4: Vec<&str> = sel.selected.iter().map(|t| t.media_id.as_str()).collect();
        assert_eq!(ids4, vec!["ynd_0", "ynd_1", "ynd_5", "ynd_6"]);
    }

    #[test]
    fn begin_selection_frame_preserves_bar_rect_for_bar_clicks() {
        let bar = Rect::from_min_size(Pos2::new(100.0, 500.0), Vec2::new(360.0, 44.0));
        {
            let mut s = TRACK_SELECTION.lock();
            s.clear();
            s.selected.push(mk("1"));
            s.rebuild_ids();
            s.bar_rect = Some(bar);
        }
        // В начале следующего кадра bar_rect должен сохраняться, чтобы клик по панели не сбрасывал выделение
        begin_selection_frame();
        assert_eq!(TRACK_SELECTION.lock().bar_rect, Some(bar));

        // А при очистке выделения bar_rect сбрасывается
        clear_selection();
        assert_eq!(TRACK_SELECTION.lock().bar_rect, None);
    }

    #[test]
    fn finish_selection_frame_does_not_deadlock_egui_context() {
        let ctx = egui::Context::default();
        let mut anim = crate::ui::theme::PaletteAnimator::new();
        let p = anim.update(&crate::ui::theme::Look::load(), true, 0.016);
        let mut atlas = IconAtlas::new();
        let stage = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            begin_selection_frame();
            finish_selection_frame(ctx, stage, &p, &mut atlas, true, true);
        });
    }
}
