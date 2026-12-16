use crate::core::model::{Snap, Track};
use crate::core::{atomic_write_text, PageCache, PATHS, RUNTIME};
use crate::search::norm;
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

pub struct SnapList {
    file: PathBuf,
    limit: usize,
    items: Arc<RwLock<Vec<Snap>>>,
    id_set: RwLock<HashSet<String>>,
    io_lock: Arc<Mutex<()>>,
    rev: AtomicU64,
}

impl SnapList {
    pub fn open(name: &str, limit: usize) -> Self {
        let file = PATHS.file(&format!("{name}.json"));
        let initial: Vec<Snap> = fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let ids = initial.iter().map(|s| s.media_id.clone()).collect();
        Self {
            file,
            limit,
            items: Arc::new(RwLock::new(initial)),
            id_set: RwLock::new(ids),
            io_lock: Arc::new(Mutex::new(())),
            rev: AtomicU64::new(1),
        }
    }

    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> Vec<Snap> {
        self.items.read().clone()
    }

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
        // Сериализуем запись в файл строго под замком, читая актуальное состояние (без гонки устаревших снимков)
        let file = self.file.clone();
        let lock = self.io_lock.clone();
        let items_ref = self.items.clone();
        std::thread::spawn(move || {
            let _g = lock.lock();
            let text = {
                let v = items_ref.read();
                serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
            };
            let _ = atomic_write_text(&file, &text);
        });
    }
}

pub struct Library {
    pub favorites: SnapList,
    pub history: SnapList,
    pub dislikes: SnapList,
    dislike_keys: RwLock<HashSet<String>>,
    service_dislike_ids: RwLock<HashSet<String>>,
    service_dislikes_loading: AtomicBool,
    offline_snaps: Arc<RwLock<Vec<Snap>>>,
    offline_io_lock: Arc<Mutex<()>>,
    favorites_order: Arc<RwLock<Vec<String>>>,
    favorites_order_io_lock: Arc<Mutex<()>>,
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
        for id in matches {
            self.dislikes.remove(&id);
        }
        self.rebuild_dislike_keys();
        self.dislike_keys.write().remove(&k);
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
            let mut handles = Vec::new();
            for svc in crate::services::SERVICES.all() {
                if !svc.is_logged() {
                    continue;
                }
                handles.push(tokio::spawn(async move {
                    svc.get_disliked_media_ids().await.ok()
                }));
            }
            let mut fetched_any = false;
            let mut ids = HashSet::new();
            for h in handles {
                if let Ok(Some(list)) = h.await {
                    fetched_any = true;
                    ids.extend(list);
                }
            }
            if fetched_any {
                let ser: Vec<String> = ids.iter().cloned().collect();
                PageCache::put_json(&Self::service_dislikes_cache_key(), &ser);
                *LIBRARY.service_dislike_ids.write() = ids;
            }
            LIBRARY
                .service_dislikes_loading
                .store(false, Ordering::SeqCst);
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
        let f = PATHS.file("library-offline.json");
        let lock = self.offline_io_lock.clone();
        let snaps_ref = self.offline_snaps.clone();
        std::thread::spawn(move || {
            let _g = lock.lock();
            let text = {
                let v = snaps_ref.read();
                serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
            };
            let _ = atomic_write_text(&f, &text);
        });
    }

    /// Применяет пользовательский порядок треков в «Избранном» / «Мне нравится».
    /// Новые треки, ещё не попавшие в сохранённый порядок, остаются сверху в естественном порядке.
    pub fn apply_favorites_order(&self, tracks: &mut Vec<Track>) {
        let order = self.favorites_order.read();
        apply_order_to_tracks(tracks, &order);
    }

    fn save_favorites_order(&self, next_order: Vec<String>) {
        *self.favorites_order.write() = next_order;
        let f = PATHS.file("favorites-order.json");
        let lock = self.favorites_order_io_lock.clone();
        let order_ref = self.favorites_order.clone();
        std::thread::spawn(move || {
            let _g = lock.lock();
            let text = {
                let v = order_ref.read();
                serde_json::to_string(&*v).unwrap_or_else(|_| "[]".into())
            };
            let _ = atomic_write_text(&f, &text);
        });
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
        let words: Vec<&str> = query.trim().split(' ').filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return true;
        }
        let hay = norm(&fields.join(" "));
        words.iter().all(|w| hay.contains(&norm(w)))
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

    pub async fn resolve_snaps(snaps: &[Snap]) -> Vec<Track> {
        let mut found: HashMap<String, Track> = HashMap::new();
        let mut by_svc: HashMap<String, Vec<String>> = HashMap::new();
        for s in snaps {
            // Сначала пробуем локально скачанный файл — работает мгновенно и в офлайне
            if crate::download::DOWNLOAD_INDEX.has(&s.media_id) {
                if let Some(local_tr) = crate::services::local::LocalService::offline_track_from_snap(s) {
                    found.insert(s.media_id.clone(), local_tr);
                    continue;
                }
            }
            by_svc
                .entry(s.service.clone())
                .or_default()
                .push(s.media_id.clone());
        }
        if !crate::core::NetStatus::is_offline() {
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
    let offline: Vec<Snap> = fs::read_to_string(PATHS.file("library-offline.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let favorites_order: Vec<String> = fs::read_to_string(PATHS.file("favorites-order.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    Library {
        favorites,
        history,
        dislikes,
        dislike_keys: RwLock::new(keys),
        service_dislike_ids: RwLock::new(HashSet::new()),
        service_dislikes_loading: AtomicBool::new(false),
        offline_snaps: Arc::new(RwLock::new(offline)),
        offline_io_lock: Arc::new(Mutex::new(())),
        favorites_order: Arc::new(RwLock::new(favorites_order)),
        favorites_order_io_lock: Arc::new(Mutex::new(())),
    }
});

// ── ServiceLikes (aggregates liked tracks across all logged-in services) ──

#[derive(Clone, Debug)]
pub struct LikedBucket {
    pub service_id: String,
    pub service_name: String,
    pub tracks: Vec<Track>,
}

pub struct ServiceLikes {
    all: RwLock<Vec<LikedBucket>>,
    ids: RwLock<HashSet<String>>,
    loading: AtomicBool,
    rev: AtomicU64,
}

impl ServiceLikes {
    pub fn snapshot(&self) -> Vec<LikedBucket> {
        self.all.read().clone()
    }

    pub fn is_liked(&self, media_id: &str) -> bool {
        self.ids.read().contains(media_id)
    }

    pub fn count(&self) -> usize {
        self.ids.read().len()
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }

    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn mark(&self, track: &Track, liked: bool) {
        {
            let mut ids = self.ids.write();
            if liked {
                ids.insert(track.media_id.clone());
            } else {
                ids.remove(&track.media_id);
            }
        }
        let mut all = self.all.write();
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
        self.rev.fetch_add(1, Ordering::Relaxed);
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
            *self.all.write() = buckets;
            *self.ids.write() = ids;
            self.rev.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn refresh(&self) {
        if crate::core::NetStatus::is_offline() {
            return;
        }
        if self.loading.swap(true, Ordering::SeqCst) {
            return;
        }
        RUNTIME.spawn(async {
            let prev: HashMap<String, LikedBucket> = SERVICE_LIKES
                .all
                .read()
                .iter()
                .map(|b| (b.service_id.clone(), b.clone()))
                .collect();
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
            let mut ids = HashSet::new();
            for h in handles {
                if let Ok(Some(b)) = h.await {
                    for t in &b.tracks {
                        ids.insert(t.media_id.clone());
                    }
                    result.push(b);
                }
            }
            if result.iter().any(|b| !b.tracks.is_empty()) {
                let ser: Vec<(String, String, Vec<Track>)> = result
                    .iter()
                    .map(|b| (b.service_id.clone(), b.service_name.clone(), b.tracks.clone()))
                    .collect();
                PageCache::put_json(&Self::cache_key(), &ser);
            }
            *SERVICE_LIKES.all.write() = result;
            *SERVICE_LIKES.ids.write() = ids;
            SERVICE_LIKES.loading.store(false, Ordering::SeqCst);
            SERVICE_LIKES.rev.fetch_add(1, Ordering::Relaxed);
        });
    }
}

pub static SERVICE_LIKES: Lazy<ServiceLikes> = Lazy::new(|| ServiceLikes {
    all: RwLock::new(Vec::new()),
    ids: RwLock::new(HashSet::new()),
    loading: AtomicBool::new(false),
    rev: AtomicU64::new(1),
});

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
}
