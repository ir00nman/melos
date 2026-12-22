use crate::core::model::{Snap, Track};
use crate::core::{atomic_write_text, now_ms, PageCache, PATHS, RUNTIME};
use crate::search::norm;
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

pub struct SnapList {
    file: PathBuf,
    limit: usize,
    items: Arc<RwLock<Vec<Snap>>>,
    id_set: RwLock<HashSet<String>>,
    io_lock: Arc<Mutex<()>>,
    save_scheduled: Arc<AtomicBool>,
    rev: AtomicU64,
}

impl SnapList {
    pub fn open(name: &str, limit: usize) -> Self {
        let file = PATHS.file(&format!("{name}.json"));
        let initial: Vec<Snap> = crate::core::read_json_or_backup(&file);
        let ids = initial.iter().map(|s| s.media_id.clone()).collect();
        Self {
            file,
            limit,
            items: Arc::new(RwLock::new(initial)),
            id_set: RwLock::new(ids),
            io_lock: Arc::new(Mutex::new(())),
            save_scheduled: Arc::new(AtomicBool::new(false)),
            rev: AtomicU64::new(1),
        }
    }

    #[allow(dead_code)]
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> Vec<Snap> {
        self.items.read().clone()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.items.read().len()
    }

    pub fn contains(&self, media_id: &str) -> bool {
        self.id_set.read().contains(media_id)
    }

    pub fn add_first(&self, snap: Snap) {
        self.update(|v| {
            v.retain(|o| o.media_id != snap.media_id);
            v.insert(0, snap);
            if v.len() > self.limit {
                v.truncate(self.limit);
            }
        });
    }

    pub fn remove(&self, media_id: &str) {
        self.update(|v| v.retain(|o| o.media_id != media_id));
    }

    pub fn remove_many(&self, media_ids: &[String]) {
        if media_ids.is_empty() {
            return;
        }
        let drop_set: HashSet<&str> = media_ids.iter().map(String::as_str).collect();
        self.update(|v| v.retain(|o| !drop_set.contains(o.media_id.as_str())));
    }

    pub fn clear(&self) {
        self.update(|v| v.clear());
    }

    fn update(&self, f: impl FnOnce(&mut Vec<Snap>)) {
        {
            let mut v = self.items.write();
            f(&mut v);
            let mut ids = self.id_set.write();
            ids.clear();
            for s in v.iter() {
                ids.insert(s.media_id.clone());
            }
            self.rev.fetch_add(1, Ordering::Relaxed);
        }
        if self
            .save_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let file = self.file.clone();
            let lock = self.io_lock.clone();
            let items_ref = self.items.clone();
            let sched = self.save_scheduled.clone();
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                sched.store(false, Ordering::Release);
                let _ = tokio::task::spawn_blocking(move || {
                    let _g = lock.lock();
                    let text = {
                        let v = items_ref.read();
                        serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
                    };
                    if let Err(e) = atomic_write_text(&file, &text) {
                        crate::core::log_error(&format!("Ошибка записи {}: {e}", file.display()));
                    }
                })
                .await;
            });
        }
    }

    pub fn flush(&self) {
        let _g = self.io_lock.lock();
        let text = {
            let v = self.items.read();
            serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
        };
        if let Err(e) = atomic_write_text(&self.file, &text) {
            crate::core::log_error(&format!("Ошибка записи {}: {e}", self.file.display()));
        }
    }
}

struct AtomicFlagGuard(&'static AtomicBool);
impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct Library {
    pub favorites: SnapList,
    pub history: SnapList,
    pub dislikes: SnapList,
    dislike_keys: RwLock<HashSet<String>>,
    service_dislike_ids: RwLock<HashSet<String>>,
    service_dislikes_by_svc: RwLock<HashMap<String, HashSet<String>>>,
    service_dislikes_loading: AtomicBool,
    offline_snaps: Arc<RwLock<Vec<Snap>>>,
    offline_io_lock: Arc<Mutex<()>>,
    offline_save_scheduled: Arc<AtomicBool>,
    favorites_order: Arc<RwLock<Vec<String>>>,
    favorites_order_io_lock: Arc<Mutex<()>>,
    favorites_order_save_scheduled: Arc<AtomicBool>,
    favorites_order_rev: AtomicU64,
}

impl Library {
    pub fn song_key(artists: &str, title: &str) -> String {
        format!("{}|{}", norm(artists), norm(title))
    }

    pub fn is_favorite(&self, media_id: &str) -> bool {
        self.favorites.contains(media_id)
    }

    pub fn is_disliked(&self, track: &Track) -> bool {
        if self.dislikes.contains(&track.media_id) {
            return true;
        }
        if self.service_dislike_ids.read().contains(&track.media_id) {
            return true;
        }
        let keys = self.dislike_keys.read();
        if keys.is_empty() {
            return false;
        }
        keys.contains(&Self::song_key(&track.artists_str(), &track.full_title()))
    }

    pub fn add_dislike(&self, snap: Snap) {
        let k = Self::song_key(&snap.artists, &snap.title);
        self.dislike_keys.write().insert(k);
        self.service_dislike_ids.write().insert(snap.media_id.clone());
        self.dislikes.add_first(snap);
    }

    pub fn remove_dislike(&self, track: &Track) {
        let k = Self::song_key(&track.artists_str(), &track.full_title());
        let matches: Vec<String> = self
            .dislikes
            .snapshot()
            .into_iter()
            .filter(|s| s.media_id == track.media_id || Self::song_key(&s.artists, &s.title) == k)
            .map(|s| s.media_id)
            .collect();
        {
            let mut sids = self.service_dislike_ids.write();
            sids.remove(&track.media_id);
            for id in &matches {
                sids.remove(id);
            }
        }
        {
            let mut by_svc = self.service_dislikes_by_svc.write();
            for set in by_svc.values_mut() {
                set.remove(&track.media_id);
                for id in &matches {
                    set.remove(id);
                }
            }
        }
        self.dislikes.remove_many(&matches);
        self.rebuild_dislike_keys();
        self.dislike_keys.write().remove(&k);
    }

    /// Быстрый подсчёт избранных (лайки сервисов + недублирующиеся локальные) без клонирования Vec<Snap>.
    pub fn total_favorites_count(&self) -> usize {
        let favs = self.favorites.items.read();
        SERVICE_LIKES.total_with_extra(favs.iter().map(|s| s.media_id.as_str()))
    }

    pub fn favorites_order_rev(&self) -> u64 {
        self.favorites_order_rev.load(Ordering::Relaxed)
    }

    fn service_dislikes_cache_key() -> String {
        let k: String = crate::services::SERVICES
            .all()
            .iter()
            .map(|s| format!("{}:{}", s.id(), if s.is_logged() { s.login_info() } else { "anon".into() }))
            .collect::<Vec<_>>()
            .join("|");
        format!("dislikes:rust:{k}")
    }

    pub fn load_cached_service_dislikes(&self) {
        if let Some(saved) = PageCache::get_json::<Vec<String>>(&Self::service_dislikes_cache_key()) {
            let mut sids = self.service_dislike_ids.write();
            sids.extend(saved);
        }
    }

    pub fn refresh_service_dislikes(&self) {
        if crate::core::NetStatus::is_offline() {
            return;
        }
        if self.service_dislikes_loading.swap(true, Ordering::SeqCst) {
            return;
        }
        RUNTIME.spawn(async {
            let _guard = AtomicFlagGuard(&LIBRARY.service_dislikes_loading);
            let mut handles = Vec::new();
            for svc in crate::services::SERVICES.all() {
                if !svc.is_logged() {
                    continue;
                }
                let sid = svc.id().to_string();
                handles.push(tokio::spawn(async move {
                    (sid, svc.get_disliked_media_ids().await.ok())
                }));
            }
            let mut fetched_any = false;
            let mut updates: Vec<(String, HashSet<String>)> = Vec::new();
            for h in handles {
                if let Ok((sid, Some(list))) = h.await {
                    fetched_any = true;
                    updates.push((sid, list.into_iter().collect()));
                }
            }
            if fetched_any {
                // Сохраняем дизлайки по каждому сервису отдельно, чтобы сбой одного сервиса не стирал остальные
                let merged: HashSet<String> = {
                    let mut by_svc = LIBRARY.service_dislikes_by_svc.write();
                    for (sid, set) in updates {
                        by_svc.insert(sid, set);
                    }
                    let mut all: HashSet<String> = by_svc
                        .values()
                        .flat_map(|s| s.iter().cloned())
                        .collect();
                    // Сохраняем локальные дизлайки, добавленные во время фонового запроса
                    for local_id in LIBRARY.dislikes.id_set.read().iter() {
                        all.insert(local_id.clone());
                    }
                    all
                };
                let ser: Vec<String> = merged.iter().cloned().collect();
                let key = Self::service_dislikes_cache_key();
                let _ = tokio::task::spawn_blocking(move || {
                    PageCache::put_json(&key, &ser);
                })
                .await;
                *LIBRARY.service_dislike_ids.write() = merged;
            }
        });
    }

    fn rebuild_dislike_keys(&self) {
        let list = self.dislikes.snapshot();
        let mut keys = self.dislike_keys.write();
        keys.clear();
        for s in &list {
            keys.insert(Self::song_key(&s.artists, &s.title));
        }
    }

    pub fn offline_snaps(&self) -> Vec<Snap> {
        self.offline_snaps.read().clone()
    }

    pub fn cache_offline(&self, snaps: &[Snap]) {
        if snaps.is_empty() {
            return;
        }
        *self.offline_snaps.write() = snaps.to_vec();
        if self
            .offline_save_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let f = PATHS.file("library-offline.json");
            let lock = self.offline_io_lock.clone();
            let snaps_ref = self.offline_snaps.clone();
            let sched = self.offline_save_scheduled.clone();
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                sched.store(false, Ordering::Release);
                let _ = tokio::task::spawn_blocking(move || {
                    let _g = lock.lock();
                    let text = {
                        let v = snaps_ref.read();
                        serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
                    };
                    if let Err(e) = atomic_write_text(&f, &text) {
                        crate::core::log_error(&format!("Ошибка записи library-offline: {e}"));
                    }
                })
                .await;
            });
        }
    }

    /// Применяет пользовательский порядок треков в «Избранном» / «Мне нравится».
    /// Новые треки, ещё не попавшие в сохранённый порядок, остаются сверху в естественном порядке.
    pub fn apply_favorites_order(&self, tracks: &mut Vec<Track>) {
        let order = self.favorites_order.read();
        apply_order_to_tracks(tracks, &order);
    }

    fn save_favorites_order(&self, next_order: Vec<String>) {
        *self.favorites_order.write() = next_order;
        self.favorites_order_rev.fetch_add(1, Ordering::Relaxed);
        if self
            .favorites_order_save_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let f = PATHS.file("favorites-order.json");
            let lock = self.favorites_order_io_lock.clone();
            let order_ref = self.favorites_order.clone();
            let sched = self.favorites_order_save_scheduled.clone();
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                sched.store(false, Ordering::Release);
                let _ = tokio::task::spawn_blocking(move || {
                    let _g = lock.lock();
                    let text = {
                        let v = order_ref.read();
                        serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
                    };
                    if let Err(e) = atomic_write_text(&f, &text) {
                        crate::core::log_error(&format!("Ошибка записи favorites-order: {e}"));
                    }
                })
                .await;
            });
        }
    }

    /// Переставляет трек с позиции `from` на позицию `to` в пользовательском порядке избранного.
    pub fn move_favorite_item(&self, current_ids: &[String], from: usize, to: usize) {
        let next = {
            let old = self.favorites_order.read();
            let Some(res) = reorder_ids(current_ids, &old, from, to) else {
                return;
            };
            res
        };
        self.save_favorites_order(next);
    }

    /// Перемещает трек в самое начало коллекции избранного.
    pub fn move_favorite_to_top(&self, current_ids: &[String], media_id: &str) -> bool {
        let Some(from) = current_ids.iter().position(|id| id == media_id) else {
            return false;
        };
        if from == 0 {
            return false;
        }
        self.move_favorite_item(current_ids, from, 0);
        true
    }

    /// Перемещает трек в самый конец коллекции избранного.
    pub fn move_favorite_to_bottom(&self, current_ids: &[String], media_id: &str) -> bool {
        let Some(from) = current_ids.iter().position(|id| id == media_id) else {
            return false;
        };
        let last = current_ids.len().saturating_sub(1);
        if from == last {
            return false;
        }
        self.move_favorite_item(current_ids, from, last);
        true
    }

    pub fn words_match(query: &str, fields: &[&str]) -> bool {
        let fold = |s: &str| -> String {
            s.to_lowercase()
                .replace('ё', "е")
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { ' ' })
                .collect()
        };
        let q = fold(query);
        let words: Vec<&str> = q.split_whitespace().collect();
        if words.is_empty() {
            return true;
        }
        let hay = fold(&fields.join(" "));
        words.iter().all(|w| hay.contains(w))
    }

    pub fn snap_matches(s: &Snap, query: &str) -> bool {
        Self::words_match(query, &[&s.title, &s.artists, s.album.as_deref().unwrap_or("")])
    }

    pub fn track_matches(t: &Track, query: &str) -> bool {
        Self::words_match(
            query,
            &[
                &t.full_title(),
                &t.artists_str(),
                t.album_name.as_deref().unwrap_or(""),
            ],
        )
    }

    pub fn flush(&self) {
        self.favorites.flush();
        self.history.flush();
        self.dislikes.flush();
        {
            let _g = self.offline_io_lock.lock();
            let v = self.offline_snaps.read();
            if !v.is_empty() {
                let text = serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into());
                let _ = atomic_write_text(&PATHS.file("library-offline.json"), &text);
            }
        }
        {
            let _g = self.favorites_order_io_lock.lock();
            let v = self.favorites_order.read();
            if !v.is_empty() {
                let text = serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into());
                let _ = atomic_write_text(&PATHS.file("favorites-order.json"), &text);
            }
        }
    }

    pub async fn resolve_snaps(snaps: &[Snap]) -> Vec<Track> {
        let mut found: HashMap<String, Track> = HashMap::new();
        let offline = crate::core::NetStatus::is_offline();
        if !offline {
            // Онлайн сначала запрашиваем актуальные метаданные с сервисов (обложки, альбомы, источники)
            let mut by_svc: HashMap<String, Vec<String>> = HashMap::new();
            for s in snaps {
                by_svc
                    .entry(s.service.clone())
                    .or_default()
                    .push(s.media_id.clone());
            }
            let mut handles = Vec::new();
            for (sid, ids) in by_svc {
                if let Some(svc) = crate::services::SERVICES.by_id(&sid) {
                    handles.push(tokio::spawn(async move {
                        svc.get_tracks_by_media_ids(&ids).await.unwrap_or_default()
                    }));
                }
            }
            for h in handles {
                if let Ok(tracks) = h.await {
                    for t in tracks {
                        found.insert(t.media_id.clone(), t);
                    }
                }
            }
        }
        // В офлайне или если онлайн-сервис не вернул трек — подхватываем локально скачанную копию
        for s in snaps {
            if !found.contains_key(&s.media_id) && crate::download::DOWNLOAD_INDEX.has(&s.media_id) {
                if let Some(local_tr) =
                    crate::services::local::LocalService::offline_track_from_snap(s)
                {
                    found.insert(s.media_id.clone(), local_tr);
                }
            }
        }
        snaps
            .iter()
            .filter_map(|s| found.get(&s.media_id).cloned())
            .collect()
    }
}

pub static LIBRARY: Lazy<Library> = Lazy::new(|| {
    let favorites = SnapList::open("favorites", 5000);
    let history = SnapList::open("history", 300);
    let dislikes = SnapList::open("dislikes", 5000);
    let keys: HashSet<String> = dislikes
        .snapshot()
        .iter()
        .map(|s| Library::song_key(&s.artists, &s.title))
        .collect();
    let offline: Vec<Snap> = crate::core::read_json_or_backup(&PATHS.file("library-offline.json"));
    let favorites_order: Vec<String> =
        crate::core::read_json_or_backup(&PATHS.file("favorites-order.json"));
    Library {
        favorites,
        history,
        dislikes,
        dislike_keys: RwLock::new(keys),
        service_dislike_ids: RwLock::new(HashSet::new()),
        service_dislikes_by_svc: RwLock::new(HashMap::new()),
        service_dislikes_loading: AtomicBool::new(false),
        offline_snaps: Arc::new(RwLock::new(offline)),
        offline_io_lock: Arc::new(Mutex::new(())),
        offline_save_scheduled: Arc::new(AtomicBool::new(false)),
        favorites_order: Arc::new(RwLock::new(favorites_order)),
        favorites_order_io_lock: Arc::new(Mutex::new(())),
        favorites_order_save_scheduled: Arc::new(AtomicBool::new(false)),
        favorites_order_rev: AtomicU64::new(1),
    }
});

// ── ServiceLikes (aggregates liked tracks across all logged-in services) ──

#[derive(Clone, Debug)]
pub struct LikedBucket {
    pub service_id: String,
    pub service_name: String,
    pub tracks: Vec<Track>,
}

struct ServiceLikesState {
    all: Vec<LikedBucket>,
    ids: HashSet<String>,
    mark_gen: u64,
    pending_marks: HashMap<String, (Track, bool, u64)>,
}

pub struct ServiceLikes {
    state: RwLock<ServiceLikesState>,
    loading: AtomicBool,
    refresh_pending: AtomicBool,
    rev: AtomicU64,
}

impl ServiceLikes {
    fn new_empty() -> Self {
        Self {
            state: RwLock::new(ServiceLikesState {
                all: Vec::new(),
                ids: HashSet::new(),
                mark_gen: 0,
                pending_marks: HashMap::new(),
            }),
            loading: AtomicBool::new(false),
            refresh_pending: AtomicBool::new(false),
            rev: AtomicU64::new(1),
        }
    }

    pub fn snapshot(&self) -> Vec<LikedBucket> {
        self.state.read().all.clone()
    }

    pub fn is_liked(&self, media_id: &str) -> bool {
        self.state.read().ids.contains(media_id)
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }

    #[allow(dead_code)]
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn total_with_extra<'a, I: Iterator<Item = &'a str>>(&self, local_ids: I) -> usize {
        let st = self.state.read();
        let extra = local_ids.filter(|id| !st.ids.contains(*id)).count();
        st.ids.len() + extra
    }

    fn apply_mark_to(all: &mut Vec<LikedBucket>, ids: &mut HashSet<String>, track: &Track, liked: bool) {
        if liked {
            ids.insert(track.media_id.clone());
        } else {
            ids.remove(&track.media_id);
        }
        if let Some(b) = all.iter_mut().find(|b| b.service_id == track.service_id) {
            b.tracks.retain(|t| t.media_id != track.media_id);
            if liked {
                b.tracks.insert(0, track.clone());
            }
        } else if liked {
            let name = crate::services::SERVICES
                .by_id(&track.service_id)
                .map(|s| s.name().to_string())
                .unwrap_or_else(|| track.service_id.clone());
            all.push(LikedBucket {
                service_id: track.service_id.clone(),
                service_name: name,
                tracks: vec![track.clone()],
            });
        }
    }

    pub fn mark(&self, track: &Track, liked: bool) {
        {
            let mut st = self.state.write();
            st.mark_gen = st.mark_gen.wrapping_add(1);
            let mg = st.mark_gen;
            st.pending_marks
                .insert(track.media_id.clone(), (track.clone(), liked, mg));
            let ServiceLikesState {
                ref mut all,
                ref mut ids,
                ..
            } = *st;
            Self::apply_mark_to(all, ids, track, liked);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
    }

    fn apply_refresh_result(&self, mut result: Vec<LikedBucket>, start_gen: u64) -> Vec<LikedBucket> {
        let mut st = self.state.write();
        let mut ids = HashSet::new();
        for b in &result {
            for t in &b.tracks {
                ids.insert(t.media_id.clone());
            }
        }
        // Сохраняем оптимистичные лайки/дизлайки пользователя, сделанные пока шёл фоновый refresh
        let mut recent: Vec<(u64, Track, bool)> = st
            .pending_marks
            .values()
            .filter(|(_, _, g)| *g > start_gen)
            .map(|(t, liked, g)| (*g, t.clone(), *liked))
            .collect();
        recent.sort_by_key(|(g, _, _)| *g);
        for (_, track, liked) in recent {
            Self::apply_mark_to(&mut result, &mut ids, &track, liked);
        }
        st.pending_marks.clear();
        st.all = result.clone();
        st.ids = ids;
        self.rev.fetch_add(1, Ordering::Relaxed);
        result
    }

    fn cache_key() -> String {
        let k: String = crate::services::SERVICES
            .all()
            .iter()
            .map(|s| format!("{}:{}", s.id(), if s.is_logged() { s.login_info() } else { "anon".into() }))
            .collect::<Vec<_>>()
            .join("|");
        format!("likes:rust:{k}")
    }

    pub fn load_cached(&self) {
        if let Some(saved) = PageCache::get_json::<Vec<(String, String, Vec<Track>)>>(&Self::cache_key()) {
            let mut ids = HashSet::new();
            let mut buckets = Vec::new();
            for (sid, sname, tracks) in saved {
                for t in &tracks {
                    ids.insert(t.media_id.clone());
                }
                buckets.push(LikedBucket {
                    service_id: sid,
                    service_name: sname,
                    tracks,
                });
            }
            let mut st = self.state.write();
            st.all = buckets;
            st.ids = ids;
            self.rev.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn refresh(&self) {
        if crate::core::NetStatus::is_offline() {
            return;
        }
        if self.loading.swap(true, Ordering::SeqCst) {
            // Если пользователь вошёл в новый сервис во время текущего обновления — перезапустим по завершении
            self.refresh_pending.store(true, Ordering::Release);
            return;
        }
        RUNTIME.spawn(async {
            let _guard = AtomicFlagGuard(&SERVICE_LIKES.loading);
            let (prev, start_gen): (HashMap<String, LikedBucket>, u64) = {
                let st = SERVICE_LIKES.state.read();
                (
                    st.all
                        .iter()
                        .map(|b| (b.service_id.clone(), b.clone()))
                        .collect(),
                    st.mark_gen,
                )
            };
            let mut handles = Vec::new();
            for svc in crate::services::SERVICES.all() {
                if !svc.is_logged() || !svc.supports_likes() {
                    continue;
                }
                let prev_b = prev.get(svc.id()).cloned();
                handles.push(tokio::spawn(async move {
                    match svc.get_liked_tracks().await {
                        Ok(tracks) => Some(LikedBucket {
                            service_id: svc.id().to_string(),
                            service_name: svc.name().to_string(),
                            tracks,
                        }),
                        Err(_) => prev_b,
                    }
                }));
            }
            let mut result = Vec::new();
            for h in handles {
                if let Ok(Some(b)) = h.await {
                    result.push(b);
                }
            }
            let merged = SERVICE_LIKES.apply_refresh_result(result, start_gen);
            if merged.iter().any(|b| !b.tracks.is_empty()) {
                let ser: Vec<(String, String, Vec<Track>)> = merged
                    .iter()
                    .map(|b| (b.service_id.clone(), b.service_name.clone(), b.tracks.clone()))
                    .collect();
                let key = Self::cache_key();
                let _ = tokio::task::spawn_blocking(move || {
                    PageCache::put_json(&key, &ser);
                })
                .await;
            }
            drop(_guard);
            if SERVICE_LIKES.refresh_pending.swap(false, Ordering::AcqRel) {
                SERVICE_LIKES.refresh();
            }
        });
    }
}

pub static SERVICE_LIKES: Lazy<ServiceLikes> = Lazy::new(ServiceLikes::new_empty);

fn apply_order_to_tracks(tracks: &mut Vec<Track>, order: &[String]) {
    if order.is_empty() || tracks.len() <= 1 {
        return;
    }
    let pos: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut fresh: Vec<Track> = Vec::new();
    let mut ordered: Vec<(usize, Track)> = Vec::with_capacity(tracks.len());
    for t in tracks.drain(..) {
        if let Some(&idx) = pos.get(t.media_id.as_str()) {
            ordered.push((idx, t));
        } else {
            fresh.push(t);
        }
    }
    ordered.sort_by_key(|(idx, _)| *idx);
    tracks.extend(fresh);
    tracks.extend(ordered.into_iter().map(|(_, t)| t));
}

fn reorder_ids(
    current_ids: &[String],
    existing_order: &[String],
    from: usize,
    to: usize,
) -> Option<Vec<String>> {
    if from >= current_ids.len() || to >= current_ids.len() || from == to {
        return None;
    }
    let mut next: Vec<String> = current_ids.to_vec();
    let item = next.remove(from);
    next.insert(to, item);
    let seen: HashSet<String> = next.iter().cloned().collect();
    for id in existing_order {
        if !seen.contains(id) {
            next.push(id.clone());
        }
    }
    Some(next)
}

// ── Listening statistics (launches, listened time, top tracks & artists) ──

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackStat {
    pub title: String,
    pub artists: String,
    pub plays: u64,
    pub listened_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArtistStat {
    pub name: String,
    pub plays: u64,
    pub listened_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StatsData {
    #[serde(default)]
    pub launches: u64,
    #[serde(default)]
    pub total_listened_ms: u64,
    #[serde(default)]
    pub total_plays: u64,
    #[serde(default)]
    pub tracks: HashMap<String, TrackStat>,
    #[serde(default)]
    pub artists: HashMap<String, ArtistStat>,
}

#[derive(Clone, Debug, Default)]
pub struct StatsSnapshot {
    pub launches: u64,
    pub total_listened_ms: u64,
    pub total_plays: u64,
    pub top_tracks: Vec<TrackStat>,
    pub top_artists: Vec<ArtistStat>,
}

pub struct StatsStore {
    file: PathBuf,
    data: Arc<RwLock<StatsData>>,
    io_lock: Arc<Mutex<()>>,
    save_scheduled: Arc<AtomicBool>,
    rev: AtomicU64,
    dirty: AtomicBool,
    last_saved_ms: AtomicI64,
}

fn split_stat_artists(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in raw.split([',', ';', '•', '×']) {
        for sub in part
            .split(" feat. ")
            .flat_map(|s| s.split(" ft. "))
            .flat_map(|s| s.split(" & "))
        {
            let clean = sub.trim();
            if clean.is_empty() || clean == "—" || clean == "?" {
                continue;
            }
            let key = norm(clean);
            if !key.is_empty() && seen.insert(key) {
                out.push(clean.to_string());
            }
        }
    }
    out
}

impl StatsStore {
    fn open_at(file: PathBuf) -> Self {
        let initial: StatsData = crate::core::read_json_or_backup(&file);
        Self {
            file,
            data: Arc::new(RwLock::new(initial)),
            io_lock: Arc::new(Mutex::new(())),
            save_scheduled: Arc::new(AtomicBool::new(false)),
            rev: AtomicU64::new(1),
            dirty: AtomicBool::new(false),
            last_saved_ms: AtomicI64::new(0),
        }
    }

    #[allow(dead_code)]
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn record_launch(&self) {
        {
            let mut d = self.data.write();
            d.launches = d.launches.saturating_add(1);
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        self.save_async(true);
    }

    pub fn record_play(&self, track: &Track) {
        let title = track.full_title();
        let artists_joined = track.artists_str();
        let tkey = Library::song_key(&artists_joined, &title);
        let artist_list = if !track.artist_names.is_empty() {
            let mut v = Vec::new();
            let mut seen = HashSet::new();
            for a in &track.artist_names {
                for sub in split_stat_artists(a) {
                    let k = norm(&sub);
                    if !k.is_empty() && seen.insert(k) {
                        v.push(sub);
                    }
                }
            }
            v
        } else {
            split_stat_artists(&artists_joined)
        };
        {
            let mut d = self.data.write();
            d.total_plays = d.total_plays.saturating_add(1);
            if !title.trim().is_empty() && tkey != "|" {
                let entry = d.tracks.entry(tkey).or_insert_with(|| TrackStat {
                    title: title.clone(),
                    artists: artists_joined.clone(),
                    plays: 0,
                    listened_ms: 0,
                });
                entry.plays = entry.plays.saturating_add(1);
                if entry.title.is_empty() {
                    entry.title = title;
                }
                if entry.artists.is_empty() {
                    entry.artists = artists_joined;
                }
            }
            for name in artist_list {
                let key = norm(&name);
                if key.is_empty() {
                    continue;
                }
                let entry = d.artists.entry(key).or_insert_with(|| ArtistStat {
                    name: name.clone(),
                    plays: 0,
                    listened_ms: 0,
                });
                entry.plays = entry.plays.saturating_add(1);
            }
            // Ограничиваем неограниченный рост статистики в долгих сессиях (держим топ 4000 треков / 2000 артистов)
            if d.tracks.len() > 4500 {
                let mut pairs: Vec<(String, u64, u64)> = d
                    .tracks
                    .iter()
                    .map(|(k, v)| (k.clone(), v.plays, v.listened_ms))
                    .collect();
                pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
                let keep: HashSet<String> = pairs.into_iter().take(4000).map(|p| p.0).collect();
                d.tracks.retain(|k, _| keep.contains(k));
            }
            if d.artists.len() > 2500 {
                let mut pairs: Vec<(String, u64, u64)> = d
                    .artists
                    .iter()
                    .map(|(k, v)| (k.clone(), v.plays, v.listened_ms))
                    .collect();
                pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
                let keep: HashSet<String> = pairs.into_iter().take(2000).map(|p| p.0).collect();
                d.artists.retain(|k, _| keep.contains(k));
            }
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        self.save_async(true);
    }

    pub fn add_listened_ms(&self, track: Option<&Track>, dt_ms: u64) {
        if dt_ms == 0 {
            return;
        }
        {
            let mut d = self.data.write();
            d.total_listened_ms = d.total_listened_ms.saturating_add(dt_ms);
            if let Some(t) = track {
                let title = t.full_title();
                let artists_joined = t.artists_str();
                let tkey = Library::song_key(&artists_joined, &title);
                if !title.trim().is_empty() && tkey != "|" {
                    let entry = d.tracks.entry(tkey).or_insert_with(|| TrackStat {
                        title: title.clone(),
                        artists: artists_joined.clone(),
                        plays: 0,
                        listened_ms: 0,
                    });
                    entry.listened_ms = entry.listened_ms.saturating_add(dt_ms);
                }
                let artist_list = if !t.artist_names.is_empty() {
                    t.artist_names
                        .iter()
                        .flat_map(|a| split_stat_artists(a))
                        .collect::<Vec<_>>()
                } else {
                    split_stat_artists(&artists_joined)
                };
                let mut seen = HashSet::new();
                for name in artist_list {
                    let key = norm(&name);
                    if !key.is_empty() && seen.insert(key.clone()) {
                        let entry = d.artists.entry(key).or_insert_with(|| ArtistStat {
                            name: name.clone(),
                            plays: 0,
                            listened_ms: 0,
                        });
                        entry.listened_ms = entry.listened_ms.saturating_add(dt_ms);
                    }
                }
            }
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Release);
        let now = now_ms();
        let prev = self.last_saved_ms.load(Ordering::Relaxed);
        if now - prev >= 15_000 {
            self.save_async(false);
        }
    }

    pub fn snapshot(&self, top_n: usize) -> StatsSnapshot {
        let d = self.data.read();
        let mut tracks: Vec<TrackStat> = d.tracks.values().cloned().collect();
        tracks.sort_by(|a, b| {
            b.plays
                .cmp(&a.plays)
                .then_with(|| b.listened_ms.cmp(&a.listened_ms))
                .then_with(|| a.title.cmp(&b.title))
        });
        tracks.truncate(top_n);

        let mut artists: Vec<ArtistStat> = d.artists.values().cloned().collect();
        artists.sort_by(|a, b| {
            b.plays
                .cmp(&a.plays)
                .then_with(|| b.listened_ms.cmp(&a.listened_ms))
                .then_with(|| a.name.cmp(&b.name))
        });
        artists.truncate(top_n);

        StatsSnapshot {
            launches: d.launches,
            total_listened_ms: d.total_listened_ms,
            total_plays: d.total_plays,
            top_tracks: tracks,
            top_artists: artists,
        }
    }

    pub fn reset(&self) {
        {
            let mut d = self.data.write();
            *d = StatsData {
                launches: 1,
                ..StatsData::default()
            };
        }
        self.rev.fetch_add(1, Ordering::Relaxed);
        self.save_async(true);
    }

    fn save_async(&self, force: bool) {
        if !force && !self.dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        self.dirty.store(false, Ordering::Release);
        self.last_saved_ms.store(now_ms(), Ordering::Relaxed);
        if self
            .save_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let file = self.file.clone();
            let lock = self.io_lock.clone();
            let data_ref = self.data.clone();
            let sched = self.save_scheduled.clone();
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                sched.store(false, Ordering::Release);
                let _ = tokio::task::spawn_blocking(move || {
                    let _g = lock.lock();
                    let text = {
                        let d = data_ref.read();
                        serde_json::to_string(&*d).unwrap_or_else(|_| "{}".into())
                    };
                    if let Err(e) = atomic_write_text(&file, &text) {
                        crate::core::log_error(&format!("Ошибка записи stats: {e}"));
                    }
                })
                .await;
            });
        }
    }

    pub fn flush(&self) {
        self.dirty.store(false, Ordering::Release);
        self.last_saved_ms.store(now_ms(), Ordering::Relaxed);
        let _g = self.io_lock.lock();
        let text = {
            let d = self.data.read();
            serde_json::to_string(&*d).unwrap_or_else(|_| "{}".into())
        };
        if let Err(e) = atomic_write_text(&self.file, &text) {
            crate::core::log_error(&format!("Ошибка записи stats: {e}"));
        }
    }
}

pub static STATS: Lazy<StatsStore> = Lazy::new(|| StatsStore::open_at(PATHS.file("stats.json")));

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: &str) -> Track {
        Track {
            id: id.into(),
            service_id: "ynd".into(),
            media_id: format!("ynd_{id}"),
            node_path: format!("ynd/track-{id}"),
            title: format!("Track {id}"),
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
    fn favorites_order_moves_top_bottom_and_drag_preserving_new_tracks() {
        let ids: Vec<String> = ["ynd_1", "ynd_2", "ynd_3", "ynd_4"]
            .into_iter()
            .map(String::from)
            .collect();
        // Переместить 3-й трек вверх коллекции
        let top = reorder_ids(&ids, &[], 2, 0).unwrap();
        assert_eq!(top, vec!["ynd_3", "ynd_1", "ynd_2", "ynd_4"]);

        // Переместить верхний трек вниз коллекции
        let bot = reorder_ids(&top, &top, 0, 3).unwrap();
        assert_eq!(bot, vec!["ynd_1", "ynd_2", "ynd_4", "ynd_3"]);

        // Новый лайкнутый трек (ynd_9) не теряется и встаёт сверху, остальные сохраняют порядок
        let mut tracks = vec![mk_track("9"), mk_track("1"), mk_track("2"), mk_track("3"), mk_track("4")];
        apply_order_to_tracks(&mut tracks, &bot);
        let res_ids: Vec<&str> = tracks.iter().map(|t| t.media_id.as_str()).collect();
        assert_eq!(res_ids, vec!["ynd_9", "ynd_1", "ynd_2", "ynd_4", "ynd_3"]);
    }

    #[test]
    fn service_dislike_ids_filter_and_unmark_cleanly() {
        let mut tr = Track {
            id: "999999991".into(),
            service_id: "ynd".into(),
            media_id: "ynd_999999991".into(),
            node_path: "ynd/track-999999991".into(),
            title: "Server Disliked".into(),
            subtitle: None,
            artist_ids: vec![],
            artist_names: vec!["Some Artist".into()],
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
        };
        assert!(!LIBRARY.is_disliked(&tr));
        LIBRARY
            .service_dislike_ids
            .write()
            .insert(tr.media_id.clone());
        assert!(LIBRARY.is_disliked(&tr));
        LIBRARY.remove_dislike(&tr);
        assert!(!LIBRARY.is_disliked(&tr));
        tr.media_id = "ynd_999999992".into();
        assert!(!LIBRARY.is_disliked(&tr));
    }

    #[test]
    fn stats_tracks_launches_minutes_and_top_five_deduped() {
        let tmp = std::env::temp_dir().join(format!("melos-stats-test-{}.json", now_ms()));
        let store = StatsStore::open_at(tmp.clone());
        store.record_launch();
        store.record_launch();

        let mut t1 = mk_track("1");
        t1.title = "Instant Crush".into();
        t1.artist_names = vec!["Daft Punk, Julian Casablancas".into()];
        let mut t1_ytm = t1.clone();
        t1_ytm.service_id = "ytm".into();
        t1_ytm.media_id = "ytm_abc".into();

        let mut t2 = mk_track("2");
        t2.title = "Get Lucky".into();
        t2.artist_names = vec!["Daft Punk".into()];

        store.record_play(&t1);
        store.record_play(&t1_ytm);
        store.add_listened_ms(Some(&t1), 125_000);
        store.record_play(&t2);
        store.add_listened_ms(Some(&t2), 60_000);
        store.flush();

        let reloaded = StatsStore::open_at(tmp.clone());
        let snap = reloaded.snapshot(5);
        assert_eq!(snap.launches, 2);
        assert_eq!(snap.total_plays, 3);
        assert_eq!(snap.total_listened_ms, 185_000);
        assert_eq!(snap.top_tracks.len(), 2);
        assert_eq!(snap.top_tracks[0].title, "Instant Crush");
        assert_eq!(snap.top_tracks[0].plays, 2);
        assert_eq!(snap.top_artists[0].name, "Daft Punk");
        assert_eq!(snap.top_artists[0].plays, 3);
        assert_eq!(snap.top_artists[1].name, "Julian Casablancas");
        assert_eq!(snap.top_artists[1].plays, 2);
        let _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn service_likes_preserves_optimistic_marks_during_inflight_refresh() {
        let sl = ServiceLikes::new_empty();
        let t1 = mk_track("1");
        let t2 = mk_track("2");
        let t3 = mk_track("3");

        // Симулируем старт refresh при mark_gen = 0, затем пользователь лайкает t2 и снимает лайк с t1 до прихода ответа
        let start_gen = sl.state.read().mark_gen;
        sl.mark(&t2, true);
        sl.mark(&t1, false);

        // Фоновый refresh приносит старый снимок [t1, t3] (ещё без t2 и всё ещё с t1)
        let fresh = vec![LikedBucket {
            service_id: "ynd".into(),
            service_name: "Яндекс Музыка".into(),
            tracks: vec![t1.clone(), t3.clone()],
        }];
        let merged = sl.apply_refresh_result(fresh, start_gen);
        assert!(!sl.is_liked(&t1.media_id), "unliked track must stay unliked");
        assert!(sl.is_liked(&t2.media_id), "optimistically liked track must survive refresh");
        assert!(sl.is_liked(&t3.media_id), "server track must be present");
        assert_eq!(merged[0].tracks.len(), 2);
    }
}
