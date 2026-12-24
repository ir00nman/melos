use crate::audio::analyzer::ANALYZER;
use crate::audio::engine::{
    AudioBackendInfo, AudioEngine, AudioOutputDevice, DeckHandle, DeckStatus, EqParams,
};
use crate::audio::eq::{VLC_PRESETS, VLC_UNITY_PREAMP};
use crate::audio::track_analysis::TRACK_ANALYSIS;
use crate::core::model::{NodeItem, Track};
use crate::core::{now_ms, toast_error, toast_short, RUNTIME, SETTINGS};
use crate::library::{LIBRARY, SERVICE_LIKES};
use crate::services::SERVICES;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use rand::seq::SliceRandom;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RepeatMode::Off => "OFF",
            RepeatMode::All => "ALL",
            RepeatMode::One => "ONE",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "ALL" => RepeatMode::All,
            "ONE" => RepeatMode::One,
            _ => RepeatMode::Off,
        }
    }
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Best,
    Normal,
    Economy,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Best => "Лучшее",
            Quality::Normal => "Обычное",
            Quality::Economy => "Экономия",
        }
    }
    pub fn max_kbps(self) -> u32 {
        match self {
            Quality::Best => 100_000,
            Quality::Normal => 192,
            Quality::Economy => 128,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Best => "BEST",
            Quality::Normal => "NORMAL",
            Quality::Economy => "ECONOMY",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "NORMAL" => Quality::Normal,
            "ECONOMY" => Quality::Economy,
            _ => Quality::Best,
        }
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct RadioState {
    pub service_id: String,
    pub path: String,
    pub title: String,
    pub cursor: Option<String>,
    pub radio_gen: u64,
}

struct PlayerInner {
    queue: Vec<Track>,
    index: isize,
    order: Vec<usize>,
    context: Option<String>,
    radio: Option<RadioState>,
    deck: Option<Arc<DeckHandle>>,
    xf_deck: Option<Arc<DeckHandle>>,
    status_override: Option<DeckStatus>,
    shuffle: bool,
    repeat: RepeatMode,
    quality: Quality,
    normalize: bool,
    eq_on: bool,
    eq_preset: String,
    eq_amps: [f32; 10],
    eq_preamp: f32,
    xf_on: bool,
    xf_out_sec: f32,
    xf_in_sec: f32,
    xf_no_same_album: bool,
    like_failed_at: i64,
    started_at_ms: i64,
    saved_pos_ms: i64,
    consec_errors: u32,
}

pub struct Player {
    engine: Lazy<Arc<AudioEngine>>,
    inner: RwLock<PlayerInner>,
    play_gen: AtomicU64,
    radio_gen_seq: AtomicU64,
    fading_gen: AtomicU64,
    xf_attempted_gen: AtomicU64,
    extending_radio: AtomicBool,
    want_play_after_extend: AtomicBool,
    extend_wait_gen: AtomicU64,
    rev: AtomicU64,
    last_end_handled: AtomicU64,
    fallback_tried_gen: AtomicU64,
    seek_seq: AtomicU64,
    last_play_tick: parking_lot::Mutex<Option<std::time::Instant>>,
    like_gens: parking_lot::Mutex<std::collections::HashMap<String, u64>>,
    murglar_eq_cache: parking_lot::Mutex<Option<(std::time::Instant, bool)>>,
}

struct ExtendingGuard;
impl Drop for ExtendingGuard {
    fn drop(&mut self) {
        PLAYER.extending_radio.store(false, Ordering::SeqCst);
    }
}

impl Player {
    fn new() -> Self {
        let shuffle = SETTINGS.bool("shuffle").unwrap_or(false);
        let repeat = SETTINGS
            .string("repeat")
            .map(|s| RepeatMode::parse(&s))
            .unwrap_or(RepeatMode::Off);
        let quality = SETTINGS
            .string("quality")
            .map(|s| Quality::parse(&s))
            .unwrap_or(Quality::Best);
        let normalize = SETTINGS.bool("normalize.v2").unwrap_or(false);
        let eq_preset = SETTINGS.string("eq.preset").unwrap_or_else(|| "custom".into());
        let eq_on = SETTINGS.bool("eq.on").unwrap_or(false);
        let eq_amps = SETTINGS
            .string("eq.amps")
            .and_then(|s| {
                let v: Vec<f32> = s
                    .split(',')
                    .filter_map(|x| x.trim().parse::<f32>().ok())
                    .map(|x| if x.is_finite() { x.clamp(-20.0, 20.0) } else { 0.0 })
                    .collect();
                if v.len() == 10 {
                    let mut a = [0.0; 10];
                    a.copy_from_slice(&v);
                    Some(a)
                } else {
                    None
                }
            })
            .unwrap_or([0.0; 10]);
        let eq_preamp = SETTINGS
            .f64("eq.preamp")
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-20.0, 20.0))
            .unwrap_or(VLC_UNITY_PREAMP);
        let xf_on = SETTINGS.bool("xf.on").unwrap_or(false);
        let xf_out_sec = SETTINGS
            .f64("xf.out")
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.5, 15.0))
            .unwrap_or(4.0);
        let xf_in_sec = SETTINGS
            .f64("xf.in")
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.5, 15.0))
            .unwrap_or(4.0);
        let xf_no_same_album = SETTINGS.bool("xf.sameAlbum").unwrap_or(true);

        Self {
            engine: Lazy::new(AudioEngine::new),
            inner: RwLock::new(PlayerInner {
                queue: Vec::new(),
                index: -1,
                order: Vec::new(),
                context: None,
                radio: None,
                deck: None,
                xf_deck: None,
                status_override: None,
                shuffle,
                repeat,
                quality,
                normalize,
                eq_on,
                eq_preset,
                eq_amps,
                eq_preamp,
                xf_on,
                xf_out_sec,
                xf_in_sec,
                xf_no_same_album,
                like_failed_at: 0,
                started_at_ms: 0,
                saved_pos_ms: 0,
                consec_errors: 0,
            }),
            play_gen: AtomicU64::new(0),
            radio_gen_seq: AtomicU64::new(0),
            fading_gen: AtomicU64::new(0),
            xf_attempted_gen: AtomicU64::new(0),
            extending_radio: AtomicBool::new(false),
            want_play_after_extend: AtomicBool::new(false),
            extend_wait_gen: AtomicU64::new(0),
            rev: AtomicU64::new(1),
            last_end_handled: AtomicU64::new(0),
            fallback_tried_gen: AtomicU64::new(0),
            seek_seq: AtomicU64::new(0),
            last_play_tick: parking_lot::Mutex::new(None),
            like_gens: parking_lot::Mutex::new(std::collections::HashMap::new()),
            murglar_eq_cache: parking_lot::Mutex::new(None),
        }
    }

    fn try_begin_fade(&self, start_gen: u64) -> bool {
        let mut cur = self.fading_gen.load(Ordering::Acquire);
        loop {
            if cur == start_gen {
                return false;
            }
            match self.fading_gen.compare_exchange_weak(
                cur,
                start_gen,
                Ordering::SeqCst,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn end_fade(&self, start_gen: u64) {
        let _ = self
            .fading_gen
            .compare_exchange(start_gen, 0, Ordering::SeqCst, Ordering::Relaxed);
    }

    fn is_fading_current(&self) -> bool {
        let g = self.play_gen.load(Ordering::Acquire);
        g != 0 && self.fading_gen.load(Ordering::Acquire) == g
    }

    fn handle_play_error(&self, gen: u64, msg: String) {
        if self.last_end_handled.swap(gen, Ordering::SeqCst) == gen {
            return;
        }
        let errs = {
            let mut g = self.inner.write();
            g.consec_errors += 1;
            g.consec_errors
        };
        if errs >= 3 {
            toast_error(format!("Остановлено после 3 ошибок подряд ({msg})"));
            Lazy::force(&self.engine);
            let mut g = self.inner.write();
            if let Some(d) = g.deck.take() {
                self.engine.remove_deck(&d);
            }
            if let Some(d) = g.xf_deck.take() {
                self.engine.remove_deck(&d);
            }
            g.consec_errors = 0;
            g.status_override = Some(DeckStatus::Error);
        } else {
            toast_error(msg);
            // Пауза перед переходом к следующему треку (как в Kotlin Player.kt), чтобы не пролистать очередь за долю секунды
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                if PLAYER.play_gen.load(Ordering::SeqCst) == gen {
                    PLAYER.next();
                }
            });
        }
    }

    pub fn start_background_watcher(&self) {
        // Прогреваем AudioEngine в фоновом потоке, чтобы первый Play не блокировал UI и не держал inner.write()
        RUNTIME.spawn_blocking(|| {
            Lazy::force(&PLAYER.engine);
        });
        RUNTIME.spawn(async {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                PLAYER.poll_tick().await;
            }
        });
    }

    async fn poll_tick(&self) {
        // 1. Check natural track finish
        let (
            finished,
            errored,
            is_playing,
            ever_played,
            err_msg,
            cur_track,
            consec_errors,
            cur_gen,
            pos,
            len,
            xf_on,
            xf_out,
            xf_in,
            xf_no_alb,
        ) = {
            let g = self.inner.read();
            let fin = g.deck.as_ref().map(|d| d.is_finished()).unwrap_or(false);
            let err = g.deck.as_ref().map(|d| d.is_errored()).unwrap_or(false);
            let playing = g
                .deck
                .as_ref()
                .map(|d| d.status() == DeckStatus::Playing)
                .unwrap_or(false);
            let played = g.deck.as_ref().map(|d| d.ever_played()).unwrap_or(false);
            let emsg = if err {
                g.deck.as_ref().and_then(|d| d.error_message())
            } else {
                None
            };
            let tr = if (err || playing) && g.index >= 0 {
                g.queue.get(g.index as usize).cloned()
            } else {
                None
            };
            let pos = g.deck.as_ref().map(|d| d.time_ms()).unwrap_or(0);
            let len = g
                .deck
                .as_ref()
                .map(|d| d.length_ms())
                .filter(|&l| l > 0)
                .or_else(|| g.queue.get(g.index as usize).map(|t| t.duration_ms))
                .unwrap_or(0);
            (
                fin,
                err,
                playing,
                played,
                emsg,
                tr,
                g.consec_errors,
                self.play_gen.load(Ordering::Relaxed),
                pos,
                len,
                g.xf_on,
                g.xf_out_sec,
                g.xf_in_sec,
                g.xf_no_same_album,
            )
        };

        if is_playing && self.engine.is_output_connected() {
            let now = std::time::Instant::now();
            let dt_ms = {
                let mut prev = self.last_play_tick.lock();
                let d = prev
                    .map(|p| now.saturating_duration_since(p).as_millis().min(2000) as u64)
                    .unwrap_or(0);
                *prev = Some(now);
                d
            };
            if dt_ms > 0 {
                crate::library::STATS.add_listened_ms(cur_track.as_ref(), dt_ms);
            }
            if consec_errors > 0 {
                self.inner.write().consec_errors = 0;
            }
        } else {
            *self.last_play_tick.lock() = None;
        }

        if finished && !self.is_fading_current() {
            if self.last_end_handled.swap(cur_gen, Ordering::SeqCst) != cur_gen {
                self.inner.write().consec_errors = 0;
                self.on_track_end(true);
            }
            return;
        }
        if errored {
            let mut cur_track = cur_track;
            let detail = err_msg.unwrap_or_else(|| "ошибка декодирования/потока".to_string());
            if !ever_played {
                if let Some(track) = cur_track.take() {
                    if self.fallback_tried_gen.swap(cur_gen, Ordering::SeqCst) != cur_gen {
                        let (eq, start_ms) = {
                            let mut g = self.inner.write();
                            if let Some(old) = g.deck.take() {
                                self.engine.remove_deck(&old);
                            }
                            g.status_override = Some(DeckStatus::Opening);
                            (self.eq_params_locked(&g), g.saved_pos_ms)
                        };
                        let gain = self.linear_gain_for(Some(&track));
                        RUNTIME.spawn(async move {
                            let fb = match SERVICES.by_id(&track.service_id) {
                                Some(svc) => svc.resolve_fallback_source(&track).await.ok().flatten(),
                                None => None,
                            };
                            if PLAYER.play_gen.load(Ordering::SeqCst) != cur_gen {
                                return;
                            }
                            if let Some(src) = fb {
                                if let Some(url) = src.url {
                                    let is_hls =
                                        src.container == crate::core::model::StreamContainer::Hls;
                                    let ua = src.user_agent.clone();
                                    let deck = PLAYER.engine.spawn_deck(
                                        url.clone(),
                                        src.ext,
                                        is_hls,
                                        ua.clone(),
                                        start_ms,
                                        gain,
                                        1.0,
                                        eq,
                                        true,
                                    );
                                    {
                                        let mut g = PLAYER.inner.write();
                                        if PLAYER.play_gen.load(Ordering::SeqCst) != cur_gen
                                            || g.status_override == Some(DeckStatus::Paused)
                                        {
                                            PLAYER.engine.remove_deck(&deck);
                                            return;
                                        }
                                        if let Some(prev) = g.deck.replace(deck.clone()) {
                                            PLAYER.engine.remove_deck(&prev);
                                        }
                                        PLAYER.engine.stop_all_except(&deck);
                                        g.status_override = None;
                                    }
                                    TRACK_ANALYSIS.request(
                                        &track.media_id,
                                        &url,
                                        is_hls,
                                        ua.as_deref(),
                                    );
                                    PLAYER.rev.fetch_add(1, Ordering::Relaxed);
                                    return;
                                }
                            }
                            PLAYER.inner.write().status_override = Some(DeckStatus::Error);
                            PLAYER.handle_play_error(
                                cur_gen,
                                format!("{}: {detail}", track.title),
                            );
                        });
                        return;
                    }
                    self.handle_play_error(cur_gen, format!("{}: {detail}", track.title));
                    return;
                }
            }
            let msg = match cur_track {
                Some(t) => format!("{}: {detail}", t.title),
                None => format!("Ошибка воспроизведения: {detail}"),
            };
            self.handle_play_error(cur_gen, msg);
            return;
        }

        // 2. Auto-crossfade watcher (spawned asynchronously so poll_tick never freezes)
        // На Windows libVLC (mmdevice) громкость общая на процесс WASAPI — два параллельных плеера конфликтуют
        let can_dual_xf = !(cfg!(target_os = "windows") && self.engine.is_vlc());
        let repeat = self.inner.read().repeat;
        if xf_on
            && can_dual_xf
            && repeat != RepeatMode::One
            && !self.is_fading_current()
            && self.xf_attempted_gen.load(Ordering::Acquire) != cur_gen
            && self.status() == DeckStatus::Playing
            && len > 15_000
        {
            let lead_ms = (xf_out * 1000.0) as i64;
            let left = len - pos;
            if left > 200 && left <= lead_ms {
                if let Some(next_idx) = self.next_index_for(true) {
                    let same_album = {
                        let g = self.inner.read();
                        if xf_no_alb {
                            let cur = g.queue.get(g.index as usize);
                            let nxt = g.queue.get(next_idx);
                            match (cur, nxt) {
                                (Some(a), Some(b)) => a.album_id.is_some() && a.album_id == b.album_id,
                                _ => false,
                            }
                        } else {
                            false
                        }
                    };
                    if !same_album && self.try_begin_fade(cur_gen) {
                        self.xf_attempted_gen.store(cur_gen, Ordering::Release);
                        let dur_ms = (left.min((xf_in * 1000.0) as i64)).clamp(400, 15_000);
                        RUNTIME.spawn(async move {
                            PLAYER.crossfade_to(next_idx, dur_ms, cur_gen, false).await;
                            PLAYER.end_fade(cur_gen);
                        });
                    }
                }
            }
        }
    }

    async fn crossfade_to(
        &self,
        next_idx: usize,
        dur_ms: i64,
        start_gen: u64,
        fallback_on_fail: bool,
    ) {
        let (track, old_track, eq) = {
            let g = self.inner.read();
            let Some(t) = g.queue.get(next_idx).cloned() else { return; };
            let ot = if g.index >= 0 { g.queue.get(g.index as usize).cloned() } else { None };
            (t, ot, self.eq_params_locked(&g))
        };
        let resolved = Self::resolve_track_url(&track).await;
        let url_and_src = match resolved {
            Ok(src) => src.url.clone().map(|u| (u, src)),
            Err(_) => None,
        };
        let Some((url, src)) = url_and_src else {
            if fallback_on_fail && self.play_gen.load(Ordering::SeqCst) == start_gen {
                self.play_index(next_idx, 0);
            }
            return;
        };
        if self.play_gen.load(Ordering::SeqCst) != start_gen {
            return;
        }
        // Если пользователь поставил паузу пока резолвился следующий трек — не запускаем его самопроизвольно
        {
            let g = self.inner.read();
            if g.status_override == Some(DeckStatus::Paused)
                || g.deck.as_ref().is_some_and(|d| d.status() == DeckStatus::Paused)
            {
                return;
            }
        }

        let is_hls = src.container == crate::core::model::StreamContainer::Hls;
        let ua = src.user_agent.clone();
        let old_deck = self.inner.read().deck.clone();
        let init_rg = self.linear_gain_for(Some(&track));
        let new_deck = self.engine.spawn_deck(
            url.clone(),
            src.ext,
            is_hls,
            ua.clone(),
            0,
            init_rg,
            0.0,
            eq,
            false,
        );
        {
            let mut g = self.inner.write();
            if self.play_gen.load(Ordering::SeqCst) != start_gen
                || g.queue.get(next_idx).map(|t| &t.media_id) != Some(&track.media_id)
            {
                self.engine.remove_deck(&new_deck);
                return;
            }
            if let Some(prev_xf) = g.xf_deck.replace(new_deck.clone()) {
                self.engine.remove_deck(&prev_xf);
            }
        }
        TRACK_ANALYSIS.request(&track.media_id, &url, is_hls, ua.as_deref());

        // Ждём пока новый трек откроется и начнёт играть (до 4 с), чтобы не было дыры тишины
        let wait_start = now_ms();
        while new_deck.status() == DeckStatus::Opening && now_ms() - wait_start < 4000 {
            if self.play_gen.load(Ordering::SeqCst) != start_gen || new_deck.is_errored() {
                self.engine.remove_deck(&new_deck);
                let mut g = self.inner.write();
                if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                    g.xf_deck = None;
                }
                drop(g);
                if new_deck.is_errored()
                    && fallback_on_fail
                    && self.play_gen.load(Ordering::SeqCst) == start_gen
                {
                    self.play_index(next_idx, 0);
                }
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Если новая дека так и не вышла из Opening за 4 с или упала в ошибку — прерываем кроссфейд
        if new_deck.status() == DeckStatus::Opening
            || new_deck.is_errored()
            || self.play_gen.load(Ordering::SeqCst) != start_gen
        {
            let failed_new = new_deck.is_errored() || new_deck.status() == DeckStatus::Opening;
            self.engine.remove_deck(&new_deck);
            let mut g = self.inner.write();
            if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                g.xf_deck = None;
            }
            drop(g);
            if failed_new
                && fallback_on_fail
                && self.play_gen.load(Ordering::SeqCst) == start_gen
            {
                self.play_index(next_idx, 0);
            }
            return;
        }

        let steps = (dur_ms / 40).max(6) as usize;
        let mut s = 1usize;
        while s <= steps {
            if self.play_gen.load(Ordering::SeqCst) != start_gen {
                self.engine.remove_deck(&new_deck);
                let mut g = self.inner.write();
                if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                    g.xf_deck = None;
                }
                return;
            }
            if new_deck.is_errored() || new_deck.is_finished() {
                self.engine.remove_deck(&new_deck);
                if let Some(ref od) = old_deck {
                    od.set_fade_gain(1.0);
                }
                let mut g = self.inner.write();
                if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                    g.xf_deck = None;
                }
                drop(g);
                if fallback_on_fail && self.play_gen.load(Ordering::SeqCst) == start_gen {
                    self.play_index(next_idx, 0);
                }
                return;
            }
            // На паузе фейд ждёт, не убегая вперёд (проверяем обе деки)
            if old_deck.as_ref().is_some_and(|d| d.status() == DeckStatus::Paused)
                || new_deck.status() == DeckStatus::Paused
            {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                continue;
            }
            let f = s as f32 / steps as f32;
            let ang = f * std::f32::consts::FRAC_PI_2;
            let live_old = self.linear_gain_for(old_track.as_ref());
            let live_new = self.linear_gain_for(Some(&track));
            if let Some(ref od) = old_deck {
                od.set_replay_gain(live_old);
                od.set_fade_gain(ang.cos());
            }
            new_deck.set_replay_gain(live_new);
            new_deck.set_fade_gain(ang.sin());
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            s += 1;
        }

        let old_played = old_deck.as_ref().map(|d| d.time_ms()).unwrap_or(0);
        let target_gain = self.linear_gain_for(Some(&track));
        {
            let mut g = self.inner.write();
            let final_idx = if g.queue.get(next_idx).map(|t| &t.media_id) == Some(&track.media_id) {
                Some(next_idx)
            } else {
                g.queue.iter().position(|t| t.media_id == track.media_id)
            };
            let Some(final_idx) = final_idx else {
                self.engine.remove_deck(&new_deck);
                if let Some(ref od) = g.deck {
                    od.set_fade_gain(1.0);
                }
                if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                    g.xf_deck = None;
                }
                return;
            };
            if self
                .play_gen
                .compare_exchange(
                    start_gen,
                    start_gen + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
            {
                self.engine.remove_deck(&new_deck);
                if g.xf_deck.as_ref().is_some_and(|d| Arc::ptr_eq(d, &new_deck)) {
                    g.xf_deck = None;
                }
                return;
            }
            if let Some(od) = g.deck.take() {
                self.engine.remove_deck(&od);
            }
            self.engine.stop_all_except(&new_deck);
            new_deck.set_replay_gain(target_gain);
            new_deck.set_fade_gain(1.0);
            g.deck = Some(new_deck.clone());
            g.xf_deck = None;
            g.status_override = None;
            g.index = final_idx as isize;
            g.started_at_ms = now_ms();
            g.saved_pos_ms = 0;
            g.consec_errors = 0;
        }
        if let Some(ref ot) = old_track {
            self.notify_service_event(ot, false, old_played.max(ot.duration_ms));
        }
        ANALYZER.flush();
        new_deck.set_feed_analyzer(true);
        LIBRARY.history.add_first(track.to_snap());
        crate::library::STATS.record_play(&track);
        self.notify_service_event(&track, true, 0);
        self.maybe_extend_radio();
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    pub fn audio_backend_info(&self) -> AudioBackendInfo {
        self.engine.backend_info()
    }
    pub fn audio_output_devices(&self) -> Vec<AudioOutputDevice> {
        self.engine.output_devices()
    }
    pub fn audio_output_device(&self) -> Option<String> {
        self.engine.selected_device()
    }
    pub fn set_audio_output_device(&self, device_id: Option<String>) {
        let need_restart = self.engine.set_output_device(device_id);
        if need_restart {
            let restart_state = {
                let mut g = self.inner.write();
                let st = g
                    .status_override
                    .or_else(|| g.deck.as_ref().map(|d| d.status()))
                    .unwrap_or(DeckStatus::Idle);
                if g.index >= 0 {
                    let pos = g
                        .deck
                        .as_ref()
                        .map(|d| d.time_ms())
                        .unwrap_or(g.saved_pos_ms)
                        .max(0);
                    if matches!(st, DeckStatus::Playing | DeckStatus::Opening | DeckStatus::Buffering) {
                        Some((g.index as usize, pos))
                    } else if st == DeckStatus::Paused && g.deck.is_some() {
                        // Сбрасываем старую деку на паузе, чтобы при нажатии Play она открылась на новом модуле вывода
                        g.saved_pos_ms = pos;
                        if let Some(d) = g.deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        if let Some(d) = g.xf_deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        self.engine.stop_all_decks();
                        g.status_override = Some(DeckStatus::Paused);
                        None
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((idx, pos)) = restart_state {
                self.play_index(idx, pos);
            }
        }
    }
    #[allow(dead_code)]
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }
    pub fn seek_seq(&self) -> u64 {
        self.seek_seq.load(Ordering::Acquire)
    }
    pub fn current(&self) -> Option<Track> {
        let g = self.inner.read();
        if g.index >= 0 {
            g.queue.get(g.index as usize).cloned()
        } else {
            None
        }
    }
    pub fn queue(&self) -> Vec<Track> {
        self.inner.read().queue.clone()
    }
    pub fn index(&self) -> isize {
        self.inner.read().index
    }
    pub fn status(&self) -> DeckStatus {
        let g = self.inner.read();
        if let Some(ov) = g.status_override {
            return ov;
        }
        g.deck.as_ref().map(|d| d.status()).unwrap_or(DeckStatus::Idle)
    }
    pub fn time_ms(&self) -> i64 {
        let g = self.inner.read();
        g.deck
            .as_ref()
            .map(|d| d.time_ms())
            .unwrap_or(g.saved_pos_ms)
    }
    pub fn audible_time_ms(&self) -> i64 {
        let g = self.inner.read();
        g.deck
            .as_ref()
            .map(|d| d.audible_time_ms())
            .unwrap_or(g.saved_pos_ms)
    }
    pub fn length_ms(&self) -> i64 {
        let g = self.inner.read();
        let d_len = g.deck.as_ref().map(|d| d.length_ms()).unwrap_or(0);
        if d_len > 0 {
            d_len
        } else if g.index >= 0 {
            g.queue.get(g.index as usize).map(|t| t.duration_ms).unwrap_or(0)
        } else {
            0
        }
    }
    pub fn has_radio(&self) -> bool {
        self.inner.read().radio.is_some()
    }
    pub fn radio_path(&self) -> Option<String> {
        self.inner.read().radio.as_ref().map(|r| r.path.clone())
    }
    pub fn has_next(&self) -> bool {
        self.next_index_for(true).is_some() || self.has_radio()
    }

    // ── Settings getters/setters ──
    pub fn shuffle(&self) -> bool { self.inner.read().shuffle }
    pub fn set_shuffle(&self, v: bool) {
        {
            let mut g = self.inner.write();
            g.shuffle = v;
            Self::rebuild_order_locked(&mut g);
        }
        SETTINGS.put_bool("shuffle", v);
    }
    pub fn repeat(&self) -> RepeatMode { self.inner.read().repeat }
    pub fn set_repeat(&self, r: RepeatMode) {
        self.inner.write().repeat = r;
        SETTINGS.put_str("repeat", r.as_str());
    }
    pub fn quality(&self) -> Quality { self.inner.read().quality }
    pub fn set_quality(&self, q: Quality) {
        self.inner.write().quality = q;
        SETTINGS.put_str("quality", q.as_str());
    }
    pub fn normalize(&self) -> bool { self.inner.read().normalize }
    pub fn set_normalize(&self, v: bool) {
        self.inner.write().normalize = v;
        SETTINGS.put_bool("normalize.v2", v);
        self.apply_volume();
    }
    pub fn eq_on(&self) -> bool { self.inner.read().eq_on }
    pub fn set_eq_on(&self, v: bool) {
        {
            let mut g = self.inner.write();
            g.eq_on = v;
        }
        SETTINGS.put_bool("eq.on", v);
        self.apply_eq();
    }
    pub fn eq_preset(&self) -> String { self.inner.read().eq_preset.clone() }
    pub fn eq_amps(&self) -> [f32; 10] { self.inner.read().eq_amps }
    pub fn eq_preamp(&self) -> f32 { self.inner.read().eq_preamp }
    pub fn set_eq_preamp(&self, v: f32) {
        let v = if v.is_finite() { v.clamp(-20.0, 20.0) } else { VLC_UNITY_PREAMP };
        {
            let mut g = self.inner.write();
            g.eq_preamp = v;
            g.eq_preset = "custom".into();
        }
        self.save_and_apply_eq();
    }
    pub fn set_eq_band(&self, band: usize, v: f32) {
        if band >= 10 { return; }
        let safe = if v.is_finite() { v.clamp(-20.0, 20.0) } else { 0.0 };
        {
            let mut g = self.inner.write();
            g.eq_amps[band] = safe;
            g.eq_preset = "custom".into();
        }
        self.save_and_apply_eq();
    }
    pub fn load_eq_preset(&self, name: &str) {
        if let Some((_, _, pre, amps)) = VLC_PRESETS.iter().find(|(id, _, _, _)| *id == name) {
            let mut g = self.inner.write();
            g.eq_preset = name.to_string();
            g.eq_preamp = *pre;
            g.eq_amps = *amps;
            g.eq_on = true;
        } else {
            let mut g = self.inner.write();
            g.eq_preset = "custom".into();
            g.eq_on = true;
        }
        self.save_and_apply_eq();
    }

    fn murglar_prefs_path() -> Option<std::path::PathBuf> {
        let candidates: Vec<std::path::PathBuf> = [
            dirs::config_dir().map(|d| d.join("Murglar/data/config/preferences/murglar.json")),
            dirs::data_dir().map(|d| d.join("Murglar/data/config/preferences/murglar.json")),
            dirs::home_dir().map(|d| d.join("Library/Application Support/Murglar/data/config/preferences/murglar.json")),
            dirs::home_dir().map(|d| d.join(".config/Murglar/data/config/preferences/murglar.json")),
        ]
        .into_iter()
        .flatten()
        .collect();
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn has_murglar_eq(&self) -> bool {
        let mut cache = self.murglar_eq_cache.lock();
        if let Some((at, val)) = *cache {
            if at.elapsed() < std::time::Duration::from_secs(30) {
                return val;
            }
        }
        let val = Self::murglar_prefs_path().is_some();
        *cache = Some((std::time::Instant::now(), val));
        val
    }

    pub fn import_murglar_eq(&self) -> bool {
        let Some(path) = Self::murglar_prefs_path() else {
            return false;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            return false;
        };
        let pre = v
            .get("equalizer_preamp")
            .or_else(|| v.get("eq_preamp"))
            .and_then(|x| x.as_f64())
            .map(|x| x as f32)
            .unwrap_or(VLC_UNITY_PREAMP);
        let mut amps = [0.0f32; 10];
        let mut found_any = false;
        if let Some(arr) = v.get("equalizer_amps").or_else(|| v.get("eq_amps")).and_then(|x| x.as_array()) {
            for (i, item) in arr.iter().take(10).enumerate() {
                if let Some(f) = item.as_f64() {
                    amps[i] = (f as f32).clamp(-20.0, 20.0);
                    found_any = true;
                }
            }
        } else {
            for (i, amp) in amps.iter_mut().enumerate() {
                if let Some(f) = v.get(format!("equalizer_band_{i}")).and_then(|x| x.as_f64()) {
                    *amp = (f as f32).clamp(-20.0, 20.0);
                    found_any = true;
                }
            }
        }
        if !found_any && (pre - VLC_UNITY_PREAMP).abs() < 0.01 {
            return false;
        }
        {
            let mut g = self.inner.write();
            g.eq_preset = "custom".into();
            g.eq_preamp = pre.clamp(-20.0, 20.0);
            g.eq_amps = amps;
            g.eq_on = true;
        }
        self.save_and_apply_eq();
        true
    }
    fn save_and_apply_eq(&self) {
        let (on, preset, pre, amps) = {
            let g = self.inner.read();
            (g.eq_on, g.eq_preset.clone(), g.eq_preamp, g.eq_amps)
        };
        SETTINGS.put_bool("eq.on", on);
        SETTINGS.put_str("eq.preset", preset);
        SETTINGS.put_f64("eq.preamp", pre as f64);
        let s = amps.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(",");
        SETTINGS.put_str("eq.amps", s);
        self.apply_eq();
    }
    fn eq_params_locked(&self, g: &PlayerInner) -> EqParams {
        EqParams {
            enabled: g.eq_on,
            vlc_preamp: g.eq_preamp,
            amps: g.eq_amps,
        }
    }
    fn apply_eq(&self) {
        let g = self.inner.read();
        let eq = self.eq_params_locked(&g);
        if let Some(ref d) = g.deck { d.set_eq(eq); }
        if let Some(ref d) = g.xf_deck { d.set_eq(eq); }
    }

    pub fn xf_on(&self) -> bool { self.inner.read().xf_on }
    pub fn set_xf_on(&self, v: bool) {
        self.inner.write().xf_on = v;
        SETTINGS.put_bool("xf.on", v);
    }
    pub fn xf_out_sec(&self) -> f32 { self.inner.read().xf_out_sec }
    pub fn set_xf_out_sec(&self, v: f32) {
        let v = if v.is_finite() { v.clamp(0.5, 15.0) } else { 4.0 };
        self.inner.write().xf_out_sec = v;
        SETTINGS.put_f64("xf.out", v as f64);
    }
    pub fn xf_in_sec(&self) -> f32 { self.inner.read().xf_in_sec }
    pub fn set_xf_in_sec(&self, v: f32) {
        let v = if v.is_finite() { v.clamp(0.5, 15.0) } else { 4.0 };
        self.inner.write().xf_in_sec = v;
        SETTINGS.put_f64("xf.in", v as f64);
    }
    pub fn xf_no_same_album(&self) -> bool { self.inner.read().xf_no_same_album }
    pub fn set_xf_no_same_album(&self, v: bool) {
        self.inner.write().xf_no_same_album = v;
        SETTINGS.put_bool("xf.sameAlbum", v);
    }

    pub fn like_failed_at(&self) -> i64 { self.inner.read().like_failed_at }

    fn linear_gain_for(&self, track: Option<&Track>) -> f32 {
        let g = self.inner.read();
        if g.normalize {
            track
                .and_then(|t| t.gain_db)
                .filter(|db| db.is_finite())
                .map(|db| {
                    let mut f = 10f32.powf(db.clamp(-24.0, 24.0) / 20.0);
                    if let Some(pk) = track
                        .and_then(|t| t.peak)
                        .filter(|p| p.is_finite() && *p > 0.0)
                    {
                        f = f.min(1.0 / pk);
                    }
                    if f.is_finite() { f.clamp(0.25, 2.0) } else { 1.0 }
                })
                .unwrap_or(1.0)
        } else {
            1.0
        }
    }

    fn effective_linear_gain(&self) -> f32 {
        let cur = self.current();
        self.linear_gain_for(cur.as_ref())
    }

    fn apply_volume(&self) {
        let gain = self.effective_linear_gain();
        if let Some(ref d) = self.inner.read().deck {
            d.set_replay_gain(gain);
        }
    }

    fn cancel_crossfade_locked(&self, g: &mut PlayerInner) {
        if g.xf_deck.is_some() || self.is_fading_current() {
            self.play_gen.fetch_add(1, Ordering::SeqCst);
            if let Some(xf) = g.xf_deck.take() {
                self.engine.remove_deck(&xf);
            }
            if let Some(ref d) = g.deck {
                d.set_fade_gain(1.0);
            }
        }
    }

    fn rebuild_order_locked(g: &mut PlayerInner) {
        let n = g.queue.len();
        let mut ord: Vec<usize> = (0..n).collect();
        if g.shuffle && n > 1 {
            let cur = g.index.max(0) as usize;
            ord.retain(|&i| i != cur);
            ord.shuffle(&mut rand::thread_rng());
            if cur < n {
                ord.insert(0, cur);
            }
        }
        g.order = ord;
    }

    // ── Playback actions ──

    pub fn play_list(&self, tracks: Vec<Track>, start: usize, context: Option<String>) {
        if tracks.is_empty() {
            return;
        }
        let idx = start.min(tracks.len() - 1);
        {
            let mut g = self.inner.write();
            g.radio = None;
            g.queue = tracks;
            g.index = idx as isize;
            g.context = context;
            g.consec_errors = 0;
            Self::rebuild_order_locked(&mut g);
        }
        self.play_index(idx, 0);
    }

    pub fn play_radio(&self, node: &NodeItem) {
        Lazy::force(&self.engine);
        let req_gen = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let rgen = self.radio_gen_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.want_play_after_extend.store(false, Ordering::SeqCst);
        let sid = node.service_id.clone();
        let path = node.path.clone();
        let title = node.name.clone();
        let cursor = node.cursor.clone();
        {
            let mut g = self.inner.write();
            if let Some(old) = g.deck.take() {
                self.engine.remove_deck(&old);
            }
            if let Some(xf) = g.xf_deck.take() {
                self.engine.remove_deck(&xf);
            }
            self.engine.stop_all_decks();
            g.status_override = Some(DeckStatus::Opening);
            g.consec_errors = 0;
            g.radio = Some(RadioState {
                service_id: sid.clone(),
                path: path.clone(),
                title: title.clone(),
                cursor: cursor.clone(),
                radio_gen: rgen,
            });
        }
        ANALYZER.flush();
        self.rev.fetch_add(1, Ordering::Relaxed);
        RUNTIME.spawn(async move {
            let clear_radio_on_cur_gen = || {
                let mut g = PLAYER.inner.write();
                if PLAYER.play_gen.load(Ordering::SeqCst) == req_gen {
                    g.status_override = None;
                    if g.queue.is_empty() {
                        g.radio = None;
                    }
                }
                PLAYER.rev.fetch_add(1, Ordering::Relaxed);
            };
            let Some(svc) = SERVICES.by_id(&sid) else {
                clear_radio_on_cur_gen();
                return;
            };
            let mut cur_cursor = cursor;
            let mut picked_tracks: Vec<Track> = Vec::new();
            let mut last_err: Option<anyhow::Error> = None;
            for _ in 0..3 {
                match svc.get_radio_next(&path, cur_cursor.as_deref()).await {
                    Ok(upd) => {
                        if PLAYER.play_gen.load(Ordering::SeqCst) != req_gen {
                            return;
                        }
                        cur_cursor = upd.cursor;
                        if upd.tracks.is_empty() {
                            break;
                        }
                        let filtered: Vec<Track> = upd
                            .tracks
                            .into_iter()
                            .filter(|t| !LIBRARY.is_disliked(t))
                            .collect();
                        if !filtered.is_empty() {
                            picked_tracks = filtered;
                            break;
                        }
                    }
                    Err(e) => {
                        last_err = Some(e);
                        break;
                    }
                }
            }
            if PLAYER.play_gen.load(Ordering::SeqCst) != req_gen {
                return;
            }
            if !picked_tracks.is_empty() {
                {
                    let mut g = PLAYER.inner.write();
                    if PLAYER.play_gen.load(Ordering::SeqCst) != req_gen {
                        return;
                    }
                    g.radio = Some(RadioState {
                        service_id: sid,
                        path,
                        title: title.clone(),
                        cursor: cur_cursor,
                        radio_gen: rgen,
                    });
                    g.queue = picked_tracks;
                    g.index = 0;
                    g.context = Some(title);
                    Self::rebuild_order_locked(&mut g);
                }
                PLAYER.play_index(0, 0);
            } else if let Some(e) = last_err {
                clear_radio_on_cur_gen();
                toast_error(format!("Волна: {e}"));
            } else {
                clear_radio_on_cur_gen();
                toast_error("Волна не вернула новых треков");
            }
        });
    }

    fn maybe_extend_radio(&self) {
        let (radio, left) = {
            let g = self.inner.read();
            let left = if g.index >= 0 {
                // В режиме волны shuffle не применяется — считаем остаток линейно
                g.queue.len().saturating_sub(g.index as usize + 1)
            } else {
                0
            };
            (g.radio.clone(), left)
        };
        let Some(r) = radio else { return };
        if left > 3 || self.extending_radio.swap(true, Ordering::SeqCst) {
            return;
        }
        RUNTIME.spawn(async move {
            let _guard = ExtendingGuard;
            let mut first_added_idx: Option<usize> = None;
            if let Some(svc) = SERVICES.by_id(&r.service_id) {
                let mut cur_cursor = r.cursor;
                for _ in 0..3 {
                    let Ok(upd) = svc.get_radio_next(&r.path, cur_cursor.as_deref()).await else {
                        break;
                    };
                    cur_cursor = upd.cursor.clone();
                    let mut added = 0usize;
                    {
                        let mut g = PLAYER.inner.write();
                        if g.radio.as_ref().map(|x| x.radio_gen) != Some(r.radio_gen) {
                            break;
                        }
                        if let Some(rad) = g.radio.as_mut() {
                            rad.cursor = cur_cursor.clone();
                        }
                        let mut existing: std::collections::HashSet<String> =
                            g.queue.iter().map(|t| t.media_id.clone()).collect();
                        let start_idx = g.queue.len();
                        for t in upd.tracks {
                            if !LIBRARY.is_disliked(&t) && existing.insert(t.media_id.clone()) {
                                let new_idx = g.queue.len();
                                g.queue.push(t);
                                g.order.push(new_idx);
                                added += 1;
                            }
                        }
                        if added > 0 && first_added_idx.is_none() {
                            first_added_idx = Some(start_idx);
                        }
                    }
                    if added > 0 {
                        break;
                    }
                }
            }
            drop(_guard);
            PLAYER.rev.fetch_add(1, Ordering::Relaxed);
            // Если пока шла фоновая подгрузка, пользователь нажал «Следующий» / дизлайк на последнем треке — сразу играем новый трек
            if PLAYER.want_play_after_extend.swap(false, Ordering::SeqCst) {
                let wait_gen = PLAYER.extend_wait_gen.load(Ordering::SeqCst);
                if PLAYER.play_gen.load(Ordering::SeqCst) == wait_gen {
                    if let Some(idx) = first_added_idx.or_else(|| PLAYER.next_index_for(false)) {
                        PLAYER.play_index(idx, 0);
                    } else {
                        let mut g = PLAYER.inner.write();
                        if PLAYER.play_gen.load(Ordering::SeqCst) == wait_gen {
                            g.status_override = None;
                        }
                        drop(g);
                        toast_error("Волна не вернула новых треков");
                    }
                }
            }
        });
    }

    #[allow(dead_code)]
    pub fn play_next(&self, track: Track) {
        let mut g = self.inner.write();
        if g.queue.is_empty() {
            drop(g);
            self.play_list(vec![track], 0, None);
            return;
        }
        let pos = (g.index + 1).clamp(0, g.queue.len() as isize) as usize;
        g.queue.insert(pos, track);
        // Сохраняем порядок shuffle, вставляя трек строго сразу после текущего
        for x in &mut g.order {
            if *x >= pos {
                *x += 1;
            }
        }
        let cur = g.index.max(0) as usize;
        if let Some(cur_pos) = g.order.iter().position(|&i| i == cur) {
            g.order.insert(cur_pos + 1, pos);
        } else {
            g.order.push(pos);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        toast_short("Сыграет следующим");
    }

    pub fn enqueue(&self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let empty = self.inner.read().queue.is_empty();
        if empty {
            self.play_list(tracks, 0, None);
            return;
        }
        let mut g = self.inner.write();
        let old_len = g.queue.len();
        g.queue.extend(tracks);
        let new_len = g.queue.len();
        if g.order.len() == old_len {
            let mut tail: Vec<usize> = (old_len..new_len).collect();
            if g.shuffle && tail.len() > 1 {
                tail.shuffle(&mut rand::thread_rng());
            }
            g.order.extend(tail);
        } else {
            Self::rebuild_order_locked(&mut g);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        toast_short("Добавлено в очередь");
    }

    pub fn jump(&self, idx: usize) {
        let valid = {
            let mut g = self.inner.write();
            let ok = idx < g.queue.len();
            if ok {
                g.consec_errors = 0;
            }
            ok
        };
        if valid {
            self.play_index(idx, 0);
        }
    }

    pub fn remove_at(&self, idx: usize) {
        let need_play = {
            let mut g = self.inner.write();
            if idx >= g.queue.len() {
                return;
            }
            self.cancel_crossfade_locked(&mut g);
            let old_len = g.queue.len();
            g.queue.remove(idx);
            let cur = g.index;
            let res = if g.queue.is_empty() {
                self.play_gen.fetch_add(1, Ordering::SeqCst);
                g.index = -1;
                g.status_override = None;
                g.saved_pos_ms = 0;
                if let Some(d) = g.deck.take() {
                    self.engine.remove_deck(&d);
                }
                if let Some(d) = g.xf_deck.take() {
                    self.engine.remove_deck(&d);
                }
                self.engine.stop_all_decks();
                None
            } else if (idx as isize) < cur {
                g.index -= 1;
                None
            } else if idx as isize == cur {
                let next = (idx).min(g.queue.len() - 1);
                g.index = next as isize;
                Some(next)
            } else {
                None
            };
            if g.order.len() == old_len {
                g.order.retain(|&i| i != idx);
                for x in &mut g.order {
                    if *x > idx {
                        *x -= 1;
                    }
                }
            } else {
                Self::rebuild_order_locked(&mut g);
            }
            res
        };
        if let Some(n) = need_play {
            self.play_index(n, 0);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    pub fn move_item(&self, from: usize, to: usize) {
        let mut g = self.inner.write();
        if from >= g.queue.len() || to >= g.queue.len() || from == to {
            return;
        }
        self.cancel_crossfade_locked(&mut g);
        let old_len = g.queue.len();
        let item = g.queue.remove(from);
        g.queue.insert(to, item);
        let cur = g.index;
        if cur == from as isize {
            g.index = to as isize;
        } else if (from as isize) < cur && (to as isize) >= cur {
            g.index -= 1;
        } else if (from as isize) > cur && (to as isize) <= cur {
            g.index += 1;
        }
        if g.order.len() == old_len {
            // Обновляем индексы в g.order без перетасовки остальной очереди
            for x in &mut g.order {
                if *x == from {
                    *x = to;
                } else if from < to && *x > from && *x <= to {
                    *x -= 1;
                } else if from > to && *x >= to && *x < from {
                    *x += 1;
                }
            }
        } else {
            Self::rebuild_order_locked(&mut g);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    pub fn toggle(&self) {
        let st = self.status();
        match st {
            DeckStatus::Playing => self.pause(),
            DeckStatus::Opening | DeckStatus::Buffering => {
                // Повторное нажатие во время загрузки отменяет зависшее открытие и ставит чистую паузу
                self.play_gen.fetch_add(1, Ordering::SeqCst);
                self.want_play_after_extend.store(false, Ordering::SeqCst);
                let mut g = self.inner.write();
                if let Some(d) = g.deck.take() {
                    self.engine.remove_deck(&d);
                }
                if let Some(d) = g.xf_deck.take() {
                    self.engine.remove_deck(&d);
                }
                self.engine.stop_all_decks();
                g.status_override = if g.index >= 0 {
                    Some(DeckStatus::Paused)
                } else {
                    None
                };
                self.rev.fetch_add(1, Ordering::Relaxed);
            }
            DeckStatus::Paused => {
                let (has_deck, idx, pos) = {
                    let g = self.inner.read();
                    (g.deck.is_some(), g.index, g.saved_pos_ms)
                };
                if has_deck {
                    self.resume();
                } else if idx >= 0 {
                    self.play_index(idx as usize, pos);
                }
            }
            _ => {
                let (idx, pos) = {
                    let g = self.inner.read();
                    (g.index, g.saved_pos_ms)
                };
                if idx >= 0 {
                    self.play_index(idx as usize, pos);
                }
            }
        }
    }

    pub fn pause(&self) {
        let mut g = self.inner.write();
        if g.status_override == Some(DeckStatus::Opening) {
            // Отменяем асинхронный резолв/открытие, чтобы трек не заиграл самопроизвольно после паузы
            self.play_gen.fetch_add(1, Ordering::SeqCst);
            self.want_play_after_extend.store(false, Ordering::SeqCst);
            if let Some(d) = g.deck.take() {
                self.engine.remove_deck(&d);
            }
            if let Some(d) = g.xf_deck.take() {
                self.engine.remove_deck(&d);
            }
            self.engine.stop_all_decks();
            g.status_override = if g.index >= 0 {
                Some(DeckStatus::Paused)
            } else {
                None
            };
            self.rev.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Some(ref d) = g.deck {
            d.set_paused(true);
        }
        if let Some(ref d) = g.xf_deck {
            d.set_paused(true);
        }
        self.engine.set_all_paused(true);
    }

    pub fn resume(&self) {
        let restore = {
            let mut g = self.inner.write();
            if g.deck.is_none() && g.index >= 0 {
                Some((g.index as usize, g.saved_pos_ms))
            } else {
                if g.status_override == Some(DeckStatus::Paused) && g.deck.is_some() {
                    g.status_override = None;
                }
                if let Some(ref d) = g.deck {
                    d.set_paused(false);
                }
                if let Some(ref d) = g.xf_deck {
                    d.set_paused(false);
                }
                None
            }
        };
        if let Some((idx, pos)) = restore {
            self.play_index(idx, pos);
        }
    }

    pub fn seek(&self, ms: i64) {
        let mut g = self.inner.write();
        let d_len = g.deck.as_ref().map(|d| d.length_ms()).unwrap_or(0);
        let t_len = if g.index >= 0 {
            g.queue.get(g.index as usize).map(|t| t.duration_ms).unwrap_or(0)
        } else {
            0
        };
        let len = if d_len > 0 { d_len } else { t_len };
        // На живых потоках без известной длительности не перематываем
        if len <= 0 && g.deck.is_some() {
            return;
        }
        self.cancel_crossfade_locked(&mut g);
        let clamped = if len > 0 { ms.clamp(0, len) } else { ms.max(0) };
        g.saved_pos_ms = clamped;
        if let Some(ref d) = g.deck {
            d.seek(clamped);
        }
        self.seek_seq.fetch_add(1, Ordering::Release);
    }

    pub fn seek_by(&self, delta_ms: i64) {
        let len = self.length_ms();
        let next = (self.time_ms() + delta_ms).clamp(0, len.max(0));
        self.seek(next);
    }

    fn switch_to(&self, idx: usize, allow_short_xf: bool) {
        let start_gen = self.play_gen.load(Ordering::SeqCst);
        let can_dual_xf = !(cfg!(target_os = "windows") && self.engine.is_vlc());
        let do_xf = allow_short_xf
            && can_dual_xf
            && self.xf_on()
            && self.status() == DeckStatus::Playing
            && !self.is_fading_current();
        if do_xf && self.try_begin_fade(start_gen) {
            RUNTIME.spawn(async move {
                PLAYER.crossfade_to(idx, 420, start_gen, true).await;
                PLAYER.end_fade(start_gen);
            });
        } else {
            self.play_index(idx, 0);
        }
    }

    pub fn next(&self) {
        if let Some(cur) = self.current() {
            let played = self.time_ms();
            self.notify_service_event(&cur, false, played);
        }
        if let Some(idx) = self.next_index_for(false) {
            self.switch_to(idx, true);
        } else if self.has_radio() {
            self.extend_radio_and_play_next();
        }
    }

    pub fn prev(&self) {
        if self.time_ms() > 3500 {
            self.seek(0);
            return;
        }
        let prev_idx = {
            let g = self.inner.read();
            if g.queue.is_empty() {
                None
            } else if g.radio.is_none() && g.shuffle && g.order.len() == g.queue.len() {
                let pos = g.order.iter().position(|&i| i as isize == g.index).unwrap_or(0);
                g.order[..pos]
                    .iter()
                    .rev()
                    .copied()
                    .find(|&i| !LIBRARY.is_disliked(&g.queue[i]))
                    .or_else(|| g.order.get(pos).copied())
            } else {
                let cur = g.index.max(0) as usize;
                (0..cur)
                    .rev()
                    .find(|&i| !LIBRARY.is_disliked(&g.queue[i]))
                    .or(Some(cur.min(g.queue.len() - 1)))
            }
        };
        let cur_idx = self.inner.read().index;
        if let Some(idx) = prev_idx {
            if idx as isize == cur_idx {
                self.seek(0);
            } else {
                self.switch_to(idx, true);
            }
        }
    }

    fn next_index_for(&self, natural: bool) -> Option<usize> {
        let g = self.inner.read();
        if g.queue.is_empty() {
            return None;
        }
        if natural && g.repeat == RepeatMode::One {
            return Some(g.index.max(0) as usize);
        }
        let n = g.queue.len();
        let cur = g.index.max(0) as usize;
        let candidates: Vec<usize> = if g.radio.is_none() && g.shuffle && g.order.len() == n {
            let pos = g.order.iter().position(|&i| i == cur).unwrap_or(0);
            let mut v: Vec<usize> = g.order[pos + 1..].to_vec();
            if g.repeat == RepeatMode::All {
                v.extend_from_slice(&g.order[..=pos]);
            }
            v
        } else {
            let mut v: Vec<usize> = ((cur + 1)..n).collect();
            if g.repeat == RepeatMode::All {
                v.extend(0..=cur);
            }
            v
        };
        candidates
            .into_iter()
            .find(|&i| !LIBRARY.is_disliked(&g.queue[i]))
    }

    fn extend_radio_and_play_next(&self) {
        let radio = self.inner.read().radio.clone();
        let Some(r) = radio else { return };
        let start_gen = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut g = self.inner.write();
            if let Some(d) = g.deck.take() {
                self.engine.remove_deck(&d);
            }
            if let Some(d) = g.xf_deck.take() {
                self.engine.remove_deck(&d);
            }
            self.engine.stop_all_decks();
            g.status_override = Some(DeckStatus::Opening);
        }
        ANALYZER.flush();
        self.rev.fetch_add(1, Ordering::Relaxed);

        // Если фоновая подгрузка волны уже идёт — не бросаем запрос, а просим её сразу запустить новый трек по завершении
        if self.extending_radio.swap(true, Ordering::SeqCst) {
            self.extend_wait_gen.store(start_gen, Ordering::SeqCst);
            self.want_play_after_extend.store(true, Ordering::SeqCst);
            // Проверяем на случай, если фоновая задача завершилась ровно между swap и store
            if !self.extending_radio.load(Ordering::SeqCst)
                && self.want_play_after_extend.swap(false, Ordering::SeqCst)
            {
                if self.play_gen.load(Ordering::SeqCst) != start_gen {
                    return;
                }
                if let Some(idx) = self.next_index_for(false) {
                    self.play_index(idx, 0);
                    return;
                }
                if self.extending_radio.swap(true, Ordering::SeqCst) {
                    self.extend_wait_gen.store(start_gen, Ordering::SeqCst);
                    self.want_play_after_extend.store(true, Ordering::SeqCst);
                    return;
                }
            } else {
                return;
            }
        }
        self.want_play_after_extend.store(false, Ordering::SeqCst);
        RUNTIME.spawn(async move {
            let _guard = ExtendingGuard;
            let mut next_to_play = None;
            if let Some(svc) = SERVICES.by_id(&r.service_id) {
                let mut cur_cursor = r.cursor;
                for _ in 0..3 {
                    let Ok(upd) = svc.get_radio_next(&r.path, cur_cursor.as_deref()).await else {
                        break;
                    };
                    cur_cursor = upd.cursor.clone();
                    {
                        let mut g = PLAYER.inner.write();
                        if g.radio.as_ref().map(|x| x.radio_gen) != Some(r.radio_gen) {
                            break;
                        }
                        if let Some(rad) = g.radio.as_mut() {
                            rad.cursor = cur_cursor.clone();
                        }
                        let mut existing: std::collections::HashSet<String> =
                            g.queue.iter().map(|t| t.media_id.clone()).collect();
                        let start_idx = g.queue.len();
                        for t in upd.tracks {
                            if !LIBRARY.is_disliked(&t) && existing.insert(t.media_id.clone()) {
                                let idx = g.queue.len();
                                g.queue.push(t);
                                g.order.push(idx);
                            }
                        }
                        if g.queue.len() > start_idx
                            && PLAYER.play_gen.load(Ordering::SeqCst) == start_gen
                        {
                            next_to_play = Some(start_idx);
                            break;
                        }
                    }
                }
            }
            drop(_guard);
            PLAYER.rev.fetch_add(1, Ordering::Relaxed);
            if let Some(i) = next_to_play {
                if PLAYER.play_gen.load(Ordering::SeqCst) == start_gen {
                    PLAYER.play_index(i, 0);
                }
            } else if PLAYER.play_gen.load(Ordering::SeqCst) == start_gen {
                let mut g = PLAYER.inner.write();
                if PLAYER.play_gen.load(Ordering::SeqCst) == start_gen {
                    g.status_override = None;
                }
                drop(g);
                toast_error("Волна не вернула новых треков");
            }
        });
    }

    fn on_track_end(&self, natural: bool) {
        if let Some(cur) = self.current() {
            let dur = cur.duration_ms.max(self.time_ms());
            self.notify_service_event(&cur, false, dur);
        }
        if natural {
            self.inner.write().saved_pos_ms = 0;
        }
        if let Some(idx) = self.next_index_for(natural) {
            self.play_index(idx, 0);
        } else if self.has_radio() {
            self.extend_radio_and_play_next();
        }
    }

    fn notify_service_event(&self, track: &Track, started: bool, played_ms: i64) {
        let sid = track.service_id.clone();
        let t = track.clone();
        RUNTIME.spawn(async move {
            if let Some(svc) = SERVICES.by_id(&sid) {
                svc.on_track_event(&t, started, played_ms).await;
            }
        });
    }

    fn play_index(&self, idx: usize, start_ms: i64) {
        Lazy::force(&self.engine);
        let gen = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.want_play_after_extend.store(false, Ordering::SeqCst);
        let (track, eq) = {
            let mut g = self.inner.write();
            if idx >= g.queue.len() {
                return;
            }
            g.index = idx as isize;
            g.saved_pos_ms = start_ms;
            g.status_override = Some(DeckStatus::Opening);
            if let Some(old) = g.deck.take() {
                self.engine.remove_deck(&old);
            }
            if let Some(xf) = g.xf_deck.take() {
                self.engine.remove_deck(&xf);
            }
            self.engine.stop_all_decks();
            (g.queue[idx].clone(), self.eq_params_locked(&g))
        };
        ANALYZER.flush();
        self.rev.fetch_add(1, Ordering::Relaxed);
        self.maybe_extend_radio();

        let gain = self.linear_gain_for(Some(&track));
        RUNTIME.spawn(async move {
            let resolved = Self::resolve_track_url(&track).await;
            if PLAYER.play_gen.load(Ordering::SeqCst) != gen {
                return;
            }
            match resolved {
                Ok(src) => {
                    let Some(url) = src.url else {
                        PLAYER.inner.write().status_override = Some(DeckStatus::Error);
                        PLAYER.handle_play_error(gen, format!("Нет ссылки на поток: {}", track.title));
                        return;
                    };
                    let is_hls = src.container == crate::core::model::StreamContainer::Hls;
                    let ua = src.user_agent.clone();
                    // Учитываем позицию, если пользователь успел перемотать пока трек открывался
                    let effective_start = PLAYER.inner.read().saved_pos_ms.max(0);
                    let deck = PLAYER.engine.spawn_deck(
                        url.clone(),
                        src.ext,
                        is_hls,
                        ua.clone(),
                        effective_start,
                        gain,
                        1.0,
                        eq,
                        true,
                    );
                    {
                        let mut g = PLAYER.inner.write();
                        if PLAYER.play_gen.load(Ordering::SeqCst) != gen
                            || g.status_override == Some(DeckStatus::Paused)
                        {
                            PLAYER.engine.remove_deck(&deck);
                            return;
                        }
                        if let Some(prev) = g.deck.replace(deck.clone()) {
                            PLAYER.engine.remove_deck(&prev);
                        }
                        if let Some(xf) = g.xf_deck.take() {
                            PLAYER.engine.remove_deck(&xf);
                        }
                        PLAYER.engine.stop_all_except(&deck);
                        g.status_override = None;
                        g.started_at_ms = now_ms();
                    }
                    TRACK_ANALYSIS.request(&track.media_id, &url, is_hls, ua.as_deref());
                    LIBRARY.history.add_first(track.to_snap());
        crate::library::STATS.record_play(&track);
                    PLAYER.notify_service_event(&track, true, 0);
                    PLAYER.rev.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    PLAYER.inner.write().status_override = Some(DeckStatus::Error);
                    PLAYER.handle_play_error(gen, format!("{}: {e}", track.title));
                }
            }
        });
    }

    async fn resolve_track_url(track: &Track) -> anyhow::Result<crate::core::model::AudioSource> {
        // Offline downloaded file takes instant zero-latency priority (with integrity check off Tokio worker)
        let mid_chk = track.media_id.clone();
        let verified_local = tokio::task::spawn_blocking(move || {
            let dl = crate::download::DOWNLOAD_INDEX.get_verified(&mid_chk)?;
            let p = std::path::PathBuf::from(&dl.path);
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("mp3")
                .to_lowercase();
            let ok = crate::download::verify_audio_playable(&p);
            Some((p, ext, ok))
        })
        .await
        .ok()
        .flatten();
        if let Some((p, ext, ok)) = verified_local {
            if ok {
                if let Ok(u) = url::Url::from_file_path(&p) {
                    let kbps = if ext == "flac" { 1411 } else { 320 };
                    return Ok(crate::core::model::AudioSource::new(
                        "downloaded",
                        Some(u.to_string()),
                        ext,
                        kbps,
                        crate::core::model::StreamContainer::Progressive,
                    ));
                }
            } else if track.service_id != "local" {
                crate::download::DOWNLOAD_INDEX.remove(&track.media_id);
            }
        }
        if crate::core::NetStatus::manual_offline() && track.service_id != "local" {
            anyhow::bail!("Нет сети — трек не скачан");
        }
        let svc = SERVICES
            .by_id(&track.service_id)
            .ok_or_else(|| anyhow::anyhow!("Сервис недоступен"))?;
        match svc.resolve_best_source(track, false).await {
            Ok(src) => {
                if track.service_id != "local" {
                    crate::core::NetStatus::set_net_down(false);
                }
                Ok(src)
            }
            Err(e) => {
                if crate::core::NetStatus::is_offline() && track.service_id != "local" {
                    anyhow::bail!("Нет сети — трек не скачан");
                }
                // Если основной источник не разрешился — пробуем резервный до того, как сдаться
                if let Ok(Some(fb)) = svc.resolve_fallback_source(track).await {
                    if fb.url.is_some() {
                        if track.service_id != "local" {
                            crate::core::NetStatus::set_net_down(false);
                        }
                        return Ok(fb);
                    }
                }
                Err(e)
            }
        }
    }

    // ── Likes & Dislikes ──

    pub fn is_liked(&self, media_id: &str) -> bool {
        SERVICE_LIKES.is_liked(media_id) || LIBRARY.is_favorite(media_id)
    }

    pub fn toggle_like(&self, track: Track) {
        let was_service = SERVICE_LIKES.is_liked(&track.media_id);
        let was_fav = LIBRARY.is_favorite(&track.media_id);
        let was = was_service || was_fav;
        let target = !was;
        if let Some(svc) = SERVICES.by_id(&track.service_id) {
            if svc.supports_likes() {
                // Снятие лайка с трека, который был только в локальном Избранном Melos, не требует API-запроса
                if !target && !was_service && was_fav {
                    LIBRARY.favorites.remove(&track.media_id);
                    return;
                }
                SERVICE_LIKES.mark(&track, target);
                if !target {
                    LIBRARY.favorites.remove(&track.media_id);
                }
                let lgen = {
                    let mut map = self.like_gens.lock();
                    let e = map.entry(track.media_id.clone()).or_insert(0);
                    *e = e.wrapping_add(1);
                    *e
                };
                RUNTIME.spawn(async move {
                    if let Err(e) = svc.set_like(&track, target).await {
                        // Не откатываем, если пользователь уже успел кликнуть ещё раз по этому треку
                        let is_latest = PLAYER
                            .like_gens
                            .lock()
                            .get(&track.media_id)
                            .copied()
                            == Some(lgen);
                        if is_latest {
                            SERVICE_LIKES.mark(&track, was_service);
                            if !target && was_fav {
                                LIBRARY.favorites.add_first(track.to_snap());
                            }
                        }
                        PLAYER.inner.write().like_failed_at = now_ms();
                        toast_error(format!("Лайк: {e}"));
                    }
                });
                return;
            }
        }
        if target {
            LIBRARY.favorites.add_first(track.to_snap());
        } else {
            LIBRARY.favorites.remove(&track.media_id);
        }
    }

    pub fn toggle_dislike(&self, track: Track) {
        let was = LIBRARY.is_disliked(&track);
        let on = !was;
        let is_cur = self.current().as_ref().map(|t| &t.media_id) == Some(&track.media_id);
        let played_ms = if is_cur { Some(self.time_ms().max(0)) } else { None };
        let mut was_service_liked = false;
        let mut need_radio_extend = false;
        let mut refresh_radio_after_feedback = false;
        let mut dislike_wait_gen: Option<u64> = None;
        if on {
            if self.is_liked(&track.media_id) {
                if let Some(svc) = SERVICES.by_id(&track.service_id) {
                    if svc.supports_likes() && SERVICE_LIKES.is_liked(&track.media_id) {
                        SERVICE_LIKES.mark(&track, false);
                        was_service_liked = true;
                    }
                }
                LIBRARY.favorites.remove(&track.media_id);
            }
            LIBRARY.add_dislike(track.to_snap());
            toast_short(format!(
                "Больше не включу «{}» сам — включить можно вручную",
                track.title
            ));
            let next_target_id: Option<String> = if is_cur {
                self.next_index_for(false)
                    .and_then(|i| self.inner.read().queue.get(i).map(|t| t.media_id.clone()))
            } else {
                None
            };
            let (switch_idx, need_ext, cleared_all, trim_for_radio_refresh, ext_gen) = {
                let mut g = self.inner.write();
                self.cancel_crossfade_locked(&mut g);
                let cur_id = if g.index >= 0 {
                    g.queue.get(g.index as usize).map(|t| t.media_id.clone())
                } else {
                    None
                };
                let in_radio = g.radio.is_some();
                g.queue.retain(|t| t.media_id != track.media_id && !LIBRARY.is_disliked(t));
                if g.queue.is_empty() {
                    if !in_radio {
                        self.play_gen.fetch_add(1, Ordering::SeqCst);
                        g.index = -1;
                        g.status_override = None;
                        g.saved_pos_ms = 0;
                        if let Some(d) = g.deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        if let Some(d) = g.xf_deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        self.engine.stop_all_decks();
                        Self::rebuild_order_locked(&mut g);
                        (None, false, true, false, None)
                    } else {
                        let eg = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
                        if let Some(d) = g.deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        if let Some(d) = g.xf_deck.take() {
                            self.engine.remove_deck(&d);
                        }
                        self.engine.stop_all_decks();
                        g.index = -1;
                        if is_cur {
                            g.status_override = Some(DeckStatus::Opening);
                        }
                        Self::rebuild_order_locked(&mut g);
                        (None, is_cur, false, false, is_cur.then_some(eg))
                    }
                } else if is_cur {
                    // Мгновенно глушим дизлайкнутый трек, чтобы он не мог продолжать играть поверх нового индекса
                    if let Some(d) = g.deck.take() {
                        self.engine.remove_deck(&d);
                    }
                    if let Some(d) = g.xf_deck.take() {
                        self.engine.remove_deck(&d);
                    }
                    self.engine.stop_all_decks();
                    let target = next_target_id
                        .as_deref()
                        .and_then(|id| g.queue.iter().position(|t| t.media_id == id));
                    if target.is_none() && in_radio {
                        let eg = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
                        g.index = (g.queue.len() as isize) - 1;
                        g.status_override = Some(DeckStatus::Opening);
                        Self::rebuild_order_locked(&mut g);
                        (None, true, false, false, Some(eg))
                    } else {
                        let target = target
                            .or_else(|| Some((g.index.max(0) as usize).min(g.queue.len() - 1)));
                        if let Some(ti) = target {
                            g.index = ti as isize;
                            // В активной волне/рекомендациях оставляем максимум 1 предзагруженный трек,
                            // чтобы следующую порцию сервис собрал уже с учётом отправленного дизлайка.
                            if in_radio && !g.shuffle && ti + 1 < g.queue.len() {
                                g.queue.truncate(ti + 1);
                            }
                        }
                        Self::rebuild_order_locked(&mut g);
                        (target, false, false, in_radio, None)
                    }
                } else {
                    if let Some(cid) = cur_id {
                        if let Some(pos) = g.queue.iter().position(|t| t.media_id == cid) {
                            g.index = pos as isize;
                        }
                    }
                    Self::rebuild_order_locked(&mut g);
                    (None, false, false, in_radio, None)
                }
            };
            need_radio_extend = need_ext;
            refresh_radio_after_feedback = trim_for_radio_refresh;
            dislike_wait_gen = ext_gen;
            self.rev.fetch_add(1, Ordering::Relaxed);
            if let Some(idx) = switch_idx {
                self.play_index(idx, 0);
            } else if is_cur && !cleared_all && !need_radio_extend {
                self.pause();
            }
        } else {
            LIBRARY.remove_dislike(&track);
        }
        let sid = track.service_id.clone();
        RUNTIME.spawn(async move {
            if let Some(svc) = SERVICES.by_id(&sid) {
                // Для YouTube Music `like/dislike` атомарно заменяет лайк; для остальных сервисов сначала снимаем лайк.
                if was_service_liked && sid != "ytm" {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(3),
                        svc.set_like(&track, false),
                    )
                    .await;
                }
                match tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    svc.set_dislike(&track, on, played_ms),
                )
                .await
                {
                    Ok(Err(e)) => {
                        crate::core::log_error(&format!("set_dislike ({sid}): {e}"));
                        if svc.is_logged() {
                            toast_error(format!("Дизлайк ({}): {e}", svc.name()));
                        }
                    }
                    Err(_) => {
                        crate::core::log_error(&format!("set_dislike ({sid}): timeout"));
                    }
                    Ok(Ok(())) => {}
                }
            }
            // Подгружаем следующую порцию рекомендаций ПОСЛЕ того, как сервис получил сигнал дизлайка,
            // но только если пользователь не успел вручную включить другой трек.
            if need_radio_extend {
                if dislike_wait_gen
                    .is_none_or(|eg| PLAYER.play_gen.load(Ordering::SeqCst) == eg)
                {
                    PLAYER.extend_radio_and_play_next();
                }
            } else if refresh_radio_after_feedback {
                PLAYER.maybe_extend_radio();
            }
        });
    }

    pub fn shutdown(&self) {
        self.play_gen.fetch_add(1, Ordering::SeqCst);
        {
            let mut g = self.inner.write();
            if let Some(d) = g.deck.take() {
                self.engine.remove_deck(&d);
            }
            if let Some(d) = g.xf_deck.take() {
                self.engine.remove_deck(&d);
            }
        }
        self.engine.shutdown();
    }
}

pub static PLAYER: Lazy<Player> = Lazy::new(Player::new);

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            service_id: "ynd".into(),
            media_id: format!("ynd_{id}"),
            node_path: format!("ynd/track-{id}"),
            title: title.into(),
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
            extra: Default::default(),
        }
    }

    #[test]
    fn toggle_during_opening_cancels_and_pauses_cleanly() {
        let p = Player::new();
        {
            let mut g = p.inner.write();
            g.queue = vec![dummy_track("t1", "Test Track")];
            g.index = 0;
            g.status_override = Some(DeckStatus::Opening);
        }
        let gen_before = p.play_gen.load(Ordering::SeqCst);
        p.toggle();
        assert!(
            p.play_gen.load(Ordering::SeqCst) > gen_before,
            "toggle during Opening must cancel in-flight load by advancing play_gen"
        );
        assert_eq!(p.status(), DeckStatus::Paused);
    }

    #[test]
    fn pause_during_opening_cancels_load_and_queue_edits_preserve_shuffle_order() {
        let p = Player::new();
        {
            let mut g = p.inner.write();
            g.queue = vec![
                dummy_track("t0", "Zero"),
                dummy_track("t1", "One"),
                dummy_track("t2", "Two"),
                dummy_track("t3", "Three"),
            ];
            g.index = 1;
            g.shuffle = true;
            g.order = vec![1, 3, 0, 2];
            g.status_override = Some(DeckStatus::Opening);
        }
        let gen_before = p.play_gen.load(Ordering::SeqCst);
        p.pause();
        assert!(p.play_gen.load(Ordering::SeqCst) > gen_before);
        assert_eq!(p.status(), DeckStatus::Paused);

        // move_item(3 -> 0): индекс 3 становится 0, индексы 0..3 сдвигаются на +1 (1->2, 0->1, 2->3)
        p.move_item(3, 0);
        {
            let g = p.inner.read();
            assert_eq!(g.index, 2);
            assert_eq!(g.order, vec![2, 0, 1, 3]);
        }

        // remove_at(0) (не текущий трек): 0 удаляется из order, остальные > 0 уменьшаются на 1
        p.remove_at(0);
        {
            let g = p.inner.read();
            assert_eq!(g.index, 1);
            assert_eq!(g.order, vec![1, 0, 2]);
        }
    }

    #[test]
    fn seek_bumps_seek_seq() {
        let p = Player::new();
        {
            let mut g = p.inner.write();
            g.queue = vec![dummy_track("t1", "Seekable")];
            g.index = 0;
        }
        let s0 = p.seek_seq();
        p.seek(12_000);
        assert_eq!(p.seek_seq(), s0 + 1);
        p.seek_by(3_000);
        assert_eq!(p.seek_seq(), s0 + 2);
    }
}
