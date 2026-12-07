use crate::audio::engine::AudioOutputDevice;
use crate::audio::eq::{eq_over_db, preset_label, FREQS, VLC_PRESETS, VLC_UNITY_PREAMP};
use crate::audio::player::{Quality, PLAYER};
use crate::core::{now_ms, toast_error, toast_long, toast_short, NetStatus, PageCache, RUNTIME};
use crate::download::{Downloads, DOWNLOAD_INDEX};
use crate::library::SERVICE_LIKES;
use crate::platform::{
    open_dir, open_url, pick_folder, UpdateState, APP_VERSION, RELEASES_PAGE, UPDATER,
};
use crate::services::{LoginStep, MusicService, SERVICES};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{
    cap, icon_btn, primary_btn, secondary_btn, seg, switch_row, text_trunc,
};
use crate::ui::state::{post_ui, NavState, PulseState, UiCmd, MELOS_SECTION};
use crate::ui::theme::{
    font_bold, font_medium, font_semibold, lerp_c, tracks_count, with_alpha, Accent, Look, Palette,
    ThemeMode, R_BTN, R_LG, R_MD, R_SM,
};
use egui::epaint::{Mesh, RectShape, Vertex};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Pos2, Rect, ScrollArea,
    Sense, Shape, Stroke, TextEdit, Ui, Vec2,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

enum LoginAsyncResult {
    WebDone { service_id: String, res: Result<Option<String>, String> },
    CredDone { service_id: String, res: Result<LoginStep, String> },
}

pub struct SheetsState {
    // Состояние логина по сервисам
    pub expanded_login: Option<String>,
    pub cred_variant: HashMap<String, usize>,
    pub cred_fields: HashMap<(String, String), String>,
    pub cred_step: HashMap<String, LoginStep>,
    pub cred_step_val: HashMap<String, String>,
    pub busy_logins: HashMap<String, bool>,
    login_incoming: Arc<Mutex<Vec<LoginAsyncResult>>>,
    was_logged_on_open: HashMap<String, bool>,

    // Кэшированные счётчики сервисов и загрузок (обновляем раз в 1 с, не на каждый кадр)
    svc_counts_at: i64,
    svc_counts: HashMap<String, (usize, usize)>,
    total_dl_cached: usize,

    // Кэш и папка загрузок
    pub dl_folder_text: String,
    cache_used_bytes: Arc<Mutex<Option<u64>>>,
    cache_checked_at: i64,

    // Выпадающее меню «Сервис по умолчанию»
    preferred_menu_open: bool,
    preferred_menu_just_closed: bool,

    // Выпадающее меню «Устройство вывода»
    audio_dev_menu_open: bool,
    audio_dev_menu_just_closed: bool,
    audio_devices_cache: Vec<AudioOutputDevice>,
    audio_devices_at: i64,

    // Эквалайзер
    pub eq_menu_open: bool,
    eq_menu_just_closed: bool,
    pub eq_last_click: [(i64, f32); 11],
}

impl SheetsState {
    pub fn new() -> Self {
        Self {
            expanded_login: None,
            cred_variant: HashMap::new(),
            cred_fields: HashMap::new(),
            cred_step: HashMap::new(),
            cred_step_val: HashMap::new(),
            busy_logins: HashMap::new(),
            login_incoming: Arc::new(Mutex::new(Vec::new())),
            was_logged_on_open: HashMap::new(),
            svc_counts_at: 0,
            svc_counts: HashMap::new(),
            total_dl_cached: 0,
            dl_folder_text: Downloads::folder().to_string_lossy().to_string(),
            cache_used_bytes: Arc::new(Mutex::new(None)),
            cache_checked_at: 0,
            preferred_menu_open: false,
            preferred_menu_just_closed: false,
            audio_dev_menu_open: false,
            audio_dev_menu_just_closed: false,
            audio_devices_cache: Vec::new(),
            audio_devices_at: 0,
            eq_menu_open: false,
            eq_menu_just_closed: false,
            eq_last_click: [(0, 0.0); 11],
        }
    }

    pub fn has_open_eq_menu(&self) -> bool {
        self.eq_menu_open || self.preferred_menu_open || self.audio_dev_menu_open
    }

    pub fn close_eq_menu(&mut self) {
        self.eq_menu_open = false;
        self.preferred_menu_open = false;
        self.audio_dev_menu_open = false;
    }

    fn refresh_audio_devices(&mut self, force: bool) {
        let now = now_ms();
        if !force && self.audio_devices_at > 0 && now - self.audio_devices_at < 5000 {
            return;
        }
        self.audio_devices_at = now;
        self.audio_devices_cache = PLAYER.audio_output_devices();
    }

    fn refresh_svc_counts(&mut self) {
        let now = now_ms();
        if now - self.svc_counts_at < 1000 && self.svc_counts_at > 0 {
            return;
        }
        self.svc_counts_at = now;
        let all_dl = DOWNLOAD_INDEX.all();
        self.total_dl_cached = all_dl.len();
        let likes = SERVICE_LIKES.snapshot();
        self.svc_counts.clear();
        for b in likes {
            self.svc_counts.entry(b.service_id).or_default().0 = b.tracks.len();
        }
        for e in all_dl {
            self.svc_counts.entry(e.snap.service).or_default().1 += 1;
        }
    }

    fn poll_login(&mut self, p: &Palette, nav: &mut NavState) {
        let items: Vec<LoginAsyncResult> = {
            let mut g = self.login_incoming.lock();
            if g.is_empty() {
                return;
            }
            std::mem::take(&mut *g)
        };
        for item in items {
            match item {
                LoginAsyncResult::WebDone { service_id, res } => {
                    self.busy_logins.insert(service_id.clone(), false);
                    match res {
                        Ok(Some(msg)) => {
                            // Сервисы сами открывают браузер и возвращают подсказку — URL открываем только если вернулся URL
                            if msg.starts_with("http://") || msg.starts_with("https://") {
                                open_url(&msg);
                                toast_short("Завершите вход в открывшемся браузере");
                            } else if !msg.is_empty() {
                                toast_long(msg);
                            }
                        }
                        Ok(None) => {
                            if let Some(svc) = SERVICES.by_id(&service_id) {
                                if svc.is_logged() {
                                    post_ui(UiCmd::BrainFlash(p.ok));
                                    SERVICES.bump();
                                    if nav.login_for.as_deref() == Some(service_id.as_str()) {
                                        nav.sheet = None;
                                        nav.login_for = None;
                                        nav.select_section(service_id);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
                LoginAsyncResult::CredDone { service_id, res } => {
                    self.busy_logins.insert(service_id.clone(), false);
                    match res {
                        Ok(LoginStep::Success) => {
                            self.cred_step.remove(&service_id);
                            self.cred_step_val.remove(&service_id);
                            self.cred_fields.retain(|(sid, _), _| sid != &service_id);
                            if self.expanded_login.as_deref() == Some(service_id.as_str()) {
                                self.expanded_login = None;
                            }
                            post_ui(UiCmd::BrainFlash(p.ok));
                            SERVICES.bump();
                            toast_short("Вход выполнен");
                            if nav.login_for.as_deref() == Some(service_id.as_str()) {
                                nav.sheet = None;
                                nav.login_for = None;
                                nav.select_section(service_id);
                            }
                        }
                        Ok(step) => {
                            self.cred_step.insert(service_id.clone(), step);
                            self.cred_step_val.insert(service_id, String::new());
                        }
                        Err(e) => {
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
            }
        }
    }

    fn refresh_cache_size(&mut self, ctx: &egui::Context) {
        let now = now_ms();
        if now - self.cache_checked_at < 3000 {
            return;
        }
        self.cache_checked_at = now;
        let slot = self.cache_used_bytes.clone();
        let ctx_c = ctx.clone();
        RUNTIME.spawn_blocking(move || {
            let used = PageCache::used_bytes();
            *slot.lock() = Some(used);
            ctx_c.request_repaint();
        });
    }

    /// Лист настроек (или карточка входа для конкретного сервиса, если задан `nav.login_for`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_settings_sheet(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        look: &mut Look,
        nav: &mut NavState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        self.poll_login(p, nav);
        self.refresh_cache_size(ctx);
        self.refresh_svc_counts();
        self.refresh_audio_devices(false);

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            if self.preferred_menu_open {
                self.preferred_menu_open = false;
            } else if self.audio_dev_menu_open {
                self.audio_dev_menu_open = false;
            } else {
                nav.sheet = None;
                nav.login_for = None;
            }
            return;
        }

        let target = nav
            .login_for
            .as_deref()
            .and_then(|id| SERVICES.by_id(id));
        if let Some(ref svc) = target {
            let was = *self
                .was_logged_on_open
                .entry(svc.id().to_string())
                .or_insert_with(|| svc.is_logged());
            if !was && svc.is_logged() {
                self.was_logged_on_open.remove(svc.id());
                let sid = svc.id().to_string();
                nav.sheet = None;
                nav.login_for = None;
                nav.select_section(sid);
                return;
            }
        } else {
            self.was_logged_on_open.clear();
        }

        let title = target.as_ref().map(|s| s.name()).unwrap_or("Настройки");
        let panel_w = (win_rect.width() - 24.0).min(640.0).max(320.0);
        let panel_h = (win_rect.height() * 0.90).max(320.0);
        let panel_rect = Rect::from_min_size(
            Pos2::new(
                win_rect.center().x - panel_w * 0.5,
                win_rect.bottom() - panel_h,
            ),
            Vec2::new(panel_w, panel_h),
        );

        let mut close = false;
        let mut pref_anchor = Rect::NOTHING;
        let mut audio_dev_anchor = Rect::NOTHING;
        let was_pref_open = self.preferred_menu_open;
        let was_audio_open = self.audio_dev_menu_open;
        egui::Area::new(Id::new("settings_sheet_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(win_rect.min)
            .show(ctx, |ui| {
                let (_, scrim_resp) = ui.allocate_exact_size(win_rect.size(), Sense::click());
                ui.painter().rect_filled(win_rect, CornerRadius::ZERO, p.scrim);
                if scrim_resp.clicked()
                    && !was_pref_open
                    && !self.preferred_menu_just_closed
                    && !was_audio_open
                    && !self.audio_dev_menu_just_closed
                {
                    if let Some(pos) = ctx.pointer_interact_pos() {
                        if !panel_rect.contains(pos) {
                            close = true;
                        }
                    }
                }
                if !ctx.input(|i| i.pointer.primary_down()) {
                    self.preferred_menu_just_closed = false;
                    self.audio_dev_menu_just_closed = false;
                }

                // Стеклянная панель снизу по центру без рамок
                ui.painter().rect_filled(
                    panel_rect,
                    CornerRadius {
                        nw: 20,
                        ne: 20,
                        sw: 0,
                        se: 0,
                    },
                    p.bg,
                );
                let _ = ui.interact(panel_rect, Id::new("settings_sheet_block"), Sense::click());

                let inner = panel_rect.shrink2(Vec2::new(14.0, 12.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));

                // Шапка листа
                child.horizontal(|ui| {
                    if icon_btn(
                        ui,
                        p,
                        atlas,
                        Ic::Left,
                        34.0,
                        17.0,
                        false,
                        None,
                        true,
                        Some("Закрыть"),
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(title)
                            .font(FontId::new(19.0, font_bold()))
                            .color(p.txt),
                    );
                });
                child.add_space(10.0);

                // Контент без видимого скроллбара (трекпад/колёсико работают)
                ScrollArea::vertical()
                    .id_salt("settings_sheet_scroll")
                    .auto_shrink([false, false])
                    .show(&mut child, |ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        if let Some(ref svc) = target {
                            sheet_card(ui, p, |ui| {
                                self.draw_service_row(ui, svc, p, look, nav, images, atlas, true);
                            });
                        } else {
                            self.draw_full_settings(
                                ui,
                                p,
                                look,
                                nav,
                                images,
                                atlas,
                                &mut pref_anchor,
                                &mut audio_dev_anchor,
                            );
                        }
                        ui.add_space(20.0);
                    });
            });

        if self.preferred_menu_open && pref_anchor.width() > 0.0 {
            let services = SERVICES.visible();
            let menu_w = pref_anchor.width().max(196.0);
            let menu_h = (services.len() as f32 * 32.0 + 12.0).min(240.0);
            let below_y = pref_anchor.bottom() + 4.0;
            let pos_y = if below_y + menu_h <= win_rect.bottom() - 8.0 {
                below_y
            } else {
                (pref_anchor.top() - menu_h - 4.0).max(win_rect.top() + 8.0)
            };
            let pos = Pos2::new((pref_anchor.right() - menu_w).max(win_rect.left() + 8.0), pos_y);
            let menu_area = egui::Area::new(Id::new("preferred_service_menu"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(with_alpha(p.card2, 1.0))
                        .corner_radius(CornerRadius::same(R_MD as u8))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(menu_w - 12.0);
                            for svc in &services {
                                let on = look.preferred_service == svc.id();
                                let (ir, irsp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 32.0),
                                    Sense::click(),
                                );
                                let irsp = irsp.on_hover_cursor(CursorIcon::PointingHand);
                                let ibg = if on {
                                    with_alpha(p.acc, 0.16)
                                } else if irsp.hovered() {
                                    with_alpha(p.txt, 0.08)
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if ibg.a() > 0 {
                                    ui.painter().rect_filled(ir, CornerRadius::same(R_SM as u8), ibg);
                                }
                                let mut lx = ir.left() + 10.0;
                                if atlas.has_logo(svc.id()) {
                                    atlas.paint_logo(
                                        ctx,
                                        ui.painter(),
                                        Pos2::new(lx + 8.0, ir.center().y),
                                        16.0,
                                        svc.id(),
                                        1.0,
                                    );
                                    lx += 24.0;
                                }
                                text_trunc(
                                    ui.painter(),
                                    Pos2::new(lx, ir.center().y),
                                    Align2::LEFT_CENTER,
                                    svc.name(),
                                    FontId::new(13.0, if on { font_semibold() } else { font_medium() }),
                                    if on { p.acc } else { p.txt },
                                    (ir.right() - 26.0 - lx).max(20.0),
                                );
                                if on {
                                    atlas.paint_icon(
                                        ctx,
                                        ui.painter(),
                                        Pos2::new(ir.right() - 12.0, ir.center().y),
                                        13.5,
                                        Ic::Check,
                                        p.acc,
                                    );
                                }
                                if irsp.clicked() {
                                    look.preferred_service = svc.id().to_string();
                                    look.save();
                                    self.preferred_menu_open = false;
                                }
                            }
                        });
                });
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ctx.pointer_interact_pos() {
                    if !menu_area.response.rect.contains(pos) && !pref_anchor.contains(pos) {
                        self.preferred_menu_open = false;
                        self.preferred_menu_just_closed = true;
                    }
                }
            }
        }

        if self.audio_dev_menu_open && audio_dev_anchor.width() > 0.0 {
            let cur_dev = PLAYER.audio_output_device();
            let devices = self.audio_devices_cache.clone();
            let show_backend = {
                let mut distinct = std::collections::HashSet::new();
                for d in &devices {
                    distinct.insert(d.backend.as_str());
                }
                distinct.len() > 1 || cfg!(target_os = "linux")
            };
            let menu_w = audio_dev_anchor
                .width()
                .max(300.0)
                .min((win_rect.width() - 24.0).max(240.0));
            let rows_count = devices.len() + 1;
            let menu_h = (rows_count as f32 * 32.0 + 12.0).min(272.0);
            let below_y = audio_dev_anchor.bottom() + 4.0;
            let pos_y = if below_y + menu_h <= win_rect.bottom() - 8.0 {
                below_y
            } else {
                (audio_dev_anchor.top() - menu_h - 4.0).max(win_rect.top() + 8.0)
            };
            let pos = Pos2::new(
                (audio_dev_anchor.right() - menu_w).max(win_rect.left() + 8.0),
                pos_y,
            );
            let menu_area = egui::Area::new(Id::new("audio_device_menu"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(with_alpha(p.card2, 1.0))
                        .corner_radius(CornerRadius::same(R_MD as u8))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(menu_w - 12.0);
                            ScrollArea::vertical()
                                .id_salt("audio_device_menu_scroll")
                                .max_height(260.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    // 1) По умолчанию (система)
                                    let def_on = cur_dev.is_none();
                                    let (ir, irsp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 32.0),
                                        Sense::click(),
                                    );
                                    let irsp = irsp.on_hover_cursor(CursorIcon::PointingHand);
                                    let ibg = if def_on {
                                        with_alpha(p.acc, 0.16)
                                    } else if irsp.hovered() {
                                        with_alpha(p.txt, 0.08)
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    if ibg.a() > 0 {
                                        ui.painter().rect_filled(
                                            ir,
                                            CornerRadius::same(R_SM as u8),
                                            ibg,
                                        );
                                    }
                                    text_trunc(
                                        ui.painter(),
                                        Pos2::new(ir.left() + 10.0, ir.center().y),
                                        Align2::LEFT_CENTER,
                                        "По умолчанию (система)",
                                        FontId::new(
                                            13.0,
                                            if def_on { font_semibold() } else { font_medium() },
                                        ),
                                        if def_on { p.acc } else { p.txt },
                                        (ir.width() - 36.0).max(20.0),
                                    );
                                    if def_on {
                                        atlas.paint_icon(
                                            ctx,
                                            ui.painter(),
                                            Pos2::new(ir.right() - 12.0, ir.center().y),
                                            13.5,
                                            Ic::Check,
                                            p.acc,
                                        );
                                    }
                                    if irsp.clicked() {
                                        PLAYER.set_audio_output_device(None);
                                        self.audio_dev_menu_open = false;
                                        toast_short("Вывод звука: системное устройство");
                                    }

                                    // 2) Все обнаруженные устройства
                                    for dev in &devices {
                                        let on = cur_dev.as_deref() == Some(dev.id.as_str());
                                        let (ir, irsp) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 32.0),
                                            Sense::click(),
                                        );
                                        let irsp = irsp
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .on_hover_text(format!("{} · {}", dev.name, dev.backend));
                                        let ibg = if on {
                                            with_alpha(p.acc, 0.16)
                                        } else if irsp.hovered() {
                                            with_alpha(p.txt, 0.08)
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if ibg.a() > 0 {
                                            ui.painter().rect_filled(
                                                ir,
                                                CornerRadius::same(R_SM as u8),
                                                ibg,
                                            );
                                        }
                                        let mut right_edge = ir.right() - 10.0;
                                        if on {
                                            atlas.paint_icon(
                                                ctx,
                                                ui.painter(),
                                                Pos2::new(ir.right() - 12.0, ir.center().y),
                                                13.5,
                                                Ic::Check,
                                                p.acc,
                                            );
                                            right_edge -= 18.0;
                                        }
                                        if show_backend && !dev.backend.is_empty() {
                                            let b_font = FontId::new(11.0, font_medium());
                                            let bw = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    dev.backend.clone(),
                                                    b_font.clone(),
                                                    p.muted,
                                                )
                                                .size()
                                                .x;
                                            let bx = (right_edge - bw).max(ir.left() + 80.0);
                                            ui.painter().text(
                                                Pos2::new(right_edge, ir.center().y),
                                                Align2::RIGHT_CENTER,
                                                &dev.backend,
                                                b_font,
                                                p.muted,
                                            );
                                            right_edge = bx - 8.0;
                                        }
                                        text_trunc(
                                            ui.painter(),
                                            Pos2::new(ir.left() + 10.0, ir.center().y),
                                            Align2::LEFT_CENTER,
                                            &dev.name,
                                            FontId::new(
                                                13.0,
                                                if on { font_semibold() } else { font_medium() },
                                            ),
                                            if on { p.acc } else { p.txt },
                                            (right_edge - (ir.left() + 10.0)).max(24.0),
                                        );
                                        if irsp.clicked() {
                                            PLAYER.set_audio_output_device(Some(dev.id.clone()));
                                            self.audio_dev_menu_open = false;
                                            toast_short(format!("Вывод звука: {}", dev.name));
                                        }
                                    }
                                });
                        });
                });
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ctx.pointer_interact_pos() {
                    if !menu_area.response.rect.contains(pos) && !audio_dev_anchor.contains(pos) {
                        self.audio_dev_menu_open = false;
                        self.audio_dev_menu_just_closed = true;
                    }
                }
            }
        }

        if close {
            nav.sheet = None;
            nav.login_for = None;
            self.preferred_menu_open = false;
            self.preferred_menu_just_closed = false;
            self.audio_dev_menu_open = false;
            self.audio_dev_menu_just_closed = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_full_settings(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        look: &mut Look,
        nav: &mut NavState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
        pref_anchor: &mut Rect,
        audio_dev_anchor: &mut Rect,
    ) {
        let services = SERVICES.visible();
        let total_dl = self.total_dl_cached;

        if !services.is_empty() {
            sheet_card(ui, p, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                settings_heading(ui, p, "Сервисы");
                ui.add_space(4.0);
                for (i, svc) in services.iter().enumerate() {
                    if i > 0 { settings_separator(ui, p); }
                    ui.push_id(svc.id(), |ui| {
                        self.draw_service_row(ui, svc, p, look, nav, images, atlas, false);
                    });
                }
                settings_separator(ui, p);
                ui.add_space(4.0);
                let sel_svc = services.iter().find(|s| s.id() == look.preferred_service);
                let selected = sel_svc.map(|s| s.name()).unwrap_or("Выберите сервис");
                let sel_id = sel_svc.map(|s| s.id());
                let (pref_row, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                let font_sel = FontId::new(13.0, font_medium());
                let sel_tw = ui
                    .painter()
                    .layout_no_wrap(selected.to_string(), font_sel.clone(), p.txt)
                    .size()
                    .x;
                let logo_w = if sel_id.map_or(false, |id| atlas.has_logo(id)) {
                    22.0
                } else {
                    0.0
                };
                let trig_w = (sel_tw + logo_w + 42.0)
                    .clamp(140.0, (pref_row.width() * 0.56).max(140.0));
                let trig_r = Rect::from_min_max(
                    Pos2::new(pref_row.right() - trig_w, pref_row.top() + 1.0),
                    Pos2::new(pref_row.right(), pref_row.bottom() - 1.0),
                );
                let lbl_max_w = (trig_r.left() - pref_row.left() - 12.0).max(40.0);
                text_trunc(
                    ui.painter(),
                    Pos2::new(pref_row.left(), pref_row.center().y),
                    Align2::LEFT_CENTER,
                    "Сервис по умолчанию",
                    FontId::new(13.5, font_medium()),
                    p.txt,
                    lbl_max_w,
                );
                let trig_resp = ui
                    .interact(trig_r, Id::new("preferred_service_trigger"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let trig_bg = if self.preferred_menu_open {
                    p.card2
                } else if trig_resp.hovered() {
                    with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 })
                } else {
                    with_alpha(p.txt, if p.dark { 0.075 } else { 0.055 })
                };
                ui.painter()
                    .rect_filled(trig_r, CornerRadius::same(R_BTN as u8), trig_bg);
                let mut tx = trig_r.left() + 10.0;
                if let Some(id) = sel_id {
                    if atlas.has_logo(id) {
                        atlas.paint_logo(
                            ui.ctx(),
                            ui.painter(),
                            Pos2::new(tx + 7.5, trig_r.center().y),
                            15.0,
                            id,
                            1.0,
                        );
                        tx += 22.0;
                    }
                }
                text_trunc(
                    ui.painter(),
                    Pos2::new(tx, trig_r.center().y),
                    Align2::LEFT_CENTER,
                    selected,
                    font_sel,
                    p.txt,
                    (trig_r.right() - 26.0 - tx).max(20.0),
                );
                atlas.paint_icon(
                    ui.ctx(),
                    ui.painter(),
                    Pos2::new(trig_r.right() - 13.0, trig_r.center().y),
                    13.0,
                    Ic::ChevronDown,
                    p.muted,
                );
                *pref_anchor = trig_r;
                if trig_resp.clicked() {
                    self.preferred_menu_open = !self.preferred_menu_open;
                }
            });
        }

        // 2) Тема и Акцент
        sheet_card(ui, p, |ui| {
            settings_heading(ui, p, "Оформление");
            ui.add_space(4.0);
            cap(ui, p, "Тема");
            ui.add_space(6.0);
            let theme_opts: Vec<(ThemeMode, &str)> =
                ThemeMode::ALL.iter().map(|&m| (m, m.label())).collect();
            if seg(ui, p, &theme_opts, &mut look.theme, false) {
                look.save();
            }

            ui.add_space(12.0);
            cap(ui, p, "Акцент");
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                for &acc in &Accent::ALL {
                    let on = look.accent == acc;
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(acc.label());
                    let c = if p.dark { acc.dark() } else { acc.light() };
                    if on {
                        ui.painter()
                            .circle_stroke(r.center(), 14.0, Stroke::new(1.8_f32, p.txt));
                    }
                    let rad = if on { 10.5 } else { 12.5 };
                    if acc == Accent::Auto {
                        // Ровный круговой радужный веер без выступающих лепестков
                        paint_rainbow_disc(ui.painter(), r.center(), rad);
                    } else {
                        ui.painter().circle_filled(r.center(), rad, c);
                    }
                    if resp.clicked() {
                        look.accent = acc;
                        look.save();
                    }
                }
                let lbl = look.accent.label();
                let lbl_font = FontId::new(12.5, FontFamily::Proportional);
                let lbl_w = ui
                    .painter()
                    .layout_no_wrap(lbl.to_string(), lbl_font.clone(), p.muted)
                    .size()
                    .x;
                let (lr, _) = ui.allocate_exact_size(Vec2::new(lbl_w + 4.0, 32.0), Sense::hover());
                ui.painter().text(
                    Pos2::new(lr.left() + 2.0, lr.center().y),
                    Align2::LEFT_CENTER,
                    lbl,
                    lbl_font,
                    p.muted,
                );
            });

            ui.add_space(8.0);
            if switch_row(ui, p, "Анимации", None, &mut look.motion) {
                look.save();
            }
            if switch_row(ui, p, "Мозг", None, &mut look.brain) {
                look.save();
            }
        });

        // 3) Полноэкранный режим
        sheet_card(ui, p, |ui| {
            settings_heading(ui, p, "Полноэкранный режим");
            ui.add_space(4.0);
            if switch_row(
                ui,
                p,
                "Автопереход в полноэкранный режим",
                None,
                &mut look.immersion,
            ) {
                look.save();
            }
            if switch_row(ui, p, "Выход по клику", None, &mut look.fullscreen_click_exit) {
                look.save();
            }
        });

        // 4) Звук и кроссфейд
        sheet_card(ui, p, |ui| {
            settings_heading(ui, p, "Звук");
            ui.add_space(6.0);
            let backend = PLAYER.audio_backend_info();
            ui.horizontal(|ui| {
                let dot_col = if backend.is_vlc { p.ok } else { p.warn };
                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 4.0, dot_col);
                ui.label(
                    egui::RichText::new("Аудиодвижок")
                        .font(FontId::new(14.0, font_medium()))
                        .color(p.txt),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !backend.is_vlc
                        && secondary_btn(ui, p, atlas, "Скачать VLC", Some(Ic::Link), false)
                            .clicked()
                    {
                        open_url("https://www.videolan.org/vlc/");
                    }
                    let pill_bg = with_alpha(dot_col, if p.dark { 0.16 } else { 0.12 });
                    let pill = egui::Frame::NONE
                        .fill(pill_bg)
                        .corner_radius(CornerRadius::same(R_SM as u8))
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(&backend.name)
                                    .font(FontId::new(12.5, font_semibold()))
                                    .color(dot_col),
                            );
                        });
                    if let Some(ref lib_path) = backend.vlc_path {
                        pill.response.on_hover_text(lib_path);
                    }
                });
            });
            ui.add_space(2.0);
            let detail_text = match backend.vlc_error.as_deref() {
                Some(err) => format!("{} · {}", backend.detail, err),
                None => backend.detail,
            };
            ui.label(
                egui::RichText::new(detail_text)
                    .font(FontId::new(12.0, FontFamily::Proportional))
                    .color(p.muted),
            );
            ui.add_space(6.0);
            // Выбор устройства вывода (работает на всех ОС, включая стратумы Bedrock Linux / ALSA / PipeWire / PulseAudio)
            {
                let cur_dev = PLAYER.audio_output_device();
                let selected_label: String = match cur_dev.as_deref() {
                    None => "По умолчанию".to_string(),
                    Some(id) => self
                        .audio_devices_cache
                        .iter()
                        .find(|d| d.id == id)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| {
                            id.strip_prefix("cpal:")
                                .or_else(|| id.split_once(':').and_then(|(_, r)| r.split_once(':')).map(|(_, d)| d))
                                .filter(|s| !s.is_empty())
                                .unwrap_or(id)
                                .to_string()
                        }),
                };
                let (dev_row, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                let ref_sz = 32.0;
                let ref_r = Rect::from_min_max(
                    Pos2::new(dev_row.right() - ref_sz, dev_row.top() + 1.0),
                    Pos2::new(dev_row.right(), dev_row.bottom() - 1.0),
                );
                let font_sel = FontId::new(13.0, font_medium());
                let sel_tw = ui
                    .painter()
                    .layout_no_wrap(selected_label.clone(), font_sel.clone(), p.txt)
                    .size()
                    .x;
                let trig_w = (sel_tw + 40.0)
                    .clamp(140.0, ((dev_row.width() - ref_sz - 8.0) * 0.62).max(140.0));
                let trig_r = Rect::from_min_max(
                    Pos2::new(ref_r.left() - 6.0 - trig_w, dev_row.top() + 1.0),
                    Pos2::new(ref_r.left() - 6.0, dev_row.bottom() - 1.0),
                );
                let lbl_max_w = (trig_r.left() - dev_row.left() - 10.0).max(40.0);
                text_trunc(
                    ui.painter(),
                    Pos2::new(dev_row.left(), dev_row.center().y),
                    Align2::LEFT_CENTER,
                    "Устройство вывода",
                    FontId::new(13.5, font_medium()),
                    p.txt,
                    lbl_max_w,
                );
                let trig_resp = ui
                    .interact(trig_r, Id::new("audio_device_trigger"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(&selected_label);
                let trig_bg = if self.audio_dev_menu_open {
                    p.card2
                } else if trig_resp.hovered() {
                    with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 })
                } else {
                    with_alpha(p.txt, if p.dark { 0.075 } else { 0.055 })
                };
                ui.painter()
                    .rect_filled(trig_r, CornerRadius::same(R_BTN as u8), trig_bg);
                text_trunc(
                    ui.painter(),
                    Pos2::new(trig_r.left() + 10.0, trig_r.center().y),
                    Align2::LEFT_CENTER,
                    &selected_label,
                    font_sel,
                    p.txt,
                    (trig_r.width() - 32.0).max(20.0),
                );
                atlas.paint_icon(
                    ui.ctx(),
                    ui.painter(),
                    Pos2::new(trig_r.right() - 13.0, trig_r.center().y),
                    13.0,
                    Ic::ChevronDown,
                    p.muted,
                );
                *audio_dev_anchor = trig_r;
                if trig_resp.clicked() {
                    if !self.audio_dev_menu_open {
                        self.refresh_audio_devices(true);
                    }
                    self.audio_dev_menu_open = !self.audio_dev_menu_open;
                    self.preferred_menu_open = false;
                }

                let ref_resp = ui
                    .interact(ref_r, Id::new("audio_device_refresh"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Обновить список устройств");
                let ref_bg = if ref_resp.hovered() {
                    with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 })
                } else {
                    with_alpha(p.txt, if p.dark { 0.075 } else { 0.055 })
                };
                ui.painter()
                    .rect_filled(ref_r, CornerRadius::same(R_BTN as u8), ref_bg);
                atlas.paint_icon(
                    ui.ctx(),
                    ui.painter(),
                    ref_r.center(),
                    14.0,
                    Ic::Refresh,
                    p.muted,
                );
                if ref_resp.clicked() {
                    self.refresh_audio_devices(true);
                    toast_short(format!(
                        "Найдено устройств вывода: {}",
                        self.audio_devices_cache.len()
                    ));
                }
            }
            ui.add_space(6.0);
            settings_separator(ui, p);
            ui.add_space(4.0);
            let mut norm = PLAYER.normalize();
            if switch_row(ui, p, "Выравнивать громкость", None, &mut norm) {
                PLAYER.set_normalize(norm);
            }
            let mut offline = NetStatus::manual_offline();
            if switch_row(ui, p, "Офлайн-режим", None, &mut offline) {
                NetStatus::set_manual_offline(offline);
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Сдвиг анимаций")
                        .font(FontId::new(14.0, font_medium()))
                        .color(p.txt),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_btn(ui, p, atlas, "+20", None, false).clicked() {
                        look.sync_shift_ms = (look.sync_shift_ms + 20).clamp(-400, 400);
                        look.save();
                    }
                    ui.add_sized(
                        Vec2::new(66.0, 28.0),
                        egui::Label::new(
                            egui::RichText::new(format!("{} мс", look.sync_shift_ms))
                                .font(FontId::new(13.0, font_semibold()))
                                .color(p.txt),
                        ),
                    );
                    if secondary_btn(ui, p, atlas, "−20", None, false).clicked() {
                        look.sync_shift_ms = (look.sync_shift_ms - 20).clamp(-400, 400);
                        look.save();
                    }
                });
            });

            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Качество потока")
                    .font(FontId::new(13.5, font_medium()))
                    .color(p.txt),
            );
            ui.add_space(4.0);
            let mut qual = PLAYER.quality();
            let q_opts = [
                (Quality::Best, Quality::Best.label()),
                (Quality::Normal, Quality::Normal.label()),
                (Quality::Economy, Quality::Economy.label()),
            ];
            if seg(ui, p, &q_opts, &mut qual, false) {
                PLAYER.set_quality(qual);
            }

            ui.add_space(10.0);
            cap(ui, p, "Плавная смена");
            ui.add_space(4.0);
            let mut xf_on = PLAYER.xf_on();
            if switch_row(ui, p, "Кроссфейд между треками", None, &mut xf_on) {
                PLAYER.set_xf_on(xf_on);
            }
            if xf_on {
                ui.indent("xf_sub_settings", |ui| {
                    let xf_out = PLAYER.xf_out_sec();
                    let xf_in = PLAYER.xf_in_sec();
                    let step =
                        |cur: f32, d: i32| (((cur * 2.0).round() as i32 + d).clamp(1, 30)) as f32 / 2.0;

                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Начинать за")
                                .font(FontId::new(13.5, font_medium()))
                                .color(p.txt),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if secondary_btn(ui, p, atlas, "+0,5", None, false).clicked() {
                                PLAYER.set_xf_out_sec(step(xf_out, 1));
                            }
                            ui.add_sized(
                                Vec2::new(56.0, 28.0),
                                egui::Label::new(
                                    egui::RichText::new(
                                        format!("{:.1} с", xf_out).replace('.', ","),
                                    )
                                    .font(FontId::new(13.0, font_semibold()))
                                    .color(p.txt),
                                ),
                            );
                            if secondary_btn(ui, p, atlas, "−0,5", None, false).clicked() {
                                PLAYER.set_xf_out_sec(step(xf_out, -1));
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Нарастание следующего за")
                                .font(FontId::new(13.5, font_medium()))
                                .color(p.txt),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if secondary_btn(ui, p, atlas, "+0,5", None, false).clicked() {
                                PLAYER.set_xf_in_sec(step(xf_in, 1));
                            }
                            ui.add_sized(
                                Vec2::new(56.0, 28.0),
                                egui::Label::new(
                                    egui::RichText::new(
                                        format!("{:.1} с", xf_in).replace('.', ","),
                                    )
                                    .font(FontId::new(13.0, font_semibold()))
                                    .color(p.txt),
                                ),
                            );
                            if secondary_btn(ui, p, atlas, "−0,5", None, false).clicked() {
                                PLAYER.set_xf_in_sec(step(xf_in, -1));
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let mut no_same = PLAYER.xf_no_same_album();
                    if switch_row(
                        ui,
                        p,
                        "Не смешивать треки одного альбома",
                        None,
                        &mut no_same,
                    ) {
                        PLAYER.set_xf_no_same_album(no_same);
                    }
                });
            }
        });

        // 5) Загрузки (количество загруженных треков + выбор папки)
        sheet_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                settings_heading(ui, p, "Загрузки");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("Загружено: {}", tracks_count(total_dl)))
                            .font(FontId::new(12.5, font_medium()))
                            .color(p.muted),
                    );
                });
            });
            ui.add_space(6.0);
            let folder_field_id = ui.make_persistent_id("downloads_folder_field");
            if !ui.memory(|m| m.has_focus(folder_field_id)) {
                self.dl_folder_text = Downloads::folder().to_string_lossy().to_string();
            }
            ui.horizontal(|ui| {
                let choose_w = ui
                    .painter()
                    .layout_no_wrap(
                        "Выбрать…".to_string(),
                        FontId::new(13.5, font_semibold()),
                        p.txt,
                    )
                    .size()
                    .x
                    + 28.0;
                let edit_w = (ui.available_width() - choose_w - 34.0 - 20.0 - 16.0).max(120.0);
                let fill = with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 });
                egui::Frame::NONE
                    .fill(fill)
                    .corner_radius(CornerRadius::same(R_MD as u8))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(edit_w);
                        let resp = ui.add_sized(
                            Vec2::new(edit_w, 24.0),
                            TextEdit::singleline(&mut self.dl_folder_text)
                                .id(folder_field_id)
                                .frame(false)
                                .font(FontId::new(13.0, FontFamily::Proportional)),
                        );
                        if (resp.lost_focus() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))))
                            && !self.dl_folder_text.trim().is_empty() {
                            Downloads::set_folder(PathBuf::from(self.dl_folder_text.trim()));
                        }
                    });
                if secondary_btn(ui, p, atlas, "Выбрать…", None, false).clicked() {
                    if let Some(dir) = pick_folder(&Downloads::folder()) {
                        self.dl_folder_text = dir.to_string_lossy().to_string();
                        Downloads::set_folder(dir);
                    }
                }
                if icon_btn(
                    ui,
                    p,
                    atlas,
                    Ic::Folder,
                    34.0,
                    16.0,
                    false,
                    None,
                    false,
                    Some("Открыть папку"),
                )
                .clicked()
                {
                    let f = Downloads::folder();
                    let _ = std::fs::create_dir_all(&f);
                    open_dir(&f);
                }
            });
        });

        // 6) Кэш
        sheet_card(ui, p, |ui| {
            settings_heading(ui, p, "Кэш");
            ui.add_space(6.0);
            let used_txt = match *self.cache_used_bytes.lock() {
                Some(b) => format!("Списки и обложки: {} МБ", b / 1_000_000),
                None => "Списки и обложки: …".to_string(),
            };
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(used_txt)
                        .font(FontId::new(13.0, FontFamily::Proportional))
                        .color(p.muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_btn(ui, p, atlas, "Очистить кэш", Some(Ic::X), false).clicked() {
                        let slot = self.cache_used_bytes.clone();
                        RUNTIME.spawn_blocking(move || {
                            PageCache::clear();
                            *slot.lock() = Some(0);
                        });
                        toast_short("Кэш очищен");
                    }
                });
            });
            ui.add_space(8.0);
            let mut limit = PageCache::limit_mb();
            let opts = [
                (256i64, "256 МБ"),
                (500, "500 МБ"),
                (1024, "1 ГБ"),
                (2048, "2 ГБ"),
            ];
            if seg(ui, p, &opts, &mut limit, false) {
                PageCache::set_limit_mb(limit);
                let slot = self.cache_used_bytes.clone();
                let ctx_c = ui.ctx().clone();
                RUNTIME.spawn_blocking(move || {
                    PageCache::trim();
                    *slot.lock() = Some(PageCache::used_bytes());
                    ctx_c.request_repaint();
                });
            }
        });

        // 7) Обновления
        sheet_card(ui, p, |ui| {
            settings_heading(ui, p, "Обновления");
            ui.add_space(6.0);
            let st = UPDATER.state();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Melos {APP_VERSION} · {}",
                        PLAYER.audio_backend_info().name
                    ))
                    .font(FontId::new(13.0, FontFamily::Proportional))
                    .color(p.muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_btn(ui, p, atlas, "Релизы", Some(Ic::Link), false).clicked() {
                        open_url(RELEASES_PAGE);
                    }
                    match st {
                        UpdateState::Checking => {
                            ui.label(egui::RichText::new("Проверяю…").color(p.muted).size(13.0));
                        }
                        UpdateState::Downloading { progress, .. } => {
                            let pct = (progress * 100.0).round() as u32;
                            ui.label(
                                egui::RichText::new(format!("Скачиваю… {pct}%"))
                                    .font(FontId::new(13.0, font_semibold()))
                                    .color(p.acc),
                            );
                        }
                        UpdateState::Installing { .. } => {
                            ui.label(
                                egui::RichText::new("Устанавливаю…")
                                    .font(FontId::new(13.0, font_semibold()))
                                    .color(p.acc),
                            );
                        }
                        UpdateState::Available { version, asset_url, .. } => {
                            let ic = if asset_url.is_some() {
                                Ic::Download
                            } else {
                                Ic::Link
                            };
                            if primary_btn(
                                ui,
                                p,
                                atlas,
                                &format!("Обновить до {version}"),
                                Some(ic),
                            )
                            .clicked()
                            {
                                UPDATER.apply_update();
                            }
                        }
                        UpdateState::Idle => {
                            if secondary_btn(
                                ui,
                                p,
                                atlas,
                                "Проверить",
                                Some(Ic::Refresh),
                                false,
                            )
                            .clicked()
                            {
                                UPDATER.start_check_manual();
                            }
                        }
                    }
                });
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_service_row(
        &mut self,
        ui: &mut Ui,
        svc: &Arc<dyn MusicService>,
        p: &Palette,
        look: &mut Look,
        nav: &mut NavState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
        always_expand_login: bool,
    ) {
        let sid = svc.id().to_string();
        let logged = svc.is_logged();
        let desc = svc.login_descriptor();
        let can_login = desc.is_some();
        let pinned = look.pinned_services.iter().any(|x| x == &sid);
        let busy = self.busy_logins.get(&sid).copied().unwrap_or(false);
        let (liked_count, dl_count) = self.svc_counts.get(&sid).copied().unwrap_or((0, 0));

        let who_clean = if logged {
            let raw = svc.login_info();
            let s = raw
                .strip_prefix("Вход выполнен:")
                .unwrap_or(&raw)
                .trim()
                .to_string();
            if !s.is_empty() && !s.eq_ignore_ascii_case(svc.name()) {
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        let mut sub_parts: Vec<String> = Vec::new();
        if let Some(w) = who_clean {
            sub_parts.push(w);
        }
        if liked_count > 0 {
            sub_parts.push(tracks_count(liked_count));
        }
        if dl_count > 0 {
            sub_parts.push(format!("скачано {}", tracks_count(dl_count)));
        }
        let sub_text = sub_parts.join(" · ");

        let row_h = 48.0;
        let (row_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
        let layout = service_row_layout(row_r, can_login && (logged || !always_expand_login));
        let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(layout.actions)
            .layout(egui::Layout::right_to_left(egui::Align::Center)));
        right_ui.spacing_mut().item_spacing.x = 6.0;
        if logged && can_login {
            if service_action_btn(&mut right_ui, p, atlas, "Выйти", None, false, true).clicked() {
                svc.logout();
                SERVICES.bump();
            }
        } else if can_login && !always_expand_login {
            let lbl = if busy { "Вход…" } else { "Войти" };
            let response = right_ui.add_enabled_ui(!busy, |ui| {
                service_action_btn(ui, p, atlas, lbl, None, false, false)
            }).inner;
            if response.clicked() {
                self.expanded_login = if self.expanded_login.as_deref() == Some(&sid) {
                    None
                } else { Some(sid.clone()) };
            }
        }
        let pin_tip = if pinned { "Убрать с главной" } else { "Показывать на главной" };
        if icon_btn(&mut right_ui, p, atlas, Ic::Pin, 32.0, 15.0, pinned,
            Some(if pinned { p.acc } else { p.muted }), true, Some(pin_tip)).clicked() {
            look.toggle_pinned_service(&sid);
            if pinned && nav.section == sid {
                nav.select_section(MELOS_SECTION.to_string());
            }
        }
        let mut text_x = layout.text.left();
        if atlas.has_logo(&sid) {
            atlas.paint_logo(ui.ctx(), ui.painter(), Pos2::new(text_x + 13.0, row_r.center().y), 26.0, &sid, 1.0);
            text_x += 38.0;
        }
        let max_text_w = (layout.text.right() - text_x).max(0.0);
        text_trunc(ui.painter(), Pos2::new(text_x, row_r.center().y - if sub_text.is_empty() { 0.0 } else { 8.5 }),
            Align2::LEFT_CENTER, svc.name(), FontId::new(13.5, font_medium()), p.txt, max_text_w);
        if !sub_text.is_empty() {
            text_trunc(ui.painter(), Pos2::new(text_x, row_r.center().y + 10.0), Align2::LEFT_CENTER,
                &sub_text, FontId::new(11.5, FontFamily::Proportional), p.muted, max_text_w);
        }

        // Раскрывающаяся форма входа (OAuth в браузере + токен/логин + 2FA/капча)
        let show_login =
            !logged && (always_expand_login || self.expanded_login.as_deref() == Some(sid.as_str()));
        if show_login {
            if let Some(d) = desc {
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(with_alpha(p.txt, if p.dark { 0.04 } else { 0.035 }))
                    .corner_radius(CornerRadius::same(R_MD as u8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if !d.help_text.is_empty() {
                            ui.label(
                                egui::RichText::new(d.help_text)
                                    .font(FontId::new(12.5, FontFamily::Proportional))
                                    .color(p.muted),
                            );
                            ui.add_space(6.0);
                        }
                        if let Some(w_lbl) = d.web_label {
                            let response = ui.add_enabled_ui(!busy, |ui| {
                                primary_btn(ui, p, atlas, if busy { "Жду входа в Chromium…" } else { w_lbl }, Some(Ic::Link))
                            }).inner;
                            if response.clicked() {
                                self.busy_logins.insert(sid.clone(), true);
                                let svc_c = svc.clone();
                                let inc = self.login_incoming.clone();
                                let sid_c = sid.clone();
                                let ctx_c = ui.ctx().clone();
                                RUNTIME.spawn(async move {
                                    let r = svc_c.start_web_login().await.map_err(|e| e.to_string());
                                    inc.lock().push(LoginAsyncResult::WebDone {
                                        service_id: sid_c,
                                        res: r,
                                    });
                                    ctx_c.request_repaint();
                                });
                            }
                            if !d.variants.is_empty() {
                                ui.add_space(8.0);
                            }
                        }
                        if !d.variants.is_empty() {
                            let manual = d.web_label.is_none() || self.cred_step.contains_key(&sid);
                            egui::CollapsingHeader::new("Ввести данные вручную")
                                .id_salt(("manual_login", &sid)).default_open(manual).show(ui, |ui| {
                            let var_idx = self.cred_variant.entry(sid.clone()).or_insert(0);
                            let mut switched = false;
                            if d.variants.len() > 1 {
                                let opts: Vec<(usize, &str)> = d
                                    .variants
                                    .iter()
                                    .enumerate()
                                    .map(|(i, v)| (i, v.label))
                                    .collect();
                                if seg(ui, p, &opts, var_idx, true) {
                                    switched = true;
                                }
                                ui.add_space(6.0);
                            }
                            let vi = (*var_idx).min(d.variants.len() - 1);
                            if switched {
                                // Сброс незавершённой 2FA/капчи при смене вкладки (Пароль ↔ Токен)
                                self.cred_step.remove(&sid);
                                self.cred_step_val.remove(&sid);
                            }
                            let variant = &d.variants[vi];
                            let cur_step = self.cred_step.get(&sid).cloned();

                            let fill = with_alpha(p.txt, if p.dark { 0.08 } else { 0.06 });
                            let mut submit_enter = false;
                            match cur_step {
                                None => {
                                    for field in &variant.fields {
                                        let entry = self
                                            .cred_fields
                                            .entry((sid.clone(), field.id.to_string()))
                                            .or_default();
                                        let fr = egui::Frame::NONE
                                            .fill(fill)
                                            .corner_radius(CornerRadius::same(R_SM as u8))
                                            .inner_margin(egui::Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    Vec2::new(ui.available_width(), 22.0),
                                                    TextEdit::singleline(entry)
                                                        .frame(false)
                                                        .password(field.secure)
                                                        .hint_text(field.label),
                                                )
                                            });
                                        if (fr.inner.lost_focus() || fr.inner.has_focus())
                                            && ui.input(|i| i.key_pressed(Key::Enter))
                                        {
                                            submit_enter = true;
                                        }
                                        ui.add_space(6.0);
                                    }
                                }
                                Some(LoginStep::Captcha { ref image_url, .. }) => {
                                    // Показываем капчу с исходным соотношением сторон (без квадратной обрезки!)
                                    if let Some(tex) = images.get_raw(ui.ctx(), image_url) {
                                        let sz = tex.size_vec2();
                                        let aspect = if sz.y > 0.0 {
                                            (sz.x / sz.y).clamp(1.0, 5.0)
                                        } else {
                                            2.5
                                        };
                                        let h = 60.0_f32;
                                        let w = (h * aspect).clamp(110.0, 240.0);
                                        let (cr, _) =
                                            ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                                        let shape = RectShape::filled(
                                            cr,
                                            CornerRadius::same(R_SM as u8),
                                            Color32::WHITE,
                                        )
                                        .with_texture(
                                            tex.id(),
                                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                        );
                                        ui.painter().add(shape);
                                    } else {
                                        let (cr, _) = ui.allocate_exact_size(
                                            Vec2::new(160.0, 60.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().rect_filled(
                                            cr,
                                            CornerRadius::same(R_SM as u8),
                                            p.chip,
                                        );
                                        atlas.paint_icon(
                                            ui.ctx(),
                                            ui.painter(),
                                            cr.center(),
                                            20.0,
                                            Ic::Shield,
                                            p.muted,
                                        );
                                    }
                                    ui.add_space(6.0);
                                    let val = self.cred_step_val.entry(sid.clone()).or_default();
                                    let fr = egui::Frame::NONE
                                        .fill(fill)
                                        .corner_radius(CornerRadius::same(R_SM as u8))
                                        .inner_margin(egui::Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            ui.add_sized(
                                                Vec2::new(ui.available_width(), 22.0),
                                                TextEdit::singleline(val)
                                                    .frame(false)
                                                    .hint_text("Текст с картинки"),
                                            )
                                        });
                                    if (fr.inner.lost_focus() || fr.inner.has_focus())
                                        && ui.input(|i| i.key_pressed(Key::Enter))
                                    {
                                        submit_enter = true;
                                    }
                                    ui.add_space(6.0);
                                }
                                Some(LoginStep::TwoFa { ref label, .. }) => {
                                    let val = self.cred_step_val.entry(sid.clone()).or_default();
                                    let fr = egui::Frame::NONE
                                        .fill(fill)
                                        .corner_radius(CornerRadius::same(R_SM as u8))
                                        .inner_margin(egui::Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            ui.add_sized(
                                                Vec2::new(ui.available_width(), 22.0),
                                                TextEdit::singleline(val)
                                                    .frame(false)
                                                    .hint_text(label.as_str()),
                                            )
                                        });
                                    if (fr.inner.lost_focus() || fr.inner.has_focus())
                                        && ui.input(|i| i.key_pressed(Key::Enter))
                                    {
                                        submit_enter = true;
                                    }
                                    ui.add_space(6.0);
                                }
                                Some(LoginStep::Success) => {}
                            }

                            let btn_lbl = if busy { "Вхожу…" } else { "Продолжить" };
                            if (primary_btn(ui, p, atlas, btn_lbl, None).clicked() || submit_enter)
                                && !busy
                            {
                                let mut args = HashMap::new();
                                match self.cred_step.get(&sid) {
                                    None => {
                                        for field in &variant.fields {
                                            if let Some(v) = self
                                                .cred_fields
                                                .get(&(sid.clone(), field.id.to_string()))
                                            {
                                                args.insert(
                                                    field.id.to_string(),
                                                    v.trim().to_string(),
                                                );
                                            }
                                        }
                                    }
                                    Some(LoginStep::TwoFa { state, .. }) => {
                                        args = state.clone();
                                        let v = self
                                            .cred_step_val
                                            .get(&sid)
                                            .cloned()
                                            .unwrap_or_default();
                                        // Ключ "code" совпадает с vk.rs
                                        args.insert("code".into(), v.trim().to_string());
                                    }
                                    Some(LoginStep::Captcha { state, .. }) => {
                                        args = state.clone();
                                        let v = self
                                            .cred_step_val
                                            .get(&sid)
                                            .cloned()
                                            .unwrap_or_default();
                                        // Ключ "captcha_key" совпадает с vk.rs
                                        args.insert("captcha_key".into(), v.trim().to_string());
                                    }
                                    Some(LoginStep::Success) => {}
                                }
                                self.busy_logins.insert(sid.clone(), true);
                                let svc_c = svc.clone();
                                let var_id = variant.id.to_string();
                                let inc = self.login_incoming.clone();
                                let sid_c = sid.clone();
                                let ctx_c = ui.ctx().clone();
                                RUNTIME.spawn(async move {
                                    let r = svc_c
                                        .credentials_login(&var_id, args)
                                        .await
                                        .map_err(|e| e.to_string());
                                    inc.lock().push(LoginAsyncResult::CredDone {
                                        service_id: sid_c,
                                        res: r,
                                    });
                                    ctx_c.request_repaint();
                                });
                            }
                            });
                        }
                    });
            }
        }
        ui.add_space(4.0);
    }

    /// Плавающая панель 10-полосного эквалайзера над PlayerBar с живыми индикаторами FFT и импортом Murglar.
    pub fn draw_eq_sheet(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        nav: &mut NavState,
        pulse: &PulseState,
        atlas: &mut IconAtlas,
    ) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            if self.eq_menu_open {
                self.eq_menu_open = false;
            } else {
                nav.sheet = None;
            }
            return;
        }

        let on = PLAYER.eq_on();
        let preset = PLAYER.eq_preset();
        let amps = PLAYER.eq_amps();
        let preamp = PLAYER.eq_preamp();
        let over = eq_over_db(&amps, preamp);

        let panel_w = (win_rect.width() - 24.0).min(740.0).max(320.0);
        let narrow = panel_w < 680.0;
        let sliders_h = if narrow { 356.0 } else { 250.0 };
        let warn_h = if on && over >= 1.0 { 24.0 } else { 0.0 };
        let panel_h = 84.0 + warn_h + sliders_h;
        let panel_rect = Rect::from_min_size(
            Pos2::new(
                win_rect.center().x - panel_w * 0.5,
                (win_rect.bottom() - 112.0 - panel_h).max(win_rect.top() + 14.0),
            ),
            Vec2::new(panel_w, panel_h),
        );

        let mut close = false;
        let mut menu_anchor = Rect::NOTHING;
        let was_menu_open = self.eq_menu_open;

        egui::Area::new(Id::new("eq_sheet_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(win_rect.min)
            .show(ctx, |ui| {
                let (_, bg_resp) = ui.allocate_exact_size(win_rect.size(), Sense::click());
                if bg_resp.clicked() && !was_menu_open && !self.eq_menu_just_closed {
                    if let Some(pos) = ctx.pointer_interact_pos() {
                        if !panel_rect.contains(pos) {
                            close = true;
                        }
                    }
                }
                if !ctx.input(|i| i.pointer.primary_down()) {
                    self.eq_menu_just_closed = false;
                }

                let panel_bg = lerp_c(p.bg, with_alpha(p.card2, 1.0), 0.94);
                ui.painter()
                    .rect_filled(panel_rect, CornerRadius::same(R_LG as u8), panel_bg);
                let _ = ui.interact(panel_rect, Id::new("eq_panel_block"), Sense::click());

                let inner = panel_rect.shrink(14.0);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));

                // Верхняя строка: выбор пресета + тумблер + закрыть
                child.horizontal(|ui| {
                    let drop_w = (ui.available_width() - 102.0).max(120.0);
                    let (dr, dresp) =
                        ui.allocate_exact_size(Vec2::new(drop_w, 42.0), Sense::click());
                    let dresp = dresp.on_hover_cursor(CursorIcon::PointingHand);
                    menu_anchor = dr;
                    let dbg = if self.eq_menu_open {
                        lerp_c(p.card, p.acc, 0.12)
                    } else if dresp.hovered() {
                        lerp_c(p.card, p.txt, 0.05)
                    } else {
                        p.card
                    };
                    ui.painter()
                        .rect_filled(dr, CornerRadius::same(R_MD as u8), dbg);
                    text_trunc(
                        ui.painter(),
                        Pos2::new(dr.left() + 14.0, dr.center().y),
                        Align2::LEFT_CENTER,
                        preset_label(&preset),
                        FontId::new(15.0, font_semibold()),
                        p.txt,
                        (drop_w - 44.0).max(40.0),
                    );
                    // Стрелка-шеврон переворачивается при открытом меню
                    let ch_c = Pos2::new(dr.right() - 18.0, dr.center().y);
                    let ch_col = if self.eq_menu_open { p.acc } else { p.muted };
                    if self.eq_menu_open {
                        ui.painter().line_segment(
                            [Pos2::new(ch_c.x - 4.5, ch_c.y + 2.0), Pos2::new(ch_c.x, ch_c.y - 2.5)],
                            Stroke::new(1.8_f32, ch_col),
                        );
                        ui.painter().line_segment(
                            [Pos2::new(ch_c.x, ch_c.y - 2.5), Pos2::new(ch_c.x + 4.5, ch_c.y + 2.0)],
                            Stroke::new(1.8_f32, ch_col),
                        );
                    } else {
                        atlas.paint_icon(ctx, ui.painter(), ch_c, 16.0, Ic::ChevronDown, ch_col);
                    }
                    if dresp.clicked() {
                        self.eq_menu_open = !self.eq_menu_open;
                    }

                    ui.add_space(10.0);
                    // Компактный тумблер ВКЛ/ВЫКЛ
                    let (sw, sw_resp) =
                        ui.allocate_exact_size(Vec2::new(42.0, 24.0), Sense::click());
                    let sw_resp = sw_resp.on_hover_cursor(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        sw,
                        CornerRadius::same(12),
                        if on { p.acc } else { with_alpha(p.txt, 0.16) },
                    );
                    let kx = if on { sw.right() - 12.0 } else { sw.left() + 12.0 };
                    ui.painter().circle_filled(
                        Pos2::new(kx, sw.center().y),
                        8.5,
                        if on { p.acc_ink } else { Color32::WHITE },
                    );
                    if sw_resp.clicked() {
                        PLAYER.set_eq_on(!on);
                    }

                    ui.add_space(6.0);
                    if icon_btn(
                        ui,
                        p,
                        atlas,
                        Ic::X,
                        34.0,
                        17.0,
                        false,
                        None,
                        true,
                        Some("Закрыть"),
                    )
                    .clicked()
                    {
                        close = true;
                    }
                });

                if on && over >= 1.0 {
                    child.add_space(6.0);
                    child.label(
                        egui::RichText::new(format!(
                            "Перегруз до +{} дБ на громких местах — убавь «Усил.» на {}",
                            over.round() as i32,
                            over.round() as i32
                        ))
                        .font(FontId::new(12.5, font_medium()))
                        .color(p.warn),
                    );
                }

                child.add_space(12.0);
                let alpha = if on { 1.0 } else { 0.48 };
                if narrow {
                    let row_h = 168.0;
                    self.draw_eq_row(&mut child, 0..6, row_h, preamp, &amps, alpha, p, pulse);
                    child.add_space(12.0);
                    self.draw_eq_row(&mut child, 6..11, row_h, preamp, &amps, alpha, p, pulse);
                } else {
                    self.draw_eq_row(&mut child, 0..11, 246.0, preamp, &amps, alpha, p, pulse);
                }
            });

        // Выпадающее меню пресетов (с галочкой на активном и пунктом «Как в Murglar» при наличии)
        if self.eq_menu_open {
            let menu_w = 290.0_f32;
            let menu_h = 360.0_f32.min(win_rect.height() - 80.0);
            let pos = Pos2::new(
                menu_anchor.left(),
                (menu_anchor.top() - menu_h - 8.0).max(win_rect.top() + 12.0),
            );
            let has_murglar = PLAYER.has_murglar_eq();
            let menu_area = egui::Area::new(Id::new("eq_preset_menu"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(with_alpha(p.card2, 1.0))
                        .corner_radius(CornerRadius::same(R_MD as u8))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(menu_w);
                            ScrollArea::vertical()
                                .id_salt("eq_presets_scroll")
                                .max_height(menu_h - 12.0)
                                .show(ui, |ui| {
                                    let mut pick = |id: &str, lbl: &str, murglar: bool| {
                                        let active = !murglar && preset == id;
                                        let (r, resp) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 32.0),
                                            Sense::click(),
                                        );
                                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                        let bg = if active {
                                            with_alpha(p.acc, 0.18)
                                        } else if resp.hovered() {
                                            with_alpha(p.txt, 0.08)
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if bg.a() > 0 {
                                            ui.painter().rect_filled(
                                                r,
                                                CornerRadius::same(R_SM as u8),
                                                bg,
                                            );
                                        }
                                        ui.painter().text(
                                            Pos2::new(r.left() + 10.0, r.center().y),
                                            Align2::LEFT_CENTER,
                                            lbl,
                                            FontId::new(
                                                13.5,
                                                if active { font_semibold() } else { font_medium() },
                                            ),
                                            if active { p.acc } else { p.txt },
                                        );
                                        if active {
                                            atlas.paint_icon(
                                                ctx,
                                                ui.painter(),
                                                Pos2::new(r.right() - 14.0, r.center().y),
                                                13.5,
                                                Ic::Check,
                                                p.acc,
                                            );
                                        }
                                        if resp.clicked() {
                                            if murglar {
                                                PLAYER.import_murglar_eq();
                                            } else {
                                                PLAYER.load_eq_preset(id);
                                            }
                                            self.eq_menu_open = false;
                                        }
                                    };
                                    pick("custom", "Свой", false);
                                    if has_murglar {
                                        pick("__murglar", "Как в Murglar", true);
                                    }
                                    for &(id, ru, _, _) in VLC_PRESETS {
                                        pick(id, ru, false);
                                    }
                                });
                        });
                });
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ctx.pointer_interact_pos() {
                    if !menu_area.response.rect.contains(pos) && !menu_anchor.contains(pos) {
                        self.eq_menu_open = false;
                        self.eq_menu_just_closed = true;
                    }
                }
            }
        }

        if close {
            nav.sheet = None;
            self.eq_menu_open = false;
            self.eq_menu_just_closed = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_eq_row(
        &mut self,
        ui: &mut Ui,
        range: std::ops::Range<usize>,
        height: f32,
        preamp: f32,
        amps: &[f32; 10],
        alpha: f32,
        p: &Palette,
        pulse: &PulseState,
    ) {
        let count = range.len() as f32;
        let col_w = (ui.available_width() / count).floor().max(46.0);
        let top_col = lerp_c(p.acc, p.c2, 0.5);
        let knob_col = if p.dark { Color32::WHITE } else { p.txt };

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for i in range {
                let (label, val, reset, band_idx) = if i == 0 {
                    ("Усил.".to_string(), preamp, VLC_UNITY_PREAMP, None)
                } else {
                    let hz = FREQS[i - 1];
                    let lbl = if hz >= 1000.0 {
                        format!("{} кГц", (hz / 1000.0).round() as i32)
                    } else {
                        format!("{} Гц", hz.round() as i32)
                    };
                    (lbl, amps[i - 1], 0.0, Some(i - 1))
                };

                let (col_rect, _) =
                    ui.allocate_exact_size(Vec2::new(col_w, height), Sense::hover());
                let painter = ui.painter();

                // Верхняя подпись дБ
                let shown_num = if (val - val.round()).abs() < 0.05 {
                    format!(
                        "{}{} дБ",
                        if val > 0.05 { "+" } else { "" },
                        val.round() as i32
                    )
                } else {
                    format!("{}{:.1} дБ", if val > 0.05 { "+" } else { "" }, val)
                };
                painter.text(
                    Pos2::new(col_rect.center().x, col_rect.top() + 8.0),
                    Align2::CENTER_CENTER,
                    shown_num,
                    FontId::new(11.5, font_semibold()),
                    with_alpha(
                        p.txt,
                        if val.abs() >= 0.25 {
                            alpha
                        } else {
                            0.65 * alpha
                        },
                    ),
                );

                // Область ползунка
                let track_top = col_rect.top() + 24.0;
                let track_bot = col_rect.bottom() - 24.0;
                let track_h = (track_bot - track_top).max(40.0);
                let hit_rect = Rect::from_min_max(
                    Pos2::new(col_rect.center().x - 22.0, track_top),
                    Pos2::new(col_rect.center().x + 22.0, track_bot),
                );
                let resp = ui
                    .interact(hit_rect, Id::new(("eq_bar", i)), Sense::click_and_drag())
                    .on_hover_cursor(CursorIcon::PointingHand);

                let track_w = 14.0;
                let track_rect = Rect::from_min_max(
                    Pos2::new(col_rect.center().x - track_w * 0.5, track_top),
                    Pos2::new(col_rect.center().x + track_w * 0.5, track_bot),
                );
                painter.rect_filled(
                    track_rect,
                    CornerRadius::same(7),
                    with_alpha(p.txt, 0.12 * alpha),
                );

                // Центральная линия отсчёта 0 дБ
                let zero_y = track_bot - track_h * 0.5;
                painter.line_segment(
                    [
                        Pos2::new(col_rect.center().x - 12.0, zero_y),
                        Pos2::new(col_rect.center().x + 12.0, zero_y),
                    ],
                    Stroke::new(1.0_f32, with_alpha(p.txt, 0.22 * alpha)),
                );

                // Живой FFT-столбик + падающий пик
                if let Some(bi) = band_idx {
                    let lv = pulse.eq_levels[bi].clamp(0.0, 1.0);
                    let pk = pulse.eq_peaks[bi].clamp(0.0, 1.0);
                    if lv > 0.005 {
                        let lh = track_h * lv;
                        let lr = Rect::from_min_max(
                            Pos2::new(col_rect.center().x - 3.5, track_bot - lh),
                            Pos2::new(col_rect.center().x + 3.5, track_bot),
                        );
                        painter.rect_filled(
                            lr,
                            CornerRadius::same(3),
                            with_alpha(p.acc, 0.32 * alpha),
                        );
                    }
                    if pk > 0.02 {
                        let py = track_bot - track_h * pk;
                        painter.line_segment(
                            [
                                Pos2::new(col_rect.center().x - 4.5, py),
                                Pos2::new(col_rect.center().x + 4.5, py),
                            ],
                            Stroke::new(2.0_f32, with_alpha(top_col, 0.65 * alpha)),
                        );
                    }
                }

                // Вертикальный градиент заполнения в скруглённой капсуле (углы не вылезают за CornerRadius 7)
                let f = ((val + 20.0) / 40.0).clamp(0.0, 1.0);
                let y = track_bot - track_h * f;
                let fill_h = (track_bot - y).max(0.0);
                if fill_h > 2.0 {
                    let c_bot = with_alpha(p.acc, 0.68 * alpha);
                    let c_top = with_alpha(top_col, 0.88 * alpha);
                    let rad = track_w * 0.5;
                    let cx = track_rect.center().x;
                    let y0 = y.max(track_top);
                    let body_bot = (track_bot - rad).max(y0);
                    let body_top = (track_top + rad).max(y0);
                    let mut m = Mesh::default();
                    let segs = 8usize;
                    let col_at = |py: f32| -> Color32 {
                        let t = ((track_bot - py) / fill_h.max(1.0)).clamp(0.0, 1.0);
                        lerp_c(c_bot, c_top, t)
                    };
                    // Нижний скруглённый полукруг (от 0 до π)
                    let bc_y = track_bot - rad;
                    if track_bot - y0 > 1.0 {
                        let c_idx = m.vertices.len() as u32;
                        let cy_clamped = bc_y.max(y0);
                        m.vertices.push(Vertex { pos: Pos2::new(cx, cy_clamped), uv: Pos2::ZERO, color: col_at(cy_clamped) });
                        for k in 0..=segs {
                            let ang = std::f32::consts::PI * (k as f32 / segs as f32);
                            let px = cx + ang.cos() * rad;
                            let py = (bc_y + ang.sin() * rad).max(y0);
                            m.vertices.push(Vertex { pos: Pos2::new(px, py), uv: Pos2::ZERO, color: col_at(py) });
                        }
                        for k in 0..segs as u32 {
                            m.indices.extend_from_slice(&[c_idx, c_idx + 1 + k, c_idx + 2 + k]);
                        }
                    }
                    // Основной прямоугольник тела между скруглениями
                    if body_bot > body_top {
                        let q = m.vertices.len() as u32;
                        let ct = col_at(body_top);
                        let cb = col_at(body_bot);
                        m.vertices.push(Vertex { pos: Pos2::new(track_rect.left(), body_top), uv: Pos2::ZERO, color: ct });
                        m.vertices.push(Vertex { pos: Pos2::new(track_rect.right(), body_top), uv: Pos2::ZERO, color: ct });
                        m.vertices.push(Vertex { pos: Pos2::new(track_rect.right(), body_bot), uv: Pos2::ZERO, color: cb });
                        m.vertices.push(Vertex { pos: Pos2::new(track_rect.left(), body_bot), uv: Pos2::ZERO, color: cb });
                        m.indices.extend_from_slice(&[q, q + 1, q + 2, q, q + 2, q + 3]);
                    }
                    // Верхний скруглённый полукруг, если бегунок зашёл в верхнюю шапку трека
                    if y0 < track_top + rad {
                        let tc_y = track_top + rad;
                        let c_idx = m.vertices.len() as u32;
                        m.vertices.push(Vertex { pos: Pos2::new(cx, tc_y), uv: Pos2::ZERO, color: col_at(tc_y) });
                        for k in 0..=segs {
                            let ang = std::f32::consts::PI + std::f32::consts::PI * (k as f32 / segs as f32);
                            let px = cx + ang.cos() * rad;
                            let py = (tc_y + ang.sin() * rad).max(y0);
                            m.vertices.push(Vertex { pos: Pos2::new(px, py), uv: Pos2::ZERO, color: col_at(py) });
                        }
                        for k in 0..segs as u32 {
                            m.indices.extend_from_slice(&[c_idx, c_idx + 1 + k, c_idx + 2 + k]);
                        }
                    }
                    if !m.indices.is_empty() {
                        painter.add(Shape::mesh(m));
                    }
                }
                let knob_r = Rect::from_center_size(
                    Pos2::new(col_rect.center().x, y),
                    Vec2::new(18.0, 6.0),
                );
                painter.rect_filled(knob_r, CornerRadius::same(3), with_alpha(knob_col, alpha));

                // Перетаскивание / клик / двойной клик (сброс)
                if resp.double_clicked() {
                    if i == 0 {
                        PLAYER.set_eq_preamp(reset);
                    } else {
                        PLAYER.set_eq_band(i - 1, reset);
                    }
                } else if resp.dragged() || resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let nf = (1.0 - (pos.y - track_top) / track_h).clamp(0.0, 1.0);
                        let nv = (nf * 40.0 - 20.0).round().clamp(-20.0, 20.0);
                        let now = now_ms();
                        let (prev_t, prev_v) = self.eq_last_click[i];
                        if resp.clicked() && now - prev_t < 320 && (nv - prev_v).abs() <= 2.0 {
                            if i == 0 {
                                PLAYER.set_eq_preamp(reset);
                            } else {
                                PLAYER.set_eq_band(i - 1, reset);
                            }
                        } else {
                            if resp.clicked() {
                                self.eq_last_click[i] = (now, nv);
                            }
                            if i == 0 {
                                PLAYER.set_eq_preamp(nv);
                            } else {
                                PLAYER.set_eq_band(i - 1, nv);
                            }
                        }
                    }
                }

                // Нижняя подпись частоты
                painter.text(
                    Pos2::new(col_rect.center().x, col_rect.bottom() - 8.0),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::new(11.5, FontFamily::Proportional),
                    with_alpha(p.muted, alpha),
                );
            }
        });
    }
}

/// Ровный радужный круговой градиент для выбора акцента «Обложка».
fn paint_rainbow_disc(painter: &egui::Painter, center: Pos2, rad: f32) {
    let stops = [
        Accent::Rose.dark(),
        Accent::Orange.dark(),
        Accent::Green.dark(),
        Accent::Blue.dark(),
        Accent::Violet.dark(),
        Accent::Rose.dark(),
    ];
    let segs = 24usize;
    let mut m = Mesh::default();
    m.vertices.push(Vertex {
        pos: center,
        uv: Pos2::ZERO,
        color: Color32::WHITE,
    });
    for i in 0..=segs {
        let u = i as f32 / segs as f32;
        let ang = u * std::f32::consts::TAU;
        let sf = u * (stops.len() - 1) as f32;
        let idx = (sf.floor() as usize).min(stops.len() - 2);
        let col = lerp_c(stops[idx], stops[idx + 1], sf - idx as f32);
        m.vertices.push(Vertex {
            pos: Pos2::new(center.x + ang.cos() * rad, center.y + ang.sin() * rad),
            uv: Pos2::ZERO,
            color: col,
        });
    }
    for i in 1..=segs as u32 {
        m.indices.extend_from_slice(&[0, i, i + 1]);
    }
    painter.add(Shape::mesh(m));
}


struct ServiceRowLayout { text: Rect, actions: Rect }

fn service_row_layout(row: Rect, login: bool) -> ServiceRowLayout {
    let action_w = if login { 110.0 } else { 32.0 };
    let actions = Rect::from_min_max(Pos2::new(row.right() - action_w, row.top()), row.max);
    ServiceRowLayout {
        text: Rect::from_min_max(row.min, Pos2::new((actions.left() - 10.0).max(row.left()), row.bottom())),
        actions,
    }
}

fn settings_heading(ui: &mut Ui, p: &Palette, label: &str) {
    ui.label(egui::RichText::new(label).font(FontId::new(14.0, font_semibold())).color(p.txt));
}

fn settings_separator(ui: &mut Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(0.5_f32, with_alpha(p.txt, 0.08)));
}

fn service_action_btn(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    text: &str,
    icon: Option<Ic>,
    primary: bool,
    danger: bool,
) -> egui::Response {
    let font = FontId::new(12.5, font_medium());
    let ink = if primary {
        p.acc_ink
    } else if danger {
        p.critical
    } else {
        p.txt
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), ink);
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new(64.0_f32.max(galley.size().x + icon_w + 20.0), 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if primary {
        if resp.hovered() {
            lerp_c(p.acc, Color32::WHITE, 0.08)
        } else {
            p.acc
        }
    } else if danger {
        with_alpha(
            p.critical,
            if resp.hovered() {
                if p.dark { 0.24 } else { 0.18 }
            } else if p.dark {
                0.13
            } else {
                0.09
            },
        )
    } else {
        with_alpha(
            p.txt,
            if resp.hovered() {
                if p.dark { 0.14 } else { 0.11 }
            } else if p.dark {
                0.09
            } else {
                0.07
            },
        )
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);
    let mut x = rect.center().x - (galley.size().x + icon_w) * 0.5;
    if let Some(ic) = icon {
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            Pos2::new(x + 7.5, rect.center().y),
            15.0,
            ic,
            ink,
        );
        x += 20.0;
    }
    ui.painter()
        .text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, ink);
    resp
}

fn sheet_card(ui: &mut Ui, p: &Palette, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(p.card)
        .corner_radius(CornerRadius::same(R_LG as u8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

#[cfg(test)]
mod settings_layout_tests {
    use super::*;
    #[test]
    fn service_actions_leave_text_space_in_narrow_and_wide_sheets() {
        for width in [180.0, 240.0, 320.0, 588.0] {
            let row = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 54.0));
            for login in [true, false] {
                let layout = service_row_layout(row, login);
                assert!(layout.text.right() < layout.actions.left());
                assert!(layout.text.width() >= 60.0);
                assert!(row.contains_rect(layout.actions));
            }
        }
    }
}
