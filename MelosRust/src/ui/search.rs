use crate::audio::player::PLAYER;
use crate::core::model::{NodeItem, NodeKind, Track};
use crate::core::{now_ms, toast_error, RUNTIME};
use crate::search::{
    authors_hint, group_tracks, likely_author, lyric_search, missing_original, reference_lookup,
    LyricHit, MatchGroup, RefTrack,
};
use crate::services::{MusicService, SERVICES};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::{
    cap, icon_btn, paint_cover, pill, search_input, secondary_btn, seg, skeleton_rows,
    text_trunc_highlighted,
};
use crate::ui::rows::{node_card, track_row};
use crate::ui::state::{
    open_node, post_ui, smart_open_artist, smart_open_lyric_hit_in_album, smart_play_lyric_hit,
    NavState, PulseState, Screen, UiCmd,
};
use crate::ui::theme::{
    fmt_ms, font_bold, font_medium, font_semibold, with_alpha, Look, Palette, FS_BODY, FS_DISPLAY,
    FS_SM, R_BTN, R_MD, R_SM,
};
use egui::{
    Align2, CornerRadius, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, ScrollArea, Sense, Ui,
    Vec2,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;

struct SearchSectionData {
    service_id: String,
    service_name: String,
    root_id: String,
    root_label: String,
    content_kind: NodeKind,
    spec_node: NodeItem,
    items: Vec<NodeItem>,
    page: usize,
    end: bool,
    loading: bool,
    error: Option<String>,
}

enum SearchUpdate {
    Section {
        gen: u64,
        idx: usize,
        page: usize,
        items: Vec<NodeItem>,
        error: Option<String>,
    },
    Refs {
        gen: u64,
        refs: Vec<RefTrack>,
    },
    ExtraTracks {
        gen: u64,
        tracks: Vec<Track>,
    },
    Lyrics {
        gen: u64,
        hits: Vec<LyricHit>,
    },
    UrlDone {
        gen: u64,
        error: Option<String>,
    },
}

pub struct SearchView {
    pub query: String,
    active_query: String,
    last_route_query: String,
    last_edit_ms: i64,
    searched_query: String,
    searched_scope: String,
    searched_started: bool,
    filter_service: Option<String>,
    scoped_service: Option<String>,
    scoped_tab: Option<String>,
    sections: Vec<SearchSectionData>,
    refs: Vec<RefTrack>,
    extra_tracks: Vec<Track>,
    lyric_hits: Vec<LyricHit>,
    lyric_loading: bool,
    url_loading: bool,
    url_error: Option<String>,
    missing_page1_fetched: bool,
    gen_counter: Arc<AtomicU64>,
    incoming: Arc<Mutex<Vec<SearchUpdate>>>,
    vk_measure_rev: Arc<AtomicU64>,
    cached_groups: Vec<MatchGroup>,
    cached_groups_dirty: bool,
    cached_groups_query: String,
    cached_groups_ynd_plus: bool,
    cached_groups_vk_rev: u64,
    last_vk_rebuild_ms: i64,
    copied_until: HashMap<String, i64>,
    focus_next: bool,
}

impl SearchView {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            active_query: String::new(),
            last_route_query: String::new(),
            last_edit_ms: 0,
            searched_query: String::new(),
            searched_scope: String::new(),
            searched_started: false,
            filter_service: None,
            scoped_service: None,
            scoped_tab: None,
            sections: Vec::new(),
            refs: Vec::new(),
            extra_tracks: Vec::new(),
            lyric_hits: Vec::new(),
            lyric_loading: false,
            url_loading: false,
            url_error: None,
            missing_page1_fetched: false,
            gen_counter: Arc::new(AtomicU64::new(1)),
            incoming: Arc::new(Mutex::new(Vec::new())),
            vk_measure_rev: Arc::new(AtomicU64::new(0)),
            cached_groups: Vec::new(),
            cached_groups_dirty: true,
            cached_groups_query: String::new(),
            cached_groups_ynd_plus: false,
            cached_groups_vk_rev: 0,
            last_vk_rebuild_ms: 0,
            copied_until: HashMap::new(),
            focus_next: true,
        }
    }

    pub fn sync_route(&mut self, initial: &str, service: &Option<String>) {
        if self.scoped_service != *service {
            self.scoped_service = service.clone();
            self.filter_service = service.clone();
            self.scoped_tab = None;
            self.reset_results();
            self.focus_next = true;
        }
        if initial.is_empty() {
            if !self.last_route_query.is_empty() {
                self.last_route_query.clear();
                self.query.clear();
                self.active_query.clear();
                self.reset_results();
                self.focus_next = true;
            }
        } else if initial != self.last_route_query {
            self.last_route_query = initial.to_string();
            self.query = initial.to_string();
            self.active_query = initial.trim().to_string();
            self.reset_results();
        }
        if self.copied_until.len() > 64 {
            let now = now_ms();
            self.copied_until.retain(|_, &mut t| t > now);
        }
    }

    pub fn on_leave(&mut self) {
        self.last_route_query.clear();
    }

    fn reset_results(&mut self) {
        self.searched_started = false;
        self.searched_query.clear();
        self.searched_scope.clear();
        self.sections.clear();
        self.refs.clear();
        self.extra_tracks.clear();
        self.lyric_hits.clear();
        self.lyric_loading = false;
        self.url_loading = false;
        self.url_error = None;
        self.missing_page1_fetched = false;
        self.gen_counter.fetch_add(1, Ordering::SeqCst);
    }

    fn tab_label(root: &NodeItem) -> String {
        match root.content_kind {
            NodeKind::Track => "Треки".into(),
            NodeKind::Album => "Альбомы".into(),
            NodeKind::Artist => "Исполнители".into(),
            NodeKind::Playlist => "Плейлисты".into(),
            _ => root.name.split(':').next().unwrap_or(&root.name).to_string(),
        }
    }

    fn search_roots(svc: &Arc<dyn MusicService>) -> Vec<NodeItem> {
        svc.root_nodes().into_iter().filter(|n| n.searchable).collect()
    }

    fn submit_now(&mut self, override_q: Option<String>) {
        if let Some(q) = override_q {
            self.query = q;
        }
        let trimmed = self.query.trim().to_string();
        self.active_query = if trimmed.chars().count() >= 2 {
            trimmed
        } else {
            String::new()
        };
    }

    fn poll_incoming(&mut self) {
        let cur_gen = self.gen_counter.load(Ordering::SeqCst);
        let batch: Vec<SearchUpdate> = std::mem::take(&mut *self.incoming.lock());
        for upd in batch {
            match upd {
                SearchUpdate::Section {
                    gen,
                    idx,
                    page,
                    items,
                    error,
                } => {
                    if gen != cur_gen {
                        continue;
                    }
                    if let Some(sec) = self.sections.get_mut(idx) {
                        sec.loading = false;
                        if let Some(err) = error {
                            sec.error = Some(err);
                        } else {
                            sec.error = None;
                            if page == 0 {
                                sec.items = items;
                                sec.page = 1;
                                if sec.items.is_empty() || !sec.spec_node.pageable {
                                    sec.end = true;
                                }
                            } else {
                                let existing: HashSet<String> =
                                    sec.items.iter().map(|n| n.path.clone()).collect();
                                let fresh: Vec<NodeItem> = items
                                    .into_iter()
                                    .filter(|n| !existing.contains(&n.path))
                                    .collect();
                                if fresh.is_empty() {
                                    sec.end = true;
                                } else {
                                    sec.items.extend(fresh);
                                    sec.page = page + 1;
                                }
                            }
                        }
                        self.cached_groups_dirty = true;
                    }
                }
                SearchUpdate::Refs { gen, refs } => {
                    if gen == cur_gen {
                        self.refs = refs;
                        self.cached_groups_dirty = true;
                    }
                }
                SearchUpdate::ExtraTracks { gen, tracks } => {
                    if gen == cur_gen {
                        self.extra_tracks.extend(tracks);
                        self.cached_groups_dirty = true;
                    }
                }
                SearchUpdate::Lyrics { gen, hits } => {
                    if gen == cur_gen {
                        self.lyric_hits = hits;
                        self.lyric_loading = false;
                    }
                }
                SearchUpdate::UrlDone { gen, error } => {
                    if gen == cur_gen {
                        self.url_loading = false;
                        self.url_error = error;
                    }
                }
            }
        }
    }

    fn spawn_section_fetch(
        &mut self,
        ctx: &egui::Context,
        gen: u64,
        idx: usize,
        page: usize,
    ) {
        let Some(sec) = self.sections.get_mut(idx) else {
            return;
        };
        let Some(svc) = SERVICES.by_id(&sec.service_id) else {
            sec.loading = false;
            sec.end = true;
            return;
        };
        sec.loading = true;
        sec.error = None;
        let path = sec.spec_node.path.clone();
        let is_vk_tracks = sec.service_id == "vk" && sec.content_kind == NodeKind::Track;
        let inc = self.incoming.clone();
        let vk_rev = self.vk_measure_rev.clone();
        let ctx_c = ctx.clone();

        RUNTIME.spawn(async move {
            match svc.get_node_content(&path, Some(page)).await {
                Ok(items) => {
                    // Фоновое измерение реальных битрейтов VK (ограниченная конкурентность 6, топ-15 треков)
                    if is_vk_tracks {
                        let vk = SERVICES.vk().clone();
                        let vk_tracks: Vec<Track> = items
                            .iter()
                            .filter_map(|n| n.track.clone())
                            .take(15)
                            .collect();
                        let ctx_m = ctx_c.clone();
                        let vk_rev_m = vk_rev.clone();
                        RUNTIME.spawn(async move {
                            let sem = Arc::new(Semaphore::new(6));
                            for t in vk_tracks {
                                let permit = match sem.clone().acquire_owned().await {
                                    Ok(p) => p,
                                    Err(_) => break,
                                };
                                let vk_c = vk.clone();
                                let ctx_t = ctx_m.clone();
                                let vk_rev_t = vk_rev_m.clone();
                                tokio::spawn(async move {
                                    let _p = permit;
                                    if vk_c.measure(&t).await.is_some() {
                                        vk_rev_t.fetch_add(1, Ordering::Relaxed);
                                        ctx_t.request_repaint();
                                    }
                                });
                            }
                        });
                    }
                    inc.lock().push(SearchUpdate::Section {
                        gen,
                        idx,
                        page,
                        items,
                        error: None,
                    });
                }
                Err(e) => {
                    inc.lock().push(SearchUpdate::Section {
                        gen,
                        idx,
                        page,
                        items: Vec::new(),
                        error: Some(e.to_string()),
                    });
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn start_search(&mut self, ctx: &egui::Context, q: String, scope: String) {
        let gen = self.gen_counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.searched_query = q.clone();
        self.searched_scope = scope;
        self.searched_started = true;
        self.refs.clear();
        self.extra_tracks.clear();
        self.lyric_hits.clear();
        self.url_loading = false;
        self.url_error = None;
        self.missing_page1_fetched = false;
        self.cached_groups.clear();
        self.cached_groups_dirty = true;

        // Вставленная ссылка (Яндекс, VK, YTM, SoundCloud) → открываем напрямую
        if q.starts_with("http") {
            let services = SERVICES.all();
            if let Some(s) = services.into_iter().find(|s| s.can_handle_url(&q)) {
                self.sections.clear();
                self.lyric_loading = false;
                self.url_loading = true;
                let q_c = q.clone();
                let inc = self.incoming.clone();
                let ctx_c = ctx.clone();
                RUNTIME.spawn(async move {
                    match s.get_node_from_url(&q_c).await {
                        Ok(node) => {
                            if let Some(t) = node.track {
                                PLAYER.play_list(vec![t], 0, None);
                                post_ui(UiCmd::BrainWave(1.0));
                            } else {
                                open_node(node);
                            }
                            inc.lock().push(SearchUpdate::UrlDone { gen, error: None });
                        }
                        Err(e) => {
                            let msg = format!("Ссылка: {e}");
                            toast_error(&msg);
                            inc.lock().push(SearchUpdate::UrlDone {
                                gen,
                                error: Some(msg),
                            });
                        }
                    }
                    ctx_c.request_repaint();
                });
                return;
            }
        }

        let scoped = self
            .scoped_service
            .as_deref()
            .and_then(|id| SERVICES.by_id(id));
        let filter = self.filter_service.clone();
        let all: Vec<Arc<dyn MusicService>> = if let Some(ref s) = scoped {
            vec![s.clone()]
        } else {
            SERVICES.all()
        };
        let searchable: Vec<Arc<dyn MusicService>> = all
            .into_iter()
            .filter(|s| !Self::search_roots(s).is_empty())
            .collect();

        let tabs = scoped.as_ref().map(Self::search_roots).unwrap_or_default();
        let cur_tab = self
            .scoped_tab
            .as_deref()
            .and_then(|id| tabs.iter().find(|r| r.id == id))
            .or_else(|| tabs.first())
            .cloned();

        let mut planned: Vec<(Arc<dyn MusicService>, NodeItem, NodeItem)> = Vec::new();
        for s in searchable {
            if let Some(ref f) = filter {
                if s.id() != f {
                    continue;
                }
            }
            let roots = Self::search_roots(&s);
            let use_roots: Vec<NodeItem> = if scoped.is_some() {
                cur_tab.clone().into_iter().collect()
            } else if filter.is_none() {
                let mut v: Vec<NodeItem> = roots
                    .iter()
                    .filter(|r| r.content_kind == NodeKind::Track)
                    .take(1)
                    .cloned()
                    .collect();
                if v.is_empty() {
                    v.extend(roots.iter().take(1).cloned());
                }
                v.extend(
                    roots
                        .iter()
                        .filter(|r| {
                            r.content_kind == NodeKind::Artist || r.content_kind == NodeKind::Album
                        })
                        .take(1)
                        .cloned(),
                );
                v
            } else {
                roots
            };
            for r in use_roots {
                let spec = s.specify_search(&r, &q);
                planned.push((s.clone(), r, spec));
            }
        }
        planned.sort_by_key(|(s, _, _)| if s.id() == "local" { 0 } else { 1 });

        self.sections = planned
            .iter()
            .map(|(s, r, spec)| SearchSectionData {
                service_id: s.id().to_string(),
                service_name: s.name().to_string(),
                root_id: r.id.clone(),
                root_label: Self::tab_label(r),
                content_kind: r.content_kind,
                spec_node: spec.clone(),
                items: Vec::new(),
                page: 0,
                end: false,
                loading: true,
                error: None,
            })
            .collect();

        let everywhere = scoped.is_none() && filter.is_none();
        let word_count = q.split_whitespace().count();
        self.lyric_loading = everywhere && word_count > 4;

        let inc = self.incoming.clone();
        let ctx_c = ctx.clone();

        // 1) Прогрессивно запускаем каждую секцию независимо (локальные и быстрые сервисы показываются мгновенно)
        for idx in 0..self.sections.len() {
            self.spawn_section_fetch(ctx, gen, idx, 0);
        }

        // 2) Автопоиск по тексту песни (если > 4 слов)
        if self.lyric_loading {
            let q_l = q.clone();
            let inc_l = inc.clone();
            let ctx_l = ctx_c.clone();
            RUNTIME.spawn(async move {
                let hits = lyric_search(&q_l, 8).await;
                inc_l.lock().push(SearchUpdate::Lyrics { gen, hits });
                ctx_l.request_repaint();
            });
        }

        // 3) Эталоны Deezer/iTunes + дополнительный поиск «автор + название»
        if everywhere {
            let q_ref = q.clone();
            let inc_r = inc.clone();
            let ctx_r = ctx_c.clone();
            let track_plan: Vec<(Arc<dyn MusicService>, NodeItem)> = planned
                .into_iter()
                .filter(|(_, r, _)| r.content_kind == NodeKind::Track)
                .map(|(s, r, _)| (s, r))
                .collect();
            RUNTIME.spawn(async move {
                let refs = reference_lookup(&q_ref).await;
                let likely = likely_author(&q_ref, &refs);
                inc_r.lock().push(SearchUpdate::Refs { gen, refs });
                ctx_r.request_repaint();

                if let Some(author) = likely {
                    let q2 = format!("{author} {q_ref}");
                    for (s, r) in track_plan {
                        let spec = s.specify_search(&r, &q2);
                        let inc_e = inc_r.clone();
                        let ctx_e = ctx_r.clone();
                        tokio::spawn(async move {
                            if let Ok(items) = s.get_node_content(&spec.path, Some(0)).await {
                                let tracks: Vec<Track> =
                                    items.into_iter().filter_map(|n| n.track).collect();
                                if !tracks.is_empty() {
                                    inc_e
                                        .lock()
                                        .push(SearchUpdate::ExtraTracks { gen, tracks });
                                    ctx_e.request_repaint();
                                }
                            }
                        });
                    }
                }
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        look: &Look,
        nav: &mut NavState,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        self.poll_incoming();

        let scoped = self
            .scoped_service
            .as_deref()
            .and_then(|id| SERVICES.by_id(id));
        let all_svcs: Vec<Arc<dyn MusicService>> = if let Some(ref s) = scoped {
            vec![s.clone()]
        } else {
            SERVICES.all()
        };
        let searchable: Vec<Arc<dyn MusicService>> = all_svcs
            .into_iter()
            .filter(|s| !Self::search_roots(s).is_empty())
            .collect();
        let tabs = scoped.as_ref().map(Self::search_roots).unwrap_or_default();
        if self.scoped_tab.is_none() {
            self.scoped_tab = tabs.first().map(|t| t.id.clone());
        }

        // Таймер паузы 850 мс (250 мс для http-ссылок): ждём окончания печати, затем ищем
        let trimmed = self.query.trim().to_string();
        if trimmed.chars().count() < 2 {
            if !self.active_query.is_empty() || !self.sections.is_empty() {
                self.active_query.clear();
                self.reset_results();
            }
        } else if trimmed != self.active_query {
            let pause_ms = if trimmed.starts_with("http") { 250 } else { 850 };
            let elapsed = now_ms() - self.last_edit_ms;
            if elapsed >= pause_ms {
                self.active_query = trimmed.clone();
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(
                    (pause_ms - elapsed).max(30) as u64,
                ));
            }
        }

        let typing = trimmed != self.active_query;
        let scope_key = format!(
            "{}:{}:{}",
            self.filter_service.as_deref().unwrap_or("*"),
            searchable.len(),
            self.scoped_tab.as_deref().unwrap_or("")
        );

        if !typing && self.active_query.chars().count() >= 2
            && !(self.searched_started
                && self.searched_query == self.active_query
                && self.searched_scope == scope_key)
            {
                let aq = self.active_query.clone();
                self.start_search(ui.ctx(), aq, scope_key.clone());
            }

        let ready = !typing
            && self.active_query.chars().count() >= 2
            && self.searched_query == self.active_query;
        let everywhere = scoped.is_none() && self.filter_service.is_none();

        let prev_q = self.query.clone();
        let mut retry_indices: Vec<usize> = Vec::new();
        let mut more_indices: Vec<usize> = Vec::new();
        let mut auto_page1_for_missing = false;

        ScrollArea::vertical()
            .id_salt("search_scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        if let Some(ref s) = scoped {
                            ui.label(
                                egui::RichText::new(format!("Поиск · {}", s.name()))
                                    .font(FontId::new(FS_DISPLAY, font_bold()))
                                    .color(p.txt),
                            );
                            ui.add_space(8.0);
                        }

                        let ph = if let Some(ref s) = scoped {
                            format!("Искать в {}", s.name())
                        } else {
                            "Трек, строчка из текста, исполнитель или ссылка".to_string()
                        };
                        let input_id = Id::new("search_main_input");
                        let (resp, enter) =
                            search_input(ui, p, atlas, input_id, &mut self.query, &ph, 42.0);
                        if self.focus_next || nav.focus_filter_req {
                            resp.request_focus();
                            self.focus_next = false;
                            nav.focus_filter_req = false;
                        }
                        if nav.clear_filter_req {
                            if !self.query.is_empty() {
                                self.query.clear();
                            } else {
                                ui.memory_mut(|m| m.surrender_focus(input_id));
                            }
                            nav.clear_filter_req = false;
                        }
                        if self.query != prev_q {
                            self.last_edit_ms = now_ms();
                            post_ui(UiCmd::BrainTyped);
                        }
                        if enter {
                            self.submit_now(None);
                        }

                        ui.add_space(10.0);

                        // Переключатель сервисов / вкладок поиска
                        if scoped.is_some() {
                            if tabs.len() > 1 {
                                let labels: Vec<String> = tabs.iter().map(Self::tab_label).collect();
                                let cur_idx = self
                                    .scoped_tab
                                    .as_deref()
                                    .and_then(|id| tabs.iter().position(|t| t.id == id))
                                    .unwrap_or(0);
                                let mut sel = cur_idx;
                                let opts: Vec<(usize, &str)> = labels
                                    .iter()
                                    .enumerate()
                                    .map(|(i, l)| (i, l.as_str()))
                                    .collect();
                                if seg(ui, p, &opts, &mut sel, true) {
                                    self.scoped_tab = tabs.get(sel).map(|t| t.id.clone());
                                    self.submit_now(None);
                                }
                            }
                        } else if !searchable.is_empty() {
                            let mut opts: Vec<(Option<&str>, &str)> = vec![(None, "Все")];
                            for s in &searchable {
                                opts.push((Some(s.id()), s.name()));
                            }
                            let mut cur_opt: Option<&str> = self.filter_service.as_deref();
                            if seg(ui, p, &opts, &mut cur_opt, true) {
                                self.filter_service = cur_opt.map(|s| s.to_string());
                                self.submit_now(None);
                            }
                        }

                        if ready && !self.refs.is_empty() {
                            let authors = authors_hint(&self.active_query, &self.refs);
                            if authors.len() > 1 {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Чья песня «{}»?",
                                        self.active_query
                                    ))
                                    .font(FontId::new(FS_SM, FontFamily::Proportional))
                                    .color(p.muted),
                                );
                                ui.add_space(4.0);
                                let mut pick: Option<String> = None;
                                ui.horizontal_wrapped(|ui| {
                                    for (name, pic) in &authors {
                                        if draw_author_chip(
                                            ui,
                                            p,
                                            images,
                                            atlas,
                                            name,
                                            pic.as_deref(),
                                        ) {
                                            pick = Some(format!("{name} {}", self.active_query));
                                        }
                                    }
                                });
                                if let Some(next_q) = pick {
                                    self.submit_now(Some(next_q));
                                }
                            }
                        }

                        ui.add_space(12.0);

                        if self.url_loading {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new("Открываю ссылку…")
                                    .font(FontId::new(FS_BODY, font_medium()))
                                    .color(p.muted),
                            );
                            return;
                        }
                        if let Some(ref err) = self.url_error {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new(err)
                                    .font(FontId::new(FS_BODY, font_medium()))
                                    .color(p.critical),
                            );
                            return;
                        }

                        if !ready {
                            if trimmed.chars().count() < 2 && searchable.is_empty() {
                                ui.add_space(32.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new("Нет доступных сервисов с поиском")
                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                            .color(p.muted),
                                    );
                                });
                            }
                            return;
                        }

                        // 1) Выдача «По тексту песни» (> 4 слов)
                        if everywhere && (!self.lyric_hits.is_empty() || self.lyric_loading) {
                            ui.horizontal(|ui| {
                                let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                atlas.paint_icon(
                                    ui.ctx(),
                                    ui.painter(),
                                    ir.center(),
                                    14.0,
                                    Ic::Lyrics,
                                    p.acc,
                                );
                                cap(ui, p, "По тексту песни");
                            });
                            ui.add_space(6.0);
                            if self.lyric_loading && self.lyric_hits.is_empty() {
                                skeleton_rows(ui, p, 3);
                            }
                            for (hi, hit) in self.lyric_hits.iter().take(6).enumerate() {
                                draw_lyric_hit_row(ui, hi, hit, &self.active_query, p, look, atlas);
                            }
                            ui.add_space(12.0);
                        }

                        // 2) Объединённые треки в «Все» (TrackMatch: лучшее качество + бейджи площадок + оригинал)
                        if everywhere {
                            let mut failed_track_secs: Vec<(usize, String, String)> = Vec::new();
                            for (si, sec) in self.sections.iter().enumerate() {
                                if sec.content_kind == NodeKind::Track {
                                    if let Some(ref e) = sec.error {
                                        failed_track_secs.push((
                                            si,
                                            sec.service_name.clone(),
                                            e.clone(),
                                        ));
                                    }
                                }
                            }
                            let ynd_plus = SERVICES.yandex().has_plus();
                            let vk_rev_now = self.vk_measure_rev.load(Ordering::Relaxed);
                            let now_vk = now_ms();
                            let vk_due = self.cached_groups_vk_rev != vk_rev_now
                                && (now_vk - self.last_vk_rebuild_ms >= 250);
                            if self.cached_groups_vk_rev != vk_rev_now && !vk_due {
                                let rem = (250 - (now_vk - self.last_vk_rebuild_ms)).max(30) as u64;
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(rem));
                            }
                            if self.cached_groups_dirty
                                || self.cached_groups_query != self.active_query
                                || self.cached_groups_ynd_plus != ynd_plus
                                || vk_due
                            {
                                let mut seen = HashSet::new();
                                let mut raw_tracks: Vec<Track> = Vec::new();
                                for sec in &self.sections {
                                    if sec.content_kind == NodeKind::Track {
                                        for item in &sec.items {
                                            if let Some(ref t) = item.track {
                                                if seen.insert(t.media_id.clone()) {
                                                    raw_tracks.push(t.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                                for t in &self.extra_tracks {
                                    if seen.insert(t.media_id.clone()) {
                                        raw_tracks.push(t.clone());
                                    }
                                }
                                let vk_svc = SERVICES.vk().clone();
                                self.cached_groups = group_tracks(
                                    &self.active_query,
                                    &raw_tracks,
                                    &self.refs,
                                    ynd_plus,
                                    &|id| vk_svc.measured_kbps(id),
                                );
                                self.cached_groups_dirty = false;
                                self.cached_groups_query = self.active_query.clone();
                                self.cached_groups_ynd_plus = ynd_plus;
                                self.cached_groups_vk_rev = vk_rev_now;
                                self.last_vk_rebuild_ms = now_vk;
                            }
                            let groups = &self.cached_groups;
                            let loading_any = self
                                .sections
                                .iter()
                                .any(|s| s.content_kind == NodeKind::Track && s.loading);

                            cap(ui, p, "Треки");
                            ui.add_space(6.0);
                            if !loading_any && !self.refs.is_empty() {
                                if let Some(miss) =
                                    missing_original(&self.active_query, &self.refs, groups)
                                {
                                    // Автодогрузка 2-й страницы треков в поисках оригинала (предупреждение показываем только после неё)
                                    if !self.missing_page1_fetched {
                                        auto_page1_for_missing = true;
                                    } else {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Оригинал «{} — {}» ({}) на ваших площадках не нашёлся — ниже похожие версии",
                                                miss.artists.join(", "),
                                                miss.title,
                                                fmt_ms(miss.duration_ms)
                                            ))
                                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                                            .color(p.warn),
                                        );
                                        ui.add_space(4.0);
                                    }
                                }
                            }

                            if !failed_track_secs.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    for (si, sname, err) in &failed_track_secs {
                                        ui.label(
                                            egui::RichText::new(format!("{sname}: {err}"))
                                                .font(FontId::new(FS_SM, FontFamily::Proportional))
                                                .color(p.critical),
                                        );
                                        if pill(ui, p, atlas, "Повторить", false, Some(Ic::Refresh))
                                            .clicked()
                                        {
                                            retry_indices.push(*si);
                                        }
                                    }
                                });
                                ui.add_space(6.0);
                            }

                            if groups.is_empty() {
                                if loading_any {
                                    skeleton_rows(ui, p, 5);
                                } else {
                                    ui.label(
                                        egui::RichText::new("Ничего не нашлось")
                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                            .color(p.muted),
                                    );
                                }
                            } else {
                                let queue: Vec<Track> =
                                    groups.iter().map(|g| g.best.track.clone()).collect();
                                for (i, g) in groups.iter().enumerate() {
                                    let act = track_row(
                                        ui,
                                        &g.best.track,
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
                                        &self.active_query,
                                        Some((
                                            &g.best.label,
                                            &g.services,
                                            &g.best.service_id,
                                            g.original,
                                            g.best.kbps,
                                        )),
                                    );
                                    if act.play {
                                        PLAYER.play_list(
                                            queue.clone(),
                                            i,
                                            Some(format!("Поиск: {}", self.active_query)),
                                        );
                                    }
                                }
                                // Пагинация в режиме «Все» для объединённого списка треков
                                let track_more_secs: Vec<usize> = self
                                    .sections
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, s)| {
                                        s.content_kind == NodeKind::Track
                                            && !s.loading
                                            && !s.end
                                            && s.spec_node.pageable
                                    })
                                    .map(|(idx, _)| idx)
                                    .collect();
                                if loading_any {
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("Загружаю ещё…")
                                            .font(FontId::new(FS_SM, font_medium()))
                                            .color(p.muted),
                                    );
                                } else if !track_more_secs.is_empty() {
                                    ui.add_space(6.0);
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
                                        more_indices.extend(track_more_secs);
                                    }
                                }
                            }
                            ui.add_space(14.0);
                        }

                        // 3) Секции по сервисам (исполнители/альбомы в «Все», или все результаты при выборе сервиса)
                        for (sec_idx, sec) in self.sections.iter().enumerate() {
                            if everywhere && sec.content_kind == NodeKind::Track {
                                continue;
                            }
                            if scoped.is_none() {
                                ui.horizontal(|ui| {
                                    let (lr, _) =
                                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                                    atlas.paint_logo(
                                        ui.ctx(),
                                        ui.painter(),
                                        lr.center(),
                                        15.0,
                                        &sec.service_id,
                                        1.0,
                                    );
                                    cap(ui, p, &sec.service_name);
                                    ui.label(
                                        egui::RichText::new(&sec.root_label)
                                            .font(FontId::new(FS_SM, FontFamily::Proportional))
                                            .color(p.muted),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if !sec.items.is_empty()
                                                && pill(
                                                    ui,
                                                    p,
                                                    atlas,
                                                    "Все результаты",
                                                    false,
                                                    Some(Ic::Right),
                                                )
                                                .clicked()
                                                {
                                                    post_ui(UiCmd::Go(Screen::Open(
                                                        sec.spec_node.clone(),
                                                    )));
                                                }
                                        },
                                    );
                                });
                                ui.add_space(6.0);
                            }

                            let trs: Vec<Track> =
                                sec.items.iter().filter_map(|n| n.track.clone()).collect();
                            let dirs: Vec<&NodeItem> =
                                sec.items.iter().filter(|n| n.track.is_none()).collect();
                            let shown_t = if self.filter_service.is_none() {
                                trs.len().min(5)
                            } else {
                                trs.len()
                            };
                            for (i, t) in trs[..shown_t].iter().enumerate() {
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
                                    &self.active_query,
                                    None,
                                );
                                if act.play {
                                    PLAYER.play_list(
                                        trs.clone(),
                                        i,
                                        Some(format!("Поиск: {}", self.active_query)),
                                    );
                                }
                            }
                            if !dirs.is_empty() {
                                if everywhere {
                                    // В «Все» показываем компактную горизонтальную ленту карточек
                                    ScrollArea::horizontal()
                                        .id_salt(("s_dirs_h", &sec.service_id, &sec.root_id))
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                for d in &dirs {
                                                    if node_card(
                                                        ui,
                                                        d,
                                                        p,
                                                        images,
                                                        atlas,
                                                        &mut self.copied_until,
                                                    ) {
                                                        open_node((*d).clone());
                                                    }
                                                }
                                            });
                                        });
                                } else {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                                        for d in &dirs {
                                            if node_card(
                                                ui,
                                                d,
                                                p,
                                                images,
                                                atlas,
                                                &mut self.copied_until,
                                            ) {
                                                open_node((*d).clone());
                                            }
                                        }
                                    });
                                }
                            }

                            if sec.loading && sec.items.is_empty() {
                                skeleton_rows(ui, p, 4);
                            } else if let Some(ref e) = sec.error {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(e)
                                            .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                            .color(p.critical),
                                    );
                                    if pill(ui, p, atlas, "Повторить", false, Some(Ic::Refresh))
                                        .clicked()
                                    {
                                        retry_indices.push(sec_idx);
                                    }
                                });
                            } else if !sec.loading && sec.items.is_empty() {
                                ui.label(
                                    egui::RichText::new("Ничего не нашлось")
                                        .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                        .color(p.muted),
                                );
                            } else if !everywhere && !sec.end && sec.spec_node.pageable {
                                ui.add_space(6.0);
                                if sec.loading {
                                    ui.label(
                                        egui::RichText::new("Загружаю ещё…")
                                            .font(FontId::new(FS_SM, font_medium()))
                                            .color(p.muted),
                                    );
                                } else if secondary_btn(
                                    ui,
                                    p,
                                    atlas,
                                    "Загрузить ещё",
                                    Some(Ic::Refresh),
                                    false,
                                )
                                .clicked()
                                {
                                    more_indices.push(sec_idx);
                                }
                            }
                            ui.add_space(12.0);
                        }
                    });
            });

        let cur_gen = self.gen_counter.load(Ordering::SeqCst);
        if auto_page1_for_missing {
            self.missing_page1_fetched = true;
            let track_secs: Vec<usize> = self
                .sections
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.content_kind == NodeKind::Track
                        && !s.loading
                        && !s.end
                        && s.spec_node.pageable
                        && s.page == 1
                })
                .map(|(i, _)| i)
                .collect();
            for idx in track_secs {
                self.spawn_section_fetch(ui.ctx(), cur_gen, idx, 1);
            }
        }
        for idx in retry_indices {
            let retry_p = self.sections.get(idx).map(|s| s.page).unwrap_or(0);
            self.spawn_section_fetch(ui.ctx(), cur_gen, idx, retry_p);
        }
        for idx in more_indices {
            let next_p = self.sections.get(idx).map(|s| s.page).unwrap_or(1);
            self.spawn_section_fetch(ui.ctx(), cur_gen, idx, next_p);
        }
    }
}

fn draw_author_chip(
    ui: &mut Ui,
    p: &Palette,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    name: &str,
    pic: Option<&str>,
) -> bool {
    let font = FontId::new(FS_BODY, font_medium());
    let tw = ui
        .painter()
        .layout_no_wrap(name.to_string(), font, p.txt)
        .size()
        .x;
    let has_pic = pic.is_some();
    let w = (tw + if has_pic { 44.0 } else { 24.0 }).min(240.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if resp.hovered() {
        with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 })
    } else {
        with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 })
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);

    let text_x = if has_pic {
        let av = Rect::from_center_size(Pos2::new(rect.left() + 16.0, rect.center().y), Vec2::splat(24.0));
        paint_cover(ui.ctx(), ui.painter(), av, 12.0, true, pic, Ic::User, images, atlas, p);
        av.right() + 8.0
    } else {
        rect.left() + 12.0
    };

    text_trunc_highlighted(
        ui.painter(),
        Pos2::new(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        "",
        FS_BODY,
        font_medium(),
        with_alpha(p.txt, 0.90),
        p.acc,
        (rect.right() - text_x - 10.0).max(20.0),
    );
    resp.clicked()
}

fn draw_lyric_hit_row(
    ui: &mut Ui,
    idx: usize,
    hit: &LyricHit,
    query: &str,
    p: &Palette,
    look: &Look,
    atlas: &mut IconAtlas,
) {
    let avail_w = ui.available_width().max(160.0);
    let text_w = (avail_w - 150.0).max(60.0);

    // 2-строчный сниппет с подсветкой совпавших слов запроса
    let snip_galley = if !hit.snippet.is_empty() {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = text_w;
        job.wrap.max_rows = 2;
        job.wrap.overflow_character = Some('…');
        let norm_ch = |c: char| -> char {
            let lc = c.to_lowercase().next().unwrap_or(c);
            if lc == 'ё' { 'е' } else { lc }
        };
        let words: Vec<Vec<char>> = query
            .split_whitespace()
            .map(|w| w.chars().map(norm_ch).collect::<Vec<_>>())
            .filter(|w| w.len() >= 2)
            .collect();
        let text = format!("«{}»", hit.snippet);
        let orig: Vec<char> = text.chars().collect();
        let norm_c: Vec<char> = orig.iter().map(|&c| norm_ch(c)).collect();
        let mut hi = vec![false; orig.len()];
        for w in &words {
            if w.len() <= norm_c.len() {
                for i in 0..=(norm_c.len() - w.len()) {
                    if &norm_c[i..i + w.len()] == w.as_slice() {
                        for slot in &mut hi[i..i + w.len()] {
                            *slot = true;
                        }
                    }
                }
            }
        }
        let nfmt = egui::TextFormat {
            font_id: FontId::new(FS_SM, FontFamily::Proportional),
            color: p.muted,
            ..Default::default()
        };
        let hfmt = egui::TextFormat {
            font_id: FontId::new(FS_SM, font_semibold()),
            color: p.acc,
            ..Default::default()
        };
        let mut rs = 0;
        while rs < orig.len() {
            let is_hi = hi[rs];
            let mut re = rs + 1;
            while re < orig.len() && hi[re] == is_hi {
                re += 1;
            }
            let seg: String = orig[rs..re].iter().collect();
            job.append(&seg, 0.0, if is_hi { hfmt.clone() } else { nfmt.clone() });
            rs = re;
        }
        Some(ui.painter().layout_job(job))
    } else {
        None
    };

    let snip_h = snip_galley.as_ref().map(|g| g.size().y).unwrap_or(0.0);
    let h = if snip_h > 0.0 {
        (34.0 + snip_h).max(56.0)
    } else {
        48.0
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(R_MD as u8), with_alpha(p.txt, 0.05));
    }
    let cy = rect.center().y;
    let badge = Rect::from_min_size(Pos2::new(rect.left() + 8.0, cy - 19.0), Vec2::splat(38.0));
    ui.painter()
        .rect_filled(badge, CornerRadius::same(R_SM as u8), with_alpha(p.acc, 0.14));
    atlas.paint_icon(ui.ctx(), ui.painter(), badge.center(), 17.0, Ic::Lyrics, p.acc);

    let mut consumed = false;
    let alb_r = Rect::from_center_size(Pos2::new(rect.right() - 68.0, cy), Vec2::splat(30.0));
    let mut a_ui = ui.new_child(egui::UiBuilder::new().max_rect(alb_r));
    if icon_btn(
        &mut a_ui,
        p,
        atlas,
        Ic::Disc,
        30.0,
        15.0,
        false,
        None,
        false,
        Some("Открыть в альбоме"),
    )
    .clicked()
    {
        smart_open_lyric_hit_in_album(hit.clone(), look.preferred_service.clone());
        consumed = true;
    }

    if hit.duration_ms > 0 {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, cy),
            Align2::RIGHT_CENTER,
            fmt_ms(hit.duration_ms),
            FontId::new(FS_SM, FontFamily::Proportional),
            p.muted,
        );
    }

    let x = badge.right() + 12.0;
    let tw = (alb_r.left() - x - 10.0).max(60.0);
    let top_y = if snip_galley.is_some() {
        rect.top() + 15.0
    } else {
        cy
    };

    let t_font = FontId::new(FS_BODY, font_semibold());
    let title_w = ui
        .painter()
        .layout_no_wrap(hit.title.clone(), t_font.clone(), p.txt)
        .size()
        .x
        .min(tw * 0.65);
    text_trunc_highlighted(
        ui.painter(),
        Pos2::new(x, top_y),
        Align2::LEFT_CENTER,
        &hit.title,
        query,
        FS_BODY,
        font_semibold(),
        p.txt,
        p.acc,
        title_w + 2.0,
    );
    let art_x = x + title_w + 6.0;
    let art_rem = (tw - title_w - 6.0).max(0.0);
    if !hit.artist.is_empty() && art_rem > 24.0 {
        let art_txt = format!("— {}", hit.artist);
        let art_r = Rect::from_min_size(Pos2::new(art_x, top_y - 10.0), Vec2::new(art_rem, 20.0));
        let art_resp = ui
            .interact(
                art_r,
                ui.id().with(("lh_art", idx, &hit.title, &hit.artist)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        text_trunc_highlighted(
            ui.painter(),
            Pos2::new(art_x, top_y),
            Align2::LEFT_CENTER,
            &art_txt,
            query,
            FS_BODY,
            font_medium(),
            if art_resp.hovered() { p.acc } else { p.muted },
            p.acc,
            art_rem,
        );
        if art_resp.clicked() {
            smart_open_artist(&hit.artist, None, look.preferred_service.clone());
            consumed = true;
        }
    }

    if let Some(galley) = snip_galley {
        ui.painter()
            .galley(Pos2::new(x, top_y + 11.0), galley, p.muted);
    }

    if resp.clicked() && !consumed {
        smart_play_lyric_hit(hit.clone(), look.preferred_service.clone());
    }
    resp.context_menu(|ui| {
        if ui.button("Исполнитель").clicked() {
            smart_open_artist(&hit.artist, None, look.preferred_service.clone());
            ui.close_menu();
        }
        if ui.button("Открыть в альбоме").clicked() {
            smart_open_lyric_hit_in_album(hit.clone(), look.preferred_service.clone());
            ui.close_menu();
        }
    });
}
