#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod core;
mod download;
mod library;
mod lyrics;
mod platform;
mod search;
mod services;
mod ui;

use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::core::{active_toasts, now_ms, NetStatus, RUNTIME};
use crate::download::{DownloadState, DOWNLOADS};
use crate::platform::{MediaKeyBridge, UpdateState, UPDATER};
use crate::services::SERVICES;
use crate::ui::brain::{draw_bursts_and_ripples, smooth01, BrainEngine, DotCoverState};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::immersion::ImmersionFxState;
use crate::ui::kit::{icon_btn, paint_toasts, primary_btn, secondary_btn};
use crate::ui::palette::PaletteState;
use crate::ui::player_bar::{draw_mini_player, draw_player_bar, PlayerBarState};
use crate::ui::screens::ScreensState;
use crate::ui::search::SearchView;
use crate::ui::sheets::SheetsState;
use crate::ui::side_panel::{draw_side_panel, SidePanelState};
use crate::ui::sidebar::{draw_sidebar, SidebarAnim};
use crate::ui::state::{
    drain_ui_cmds, ImmersionState, LyricsTracker, NavState, PulseState, Screen, Sheet, SideTab,
    UiCmd,
};
use crate::ui::theme::{
    apply_egui_style, font_bold, font_semibold, mul_alpha, setup_fonts, to_straight_srgba,
    with_alpha, Look, Palette, PaletteAnimator, R_LG,
};
use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Id, Key, Pos2, Rect, Sense, Ui, Vec2};

#[cfg(windows)]
fn set_windows_dark_titlebar(hwnd: usize, dark: bool) {
    if hwnd == 0 {
        return;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const i32,
            cb_attribute: u32,
        ) -> i32;
    }
    let val: i32 = if dark { 1 } else { 0 };
    unsafe {
        // Windows 10 20H1+ / Windows 11 (20), fallback Windows 10 1903-1909 (19)
        let hr = DwmSetWindowAttribute(
            hwnd as isize,
            20,
            &val as *const i32,
            std::mem::size_of::<i32>() as u32,
        );
        if hr != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd as isize,
                19,
                &val as *const i32,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
fn set_windows_dark_titlebar(_hwnd: usize, _dark: bool) {}

struct MelosApp {
    look: Look,
    pal_anim: PaletteAnimator,
    nav: NavState,
    sidebar_anim: SidebarAnim,
    player_bar: PlayerBarState,
    side_panel: SidePanelState,
    screens: ScreensState,
    search: SearchView,
    sheets: SheetsState,
    palette_ui: PaletteState,
    pulse: PulseState,
    imm: ImmersionState,
    imm_fx: ImmersionFxState,
    lyrics: LyricsTracker,
    brain: BrainEngine,
    dot_cover: DotCoverState,
    images: ImageCache,
    atlas: IconAtlas,
    media_keys: MediaKeyBridge,
    win_hwnd: usize,

    last_frame_at: std::time::Instant,
    last_track_id: String,
    last_cover_url: String,
    last_window_dark: Option<bool>,
    last_compact: bool,
    last_win_size: Vec2,
    last_pointer_pos: Option<Pos2>,
    last_text_focused: bool,
    last_screen_key: String,
    started_at: i64,
    update_checked: bool,
}

impl MelosApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        let look = Look::load();
        let sidebar_collapsed = look.sidebar_collapsed;

        // Инициализация фоновых служб, сетевого монитора и аудио-наблюдателя
        NetStatus::start_probe();
        SERVICES.init_background();
        PLAYER.start_background_watcher();

        #[cfg(windows)]
        let (hwnd, win_hwnd): (Option<*mut std::ffi::c_void>, usize) = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match cc.window_handle().ok().and_then(|wh| match wh.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get() as usize),
                _ => None,
            }) {
                Some(v) => (Some(v as *mut std::ffi::c_void), v),
                None => (None, 0),
            }
        };
        #[cfg(not(windows))]
        let (hwnd, win_hwnd): (Option<*mut std::ffi::c_void>, usize) = (None, 0);

        let initial_dark = match look.theme {
            crate::ui::theme::ThemeMode::Light => false,
            crate::ui::theme::ThemeMode::Dark => true,
            crate::ui::theme::ThemeMode::System => cc
                .egui_ctx
                .system_theme()
                .map(|t| t == egui::Theme::Dark)
                .unwrap_or(true),
        };
        cc.egui_ctx.set_theme(if initial_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        set_windows_dark_titlebar(win_hwnd, initial_dark);

        let media_keys = MediaKeyBridge::new(hwnd);

        let now = now_ms();
        Self {
            look,
            pal_anim: PaletteAnimator::new(),
            nav: NavState::load(),
            sidebar_anim: SidebarAnim::new(sidebar_collapsed),
            player_bar: PlayerBarState::new(),
            side_panel: SidePanelState::new(),
            screens: ScreensState::new(),
            search: SearchView::new(),
            sheets: SheetsState::new(),
            palette_ui: PaletteState::new(),
            pulse: PulseState::new(),
            imm: ImmersionState::new(),
            imm_fx: ImmersionFxState::new(),
            lyrics: LyricsTracker::new(),
            brain: BrainEngine::new(),
            dot_cover: DotCoverState::new(),
            images: ImageCache::new(),
            atlas: IconAtlas::new(),
            media_keys,
            win_hwnd,
            last_frame_at: std::time::Instant::now(),
            last_track_id: String::new(),
            last_cover_url: String::new(),
            last_window_dark: None,
            last_compact: false,
            last_win_size: Vec2::new(1280.0, 820.0),
            last_pointer_pos: None,
            last_text_focused: false,
            last_screen_key: String::new(),
            started_at: now,
            update_checked: false,
        }
    }

    fn process_ui_cmds(&mut self, p: &Palette) {
        for cmd in drain_ui_cmds() {
            match cmd {
                UiCmd::Go(screen) => self.nav.go(screen),
                UiCmd::SelectSection(sec) => self.nav.select_section(sec),
                UiCmd::EnterImmersion(force) => {
                    self.imm.enter_now(force, self.look.fullscreen_click_exit);
                }
                UiCmd::WakeImmersion(force) => {
                    self.imm.wake(force);
                }
                UiCmd::BrainWave(s) => {
                    self.pulse.wave_pulse = self.pulse.wave_pulse.max(s);
                    self.brain.wave(s);
                }
                UiCmd::BrainSay(text) => {
                    self.brain.say(text);
                }
                UiCmd::BrainHeart => {
                    self.pulse.heart_pulse = 1.0;
                    self.brain.heart(p.acc);
                    if let Some(pos) = self.pulse.anchor_cover.or(self.last_pointer_pos) {
                        self.pulse.fire_burst(pos, p.acc, 1.0);
                    }
                }
                UiCmd::BrainAbsorb => {
                    self.pulse.absorb_pulse = 1.0;
                    self.brain.absorb(self.look.motion);
                }
                UiCmd::BrainFlash(c) => {
                    self.pulse.flash_color = c;
                    self.pulse.flash_alpha = 1.0;
                    self.brain.flash_color(c, 900.0);
                    if let Some(pos) = self.last_pointer_pos {
                        self.pulse.fire_burst(pos, c, 0.9);
                    }
                }
                UiCmd::BrainShake => {
                    self.pulse.shake = 1.0;
                    self.brain.shake_error(p.critical);
                }
                UiCmd::BrainTyped => {
                    self.pulse.typed_pulse = 1.0;
                    self.brain.typed();
                }
                UiCmd::BrainTick => {
                    self.pulse.tick_pulse = 1.0;
                    self.brain.poke();
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, compact: bool, show_side_inline: bool) {
        let text_focused = ctx.wants_keyboard_input();

        // ⌘K / Ctrl+K — быстрая палитра команд
        if !compact && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::K)) {
            self.nav.palette_open = !self.nav.palette_open;
            if self.nav.palette_open {
                self.palette_ui.open();
            }
            self.imm.wake(true);
            return;
        }

        // ⌘F / Ctrl+F — фокус фильтра текущего экрана (или очереди на Главной), иначе открывает Поиск
        if !compact
            && self.nav.sheet.is_none()
            && !self.nav.palette_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F))
        {
            self.imm.wake(true);
            match self.nav.current() {
                Screen::Search { .. } => {
                    self.nav.focus_filter_req = true;
                }
                Screen::Open(_)
                | Screen::OpenPath { .. }
                | Screen::Favorites
                | Screen::History => {
                    if self.screens.last_had_filter_input {
                        self.nav.focus_filter_req = true;
                    } else {
                        self.nav.go(Screen::Search {
                            query: String::new(),
                            service: None,
                        });
                    }
                }
                Screen::Home => {
                    if show_side_inline
                        && self.nav.side_tab == SideTab::Queue
                        && PLAYER.queue().len() > 4
                    {
                        self.nav.focus_filter_req = true;
                    } else {
                        self.nav.go(Screen::Search {
                            query: String::new(),
                            service: None,
                        });
                    }
                }
                _ => {
                    self.nav.go(Screen::Search {
                        query: String::new(),
                        service: None,
                    });
                }
            }
            return;
        }

        // Назад / вперёд (⌘[ / ⌘] или Alt+Left / Alt+Right; не перехватываем Alt+Стрелки в текстовых полях macOS)
        let allow_nav_keys = !self.nav.palette_open && self.nav.sheet.is_none();
        let go_back = allow_nav_keys
            && ctx.input(|i| {
                (i.modifiers.command && i.key_pressed(Key::OpenBracket))
                    || (!text_focused && i.modifiers.alt && i.key_pressed(Key::ArrowLeft))
            });
        let go_fwd = allow_nav_keys
            && ctx.input(|i| {
                (i.modifiers.command && i.key_pressed(Key::CloseBracket))
                    || (!text_focused && i.modifiers.alt && i.key_pressed(Key::ArrowRight))
            });
        if go_back && self.nav.can_back() {
            self.nav.back();
            self.imm.wake(true);
        }
        if go_fwd && self.nav.can_forward() {
            self.nav.forward();
            self.imm.wake(true);
        }

        // ⌘← / ⌘→ (Ctrl+← / Ctrl+→) — переключение трека (сохраняет иммерсивный режим)
        if !text_focused && !self.nav.palette_open {
            if ctx.input(|i| i.modifiers.command && !i.modifiers.alt && i.key_pressed(Key::ArrowLeft)) {
                PLAYER.prev();
                return;
            }
            if ctx.input(|i| i.modifiers.command && !i.modifiers.alt && i.key_pressed(Key::ArrowRight)) {
                PLAYER.next();
                return;
            }
        }

        // Если открыто контекстное меню ПКМ — отдаём Escape ему, не срабатывая Назад/выход из иммерсивного
        if !ctx.is_context_menu_open()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            if self.player_bar.has_open_popup() {
                self.player_bar.close_popups();
            } else if self.sheets.has_open_eq_menu() {
                self.sheets.close_eq_menu();
            } else if self.screens.has_open_sort() {
                self.screens.close_open_sorts();
            } else if self.nav.palette_open {
                self.nav.palette_open = false;
            } else if self.nav.sheet.is_some() {
                self.nav.sheet = None;
                self.nav.login_for = None;
            } else if self.nav.side_drawer {
                self.nav.side_drawer = false;
            } else if text_focused || self.last_text_focused {
                self.nav.clear_filter_req = true;
            } else if self.imm.depth > 0.01 || self.imm.locked || self.imm.manual {
                self.imm.wake(true);
            } else if self.nav.can_back() {
                self.nav.back();
            }
            return;
        }

        // Space и ←/→ работают даже при открытых Настройках/EQ (если не вводится текст) и НЕ будят иммерсивный режим
        let mut playback_key = false;
        if !text_focused && !self.nav.palette_open {
            if ctx.input(|i| !i.modifiers.any() && i.key_pressed(Key::Space)) {
                PLAYER.toggle();
                playback_key = true;
            }
            if ctx.input(|i| !i.modifiers.any() && i.key_pressed(Key::ArrowLeft)) {
                PLAYER.seek((PLAYER.time_ms() - 5000).max(0));
                playback_key = true;
            }
            if ctx.input(|i| !i.modifiers.any() && i.key_pressed(Key::ArrowRight)) {
                let dur = PLAYER.length_ms();
                let next = PLAYER.time_ms() + 5000;
                PLAYER.seek(if dur > 0 { next.min(dur) } else { next });
                playback_key = true;
            }
        }

        // Любая другая клавиша будит иммерсивный режим
        if !playback_key && (self.imm.depth > 0.01 || self.imm.locked || self.imm.manual) {
            let any_other = ctx.input(|i| {
                i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        egui::Event::Key {
                            pressed: true,
                            key,
                            ..
                        } if !matches!(key, Key::Space | Key::ArrowLeft | Key::ArrowRight | Key::Escape)
                    )
                })
            });
            if any_other {
                self.imm.wake(true);
            }
        }
    }

    fn handle_immersion_pointer(&mut self, ctx: &egui::Context, win_rect: Rect, compact: bool) -> bool {
        if compact {
            return false;
        }
        let hold_by_click = self.look.fullscreen_click_exit && self.imm.locked && self.imm.depth > 0.25;
        let mut consumed_exit_click = false;

        let (pressed, pos, delta, scroll) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.interact_pos().or(i.pointer.hover_pos()),
                i.pointer.delta(),
                i.raw_scroll_delta,
            )
        });

        if let Some(pt) = pos {
            self.last_pointer_pos = Some(pt);
        }
        if pressed {
            if let Some(pt) = pos {
                self.brain.record_click(pt);
                if self.look.motion && self.imm.depth < 0.25 {
                    self.pulse.fire_ripple(pt);
                }
            }
            // Клик по реальным отрисованным строкам синхронных титров в иммерсивном режиме — перемотка, а не выход
            let in_lyrics_zone = self.imm.depth > 0.22
                && self.lyrics.has_synced()
                && pos.map_or(false, |pt| self.imm_fx.in_lyrics_hit(pt));
            if !in_lyrics_zone {
                if hold_by_click {
                    if self.imm.wake(false) {
                        consumed_exit_click = true;
                    }
                } else if !self.look.fullscreen_click_exit || !self.imm.locked {
                    self.imm.wake(false);
                }
            }
        } else if !hold_by_click {
            if delta.length_sq() > 1.0 {
                if let Some(pt) = pos {
                    self.imm.on_pointer_move(pt, self.look.fullscreen_click_exit);
                }
            }
            if scroll.length_sq() > 1.0 {
                self.imm.wake(false);
            }
        }
        consumed_exit_click
    }

    fn sync_track_meta(&mut self, ctx: &egui::Context) {
        let track = PLAYER.current();
        let status = PLAYER.status();
        self.media_keys.sync(track.as_ref(), status);
        self.lyrics.update(ctx, track.as_ref());

        let tid = track.as_ref().map(|t| t.media_id.clone()).unwrap_or_default();
        if tid != self.last_track_id {
            self.last_track_id = tid.clone();
            if let Some(ref t) = track {
                if status != DeckStatus::Idle {
                    self.brain.wave(0.9);
                    // В компактном режиме Brain (say_side = true) тоже показывает название трека
                    self.brain.say(t.full_title());
                }
            } else {
                self.look.cover_color = None;
                self.look.cover_palette.clear();
                self.last_cover_url.clear();
            }
        }

        if let Some(ref t) = track {
            if let Some(url) = t.big_cover_url.as_deref().or(t.small_cover_url.as_deref()) {
                if url != self.last_cover_url {
                    self.images.request_palette(ctx, url);
                }
                if let Some(pal) = self.images.palette_of(url) {
                    if url != self.last_cover_url || self.look.cover_palette.is_empty() {
                        self.last_cover_url = url.to_string();
                        self.look.cover_palette = pal.clone();
                        self.look.cover_color = pal.first().copied();
                    }
                }
            } else if !self.last_cover_url.is_empty() || !self.look.cover_palette.is_empty() {
                // Трек без обложки — сбрасываем устаревшую палитру предыдущего трека
                self.look.cover_color = None;
                self.look.cover_palette.clear();
                self.last_cover_url.clear();
            }
        }
    }

    fn draw_nav_arrows(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        chrome_alpha: f32,
    ) {
        if chrome_alpha <= 0.05 {
            return;
        }
        let start_x = if cfg!(target_os = "macos") { 80.0 } else { 12.0 };
        let top_y = if cfg!(target_os = "macos") { 4.0 } else { 6.0 };
        egui::Area::new(Id::new("top_nav_arrows"))
            .order(egui::Order::Middle)
            .fixed_pos(Pos2::new(win_rect.left() + start_x, win_rect.top() + top_y))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    // Единственная кнопка сворачивания боковой панели — сверху рядом с ← →
                    if icon_btn(
                        ui,
                        p,
                        &mut self.atlas,
                        Ic::Sidebar,
                        26.0,
                        16.0,
                        false,
                        Some(with_alpha(p.txt, 0.86 * chrome_alpha)),
                        false,
                        Some(if self.look.sidebar_collapsed {
                            "Развернуть меню"
                        } else {
                            "Свернуть меню"
                        }),
                    )
                    .clicked()
                    {
                        self.look.sidebar_collapsed = !self.look.sidebar_collapsed;
                        self.look.save();
                    }

                    // Неактивные стрелки ←/→ не имеют hover-подсветки и курсора-руки
                    let can_b = self.nav.can_back();
                    if can_b {
                        if icon_btn(
                            ui,
                            p,
                            &mut self.atlas,
                            Ic::Left,
                            26.0,
                            16.0,
                            false,
                            Some(with_alpha(p.txt, 0.86 * chrome_alpha)),
                            false,
                            Some("Назад"),
                        )
                        .clicked()
                        {
                            self.nav.back();
                        }
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                        self.atlas.paint_icon(
                            ctx,
                            ui.painter(),
                            r.center(),
                            16.0,
                            Ic::Left,
                            with_alpha(p.txt, 0.24 * chrome_alpha),
                        );
                    }

                    let can_f = self.nav.can_forward();
                    if can_f {
                        if icon_btn(
                            ui,
                            p,
                            &mut self.atlas,
                            Ic::Right,
                            26.0,
                            16.0,
                            false,
                            Some(with_alpha(p.txt, 0.86 * chrome_alpha)),
                            false,
                            Some("Вперёд"),
                        )
                        .clicked()
                        {
                            self.nav.forward();
                        }
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                        self.atlas.paint_icon(
                            ctx,
                            ui.painter(),
                            r.center(),
                            16.0,
                            Ic::Right,
                            with_alpha(p.txt, 0.24 * chrome_alpha),
                        );
                    }
                });
            });
    }

    fn draw_update_offer(&mut self, ctx: &egui::Context, win_rect: Rect, p: &Palette) {
        let st = UPDATER.state();
        if matches!(st, UpdateState::Idle | UpdateState::Checking) {
            return;
        }
        let top_y = if cfg!(target_os = "macos") { 34.0 } else { 10.0 };
        let w = 380.0_f32.min(win_rect.width() - 32.0);
        egui::Area::new(Id::new("update_offer_banner"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(
                win_rect.center().x - w * 0.5,
                win_rect.top() + top_y,
            ))
            .show(ctx, |ui| {
                let [cr, cg, cb, _] = to_straight_srgba(p.card2);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(cr, cg, cb))
                    .corner_radius(CornerRadius::same(R_LG as u8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(w - 24.0);
                        if let UpdateState::Available { version, .. } = st {
                            ui.horizontal(|ui| {
                                let (ir, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                self.atlas.paint_icon(
                                    ctx,
                                    ui.painter(),
                                    ir.center(),
                                    16.0,
                                    Ic::Refresh,
                                    p.acc,
                                );
                                ui.label(
                                    egui::RichText::new(format!("Доступна Melos {version}"))
                                        .font(FontId::new(14.5, font_semibold()))
                                        .color(p.txt),
                                );
                            });
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if primary_btn(
                                    ui,
                                    p,
                                    &mut self.atlas,
                                    "Открыть релиз",
                                    Some(Ic::Link),
                                )
                                .clicked()
                                {
                                    UPDATER.apply_update();
                                }
                                if secondary_btn(ui, p, &mut self.atlas, "Позже", None, false)
                                    .clicked()
                                {
                                    UPDATER.dismiss();
                                }
                            });
                        }
                    });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_home_stage(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        p: &Palette,
        dt: f32,
        imm_host_active: bool,
    ) {
        let track = PLAYER.current();
        if imm_host_active {
            // Мозг или обложка уже рисуются полноэкранным хостом
            return;
        }
        if self.look.brain {
            self.brain.draw(
                ui,
                rect,
                p,
                &self.look,
                &self.pulse,
                &mut self.imm,
                dt,
                true,
                Vec2::new(0.5, 0.45),
                if rect.width() > rect.height() * 1.2 {
                    1.3
                } else {
                    1.15
                },
                1.0,
                0.0,
                1.0,
                false,
                false,
                false,
                None,
                1.0,
            );
        } else if let Some(ref t) = track {
            let cover_sz = (rect.width().min(rect.height()) * 0.48).clamp(160.0, 272.0);
            let url = t.big_cover_url.as_deref().or(t.small_cover_url.as_deref());
            self.dot_cover.draw(
                ui,
                rect.center(),
                cover_sz,
                url,
                p,
                &self.look,
                &self.pulse,
                &mut self.images,
                &mut self.atlas,
            );
        } else {
            // Без «Мозга» и без играющего трека — чистый бренд-заголовок по центру
            ui.painter().text(
                Pos2::new(rect.center().x, rect.center().y - 24.0),
                Align2::CENTER_CENTER,
                "Melos",
                FontId::new(34.0, font_bold()),
                with_alpha(p.txt, 0.24),
            );
        }
    }
}

impl eframe::App for MelosApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = now_ms();
        let now_inst = std::time::Instant::now();
        let dt = now_inst
            .duration_since(self.last_frame_at)
            .as_secs_f32()
            .clamp(0.001, 0.08);
        self.last_frame_at = now_inst;

        // Автопроверка обновлений через 5 с после запуска
        if !self.update_checked && now - self.started_at > 5000 {
            self.update_checked = true;
            UPDATER.start_check();
        }

        let _ = self.images.poll(ctx);

        let system_dark = ctx
            .system_theme()
            .map(|t| t == egui::Theme::Dark)
            .unwrap_or(true);
        let p = self.pal_anim.update(&self.look, system_dark, dt);
        apply_egui_style(ctx, &p);

        if self.last_window_dark != Some(p.dark) {
            self.last_window_dark = Some(p.dark);
            set_windows_dark_titlebar(self.win_hwnd, p.dark);
            ctx.set_theme(if p.dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
        }

        let win_rect = ctx.screen_rect();
        if !ctx.input(|i| i.viewport().minimized.unwrap_or(false))
            && win_rect.width() >= 260.0
            && win_rect.height() >= 180.0
        {
            self.last_win_size = win_rect.size();
        }
        let compact = win_rect.width() < 600.0 || win_rect.height() < 320.0;
        let show_side_inline = win_rect.width() >= 920.0;
        if show_side_inline {
            self.nav.side_drawer = false;
        }

        // Компактный MiniPlayer держится поверх окон (как в Kotlin Main.kt)
        if compact != self.last_compact {
            self.last_compact = compact;
            self.imm.wake(true);
            self.imm.depth = 0.0;
            self.brain.on_layout_mode_changed();
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if compact {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
            if compact && self.look.brain {
                let title = PLAYER
                    .current()
                    .map(|t| t.full_title())
                    .unwrap_or_else(|| "Melos".to_string());
                self.brain.say(title);
            }
        }

        // Обновление аудио-пульса, метаданных, кэша сервисов, текстов и очереди команд
        self.screens.sync_services();
        self.pulse.update(dt, self.look.sync_shift_ms);
        self.sync_track_meta(ctx);
        self.process_ui_cmds(&p);

        // Глобальные горячие клавиши и детектор пробуждения иммерсивного режима
        self.handle_shortcuts(ctx, compact, show_side_inline);
        let exit_click = self.handle_immersion_pointer(ctx, win_rect, compact);

        // При смене экрана закрываем открытые меню сортировки и сбрасываем состояние поиска
        let screen_key = format!("{:?}", self.nav.current());
        if screen_key != self.last_screen_key {
            let was_search = self.last_screen_key.starts_with("Search");
            let is_search = matches!(self.nav.current(), Screen::Search { .. });
            if was_search && !is_search {
                self.search.on_leave();
            }
            self.screens.close_open_sorts();
            self.screens.last_had_filter_input = false;
            self.last_screen_key = screen_key;
        }

        let track = PLAYER.current();
        let status = PLAYER.status();
        let on_home = matches!(self.nav.current(), Screen::Home);
        let overlay_open =
            self.nav.sheet.is_some() || self.nav.palette_open || self.nav.side_drawer;
        let raw_drop = self.pulse.drop.max(self.pulse.st_drop);
        let native_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));

        self.imm.tick(
            dt,
            self.look.immersion,
            native_fullscreen,
            self.look.fullscreen_click_exit,
            self.look.motion,
            compact,
            on_home,
            status,
            track.is_some(),
            overlay_open,
            false,
            self.lyrics.loading,
            self.lyrics.has_synced(),
            raw_drop,
        );

        let imm_host = self.imm.is_host_active(compact, track.is_some(), on_home);
        let imm_d = self.imm.depth;
        let chrome_alpha = (1.0 - imm_d * 1.15).clamp(0.0, 1.0);
        let nav_alpha = (1.0 - imm_d * 1.25).clamp(0.0, 1.0);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.bg))
            .show(ctx, |ui| {
                let full = ui.max_rect();

                // Предварительно вычисляем геометрию Stage, чтобы центр Brain/обложки был актуален
                // уже на первом проходе (Backdrop, ImmersionFx, PaletteWave) без лага в 1 кадр
                let top_inset = if cfg!(target_os = "macos") { 32.0 } else { 36.0 };
                let pad = 10.0;
                let gap = 10.0;
                let bar_h = 94.0;
                let content_top = full.top() + top_inset;
                let bar_rect = Rect::from_min_max(
                    Pos2::new(full.left() + pad, full.bottom() - pad - bar_h),
                    Pos2::new(full.right() - pad, full.bottom() - pad),
                );
                let main_bot = (bar_rect.top() - gap).max(content_top + 120.0);
                let side_w = if show_side_inline {
                    if full.width() < 1200.0 { 296.0 } else { 350.0 }
                } else {
                    0.0
                };
                let right_limit = if show_side_inline {
                    full.right() - pad - side_w - gap
                } else {
                    full.right() - pad
                };
                let sb_full_w = if full.width() < 760.0 {
                    176.0
                } else if full.width() < 1100.0 {
                    204.0
                } else {
                    226.0
                };
                let sb_w = if compact {
                    0.0
                } else {
                    self.sidebar_anim.step_width(
                        self.look.sidebar_collapsed,
                        self.look.motion,
                        dt,
                        sb_full_w,
                    )
                };
                let sb_rect = Rect::from_min_max(
                    Pos2::new(full.left() + pad, content_top),
                    Pos2::new(full.left() + pad + sb_w, main_bot),
                );
                let stage_rect = Rect::from_min_max(
                    Pos2::new(sb_rect.right(), content_top),
                    Pos2::new(right_limit.max(sb_rect.right() + 180.0), main_bot),
                );
                if !compact {
                    self.imm.stage_rect = stage_rect;
                    self.imm.brain_center = if imm_host {
                        Some(self.imm.compute_host_center(full, self.look.brain))
                    } else {
                        None
                    };
                } else {
                    self.imm.brain_center = None;
                }

                // 1) Фон: точечная матрица Backdrop (в режиме обложки) + два угловых свечения CoverGlow
                self.imm_fx.draw_backdrop_and_glow(
                    ui,
                    full,
                    &p,
                    &self.look,
                    &self.pulse,
                    &self.imm,
                    &mut self.brain,
                    dt,
                );

                if compact {
                    // Компактный режим MiniPlayer (с живым Brain или чистым текстом)
                    #[cfg(target_os = "macos")]
                    {
                        let drag_r = Rect::from_min_max(
                            Pos2::new(full.left() + 76.0, full.top()),
                            Pos2::new(full.right(), full.top() + 26.0),
                        );
                        let drag_resp =
                            ui.interact(drag_r, Id::new("mac_titlebar_drag"), Sense::click_and_drag());
                        if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                        if drag_resp.double_clicked() {
                            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }
                    }
                    draw_mini_player(
                        ui,
                        full,
                        &p,
                        &self.look,
                        &mut self.pulse,
                        &mut self.imm,
                        &mut self.brain,
                        &mut self.player_bar,
                        &mut self.atlas,
                        dt,
                    );
                    draw_bursts_and_ripples(ctx, &self.pulse, &p);
                    paint_toasts(ctx, &p);
                    return;
                }

                // 2) В иммерсивном режиме: фоновые образы + подложка Stage под Brain + сам полноэкранный Brain
                if imm_d > 0.005 {
                    self.imm_fx.draw_immersion_fx(
                        ui,
                        full,
                        &p,
                        &self.pulse,
                        &self.imm,
                        &mut self.brain,
                        dt,
                    );
                }
                let portal_clip = if imm_d < 0.60 {
                    let e = smooth01(imm_d / 0.60);
                    Some(Rect::from_min_max(
                        Pos2::new(
                            stage_rect.left() + (full.left() - stage_rect.left()) * e,
                            stage_rect.top() + (full.top() - stage_rect.top()) * e,
                        ),
                        Pos2::new(
                            stage_rect.right() + (full.right() - stage_rect.right()) * e,
                            stage_rect.bottom() + (full.bottom() - stage_rect.bottom()) * e,
                        ),
                    ))
                } else {
                    None
                };

                if imm_host {
                    if chrome_alpha > 0.005 {
                        let card_col = mul_alpha(p.card, chrome_alpha);
                        ui.painter().rect_filled(
                            stage_rect,
                            CornerRadius {
                                nw: 0,
                                sw: 0,
                                ne: R_LG as u8,
                                se: R_LG as u8,
                            },
                            card_col,
                        );
                    }
                    if self.look.brain {
                        self.brain.draw(
                            ui,
                            full,
                            &p,
                            &self.look,
                            &self.pulse,
                            &mut self.imm,
                            dt,
                            !exit_click,
                            Vec2::new(0.5, 0.48),
                            1.12,
                            1.0,
                            0.0,
                            1.0,
                            false,
                            true,
                            true,
                            portal_clip,
                            1.0,
                        );
                    } else if let Some(ref t) = track {
                        // Хост обложки рисуем в том же слое с portal_clip, чтобы он не перекрывал Sidebar/SidePanel/PlayerBar
                        ImmersionFxState::draw_immersion_cover_host(
                            ui,
                            full,
                            t,
                            &p,
                            &self.look,
                            &self.pulse,
                            &mut self.imm,
                            &mut self.dot_cover,
                            &mut self.images,
                            &mut self.atlas,
                            portal_clip,
                        );
                    }
                }

                // На macOS верхняя полоса перетаскивания регистрируется ПОСЛЕ brain_imm, чтобы Brain не перехватывал перетаскивание окна
                #[cfg(target_os = "macos")]
                if chrome_alpha > 0.05
                    && !overlay_open
                    && !exit_click
                    && !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
                {
                    let drag_r = Rect::from_min_max(
                        Pos2::new(full.left() + 172.0, full.top()),
                        Pos2::new(full.right(), full.top() + 30.0),
                    );
                    let drag_resp =
                        ui.interact(drag_r, Id::new("mac_titlebar_drag"), Sense::click_and_drag());
                    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    if drag_resp.double_clicked() {
                        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    }
                }

                // 4) Sidebar (вогнутые вкладки для закреплённых сервисов и пунктов навигации)
                let mut enter_imm_brand = false;
                if chrome_alpha > 0.01 {
                    draw_sidebar(
                        ui,
                        sb_rect,
                        &p,
                        &self.look,
                        &mut self.nav,
                        &mut self.sidebar_anim,
                        &mut self.atlas,
                        dt,
                        chrome_alpha,
                        &mut enter_imm_brand,
                    );
                }
                if enter_imm_brand && !exit_click {
                    self.imm.enter_now(true, self.look.fullscreen_click_exit);
                }

                // 5) Stage (подложка карточки + ненавязчивый фоновый Мозг на подэкранах + активный экран)
                if !imm_host && chrome_alpha > 0.01 {
                    let card_col = mul_alpha(p.card, chrome_alpha);
                    ui.painter().rect_filled(
                        stage_rect,
                        CornerRadius {
                            nw: 0,
                            sw: 0,
                            ne: R_LG as u8,
                            se: R_LG as u8,
                        },
                        card_col,
                    );
                }

                // Деликатный фоновый Brain (8% прозрачности) позади контента подэкранов (как в Kotlin Stage.kt)
                if !on_home && self.look.brain && chrome_alpha > 0.05 {
                    self.brain.draw(
                        ui,
                        stage_rect,
                        &p,
                        &self.look,
                        &self.pulse,
                        &mut self.imm,
                        dt,
                        false,
                        Vec2::new(0.5, 0.48),
                        1.1,
                        0.0,
                        0.0,
                        1.0,
                        false,
                        true,
                        false,
                        Some(stage_rect),
                        0.08 * chrome_alpha,
                    );
                }

                {
                    let cur_screen = self.nav.current().clone();
                    match cur_screen {
                        Screen::Home => {
                            self.draw_home_stage(ui, stage_rect, &p, dt, imm_host);
                        }
                        other => {
                            if chrome_alpha > 0.05 {
                                let inner = stage_rect.shrink2(Vec2::new(18.0, 14.0));
                                let mut st_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                                st_ui.set_clip_rect(stage_rect);
                                match other {
                                    Screen::Search { query, service } => {
                                        self.search.sync_route(&query, &service);
                                        self.search.draw(
                                            &mut st_ui,
                                            &p,
                                            &self.look,
                                            &mut self.nav,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::Open(node) => {
                                        self.screens.draw_node_screen(
                                            &mut st_ui,
                                            &node,
                                            &p,
                                            &self.look,
                                            &mut self.nav,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::OpenPath { path, title } => {
                                        self.screens.draw_open_path(
                                            &mut st_ui,
                                            &path,
                                            &title,
                                            &p,
                                            &self.look,
                                            &mut self.nav,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::Track(tr) => {
                                        self.screens.draw_track_screen(
                                            &mut st_ui,
                                            &tr,
                                            &p,
                                            &self.look,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::Favorites => {
                                        self.screens.draw_library_screen(
                                            &mut st_ui,
                                            &p,
                                            &self.look,
                                            &mut self.nav,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::History => {
                                        self.screens.draw_history_screen(
                                            &mut st_ui,
                                            &p,
                                            &mut self.nav,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::Downloads => {
                                        self.screens.draw_downloads_screen(
                                            &mut st_ui,
                                            &p,
                                            &self.look,
                                            &self.pulse,
                                            &mut self.images,
                                            &mut self.atlas,
                                        );
                                    }
                                    Screen::Home => {}
                                }
                            }
                        }
                    }
                }

                // 6) Правая панель (Текст | Очередь) — inline на >= 920 px
                if show_side_inline && chrome_alpha > 0.01 {
                    let side_rect = Rect::from_min_max(
                        Pos2::new(stage_rect.right() + gap, content_top),
                        Pos2::new(full.right() - pad, main_bot),
                    );
                    draw_side_panel(
                        ui,
                        side_rect,
                        &p,
                        &self.look,
                        &mut self.nav,
                        &self.pulse,
                        &self.lyrics,
                        &mut self.side_panel,
                        &mut self.images,
                        &mut self.atlas,
                        chrome_alpha,
                        false,
                        dt,
                    );
                }

                // 7) Нижняя панель плеера
                if chrome_alpha > 0.01 {
                    draw_player_bar(
                        ui,
                        bar_rect,
                        &p,
                        &self.look,
                        &mut self.nav,
                        &mut self.pulse,
                        &mut self.player_bar,
                        &mut self.images,
                        &mut self.atlas,
                        !show_side_inline,
                        chrome_alpha,
                        dt,
                    );
                }

                // 8) 5-строчные караоке-титры в иммерсивном режиме
                if self.imm.depth > 0.002 {
                    let _ = self.imm_fx.draw_immersion_lyrics(
                        ui,
                        full,
                        &p,
                        &self.pulse,
                        &self.imm,
                        &self.lyrics,
                        dt,
                    );
                }

                // На кадре клика выхода из иммерсивного перехватываем нажатие прозрачным слоем без исчезновения панелей
                if exit_click {
                    egui::Area::new(Id::new("imm_exit_swallow"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(full.min)
                        .show(ctx, |ui| {
                            let _ = ui.allocate_exact_size(full.size(), Sense::click_and_drag());
                        });
                }

                // 9) Выдвижная шторка правой панели на узких окнах (< 920 px)
                if !show_side_inline && self.nav.side_drawer {
                    let dr_w = 340.0_f32.min(full.width() - 28.0);
                    let dr_rect = Rect::from_min_max(
                        Pos2::new(full.right() - pad - dr_w, content_top),
                        Pos2::new(full.right() - pad, bar_rect.top() - gap),
                    );
                    let mut close_dr = false;
                    egui::Area::new(Id::new("side_drawer_overlay"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(full.min)
                        .show(ctx, |ui| {
                            let (_, scrim_r) = ui.allocate_exact_size(full.size(), Sense::click());
                            ui.painter().rect_filled(full, CornerRadius::ZERO, p.scrim);
                            if scrim_r.clicked() {
                                if let Some(pos) = ctx.pointer_interact_pos() {
                                    if !dr_rect.contains(pos) {
                                        close_dr = true;
                                    }
                                }
                            }
                            ui.painter()
                                .rect_filled(dr_rect, CornerRadius::same(R_LG as u8), p.bg);
                            let _ = ui.interact(dr_rect, Id::new("side_drawer_block"), Sense::click());
                            draw_side_panel(
                                ui,
                                dr_rect,
                                &p,
                                &self.look,
                                &mut self.nav,
                                &self.pulse,
                                &self.lyrics,
                                &mut self.side_panel,
                                &mut self.images,
                                &mut self.atlas,
                                1.0,
                                true,
                                dt,
                            );
                        });
                    if close_dr {
                        self.nav.side_drawer = false;
                    }
                }

                // 10) Верхние стрелки навигации + кнопка сворачивания сайдбара
                if !exit_click {
                    self.draw_nav_arrows(ctx, full, &p, nav_alpha);
                }

                // 11) Баннер обновления, тосты, волна палитры, щупальце смены трека и всплески
                self.draw_update_offer(ctx, full, &p);
                paint_toasts(ctx, &p);
                self.imm_fx
                    .draw_palette_wave(ctx, full, &self.look, &self.pulse, &self.imm);
                self.brain.draw_tentacle_overlay(
                    ctx,
                    &p,
                    &self.look,
                    &mut self.pulse,
                    on_home && chrome_alpha > 0.25,
                    dt,
                );
                draw_bursts_and_ripples(ctx, &self.pulse, &p);

                // 12) Оверлеи: Настройки / Эквалайзер / Палитра команд (⌘K)
                match self.nav.sheet {
                    Some(Sheet::Settings) => {
                        self.sheets.draw_settings_sheet(
                            ctx,
                            full,
                            &p,
                            &mut self.look,
                            &mut self.nav,
                            &mut self.images,
                            &mut self.atlas,
                        );
                    }
                    Some(Sheet::Eq) => {
                        self.sheets.draw_eq_sheet(
                            ctx,
                            full,
                            &p,
                            &mut self.nav,
                            &self.pulse,
                            &mut self.atlas,
                        );
                    }
                    None => {}
                }
                if self.nav.palette_open {
                    self.palette_ui
                        .draw(ctx, full, &p, &mut self.nav, &mut self.atlas);
                }
            });

        // Сохраняем флаг фокуса текстового поля для следующего кадра (egui сбрасывает фокус до update на Escape)
        self.last_text_focused = ctx.wants_keyboard_input();

        // Сброс необработанных одноразовых запросов фокуса/очистки фильтра в конце кадра
        self.nav.focus_filter_req = false;
        self.nav.clear_filter_req = false;

        // Умный планировщик кадров: спим при свёрнутом окне, не жжём 120 FPS в фоне или на паузе
        let (minimized, focused) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.minimized.unwrap_or(false), vp.focused.unwrap_or(true))
        });
        if minimized {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }
        let dl_running = DOWNLOADS
            .snapshot()
            .iter()
            .any(|(_, s)| matches!(s, DownloadState::Running { .. }));
        let active_anim = status == DeckStatus::Playing
            || matches!(status, DeckStatus::Opening | DeckStatus::Buffering)
            || (self.imm.depth > 0.001 && self.imm.depth < 0.999)
            || (self.imm.layout_left > 0.001 && self.imm.layout_left < 0.999)
            || !self.pulse.bursts.is_empty()
            || !self.pulse.ripples.is_empty()
            || dl_running
            || self.brain.is_animating()
            || self.sidebar_anim.is_animating()
            || self.pal_anim.is_animating()
            || self.imm_fx.is_animating(&self.look)
            || self.side_panel.is_animating()
            || self.dot_cover.is_transitioning()
            || !active_toasts().is_empty();
        let idle_brain =
            self.look.motion && self.look.brain && (compact || on_home || chrome_alpha > 0.05);
        if !focused {
            // В фоне (под другими окнами) хватает ~20 FPS для прогресса/мини-плеера вместо 120 FPS
            if active_anim {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        } else if active_anim {
            ctx.request_repaint();
        } else if idle_brain {
            // Спокойное дыхание Мозга на паузе: 30 FPS вместо 120 FPS (при движении мыши egui рисует сразу)
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn on_exit(&mut self) {
        self.nav.save_sync();
        let w = self.last_win_size.x.round() as i64;
        let h = self.last_win_size.y.round() as i64;
        if w >= 260 && h >= 180 {
            crate::core::SETTINGS.put_i64("win.w", w);
            crate::core::SETTINGS.put_i64("win.h", h);
        }
        crate::platform::chromium::shutdown();
        PLAYER.shutdown();
        crate::core::SETTINGS.flush();
    }
}

#[cfg(not(target_os = "macos"))]
fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

fn main() -> eframe::Result<()> {
    // Гарантируем поднятие Tokio-рантайма до старта UI
    let _ = &*RUNTIME;

    let saved_w = crate::core::SETTINGS
        .i64("win.w")
        .unwrap_or(1280)
        .clamp(260, 4096) as f32;
    let saved_h = crate::core::SETTINGS
        .i64("win.h")
        .unwrap_or(820)
        .clamp(180, 2560) as f32;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Melos")
        .with_inner_size([saved_w, saved_h])
        .with_min_inner_size([260.0, 180.0]);
    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }
    #[cfg(target_os = "macos")]
    {
        viewport = viewport
            .with_icon(egui::IconData::default())
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        vsync: true,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            present_mode: wgpu::PresentMode::AutoVsync,
            // На macOS Metal desired_maximum_frame_latency = 1 задаёт CAMetalLayer.maximumDrawableCount = 2
            // (двойная буферизация), из-за чего в полноэкранном режиме Direct-to-Display nextDrawable()
            // блокируется в ожидании сканирования и роняет FPS вдвое. None → дефолт wgpu (2 → 3 буфера).
            desired_maximum_frame_latency: None,
            ..Default::default()
        },
        ..Default::default()
    };

    eframe::run_native(
        "Melos",
        options,
        Box::new(|cc| Ok(Box::new(MelosApp::new(cc)))),
    )
}
