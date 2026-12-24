use crate::audio::analyzer::{AnalyzerEvent, ANALYZER, BANDS};
use crate::audio::beat_structure::BeatStructure;
use crate::audio::drop_detector::LyricTiming;
use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::audio::track_analysis::{TrackMap, TRACK_ANALYSIS};
use crate::core::model::{Lyrics, NodeItem, NodeKind, Track};
use crate::core::{atomic_write_text, now_ms, toast_short, PATHS, RUNTIME, SETTINGS};
use crate::search::{norm, LyricHit};
use crate::services::{MusicService, HIDDEN_BUILTINS, SERVICES};
use egui::{Color32, Pos2, Rect};
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::sync::Arc;

pub const MELOS_SECTION: &str = "melos";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum Screen {
    Home,
    Search { query: String, service: Option<String> },
    Open(NodeItem),
    OpenPath { path: String, title: String },
    Track(Track),
    Favorites,
    History,
    Downloads,
    Settings,
}

impl Screen {
    pub fn same_route(&self, other: &Screen) -> bool {
        match (self, other) {
            (Screen::Home, Screen::Home)
            | (Screen::Favorites, Screen::Favorites)
            | (Screen::History, Screen::History)
            | (Screen::Downloads, Screen::Downloads)
            | (Screen::Settings, Screen::Settings) => true,
            (Screen::Search { query: q1, service: s1 }, Screen::Search { query: q2, service: s2 }) => {
                q1 == q2 && s1 == s2
            }
            (Screen::Open(a), Screen::Open(b)) => a.path == b.path,
            (Screen::OpenPath { path: a, .. }, Screen::OpenPath { path: b, .. }) => a == b,
            (Screen::Track(a), Screen::Track(b)) => a.media_id == b.media_id,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Queue,
    Lyrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Eq,
}

// ── Thread-safe UI event queue (used by SmartNav, media keys, background tasks) ──

#[derive(Clone, Debug)]
#[allow(dead_code, clippy::large_enum_variant)]
pub enum UiCmd {
    Go(Screen),
    SelectSection(String),
    EnterImmersion(bool),
    WakeImmersion(bool),
    BrainWave(f32),
    BrainSay(String),
    BrainHeart,
    BrainAbsorb,
    BrainFlash(Color32),
    BrainShake,
    BrainTyped,
    BrainTick,
}

static UI_CMDS: Lazy<Mutex<VecDeque<UiCmd>>> = Lazy::new(|| Mutex::new(VecDeque::new()));
static UI_CTX: Lazy<RwLock<Option<egui::Context>>> = Lazy::new(|| RwLock::new(None));

pub fn set_ui_ctx(ctx: egui::Context) {
    *UI_CTX.write() = Some(ctx);
}

pub fn post_ui(cmd: UiCmd) {
    UI_CMDS.lock().push_back(cmd);
    if let Some(ctx) = UI_CTX.read().as_ref() {
        ctx.request_repaint();
    }
}

pub fn drain_ui_cmds() -> Vec<UiCmd> {
    let mut q = UI_CMDS.lock();
    q.drain(..).collect()
}

// ── Pins store (pinned playlists/albums/artists on Home) ──

pub struct PinsStore {
    list: RwLock<Vec<NodeItem>>,
}

impl PinsStore {
    fn open() -> Self {
        let list: Vec<NodeItem> = crate::core::read_json_or_backup(&PATHS.file("pins-rust.json"));
        Self {
            list: RwLock::new(list),
        }
    }

    pub fn list(&self) -> Vec<NodeItem> {
        self.list.read().clone()
    }

    pub fn is_pinned(&self, path: &str) -> bool {
        self.list.read().iter().any(|n| n.path == path)
    }

    pub fn toggle(&self, node: &NodeItem) -> bool {
        static PIN_IO: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
        let now_pinned = {
            let mut l = self.list.write();
            if let Some(pos) = l.iter().position(|n| n.path == node.path) {
                l.remove(pos);
                false
            } else {
                l.push(node.clone());
                true
            }
        };
        let f = PATHS.file("pins-rust.json");
        RUNTIME.spawn_blocking(move || {
            let _g = PIN_IO.lock();
            let text = {
                let l = PINS.list.read();
                serde_json::to_string(&*l).unwrap_or_else(|_| "[]".into())
            };
            let _ = atomic_write_text(&f, &text);
        });
        now_pinned
    }

    pub fn remember_last(&self, _node: &NodeItem) {}
}

pub static PINS: Lazy<PinsStore> = Lazy::new(PinsStore::open);

// ── Navigation state ──

pub struct NavState {
    pub stack: Vec<Screen>,
    pub forward: Vec<Screen>,
    pub section: String,
    pub side_tab: SideTab,
    pub sheet: Option<Sheet>,
    pub login_for: Option<String>,
    pub palette_open: bool,
    pub side_drawer: bool,
    pub focus_filter_req: bool,
    pub clear_filter_req: bool,
}

impl NavState {
    pub fn load() -> Self {
        let side_tab = match SETTINGS.string("side").as_deref() {
            Some("LYRICS") => SideTab::Lyrics,
            _ => SideTab::Queue,
        };
        let section = SETTINGS
            .string("nav.section")
            .unwrap_or_else(|| MELOS_SECTION.to_string());
        let last_screen = fs::read_to_string(PATHS.file("last-screen-rust.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Screen>(&s).ok())
            .unwrap_or(Screen::Home);
        Self {
            stack: vec![last_screen],
            forward: Vec::new(),
            section,
            side_tab,
            sheet: None,
            login_for: None,
            palette_open: false,
            side_drawer: false,
            focus_filter_req: false,
            clear_filter_req: false,
        }
    }

    fn persist_current(&self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NAV_IO: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
        static NAV_GEN: AtomicU64 = AtomicU64::new(0);
        if let Ok(text) = serde_json::to_string(self.current()) {
            let gen = NAV_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            let f = PATHS.file("last-screen-rust.json");
            RUNTIME.spawn_blocking(move || {
                let _g = NAV_IO.lock();
                if NAV_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let _ = atomic_write_text(&f, &text);
            });
        }
    }

    pub fn save_sync(&self) {
        if let Ok(text) = serde_json::to_string(self.current()) {
            let _ = atomic_write_text(&PATHS.file("last-screen-rust.json"), &text);
        }
    }

    pub fn current(&self) -> &Screen {
        self.stack.last().unwrap_or(&Screen::Home)
    }

    pub fn can_back(&self) -> bool {
        self.stack.len() > 1
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go(&mut self, screen: Screen) {
        if self.current().same_route(&screen) {
            return;
        }
        if let (Screen::Search { service: s1, .. }, Screen::Search { service: s2, .. }) =
            (self.current(), &screen)
        {
            if s1 == s2 {
                if let Some(last) = self.stack.last_mut() {
                    *last = screen;
                }
                self.persist_current();
                return;
            }
        }
        self.stack.push(screen);
        self.forward.clear();
        if self.stack.len() > 60 {
            self.stack.remove(0);
        }
        self.persist_current();
        post_ui(UiCmd::BrainTick);
    }

    pub fn back(&mut self) {
        if self.can_back() {
            if let Some(cur) = self.stack.pop() {
                self.forward.push(cur);
            }
            self.persist_current();
            post_ui(UiCmd::BrainTick);
        }
    }

    /// Убирает текущий экран со стека без занесения в историю «Вперёд» (например, после запуска радио по OpenPath).
    pub fn drop_current(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.persist_current();
            post_ui(UiCmd::BrainTick);
        } else if !matches!(self.stack.first(), Some(Screen::Home)) {
            if self.stack.is_empty() {
                self.stack.push(Screen::Home);
            } else {
                self.stack[0] = Screen::Home;
            }
            self.persist_current();
            post_ui(UiCmd::BrainTick);
        }
    }

    pub fn forward(&mut self) {
        if let Some(nxt) = self.forward.pop() {
            self.stack.push(nxt);
            self.persist_current();
            post_ui(UiCmd::BrainTick);
        }
    }

    pub fn select_section(&mut self, id: String) {
        self.section = id.clone();
        SETTINGS.put_str("nav.section", id);
        post_ui(UiCmd::BrainTick);
    }

    pub fn set_side_tab(&mut self, tab: SideTab) {
        self.side_tab = tab;
        SETTINGS.put_str(
            "side",
            match tab {
                SideTab::Queue => "QUEUE",
                SideTab::Lyrics => "LYRICS",
            },
        );
    }
}

// ── Immersion (fullscreen reactive mode) ──

pub struct ImmersionState {
    pub depth: f32,
    pub drop_level: f32,
    pub layout_left: f32,
    pub manual: bool,
    pub locked: bool,
    pub last_activity_ms: i64,
    pub stage_rect: Rect,
    pub brain_center: Option<Pos2>,
    enter_guard_until: i64,
    last_mouse: Option<Pos2>,
    last_playing_ms: i64,
    layout_target: f32,
}

impl ImmersionState {
    pub fn new() -> Self {
        Self {
            depth: 0.0,
            drop_level: 0.0,
            layout_left: 0.0,
            manual: false,
            locked: false,
            last_activity_ms: now_ms(),
            stage_rect: Rect::NOTHING,
            brain_center: None,
            enter_guard_until: 0,
            last_mouse: None,
            last_playing_ms: 0,
            layout_target: 0.0,
        }
    }

    pub fn wake(&mut self, force: bool) -> bool {
        let now = now_ms();
        if !force && now < self.enter_guard_until {
            return false;
        }
        self.manual = false;
        self.locked = false;
        self.last_activity_ms = now;
        true
    }

    pub fn enter_now(&mut self, force: bool, click_exit: bool) {
        if force {
            self.manual = true;
        }
        if click_exit {
            self.locked = true;
        }
        let now = now_ms();
        // Защитный интервал 250 мс, чтобы отпускание кнопки мыши не разбудило экран
        self.enter_guard_until = now + 250;
        self.last_activity_ms = 0;
    }

    pub fn on_pointer_move(&mut self, pos: Pos2, click_exit: bool) {
        if let Some(prev) = self.last_mouse {
            if (pos - prev).length_sq() < 9.0 {
                return;
            }
        }
        self.last_mouse = Some(pos);
        if click_exit && self.locked {
            return;
        }
        self.wake(false);
    }

    pub fn is_host_active(&self, compact: bool, has_track: bool, on_home: bool) -> bool {
        !compact && on_home && has_track
    }

    /// Вычисляет центр Brain / обложки для текущего кадра (совпадает 1-в-1 с `BrainEngine::draw` и `draw_immersion_cover_host`).
    pub fn compute_host_center(&self, win_rect: Rect, brain_enabled: bool) -> Pos2 {
        let w = win_rect.width();
        let h = win_rect.height();
        let imm_ease = crate::ui::brain::smooth01(self.depth);
        let st = self.stage_rect;
        let (st_cx, st_cy) = if st.width() > 10.0 && st.height() > 10.0 {
            (
                st.left() + st.width() * 0.5,
                st.top() + st.height() * if brain_enabled { 0.45 } else { 0.50 },
            )
        } else {
            (win_rect.left() + w * 0.5, win_rect.top() + h * 0.48)
        };
        let shift = if brain_enabled { 0.25 } else { 0.24 };
        let full_cx = win_rect.left() + w * (0.50 - shift * self.layout_left);
        let full_cy = win_rect.top() + h * 0.48;
        Pos2::new(
            st_cx + (full_cx - st_cx) * imm_ease,
            st_cy + (full_cy - st_cy) * imm_ease,
        )
    }

    /// Актуальный центр Brain / обложки в пределах окна.
    pub fn resolved_brain_center(&self, win_rect: Rect, brain_enabled: bool) -> Pos2 {
        if let Some(bc) = self.brain_center {
            if win_rect.contains(bc) {
                return bc;
            }
        }
        self.compute_host_center(win_rect, brain_enabled)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        dt: f32,
        auto_enabled: bool,
        click_exit: bool,
        motion: bool,
        compact: bool,
        on_home: bool,
        status: DeckStatus,
        has_track: bool,
        overlay_open: bool,
        grab_active: bool,
        lyrics_loading: bool,
        has_synced_lyrics: bool,
        raw_drop: f32,
    ) {
        let dt = dt.clamp(0.001, 0.1);

        if !lyrics_loading {
            self.layout_target = if has_synced_lyrics { 1.0 } else { 0.0 };
        }
        if !motion {
            self.layout_left = self.layout_target;
        } else {
            let dl = self.layout_target - self.layout_left;
            if dl.abs() > 0.001 {
                let next = self.layout_left + dl * (1.0 - (-dt * 1.6).exp());
                self.layout_left = if (self.layout_target - next).abs() < 0.002 {
                    self.layout_target
                } else {
                    next
                };
            }
        }

        let playing = status == DeckStatus::Playing;
        let now = now_ms();
        if playing {
            self.last_playing_ms = now;
        }
        let transitioning = matches!(status, DeckStatus::Opening | DeckStatus::Buffering)
            || (self.last_playing_ms > 0 && now - self.last_playing_ms < 2500);
        let hold = self.locked && click_exit;
        let eligible = !compact
            && on_home
            && !overlay_open
            && !grab_active
            && has_track
            && (playing || transitioning || self.manual || hold);

        if !eligible {
            if now >= self.enter_guard_until {
                self.locked = false;
                self.manual = false;
            }
            if !motion {
                self.depth = 0.0;
                self.drop_level = 0.0;
                return;
            }
            self.depth += (0.0 - self.depth) * (1.0 - (-dt * 9.5).exp());
            if self.depth < 0.002 {
                self.depth = 0.0;
            }
            self.drop_level += (0.0 - self.drop_level) * (1.0 - (-dt * 8.0).exp());
            if self.drop_level < 0.002 {
                self.drop_level = 0.0;
            }
            return;
        }

        let idle = hold || (auto_enabled && now - self.last_activity_ms >= 2500) || self.manual;
        if idle && click_exit && !self.locked {
            self.locked = true;
        }
        let target_depth = if idle { 1.0 } else { 0.0 };
        if !motion {
            self.depth = target_depth;
            self.drop_level = 0.0;
            return;
        }
        let rate = if self.manual { 4.0 } else if idle { 1.6 } else { 10.0 };
        self.depth += (target_depth - self.depth) * (1.0 - (-dt * rate).exp());
        if self.depth < 0.002 && target_depth == 0.0 {
            self.depth = 0.0;
        }
        if self.depth > 0.998 && target_depth == 1.0 {
            self.depth = 1.0;
        }

        let target_drop = ((raw_drop.clamp(0.0, 1.0) - 0.18) / 0.72).clamp(0.0, 1.0) * self.depth;
        let drop_rate = if target_drop > self.drop_level { 6.0 } else { 1.4 };
        self.drop_level += (target_drop - self.drop_level) * (1.0 - (-dt * drop_rate).exp());
        if self.drop_level < 0.002 && target_drop == 0.0 {
            self.drop_level = 0.0;
        }
    }
}

// ── Audio Pulse + Visual Effects Bus ──

#[derive(Clone, Debug)]
pub struct Burst {
    pub pos: Pos2,
    pub color: Color32,
    pub age: f32,
    pub power: f32,
}

#[derive(Clone, Debug)]
pub struct Ripple {
    pub pos: Pos2,
    pub age: f32,
}

pub struct PulseState {
    pub bands: [f32; BANDS],
    pub level: f32,
    pub bass: f32,
    pub treble: f32,
    pub intensity: f32,
    pub energy: f32,
    pub brightness: f32,
    pub kick: f32,
    pub hat: f32,
    pub drop: f32,
    pub buildup: f32,
    pub tension: f32,
    pub antic: f32,
    pub outro: f32,
    pub bpm: f32,
    pub map_active: bool,

    // Точные метки событий для хореографии мозга и иммерсивных образов
    pub beat_at: i64,
    pub kick_at: i64,
    pub kick_power: f32,
    pub snare_at: i64,
    pub snare_power: f32,
    pub hat_at: i64,
    pub hat_power: f32,
    pub drop_at: i64,
    pub drop_power: f32,
    pub drop_seq: u64,
    pub down_at: i64,
    pub phrase_at: i64,
    pub section: isize,
    pub section_at: i64,
    pub section_energy: f32,

    // Живой детектор структуры (работает и без оффлайн-карты)
    pub st_calm: f32,
    pub st_tension: f32,
    pub st_drop: f32,
    pub st_inhale: f32,

    pub wave_pulse: f32,
    pub heart_pulse: f32,
    pub absorb_pulse: f32,
    pub typed_pulse: f32,
    pub tick_pulse: f32,
    pub flash_color: Color32,
    pub flash_alpha: f32,
    pub shake: f32,
    pub time_sec: f32,
    pub bursts: Vec<Burst>,
    pub ripples: Vec<Ripple>,

    // Якоря UI для анимаций (обложка в PlayerBar, кнопка «Следующий» для щупальца)
    pub anchor_cover: Option<Pos2>,
    pub next_btn_pos: Option<Pos2>,
    pub tentacle_press: f32,

    structure: BeatStructure,
    last_track_id: String,
    last_seek_seq: u64,
    last_sync_shift: i64,
    map_pos: i64,
    last_inhale_drop: i64,
    raw_bands: [f32; BANDS],
}

impl PulseState {
    pub fn new() -> Self {
        Self {
            bands: [0.0; BANDS],
            level: 0.0,
            bass: 0.0,
            treble: 0.0,
            intensity: 0.0,
            energy: 0.0,
            brightness: 0.5,
            kick: 0.0,
            hat: 0.0,
            drop: 0.0,
            buildup: 0.0,
            tension: 0.0,
            antic: 0.0,
            outro: 0.0,
            bpm: 120.0,
            map_active: false,
            beat_at: 0,
            kick_at: 0,
            kick_power: 0.0,
            snare_at: 0,
            snare_power: 0.0,
            hat_at: 0,
            hat_power: 0.0,
            drop_at: 0,
            drop_power: 0.0,
            drop_seq: 0,
            down_at: 0,
            phrase_at: 0,
            section: -1,
            section_at: 0,
            section_energy: 0.6,
            st_calm: 0.0,
            st_tension: 0.0,
            st_drop: 0.0,
            st_inhale: 0.0,
            wave_pulse: 0.0,
            heart_pulse: 0.0,
            absorb_pulse: 0.0,
            typed_pulse: 0.0,
            tick_pulse: 0.0,
            flash_color: Color32::TRANSPARENT,
            flash_alpha: 0.0,
            shake: 0.0,
            time_sec: 0.0,
            bursts: Vec::new(),
            ripples: Vec::new(),
            anchor_cover: None,
            next_btn_pos: None,
            tentacle_press: 0.0,
            structure: BeatStructure::new(),
            last_track_id: String::new(),
            last_seek_seq: 0,
            last_sync_shift: 0,
            map_pos: -1,
            last_inhale_drop: -1,
            raw_bands: [0.0; BANDS],
        }
    }

    /// Быстрая огибающая доли: мгновенная атака 8 мс и резкий экспоненциальный спад.
    pub fn beat(&self, now: i64) -> f32 {
        let t = (now - self.beat_at) as f32;
        if !(0.0..=260.0).contains(&t) {
            return 0.0;
        }
        if t < 8.0 {
            let u = t / 8.0;
            return u * u * (3.0 - 2.0 * u);
        }
        (-((t - 8.0) / 78.0)).exp().clamp(0.0, 1.0)
    }

    /// Чёткий транзиентный удар: 10 мс атака и быстрый спад (~72 мс τ) без «замыливания» такта.
    pub fn punch(&self, now: i64) -> f32 {
        let t = (now - self.kick_at) as f32;
        if !(0.0..=260.0).contains(&t) {
            return 0.0;
        }
        let shape = if t < 10.0 {
            let u = t / 10.0;
            u * u * (3.0 - 2.0 * u)
        } else {
            (-((t - 10.0) / 68.0)).exp().clamp(0.0, 1.0)
        };
        self.kick_power * shape
    }

    fn reset_sync_state(&mut self) {
        self.map_pos = -1;
        self.last_inhale_drop = -1;
        self.drop = 0.0;
        self.drop_at = 0;
        self.drop_power = 0.0;
        self.kick = 0.0;
        self.hat = 0.0;
        self.kick_at = 0;
        self.kick_power = 0.0;
        self.beat_at = 0;
        self.snare_at = 0;
        self.snare_power = 0.0;
        self.hat_at = 0;
        self.hat_power = 0.0;
        self.down_at = 0;
        self.phrase_at = 0;
        self.section = -1;
        self.section_at = 0;
        self.section_energy = 0.6;
        self.tension = 0.0;
        self.antic = 0.0;
        self.buildup = 0.0;
        self.wave_pulse = 0.0;
        self.shake = 0.0;
        self.raw_bands.fill(0.0);
        self.structure.reset();
        self.st_calm = 0.0;
        self.st_tension = 0.0;
        self.st_drop = 0.0;
        self.st_inhale = 0.0;
    }

    pub fn fire_burst(&mut self, pos: Pos2, color: Color32, power: f32) {
        if self.bursts.len() < 12 {
            self.bursts.push(Burst { pos, color, age: 0.0, power });
        }
    }

    pub fn fire_ripple(&mut self, pos: Pos2) {
        if self.ripples.len() < 8 {
            self.ripples.push(Ripple { pos, age: 0.0 });
        }
    }

    pub fn update(&mut self, dt: f32, sync_shift_ms: i64) {
        let dt = dt.clamp(0.001, 0.05);
        self.time_sec += dt;
        let frames60 = dt * 60.0;
        let lerp_k = |base: f32| 1.0 - (1.0 - base).powf(frames60);

        let d_fast = (-dt * 8.0).exp();
        let d_med = (-dt * 4.5).exp();
        self.kick *= d_fast;
        self.hat *= d_fast;
        self.wave_pulse *= d_med;
        self.heart_pulse *= d_med;
        self.absorb_pulse *= d_med;
        self.typed_pulse *= d_fast;
        self.tick_pulse *= d_fast;
        self.flash_alpha *= d_med;
        self.shake *= (-dt * 12.0).exp();

        for b in &mut self.bursts {
            b.age += dt;
        }
        self.bursts.retain(|b| b.age < 0.9);
        for r in &mut self.ripples {
            r.age += dt;
        }
        self.ripples.retain(|r| r.age < 0.56);

        // Прокачиваем живой аудио-tap из cpal callback (0 мс буферной задержки)
        ANALYZER.pump_tap();

        let status = PLAYER.status();
        let playing = status == DeckStatus::Playing;
        let now = now_ms();
        let seek_seq = PLAYER.seek_seq();
        let track = PLAYER.current();
        let tid = track.as_ref().map(|t| t.media_id.as_str()).unwrap_or("");
        if tid != self.last_track_id {
            self.last_track_id = tid.to_string();
            self.last_seek_seq = seek_seq;
            self.last_sync_shift = sync_shift_ms;
            self.outro = 0.0;
            self.bpm = 0.0;
            self.energy = 0.0;
            self.level = 0.0;
            self.treble = 0.0;
            self.intensity = 0.0;
            self.reset_sync_state();
        } else if seek_seq != self.last_seek_seq || sync_shift_ms != self.last_sync_shift {
            self.last_seek_seq = seek_seq;
            self.last_sync_shift = sync_shift_ms;
            self.reset_sync_state();
        }

        let map = if tid.is_empty() {
            None
        } else {
            TRACK_ANALYSIS.map_for(Some(tid))
        };
        self.map_active = map.is_some() && playing;
        let audible_ms = PLAYER.audible_time_ms();
        // Единый знак компенсации задержки для обоих источников (офлайн TrackMap и живой ANALYZER):
        // отрицательное sync_shift_ms (например, Bluetooth) откладывает визуальный отклик.
        let anal_now = now + sync_shift_ms;
        let map_pos_now = (audible_ms + sync_shift_ms).max(0);

        // Снимаем события живого анализатора; когда загружена офлайн-карта (map_active),
        // она является единственным источником правды, чтобы live-шум не перебивал удары.
        if playing {
            ANALYZER.drain_events(anal_now, |ev| {
                if self.map_active {
                    return;
                }
                match ev {
                    AnalyzerEvent::Kick { at, power } => {
                        if power >= 0.34 {
                            self.kick = self.kick.max(power.clamp(0.34, 1.4));
                            let at_adj = at - sync_shift_ms;
                            if at_adj - self.kick_at >= 180 || power > self.kick_power * 1.15 {
                                self.kick_at = at_adj;
                                self.beat_at = at_adj;
                                self.kick_power = power;
                            }
                        }
                    }
                    AnalyzerEvent::Hat { at, power } => {
                        if power >= 0.34 {
                            self.hat = self.hat.max(power.clamp(0.34, 1.0));
                            let at_adj = at - sync_shift_ms;
                            if at_adj - self.hat_at >= 95 || power > self.hat_power * 1.15 {
                                self.hat_at = at_adj;
                                self.hat_power = power;
                            }
                        }
                    }
                    AnalyzerEvent::Drop { at, power } => {
                        self.drop_at = at - sync_shift_ms;
                        self.drop_power = power;
                        self.drop_seq = self.drop_seq.wrapping_add(1);
                    }
                }
            });
            if !self.map_active {
                let abpm = ANALYZER.bpm();
                if abpm > 50.0 && abpm < 210.0 {
                    self.bpm = abpm;
                }
            }
        }

        let live = ANALYZER.is_live();
        let use_map_spec = self.map_active && map.as_ref().is_some_and(|m| m.has_spectrum());
        let frame = if playing && !use_map_spec {
            ANALYZER.current(anal_now)
        } else {
            None
        };
        let from_map = playing && use_map_spec;
        if from_map {
            if let Some(ref m) = map {
                m.spectrum_at(map_pos_now, &mut self.raw_bands);
            }
        } else if let Some(ref f) = frame {
            self.raw_bands.copy_from_slice(&f.bands);
        } else if !playing || !live {
            self.raw_bands.fill(0.0);
        }

        for i in 0..BANDS {
            let t = self.raw_bands[i].clamp(0.0, 1.0);
            let k = lerp_k(if t > self.bands[i] { 0.45 } else { 0.16 });
            self.bands[i] += (t - self.bands[i]) * k;
        }
        let raw_bass = (self.raw_bands[0] + self.raw_bands[1] + self.raw_bands[2] + self.raw_bands[3]) * 0.25;
        self.bass += (raw_bass - self.bass) * lerp_k(if raw_bass > self.bass { 0.35 } else { 0.12 });

        if from_map {
            if let Some(ref m) = map {
                let lv = m.level_at(map_pos_now);
                self.level += (lv - self.level) * lerp_k(0.40);
                let tr: f32 = self.raw_bands[(BANDS - 8)..BANDS].iter().sum::<f32>() / 8.0;
                self.treble += (tr - self.treble) * lerp_k(0.40);
            }
        } else if let Some(ref f) = frame {
            if map.is_none() {
                self.energy += (f.level * 1.6 - self.energy) * lerp_k(0.012);
            }
            self.level += (f.level - self.level) * lerp_k(0.40);
            self.treble += (f.treble - self.treble) * lerp_k(0.40);
            self.intensity = f.intensity;
        } else if !playing || !live {
            let dk = 1.0 - lerp_k(0.10);
            self.level *= dk;
            self.treble *= dk;
            self.intensity *= dk;
        }

        let mut map_drop = -1.0_f32;
        if let Some(ref m) = map {
            if playing {
                map_drop = self.apply_track_map(m, map_pos_now, now, dt);
            }
        } else {
            self.map_pos = -1;
            self.tension *= 1.0 - lerp_k(0.10);
            self.antic *= 1.0 - lerp_k(0.20);
        }

        let mut sw = 0.0_f32;
        let mut sb = 0.0_f32;
        for (i, &b) in self.bands.iter().enumerate() {
            sw += i as f32 * b;
            sb += b;
        }
        let target_br = if sb > 0.05 {
            (sw / sb / (BANDS - 1) as f32 * 1.8).clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.brightness += (target_br - self.brightness) * lerp_k(0.04);

        let len = PLAYER.length_ms();
        let outro_target = if playing && len > 30_000 {
            ((8000.0 - (len - audible_ms) as f32) / 8000.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.outro += (outro_target - self.outro) * lerp_k(0.10);

        // Живой трекер структуры (BeatStructure): подаём вдох за 1..380 мс до известного дропа
        if playing && (live || from_map) {
            if let Some(ref m) = map {
                if !m.drops.is_empty() {
                    if let Some(&upcoming) = m.drops.iter().find(|&&d| (1..=380).contains(&(d - map_pos_now))) {
                        if upcoming != self.last_inhale_drop {
                            self.last_inhale_drop = upcoming;
                            self.structure.notify_drop_ahead();
                        }
                    }
                }
            }
            self.structure.update(dt, self.level, self.bass, self.treble);
            self.st_calm = self.structure.calm;
            self.st_tension = self.structure.tension;
            self.st_drop = self.structure.drop;
            self.st_inhale = self.structure.inhale;
            if self.structure.drop_event && !self.map_active {
                self.drop_at = now;
                self.drop_power = self.structure.drop_strength.max(0.7);
                self.drop_seq = self.drop_seq.wrapping_add(1);
            }
        } else {
            self.st_calm *= 1.0 - lerp_k(0.10);
            self.st_tension *= 1.0 - lerp_k(0.10);
            self.st_drop *= 1.0 - lerp_k(0.05);
            self.st_inhale *= 1.0 - lerp_k(0.20);
        }

        let hold = if self.drop_at > 0 && now - self.drop_at < 2200 {
            self.drop_power.clamp(0.4, 1.0) * (1.0 - ((now - self.drop_at).max(0) as f32 / 2200.0) * 0.55)
        } else {
            0.0
        };
        let drop_target = if playing {
            hold.max(if map_drop >= 0.0 {
                map_drop
            } else if self.map_active {
                0.0
            } else {
                self.st_drop * 0.9
            })
        } else {
            0.0
        };
        self.drop += (drop_target - self.drop) * lerp_k(if drop_target > self.drop { 0.36 } else { 0.045 });
        self.buildup = if self.map_active {
            self.tension
        } else {
            self.tension.max(self.st_tension)
        };
    }

    fn apply_track_map(&mut self, map: &TrackMap, pos: i64, now: i64, dt: f32) -> f32 {
        let frames60 = dt * 60.0;
        let lerp_k = |base: f32| 1.0 - (1.0 - base).powf(frames60);

        if map.bpm > 50.0 && map.bpm < 210.0 {
            self.bpm = map.bpm;
        }
        let prev = self.map_pos;
        if prev >= 0 && (pos < prev || pos - prev >= 600) {
            // Защита от скрытого скачка / перемотки без вызова seek_seq
            self.drop = 0.0;
            self.drop_at = 0;
            self.drop_power = 0.0;
            self.tension = 0.0;
            self.antic = 0.0;
            self.last_inhale_drop = -1;
            self.structure.reset();
        } else if prev >= 0 && pos >= prev && pos - prev < 600 {
            let has_drums = !map.kicks.is_empty() || !map.snares.is_empty() || !map.hats.is_empty();
            if has_drums {
                // Подавление по силе (strongest-wins NMS): слабый призрак не перекрывает сильную бочку
                let scan_hits = |times: &[i64],
                                 powers: &[f32],
                                 min_gap: i64,
                                 min_pw: f32,
                                 last_at: &mut i64,
                                 last_pw: &mut f32,
                                 beat_also: bool,
                                 beat_at: &mut i64| {
                    let lo = times.partition_point(|&t| t <= prev);
                    for (i, &t) in times.iter().enumerate().skip(lo) {
                        if t > pos {
                            break;
                        }
                        let pw = powers.get(i).copied().unwrap_or(0.6);
                        if pw < min_pw {
                            continue;
                        }
                        let at = now - (pos - t);
                        if at - *last_at >= min_gap || pw > *last_pw * 1.15 {
                            *last_at = at;
                            *last_pw = pw;
                            if beat_also {
                                *beat_at = at;
                            }
                        }
                    }
                };
                scan_hits(&map.kicks, &map.kick_power, 190, 0.36, &mut self.kick_at, &mut self.kick_power, true, &mut self.beat_at);
                scan_hits(&map.snares, &map.snare_power, 220, 0.36, &mut self.snare_at, &mut self.snare_power, false, &mut self.beat_at);
                scan_hits(&map.hats, &map.hat_power, 100, 0.34, &mut self.hat_at, &mut self.hat_power, false, &mut self.beat_at);
            }

            let lo = map.beats.partition_point(|&t| t <= prev);
            for b in lo..map.beats.len() {
                if map.beats[b] > pos {
                    break;
                }
                let is_down = map.downbeat.get(b).copied().unwrap_or(false);
                // На треках без барабанов не имитируем бочку на каждой доле —
                // отмечаем только реальную смену такта для плавного дыхания и фраз.
                if is_down {
                    self.down_at = now - (pos - map.beats[b]);
                    if !has_drums {
                        self.beat_at = self.down_at;
                    }
                    let sec_i = map.section_at(map.beats[b]);
                    let start = if sec_i >= 0 {
                        map.sections.get(sec_i as usize).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    let mut bars = 0usize;
                    let mut j = b as isize - 1;
                    while j >= 0 && map.beats[j as usize] >= start {
                        if map.downbeat.get(j as usize).copied().unwrap_or(false) {
                            bars += 1;
                        }
                        j -= 1;
                    }
                    if bars > 0 && bars.is_multiple_of(8) {
                        self.phrase_at = self.down_at;
                    }
                }
            }

            for (di, &d) in map.drops.iter().enumerate() {
                if d > prev && d <= pos {
                    self.drop_at = now - (pos - d);
                    self.drop_power = map.drop_strength.get(di).copied().unwrap_or(1.0);
                    self.drop_seq = self.drop_seq.wrapping_add(1);
                    self.st_inhale = 0.0;
                }
            }
        }

        let sec = map.section_at(pos);
        if sec != self.section {
            if self.section >= 0 && prev >= 0 && pos >= prev && pos - prev < 600 && sec >= 0 {
                self.section_at = now - (pos - map.sections[sec as usize]);
            }
            self.section = sec;
        }
        if sec >= 0 {
            let se = map.section_energy.get(sec as usize).copied().unwrap_or(0.6);
            self.section_energy += (se - self.section_energy) * lerp_k(0.03);
        }
        let antic_target = if let Some(nxt) = map.next_section(pos) {
            let bar = map.bar_ms(pos).max(1000);
            let until = nxt - pos;
            if until >= 0 && until <= bar {
                1.0 - (until as f32 / bar as f32)
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.antic += (antic_target - self.antic) * lerp_k(if antic_target > self.antic { 0.30 } else { 0.50 });
        self.energy += (map.energy_at(pos) - self.energy) * lerp_k(0.05);
        self.tension += (map.tension_at(pos) - self.tension) * lerp_k(0.20);
        self.map_pos = pos;
        map.drop_at(pos)
    }
}

// ── Lyrics cache manager (active track) ──

type LyricsResultSlot = Arc<Mutex<Option<(u64, String, Option<Lyrics>)>>>;

pub struct LyricsTracker {
    pub media_id: String,
    pub loading: bool,
    pub lyrics: Option<Lyrics>,
    req_gen: Arc<std::sync::atomic::AtomicU64>,
    result: LyricsResultSlot,
}

impl LyricsTracker {
    pub fn new() -> Self {
        Self {
            media_id: String::new(),
            loading: false,
            lyrics: None,
            req_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            result: Arc::new(Mutex::new(None)),
        }
    }

    pub fn has_synced(&self) -> bool {
        self.lyrics
            .as_ref()
            .and_then(|l| l.synced.as_ref())
            .is_some_and(|lines| lines.iter().any(|l| !l.text.trim().is_empty()))
    }

    pub fn update(&mut self, ctx: &egui::Context, track: Option<&Track>) {
        let cur_gen = self.req_gen.load(std::sync::atomic::Ordering::Acquire);
        if let Some((gen, mid, lyr)) = self.result.lock().take() {
            if gen == cur_gen && mid == self.media_id {
                if let Some(ref found) = lyr {
                    if let Some(ref synced) = found.synced {
                        let timings: Vec<LyricTiming> = synced
                            .iter()
                            .map(|l| LyricTiming {
                                ms: l.start_ms,
                                text: l.text.clone(),
                            })
                            .collect();
                        TRACK_ANALYSIS.apply_lyrics(&mid, timings);
                    }
                }
                self.lyrics = lyr;
                self.loading = false;
            }
        }
        let target_id = track.map(|t| t.media_id.as_str()).unwrap_or("");
        if target_id == self.media_id {
            return;
        }
        let next_gen = self
            .req_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        *self.result.lock() = None;
        self.media_id = target_id.to_string();
        self.lyrics = None;
        let Some(tr) = track.cloned() else {
            self.loading = false;
            return;
        };
        self.loading = true;
        let res = self.result.clone();
        let req_gen = self.req_gen.clone();
        let ctx_c = ctx.clone();
        RUNTIME.spawn(async move {
            let mid = tr.media_id.clone();
            let found = crate::lyrics::find_lyrics(&tr).await;
            // Записываем результат только если запрос всё ещё актуален (защита от гонки при быстром пропуске)
            if req_gen.load(std::sync::atomic::Ordering::Acquire) == next_gen {
                *res.lock() = Some((next_gen, mid, found));
                ctx_c.request_repaint();
            }
        });
    }
}

// ── SmartNav (preferred-service artist/album navigation, cover fullscreen, brand click) ──

static ARTIST_SPLIT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\s*(?:,|&|\bfeat\.?|\bft\.?|\bпри участии)\s*").unwrap());

pub fn split_artists(artists: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in ARTIST_SPLIT_RE.split(artists) {
        let s = part.trim();
        if !s.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
    }
    out
}

pub fn preferred_service_name(pref_id: &str) -> String {
    if let Some(s) = SERVICES.by_id(pref_id) {
        return s.name().to_string();
    }
    SERVICES
        .visible()
        .first()
        .map(|s| s.name().to_string())
        .unwrap_or_else(|| "Яндекс Музыка".to_string())
}

pub fn open_node(node: NodeItem) {
    if node.kind == NodeKind::Radio {
        PLAYER.play_radio(&node);
        post_ui(UiCmd::Go(Screen::Home));
        post_ui(UiCmd::BrainWave(1.2));
        return;
    }
    PINS.remember_last(&node);
    post_ui(UiCmd::Go(Screen::Open(node)));
}

fn ordered_services(pref_id: &str, fallback_sid: Option<&str>) -> Vec<Arc<dyn MusicService>> {
    let pop = ["ynd", "ytm", "vk", "sc"];
    let mut all: Vec<Arc<dyn MusicService>> = SERVICES
        .all()
        .into_iter()
        .filter(|s| !HIDDEN_BUILTINS.contains(&s.id()))
        .collect();
    all.sort_by_key(|s| {
        let p0 = if s.id() == pref_id { 0 } else { 1 };
        let p1 = if Some(s.id()) == fallback_sid { 0 } else { 1 };
        let p2 = if s.is_logged() { 0 } else { 1 };
        let p3 = pop.iter().position(|&id| id == s.id()).unwrap_or(99);
        (p0, p1, p2, p3)
    });
    all
}

pub fn smart_open_artist(artist_name: &str, from_track: Option<Track>, pref_id: String) {
    let clean = artist_name.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let target_norm = norm(&clean);
    if let Some(ref tr) = from_track {
        if tr.service_id == pref_id {
            if let Some(svc) = SERVICES.by_id(&tr.service_id) {
                let rels = svc.related_paths(&NodeItem::from_track(tr.clone()));
                let single = split_artists(&tr.artists_str()).len() <= 1;
                let direct = rels
                    .iter()
                    .find(|r| r.kind == NodeKind::Artist && norm(&r.name) == target_norm)
                    .or_else(|| rels.iter().find(|r| r.kind == NodeKind::Artist && norm(&r.name).contains(&target_norm)))
                    .or_else(|| if single { rels.iter().find(|r| r.kind == NodeKind::Artist) } else { None });
                if let Some(r) = direct {
                    post_ui(UiCmd::Go(Screen::OpenPath {
                        path: r.path.clone(),
                        title: r.name.clone(),
                    }));
                    return;
                }
            }
        }
    }

    RUNTIME.spawn(async move {
        let fallback_sid = from_track.as_ref().map(|t| t.service_id.as_str());
        for s in ordered_services(&pref_id, fallback_sid) {
            if let Some(found) = find_artist_node(&s, &clean, &target_norm).await {
                post_ui(UiCmd::Go(Screen::Open(found)));
                return;
            }
        }
        if let Some(ref tr) = from_track {
            if let Some(svc) = SERVICES.by_id(&tr.service_id) {
                let rels = svc.related_paths(&NodeItem::from_track(tr.clone()));
                if let Some(r) = rels.into_iter().find(|r| r.kind == NodeKind::Artist) {
                    post_ui(UiCmd::Go(Screen::OpenPath {
                        path: r.path,
                        title: r.name,
                    }));
                    return;
                }
            }
        }
        post_ui(UiCmd::Go(Screen::Search {
            query: clean,
            service: SERVICES.by_id(&pref_id).map(|s| s.id().to_string()),
        }));
    });
}

pub fn smart_open_track_in_album(track: Track, pref_id: String) {
    if track.service_id == pref_id {
        if let Some(svc) = SERVICES.by_id(&track.service_id) {
            let rels = svc.related_paths(&NodeItem::from_track(track.clone()));
            if let Some(alb) = rels.into_iter().find(|r| r.kind == NodeKind::Album) {
                let title = track
                    .album_name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(alb.name);
                post_ui(UiCmd::Go(Screen::OpenPath { path: alb.path, title }));
                return;
            }
        }
        post_ui(UiCmd::Go(Screen::Track(track)));
        return;
    }

    RUNTIME.spawn(async move {
        if let Some(pref) = SERVICES.by_id(&pref_id) {
            if let Some(m) = find_best_track(&pref, &track.artists_str(), &track.title, track.duration_ms).await {
                let rels = pref.related_paths(&NodeItem::from_track(m.clone()));
                if let Some(alb) = rels.into_iter().find(|r| r.kind == NodeKind::Album) {
                    let title = m
                        .album_name
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(alb.name);
                    post_ui(UiCmd::Go(Screen::OpenPath { path: alb.path, title }));
                } else {
                    post_ui(UiCmd::Go(Screen::Track(m)));
                }
                return;
            }
        }
        if let Some(svc) = SERVICES.by_id(&track.service_id) {
            let rels = svc.related_paths(&NodeItem::from_track(track.clone()));
            if let Some(alb) = rels.into_iter().find(|r| r.kind == NodeKind::Album) {
                let title = track
                    .album_name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(alb.name);
                post_ui(UiCmd::Go(Screen::OpenPath { path: alb.path, title }));
                return;
            }
        }
        post_ui(UiCmd::Go(Screen::Track(track)));
    });
}

pub fn smart_play_lyric_hit(hit: LyricHit, pref_id: String) {
    RUNTIME.spawn(async move {
        for s in ordered_services(&pref_id, None) {
            if let Some(found) = find_best_track(&s, &hit.artist, &hit.title, hit.duration_ms).await {
                PLAYER.play_list(vec![found], 0, Some("По тексту".into()));
                post_ui(UiCmd::BrainWave(1.0));
                return;
            }
        }
        toast_short(format!("Не нашёл «{} — {}» — открываю поиск", hit.artist, hit.title));
        post_ui(UiCmd::Go(Screen::Search {
            query: format!("{} {}", hit.artist, hit.title),
            service: None,
        }));
    });
}

pub fn smart_open_lyric_hit_in_album(hit: LyricHit, pref_id: String) {
    RUNTIME.spawn(async move {
        for s in ordered_services(&pref_id, None) {
            if let Some(found) = find_best_track(&s, &hit.artist, &hit.title, hit.duration_ms).await {
                let rels = s.related_paths(&NodeItem::from_track(found.clone()));
                if let Some(alb) = rels.into_iter().find(|r| r.kind == NodeKind::Album) {
                    let title = found
                        .album_name
                        .clone()
                        .filter(|x| !x.is_empty())
                        .unwrap_or(alb.name);
                    post_ui(UiCmd::Go(Screen::OpenPath { path: alb.path, title }));
                } else {
                    post_ui(UiCmd::Go(Screen::Track(found)));
                }
                return;
            }
        }
        post_ui(UiCmd::Go(Screen::Search {
            query: format!("{} {}", hit.artist, hit.title),
            service: None,
        }));
    });
}

async fn find_artist_node(
    svc: &Arc<dyn MusicService>,
    query: &str,
    target_norm: &str,
) -> Option<NodeItem> {
    let root = svc
        .root_nodes()
        .into_iter()
        .find(|n| n.searchable && n.content_kind == NodeKind::Artist)?;
    let spec = svc.specify_search(&root, query);
    let items = svc.get_node_content(&spec.path, Some(0)).await.ok()?;
    items
        .into_iter()
        .filter(|n| n.kind == NodeKind::Artist)
        .filter_map(|n| {
            let nn = norm(&n.name);
            let score = if nn == target_norm {
                100
            } else if !nn.is_empty() && (nn.contains(target_norm) || target_norm.contains(&nn)) {
                60
            } else {
                10
            };
            (score >= 50).then_some((score, n))
        })
        .max_by_key(|(s, _)| *s)
        .map(|(_, n)| n)
}

async fn find_best_track(
    svc: &Arc<dyn MusicService>,
    artist: &str,
    title: &str,
    duration_ms: i64,
) -> Option<Track> {
    let root = svc
        .root_nodes()
        .into_iter()
        .find(|n| n.searchable && n.content_kind == NodeKind::Track)?;
    let q = format!("{artist} {title}").trim().to_string();
    let spec = svc.specify_search(&root, &q);
    let items = svc.get_node_content(&spec.path, Some(0)).await.ok()?;
    let nt = norm(title);
    let na = norm(artist);
    items
        .into_iter()
        .filter_map(|n| n.track)
        .filter_map(|t| {
            let tt = norm(&t.full_title());
            let ta = norm(&t.artists_str());
            if nt.is_empty() || tt.is_empty() || !(tt.contains(&nt) || nt.contains(&tt)) {
                return None;
            }
            let mut score = if tt == nt { 60 } else { 35 };
            if !na.is_empty() && (ta.contains(&na) || na.contains(&ta)) {
                score += 40;
            }
            if duration_ms > 0 && t.duration_ms > 0 && (t.duration_ms - duration_ms).abs() < 6000 {
                score += 20;
            }
            (score >= 50).then_some((score, t))
        })
        .max_by_key(|(s, _)| *s)
        .map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_json_roundtrip() {
        let screens = vec![
            Screen::Home,
            Screen::Favorites,
            Screen::History,
            Screen::Downloads,
            Screen::Settings,
            Screen::Search {
                query: "daft punk".into(),
                service: Some("ynd".into()),
            },
            Screen::OpenPath {
                path: "/ynd/album/123".into(),
                title: "Discovery".into(),
            },
        ];
        for s in screens {
            let json = serde_json::to_string(&s).expect("serialize screen");
            let back: Screen = serde_json::from_str(&json).expect("deserialize screen");
            assert!(s.same_route(&back), "roundtrip mismatch for {json}");
        }
    }

    #[test]
    fn immersion_manual_works_when_auto_off() {
        let mut imm = ImmersionState::new();
        imm.last_activity_ms = now_ms() - 5_000;

        // With auto_enabled = false, idle alone must NOT trigger fullscreen
        imm.tick(
            0.05,
            false,
            true,
            true,
            false,
            true,
            DeckStatus::Playing,
            true,
            false,
            false,
            false,
            false,
            0.0,
        );
        assert_eq!(imm.depth, 0.0, "auto_off should stay at depth 0 on idle");

        // Manual enter_now works even with auto_enabled = false and motion = true
        imm.enter_now(true, true);
        imm.tick(
            0.05,
            false,
            true,
            true,
            false,
            true,
            DeckStatus::Playing,
            true,
            false,
            false,
            false,
            false,
            0.0,
        );
        assert!(imm.depth > 0.0, "manual fullscreen must raise depth with motion=true");

        // Manual enter_now also works when motion = false (fullscreen cannot be disabled)
        imm.tick(
            0.05,
            false,
            true,
            false,
            false,
            true,
            DeckStatus::Playing,
            true,
            false,
            false,
            false,
            false,
            0.0,
        );
        assert_eq!(imm.depth, 1.0, "manual fullscreen must reach depth 1.0 even with motion=false");

        // Wake exits fullscreen cleanly
        assert!(imm.wake(true));
        imm.tick(
            0.05,
            false,
            true,
            false,
            false,
            true,
            DeckStatus::Playing,
            true,
            false,
            false,
            false,
            false,
            0.0,
        );
        assert_eq!(imm.depth, 0.0, "wake(true) must exit fullscreen cleanly");
    }
}
