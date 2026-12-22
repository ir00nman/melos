use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::core::model::{NamedPath, NodeItem, NodeKind, Snap, Track};
use crate::core::{now_ms, toast_error, toast_short, NetStatus, PageCache, RUNTIME};
use crate::download::{DownloadState, DOWNLOADS, DOWNLOAD_INDEX};
use crate::library::{Library, LIBRARY, SERVICE_LIKES};
use crate::platform::{copy_to_clipboard, open_dir, open_url};
use crate::search::norm;
use crate::services::local::LocalService;
use crate::services::SERVICES;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{
    cap, icon_btn, is_likes_node, paint_bars, paint_cover, pill, primary_btn, search_input,
    secondary_btn, seg, seg_width, skeleton_rows, text_trunc, text_trunc_highlighted,
};
use crate::ui::rows::{
    node_card, save_to_device, sort_pill, sort_pill_width, sort_tracks, track_row,
    track_row_collection, SortKey, TrackSort,
};
use crate::ui::state::{
    open_node, post_ui, smart_open_artist, smart_open_track_in_album, split_artists, NavState,
    PulseState, Screen, UiCmd, PINS,
};
use crate::ui::theme::{
    fmt_ms, font_bold, font_medium, font_semibold, service_name_in, tracks_count, with_alpha, Look,
    Palette, FS_BODY, FS_DISPLAY, FS_SM, FS_TITLE, R_LG, R_MD, R_SM,
};
use egui::{
    Align2, CornerRadius, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, ScrollArea, Sense, Ui,
    Vec2,
};
use parking_lot::Mutex;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Default)]
struct NodeFetchResult {
    items: Vec<NodeItem>,
    error: Option<String>,
    page: usize,
    is_revalidate: bool,
}

pub struct NodeLoader {
    pub node: NodeItem,
    pub items: Vec<NodeItem>,
    pages: Vec<Vec<NodeItem>>,
    pub loading: bool,
    pub error: Option<String>,
    pub page: usize,
    pub end: bool,
    pub related: Vec<NamedPath>,
    pub resolved_share_url: Option<String>,
    incoming: Arc<Mutex<Vec<NodeFetchResult>>>,
    share_incoming: Arc<Mutex<Option<String>>>,
}

impl NodeLoader {
    pub fn new(node: NodeItem, ctx: Option<egui::Context>) -> Self {
        let related = SERVICES
            .for_path(&node.path)
            .map(|s| s.related_paths(&node))
            .unwrap_or_default();
        let direct = node
            .service_url
            .clone()
            .filter(|u| u.starts_with("http"));
        let mut s = Self {
            node,
            items: Vec::new(),
            pages: Vec::new(),
            loading: false,
            error: None,
            page: 0,
            end: false,
            related,
            resolved_share_url: direct,
            incoming: Arc::new(Mutex::new(Vec::new())),
            share_incoming: Arc::new(Mutex::new(None)),
        };
        // Для «Мне нравится» в Яндекс Музыке подтягиваем реальную ссылку плейлиста (kind = 3)
        if s.resolved_share_url.is_none() && s.node.id == "myTracks" {
            if let Some(svc) = SERVICES.for_path(&s.node.path) {
                let inc = s.share_incoming.clone();
                let ctx_s = ctx.clone();
                RUNTIME.spawn(async move {
                    if let Some(u) = svc.liked_playlist_url().await {
                        *inc.lock() = Some(u);
                        if let Some(c) = ctx_s {
                            c.request_repaint();
                        }
                    }
                });
            }
        }
        s.load_more(ctx);
        s
    }

    fn rebuild_items(&mut self) {
        let mut seen = HashSet::new();
        let mut flat = Vec::new();
        for pg in &self.pages {
            for item in pg {
                if seen.insert(item.path.clone()) {
                    flat.push(item.clone());
                }
            }
        }
        self.items = flat;
    }

    pub fn poll(&mut self) {
        if let Some(u) = self.share_incoming.lock().take() {
            self.resolved_share_url = Some(u);
        }
        let batch: Vec<NodeFetchResult> = std::mem::take(&mut *self.incoming.lock());
        for r in batch {
            if let Some(err) = r.error {
                self.error = Some(err);
                self.loading = false;
                continue;
            }
            if r.is_revalidate {
                if r.page < self.pages.len() {
                    self.pages[r.page] = r.items;
                    self.rebuild_items();
                }
                continue;
            }
            let prev_len = self.items.len();
            if self.pages.len() <= r.page {
                self.pages.resize_with(r.page + 1, Vec::new);
            }
            self.pages[r.page] = r.items;
            self.rebuild_items();
            let empty = self.items.len() == prev_len;
            self.page = r.page + 1;
            if !self.node.pageable || empty {
                self.end = true;
            }
            self.loading = false;
        }
    }

    pub fn load_more(&mut self, ctx: Option<egui::Context>) {
        if self.loading || self.end {
            return;
        }
        let Some(svc) = SERVICES.for_path(&self.node.path) else {
            self.end = true;
            return;
        };
        self.loading = true;
        self.error = None;
        let page = self.page;
        let pageable = self.node.pageable;
        let path = self.node.path.clone();
        let account = if svc.is_logged() {
            svc.login_info()
        } else {
            "anon".into()
        };
        let cache_key = format!(
            "rpage:{}:{}:{}:{}",
            svc.id(),
            path,
            if pageable { page } else { 0 },
            account
        );

        let inc = self.incoming.clone();
        RUNTIME.spawn(async move {
            let key_read = cache_key.clone();
            let cached = tokio::task::spawn_blocking(move || {
                PageCache::get_json::<Vec<NodeItem>>(&key_read)
            })
            .await
            .ok()
            .flatten();
            let had_cache = if let Some(cached) = cached {
                if !cached.is_empty() {
                    inc.lock().push(NodeFetchResult {
                        items: cached,
                        error: None,
                        page,
                        is_revalidate: false,
                    });
                    if let Some(ref c) = ctx {
                        c.request_repaint();
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };

            match svc
                .get_node_content(&path, if pageable { Some(page) } else { None })
                .await
            {
                Ok(list) => {
                    if had_cache || !list.is_empty() {
                        let key_write = cache_key;
                        let list_write = list.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            PageCache::put_json(&key_write, &list_write);
                        })
                        .await;
                    }
                    inc.lock().push(NodeFetchResult {
                        items: list,
                        error: None,
                        page,
                        is_revalidate: had_cache,
                    });
                }
                Err(e) => {
                    if !had_cache {
                        inc.lock().push(NodeFetchResult {
                            items: Vec::new(),
                            error: Some(e.to_string()),
                            page,
                            is_revalidate: false,
                        });
                    }
                }
            }
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.items.iter().filter_map(|n| n.track.clone()).collect()
    }

    pub fn dirs(&self) -> Vec<NodeItem> {
        self.items
            .iter()
            .filter(|n| n.track.is_none())
            .cloned()
            .collect()
    }
}

#[derive(Default)]
struct NodeTrackCache {
    path: String,
    items_len: usize,
    first_id: String,
    last_id: String,
    sort_key: Option<SortKey>,
    sort_asc: bool,
    fav_order_rev: u64,
    is_likes: bool,
    all_tracks: Vec<Track>,
    base_ids: Vec<String>,
}

#[derive(Default)]
struct LibTrackCache {
    sig: u64,
    offline: bool,
    only_dl: bool,
    sort_key: Option<SortKey>,
    sort_asc: bool,
    fav_order_rev: u64,
    q: String,
    lib_all_ids: Vec<String>,
    filtered: Vec<Track>,
}

type PathPendingSlot = Arc<Mutex<Option<Result<NodeItem, String>>>>;
type TrackRelatedEntry = (Vec<NamedPath>, Vec<(NamedPath, NodeLoader)>);
type NodeSupBatch = Vec<(String, String, Vec<Track>)>;
type HistIncomingSlot = Arc<Mutex<Option<(u64, HashMap<String, Track>)>>>;
type FavIncomingSlot = Arc<Mutex<Option<(u64, Vec<Track>)>>>;

pub struct ScreensState {
    loaders: HashMap<String, NodeLoader>,
    path_pending: HashMap<String, PathPendingSlot>,
    track_related: HashMap<String, TrackRelatedEntry>,
    pub node_filter: HashMap<String, String>,
    pub node_sort: HashMap<String, TrackSort>,
    node_sort_open: HashMap<String, bool>,
    node_sup_edit: HashMap<String, (String, i64)>,
    node_sup_sent: HashMap<String, String>,
    node_sup_res: HashMap<String, (String, Vec<Track>)>,
    node_sup_incoming: Arc<Mutex<NodeSupBatch>>,
    pub lib_filter: String,
    pub lib_only_dl: bool,
    pub lib_sort: TrackSort,
    lib_sort_open: bool,
    pub hist_filter: String,
    pub hist_sort: TrackSort,
    hist_sort_open: bool,
    hist_resolved: HashMap<String, Track>,
    hist_rev: u64,
    hist_incoming: HistIncomingSlot,
    pub copied_until: HashMap<String, i64>,
    fav_resolved: Vec<Track>,
    fav_rev: u64,
    fav_incoming: FavIncomingSlot,
    last_offline_cache_sig: u64,
    last_svc_rev: u64,
    pub last_had_filter_input: bool,
    fav_drag_scope: String,
    fav_dragging_idx: Option<usize>,
    fav_drag_dy: f32,
    history_clear_confirm_until: i64,
    node_track_cache: NodeTrackCache,
    lib_track_cache: LibTrackCache,
}

impl ScreensState {
    pub fn new() -> Self {
        Self {
            loaders: HashMap::new(),
            path_pending: HashMap::new(),
            track_related: HashMap::new(),
            node_filter: HashMap::new(),
            node_sort: HashMap::new(),
            node_sort_open: HashMap::new(),
            node_sup_edit: HashMap::new(),
            node_sup_sent: HashMap::new(),
            node_sup_res: HashMap::new(),
            node_sup_incoming: Arc::new(Mutex::new(Vec::new())),
            lib_filter: String::new(),
            lib_only_dl: false,
            lib_sort: TrackSort::load("library"),
            lib_sort_open: false,
            hist_filter: String::new(),
            hist_sort: TrackSort::load("history"),
            hist_sort_open: false,
            hist_resolved: HashMap::new(),
            hist_rev: 0,
            hist_incoming: Arc::new(Mutex::new(None)),
            copied_until: HashMap::new(),
            fav_resolved: Vec::new(),
            fav_rev: 0,
            fav_incoming: Arc::new(Mutex::new(None)),
            last_offline_cache_sig: 0,
            last_svc_rev: SERVICES.revision(),
            last_had_filter_input: false,
            fav_drag_scope: String::new(),
            fav_dragging_idx: None,
            fav_drag_dy: 0.0,
            history_clear_confirm_until: 0,
            node_track_cache: NodeTrackCache::default(),
            lib_track_cache: LibTrackCache::default(),
        }
    }

    /// Сбрасывает кэш узлов при смене аккаунта и ограничивает рост карт в долгой сессии.
    pub fn sync_services(&mut self) {
        let rev = SERVICES.revision();
        if rev != self.last_svc_rev {
            self.last_svc_rev = rev;
            self.loaders.clear();
            self.path_pending.clear();
            self.track_related.clear();
            self.node_sup_res.clear();
            self.node_sup_sent.clear();
            self.hist_resolved.clear();
            self.hist_rev = 0;
        }
        let now = now_ms();
        if self.copied_until.len() > 64 {
            self.copied_until.retain(|_, &mut t| t > now);
        }
        if self.loaders.len() > 48 {
            self.loaders.clear();
        }
        if self.node_filter.len() > 128 {
            self.node_filter.retain(|_, v| !v.is_empty());
            if self.node_filter.len() > 128 {
                self.node_filter.clear();
            }
        }
        if self.node_sort.len() > 128 {
            self.node_sort.clear();
            self.node_sort_open.clear();
        }
        if self.node_sup_edit.len() > 128 {
            self.node_sup_edit.clear();
        }
        if self.path_pending.len() > 48 {
            self.path_pending.clear();
        }
        if self.track_related.len() > 32 {
            self.track_related.clear();
        }
        if self.node_sup_res.len() > 32 {
            self.node_sup_res.clear();
            self.node_sup_sent.clear();
        }
    }

    pub fn has_open_sort(&self) -> bool {
        self.lib_sort_open || self.hist_sort_open || self.node_sort_open.values().any(|&v| v)
    }

    pub fn close_open_sorts(&mut self) {
        self.lib_sort_open = false;
        self.hist_sort_open = false;
        for v in self.node_sort_open.values_mut() {
            *v = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_node_screen(
        &mut self,
        ui: &mut Ui,
        node: &NodeItem,
        p: &Palette,
        look: &Look,
        nav: &mut NavState,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        for (spath, sq, tracks) in std::mem::take(&mut *self.node_sup_incoming.lock()) {
            self.node_sup_res.insert(spath, (sq, tracks));
        }

        let path = node.path.clone();
        if !self.loaders.contains_key(&path) {
            if self.loaders.len() > 24 {
                self.loaders.clear();
            }
            self.loaders
                .insert(path.clone(), NodeLoader::new(node.clone(), Some(ui.ctx().clone())));
        }
        {
            let loader = self.loaders.get_mut(&path).unwrap();
            loader.poll();
        }

        // На странице исполнителя автоматически подгружаем «Популярные треки» прямо на экране
        let artist_pop_node: Option<NodeItem> = {
            let l = self.loaders.get(&path).unwrap();
            if node.kind == NodeKind::Artist && l.tracks().is_empty() {
                let dirs = l.dirs();
                dirs.iter()
                    .find(|d| {
                        let n = d.name.to_lowercase();
                        d.content_kind == NodeKind::Track
                            && (n.contains("популяр")
                                || n.contains("popular")
                                || n.contains("топ")
                                || n.contains("top"))
                    })
                    .or_else(|| dirs.iter().find(|d| d.content_kind == NodeKind::Track))
                    .cloned()
            } else {
                None
            }
        };
        if let Some(ref pop) = artist_pop_node {
            if !self.loaders.contains_key(&pop.path) {
                self.loaders.insert(
                    pop.path.clone(),
                    NodeLoader::new(pop.clone(), Some(ui.ctx().clone())),
                );
            }
            self.loaders.get_mut(&pop.path).unwrap().poll();
        }

        let (related, share_url, loading, error, end, tracks_raw, dirs_raw) = {
            let l = self.loaders.get(&path).unwrap();
            (
                l.related.clone(),
                l.resolved_share_url.clone(),
                l.loading,
                l.error.clone(),
                l.end,
                l.tracks(),
                l.dirs(),
            )
        };
        let (pop_tracks, pop_loading, pop_end) = artist_pop_node
            .as_ref()
            .and_then(|pop| self.loaders.get(&pop.path))
            .map(|l| (l.tracks(), l.loading, l.end))
            .unwrap_or((Vec::new(), false, true));

        let sort_key_name = format!("node:{path}");
        let sort = *self
            .node_sort
            .entry(path.clone())
            .or_insert_with(|| TrackSort::load(&sort_key_name));
        let raw_tracks = if !tracks_raw.is_empty() {
            tracks_raw
        } else {
            pop_tracks
        };
        let is_likes_collection = is_likes_node(node);
        let total_tracks = raw_tracks.len();
        let fav_ord_rev = if is_likes_collection {
            LIBRARY.favorites_order_rev()
        } else {
            0
        };
        let first_id = raw_tracks
            .first()
            .map(|t| t.media_id.clone())
            .unwrap_or_default();
        let last_id = raw_tracks
            .last()
            .map(|t| t.media_id.clone())
            .unwrap_or_default();
        let cache_hit = self.node_track_cache.path == path
            && self.node_track_cache.items_len == total_tracks
            && self.node_track_cache.first_id == first_id
            && self.node_track_cache.last_id == last_id
            && self.node_track_cache.sort_key == Some(sort.key)
            && self.node_track_cache.sort_asc == sort.asc
            && self.node_track_cache.fav_order_rev == fav_ord_rev
            && self.node_track_cache.is_likes == is_likes_collection;
        if !cache_hit {
            let mut sorted = raw_tracks;
            if is_likes_collection {
                LIBRARY.apply_favorites_order(&mut sorted);
            }
            let base_ids: Vec<String> = if is_likes_collection {
                sorted.iter().map(|t| t.media_id.clone()).collect()
            } else {
                Vec::new()
            };
            sort_tracks(&mut sorted, sort);
            self.node_track_cache = NodeTrackCache {
                path: path.clone(),
                items_len: total_tracks,
                first_id,
                last_id,
                sort_key: Some(sort.key),
                sort_asc: sort.asc,
                fav_order_rev: fav_ord_rev,
                is_likes: is_likes_collection,
                all_tracks: sorted,
                base_ids,
            };
        }
        let all_tracks = self.node_track_cache.all_tracks.clone();
        let collection_all_ids = self.node_track_cache.base_ids.clone();

        // При включённой сортировке пагинированного списка подгружаем все страницы (до 5000 треков)
        let active_tracks_end = if artist_pop_node.is_some() && end {
            pop_end
        } else {
            end
        };
        let collecting_for_sort =
            sort.key != SortKey::Service && !active_tracks_end && total_tracks < 5000 && error.is_none();
        if collecting_for_sort {
            let target_path = if artist_pop_node.is_some() && end {
                artist_pop_node
                    .as_ref()
                    .map(|p| p.path.as_str())
                    .unwrap_or(path.as_str())
            } else {
                path.as_str()
            };
            if let Some(l) = self.loaders.get_mut(target_path) {
                if !l.loading && !l.end && l.error.is_none() {
                    l.load_more(Some(ui.ctx().clone()));
                }
            }
        }

        let shown_dirs: Vec<NodeItem> = match &artist_pop_node {
            Some(pop) => dirs_raw.into_iter().filter(|d| d.path != pop.path).collect(),
            None => dirs_raw,
        };
        let total_dirs = shown_dirs.len();

        let filter_text = self.node_filter.entry(path.clone()).or_default().clone();
        let q = filter_text.trim().to_string();
        let filtered_tracks: Vec<Track> = if q.is_empty() {
            all_tracks
        } else {
            all_tracks
                .into_iter()
                .filter(|t| Library::track_matches(t, &q))
                .collect()
        };
        let filtered_dirs: Vec<NodeItem> = if q.is_empty() {
            shown_dirs
        } else {
            shown_dirs
                .into_iter()
                .filter(|d| {
                    Library::words_match(&q, &[&d.name, d.summary.as_deref().unwrap_or("")])
                })
                .collect()
        };

        let svc = SERVICES.for_path(&path);
        // Серверное дополнение при малом числе локальных совпадений (пауза 850 мс)
        if q.chars().count() >= 2 && filtered_tracks.len() <= 3 && svc.is_some() {
            let entry = self
                .node_sup_edit
                .entry(path.clone())
                .or_insert_with(|| (q.clone(), now_ms()));
            if entry.0 != q {
                *entry = (q.clone(), now_ms());
            }
            let elapsed = now_ms() - entry.1;
            let already_sent = self.node_sup_sent.get(&path).map(|s| s == &q).unwrap_or(false);
            if !already_sent {
                if elapsed >= 850 {
                    self.node_sup_sent.insert(path.clone(), q.clone());
                    if let Some(ref s) = svc {
                        if let Some(root) = s
                            .root_nodes()
                            .into_iter()
                            .find(|r| r.searchable && r.content_kind == NodeKind::Track)
                        {
                            let spec = s.specify_search(&root, &q);
                            let s_c = s.clone();
                            let p_c = path.clone();
                            let q_c = q.clone();
                            let inc = self.node_sup_incoming.clone();
                            let ctx_c = ui.ctx().clone();
                            RUNTIME.spawn(async move {
                                let found: Vec<Track> = s_c
                                    .get_node_content(&spec.path, Some(0))
                                    .await
                                    .unwrap_or_default()
                                    .into_iter()
                                    .filter_map(|n| n.track)
                                    .take(12)
                                    .collect();
                                inc.lock().push((p_c, q_c, found));
                                ctx_c.request_repaint();
                            });
                        }
                    }
                } else {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(
                        (850 - elapsed).max(30) as u64,
                    ));
                }
            }
        } else if q.chars().count() < 2 {
            self.node_sup_sent.remove(&path);
            self.node_sup_res.remove(&path);
        }

        let sup_tracks: Vec<Track> = if q.chars().count() >= 2 && filtered_tracks.len() <= 3 {
            let local_ids: HashSet<&str> =
                filtered_tracks.iter().map(|t| t.media_id.as_str()).collect();
            self.node_sup_res
                .get(&path)
                .filter(|(sq, _)| sq == &q)
                .map(|(_, v)| {
                    v.iter()
                        .filter(|t| !local_ids.contains(t.media_id.as_str()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let ctx_title = node.name.clone();
        let is_playlist_like =
            node.kind == NodeKind::Playlist || (node.id == "myTracks" && share_url.is_some());
        let is_copied = self
            .copied_until
            .get(&path)
            .map(|&t| now_ms() < t)
            .unwrap_or(false);

        let mut want_more = false;
        let mut want_more_pop = false;
        let mut retry = false;
        let mut rescan_local = false;
        let is_local_node = node.service_id == "local";

        ScrollArea::vertical()
            .id_salt(("node_scroll", &path))
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();
                        let stacked = avail_w < 460.0;
                        let narrow = avail_w < 560.0;
                        let cov_sz = if stacked {
                            156.0
                        } else if narrow {
                            164.0
                        } else {
                            196.0
                        };

                        let mut draw_meta = |ui: &mut Ui,
                                             atlas: &mut IconAtlas,
                                             copied_until: &mut HashMap<String, i64>| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 8.0;
                                ui.horizontal(|ui| {
                                    cap(ui, p, node.kind.label_ru());
                                    if let Some(ref s) = svc {
                                        let label = s.name();
                                        let b_font = FontId::new(FS_SM, font_medium());
                                        let bw = ui
                                            .painter()
                                            .layout_no_wrap(label.into(), b_font.clone(), p.muted)
                                            .size()
                                            .x
                                            + 28.0;
                                        let (br, bresp) = ui.allocate_exact_size(
                                            Vec2::new(bw, 22.0),
                                            if share_url.is_some() {
                                                Sense::click()
                                            } else {
                                                Sense::hover()
                                            },
                                        );
                                        let bresp = if share_url.is_some() {
                                            bresp
                                                .on_hover_cursor(CursorIcon::PointingHand)
                                                .on_hover_text(format!(
                                                    "Открыть в {}",
                                                    service_name_in(label)
                                                ))
                                        } else {
                                            bresp
                                        };
                                        if bresp.hovered() && share_url.is_some() {
                                            ui.painter().rect_filled(
                                                br,
                                                CornerRadius::same(R_SM as u8),
                                                with_alpha(p.txt, 0.07),
                                            );
                                        }
                                        atlas.paint_logo(
                                            ui.ctx(),
                                            ui.painter(),
                                            Pos2::new(br.left() + 10.0, br.center().y),
                                            14.0,
                                            s.id(),
                                            1.0,
                                        );
                                        ui.painter().text(
                                            Pos2::new(br.left() + 22.0, br.center().y),
                                            Align2::LEFT_CENTER,
                                            label,
                                            b_font,
                                            if bresp.hovered() && share_url.is_some() {
                                                p.txt
                                            } else {
                                                p.muted
                                            },
                                        );
                                        if bresp.clicked() {
                                            if let Some(ref u) = share_url {
                                                open_url(u);
                                            }
                                        }
                                    }
                                });

                                ui.label(
                                    egui::RichText::new(&node.name)
                                        .font(FontId::new(
                                            if narrow { FS_TITLE } else { FS_DISPLAY },
                                            font_bold(),
                                        ))
                                        .color(p.txt),
                                );
                                if let Some(ref sum) = node.summary {
                                    if !sum.is_empty() {
                                        ui.label(
                                            egui::RichText::new(sum)
                                                .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                                .color(p.muted),
                                        );
                                    }
                                }

                                if !filtered_tracks.is_empty()
                                    || share_url.is_some()
                                    || !related.is_empty()
                                    || is_local_node
                                {
                                    ui.horizontal_wrapped(|ui| {
                                        if is_local_node
                                            && pill(
                                                ui,
                                                p,
                                                atlas,
                                                "Пересканировать",
                                                false,
                                                Some(Ic::Refresh),
                                            )
                                            .on_hover_text("Заново просканировать локальные папки")
                                            .clicked()
                                        {
                                            rescan_local = true;
                                        }
                                        if !filtered_tracks.is_empty()
                                            && !is_local_node
                                            && pill(
                                                ui,
                                                p,
                                                atlas,
                                                "Скачать",
                                                false,
                                                Some(Ic::Download),
                                            )
                                            .on_hover_text("Сохранить на устройство")
                                            .clicked()
                                        {
                                            save_to_device(filtered_tracks.clone());
                                        }
                                        if let Some(ref u) = share_url {
                                            let r = pill(
                                                ui,
                                                p,
                                                atlas,
                                                if is_copied {
                                                    "Ссылка скопирована"
                                                } else {
                                                    "Поделиться"
                                                },
                                                is_copied,
                                                Some(if is_copied { Ic::Check } else { Ic::Share }),
                                            );
                                            if r.clicked() {
                                                if copy_to_clipboard(u) {
                                                    copied_until.insert(path.clone(), now_ms() + 1800);
                                                    toast_short(if is_playlist_like {
                                                        "Ссылка на плейлист скопирована"
                                                    } else {
                                                        "Ссылка скопирована"
                                                    });
                                                } else {
                                                    crate::core::toast_error("Не удалось скопировать ссылку");
                                                }
                                            }
                                        }
                                        for r in &related {
                                            let ic = match r.kind {
                                                NodeKind::Artist => Ic::User,
                                                NodeKind::Album => Ic::Disc,
                                                NodeKind::Radio => Ic::Wave,
                                                _ => Ic::Link,
                                            };
                                            if pill(ui, p, atlas, &r.name, false, Some(ic))
                                                .clicked()
                                            {
                                                post_ui(UiCmd::Go(Screen::OpenPath {
                                                    path: r.path.clone(),
                                                    title: r.name.clone(),
                                                }));
                                            }
                                        }
                                    });
                                }
                            });
                        };

                        let hide_header_cover = is_likes_node(node) || node.best_cover().is_none();
                        let header_fb = match node.kind {
                            NodeKind::Artist => Ic::User,
                            NodeKind::Playlist => Ic::List,
                            NodeKind::Radio => Ic::Wave,
                            NodeKind::Album => Ic::Disc,
                            NodeKind::Track => Ic::Note,
                            NodeKind::Directory => Ic::Folder,
                        };
                        let header_resp = if hide_header_cover {
                            ui.vertical(|ui| {
                                draw_meta(ui, atlas, &mut self.copied_until);
                            })
                            .response
                        } else if stacked {
                            ui.vertical(|ui| {
                                let (cov_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(cov_sz), Sense::hover());
                                paint_cover(
                                    ui.ctx(),
                                    ui.painter(),
                                    cov_r,
                                    R_LG,
                                    node.kind == NodeKind::Artist,
                                    node.best_cover(),
                                    header_fb,
                                    images,
                                    atlas,
                                    p,
                                );
                                ui.add_space(10.0);
                                draw_meta(ui, atlas, &mut self.copied_until);
                            })
                            .response
                        } else {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 20.0;
                                let (cov_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(cov_sz), Sense::hover());
                                paint_cover(
                                    ui.ctx(),
                                    ui.painter(),
                                    cov_r,
                                    R_LG,
                                    node.kind == NodeKind::Artist,
                                    node.best_cover(),
                                    header_fb,
                                    images,
                                    atlas,
                                    p,
                                );
                                draw_meta(ui, atlas, &mut self.copied_until);
                            })
                            .response
                        };

                        // Контекстное меню шапки
                        header_resp.context_menu(|ui| {
                            if !filtered_tracks.is_empty()
                                && ui.button("Сохранить на устройство…").clicked()
                            {
                                save_to_device(filtered_tracks.clone());
                                ui.close_menu();
                            }
                            if let Some(ref u) = share_url {
                                if ui.button("Поделиться ссылкой").clicked() {
                                    if copy_to_clipboard(u) {
                                        self.copied_until.insert(path.clone(), now_ms() + 1800);
                                        toast_short(if is_playlist_like {
                                            "Ссылка на плейлист скопирована"
                                        } else {
                                            "Ссылка скопирована"
                                        });
                                    } else {
                                        crate::core::toast_error("Не удалось скопировать ссылку");
                                    }
                                    ui.close_menu();
                                }
                                if let Some(ref s) = svc {
                                    if ui
                                        .button(format!("Открыть в {}", service_name_in(s.name())))
                                        .clicked()
                                    {
                                        open_url(u);
                                        ui.close_menu();
                                    }
                                }
                            }
                            let pinned = PINS.is_pinned(&path);
                            if ui.button(if pinned { "Открепить" } else { "Закрепить" }).clicked() {
                                if PINS.toggle(node) {
                                    toast_short("Закреплено в быстром поиске (⌘K)");
                                }
                                ui.close_menu();
                            }
                        });

                        ui.add_space(12.0);

                        let show_filter = total_tracks + total_dirs > 4 || !filter_text.is_empty();
                        self.last_had_filter_input = show_filter;
                        let show_sort = total_tracks > 0 && node.kind != NodeKind::Album;
                        if show_filter || show_sort {
                            ui.horizontal(|ui| {
                                let s_cur = *self.node_sort.entry(path.clone()).or_default();
                                let sort_w = if show_sort {
                                    sort_pill_width(ui, p, s_cur) + 8.0
                                } else {
                                    0.0
                                };
                                if show_filter {
                                    let f_w = (ui.available_width() - sort_w).max(120.0);
                                    let fid = Id::new(("nf", &path));
                                    ui.allocate_ui(Vec2::new(f_w, 34.0), |ui| {
                                        let entry = self.node_filter.entry(path.clone()).or_default();
                                        let (fresp, _) = search_input(
                                            ui,
                                            p,
                                            atlas,
                                            fid,
                                            entry,
                                            "Фильтр по названию, исполнителю, альбому",
                                            34.0,
                                        );
                                        if nav.focus_filter_req {
                                            fresp.request_focus();
                                            nav.focus_filter_req = false;
                                        }
                                        if nav.clear_filter_req {
                                            if !entry.is_empty() {
                                                entry.clear();
                                            } else {
                                                ui.memory_mut(|m| m.surrender_focus(fid));
                                            }
                                            nav.clear_filter_req = false;
                                        }
                                    });
                                } else {
                                    ui.add_space((ui.available_width() - sort_w).max(0.0));
                                }
                                if show_sort {
                                    let s_entry = self.node_sort.entry(path.clone()).or_default();
                                    let s_open =
                                        self.node_sort_open.entry(path.clone()).or_insert(false);
                                    if sort_pill(
                                        ui,
                                        p,
                                        atlas,
                                        Id::new(("ns", &path)),
                                        s_entry,
                                        s_open,
                                    ) {
                                        s_entry.save(&sort_key_name);
                                    }
                                }
                            });
                            if collecting_for_sort {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new("собираю все треки…")
                                        .font(FontId::new(FS_SM, FontFamily::Proportional))
                                        .color(p.muted),
                                );
                            }
                            ui.add_space(8.0);
                        }

                        if !filtered_dirs.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                                for d in &filtered_dirs {
                                    if d.best_cover().is_none() && d.kind == NodeKind::Directory {
                                        let ic = if d.content_kind == NodeKind::Album {
                                            Ic::Disc
                                        } else {
                                            Ic::User
                                        };
                                        if pill(ui, p, atlas, &d.name, false, Some(ic)).clicked() {
                                            open_node(d.clone());
                                        }
                                    } else if node_card(
                                        ui,
                                        d,
                                        p,
                                        images,
                                        atlas,
                                        &mut self.copied_until,
                                    ) {
                                        open_node(d.clone());
                                    }
                                }
                            });
                            ui.add_space(10.0);
                        }

                        if let Some(ref pop) = artist_pop_node {
                            if !filtered_tracks.is_empty() || pop_loading {
                                cap(ui, p, &pop.name);
                                ui.add_space(6.0);
                            }
                        }

                        let likes_draggable = is_likes_collection
                            && q.is_empty()
                            && sort.key == SortKey::Service
                            && filtered_tracks.len() > 1;
                        if is_likes_collection && self.fav_drag_scope != path {
                            self.fav_drag_scope = path.clone();
                            self.fav_dragging_idx = None;
                            self.fav_drag_dy = 0.0;
                        }
                        if (!likes_draggable
                            || self
                                .fav_dragging_idx
                                .is_some_and(|idx| idx >= filtered_tracks.len()))
                            && is_likes_collection {
                                self.fav_dragging_idx = None;
                                self.fav_drag_dy = 0.0;
                            }
                        let row_step = 54.0 + ui.spacing().item_spacing.y;
                        let target_slot: Option<usize> = if likes_draggable {
                            self.fav_dragging_idx.map(|from| {
                                let delta = (self.fav_drag_dy / row_step).round() as isize;
                                (from as isize + delta)
                                    .clamp(0, filtered_tracks.len() as isize - 1)
                                    as usize
                            })
                        } else {
                            None
                        };
                        let mut drop_move: Option<(usize, usize)> = None;
                        let mut move_top_id: Option<String> = None;
                        let mut move_bottom_id: Option<String> = None;

                        for (i, t) in filtered_tracks.iter().enumerate() {
                            let is_dragged =
                                likes_draggable && self.fav_dragging_idx == Some(i);
                            if let (Some(from), Some(to)) = (self.fav_dragging_idx, target_slot) {
                                if likes_draggable && to == i && to < from {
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
                            let act = if is_likes_collection {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    if likes_draggable {
                                        let (hr, hresp) = ui.allocate_exact_size(
                                            Vec2::new(18.0, 50.0),
                                            Sense::drag(),
                                        );
                                        let vis = ui.is_rect_visible(hr.expand(80.0));
                                        if vis || is_dragged {
                                            let hresp = hresp
                                                .on_hover_cursor(CursorIcon::Grab)
                                                .on_hover_text("Перетащить");
                                            if hresp.drag_started() {
                                                self.fav_dragging_idx = Some(i);
                                                self.fav_drag_dy = 0.0;
                                            }
                                            if hresp.dragged() && self.fav_dragging_idx == Some(i) {
                                                self.fav_drag_dy += hresp.drag_delta().y;
                                            }
                                            if hresp.drag_stopped() && self.fav_dragging_idx == Some(i)
                                            {
                                                if let Some(to) = target_slot {
                                                    if to != i {
                                                        drop_move = Some((i, to));
                                                    }
                                                }
                                                self.fav_dragging_idx = None;
                                                self.fav_drag_dy = 0.0;
                                            }
                                            if vis {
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
                                                        with_alpha(p.muted, 0.55)
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    track_row_collection(
                                        ui,
                                        t,
                                        i,
                                        p,
                                        look,
                                        pulse,
                                        images,
                                        atlas,
                                        node.kind != NodeKind::Album,
                                        false,
                                        true,
                                        false,
                                        if is_dragged { 0.35 } else { 1.0 },
                                        &q,
                                        None,
                                    )
                                })
                                .inner
                            } else {
                                track_row(
                                    ui,
                                    t,
                                    i,
                                    p,
                                    look,
                                    pulse,
                                    images,
                                    atlas,
                                    node.kind != NodeKind::Album,
                                    false,
                                    true,
                                    false,
                                    1.0,
                                    &q,
                                    None,
                                )
                            };
                            if act.play {
                                PLAYER.play_list(filtered_tracks.clone(), i, Some(ctx_title.clone()));
                            }
                            if act.move_top {
                                move_top_id = Some(t.media_id.clone());
                            }
                            if act.move_bottom {
                                move_bottom_id = Some(t.media_id.clone());
                            }
                            if let (Some(from), Some(to)) = (self.fav_dragging_idx, target_slot) {
                                if likes_draggable && to == i && to > from {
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
                        if is_likes_collection
                            && self.fav_dragging_idx.is_some()
                            && !ui.input(|i| i.pointer.primary_down())
                        {
                            self.fav_dragging_idx = None;
                            self.fav_drag_dy = 0.0;
                        }
                        if let Some((from, to)) = drop_move {
                            LIBRARY.move_favorite_item(&collection_all_ids, from, to);
                        } else if let Some(mid) = move_top_id {
                            if sort.key != SortKey::Service {
                                let def = TrackSort::default();
                                self.node_sort.insert(path.clone(), def);
                                def.save(&sort_key_name);
                            }
                            if LIBRARY.move_favorite_to_top(&collection_all_ids, &mid) {
                                toast_short("Перемещено в начало коллекции");
                            }
                        } else if let Some(mid) = move_bottom_id {
                            if sort.key != SortKey::Service {
                                let def = TrackSort::default();
                                self.node_sort.insert(path.clone(), def);
                                def.save(&sort_key_name);
                            }
                            if LIBRARY.move_favorite_to_bottom(&collection_all_ids, &mid) {
                                toast_short("Перемещено в конец коллекции");
                            }
                        }

                        // ── Серверное дополнение при локальном фильтре ──
                        if !sup_tracks.is_empty() {
                            ui.add_space(12.0);
                            let sname = svc.as_ref().map(|s| s.name()).unwrap_or("сервиса");
                            cap(ui, p, &format!("Похоже, из поиска {sname}"));
                            ui.add_space(6.0);
                            for (i, t) in sup_tracks.iter().enumerate() {
                                let act = track_row(
                                    ui,
                                    t,
                                    i,
                                    p,
                                    look,
                                    pulse,
                                    images,
                                    atlas,
                                    true,
                                    false,
                                    true,
                                    false,
                                    1.0,
                                    &q,
                                    None,
                                );
                                if act.play {
                                    PLAYER.play_list(
                                        sup_tracks.clone(),
                                        i,
                                        Some(format!("Поиск: {q}")),
                                    );
                                }
                            }
                        }

                        ui.add_space(10.0);
                        if (loading || pop_loading)
                            && filtered_tracks.is_empty()
                            && filtered_dirs.is_empty()
                        {
                            skeleton_rows(ui, p, 6);
                        } else if loading || pop_loading {
                            ui.add_space(20.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Загружаю…")
                                        .font(FontId::new(FS_BODY, font_medium()))
                                        .color(p.muted),
                                );
                            });
                        } else if let Some(ref err) = error {
                            let auth_err = err.contains("войдите")
                                || err.contains("Нужен вход")
                                || err.contains("сессия")
                                || err.contains("токен")
                                || err.contains("401");
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new(err)
                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                        .color(p.critical),
                                );
                                ui.add_space(8.0);
                                if let Some(ref s) = svc {
                                    if (!s.is_logged() || auth_err) && s.login_descriptor().is_some()
                                    {
                                        let lbl = if s.is_logged() {
                                            format!("Войти заново в {}", s.name())
                                        } else {
                                            format!("Войти в {}", s.name())
                                        };
                                        if secondary_btn(ui, p, atlas, &lbl, Some(Ic::User), false)
                                            .clicked()
                                        {
                                            if s.is_logged() {
                                                s.logout();
                                                SERVICES.bump();
                                            }
                                            nav.login_for = Some(s.id().to_string());
                                            nav.go(Screen::Settings);
                                        }
                                        ui.add_space(6.0);
                                    }
                                }
                                if secondary_btn(ui, p, atlas, "Повторить", Some(Ic::Refresh), false)
                                    .clicked()
                                {
                                    retry = true;
                                }
                            });
                        } else if filtered_tracks.is_empty()
                            && filtered_dirs.is_empty()
                            && sup_tracks.is_empty()
                            && active_tracks_end
                        {
                            ui.add_space(28.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new(if q.is_empty() {
                                        "Здесь пусто"
                                    } else {
                                        "Ничего не найдено"
                                    })
                                    .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                    .color(p.muted),
                                );
                            });
                        } else if !end {
                            if ui.cursor().top() <= ui.clip_rect().bottom() + 240.0 {
                                want_more = true;
                            }
                            if secondary_btn(
                                ui,
                                p,
                                atlas,
                                "Загрузить ещё",
                                Some(Ic::Refresh),
                                false,
                            )
                            .clicked()
                            {
                                want_more = true;
                            }
                        } else if artist_pop_node.is_some() && !pop_end {
                            if ui.cursor().top() <= ui.clip_rect().bottom() + 240.0 {
                                want_more_pop = true;
                            }
                            if secondary_btn(
                                ui,
                                p,
                                atlas,
                                "Загрузить ещё",
                                Some(Ic::Refresh),
                                false,
                            )
                            .clicked()
                            {
                                want_more_pop = true;
                            }
                        }
                    });
            });

        if rescan_local {
            crate::services::local::invalidate_local_index();
            self.loaders.retain(|k, _| !k.starts_with("local/"));
            self.node_track_cache.path.clear();
            toast_short("Пересканирую локальную библиотеку…");
        } else if retry {
            if let Some(l) = self.loaders.get_mut(&path) {
                l.error = None;
                l.end = false;
                l.load_more(Some(ui.ctx().clone()));
            }
        } else if want_more {
            if let Some(l) = self.loaders.get_mut(&path) {
                l.load_more(Some(ui.ctx().clone()));
            }
        } else if want_more_pop {
            if let Some(ref pop) = artist_pop_node {
                if let Some(l) = self.loaders.get_mut(&pop.path) {
                    l.load_more(Some(ui.ctx().clone()));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_open_path(
        &mut self,
        ui: &mut Ui,
        path: &str,
        title: &str,
        p: &Palette,
        look: &Look,
        nav: &mut NavState,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let cell = self.path_pending.entry(path.to_string()).or_insert_with(|| {
            let slot = Arc::new(Mutex::new(None));
            let s_clone = slot.clone();
            let path_s = path.to_string();
            let ctx_c = ui.ctx().clone();
            RUNTIME.spawn(async move {
                let res = if let Some(svc) = SERVICES.for_path(&path_s) {
                    svc.get_node(&path_s).await.map_err(|e| e.to_string())
                } else {
                    Err("Сервис недоступен".to_string())
                };
                *s_clone.lock() = Some(res);
                ctx_c.request_repaint();
            });
            slot
        });
        let ready = cell.lock().clone();
        let mut retry_path = false;
        match ready {
            Some(Ok(node)) => {
                if node.kind == NodeKind::Radio {
                    PLAYER.play_radio(&node);
                    post_ui(UiCmd::BrainWave(1.2));
                    nav.drop_current();
                } else {
                    self.draw_node_screen(ui, &node, p, look, nav, pulse, images, atlas);
                }
            }
            Some(Err(e)) => {
                let svc = SERVICES.for_path(path);
                let auth_err = e.contains("войдите")
                    || e.contains("Нужен вход")
                    || e.contains("сессия")
                    || e.contains("токен")
                    || e.contains("401");
                ui.vertical_centered(|ui| {
                    ui.add_space(64.0);
                    ui.label(
                        egui::RichText::new(&e)
                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                            .color(p.critical),
                    );
                    ui.add_space(10.0);
                    if let Some(ref s) = svc {
                        if (!s.is_logged() || auth_err) && s.login_descriptor().is_some() {
                            if secondary_btn(
                                ui,
                                p,
                                atlas,
                                &format!("Войти в {}", s.name()),
                                Some(Ic::User),
                                false,
                            )
                            .clicked()
                            {
                                if s.is_logged() {
                                    s.logout();
                                    SERVICES.bump();
                                }
                                nav.login_for = Some(s.id().to_string());
                                nav.go(Screen::Settings);
                            }
                            ui.add_space(6.0);
                        }
                    }
                    if secondary_btn(ui, p, atlas, "Повторить", Some(Ic::Refresh), false).clicked() {
                        retry_path = true;
                    }
                });
            }
            None => {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Открываю «{title}»…"))
                            .font(FontId::new(FS_BODY, font_medium()))
                            .color(p.muted),
                    );
                });
            }
        }
        if retry_path {
            self.path_pending.remove(path);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_track_screen(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let mid = track.media_id.clone();
        if !self.track_related.contains_key(&mid) {
            let svc = SERVICES.by_id(&track.service_id);
            let rels = svc
                .as_ref()
                .map(|s| s.related_paths(&NodeItem::from_track(track.clone())))
                .unwrap_or_default();
            let mut loaders = Vec::new();
            let mut ordered_rels: Vec<&NamedPath> = rels
                .iter()
                .filter(|r| r.kind == NodeKind::Track || r.kind == NodeKind::Album)
                .collect();
            ordered_rels.sort_by_key(|r| if r.kind == NodeKind::Track { 0 } else { 1 });
            for r in ordered_rels {
                let stub = NodeItem {
                    id: r.path.clone(),
                    service_id: r.service_id.clone(),
                    path: r.path.clone(),
                    name: r.name.clone(),
                    summary: None,
                    kind: r.kind,
                    content_kind: NodeKind::Track,
                    pageable: false,
                    searchable: false,
                    small_cover_url: None,
                    big_cover_url: None,
                    service_url: None,
                    cursor: None,
                    track: None,
                };
                loaders.push((r.clone(), NodeLoader::new(stub, Some(ui.ctx().clone()))));
            }
            self.track_related.insert(mid.clone(), (rels, loaders));
        }

        let (rels, loaders) = self.track_related.get_mut(&mid).unwrap();
        for (_, l) in loaders.iter_mut() {
            l.poll();
        }
        let similar: Vec<Track> = loaders
            .iter()
            .find(|(r, _)| r.kind == NodeKind::Track)
            .map(|(_, l)| l.tracks())
            .unwrap_or_default();

        let svc = SERVICES.by_id(&track.service_id);
        let liked = PLAYER.is_liked(&track.media_id);
        let disliked = LIBRARY.is_disliked(track);
        let playing_now = PLAYER.current().as_ref().map(|c| &c.media_id) == Some(&track.media_id)
            && PLAYER.status() == DeckStatus::Playing;

        ScrollArea::vertical()
            .id_salt(("track_scroll", &mid))
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        let stacked = ui.available_width() < 500.0;
                        let cov_sz = if stacked { 164.0 } else { 204.0 };
                        let draw_meta = |ui: &mut Ui, atlas: &mut IconAtlas| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 8.0;
                                ui.horizontal(|ui| {
                                    cap(ui, p, "Трек");
                                    if let Some(ref s) = svc {
                                        let url = track
                                            .service_url
                                            .as_deref()
                                            .filter(|u| u.starts_with("http"));
                                        let label = s.name();
                                        let b_font = FontId::new(FS_SM, font_medium());
                                        let bw = ui
                                            .painter()
                                            .layout_no_wrap(label.into(), b_font.clone(), p.muted)
                                            .size()
                                            .x
                                            + 28.0;
                                        let (br, bresp) = ui.allocate_exact_size(
                                            Vec2::new(bw, 22.0),
                                            if url.is_some() {
                                                Sense::click()
                                            } else {
                                                Sense::hover()
                                            },
                                        );
                                        let bresp = if url.is_some() {
                                            bresp
                                                .on_hover_cursor(CursorIcon::PointingHand)
                                                .on_hover_text(format!(
                                                    "Открыть в {}",
                                                    service_name_in(label)
                                                ))
                                        } else {
                                            bresp
                                        };
                                        if bresp.hovered() && url.is_some() {
                                            ui.painter().rect_filled(
                                                br,
                                                CornerRadius::same(R_SM as u8),
                                                with_alpha(p.txt, 0.07),
                                            );
                                        }
                                        atlas.paint_logo(
                                            ui.ctx(),
                                            ui.painter(),
                                            Pos2::new(br.left() + 10.0, br.center().y),
                                            14.0,
                                            s.id(),
                                            1.0,
                                        );
                                        ui.painter().text(
                                            Pos2::new(br.left() + 22.0, br.center().y),
                                            Align2::LEFT_CENTER,
                                            label,
                                            b_font,
                                            if bresp.hovered() && url.is_some() {
                                                p.txt
                                            } else {
                                                p.muted
                                            },
                                        );
                                        if bresp.clicked() {
                                            if let Some(u) = url {
                                                open_url(u);
                                            }
                                        }
                                    }
                                });
                                ui.label(
                                    egui::RichText::new(track.full_title())
                                        .font(FontId::new(
                                            if stacked { FS_TITLE } else { FS_DISPLAY },
                                            font_bold(),
                                        ))
                                        .color(p.txt),
                                );
                                if let Some(ref sub) = track.subtitle {
                                    if !sub.is_empty() {
                                        ui.label(
                                            egui::RichText::new(sub)
                                                .font(FontId::new(FS_SM, font_medium()))
                                                .color(p.warn),
                                        );
                                    }
                                }
                                ui.horizontal_wrapped(|ui| {
                                    let artists_list: Vec<String> = if !track.artist_names.is_empty() {
                                        track
                                            .artist_names
                                            .iter()
                                            .filter(|s| !s.trim().is_empty())
                                            .cloned()
                                            .collect()
                                    } else {
                                        split_artists(&track.artists_str())
                                    };
                                    for (i, name) in artists_list.iter().enumerate() {
                                        if i > 0 {
                                            ui.label(
                                                egui::RichText::new("·")
                                                    .font(FontId::new(
                                                        FS_BODY,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(p.muted),
                                            );
                                        }
                                        let resp = ui
                                            .add(
                                                egui::Label::new(
                                                    egui::RichText::new(name)
                                                        .font(FontId::new(FS_BODY, font_medium()))
                                                        .color(p.txt),
                                                )
                                                .sense(Sense::click()),
                                            )
                                            .on_hover_cursor(CursorIcon::PointingHand);
                                        if resp.clicked() {
                                            smart_open_artist(
                                                name,
                                                Some(track.clone()),
                                                look.preferred_service.clone(),
                                            );
                                        }
                                    }
                                    if let Some(ref alb) = track.album_name {
                                        if !alb.is_empty() {
                                            ui.label(
                                                egui::RichText::new("·")
                                                    .font(FontId::new(
                                                        FS_BODY,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(p.muted),
                                            );
                                            let resp = ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new(alb)
                                                            .font(FontId::new(
                                                                FS_BODY,
                                                                FontFamily::Proportional,
                                                            ))
                                                            .color(p.muted),
                                                    )
                                                    .sense(Sense::click()),
                                                )
                                                .on_hover_cursor(CursorIcon::PointingHand);
                                            if resp.clicked() {
                                                smart_open_track_in_album(
                                                    track.clone(),
                                                    look.preferred_service.clone(),
                                                );
                                            }
                                        }
                                    }
                                    if let Some(ref g) = track.genre {
                                        if !g.is_empty() {
                                            ui.label(
                                                egui::RichText::new(format!("· {g}"))
                                                    .font(FontId::new(
                                                        FS_BODY,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(p.muted),
                                            );
                                        }
                                    }
                                    if let Some(y) = track.year {
                                        ui.label(
                                            egui::RichText::new(format!("· {y}"))
                                                .font(FontId::new(
                                                    FS_BODY,
                                                    FontFamily::Proportional,
                                                ))
                                                .color(p.muted),
                                        );
                                    }
                                    if track.duration_ms > 0 {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "· {}",
                                                fmt_ms(track.duration_ms)
                                            ))
                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                            .color(p.muted),
                                        );
                                    }
                                });

                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    if playing_now {
                                        let (br, _) = ui.allocate_exact_size(
                                            Vec2::new(90.0, 40.0),
                                            Sense::hover(),
                                        );
                                        paint_bars(
                                            ui.painter(),
                                            Pos2::new(br.left() + 12.0, br.center().y),
                                            true,
                                            p.acc,
                                            pulse.time_sec,
                                        );
                                        ui.painter().text(
                                            Pos2::new(br.left() + 28.0, br.center().y),
                                            Align2::LEFT_CENTER,
                                            "Играет",
                                            FontId::new(FS_BODY, font_semibold()),
                                            p.acc,
                                        );
                                    } else if primary_btn(ui, p, atlas, "Слушать", Some(Ic::Play))
                                        .clicked()
                                    {
                                        let mut q = vec![track.clone()];
                                        q.extend(
                                            similar
                                                .iter()
                                                .filter(|s| s.media_id != track.media_id)
                                                .cloned(),
                                        );
                                        PLAYER.play_list(q, 0, Some(track.title.clone()));
                                        post_ui(UiCmd::BrainWave(1.0));
                                    }
                                    if icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        Ic::PlayNext,
                                        40.0,
                                        17.0,
                                        false,
                                        None,
                                        false,
                                        Some("Сыграть следующим"),
                                    )
                                    .clicked()
                                    {
                                        PLAYER.play_next(track.clone());
                                        toast_short("Сыграет следующим");
                                    }
                                    if icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        Ic::Plus,
                                        40.0,
                                        17.0,
                                        false,
                                        None,
                                        false,
                                        Some("Добавить в очередь"),
                                    )
                                    .clicked()
                                    {
                                        PLAYER.enqueue(vec![track.clone()]);
                                        toast_short("Добавлено в очередь");
                                    }
                                    if icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        if liked { Ic::HeartOn } else { Ic::Heart },
                                        40.0,
                                        17.0,
                                        liked,
                                        None,
                                        false,
                                        Some(if liked {
                                            "Убрать из избранного"
                                        } else {
                                            "В избранное"
                                        }),
                                    )
                                    .clicked()
                                    {
                                        PLAYER.toggle_like(track.clone());
                                        if !liked {
                                            post_ui(UiCmd::BrainHeart);
                                        }
                                    }
                                    if icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        if disliked {
                                            Ic::DislikeOn
                                        } else {
                                            Ic::Dislike
                                        },
                                        40.0,
                                        17.0,
                                        disliked,
                                        None,
                                        false,
                                        Some(if disliked {
                                            "Убрать из «Не нравится»"
                                        } else {
                                            "Не нравится"
                                        }),
                                    )
                                    .clicked()
                                    {
                                        PLAYER.toggle_dislike(track.clone());
                                    }
                                    let is_dl = DOWNLOAD_INDEX.has(&track.media_id);
                                    if secondary_btn(
                                        ui,
                                        p,
                                        atlas,
                                        if is_dl { "Скачано" } else { "Скачать" },
                                        Some(if is_dl { Ic::Check } else { Ic::Download }),
                                        false,
                                    )
                                    .on_hover_text("Сохранить на устройство")
                                    .clicked()
                                    {
                                        save_to_device(vec![track.clone()]);
                                    }
                                    if let Some(ref u) = track.service_url {
                                        if icon_btn(
                                            ui,
                                            p,
                                            atlas,
                                            Ic::Share,
                                            40.0,
                                            16.5,
                                            false,
                                            None,
                                            false,
                                            Some("Скопировать ссылку"),
                                        )
                                        .clicked()
                                        {
                                            if copy_to_clipboard(u) {
                                                toast_short("Ссылка скопирована");
                                            } else {
                                                crate::core::toast_error("Не удалось скопировать ссылку");
                                            }
                                        }
                                    }
                                });

                                let extra_links: Vec<&NamedPath> = rels
                                    .iter()
                                    .filter(|r| {
                                        r.kind != NodeKind::Track && r.kind != NodeKind::Album
                                    })
                                    .collect();
                                if !extra_links.is_empty() {
                                    ui.horizontal_wrapped(|ui| {
                                        for r in extra_links {
                                            let ic = match r.kind {
                                                NodeKind::Artist => Ic::User,
                                                NodeKind::Radio => Ic::Wave,
                                                _ => Ic::Link,
                                            };
                                            if pill(ui, p, atlas, &r.name, false, Some(ic))
                                                .clicked()
                                            {
                                                post_ui(UiCmd::Go(Screen::OpenPath {
                                                    path: r.path.clone(),
                                                    title: r.name.clone(),
                                                }));
                                            }
                                        }
                                    });
                                }
                            });
                        };

                        if track.best_cover().is_none() {
                            draw_meta(ui, atlas);
                        } else if stacked {
                            let (cov_r, _) =
                                ui.allocate_exact_size(Vec2::splat(cov_sz), Sense::hover());
                            paint_cover(
                                ui.ctx(),
                                ui.painter(),
                                cov_r,
                                R_LG,
                                false,
                                track.best_cover(),
                                Ic::Note,
                                images,
                                atlas,
                                p,
                            );
                            ui.add_space(10.0);
                            draw_meta(ui, atlas);
                        } else {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 22.0;
                                let (cov_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(cov_sz), Sense::hover());
                                paint_cover(
                                    ui.ctx(),
                                    ui.painter(),
                                    cov_r,
                                    R_LG,
                                    false,
                                    track.best_cover(),
                                    Ic::Note,
                                    images,
                                    atlas,
                                    p,
                                );
                                draw_meta(ui, atlas);
                            });
                        }

                        for (r, l) in loaders.iter() {
                            let is_album = r.kind == NodeKind::Album;
                            let title = if is_album {
                                format!("Из альбома «{}»", r.name)
                            } else {
                                r.name.clone()
                            };
                            ui.add_space(14.0);
                            let line_y = ui.cursor().top();
                            ui.painter().line_segment(
                                [
                                    Pos2::new(ui.min_rect().left(), line_y),
                                    Pos2::new(ui.max_rect().right(), line_y),
                                ],
                                egui::Stroke::new(
                                    1.0_f32,
                                    with_alpha(p.bd, if p.dark { 0.28 } else { 0.55 }),
                                ),
                            );
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                cap(ui, p, &title);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !l.items.is_empty()
                                            && pill(
                                                ui,
                                                p,
                                                atlas,
                                                if is_album {
                                                    "Открыть альбом"
                                                } else {
                                                    "Все"
                                                },
                                                false,
                                                Some(Ic::Right),
                                            )
                                            .clicked()
                                            {
                                                post_ui(UiCmd::Go(Screen::OpenPath {
                                                    path: r.path.clone(),
                                                    title: r.name.clone(),
                                                }));
                                            }
                                    },
                                );
                            });
                            ui.add_space(6.0);
                            let trs = l.tracks();
                            if l.loading && trs.is_empty() {
                                skeleton_rows(ui, p, 4);
                            } else if let Some(ref err) = l.error {
                                ui.label(
                                    egui::RichText::new(err)
                                        .font(FontId::new(FS_SM, FontFamily::Proportional))
                                        .color(p.critical),
                                );
                            } else {
                                let shown_len = if is_album { trs.len() } else { trs.len().min(10) };
                                for (i, t) in trs[..shown_len].iter().enumerate() {
                                    let act = track_row(
                                        ui,
                                        t,
                                        i,
                                        p,
                                        look,
                                        pulse,
                                        images,
                                        atlas,
                                        !is_album,
                                        false,
                                        true,
                                        false,
                                        1.0,
                                        "",
                                        None,
                                    );
                                    if act.play {
                                        PLAYER.play_list(trs.clone(), i, Some(title.clone()));
                                    }
                                }
                            }
                        }
                    });
            });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_library_screen(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        look: &Look,
        nav: &mut NavState,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let offline = NetStatus::is_offline();
        let cur_rev = LIBRARY.favorites.revision();
        if let Some((rev, list)) = self.fav_incoming.lock().take() {
            if rev == cur_rev {
                self.fav_resolved = list;
            }
        }
        if !offline && cur_rev != self.fav_rev {
            self.fav_rev = cur_rev;
            let snaps = LIBRARY.favorites.snapshot();
            let inc = self.fav_incoming.clone();
            let ctx_c = ui.ctx().clone();
            RUNTIME.spawn(async move {
                let res = Library::resolve_snaps(&snaps).await;
                *inc.lock() = Some((cur_rev, res));
                ctx_c.request_repaint();
            });
        }

        let dl_entries = DOWNLOAD_INDEX.all();
        let dl_count = dl_entries.len();
        let q = self.lib_filter.trim().to_string();

        // В офлайне строим медиатеку из скачанных файлов + приглушённый кэш нескачанных треков
        let mut sources: Vec<(String, Vec<Track>)> = Vec::new();
        let mut mix: Vec<Track> = Vec::new();
        let mut offline_dim_snaps: Vec<Snap> = Vec::new();
        let loading = !offline && SERVICE_LIKES.is_loading();

        if offline {
            let mut dl_sorted = dl_entries;
            dl_sorted.sort_by_key(|b| std::cmp::Reverse(b.at));
            for e in &dl_sorted {
                if let Some(tr) = LocalService::offline_track_from_snap(&e.snap) {
                    mix.push(tr);
                }
            }
            if !self.lib_only_dl {
                for snap in LIBRARY.offline_snaps() {
                    if !DOWNLOAD_INDEX.has(&snap.media_id) {
                        offline_dim_snaps.push(snap);
                    }
                }
            }
        } else {
            let buckets = SERVICE_LIKES.snapshot();
            sources = buckets
                .into_iter()
                .filter(|b| !b.tracks.is_empty())
                .map(|b| (b.service_name, b.tracks))
                .collect();
            if !self.fav_resolved.is_empty() {
                sources.push(("Избранное Melos".into(), self.fav_resolved.clone()));
            }
            let mut seen = HashSet::new();
            let max_len = sources.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
            for i in 0..max_len {
                for (_, v) in &sources {
                    if let Some(t) = v.get(i) {
                        if seen.insert(t.media_id.clone()) {
                            mix.push(t.clone());
                        }
                    }
                }
            }
            // Сохраняем офлайн-снимок только когда состав медиатеки действительно изменился (не каждый кадр!)
            if !mix.is_empty() {
                let mut h = DefaultHasher::new();
                mix.len().hash(&mut h);
                for t in &mix {
                    t.media_id.hash(&mut h);
                }
                let sig = h.finish();
                if sig != self.last_offline_cache_sig {
                    self.last_offline_cache_sig = sig;
                    let snaps: Vec<Snap> = mix.iter().map(|t| t.to_snap()).collect();
                    LIBRARY.cache_offline(&snaps);
                }
            }
        }

        let total_count = mix.len();
        let fav_ord_rev = if !offline {
            LIBRARY.favorites_order_rev()
        } else {
            0
        };
        let mix_sig = {
            let mut h = DefaultHasher::new();
            mix.len().hash(&mut h);
            for t in &mix {
                t.media_id.hash(&mut h);
            }
            h.finish()
        };
        let lib_cache_hit = self.lib_track_cache.sig == mix_sig
            && self.lib_track_cache.offline == offline
            && self.lib_track_cache.only_dl == self.lib_only_dl
            && self.lib_track_cache.sort_key == Some(self.lib_sort.key)
            && self.lib_track_cache.sort_asc == self.lib_sort.asc
            && self.lib_track_cache.fav_order_rev == fav_ord_rev
            && self.lib_track_cache.q == q;
        if !lib_cache_hit {
            if !offline {
                LIBRARY.apply_favorites_order(&mut mix);
            }
            let all_ids: Vec<String> = mix.iter().map(|t| t.media_id.clone()).collect();
            sort_tracks(&mut mix, self.lib_sort);
            let filt: Vec<Track> = mix
                .into_iter()
                .filter(|t| {
                    (!self.lib_only_dl || DOWNLOAD_INDEX.has(&t.media_id))
                        && (q.chars().count() < 2 || Library::track_matches(t, &q))
                })
                .collect();
            self.lib_track_cache = LibTrackCache {
                sig: mix_sig,
                offline,
                only_dl: self.lib_only_dl,
                sort_key: Some(self.lib_sort.key),
                sort_asc: self.lib_sort.asc,
                fav_order_rev: fav_ord_rev,
                q: q.clone(),
                lib_all_ids: all_ids,
                filtered: filt,
            };
        }
        let lib_all_ids = self.lib_track_cache.lib_all_ids.clone();
        let filtered = self.lib_track_cache.filtered.clone();
        let filtered_dim: Vec<Snap> = offline_dim_snaps
            .into_iter()
            .filter(|s| q.chars().count() < 2 || Library::snap_matches(s, &q))
            .collect();

        ScrollArea::vertical()
            .id_salt("library_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        if offline {
                            egui::Frame::NONE
                                .fill(with_alpha(p.warn, if p.dark { 0.16 } else { 0.14 }))
                                .corner_radius(CornerRadius::same(R_MD as u8))
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let (ir, _) =
                                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                        atlas.paint_icon(
                                            ui.ctx(),
                                            ui.painter(),
                                            ir.center(),
                                            15.0,
                                            Ic::Wave,
                                            p.warn,
                                        );
                                        ui.label(
                                            egui::RichText::new("Нет сети — показаны скачанные")
                                                .font(FontId::new(FS_BODY, font_medium()))
                                                .color(p.warn),
                                        );
                                    });
                                });
                            ui.add_space(10.0);
                        }

                        let can_dl_lib = !offline && !filtered.is_empty();
                        let sub = if offline {
                            format!("Нет сети · скачано: {}", tracks_count(dl_count))
                        } else if sources.is_empty() {
                            "Войдите в сервис, чтобы загрузить медиатеку".into()
                        } else {
                            let parts: Vec<String> = sources
                                .iter()
                                .map(|(n, l)| format!("{n} {}", l.len()))
                                .collect();
                            let dl_part = if dl_count > 0 {
                                format!(" · скачано {dl_count}")
                            } else {
                                String::new()
                            };
                            format!(
                                "{} · {}{dl_part}",
                                tracks_count(total_count),
                                parts.join(" · ")
                            )
                        };
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Медиатека")
                                    .font(FontId::new(FS_DISPLAY, font_bold()))
                                    .color(p.txt),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !offline
                                    && icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        Ic::Refresh,
                                        34.0,
                                        17.0,
                                        false,
                                        None,
                                        false,
                                        Some(if loading { "Обновляю…" } else { "Обновить" }),
                                    )
                                    .clicked()
                                    {
                                        SERVICE_LIKES.refresh();
                                    }
                                if can_dl_lib
                                    && pill(
                                        ui,
                                        p,
                                        atlas,
                                        "Скачать",
                                        false,
                                        Some(Ic::Download),
                                    )
                                    .on_hover_text("Сохранить на устройство")
                                    .clicked()
                                    {
                                        save_to_device(filtered.clone());
                                    }
                                if total_count > 0
                                    && sort_pill(
                                        ui,
                                        p,
                                        atlas,
                                        Id::new("lib_sort"),
                                        &mut self.lib_sort,
                                        &mut self.lib_sort_open,
                                    ) {
                                        self.lib_sort.save("library");
                                    }
                            });
                        });
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(sub)
                                .font(FontId::new(FS_SM, FontFamily::Proportional))
                                .color(p.muted),
                        );

                        let show_lib_filter =
                            total_count > 0 || dl_count > 0 || !self.lib_filter.is_empty() || self.lib_only_dl;
                        let show_search_box = total_count > 4 || !self.lib_filter.is_empty();
                        self.last_had_filter_input = show_search_box;
                        if show_lib_filter {
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                let dl_opts = [(false, "Все"), (true, "Скачано")];
                                let seg_w = seg_width(ui, p, &dl_opts, true);
                                if show_search_box {
                                    let fw = (ui.available_width() - seg_w - 8.0).max(120.0);
                                    let fid = Id::new("lib_filter");
                                    ui.allocate_ui(Vec2::new(fw, 34.0), |ui| {
                                        let (fresp, _) = search_input(
                                            ui,
                                            p,
                                            atlas,
                                            fid,
                                            &mut self.lib_filter,
                                            "Поиск в медиатеке",
                                            34.0,
                                        );
                                        if nav.focus_filter_req {
                                            fresp.request_focus();
                                            nav.focus_filter_req = false;
                                        }
                                        if nav.clear_filter_req {
                                            if !self.lib_filter.is_empty() {
                                                self.lib_filter.clear();
                                            } else {
                                                ui.memory_mut(|m| m.surrender_focus(fid));
                                            }
                                            nav.clear_filter_req = false;
                                        }
                                    });
                                } else {
                                    ui.add_space((ui.available_width() - seg_w).max(0.0));
                                }
                                seg(ui, p, &dl_opts, &mut self.lib_only_dl, true);
                            });
                        }
                        ui.add_space(10.0);

                        if loading && filtered.is_empty() {
                            skeleton_rows(ui, p, 8);
                        } else if filtered.is_empty() && filtered_dim.is_empty() {
                            ui.label(
                                egui::RichText::new("Пока пусто")
                                    .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                    .color(p.muted),
                            );
                            if !offline && sources.is_empty() {
                                ui.add_space(10.0);
                                if secondary_btn(
                                    ui,
                                    p,
                                    atlas,
                                    "Войти в сервис",
                                    Some(Ic::User),
                                    false,
                                )
                                .clicked()
                                {
                                    nav.login_for = None;
                                    nav.go(Screen::Settings);
                                }
                            }
                        } else {
                            let lib_scope = "library";
                            if self.fav_drag_scope != lib_scope {
                                self.fav_drag_scope = lib_scope.to_string();
                                self.fav_dragging_idx = None;
                                self.fav_drag_dy = 0.0;
                            }
                            let lib_draggable = !offline
                                && !self.lib_only_dl
                                && q.chars().count() < 2
                                && self.lib_sort.key == SortKey::Service
                                && filtered.len() > 1;
                            if !lib_draggable
                                || self
                                    .fav_dragging_idx
                                    .is_some_and(|idx| idx >= filtered.len())
                            {
                                self.fav_dragging_idx = None;
                                self.fav_drag_dy = 0.0;
                            }
                            let row_step = 54.0 + ui.spacing().item_spacing.y;
                            let target_slot: Option<usize> = if lib_draggable {
                                self.fav_dragging_idx.map(|from| {
                                    let delta = (self.fav_drag_dy / row_step).round() as isize;
                                    (from as isize + delta)
                                        .clamp(0, filtered.len() as isize - 1)
                                        as usize
                                })
                            } else {
                                None
                            };
                            let mut drop_move: Option<(usize, usize)> = None;
                            let mut move_top_id: Option<String> = None;
                            let mut move_bottom_id: Option<String> = None;

                            for (i, t) in filtered.iter().enumerate() {
                                let is_dragged =
                                    lib_draggable && self.fav_dragging_idx == Some(i);
                                if let (Some(from), Some(to)) = (self.fav_dragging_idx, target_slot)
                                {
                                    if lib_draggable && to == i && to < from {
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
                                let act = ui
                                    .horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        if lib_draggable {
                                            let (hr, hresp) = ui.allocate_exact_size(
                                                Vec2::new(18.0, 50.0),
                                                Sense::drag(),
                                            );
                                            let vis = ui.is_rect_visible(hr.expand(80.0));
                                            if vis || is_dragged {
                                                let hresp = hresp
                                                    .on_hover_cursor(CursorIcon::Grab)
                                                    .on_hover_text("Перетащить");
                                                if hresp.drag_started() {
                                                    self.fav_dragging_idx = Some(i);
                                                    self.fav_drag_dy = 0.0;
                                                }
                                                if hresp.dragged()
                                                    && self.fav_dragging_idx == Some(i)
                                                {
                                                    self.fav_drag_dy += hresp.drag_delta().y;
                                                }
                                                if hresp.drag_stopped()
                                                    && self.fav_dragging_idx == Some(i)
                                                {
                                                    if let Some(to) = target_slot {
                                                        if to != i {
                                                            drop_move = Some((i, to));
                                                        }
                                                    }
                                                    self.fav_dragging_idx = None;
                                                    self.fav_drag_dy = 0.0;
                                                }
                                                if vis {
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
                                                            with_alpha(p.muted, 0.55)
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                        track_row_collection(
                                            ui,
                                            t,
                                            i,
                                            p,
                                            look,
                                            pulse,
                                            images,
                                            atlas,
                                            true,
                                            false,
                                            true,
                                            false,
                                            if is_dragged { 0.35 } else { 1.0 },
                                            &q,
                                            None,
                                        )
                                    })
                                    .inner;
                                if act.play {
                                    PLAYER.play_list(filtered.clone(), i, Some("Медиатека".into()));
                                }
                                if act.move_top {
                                    move_top_id = Some(t.media_id.clone());
                                }
                                if act.move_bottom {
                                    move_bottom_id = Some(t.media_id.clone());
                                }
                                if let (Some(from), Some(to)) = (self.fav_dragging_idx, target_slot)
                                {
                                    if lib_draggable && to == i && to > from {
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
                            if self.fav_dragging_idx.is_some()
                                && !ui.input(|i| i.pointer.primary_down())
                            {
                                self.fav_dragging_idx = None;
                                self.fav_drag_dy = 0.0;
                            }
                            if let Some((from, to)) = drop_move {
                                LIBRARY.move_favorite_item(&lib_all_ids, from, to);
                            } else if let Some(mid) = move_top_id {
                                if self.lib_sort.key != SortKey::Service {
                                    self.lib_sort = TrackSort::default();
                                    self.lib_sort.save("library");
                                }
                                if LIBRARY.move_favorite_to_top(&lib_all_ids, &mid) {
                                    toast_short("Перемещено в начало коллекции");
                                }
                            } else if let Some(mid) = move_bottom_id {
                                if self.lib_sort.key != SortKey::Service {
                                    self.lib_sort = TrackSort::default();
                                    self.lib_sort.save("library");
                                }
                                if LIBRARY.move_favorite_to_bottom(&lib_all_ids, &mid) {
                                    toast_short("Перемещено в конец коллекции");
                                }
                            }

                            if offline && !filtered_dim.is_empty() {
                                ui.add_space(12.0);
                                cap(ui, p, "Не скачано (требуется сеть)");
                                ui.add_space(6.0);
                                for s in &filtered_dim {
                                    let (r, resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 52.0),
                                        Sense::click(),
                                    );
                                    if !ui.is_rect_visible(r.expand(80.0)) {
                                        continue;
                                    }
                                    let cy = r.center().y;
                                    let cov = Rect::from_min_size(
                                        Pos2::new(r.left() + 8.0, cy - 18.0),
                                        Vec2::splat(36.0),
                                    );
                                    paint_cover(
                                        ui.ctx(),
                                        ui.painter(),
                                        cov,
                                        R_SM,
                                        false,
                                        s.cover.as_deref(),
                                        Ic::Note,
                                        images,
                                        atlas,
                                        p,
                                    );
                                    ui.painter().rect_filled(
                                        cov,
                                        CornerRadius::same(R_SM as u8),
                                        with_alpha(p.card, 0.55),
                                    );
                                    let tw = (r.width() - 165.0).max(40.0);
                                    text_trunc_highlighted(
                                        ui.painter(),
                                        Pos2::new(cov.right() + 10.0, cy - 8.0),
                                        Align2::LEFT_CENTER,
                                        &s.title,
                                        &q,
                                        FS_BODY,
                                        font_medium(),
                                        with_alpha(p.txt, 0.45),
                                        with_alpha(p.acc, 0.60),
                                        tw,
                                    );
                                    text_trunc_highlighted(
                                        ui.painter(),
                                        Pos2::new(cov.right() + 10.0, cy + 9.0),
                                        Align2::LEFT_CENTER,
                                        &s.artists,
                                        &q,
                                        FS_SM,
                                        FontFamily::Proportional,
                                        with_alpha(p.muted, 0.45),
                                        with_alpha(p.acc, 0.60),
                                        tw,
                                    );
                                    ui.painter().text(
                                        Pos2::new(r.right() - 10.0, cy),
                                        Align2::RIGHT_CENTER,
                                        "не скачано",
                                        FontId::new(FS_SM, FontFamily::Proportional),
                                        with_alpha(p.muted, 0.45),
                                    );
                                    if resp.clicked() {
                                        toast_short("Нет сети — трек не скачан");
                                    }
                                }
                            }
                        }
                    });
            });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_history_screen(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        look: &Look,
        nav: &mut NavState,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let offline = NetStatus::is_offline();
        let cur_rev = LIBRARY.history.revision();
        if let Some((rev, map)) = self.hist_incoming.lock().take() {
            if rev == cur_rev {
                self.hist_resolved = map;
            }
        }
        let snaps = LIBRARY.history.snapshot();
        if !offline && cur_rev != self.hist_rev {
            self.hist_rev = cur_rev;
            let list = snaps.clone();
            let inc = self.hist_incoming.clone();
            let ctx_c = ui.ctx().clone();
            RUNTIME.spawn(async move {
                let resolved = Library::resolve_snaps(&list).await;
                let map: HashMap<String, Track> = resolved
                    .into_iter()
                    .map(|t| (t.media_id.clone(), t))
                    .collect();
                *inc.lock() = Some((cur_rev, map));
                ctx_c.request_repaint();
            });
        }

        let q = self.hist_filter.trim().to_string();
        let mut shown: Vec<Snap> = if q.is_empty() {
            snaps.clone()
        } else {
            snaps
                .iter()
                .filter(|s| Library::snap_matches(s, &q))
                .cloned()
                .collect()
        };
        if self.hist_sort.key != SortKey::Service {
            let asc = self.hist_sort.asc;
            let key = self.hist_sort.key;
            shown.sort_by(|a, b| {
                let ord = match key {
                    SortKey::Service => std::cmp::Ordering::Equal,
                    SortKey::Title => norm(&a.title).cmp(&norm(&b.title)),
                    SortKey::Artist => norm(&a.artists)
                        .cmp(&norm(&b.artists))
                        .then_with(|| norm(&a.title).cmp(&norm(&b.title))),
                    SortKey::Album => norm(a.album.as_deref().unwrap_or(""))
                        .cmp(&norm(b.album.as_deref().unwrap_or("")))
                        .then_with(|| norm(&a.title).cmp(&norm(&b.title))),
                    SortKey::Duration => a
                        .duration_ms
                        .cmp(&b.duration_ms)
                        .then_with(|| norm(&a.title).cmp(&norm(&b.title))),
                };
                if asc { ord } else { ord.reverse() }
            });
        }

        let shown_tracks: Vec<Track> = shown
            .iter()
            .map(|s| {
                self.hist_resolved
                    .get(&s.media_id)
                    .cloned()
                    .or_else(|| LocalService::offline_track_from_snap(s))
                    .unwrap_or_else(|| snap_to_track(s))
            })
            .collect();

        let mut remove_id: Option<String> = None;

        ScrollArea::vertical()
            .id_salt("history_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("История")
                                    .font(FontId::new(FS_DISPLAY, font_bold()))
                                    .color(p.txt),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !snaps.is_empty() {
                                    let now_t = now_ms();
                                    let confirm_clear = now_t < self.history_clear_confirm_until;
                                    if confirm_clear {
                                        if secondary_btn(
                                            ui,
                                            p,
                                            atlas,
                                            "Точно очистить?",
                                            Some(Ic::X),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            self.history_clear_confirm_until = 0;
                                            LIBRARY.history.clear();
                                            toast_short("История очищена");
                                        }
                                    } else if icon_btn(
                                        ui,
                                        p,
                                        atlas,
                                        Ic::X,
                                        34.0,
                                        16.0,
                                        false,
                                        Some(p.critical),
                                        false,
                                        Some("Очистить историю"),
                                    )
                                    .clicked()
                                    {
                                        self.history_clear_confirm_until = now_t + 3500;
                                    }
                                    if !shown.is_empty()
                                        && pill(
                                            ui,
                                            p,
                                            atlas,
                                            "Скачать",
                                            false,
                                            Some(Ic::Download),
                                        )
                                        .on_hover_text("Сохранить на устройство")
                                        .clicked()
                                    {
                                        if let Some(dir) = crate::download::Downloads::choose_folder_for_download() {
                                            let dir_name = dir
                                                .file_name()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("папку")
                                                .to_string();
                                            let list = shown.clone();
                                            RUNTIME.spawn(async move {
                                                let tracks = Library::resolve_snaps(&list).await;
                                                if tracks.is_empty() {
                                                    toast_error("Сервисы этих треков сейчас недоступны");
                                                    return;
                                                }
                                                let n = tracks.len();
                                                DOWNLOADS.download_many(tracks, Some(dir));
                                                toast_short(format!(
                                                    "Сохраняю {} в {dir_name}",
                                                    tracks_count(n)
                                                ));
                                            });
                                        }
                                    }
                                    if sort_pill(
                                        ui,
                                        p,
                                        atlas,
                                        Id::new("hist_sort"),
                                        &mut self.hist_sort,
                                        &mut self.hist_sort_open,
                                    ) {
                                        self.hist_sort.save("history");
                                    }
                                }
                            });
                        });
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(if snaps.is_empty() {
                                "Здесь появится история прослушиваний".into()
                            } else {
                                tracks_count(snaps.len())
                            })
                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                            .color(p.muted),
                        );

                        let show_hist_filter = snaps.len() > 4 || !self.hist_filter.is_empty();
                        self.last_had_filter_input = show_hist_filter;
                        if show_hist_filter {
                            ui.add_space(10.0);
                            let fid = Id::new("hist_filter");
                            let (fresp, _) = search_input(
                                ui,
                                p,
                                atlas,
                                fid,
                                &mut self.hist_filter,
                                "Поиск в истории",
                                34.0,
                            );
                            if nav.focus_filter_req {
                                fresp.request_focus();
                                nav.focus_filter_req = false;
                            }
                            if nav.clear_filter_req {
                                if !self.hist_filter.is_empty() {
                                    self.hist_filter.clear();
                                } else {
                                    ui.memory_mut(|m| m.surrender_focus(fid));
                                }
                                nav.clear_filter_req = false;
                            }
                        }
                        ui.add_space(10.0);

                        if shown_tracks.is_empty() && !snaps.is_empty() {
                            ui.add_space(24.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Ничего не найдено")
                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                        .color(p.muted),
                                );
                            });
                        }

                        for (i, t) in shown_tracks.iter().enumerate() {
                            let act = track_row(
                                ui,
                                t,
                                i,
                                p,
                                look,
                                pulse,
                                images,
                                atlas,
                                true,
                                false,
                                true,
                                true,
                                1.0,
                                &q,
                                None,
                            );
                            if act.remove {
                                remove_id = Some(t.media_id.clone());
                            }
                            if act.play {
                                let target_id = t.media_id.clone();
                                let mut played_local = false;
                                if self.hist_resolved.contains_key(&target_id)
                                    || DOWNLOAD_INDEX.has(&target_id)
                                {
                                    let ready: Vec<Track> = shown
                                        .iter()
                                        .filter_map(|s| {
                                            self.hist_resolved
                                                .get(&s.media_id)
                                                .cloned()
                                                .or_else(|| LocalService::offline_track_from_snap(s))
                                        })
                                        .collect();
                                    if let Some(start) =
                                        ready.iter().position(|tr| tr.media_id == target_id)
                                    {
                                        PLAYER.play_list(ready, start, Some("История".into()));
                                        post_ui(UiCmd::BrainWave(1.0));
                                        played_local = true;
                                    }
                                }
                                if !played_local {
                                    // Если фоновая догрузка ещё не успела или скачанный файл был удалён — резолвим окно вокруг кликнутого трека.
                                    let win_start = i.saturating_sub(40);
                                    let win_end = (i + 100).min(shown.len());
                                    let slice = shown[win_start..win_end].to_vec();
                                    RUNTIME.spawn(async move {
                                        let tracks = Library::resolve_snaps(&slice).await;
                                        let Some(start) =
                                            tracks.iter().position(|tr| tr.media_id == target_id)
                                        else {
                                            toast_error("Трек сейчас недоступен");
                                            return;
                                        };
                                        PLAYER.play_list(tracks, start, Some("История".into()));
                                        post_ui(UiCmd::BrainWave(1.0));
                                    });
                                }
                            }
                        }
                    });
            });

        if let Some(mid) = remove_id {
            LIBRARY.history.remove(&mid);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_downloads_screen(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let states = DOWNLOADS.snapshot();
        let mut indexed = DOWNLOAD_INDEX.all();
        indexed.sort_by_key(|b| std::cmp::Reverse(b.at));
        let folder = crate::download::Downloads::folder();

        let dl_tracks: Vec<Track> = indexed
            .iter()
            .filter_map(|e| LocalService::offline_track_from_snap(&e.snap))
            .collect();

        ScrollArea::vertical()
            .id_salt("downloads_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("Загрузки")
                                .font(FontId::new(FS_DISPLAY, font_bold()))
                                .color(p.txt),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "Загружено: {} · {}",
                                tracks_count(indexed.len()),
                                folder.display()
                            ))
                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                            .color(p.muted),
                        );
                        ui.add_space(8.0);
                        if secondary_btn(ui, p, atlas, "Открыть папку", Some(Ic::Folder), false)
                            .clicked()
                        {
                            let _ = std::fs::create_dir_all(&folder);
                            open_dir(&folder);
                        }
                        ui.add_space(14.0);

                        if !states.is_empty() {
                            cap(ui, p, "Текущая сессия");
                            ui.add_space(6.0);
                            for (id, st) in states.iter().rev() {
                                let (r, row_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 38.0),
                                    Sense::hover(),
                                );
                                atlas.paint_icon(
                                    ui.ctx(),
                                    ui.painter(),
                                    Pos2::new(r.left() + 12.0, r.center().y),
                                    15.0,
                                    Ic::Download,
                                    p.muted,
                                );
                                let (name, status_txt, status_col, full_tip) = match st {
                                    DownloadState::Running { progress, title } => (
                                        title.as_str(),
                                        format!("{}%", (progress * 100.0) as i32),
                                        p.acc,
                                        None,
                                    ),
                                    DownloadState::Done { name, .. } => {
                                        (name.as_str(), "готово".to_string(), p.ok, None)
                                    }
                                    DownloadState::Failed { reason, title } => (
                                        title.as_str(),
                                        reason.clone(),
                                        p.critical,
                                        Some(reason.as_str()),
                                    ),
                                };
                                if let Some(tip) = full_tip {
                                    let _ = row_resp.on_hover_text(tip);
                                }
                                let label = if name.is_empty() { id.as_str() } else { name };
                                let st_font = FontId::new(FS_SM, font_medium());
                                let st_max_w = (r.width() * 0.42).clamp(80.0, 260.0);
                                let st_raw_w = ui
                                    .painter()
                                    .layout_no_wrap(status_txt.clone(), st_font.clone(), status_col)
                                    .size()
                                    .x;
                                let st_used_w = st_raw_w.min(st_max_w);
                                let title_max_w = (r.width() - 38.0 - st_used_w - 14.0).max(40.0);
                                text_trunc(
                                    ui.painter(),
                                    Pos2::new(r.left() + 30.0, r.center().y),
                                    Align2::LEFT_CENTER,
                                    label,
                                    FontId::new(FS_BODY, font_medium()),
                                    p.txt,
                                    title_max_w,
                                );
                                text_trunc(
                                    ui.painter(),
                                    Pos2::new(r.right() - 8.0, r.center().y),
                                    Align2::RIGHT_CENTER,
                                    &status_txt,
                                    st_font,
                                    status_col,
                                    st_max_w,
                                );
                            }
                            ui.add_space(14.0);
                        }

                        if dl_tracks.is_empty() && states.is_empty() {
                            ui.vertical_centered(|ui| {
                                ui.add_space(48.0);
                                ui.label(
                                    egui::RichText::new("Скачанное появится здесь")
                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                        .color(p.muted),
                                );
                            });
                        } else if !dl_tracks.is_empty() {
                            cap(ui, p, &format!("На диске ({})", dl_tracks.len()));
                            ui.add_space(6.0);
                            for (i, t) in dl_tracks.iter().enumerate() {
                                let act = track_row(
                                    ui,
                                    t,
                                    i,
                                    p,
                                    look,
                                    pulse,
                                    images,
                                    atlas,
                                    true,
                                    false,
                                    true,
                                    false,
                                    1.0,
                                    "",
                                    None,
                                );
                                if act.play {
                                    PLAYER.play_list(dl_tracks.clone(), i, Some("Загрузки".into()));
                                }
                            }
                        }
                    });
            });
    }
}

fn snap_to_track(s: &Snap) -> Track {
    let (parsed_svc, raw_id) = crate::core::model::parse_media_id(&s.media_id);
    let service_id = if s.service.is_empty() {
        parsed_svc.to_string()
    } else {
        s.service.clone()
    };
    let id = raw_id.to_string();
    let artist_names = if s.artists.trim().is_empty() {
        Vec::new()
    } else {
        vec![s.artists.clone()]
    };
    Track {
        node_path: format!("{service_id}/track-{id}"),
        id,
        service_id,
        media_id: s.media_id.clone(),
        title: s.title.clone(),
        subtitle: None,
        artist_ids: Vec::new(),
        artist_names,
        duration_ms: s.duration_ms,
        sources: Vec::new(),
        album_id: None,
        album_name: s.album.clone(),
        small_cover_url: s.cover.clone(),
        big_cover_url: s.cover.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_to_track_preserves_service_and_id() {
        let snap = Snap {
            media_id: "ynd_123456".into(),
            service: "ynd".into(),
            title: "Test Track".into(),
            artists: "Artist A".into(),
            album: Some("Album X".into()),
            cover: Some("https://example.com/200x200".into()),
            duration_ms: 210_000,
            at: 1,
        };
        let t = snap_to_track(&snap);
        assert_eq!(t.service_id, "ynd");
        assert_eq!(t.id, "123456");
        assert_eq!(t.media_id, "ynd_123456");
        assert_eq!(t.node_path, "ynd/track-123456");
        assert_eq!(t.artists_str(), "Artist A");
        assert_eq!(t.album_name.as_deref(), Some("Album X"));
        assert_eq!(t.small_cover(), Some("https://example.com/200x200"));
    }
}
