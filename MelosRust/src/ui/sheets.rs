use crate::audio::engine::AudioOutputDevice;
use crate::audio::eq::{eq_over_db, preset_label, FREQS, VLC_PRESETS, VLC_UNITY_PREAMP};
use crate::audio::player::{Quality, PLAYER};
use crate::core::{now_ms, now_sec, toast_error, toast_short, NetStatus, PageCache, RUNTIME};
use crate::download::{Downloads, DOWNLOAD_INDEX};
use crate::library::{StatsSnapshot, SERVICE_LIKES, STATS};
use crate::platform::{
    copy_to_clipboard, open_dir, open_url, pick_folder, UpdateState, APP_VERSION, RELEASES_PAGE,
    UPDATER,
};
use crate::services::{DeviceAuthPoll, DeviceAuthPrompt, LoginStep, MusicService, SERVICES};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{icon_btn, secondary_btn, switch_row, text_trunc};
use crate::ui::state::{post_ui, NavState, Screen, UiCmd, MELOS_SECTION};
use crate::ui::theme::{
    font_bold, font_medium, font_semibold, lerp_c, tracks_count, with_alpha, Accent,
    Look, Palette, ThemeMode, FS_BODY, FS_DISPLAY, FS_SM, FS_TITLE, R_BTN, R_LG, R_MD, R_SM,
};
use egui::epaint::{Mesh, RectShape, Vertex};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Pos2, Rect, ScrollArea,
    Sense, Shadow, Shape, Stroke, TextEdit, Ui, Vec2,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

struct ActiveDeviceAuth {
    gen: u64,
    prompt: DeviceAuthPrompt,
    qr_modules: Option<(usize, Vec<bool>)>,
    status: String,
    last_poll_ms: i64,
    in_flight: bool,
    need_otp: Option<String>,
    otp_input: String,
    otp_busy: bool,
    otp_error: Option<String>,
}

enum LoginAsyncResult {
    DeviceStarted {
        service_id: String,
        gen: u64,
        res: Result<DeviceAuthPrompt, String>,
    },
    DevicePolled {
        service_id: String,
        gen: u64,
        res: Result<DeviceAuthPoll, String>,
    },
    DeviceOtpDone {
        service_id: String,
        gen: u64,
        res: Result<(), String>,
    },
    ExternalUrl {
        service_id: String,
        res: Result<String, String>,
    },
    CredDone {
        service_id: String,
        res: Result<LoginStep, String>,
    },
}

pub struct SheetsState {
    // Состояние логина по сервисам
    pub expanded_login: Option<String>,
    pub manual_login_open: HashSet<String>,
    pub cred_variant: HashMap<String, usize>,
    pub cred_fields: HashMap<(String, String), String>,
    pub cred_step: HashMap<String, LoginStep>,
    pub cred_step_val: HashMap<String, String>,
    pub busy_logins: HashMap<String, bool>,
    login_errors: HashMap<String, String>,
    device_auth: HashMap<String, ActiveDeviceAuth>,
    device_gen: u64,
    login_incoming: Arc<Mutex<Vec<LoginAsyncResult>>>,
    was_logged_on_open: HashMap<String, bool>,

    // Кэшированные счётчики сервисов (обновляем раз в 1 с, не на каждый кадр)
    svc_counts_at: i64,
    svc_counts: HashMap<String, (usize, usize)>,

    // Кэш и папка загрузок
    pub dl_folder_text: String,
    cache_used_bytes: Arc<Mutex<Option<u64>>>,
    cache_checked_at: i64,

    // Выпадающее меню «Сервис по умолчанию»
    preferred_menu_open: bool,
    last_pref_menu_rect: Rect,

    // Выпадающее меню «Устройство вывода»
    audio_dev_menu_open: bool,
    last_audio_menu_rect: Rect,
    audio_devices_cache: Vec<AudioOutputDevice>,
    audio_devices_at: i64,
    audio_devices_loading: bool,
    audio_devices_incoming: Arc<Mutex<Option<Vec<AudioOutputDevice>>>>,

    // Эквалайзер
    pub eq_menu_open: bool,
    eq_menu_just_closed: bool,
    pub eq_last_click: [(i64, f32); 11],
    eq_over_cache: Option<([f32; 10], f32, f32)>,

    // Кэш статистики прослушиваний (пересчитываем только при смене ревизии STATS)
    stats_rev: u64,
    stats_cache: StatsSnapshot,
    stats_reset_confirm_until: i64,
}

impl SheetsState {
    pub fn new() -> Self {
        Self {
            expanded_login: None,
            manual_login_open: HashSet::new(),
            cred_variant: HashMap::new(),
            cred_fields: HashMap::new(),
            cred_step: HashMap::new(),
            cred_step_val: HashMap::new(),
            busy_logins: HashMap::new(),
            login_errors: HashMap::new(),
            device_auth: HashMap::new(),
            device_gen: 1,
            login_incoming: Arc::new(Mutex::new(Vec::new())),
            was_logged_on_open: HashMap::new(),
            svc_counts_at: 0,
            svc_counts: HashMap::new(),
            dl_folder_text: Downloads::folder().to_string_lossy().to_string(),
            cache_used_bytes: Arc::new(Mutex::new(None)),
            cache_checked_at: 0,
            preferred_menu_open: false,
            last_pref_menu_rect: Rect::NOTHING,
            audio_dev_menu_open: false,
            last_audio_menu_rect: Rect::NOTHING,
            audio_devices_cache: Vec::new(),
            audio_devices_at: 0,
            audio_devices_loading: false,
            audio_devices_incoming: Arc::new(Mutex::new(None)),
            eq_menu_open: false,
            eq_menu_just_closed: false,
            eq_last_click: [(0, 0.0); 11],
            eq_over_cache: None,
            stats_rev: 0,
            stats_cache: StatsSnapshot::default(),
            stats_reset_confirm_until: 0,
        }
    }

    fn clear_service_login_state(&mut self, sid: &str) {
        self.busy_logins.remove(sid);
        self.login_errors.remove(sid);
        self.device_auth.remove(sid);
        self.cred_step.remove(sid);
        self.cred_step_val.remove(sid);
        self.cred_fields.retain(|(s, _), _| s != sid);
        if self.expanded_login.as_deref() == Some(sid) {
            self.expanded_login = None;
        }
    }

    fn on_login_success(&mut self, sid: String, p: &Palette, nav: &mut NavState, look: &mut Look) {
        self.clear_service_login_state(&sid);
        // Автоматически закрепляем сервис в сайдбаре после успешного входа
        if !look.pinned_services.iter().any(|x| x == &sid) {
            look.toggle_pinned_service(&sid);
        }
        post_ui(UiCmd::BrainFlash(p.ok));
        SERVICES.bump();
        toast_short("Вход выполнен");
        if nav.login_for.as_deref() == Some(sid.as_str()) {
            nav.login_for = None;
            nav.select_section(sid);
            if matches!(nav.current(), Screen::Settings) {
                if nav.can_back() {
                    nav.back();
                } else {
                    nav.go(Screen::Home);
                }
            }
        }
    }

    pub fn has_open_eq_menu(&self) -> bool {
        self.eq_menu_open
    }

    pub fn close_eq_menu(&mut self) {
        self.eq_menu_open = false;
    }

    pub fn has_open_settings_menu(&self) -> bool {
        self.preferred_menu_open || self.audio_dev_menu_open
    }

    pub fn close_settings_menus(&mut self) {
        self.preferred_menu_open = false;
        self.audio_dev_menu_open = false;
    }

    pub fn on_leave_settings(&mut self) {
        self.close_settings_menus();
        self.cred_fields.clear();
        self.cred_step_val.clear();
        self.expanded_login = None;
    }

    fn refresh_audio_devices(&mut self, force: bool, ctx: &egui::Context) {
        if let Some(devs) = self.audio_devices_incoming.lock().take() {
            self.audio_devices_cache = devs;
            self.audio_devices_loading = false;
        }
        let now = now_ms();
        if self.audio_devices_loading
            || (!force && self.audio_devices_at > 0 && now - self.audio_devices_at < 5000)
        {
            return;
        }
        self.audio_devices_at = now;
        self.audio_devices_loading = true;
        let inc = self.audio_devices_incoming.clone();
        let ctx_c = ctx.clone();
        RUNTIME.spawn_blocking(move || {
            let devs = PLAYER.audio_output_devices();
            *inc.lock() = Some(devs);
            ctx_c.request_repaint();
        });
    }

    fn refresh_svc_counts(&mut self) {
        let now = now_ms();
        if now - self.svc_counts_at < 1000 && self.svc_counts_at > 0 {
            return;
        }
        self.svc_counts_at = now;
        let all_dl = DOWNLOAD_INDEX.all();
        let likes = SERVICE_LIKES.snapshot();
        self.svc_counts.clear();
        for b in likes {
            self.svc_counts.entry(b.service_id).or_default().0 = b.tracks.len();
        }
        for e in all_dl {
            self.svc_counts.entry(e.snap.service).or_default().1 += 1;
        }
    }

    /// Вызывается каждый кадр из main.rs, чтобы вход по QR/коду завершался даже при уходе с экрана Настроек.
    pub fn poll_login(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        nav: &mut NavState,
        look: &mut Look,
    ) {
        // 1) Разбираем входящие ответы фоновых задач входа
        let items: Vec<LoginAsyncResult> = {
            let mut g = self.login_incoming.lock();
            if g.is_empty() {
                Vec::new()
            } else {
                std::mem::take(&mut *g)
            }
        };
        for item in items {
            match item {
                LoginAsyncResult::DeviceStarted {
                    service_id,
                    gen,
                    res,
                } => {
                    self.busy_logins.insert(service_id.clone(), false);
                    match res {
                        Ok(prompt) => {
                            if let Some(ref code) = prompt.user_code {
                                if copy_to_clipboard(code) {
                                    toast_short(format!("Код {code} скопирован в буфер"));
                                }
                            }
                            let qr_modules = if prompt.show_qr {
                                encode_qr_matrix(&prompt.url)
                            } else {
                                None
                            };
                            self.login_errors.remove(&service_id);
                            self.device_auth.insert(
                                service_id,
                                ActiveDeviceAuth {
                                    gen,
                                    prompt,
                                    qr_modules,
                                    status: "Ожидаю подтверждения…".into(),
                                    last_poll_ms: now_ms(),
                                    in_flight: false,
                                    need_otp: None,
                                    otp_input: String::new(),
                                    otp_busy: false,
                                    otp_error: None,
                                },
                            );
                        }
                        Err(e) => {
                            self.login_errors.insert(service_id, e.clone());
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
                LoginAsyncResult::DevicePolled {
                    service_id,
                    gen,
                    res,
                } => {
                    let matches_cur = self
                        .device_auth
                        .get(&service_id)
                        .is_some_and(|a| a.gen == gen);
                    if !matches_cur {
                        continue;
                    }
                    match res {
                        Ok(DeviceAuthPoll::Pending { status }) => {
                            if let Some(a) = self.device_auth.get_mut(&service_id) {
                                a.in_flight = false;
                                a.last_poll_ms = now_ms();
                                if let Some(s) = status {
                                    a.status = s;
                                }
                            }
                        }
                        Ok(DeviceAuthPoll::NeedOtp { prompt }) => {
                            if let Some(a) = self.device_auth.get_mut(&service_id) {
                                a.in_flight = false;
                                a.last_poll_ms = now_ms();
                                a.need_otp = Some(prompt);
                                a.status = "Введите код подтверждения из приложения VK".into();
                            }
                        }
                        Ok(DeviceAuthPoll::Success) => {
                            self.on_login_success(service_id, p, nav, look);
                        }
                        Ok(DeviceAuthPoll::Expired) => {
                            self.device_auth.remove(&service_id);
                            self.login_errors.insert(
                                service_id,
                                "Срок действия кода истёк — попробуйте ещё раз".into(),
                            );
                        }
                        Err(e) => {
                            self.device_auth.remove(&service_id);
                            self.login_errors.insert(service_id, e.clone());
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
                LoginAsyncResult::DeviceOtpDone {
                    service_id,
                    gen,
                    res,
                } => {
                    if let Some(a) = self
                        .device_auth
                        .get_mut(&service_id)
                        .filter(|a| a.gen == gen)
                    {
                        a.otp_busy = false;
                        match res {
                            Ok(()) => {
                                a.need_otp = None;
                                a.otp_input.clear();
                                a.otp_error = None;
                                a.status = "Код подтверждён — завершаю вход…".into();
                                a.last_poll_ms = 0;
                            }
                            Err(e) => {
                                a.otp_error = Some(e);
                                a.otp_input.clear();
                            }
                        }
                    }
                }
                LoginAsyncResult::ExternalUrl { service_id, res } => {
                    self.busy_logins.insert(service_id.clone(), false);
                    match res {
                        Ok(url) => {
                            open_url(&url);
                            self.manual_login_open.insert(service_id.clone());
                            if let Some(svc) = SERVICES.by_id(&service_id) {
                                if let Some(desc) = svc.login_descriptor() {
                                    if let Some(tok_idx) =
                                        desc.variants.iter().position(|v| v.id == "token")
                                    {
                                        self.cred_variant.insert(service_id.clone(), tok_idx);
                                        self.cred_step.remove(&service_id);
                                        self.cred_step_val.remove(&service_id);
                                    }
                                }
                            }
                            self.login_errors.remove(&service_id);
                            toast_short("Страница входа открыта в браузере — вставьте ссылку ниже");
                        }
                        Err(e) => {
                            self.login_errors.insert(service_id, e.clone());
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
                LoginAsyncResult::CredDone { service_id, res } => {
                    self.busy_logins.insert(service_id.clone(), false);
                    match res {
                        Ok(LoginStep::Success) => {
                            self.on_login_success(service_id, p, nav, look);
                        }
                        Ok(step) => {
                            self.login_errors.remove(&service_id);
                            self.cred_step.insert(service_id.clone(), step);
                            self.cred_step_val.insert(service_id, String::new());
                        }
                        Err(e) => {
                            self.login_errors.insert(service_id, e.clone());
                            toast_error(format!("Вход: {e}"));
                            post_ui(UiCmd::BrainShake);
                        }
                    }
                }
            }
        }

        // 2) Планируем периодический опрос активных QR / Device-Code сессий
        if !self.device_auth.is_empty() {
            let now = now_ms();
            let now_s = now_sec();
            let mut expired_sids = Vec::new();
            let mut to_poll = Vec::new();
            for (sid, auth) in &mut self.device_auth {
                if auth.prompt.expires_at > 0 && now_s >= auth.prompt.expires_at {
                    expired_sids.push(sid.clone());
                    continue;
                }
                let interval_ms = (auth.prompt.poll_interval_sec.max(2) as i64) * 1000;
                if !auth.in_flight && now - auth.last_poll_ms >= interval_ms {
                    auth.in_flight = true;
                    to_poll.push((sid.clone(), auth.gen, auth.prompt.state.clone()));
                }
            }
            for sid in expired_sids {
                self.device_auth.remove(&sid);
                self.login_errors.insert(
                    sid,
                    "Срок действия кода истёк — запросите новый".into(),
                );
            }
            for (sid, gen, state) in to_poll {
                if let Some(svc) = SERVICES.by_id(&sid) {
                    let inc = self.login_incoming.clone();
                    let ctx_c = ctx.clone();
                    RUNTIME.spawn(async move {
                        let res = svc
                            .poll_device_login(&state)
                            .await
                            .map_err(|e| e.to_string());
                        inc.lock().push(LoginAsyncResult::DevicePolled {
                            service_id: sid,
                            gen,
                            res,
                        });
                        ctx_c.request_repaint();
                    });
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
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

    /// Экран настроек (или фокус на входе в конкретный сервис, если задан `nav.login_for`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_settings_screen(
        &mut self,
        ui: &mut Ui,
        win_rect: Rect,
        p: &Palette,
        look: &mut Look,
        nav: &mut NavState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let ctx = ui.ctx().clone();
        self.refresh_cache_size(&ctx);
        self.refresh_svc_counts();
        self.refresh_audio_devices(false, &ctx);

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
                SERVICES.bump();
                nav.login_for = None;
                nav.select_section(sid);
                if nav.can_back() {
                    nav.back();
                } else {
                    nav.go(Screen::Home);
                }
                return;
            }
        } else {
            self.was_logged_on_open.clear();
        }

        let mut pref_anchor = Rect::NOTHING;
        let mut audio_dev_anchor = Rect::NOTHING;

        ui.scope(|ui| {
            // Тонкий скроллбар только внутри экрана настроек — даёт ориентир без визуального шума
            let sc = &mut ui.style_mut().spacing.scroll;
            sc.floating = true;
            sc.bar_width = 4.0;
            sc.bar_inner_margin = 4.0;
            sc.bar_outer_margin = 4.0;

            ScrollArea::vertical()
                .id_salt("settings_screen_scroll")
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    let avail = ui.available_width();
                    let pad_x = if avail > 560.0 { 28.0 } else { 18.0 };
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: pad_x as i8,
                            right: pad_x as i8,
                            top: 22,
                            bottom: 28,
                        })
                        .show(ui, |ui| {
                            let content_w = ui.available_width().clamp(260.0, 700.0);
                            ui.set_max_width(content_w);
                            ui.set_width(content_w);
                            ui.spacing_mut().item_spacing.y = 4.0;

                            if let Some(ref svc) = target {
                                let (back_r, back_resp) = ui.allocate_exact_size(
                                    Vec2::new(148.0, 26.0),
                                    Sense::click(),
                                );
                                let back_resp = back_resp.on_hover_cursor(CursorIcon::PointingHand);
                                let bc = if back_resp.hovered() { p.txt } else { sub_ink(p) };
                                atlas.paint_icon(
                                    &ctx,
                                    ui.painter(),
                                    Pos2::new(back_r.left() + 7.0, back_r.center().y),
                                    14.0,
                                    Ic::Left,
                                    bc,
                                );
                                ui.painter().text(
                                    Pos2::new(back_r.left() + 20.0, back_r.center().y),
                                    Align2::LEFT_CENTER,
                                    "Все настройки",
                                    FontId::new(FS_SM, font_medium()),
                                    bc,
                                );
                                if back_resp.clicked() {
                                    nav.login_for = None;
                                }
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(svc.name())
                                        .font(FontId::new(FS_DISPLAY, font_bold()))
                                        .color(p.txt),
                                );
                                ui.add_space(16.0);
                                self.draw_service_row(ui, svc, p, look, nav, images, atlas, true);
                            } else {
                                ui.label(
                                    egui::RichText::new("Настройки")
                                        .font(FontId::new(FS_DISPLAY, font_bold()))
                                        .color(p.txt),
                                );
                                ui.add_space(18.0);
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
                        });
                });
        });

        let services = SERVICES.visible();
        let menu_shadow = Shadow {
            offset: [0, 8],
            blur: 22,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 120 } else { 36 }),
        };
        let menu_stroke = Stroke::new(1.0_f32, with_alpha(p.txt, 0.10));
        let menu_fill = with_alpha(p.card2, 1.0);
        let scroll_moved = ctx.input(|i| i.raw_scroll_delta.length_sq() > 1.0);
        if scroll_moved && (self.preferred_menu_open || self.audio_dev_menu_open) {
            let ptr = ctx.pointer_hover_pos();
            let in_pref = self.preferred_menu_open
                && ptr.is_some_and(|pt| self.last_pref_menu_rect.contains(pt));
            let in_audio = self.audio_dev_menu_open
                && ptr.is_some_and(|pt| self.last_audio_menu_rect.contains(pt));
            if !in_pref && !in_audio {
                self.preferred_menu_open = false;
                self.audio_dev_menu_open = false;
            }
        }

        if self.preferred_menu_open && pref_anchor.width() > 0.0 {
            let mut close_pref = false;
            egui::Area::new(Id::new("preferred_service_scrim"))
                .order(egui::Order::Foreground)
                .fixed_pos(win_rect.min)
                .show(&ctx, |ui| {
                    let (_, r) = ui.allocate_exact_size(win_rect.size(), Sense::click());
                    if r.clicked() {
                        close_pref = true;
                    }
                });
            let menu_w = pref_anchor.width().max(204.0);
            let menu_h = (services.len() as f32 * 32.0 + 12.0).min(240.0);
            let below_y = pref_anchor.bottom() + 4.0;
            let pos_y = if below_y + menu_h <= win_rect.bottom() - 8.0 {
                below_y
            } else {
                (pref_anchor.top() - menu_h - 4.0).max(win_rect.top() + 8.0)
            };
            let pos = Pos2::new((pref_anchor.right() - menu_w).max(win_rect.left() + 8.0), pos_y);
            let menu_area = egui::Area::new(Id::new("preferred_service_menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(&ctx, |ui| {
                    egui::Frame::NONE
                        .fill(menu_fill)
                        .stroke(menu_stroke)
                        .shadow(menu_shadow)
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
                                    with_alpha(p.txt, if p.dark { 0.11 } else { 0.08 })
                                } else if irsp.hovered() {
                                    with_alpha(p.txt, if p.dark { 0.07 } else { 0.05 })
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if ibg.a() > 0 {
                                    ui.painter().rect_filled(ir, CornerRadius::same(R_SM as u8), ibg);
                                }
                                let mut lx = ir.left() + 10.0;
                                if atlas.has_logo(svc.id()) {
                                    atlas.paint_logo(
                                        &ctx,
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
                                    FontId::new(FS_BODY, if on { font_semibold() } else { font_medium() }),
                                    p.txt,
                                    (ir.right() - 26.0 - lx).max(20.0),
                                );
                                if on {
                                    atlas.paint_icon(
                                        &ctx,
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
            self.last_pref_menu_rect = menu_area.response.rect;
            if close_pref {
                self.preferred_menu_open = false;
            }
        } else {
            self.last_pref_menu_rect = Rect::NOTHING;
        }

        if self.audio_dev_menu_open && audio_dev_anchor.width() > 0.0 {
            let mut close_audio = false;
            egui::Area::new(Id::new("audio_device_scrim"))
                .order(egui::Order::Foreground)
                .fixed_pos(win_rect.min)
                .show(&ctx, |ui| {
                    let (_, r) = ui.allocate_exact_size(win_rect.size(), Sense::click());
                    if r.clicked() {
                        close_audio = true;
                    }
                });
            let cur_dev = PLAYER.audio_output_device();
            let devices = self.audio_devices_cache.clone();
            let show_backend = {
                let mut distinct = HashSet::new();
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
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(&ctx, |ui| {
                    egui::Frame::NONE
                        .fill(menu_fill)
                        .stroke(menu_stroke)
                        .shadow(menu_shadow)
                        .corner_radius(CornerRadius::same(R_MD as u8))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(menu_w - 12.0);
                            ScrollArea::vertical()
                                .id_salt("audio_device_menu_scroll")
                                .max_height(260.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    let def_on = cur_dev.is_none();
                                    let (ir, irsp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 32.0),
                                        Sense::click(),
                                    );
                                    let irsp = irsp.on_hover_cursor(CursorIcon::PointingHand);
                                    let ibg = if def_on {
                                        with_alpha(p.txt, if p.dark { 0.11 } else { 0.08 })
                                    } else if irsp.hovered() {
                                        with_alpha(p.txt, if p.dark { 0.07 } else { 0.05 })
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
                                        "Системное устройство",
                                        FontId::new(
                                            FS_BODY,
                                            if def_on { font_semibold() } else { font_medium() },
                                        ),
                                        p.txt,
                                        (ir.width() - 36.0).max(20.0),
                                    );
                                    if def_on {
                                        atlas.paint_icon(
                                            &ctx,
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
                                            with_alpha(p.txt, if p.dark { 0.11 } else { 0.08 })
                                        } else if irsp.hovered() {
                                            with_alpha(p.txt, if p.dark { 0.07 } else { 0.05 })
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
                                                &ctx,
                                                ui.painter(),
                                                Pos2::new(ir.right() - 12.0, ir.center().y),
                                                13.5,
                                                Ic::Check,
                                                p.acc,
                                            );
                                            right_edge -= 18.0;
                                        }
                                        if show_backend && !dev.backend.is_empty() {
                                            let b_font = FontId::new(FS_SM, font_medium());
                                            let bw = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    dev.backend.clone(),
                                                    b_font.clone(),
                                                    sub_ink(p),
                                                )
                                                .size()
                                                .x;
                                            let bx = (right_edge - bw).max(ir.left() + 80.0);
                                            ui.painter().text(
                                                Pos2::new(right_edge, ir.center().y),
                                                Align2::RIGHT_CENTER,
                                                &dev.backend,
                                                b_font,
                                                sub_ink(p),
                                            );
                                            right_edge = bx - 8.0;
                                        }
                                        text_trunc(
                                            ui.painter(),
                                            Pos2::new(ir.left() + 10.0, ir.center().y),
                                            Align2::LEFT_CENTER,
                                            &dev.name,
                                            FontId::new(
                                                FS_BODY,
                                                if on { font_semibold() } else { font_medium() },
                                            ),
                                            p.txt,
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
            self.last_audio_menu_rect = menu_area.response.rect;
            if close_audio {
                self.audio_dev_menu_open = false;
            }
        } else {
            self.last_audio_menu_rect = Rect::NOTHING;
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
        let mut has_section = false;

        // ── 1. Сервисы ───────────────────────────────────────────────────────
        if !services.is_empty() {
            settings_section_header(ui, p, "Сервисы", has_section);
            has_section = true;

            for (i, svc) in services.iter().enumerate() {
                if i > 0 {
                    settings_row_divider(ui, p);
                }
                ui.push_id(svc.id(), |ui| {
                    self.draw_service_row(ui, svc, p, look, nav, images, atlas, false);
                });
            }
            settings_row_divider(ui, p);

            let sel_svc = services.iter().find(|s| s.id() == look.preferred_service);
            let selected = sel_svc.map(|s| s.name()).unwrap_or("Выберите сервис");
            let sel_id = sel_svc.map(|s| s.id());
            let font_sel = FontId::new(FS_BODY, font_medium());
            let sel_tw = ui
                .painter()
                .layout_no_wrap(selected.to_string(), font_sel.clone(), p.txt)
                .size()
                .x;
            let logo_w = if sel_id.is_some_and(|id| atlas.has_logo(id)) {
                22.0
            } else {
                0.0
            };
            let trig_w = (sel_tw + logo_w + 42.0)
                .clamp(160.0, (ui.available_width() * 0.48).max(160.0));
            setting_row_sub(
                ui,
                p,
                "Сервис по умолчанию",
                None,
                trig_w,
                |ui| {
                    let (trig_r, trig_resp) =
                        ui.allocate_exact_size(Vec2::new(trig_w, 32.0), Sense::click());
                    let trig_resp = trig_resp.on_hover_cursor(CursorIcon::PointingHand);
                    let trig_bg = if self.preferred_menu_open {
                        with_alpha(p.txt, if p.dark { 0.14 } else { 0.11 })
                    } else if trig_resp.hovered() {
                        with_alpha(p.txt, if p.dark { 0.11 } else { 0.085 })
                    } else {
                        with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 })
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
                        sub_ink(p),
                    );
                    *pref_anchor = trig_r;
                    if trig_resp.clicked() {
                        self.preferred_menu_open = !self.preferred_menu_open;
                        self.audio_dev_menu_open = false;
                    }
                },
            );
        }

        // ── 2. Звук ──────────────────────────────────────────────────────────
        settings_section_header(ui, p, "Звук", has_section);

        let backend = PLAYER.audio_backend_info();
        if !backend.is_vlc {
            setting_row_sub(
                ui,
                p,
                "VLC не найден",
                None,
                156.0,
                |ui| {
                    if secondary_btn(ui, p, atlas, "Скачать VLC", Some(Ic::Link), false).clicked() {
                        open_url("https://www.videolan.org/vlc/");
                    }
                },
            );
        }

        {
            let cur_dev = PLAYER.audio_output_device();
            let selected_label: String = match cur_dev.as_deref() {
                None => "Системное устройство".to_string(),
                Some(id) => self
                    .audio_devices_cache
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| {
                        id.strip_prefix("cpal:")
                            .or_else(|| {
                                id.split_once(':')
                                    .and_then(|(_, r)| r.split_once(':'))
                                    .map(|(_, d)| d)
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or(id)
                            .to_string()
                    }),
            };
            let font_sel = FontId::new(FS_BODY, font_medium());
            let sel_tw = ui
                .painter()
                .layout_no_wrap(selected_label.clone(), font_sel.clone(), p.txt)
                .size()
                .x;
            let trig_w = (sel_tw + 40.0).clamp(180.0, (ui.available_width() * 0.56).max(180.0));
            setting_row_sub(ui, p, "Устройство вывода", None, trig_w, |ui| {
                let (trig_r, trig_resp) =
                    ui.allocate_exact_size(Vec2::new(trig_w, 32.0), Sense::click());
                let trig_resp = trig_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(&selected_label);
                let trig_bg = if self.audio_dev_menu_open {
                    with_alpha(p.txt, if p.dark { 0.14 } else { 0.11 })
                } else if trig_resp.hovered() {
                    with_alpha(p.txt, if p.dark { 0.11 } else { 0.085 })
                } else {
                    with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 })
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
                    sub_ink(p),
                );
                *audio_dev_anchor = trig_r;
                if trig_resp.clicked() {
                    if !self.audio_dev_menu_open {
                        self.refresh_audio_devices(true, ui.ctx());
                    }
                    self.audio_dev_menu_open = !self.audio_dev_menu_open;
                    self.preferred_menu_open = false;
                }
            });
        }

        let mut qual = PLAYER.quality();
        let q_opts = [
            (Quality::Best, Quality::Best.label()),
            (Quality::Normal, Quality::Normal.label()),
            (Quality::Economy, Quality::Economy.label()),
        ];
        if seg_setting_row(ui, p, "Качество потока", &q_opts, &mut qual) {
            PLAYER.set_quality(qual);
        }

        let mut norm = PLAYER.normalize();
        if switch_row(ui, p, "Выравнивать громкость", None, &mut norm) {
            PLAYER.set_normalize(norm);
        }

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

                let d_out = stepper_row(
                    ui,
                    p,
                    "Начинать за",
                    None,
                    &format!("{:.1} с", xf_out).replace('.', ","),
                );
                if d_out != 0 {
                    PLAYER.set_xf_out_sec(step(xf_out, d_out));
                }
                let d_in = stepper_row(
                    ui,
                    p,
                    "Плавный вход",
                    None,
                    &format!("{:.1} с", xf_in).replace('.', ","),
                );
                if d_in != 0 {
                    PLAYER.set_xf_in_sec(step(xf_in, d_in));
                }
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

        // ── 3. Оформление ────────────────────────────────────────────────────
        settings_section_header(ui, p, "Оформление", true);

        let theme_opts: Vec<(ThemeMode, &str)> =
            ThemeMode::ALL.iter().map(|&m| (m, m.label())).collect();
        if seg_setting_row(ui, p, "Тема", &theme_opts, &mut look.theme) {
            look.save();
        }

        let swatches_w = Accent::ALL.len() as f32 * 28.0 + (Accent::ALL.len() - 1) as f32 * 6.0;
        let active_acc_lbl = look.accent.label();
        let active_lbl_w = ui
            .painter()
            .layout_no_wrap(
                active_acc_lbl.to_string(),
                FontId::new(FS_SM, FontFamily::Proportional),
                sub_ink(p),
            )
            .size()
            .x;
        let draw_swatches = |ui: &mut Ui, look: &mut Look| {
            for &acc in &Accent::ALL {
                let on = look.accent == acc;
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                let resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(acc.label());
                let c = if p.dark { acc.dark() } else { acc.light() };
                if on {
                    ui.painter()
                        .circle_stroke(r.center(), 12.5, Stroke::new(1.8_f32, p.txt));
                } else if resp.hovered() {
                    ui.painter().circle_stroke(
                        r.center(),
                        12.5,
                        Stroke::new(1.0_f32, with_alpha(p.txt, 0.35)),
                    );
                }
                let rad = if on { 9.0 } else { 10.5 };
                if acc == Accent::Auto {
                    paint_rainbow_disc(ui.painter(), r.center(), rad);
                } else {
                    ui.painter().circle_filled(r.center(), rad, c);
                }
                if resp.clicked() {
                    look.accent = acc;
                    look.save();
                }
            }
        };
        let accent_right_w = swatches_w + active_lbl_w + 12.0;
        if ui.available_width() >= accent_right_w + 100.0 {
            setting_row_sub(ui, p, "Акцент", None, accent_right_w, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new(active_acc_lbl)
                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                            .color(sub_ink(p)),
                    );
                    ui.add_space(6.0);
                    draw_swatches(ui, look);
                });
            });
        } else {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Акцент")
                        .font(FontId::new(FS_BODY, font_medium()))
                        .color(p.txt),
                );
                ui.label(
                    egui::RichText::new(active_acc_lbl)
                        .font(FontId::new(FS_SM, FontFamily::Proportional))
                        .color(sub_ink(p)),
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                draw_swatches(ui, look);
            });
        }

        if step_slider_row(
            ui,
            p,
            "Контрастность",
            &crate::ui::theme::CONTRAST_LABELS,
            &mut look.contrast,
        ) {
            look.save();
        }
        if step_slider_row(
            ui,
            p,
            "Яркость эффектов",
            &crate::ui::theme::FX_BRIGHT_LABELS,
            &mut look.fx_brightness,
        ) {
            look.save();
        }
        if switch_row(ui, p, "Анимации", None, &mut look.motion) {
            look.save();
        }
        if switch_row(ui, p, "Мозг", None, &mut look.brain) {
            look.save();
        }
        if switch_row(ui, p, "Автопереход на весь экран", None, &mut look.immersion) {
            look.save();
        }
        if switch_row(
            ui,
            p,
            "Выходить из полного экрана по клику",
            None,
            &mut look.fullscreen_click_exit,
        ) {
            look.save();
        }
        if switch_row(
            ui,
            p,
            "Дымка по периметру",
            None,
            &mut look.perimeter_haze,
        ) {
            look.save();
        }
        let shift_delta = stepper_row(
            ui,
            p,
            "Сдвиг анимаций",
            None,
            &format!("{} мс", look.sync_shift_ms),
        );
        if shift_delta != 0 {
            look.sync_shift_ms = (look.sync_shift_ms + shift_delta as i64 * 20).clamp(-400, 400);
            look.save();
        }

        // ── 4. Хранилище и сеть ──────────────────────────────────────────────
        settings_section_header(ui, p, "Хранилище и сеть", true);

        {
            let folder_field_id = ui.make_persistent_id("downloads_folder_field");
            let focused = ui.memory(|m| m.has_focus(folder_field_id));
            if !focused {
                self.dl_folder_text = Downloads::folder().to_string_lossy().to_string();
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Папка загрузок")
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.txt),
            );
            ui.add_space(4.0);
            let (row_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
            let choose_w = ui
                .painter()
                .layout_no_wrap(
                    "Выбрать…".to_string(),
                    FontId::new(FS_BODY, font_semibold()),
                    p.txt,
                )
                .size()
                .x
                + 26.0;
            let open_r =
                Rect::from_min_size(Pos2::new(row_r.right() - 32.0, row_r.top()), Vec2::splat(32.0));
            let choose_r = Rect::from_min_size(
                Pos2::new(open_r.left() - 6.0 - choose_w, row_r.top()),
                Vec2::new(choose_w, 32.0),
            );
            let edit_r = Rect::from_min_max(
                row_r.min,
                Pos2::new((choose_r.left() - 6.0).max(row_r.left() + 80.0), row_r.bottom()),
            );
            let fill = with_alpha(p.txt, if p.dark { 0.065 } else { 0.05 });
            let border = if focused {
                Stroke::new(1.0_f32, with_alpha(p.acc, 0.75))
            } else {
                Stroke::new(1.0_f32, with_alpha(p.txt, 0.08))
            };
            ui.painter().rect(
                edit_r,
                CornerRadius::same(R_BTN as u8),
                fill,
                border,
                egui::StrokeKind::Inside,
            );
            let te_rect = edit_r.shrink2(Vec2::new(10.0, 0.0));
            let mut te_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(te_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            te_ui.set_clip_rect(ui.clip_rect().intersect(te_rect));
            let resp = te_ui.add_sized(
                Vec2::new(te_rect.width(), 32.0),
                TextEdit::singleline(&mut self.dl_folder_text)
                    .id(folder_field_id)
                    .frame(false)
                    .font(FontId::new(FS_BODY, FontFamily::Proportional))
                    .vertical_align(egui::Align::Center),
            );
            if (resp.lost_focus() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))))
                && !self.dl_folder_text.trim().is_empty()
            {
                Downloads::set_folder(PathBuf::from(self.dl_folder_text.trim()));
            }
            let mut ch_ui = ui.new_child(egui::UiBuilder::new().max_rect(choose_r));
            if secondary_btn(&mut ch_ui, p, atlas, "Выбрать…", None, false).clicked() {
                if let Some(dir) = pick_folder(&Downloads::folder()) {
                    self.dl_folder_text = dir.to_string_lossy().to_string();
                    Downloads::set_folder(dir);
                }
            }
            let open_resp = ui
                .interact(open_r, Id::new("open_downloads_dir"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Открыть папку");
            let open_bg = with_alpha(
                p.txt,
                if open_resp.hovered() {
                    if p.dark { 0.14 } else { 0.11 }
                } else if p.dark {
                    0.09
                } else {
                    0.07
                },
            );
            ui.painter()
                .rect_filled(open_r, CornerRadius::same(R_BTN as u8), open_bg);
            atlas.paint_icon(
                ui.ctx(),
                ui.painter(),
                open_r.center(),
                15.0,
                Ic::Folder,
                p.txt,
            );
            if open_resp.clicked() {
                let f = Downloads::folder();
                let _ = std::fs::create_dir_all(&f);
                open_dir(&f);
            }
            ui.add_space(6.0);
        }

        let used_sub = match *self.cache_used_bytes.lock() {
            Some(b) => format!("Занято {} МБ", b / 1_000_000),
            None => "Подсчёт размера…".to_string(),
        };
        setting_row_sub(
            ui,
            p,
            "Кэш списков и обложек",
            Some(&used_sub),
            124.0,
            |ui| {
                if secondary_btn(ui, p, atlas, "Очистить", None, false).clicked() {
                    let slot = self.cache_used_bytes.clone();
                    RUNTIME.spawn_blocking(move || {
                        PageCache::clear();
                        *slot.lock() = Some(0);
                    });
                    toast_short("Кэш очищен");
                }
            },
        );

        let mut limit = PageCache::limit_mb();
        let opts = [
            (256i64, "256 МБ"),
            (500, "500 МБ"),
            (1024, "1 ГБ"),
            (2048, "2 ГБ"),
        ];
        if seg_setting_row(ui, p, "Ограничение размера", &opts, &mut limit) {
            PageCache::set_limit_mb(limit);
            let slot = self.cache_used_bytes.clone();
            let ctx_c = ui.ctx().clone();
            RUNTIME.spawn_blocking(move || {
                PageCache::trim();
                *slot.lock() = Some(PageCache::used_bytes());
                ctx_c.request_repaint();
            });
        }

        let mut offline = NetStatus::manual_offline();
        if switch_row(ui, p, "Офлайн-режим", None, &mut offline) {
            NetStatus::set_manual_offline(offline);
        }

        // ── 5. Статистика ────────────────────────────────────────────────────
        self.draw_stats_section(ui, p, nav);

        // ── Футер: версия и обновления ───────────────────────────────────────
        ui.add_space(16.0);
        settings_section_divider(ui, p);
        ui.add_space(12.0);
        let st = UPDATER.state();
        setting_row_inner(ui, p, &format!("Melos {APP_VERSION}"), None, true, 320.0, |ui| {
            match st {
                UpdateState::Checking => {
                    ui.label(
                        egui::RichText::new("Проверяю…")
                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                            .color(sub_ink(p)),
                    );
                }
                UpdateState::Downloading { progress, .. } => {
                    let pct = (progress * 100.0).round() as u32;
                    ui.label(
                        egui::RichText::new(format!("Скачиваю… {pct}%"))
                            .font(FontId::new(FS_SM, font_semibold()))
                            .color(p.acc),
                    );
                }
                UpdateState::Installing { .. } => {
                    ui.label(
                        egui::RichText::new("Устанавливаю…")
                            .font(FontId::new(FS_SM, font_semibold()))
                            .color(p.acc),
                    );
                }
                UpdateState::Available { version, asset_url, .. } => {
                    let ic = if asset_url.is_some() {
                        Ic::Download
                    } else {
                        Ic::Link
                    };
                    if compact_primary_btn(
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
                        "Проверить обновления",
                        Some(Ic::Refresh),
                        false,
                    )
                    .clicked()
                    {
                        UPDATER.start_check_manual();
                    }
                }
            }
            if secondary_btn(ui, p, atlas, "Релизы", Some(Ic::Link), false).clicked() {
                open_url(RELEASES_PAGE);
            }
        });
    }

    fn draw_stats_section(&mut self, ui: &mut Ui, p: &Palette, nav: &mut NavState) {
        let cur_rev = STATS.revision();
        if cur_rev != self.stats_rev {
            self.stats_cache = STATS.snapshot(5);
            self.stats_rev = cur_rev;
        }
        let snap = self.stats_cache.clone();

        ui.add_space(18.0);
        settings_section_divider(ui, p);
        ui.add_space(18.0);

        let (hdr_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
        ui.painter().text(
            Pos2::new(hdr_r.left(), hdr_r.center().y),
            Align2::LEFT_CENTER,
            "Статистика",
            FontId::new(FS_TITLE - 2.0, font_semibold()),
            p.txt,
        );
        if snap.total_plays > 0 || snap.total_listened_ms >= 60_000 {
            let now = now_ms();
            let confirming = now < self.stats_reset_confirm_until;
            let btn_w = if confirming { 126.0 } else { 72.0 };
            let reset_r = Rect::from_min_size(
                Pos2::new(hdr_r.right() - btn_w, hdr_r.top()),
                Vec2::new(btn_w, 24.0),
            );
            let reset_resp = ui
                .interact(reset_r, Id::new("stats_reset_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            ui.painter().text(
                Pos2::new(reset_r.right(), reset_r.center().y),
                Align2::RIGHT_CENTER,
                if confirming { "Точно сбросить?" } else { "Сбросить" },
                FontId::new(FS_SM, if confirming { font_semibold() } else { font_medium() }),
                if confirming || reset_resp.hovered() { p.critical } else { sub_ink(p) },
            );
            if reset_resp.clicked() {
                if confirming {
                    self.stats_reset_confirm_until = 0;
                    STATS.reset();
                    self.stats_rev = 0;
                    toast_short("Статистика сброшена");
                } else {
                    self.stats_reset_confirm_until = now + 3500;
                }
            }
        }
        ui.add_space(10.0);

        // Три ключевые метрики — чистая типографика без лишних коробок
        let total_min = snap.total_listened_ms / 60_000;
        let listened_txt = fmt_listened_short(snap.total_listened_ms);
        let metrics = [
            (snap.launches.to_string(), "Запусков", None),
            (listened_txt, "Прослушано", Some(format!("{total_min} мин всего"))),
            (snap.total_plays.to_string(), "Включений", None),
        ];
        let (strip_r, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::hover());
        let col_w = strip_r.width() / 3.0;
        for (i, (val, label, tip)) in metrics.iter().enumerate() {
            let cr = Rect::from_min_size(
                Pos2::new(strip_r.left() + col_w * i as f32, strip_r.top()),
                Vec2::new(col_w, strip_r.height()),
            );
            if let Some(tip_text) = tip {
                let _ = ui
                    .interact(cr, Id::new(("stats_metric", i)), Sense::hover())
                    .on_hover_text(tip_text);
            }
            text_trunc(
                ui.painter(),
                Pos2::new(cr.left(), cr.top() + 15.0),
                Align2::LEFT_CENTER,
                val,
                FontId::new(22.0, font_bold()),
                p.txt,
                (col_w - 12.0).max(40.0),
            );
            text_trunc(
                ui.painter(),
                Pos2::new(cr.left(), cr.top() + 38.0),
                Align2::LEFT_CENTER,
                label,
                FontId::new(FS_SM, FontFamily::Proportional),
                sub_ink(p),
                (col_w - 12.0).max(40.0),
            );
        }

        if snap.top_tracks.is_empty() && snap.top_artists.is_empty() {
            return;
        }

        ui.add_space(16.0);
        let draw_top_tracks = |ui: &mut Ui, nav: &mut NavState| {
            ui.label(
                egui::RichText::new("Топ-5 треков")
                    .font(FontId::new(FS_SM, font_semibold()))
                    .color(sub_ink(p)),
            );
            ui.add_space(6.0);
            for (idx, tr) in snap.top_tracks.iter().enumerate() {
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
                let mins = tr.listened_ms / 60_000;
                let tip = if mins > 0 {
                    format!("{} · {} мин", plays_label(tr.plays), mins)
                } else {
                    plays_label(tr.plays)
                };
                let resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tip);
                if resp.hovered() {
                    let hi = Rect::from_min_max(
                        Pos2::new(r.left() - 6.0, r.top() + 1.0),
                        Pos2::new(r.right() + 6.0, r.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(
                        hi,
                        CornerRadius::same(R_SM as u8),
                        with_alpha(p.txt, if p.dark { 0.04 } else { 0.035 }),
                    );
                }
                let cnt_txt = tr.plays.to_string();
                let cnt_w = ui
                    .painter()
                    .layout_no_wrap(cnt_txt.clone(), FontId::new(FS_SM, font_medium()), sub_ink(p))
                    .size()
                    .x;
                ui.painter().text(
                    Pos2::new(r.left(), r.center().y),
                    Align2::LEFT_CENTER,
                    format!("{}", idx + 1),
                    FontId::new(FS_SM, font_medium()),
                    sub_ink(p),
                );
                let tx = r.left() + 20.0;
                let max_tw = (r.right() - cnt_w - 10.0 - tx).max(30.0);
                let has_art = !tr.artists.trim().is_empty();
                text_trunc(
                    ui.painter(),
                    Pos2::new(tx, r.center().y - if has_art { 8.0 } else { 0.0 }),
                    Align2::LEFT_CENTER,
                    &tr.title,
                    FontId::new(FS_BODY, font_medium()),
                    p.txt,
                    max_tw,
                );
                if has_art {
                    text_trunc(
                        ui.painter(),
                        Pos2::new(tx, r.center().y + 9.0),
                        Align2::LEFT_CENTER,
                        &tr.artists,
                        FontId::new(FS_SM, FontFamily::Proportional),
                        sub_ink(p),
                        max_tw,
                    );
                }
                ui.painter().text(
                    Pos2::new(r.right(), r.center().y),
                    Align2::RIGHT_CENTER,
                    &cnt_txt,
                    FontId::new(FS_SM, font_medium()),
                    sub_ink(p),
                );
                if resp.clicked() {
                    let q = if has_art {
                        format!("{} {}", tr.artists, tr.title)
                    } else {
                        tr.title.clone()
                    };
                    nav.go(Screen::Search { query: q, service: None });
                }
            }
        };

        let draw_top_artists = |ui: &mut Ui, nav: &mut NavState| {
            ui.label(
                egui::RichText::new("Топ-5 исполнителей")
                    .font(FontId::new(FS_SM, font_semibold()))
                    .color(sub_ink(p)),
            );
            ui.add_space(6.0);
            for (idx, ar) in snap.top_artists.iter().enumerate() {
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                let mins = ar.listened_ms / 60_000;
                let tip = if mins > 0 {
                    format!("{} · {} мин", plays_label(ar.plays), mins)
                } else {
                    plays_label(ar.plays)
                };
                let resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tip);
                if resp.hovered() {
                    let hi = Rect::from_min_max(
                        Pos2::new(r.left() - 6.0, r.top() + 1.0),
                        Pos2::new(r.right() + 6.0, r.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(
                        hi,
                        CornerRadius::same(R_SM as u8),
                        with_alpha(p.txt, if p.dark { 0.04 } else { 0.035 }),
                    );
                }
                let cnt_txt = ar.plays.to_string();
                let cnt_w = ui
                    .painter()
                    .layout_no_wrap(cnt_txt.clone(), FontId::new(FS_SM, font_medium()), sub_ink(p))
                    .size()
                    .x;
                ui.painter().text(
                    Pos2::new(r.left(), r.center().y),
                    Align2::LEFT_CENTER,
                    format!("{}", idx + 1),
                    FontId::new(FS_SM, font_medium()),
                    sub_ink(p),
                );
                let tx = r.left() + 20.0;
                let max_tw = (r.right() - cnt_w - 10.0 - tx).max(30.0);
                text_trunc(
                    ui.painter(),
                    Pos2::new(tx, r.center().y),
                    Align2::LEFT_CENTER,
                    &ar.name,
                    FontId::new(FS_BODY, font_medium()),
                    p.txt,
                    max_tw,
                );
                ui.painter().text(
                    Pos2::new(r.right(), r.center().y),
                    Align2::RIGHT_CENTER,
                    &cnt_txt,
                    FontId::new(FS_SM, font_medium()),
                    sub_ink(p),
                );
                if resp.clicked() {
                    nav.go(Screen::Search {
                        query: ar.name.clone(),
                        service: None,
                    });
                }
            }
        };

        let avail = ui.available_width();
        if avail >= 500.0 && !snap.top_tracks.is_empty() && !snap.top_artists.is_empty() {
            let gap = 28.0_f32;
            let half_w = (avail - gap) * 0.5;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(half_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(half_w);
                        draw_top_tracks(ui, nav);
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(half_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(half_w);
                        draw_top_artists(ui, nav);
                    },
                );
            });
        } else {
            if !snap.top_tracks.is_empty() {
                draw_top_tracks(ui, nav);
            }
            if !snap.top_tracks.is_empty() && !snap.top_artists.is_empty() {
                ui.add_space(14.0);
            }
            if !snap.top_artists.is_empty() {
                draw_top_artists(ui, nav);
            }
        }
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

        let row_h = 50.0;
        let (row_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
        let layout = service_row_layout(row_r, can_login && (logged || !always_expand_login));
        let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(layout.actions)
            .layout(egui::Layout::right_to_left(egui::Align::Center)));
        right_ui.spacing_mut().item_spacing.x = 6.0;
        if logged && can_login {
            if secondary_btn(&mut right_ui, p, atlas, "Выйти", None, true).clicked() {
                svc.logout();
                self.clear_service_login_state(&sid);
                SERVICES.bump();
            }
        } else if can_login && !always_expand_login {
            let lbl = if busy || self.device_auth.contains_key(&sid) {
                "Вход…"
            } else {
                "Войти"
            };
            if secondary_btn(&mut right_ui, p, atlas, lbl, None, false).clicked() {
                self.expanded_login = if self.expanded_login.as_deref() == Some(&sid) {
                    None
                } else {
                    Some(sid.clone())
                };
            }
        }
        let pin_tip = if pinned { "Убрать из меню" } else { "Закрепить в меню" };
        if icon_btn(&mut right_ui, p, atlas, Ic::Pin, 32.0, 15.0, pinned,
            Some(if pinned { p.acc } else { sub_ink(p) }), true, Some(pin_tip)).clicked() {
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
        text_trunc(
            ui.painter(),
            Pos2::new(text_x, row_r.center().y - if sub_text.is_empty() { 0.0 } else { 9.0 }),
            Align2::LEFT_CENTER,
            svc.name(),
            FontId::new(FS_BODY, font_medium()),
            p.txt,
            max_text_w,
        );
        if !sub_text.is_empty() {
            text_trunc(
                ui.painter(),
                Pos2::new(text_x, row_r.center().y + 10.0),
                Align2::LEFT_CENTER,
                &sub_text,
                FontId::new(FS_SM, FontFamily::Proportional),
                sub_ink(p),
                max_text_w,
            );
        }

        let show_login =
            !logged && (always_expand_login || self.expanded_login.as_deref() == Some(sid.as_str()));
        if show_login {
            if let Some(d) = desc {
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(with_alpha(p.txt, if p.dark { 0.03 } else { 0.025 }))
                    .stroke(Stroke::new(1.0_f32, with_alpha(p.txt, if p.dark { 0.07 } else { 0.08 })))
                    .corner_radius(CornerRadius::same(R_MD as u8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if !d.help_text.is_empty() {
                            ui.label(
                                egui::RichText::new(d.help_text)
                                    .font(FontId::new(FS_SM, FontFamily::Proportional))
                                    .color(sub_ink(p)),
                            );
                            ui.add_space(10.0);
                        }
                        if let Some(err_msg) = self.login_errors.get(&sid).cloned() {
                            egui::Frame::NONE
                                .fill(with_alpha(p.critical, if p.dark { 0.16 } else { 0.11 }))
                                .stroke(Stroke::new(1.0_f32, with_alpha(p.critical, 0.45)))
                                .corner_radius(CornerRadius::same(R_SM as u8))
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        egui::RichText::new(err_msg)
                                            .font(FontId::new(FS_SM, font_medium()))
                                            .color(p.txt),
                                    );
                                });
                            ui.add_space(10.0);
                        }
                        let has_web = d.web_label.is_some();
                        let mut start_device = false;
                        let mut start_external = false;
                        let mut cancel_device = false;
                        let mut submit_otp: Option<(u64, HashMap<String, String>, String)> = None;

                        if let Some(active) = self.device_auth.get_mut(&sid) {
                            let url = active.prompt.url.clone();
                            let user_code = active.prompt.user_code.clone();
                            let hint = active.prompt.hint.clone();
                            let open_label = active.prompt.open_label.clone();
                            let status = active.status.clone();
                            let qr_modules = active.qr_modules.clone();
                            let need_otp = active.need_otp.clone();
                            let otp_error = active.otp_error.clone();
                            let otp_busy = active.otp_busy;
                            let gen = active.gen;

                            ui.horizontal_top(|ui| {
                                if let Some((dim, ref mods)) = qr_modules {
                                    let qr_sz = 148.0_f32;
                                    let (qr_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(qr_sz), Sense::hover());
                                    paint_qr_code(ui.painter(), qr_r, dim, mods);
                                    ui.add_space(12.0);
                                }
                                ui.vertical(|ui| {
                                    if let Some(ref code) = user_code {
                                        ui.horizontal(|ui| {
                                            egui::Frame::NONE
                                                .fill(with_alpha(p.txt, if p.dark { 0.09 } else { 0.07 }))
                                                .stroke(Stroke::new(1.0_f32, with_alpha(p.acc, 0.45)))
                                                .corner_radius(CornerRadius::same(R_SM as u8))
                                                .inner_margin(egui::Margin::symmetric(12, 6))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        egui::RichText::new(code)
                                                            .font(FontId::new(20.0, font_bold()))
                                                            .color(p.txt),
                                                    );
                                                });
                                            if secondary_btn(ui, p, atlas, "Копировать", None, false).clicked() {
                                                if copy_to_clipboard(code) {
                                                    toast_short("Код скопирован");
                                                } else {
                                                    crate::core::toast_error("Не удалось скопировать в буфер обмена");
                                                }
                                            }
                                        });
                                        ui.add_space(8.0);
                                    }
                                    ui.label(
                                        egui::RichText::new(&hint)
                                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                                            .color(sub_ink(p)),
                                    );
                                    ui.add_space(8.0);

                                    if let Some(ref otp_prompt) = need_otp {
                                        let fill = with_alpha(p.txt, if p.dark { 0.08 } else { 0.05 });
                                        let fid = ui.make_persistent_id(("qr_otp", &sid));
                                        let focused = ui.memory(|m| m.has_focus(fid));
                                        let bd = if focused {
                                            Stroke::new(1.0_f32, with_alpha(p.acc, 0.8))
                                        } else {
                                            Stroke::new(1.0_f32, with_alpha(p.acc, 0.4))
                                        };
                                        let mut enter_pressed = false;
                                        ui.horizontal(|ui| {
                                            let fr = egui::Frame::NONE
                                                .fill(fill)
                                                .stroke(bd)
                                                .corner_radius(CornerRadius::same(R_SM as u8))
                                                .inner_margin(egui::Margin::symmetric(10, 6))
                                                .show(ui, |ui| {
                                                    ui.add_sized(
                                                        Vec2::new(160.0, 20.0),
                                                        TextEdit::singleline(&mut active.otp_input)
                                                            .id(fid)
                                                            .frame(false)
                                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                                            .hint_text(otp_prompt.as_str()),
                                                    )
                                                });
                                            if (fr.inner.lost_focus() || fr.inner.has_focus())
                                                && ui.input(|i| i.key_pressed(Key::Enter))
                                            {
                                                enter_pressed = true;
                                            }
                                            let btn_clicked = ui
                                                .add_enabled_ui(!otp_busy, |ui| {
                                                    compact_primary_btn(
                                                        ui,
                                                        p,
                                                        atlas,
                                                        if otp_busy { "Проверяю…" } else { "Подтвердить" },
                                                        None,
                                                    )
                                                })
                                                .inner
                                                .clicked();
                                            if (btn_clicked || enter_pressed)
                                                && !otp_busy
                                                && !active.otp_input.trim().is_empty()
                                            {
                                                active.otp_busy = true;
                                                active.otp_error = None;
                                                submit_otp = Some((
                                                    gen,
                                                    active.prompt.state.clone(),
                                                    active.otp_input.trim().to_string(),
                                                ));
                                            }
                                        });
                                        if let Some(ref oerr) = otp_error {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(oerr)
                                                    .font(FontId::new(FS_SM, font_medium()))
                                                    .color(p.critical),
                                            );
                                        }
                                        ui.add_space(8.0);
                                    }

                                    ui.horizontal_wrapped(|ui| {
                                        if !open_label.is_empty() {
                                            if compact_primary_btn(ui, p, atlas, &open_label, Some(Ic::Link)).clicked() {
                                                if let Some(ref code) = user_code {
                                                    let _ = copy_to_clipboard(code);
                                                }
                                                open_url(&url);
                                            }
                                        } else if secondary_btn(ui, p, atlas, "Обновить QR", Some(Ic::Refresh), false).clicked() {
                                            start_device = true;
                                        }
                                        if let Some(sec_lbl) = d.secondary_web_label {
                                            if secondary_btn(ui, p, atlas, sec_lbl, Some(Ic::Link), false).clicked() {
                                                cancel_device = true;
                                                start_external = true;
                                            }
                                        }
                                        if secondary_btn(ui, p, atlas, "Отмена", None, false).clicked() {
                                            cancel_device = true;
                                        }
                                    });
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(&status)
                                            .font(FontId::new(FS_SM, font_medium()))
                                            .color(p.acc),
                                    );
                                });
                            });
                        } else if let Some(w_lbl) = d.web_label {
                            ui.horizontal_wrapped(|ui| {
                                let primary_resp = ui
                                    .add_enabled_ui(!busy, |ui| {
                                        compact_primary_btn(
                                            ui,
                                            p,
                                            atlas,
                                            if busy { "Подготовка входа…" } else { w_lbl },
                                            Some(if d.uses_device_auth { Ic::Shield } else { Ic::Link }),
                                        )
                                    })
                                    .inner;
                                if primary_resp.clicked() {
                                    if d.uses_device_auth {
                                        start_device = true;
                                    } else {
                                        start_external = true;
                                    }
                                }
                                if let Some(sec_lbl) = d.secondary_web_label {
                                    let sec_resp = ui
                                        .add_enabled_ui(!busy, |ui| {
                                            secondary_btn(ui, p, atlas, sec_lbl, Some(Ic::Link), false)
                                        })
                                        .inner;
                                    if sec_resp.clicked() {
                                        start_external = true;
                                    }
                                }
                            });
                        }

                        if let Some((gen, state, code)) = submit_otp {
                            let svc_c = svc.clone();
                            let inc = self.login_incoming.clone();
                            let sid_c = sid.clone();
                            let ctx_c = ui.ctx().clone();
                            RUNTIME.spawn(async move {
                                let r = svc_c
                                    .submit_device_code(&state, &code)
                                    .await
                                    .map_err(|e| e.to_string());
                                inc.lock().push(LoginAsyncResult::DeviceOtpDone {
                                    service_id: sid_c,
                                    gen,
                                    res: r,
                                });
                                ctx_c.request_repaint();
                            });
                        }
                        if cancel_device {
                            self.device_auth.remove(&sid);
                            self.busy_logins.insert(sid.clone(), false);
                        }
                        if start_device {
                            self.device_auth.remove(&sid);
                            self.login_errors.remove(&sid);
                            self.busy_logins.insert(sid.clone(), true);
                            self.device_gen = self.device_gen.wrapping_add(1);
                            let gen = self.device_gen;
                            let svc_c = svc.clone();
                            let inc = self.login_incoming.clone();
                            let sid_c = sid.clone();
                            let ctx_c = ui.ctx().clone();
                            RUNTIME.spawn(async move {
                                let r = svc_c
                                    .start_device_login()
                                    .await
                                    .map_err(|e| e.to_string());
                                inc.lock().push(LoginAsyncResult::DeviceStarted {
                                    service_id: sid_c,
                                    gen,
                                    res: r,
                                });
                                ctx_c.request_repaint();
                            });
                        } else if start_external {
                            self.login_errors.remove(&sid);
                            self.busy_logins.insert(sid.clone(), true);
                            let svc_c = svc.clone();
                            let inc = self.login_incoming.clone();
                            let sid_c = sid.clone();
                            let ctx_c = ui.ctx().clone();
                            RUNTIME.spawn(async move {
                                let r = svc_c
                                    .external_login_url()
                                    .await
                                    .map_err(|e| e.to_string());
                                inc.lock().push(LoginAsyncResult::ExternalUrl {
                                    service_id: sid_c,
                                    res: r,
                                });
                                ctx_c.request_repaint();
                            });
                        }
                        if !d.variants.is_empty() {
                            let force_open = !has_web || self.cred_step.contains_key(&sid);
                            let mut manual_open = force_open || self.manual_login_open.contains(&sid);
                            if has_web && !force_open {
                                ui.add_space(8.0);
                                let (tog_r, tog_resp) = ui.allocate_exact_size(
                                    Vec2::new(190.0, 26.0),
                                    Sense::click(),
                                );
                                let tog_resp = tog_resp.on_hover_cursor(CursorIcon::PointingHand);
                                let tc = if tog_resp.hovered() { p.txt } else { sub_ink(p) };
                                let lbl = if manual_open {
                                    "Скрыть ручной ввод"
                                } else {
                                    "Ввести данные вручную"
                                };
                                let g = ui.painter().layout_no_wrap(
                                    lbl.to_string(),
                                    FontId::new(FS_SM, font_medium()),
                                    tc,
                                );
                                ui.painter().text(
                                    Pos2::new(tog_r.left(), tog_r.center().y),
                                    Align2::LEFT_CENTER,
                                    lbl,
                                    FontId::new(FS_SM, font_medium()),
                                    tc,
                                );
                                atlas.paint_icon(
                                    ui.ctx(),
                                    ui.painter(),
                                    Pos2::new(tog_r.left() + g.size().x + 12.0, tog_r.center().y),
                                    12.0,
                                    if manual_open { Ic::ChevronUp } else { Ic::ChevronDown },
                                    tc,
                                );
                                if tog_resp.clicked() {
                                    if manual_open {
                                        self.manual_login_open.remove(&sid);
                                    } else {
                                        self.manual_login_open.insert(sid.clone());
                                    }
                                    manual_open = !manual_open;
                                }
                            }
                            if manual_open {
                                ui.add_space(8.0);
                                let var_idx = self.cred_variant.entry(sid.clone()).or_insert(0);
                                let mut switched = false;
                                if d.variants.len() > 1 {
                                    let opts: Vec<(usize, &str)> = d
                                        .variants
                                        .iter()
                                        .enumerate()
                                        .map(|(i, v)| (i, v.label))
                                        .collect();
                                    if settings_seg(ui, p, &opts, var_idx) {
                                        switched = true;
                                    }
                                    ui.add_space(8.0);
                                }
                                let vi = (*var_idx).min(d.variants.len() - 1);
                                if switched {
                                    self.cred_step.remove(&sid);
                                    self.cred_step_val.remove(&sid);
                                }
                                let variant = &d.variants[vi];
                                let cur_step = self.cred_step.get(&sid).cloned();

                                let fill = with_alpha(p.txt, if p.dark { 0.07 } else { 0.05 });
                                let mut submit_enter = false;
                                match cur_step {
                                    None => {
                                        for field in &variant.fields {
                                            let entry = self
                                                .cred_fields
                                                .entry((sid.clone(), field.id.to_string()))
                                                .or_default();
                                            let fid = ui.make_persistent_id(("cred", &sid, field.id));
                                            let focused = ui.memory(|m| m.has_focus(fid));
                                            let bd = if focused {
                                                Stroke::new(1.0_f32, with_alpha(p.acc, 0.75))
                                            } else {
                                                Stroke::new(1.0_f32, with_alpha(p.txt, 0.08))
                                            };
                                            let fr = egui::Frame::NONE
                                                .fill(fill)
                                                .stroke(bd)
                                                .corner_radius(CornerRadius::same(R_SM as u8))
                                                .inner_margin(egui::Margin::symmetric(10, 6))
                                                .show(ui, |ui| {
                                                    ui.add_sized(
                                                        Vec2::new(ui.available_width(), 20.0),
                                                        TextEdit::singleline(entry)
                                                            .id(fid)
                                                            .frame(false)
                                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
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
                                                sub_ink(p),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        let val = self.cred_step_val.entry(sid.clone()).or_default();
                                        let fid = ui.make_persistent_id(("captcha", &sid));
                                        let focused = ui.memory(|m| m.has_focus(fid));
                                        let bd = if focused {
                                            Stroke::new(1.0_f32, with_alpha(p.acc, 0.75))
                                        } else {
                                            Stroke::new(1.0_f32, with_alpha(p.txt, 0.08))
                                        };
                                        let fr = egui::Frame::NONE
                                            .fill(fill)
                                            .stroke(bd)
                                            .corner_radius(CornerRadius::same(R_SM as u8))
                                            .inner_margin(egui::Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    Vec2::new(ui.available_width(), 20.0),
                                                    TextEdit::singleline(val)
                                                        .id(fid)
                                                        .frame(false)
                                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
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
                                        let fid = ui.make_persistent_id(("twofa", &sid));
                                        let focused = ui.memory(|m| m.has_focus(fid));
                                        let bd = if focused {
                                            Stroke::new(1.0_f32, with_alpha(p.acc, 0.75))
                                        } else {
                                            Stroke::new(1.0_f32, with_alpha(p.txt, 0.08))
                                        };
                                        let fr = egui::Frame::NONE
                                            .fill(fill)
                                            .stroke(bd)
                                            .corner_radius(CornerRadius::same(R_SM as u8))
                                            .inner_margin(egui::Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    Vec2::new(ui.available_width(), 20.0),
                                                    TextEdit::singleline(val)
                                                        .id(fid)
                                                        .frame(false)
                                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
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
                                let has_step = self.cred_step.contains_key(&sid);
                                let mut clicked = false;
                                let mut cancel_step = false;
                                ui.horizontal(|ui| {
                                    clicked = if has_web {
                                        secondary_btn(ui, p, atlas, btn_lbl, None, false).clicked()
                                    } else {
                                        compact_primary_btn(ui, p, atlas, btn_lbl, None).clicked()
                                    };
                                    if has_step && !busy
                                        && secondary_btn(ui, p, atlas, "Назад", None, false).clicked() {
                                            cancel_step = true;
                                        }
                                });
                                if cancel_step {
                                    self.cred_step.remove(&sid);
                                    self.cred_step_val.remove(&sid);
                                    self.login_errors.remove(&sid);
                                }
                                if (clicked || submit_enter) && !busy {
                                    self.login_errors.remove(&sid);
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
                                            args.insert("code".into(), v.trim().to_string());
                                        }
                                        Some(LoginStep::Captcha { state, .. }) => {
                                            args = state.clone();
                                            let v = self
                                                .cred_step_val
                                                .get(&sid)
                                                .cloned()
                                                .unwrap_or_default();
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
                            }
                        }
                    });
                ui.add_space(6.0);
            }
        }
    }

    /// Плавающая панель 10-полосного эквалайзера над PlayerBar с импортом Murglar.
    pub fn draw_eq_sheet(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        nav: &mut NavState,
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
        let over = match self.eq_over_cache {
            Some((c_amps, c_pre, c_over))
                if c_amps == amps && (c_pre - preamp).abs() < 1e-4 =>
            {
                c_over
            }
            _ => {
                let v = eq_over_db(&amps, preamp);
                self.eq_over_cache = Some((amps, preamp, v));
                v
            }
        };

        let panel_w = (win_rect.width() - 24.0).clamp(320.0, 740.0);
        let narrow = panel_w < 680.0;
        let warn_h: f32 = if on && over >= 1.0 { 24.0 } else { 0.0 };
        let max_panel_h: f32 = (win_rect.height() - 126.0).max(196.0);
        let desired_sliders_h: f32 = if narrow { 356.0 } else { 250.0 };
        let panel_h = (84.0_f32 + warn_h + desired_sliders_h).min(max_panel_h);
        let sliders_h = (panel_h - 84.0 - warn_h).max(112.0);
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

                let panel_bg = lerp_c(p.bg, with_alpha(p.card2, 1.0), 0.96);
                let panel_cr = CornerRadius::same(R_LG as u8);
                ui.painter()
                    .add(Shape::from(p.popup_shadow().as_shape(panel_rect, panel_cr)));
                ui.painter().rect(
                    panel_rect,
                    panel_cr,
                    panel_bg,
                    p.popup_stroke(),
                    egui::StrokeKind::Inside,
                );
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
                    let base_d = if p.dark { p.card } else { p.chip };
                    let dbg = if self.eq_menu_open {
                        lerp_c(base_d, p.acc, 0.12)
                    } else if dresp.hovered() {
                        lerp_c(base_d, p.txt, 0.05)
                    } else {
                        base_d
                    };
                    ui.painter().rect(
                        dr,
                        CornerRadius::same(R_MD as u8),
                        dbg,
                        if p.dark {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0_f32, with_alpha(p.txt, 0.07))
                        },
                        egui::StrokeKind::Inside,
                    );
                    text_trunc(
                        ui.painter(),
                        Pos2::new(dr.left() + 14.0, dr.center().y),
                        Align2::LEFT_CENTER,
                        preset_label(&preset),
                        FontId::new(FS_BODY, font_semibold()),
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
                    let kc = Pos2::new(kx, sw.center().y);
                    if !p.dark {
                        ui.painter().add(Shape::from(
                            Shadow {
                                offset: [0, 1],
                                blur: 3,
                                spread: 0,
                                color: Color32::from_black_alpha(if on { 18 } else { 28 }),
                            }
                            .as_shape(Rect::from_center_size(kc, Vec2::splat(17.0)), CornerRadius::same(9)),
                        ));
                    }
                    ui.painter().circle_filled(
                        kc,
                        8.5,
                        if on { p.acc_ink } else { Color32::WHITE },
                    );
                    if !p.dark && !on {
                        ui.painter().circle_stroke(
                            kc,
                            8.5,
                            Stroke::new(0.5_f32, with_alpha(Color32::BLACK, 0.12)),
                        );
                    }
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
                        .font(FontId::new(FS_SM, font_medium()))
                        .color(p.warn),
                    );
                }

                child.add_space(12.0);
                let alpha = if on { 1.0 } else { 0.48 };
                if narrow {
                    let row_h = ((sliders_h - 16.0) * 0.5).clamp(84.0, 168.0);
                    self.draw_eq_row(&mut child, 0..6, row_h, preamp, &amps, alpha, p);
                    child.add_space(12.0);
                    self.draw_eq_row(&mut child, 6..11, row_h, preamp, &amps, alpha, p);
                } else {
                    let row_h = (sliders_h - 4.0).clamp(112.0, 246.0);
                    self.draw_eq_row(&mut child, 0..11, row_h, preamp, &amps, alpha, p);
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
                        .stroke(p.popup_stroke())
                        .shadow(p.popup_shadow())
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
                                                FS_BODY,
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
    ) {
        let count = range.len() as f32;
        let col_w = (ui.available_width() / count).floor().max(36.0);
        let top_col = lerp_c(p.acc, p.c2, 0.5);
        let knob_col = if p.dark { Color32::WHITE } else { p.txt };

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for i in range {
                let (label, val, reset) = if i == 0 {
                    ("Усил.".to_string(), preamp, VLC_UNITY_PREAMP)
                } else {
                    let hz = FREQS[i - 1];
                    let lbl = if hz >= 1000.0 {
                        format!("{} кГц", (hz / 1000.0).round() as i32)
                    } else {
                        format!("{} Гц", hz.round() as i32)
                    };
                    (lbl, amps[i - 1], 0.0)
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
                    FontId::new(FS_SM, font_semibold()),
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

                // Перетаскивание / клик / двойной клик (сброс); обновляем только при реальном изменении значения
                if resp.double_clicked() {
                    if (val - reset).abs() > 0.01 {
                        if i == 0 {
                            PLAYER.set_eq_preamp(reset);
                        } else {
                            PLAYER.set_eq_band(i - 1, reset);
                        }
                    }
                } else if resp.dragged() || resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let nf = (1.0 - (pos.y - track_top) / track_h).clamp(0.0, 1.0);
                        let nv = (nf * 40.0 - 20.0).round().clamp(-20.0, 20.0);
                        let now = now_ms();
                        let (prev_t, prev_v) = self.eq_last_click[i];
                        if resp.clicked() && now - prev_t < 320 && (nv - prev_v).abs() <= 2.0 {
                            if (val - reset).abs() > 0.01 {
                                if i == 0 {
                                    PLAYER.set_eq_preamp(reset);
                                } else {
                                    PLAYER.set_eq_band(i - 1, reset);
                                }
                            }
                        } else {
                            if resp.clicked() {
                                self.eq_last_click[i] = (now, nv);
                            }
                            if (nv - val).abs() > 0.01 {
                                if i == 0 {
                                    PLAYER.set_eq_preamp(nv);
                                } else {
                                    PLAYER.set_eq_band(i - 1, nv);
                                }
                            }
                        }
                    }
                }

                // Нижняя подпись частоты
                painter.text(
                    Pos2::new(col_rect.center().x, col_rect.bottom() - 8.0),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::new(FS_SM, FontFamily::Proportional),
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


fn sub_ink(p: &Palette) -> Color32 {
    let base = if p.dark { 0.56 } else { 0.62 };
    with_alpha(p.txt, base + 0.10 * p.contrast01())
}

fn fmt_listened_short(ms: u64) -> String {
    let mins = ms / 60_000;
    if mins < 60 {
        format!("{mins} мин")
    } else {
        let h = mins / 60;
        let m = mins % 60;
        if m == 0 {
            format!("{h} ч")
        } else {
            format!("{h} ч {m} мин")
        }
    }
}

fn plays_label(n: u64) -> String {
    let m100 = n % 100;
    let m10 = n % 10;
    let word = if (11..=14).contains(&m100) {
        "раз"
    } else if (2..=4).contains(&m10) {
        "раза"
    } else {
        "раз"
    };
    format!("{n} {word}")
}

struct ServiceRowLayout { text: Rect, actions: Rect }

fn service_row_layout(row: Rect, login: bool) -> ServiceRowLayout {
    let action_w = if login {
        116.0_f32.min((row.width() - 70.0).max(32.0))
    } else {
        32.0
    };
    let actions = Rect::from_min_max(Pos2::new(row.right() - action_w, row.top()), row.max);
    ServiceRowLayout {
        text: Rect::from_min_max(row.min, Pos2::new((actions.left() - 10.0).max(row.left()), row.bottom())),
        actions,
    }
}

fn settings_section_divider(ui: &mut Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [r.left_center(), r.right_center()],
        Stroke::new(1.0_f32, with_alpha(p.txt, if p.dark { 0.07 } else { 0.08 })),
    );
}

fn settings_section_header(ui: &mut Ui, p: &Palette, title: &str, with_divider: bool) {
    if with_divider {
        ui.add_space(18.0);
        settings_section_divider(ui, p);
        ui.add_space(18.0);
    }
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
    ui.painter().text(
        Pos2::new(r.left(), r.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::new(FS_TITLE - 2.0, font_semibold()),
        p.txt,
    );
    ui.add_space(6.0);
}

fn settings_row_divider(ui: &mut Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 7.0), Sense::hover());
    ui.painter().line_segment(
        [r.left_center(), r.right_center()],
        Stroke::new(0.5_f32, with_alpha(p.txt, if p.dark { 0.06 } else { 0.07 })),
    );
}

fn setting_row_inner(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    subtitle: Option<&str>,
    muted_label: bool,
    right_w: f32,
    add_right: impl FnOnce(&mut Ui),
) {
    let avail_w = ui.available_width();
    let rw = right_w.min((avail_w * 0.68).max(80.0));
    let lbl_max = (avail_w - rw - 14.0).max(40.0);
    let sub_col = sub_ink(p);
    let sub_galley = subtitle.map(|s| {
        ui.painter()
            .layout(s.to_string(), FontId::new(FS_SM, FontFamily::Proportional), sub_col, lbl_max)
    });
    let h = if let Some(ref g) = sub_galley {
        (28.0 + g.size().y + 10.0).max(52.0)
    } else {
        42.0
    };
    let (row, _) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::hover());
    let lbl_font = FontId::new(FS_BODY, if muted_label { FontFamily::Proportional } else { font_medium() });
    let lbl_col = if muted_label { sub_col } else { p.txt };
    if let Some(galley) = sub_galley {
        let block_h = 18.0 + 3.0 + galley.size().y;
        let top = row.center().y - block_h * 0.5;
        text_trunc(
            ui.painter(),
            Pos2::new(row.left(), top + 9.0),
            Align2::LEFT_CENTER,
            label,
            lbl_font,
            lbl_col,
            lbl_max,
        );
        ui.painter()
            .galley(Pos2::new(row.left(), top + 21.0), galley, sub_col);
    } else {
        text_trunc(
            ui.painter(),
            Pos2::new(row.left(), row.center().y),
            Align2::LEFT_CENTER,
            label,
            lbl_font,
            lbl_col,
            lbl_max,
        );
    }
    let right_rect = Rect::from_min_max(Pos2::new(row.right() - rw, row.top()), row.max);
    let mut right_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(right_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right_ui.spacing_mut().item_spacing.x = 6.0;
    add_right(&mut right_ui);
}

fn setting_row_sub(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    subtitle: Option<&str>,
    right_w: f32,
    add_right: impl FnOnce(&mut Ui),
) {
    setting_row_inner(ui, p, label, subtitle, false, right_w, add_right);
}

fn settings_seg_width<T>(ui: &Ui, p: &Palette, options: &[(T, &str)]) -> f32 {
    let pad_x = 12.0_f32;
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let bold = FontId::new(FS_BODY, font_semibold());
    let sum: f32 = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), bold.clone(), p.txt)
                .size()
                .x
                + pad_x * 2.0
        })
        .sum();
    sum + gap * (options.len().saturating_sub(1) as f32) + pad * 2.0
}

/// Спокойный сегментный контрол настроек: активная вкладка выделяется приподнятой поверхностью,
/// без ослепляющей белой заливки в Mono-теме.
fn settings_seg<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    options: &[(T, &str)],
    selected: &mut T,
) -> bool {
    let mut changed = false;
    let h = 26.0_f32;
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let outer_h = h + pad * 2.0; // ровно 32px
    let pad_x = 12.0_f32;
    let bold = FontId::new(FS_BODY, font_semibold());
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), bold.clone(), p.txt)
                .size()
                .x
                + pad_x * 2.0
        })
        .collect();
    let total_w = widths.iter().sum::<f32>()
        + gap * (options.len().saturating_sub(1) as f32)
        + pad * 2.0;
    let control_id = ui.next_auto_id();
    let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, outer_h), Sense::hover());
    ui.painter().rect_filled(
        outer,
        CornerRadius::same(R_BTN as u8),
        with_alpha(p.txt, if p.dark { 0.06 } else { 0.055 }),
    );
    let mut x = outer.left() + pad;
    let y = outer.top() + pad;
    for (idx, &(val, label)) in options.iter().enumerate() {
        let w = widths[idx];
        let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
        let on = *selected == val;
        let resp = ui
            .interact(rect, control_id.with(("sseg", idx)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if on {
            let active_bg = if p.dark {
                with_alpha(p.txt, 0.14)
            } else {
                p.card
            };
            if !p.dark {
                ui.painter().add(Shape::from(
                    Shadow {
                        offset: [0, 1],
                        blur: 3,
                        spread: 0,
                        color: Color32::from_black_alpha(18),
                    }
                    .as_shape(rect, CornerRadius::same(7)),
                ));
            }
            ui.painter()
                .rect_filled(rect, CornerRadius::same(7), active_bg);
            if !p.dark {
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(7),
                    Stroke::new(0.5_f32, with_alpha(p.txt, 0.09)),
                    egui::StrokeKind::Inside,
                );
            }
        } else if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(7),
                with_alpha(p.txt, if p.dark { 0.05 } else { 0.04 }),
            );
        }
        let tc = if on || resp.hovered() {
            p.txt
        } else {
            sub_ink(p)
        };
        let font = FontId::new(FS_BODY, if on { font_semibold() } else { font_medium() });
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, tc);
        if resp.clicked() && !on {
            *selected = val;
            changed = true;
        }
        x += w + gap;
    }
    changed
}

fn seg_setting_row<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    options: &[(T, &str)],
    selected: &mut T,
) -> bool {
    let sw = settings_seg_width(ui, p, options);
    let lbl_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::new(FS_BODY, font_medium()), p.txt)
        .size()
        .x;
    if ui.available_width() >= sw + lbl_w + 18.0 {
        let mut changed = false;
        setting_row_sub(ui, p, label, None, sw, |ui| {
            changed = settings_seg(ui, p, options, selected);
        });
        changed
    } else {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(label)
                .font(FontId::new(FS_BODY, font_medium()))
                .color(p.txt),
        );
        ui.add_space(4.0);
        settings_seg(ui, p, options, selected)
    }
}

/// 4-позиционный слайдер в стиле тумблеров Melos (та же капсула 22px, круглый бегунок 8px и акценты).
fn step_slider_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    labels: &[&str; 4],
    val: &mut u8,
) -> bool {
    let cur = (*val).min(3);
    let pill_w = 94.0_f32;
    let pill_h = 22.0_f32;
    let pill_r = pill_h * 0.5;
    let lbl_slot_w = 64.0_f32;
    let right_w = lbl_slot_w + 10.0 + pill_w;
    let mut changed = false;

    let draw_slider = |ui: &mut Ui, val: &mut u8, changed: &mut bool| {
        let id = ui.make_persistent_id(("step_slider", label));
        let (hit_r, resp) = ui.allocate_exact_size(Vec2::new(pill_w, 30.0), Sense::click_and_drag());
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        let pill = Rect::from_center_size(hit_r.center(), Vec2::new(pill_w, pill_h));
        let x0 = pill.left() + pill_r;
        let x1 = pill.right() - pill_r;
        let cy = pill.center().y;
        let span = (x1 - x0).max(1.0);

        if resp.clicked() || resp.dragged() {
            if let Some(ptr) = resp.interact_pointer_pos() {
                let raw = ((ptr.x - x0) / span).clamp(0.0, 1.0);
                let next = (raw * 3.0).round().clamp(0.0, 3.0) as u8;
                if next != *val {
                    *val = next;
                    *changed = true;
                }
            }
        }

        let target_t = (*val).min(3) as f32 / 3.0;
        let t = ui
            .ctx()
            .animate_value_with_time(id, target_t, 0.14)
            .clamp(0.0, 1.0);
        let active = resp.hovered() || resp.dragged();
        let tx = x0 + span * t;
        let painter = ui.painter();
        let cr = CornerRadius::same(pill_r.round() as u8);

        // Базовая капсула (в точности как у неактивного тумблера switch_row)
        let base_alpha = if p.dark {
            if active { 0.21 } else { 0.16 }
        } else if active {
            0.18
        } else {
            0.14
        };
        painter.rect_filled(pill, cr, with_alpha(p.txt, base_alpha));

        // Акцентная заливка внутри капсулы, тянущаяся за бегунком (на позиции 3 совпадает с включённым тумблером)
        let fill_a = (t * 4.0).clamp(0.0, 1.0);
        if fill_a > 0.004 {
            let fill_r = Rect::from_min_max(
                pill.min,
                Pos2::new((tx + pill_r).min(pill.right()), pill.max.y),
            );
            painter.rect_filled(fill_r, cr, with_alpha(p.acc, fill_a));
        }

        // 4 сдержанные точки-деления внутри капсулы
        for i in 0..4usize {
            let dx = x0 + span * (i as f32 / 3.0);
            let lit = fill_a > 0.2 && dx <= tx + 0.5;
            let dc = if lit {
                with_alpha(p.acc_ink, 0.30 * fill_a)
            } else {
                with_alpha(p.txt, if p.dark { 0.26 } else { 0.22 })
            };
            painter.circle_filled(Pos2::new(dx, cy), 2.0, dc);
        }

        // Круглый бегунок как у тумблера switch_row (без неонового ореола)
        let knob_r = if resp.dragged() {
            8.4
        } else if resp.hovered() {
            8.3
        } else {
            8.0
        };
        let knob_col = lerp_c(Color32::WHITE, p.acc_ink, fill_a);
        let kc = Pos2::new(tx, cy);
        if !p.dark {
            painter.add(Shape::from(
                Shadow {
                    offset: [0, 1],
                    blur: 3,
                    spread: 0,
                    color: Color32::from_black_alpha(if fill_a > 0.5 { 18 } else { 28 }),
                }
                .as_shape(Rect::from_center_size(kc, Vec2::splat(knob_r * 2.0)), CornerRadius::same(knob_r.round() as u8)),
            ));
        }
        painter.circle_filled(kc, knob_r, knob_col);
        if !p.dark && fill_a < 0.1 {
            painter.circle_stroke(
                kc,
                knob_r,
                Stroke::new(0.5_f32, with_alpha(Color32::BLACK, 0.12)),
            );
        }
    };

    if ui.available_width() >= right_w + 130.0 {
        setting_row_sub(ui, p, label, None, right_w, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (lr, _) = ui.allocate_exact_size(Vec2::new(lbl_slot_w, 20.0), Sense::hover());
                ui.painter().text(
                    Pos2::new(lr.right(), lr.center().y),
                    Align2::RIGHT_CENTER,
                    labels[cur as usize],
                    FontId::new(FS_SM, FontFamily::Proportional),
                    sub_ink(p),
                );
                draw_slider(ui, val, &mut changed);
            });
        });
    } else {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label)
                    .font(FontId::new(FS_BODY, font_medium()))
                    .color(p.txt),
            );
            ui.label(
                egui::RichText::new(labels[cur as usize])
                    .font(FontId::new(FS_SM, FontFamily::Proportional))
                    .color(sub_ink(p)),
            );
        });
        draw_slider(ui, val, &mut changed);
    }
    changed
}

/// Единый капсульный степпер `[ − | значение | + ]` высотой 32px.
fn stepper_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    subtitle: Option<&str>,
    value_lbl: &str,
) -> i32 {
    let mut delta = 0;
    let btn_w = 34.0_f32;
    let val_w = 68.0_f32;
    let total_w = btn_w * 2.0 + val_w;
    setting_row_sub(ui, p, label, subtitle, total_w, |ui| {
        let (cap, _) = ui.allocate_exact_size(Vec2::new(total_w, 32.0), Sense::hover());
        ui.painter().rect_filled(
            cap,
            CornerRadius::same(R_BTN as u8),
            with_alpha(p.txt, if p.dark { 0.065 } else { 0.055 }),
        );
        let minus_r = Rect::from_min_size(cap.min, Vec2::new(btn_w, 32.0));
        let val_r = Rect::from_min_size(Pos2::new(minus_r.right(), cap.top()), Vec2::new(val_w, 32.0));
        let plus_r = Rect::from_min_size(Pos2::new(val_r.right(), cap.top()), Vec2::new(btn_w, 32.0));

        let m_resp = ui
            .interact(minus_r, ui.id().with((label, "step_m")), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if m_resp.hovered() {
            ui.painter().rect_filled(
                minus_r,
                CornerRadius { nw: R_BTN as u8, sw: R_BTN as u8, ne: 0, se: 0 },
                with_alpha(p.txt, if p.dark { 0.10 } else { 0.08 }),
            );
        }
        ui.painter().text(
            minus_r.center(),
            Align2::CENTER_CENTER,
            "−",
            FontId::new(FS_BODY + 1.0, font_semibold()),
            if m_resp.hovered() { p.txt } else { sub_ink(p) },
        );
        if m_resp.clicked() {
            delta = -1;
        }

        let p_resp = ui
            .interact(plus_r, ui.id().with((label, "step_p")), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if p_resp.hovered() {
            ui.painter().rect_filled(
                plus_r,
                CornerRadius { ne: R_BTN as u8, se: R_BTN as u8, nw: 0, sw: 0 },
                with_alpha(p.txt, if p.dark { 0.10 } else { 0.08 }),
            );
        }
        ui.painter().text(
            plus_r.center(),
            Align2::CENTER_CENTER,
            "+",
            FontId::new(FS_BODY + 1.0, font_semibold()),
            if p_resp.hovered() { p.txt } else { sub_ink(p) },
        );
        if p_resp.clicked() {
            delta = 1;
        }

        let div_col = with_alpha(p.txt, if p.dark { 0.08 } else { 0.09 });
        ui.painter().line_segment(
            [Pos2::new(minus_r.right(), cap.top() + 7.0), Pos2::new(minus_r.right(), cap.bottom() - 7.0)],
            Stroke::new(0.5_f32, div_col),
        );
        ui.painter().line_segment(
            [Pos2::new(val_r.right(), cap.top() + 7.0), Pos2::new(val_r.right(), cap.bottom() - 7.0)],
            Stroke::new(0.5_f32, div_col),
        );

        ui.painter().text(
            val_r.center(),
            Align2::CENTER_CENTER,
            value_lbl,
            FontId::new(FS_BODY, font_medium()),
            p.txt,
        );
    });
    delta
}

/// Компактная акцентная кнопка 32px в единой высоте со всеми строчными контролами настроек.
fn compact_primary_btn(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    text: &str,
    icon: Option<Ic>,
) -> egui::Response {
    let font = FontId::new(FS_BODY, font_semibold());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), p.acc_ink);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + icon_w + 26.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if resp.hovered() {
        let [r, g, b, _] = crate::ui::theme::to_straight_srgba(p.acc);
        let lum = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
        if lum > 0.72 {
            lerp_c(p.acc, Color32::BLACK, 0.12)
        } else {
            lerp_c(p.acc, Color32::WHITE, 0.08)
        }
    } else {
        p.acc
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);
    let mut x = rect.left() + 13.0;
    if let Some(ic) = icon {
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            Pos2::new(x + 7.5, rect.center().y),
            15.0,
            ic,
            p.acc_ink,
        );
        x += 22.0;
    }
    ui.painter()
        .text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, p.acc_ink);
    resp
}

fn encode_qr_matrix(url: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let dim = code.width();
    let mods: Vec<bool> = code
        .to_colors()
        .into_iter()
        .map(|c| matches!(c, qrcode::Color::Dark))
        .collect();
    Some((dim, mods))
}

fn paint_qr_code(painter: &egui::Painter, rect: Rect, dim: usize, mods: &[bool]) {
    if dim == 0 || mods.len() < dim * dim {
        return;
    }
    painter.rect_filled(rect, CornerRadius::same(R_SM as u8), Color32::WHITE);
    let quiet = 8.0_f32;
    let inner = rect.shrink(quiet);
    let cell = (inner.width().min(inner.height()) / dim as f32).max(1.0);
    let used = cell * dim as f32;
    let ox = inner.center().x - used * 0.5;
    let oy = inner.center().y - used * 0.5;
    let dark = Color32::from_rgb(14, 14, 16);
    for y in 0..dim {
        for x in 0..dim {
            if mods[y * dim + x] {
                let r = Rect::from_min_max(
                    Pos2::new(ox + x as f32 * cell, oy + y as f32 * cell),
                    Pos2::new(
                        ox + (x + 1) as f32 * cell + 0.35,
                        oy + (y + 1) as f32 * cell + 0.35,
                    ),
                );
                painter.rect_filled(r, CornerRadius::ZERO, dark);
            }
        }
    }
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
