use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, Lyrics, NodeItem, NodeKind, Snap, StreamContainer,
    Track,
};
use crate::core::{atomic_write_bytes, atomic_write_text, JsonStore, PATHS};
use crate::download::Downloads;
use crate::services::{prefs_for, BoxFut, MusicService};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use md5::{Digest, Md5};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use walkdir::WalkDir;

const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "ogg", "opus", "wav", "wma", "aiff", "aif", "alac", "mka", "webm",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEntry {
    pub path: String,
    pub modified: i64,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub year: Option<i32>,
    pub track_no: Option<i32>,
    pub genre: Option<String>,
    pub duration_ms: i64,
    pub bitrate: Option<u32>,
    pub cover: Option<String>,
}

static INVALIDATE_GEN: AtomicU64 = AtomicU64::new(1);

pub fn invalidate_local_index() {
    INVALIDATE_GEN.fetch_add(1, Ordering::AcqRel);
}

type LocalIndexCache = (u64, Vec<LocalEntry>, Vec<Track>);

pub struct LocalService {
    prefs: Arc<JsonStore>,
    index: Arc<RwLock<Option<LocalIndexCache>>>,
    scan_lock: Arc<Mutex<()>>,
}

impl LocalService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("local"),
            index: Arc::new(RwLock::new(None)),
            scan_lock: Arc::new(Mutex::new(())),
        }
    }

    fn folders(&self) -> Vec<PathBuf> {
        let def = dirs::audio_dir()
            .unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("Music")
            })
            .to_string_lossy()
            .to_string();
        let raw = self.prefs.string("folders").unwrap_or(def);
        let mut out: Vec<PathBuf> = raw
            .split([';', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        let dl = Downloads::folder();
        if !out.contains(&dl) {
            out.push(dl);
        }
        out
    }

    fn short_hash(s: &str) -> String {
        let d = Md5::digest(s.as_bytes());
        hex::encode(&d[..8])
    }

    async fn entries_and_tracks_async(&self) -> (Vec<LocalEntry>, Vec<Track>) {
        let cur_gen = INVALIDATE_GEN.load(Ordering::Acquire);
        if let Some((gen, ref list, ref tracks)) = *self.index.read() {
            if gen == cur_gen {
                return (list.clone(), tracks.clone());
            }
        }
        let folders = self.folders();
        let index_arc = self.index.clone();
        let lock_arc = self.scan_lock.clone();
        tokio::task::spawn_blocking(move || {
            let _g = lock_arc.lock();
            let latest_gen = INVALIDATE_GEN.load(Ordering::Acquire);
            if let Some((gen, ref list, ref tracks)) = *index_arc.read() {
                if gen == latest_gen {
                    return (list.clone(), tracks.clone());
                }
            }
            let mut scanned = Self::scan_folders(&folders);
            scanned.sort_by(|a, b| {
                a.artist
                    .to_lowercase()
                    .cmp(&b.artist.to_lowercase())
                    .then_with(|| a.album.cmp(&b.album))
                    .then_with(|| a.track_no.cmp(&b.track_no))
                    .then_with(|| a.title.cmp(&b.title))
            });
            let tracks: Vec<Track> = scanned.iter().map(Self::entry_to_track).collect();
            *index_arc.write() = Some((latest_gen, scanned.clone(), tracks.clone()));
            (scanned, tracks)
        })
        .await
        .unwrap_or_default()
    }

    fn cover_file_still_valid(cover: &Option<String>) -> bool {
        let Some(u) = cover.as_deref() else {
            return true;
        };
        if let Ok(parsed) = url::Url::parse(u) {
            if parsed.scheme() == "file" {
                return parsed.to_file_path().is_ok_and(|p| p.is_file());
            }
        }
        true
    }

    fn scan_folders(folders: &[PathBuf]) -> Vec<LocalEntry> {
        let idx_file = PATHS.cache.join("local-index.json");
        let cached: HashMap<String, LocalEntry> = fs::read_to_string(&idx_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<LocalEntry>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|e| (e.path.clone(), e))
            .collect();

        let mut dir_covers: HashMap<String, Option<String>> = HashMap::new();
        let mut seen = HashSet::new();
        let mut result = Vec::new();

        for raw_root in folders {
            let root = fs::canonicalize(raw_root).unwrap_or_else(|_| raw_root.clone());
            if !root.is_dir() {
                continue;
            }
            for entry in WalkDir::new(&root)
                .max_depth(16)
                .follow_links(false)
                .into_iter()
                // Не фильтруем саму корневую папку (depth == 0), если пользователь явно указал скрытый каталог
                .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
                .flatten()
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default();
                if !AUDIO_EXTS.contains(&ext.as_str()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.len() == 0 {
                    continue;
                }
                let p_str = p.to_string_lossy().to_string();
                if !seen.insert(p_str.clone()) {
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if let Some(hit) = cached
                    .get(&p_str)
                    .filter(|e| e.modified == mtime && Self::cover_file_still_valid(&e.cover))
                {
                    result.push(hit.clone());
                } else if let Some(parsed) = Self::read_entry(p, mtime, &mut dir_covers) {
                    result.push(parsed);
                }
            }
        }
        if let Ok(s) = serde_json::to_string(&result) {
            let _ = atomic_write_text(&idx_file, &s);
        }
        result
    }

    fn read_entry(
        p: &Path,
        modified: i64,
        dir_covers: &mut HashMap<String, Option<String>>,
    ) -> Option<LocalEntry> {
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string();
        let parent_str = p
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_default();
        let lofty_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Probe::open(p).and_then(|pr| pr.read())
        }))
        .ok()
        .and_then(Result::ok);

        if let Some(tagged) = lofty_res {
            let props = tagged.properties();
            let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
            let title = tag
                .and_then(|t| t.title())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| stem.clone());
            let artist = tag
                .and_then(|t| t.artist())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Неизвестный исполнитель".into());
            let album = tag
                .and_then(|t| t.album())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let album_artist = tag
                .and_then(|t| t.get_string(&ItemKey::AlbumArtist))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let year = tag.and_then(|t| t.year()).map(|y| y as i32);
            let track_no = tag.and_then(|t| t.track()).map(|n| n as i32);
            let genre = tag
                .and_then(|t| t.genre())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let cover = tag
                .and_then(|t| {
                    let pics = t.pictures();
                    pics.iter()
                        .find(|pic| pic.pic_type() == lofty::picture::PictureType::CoverFront && !pic.data().is_empty())
                        .or_else(|| pics.iter().find(|pic| !pic.data().is_empty()))
                })
                .and_then(|pic| {
                    let data = pic.data();
                    if data.is_empty() {
                        return None;
                    }
                    let ext = match pic.mime_type() {
                        Some(lofty::picture::MimeType::Png) => "png",
                        Some(lofty::picture::MimeType::Gif) => "gif",
                        Some(lofty::picture::MimeType::Bmp) => "bmp",
                        Some(lofty::picture::MimeType::Tiff) => "tiff",
                        _ if data.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
                        _ if data.starts_with(b"RIFF") && data.len() >= 12 && &data[8..12] == b"WEBP" => "webp",
                        _ => "jpg",
                    };
                    let key = format!(
                        "{parent_str}|{}|{ext}",
                        album.as_deref().unwrap_or(&stem)
                    );
                    let out = PATHS
                        .local_covers_dir()
                        .join(format!("{}.{ext}", Self::short_hash(&key)));
                    if !out.is_file() {
                        let _ = atomic_write_bytes(&out, data);
                    }
                    url::Url::from_file_path(&out).ok().map(|u| u.to_string())
                })
                .or_else(|| {
                    dir_covers
                        .entry(parent_str.clone())
                        .or_insert_with(|| p.parent().and_then(find_dir_cover))
                        .clone()
                });

            let mut duration_ms = props.duration().as_millis() as i64;
            if duration_ms <= 0 {
                duration_ms = Self::probe_symphonia_duration_ms(p);
            }
            // Если ни lofty, ни Symphonia не подтвердили аудиоданные — пропускаем битый файл
            if duration_ms <= 0 && props.audio_bitrate().is_none() && !crate::download::verify_audio_playable(p) {
                return None;
            }
            return Some(LocalEntry {
                path: p.to_string_lossy().to_string(),
                modified,
                title,
                artist,
                album,
                album_artist,
                year,
                track_no,
                genre,
                duration_ms,
                bitrate: props.audio_bitrate(),
                cover,
            });
        }
        // Fallback: lofty не прочитал теги — проверяем, что файл реально валидный аудиопоток (иначе отсеиваем битые файлы)
        if !crate::download::verify_audio_playable(p) {
            return None;
        }
        let duration_ms = Self::probe_symphonia_duration_ms(p);
        let cover = dir_covers
            .entry(parent_str)
            .or_insert_with(|| p.parent().and_then(find_dir_cover))
            .clone();
        Some(LocalEntry {
            path: p.to_string_lossy().to_string(),
            modified,
            title: stem,
            artist: "Неизвестный исполнитель".into(),
            album: None,
            album_artist: None,
            year: None,
            track_no: None,
            genre: None,
            duration_ms,
            bitrate: None,
            cover,
        })
    }

    fn probe_symphonia_duration_ms(p: &Path) -> i64 {
        let Ok(file) = fs::File::open(p) else { return 0 };
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let Ok(probed) = symphonia::default::get_probe().format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        ) else {
            return 0;
        };
        let Some(track) = probed.format.default_track() else {
            return 0;
        };
        let rate = track.codec_params.sample_rate.unwrap_or(0);
        if rate == 0 {
            return 0;
        }
        track
            .codec_params
            .n_frames
            .map(|n| ((n as f64 / rate as f64) * 1000.0).round() as i64)
            .unwrap_or(0)
    }

    pub fn entry_to_track(e: &LocalEntry) -> Track {
        let p = Path::new(&e.path);
        let ext = p
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("mp3")
            .to_lowercase();
        let kbps = if ext == "flac" || ext == "wav" {
            1411
        } else {
            e.bitrate.unwrap_or(320)
        };
        let id = Self::short_hash(&e.path);
        let file_url = url::Url::from_file_path(p)
            .ok()
            .map(|u| u.to_string())
            .unwrap_or_else(|| format!("file://{}", e.path));
        let mut extra = HashMap::new();
        extra.insert("path".into(), e.path.clone());
        let alb_artist = e.album_artist.as_deref().unwrap_or(&e.artist);
        extra.insert("album_artist".into(), alb_artist.to_string());
        Track {
            id: id.clone(),
            service_id: "local".into(),
            media_id: build_media_id("local", &id),
            node_path: format!("local/track-{id}"),
            title: e.title.clone(),
            subtitle: None,
            artist_ids: vec![Self::short_hash(&e.artist)],
            artist_names: vec![e.artist.clone()],
            duration_ms: e.duration_ms,
            sources: vec![AudioSource::new(
                "file",
                Some(file_url),
                ext,
                kbps,
                StreamContainer::Progressive,
            )],
            album_id: e.album.as_ref().map(|a| Self::short_hash(&format!("{alb_artist}|{a}"))),
            album_name: e.album.clone(),
            small_cover_url: e.cover.clone(),
            big_cover_url: e.cover.clone(),
            service_url: p.parent().and_then(|d| url::Url::from_file_path(d).ok()).map(|u| u.to_string()),
            genre: e.genre.clone(),
            explicit: false,
            index_in_album: e.track_no,
            year: e.year,
            gain_db: None,
            peak: None,
            extra,
        }
    }

    pub fn offline_track_from_snap(snap: &Snap) -> Option<Track> {
        let e = crate::download::DOWNLOAD_INDEX.get(&snap.media_id)?;
        let p = Path::new(&e.path);
        let u = url::Url::from_file_path(p).ok()?;
        let ext = p
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("mp3")
            .to_lowercase();
        let (sid_parsed, raw_id) = crate::core::model::parse_media_id(&snap.media_id);
        let service_id = if snap.service.is_empty() {
            sid_parsed.to_string()
        } else {
            snap.service.clone()
        };
        let artists: Vec<String> = snap
            .artists
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let title = if snap.title.is_empty() {
            p.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Трек")
                .to_string()
        } else {
            snap.title.clone()
        };
        let kbps = if ext == "flac" || ext == "wav" { 1411 } else { 320 };
        Some(Track {
            id: raw_id.to_string(),
            service_id: service_id.clone(),
            media_id: snap.media_id.clone(),
            node_path: format!("{service_id}/track-{raw_id}"),
            title,
            subtitle: None,
            artist_ids: Vec::new(),
            artist_names: artists,
            duration_ms: snap.duration_ms,
            sources: vec![AudioSource::new(
                "downloaded",
                Some(u.to_string()),
                ext,
                kbps,
                StreamContainer::Progressive,
            )],
            album_id: None,
            album_name: snap.album.clone(),
            small_cover_url: snap.cover.clone(),
            big_cover_url: snap.cover.clone(),
            service_url: None,
            genre: None,
            explicit: false,
            index_in_album: None,
            year: None,
            gain_db: None,
            peak: None,
            extra: HashMap::new(),
        })
    }

    async fn all_tracks_async(&self) -> Vec<Track> {
        self.entries_and_tracks_async().await.1
    }
}

impl MusicService for LocalService {
    fn id(&self) -> &'static str {
        "local"
    }
    fn name(&self) -> &'static str {
        "На этом компьютере"
    }
    fn is_logged(&self) -> bool {
        true
    }
    fn login_info(&self) -> String {
        String::new()
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        vec![
            NodeItem::root("local", "tracks", "Все треки", NodeKind::Directory, NodeKind::Track, false, false),
            NodeItem::root("local", "albums", "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
            NodeItem::root("local", "artists", "Исполнители", NodeKind::Directory, NodeKind::Artist, false, false),
            NodeItem::root("local", "folders", "Папки", NodeKind::Directory, NodeKind::Directory, false, false),
            NodeItem::root("local", "searchTracks", "Треки", NodeKind::Directory, NodeKind::Track, false, true),
        ]
    }

    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("local/").unwrap_or(&path);
            if let Some(tid) = rest.strip_prefix("track-") {
                let t = self
                    .all_tracks_async()
                    .await
                    .into_iter()
                    .find(|t| t.id == tid)
                    .ok_or_else(|| anyhow::anyhow!("Файл не найден"))?;
                return Ok(NodeItem::from_track(t));
            }
            if let Some(did) = rest.strip_prefix("dir-") {
                let all = self.all_tracks_async().await;
                for t in &all {
                    if let Some(dir) = t.extra.get("path").and_then(|p| Path::new(p).parent()) {
                        let dstr = dir.to_string_lossy();
                        if Self::short_hash(&dstr) == did {
                            let name = dir
                                .file_name()
                                .and_then(|s| s.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&dstr)
                                .to_string();
                            let mut n = NodeItem::root(
                                "local",
                                &format!("dir-{did}"),
                                &name,
                                NodeKind::Directory,
                                NodeKind::Track,
                                false,
                                false,
                            );
                            n.summary = Some(dstr.to_string());
                            n.small_cover_url = t.small_cover_url.clone();
                            n.big_cover_url = t.big_cover_url.clone();
                            return Ok(n);
                        }
                    }
                }
            }
            if let Some(aid) = rest.strip_prefix("album-") {
                let all = self.all_tracks_async().await;
                let matching: Vec<&Track> = all
                    .iter()
                    .filter(|t| t.album_id.as_deref() == Some(aid))
                    .collect();
                if let Some(first) = matching.first() {
                    let name = first.album_name.clone().unwrap_or_else(|| "Альбом".into());
                    let summary = first
                        .extra
                        .get("album_artist")
                        .cloned()
                        .unwrap_or_else(|| first.artists_str());
                    let cover = matching
                        .iter()
                        .find_map(|t| t.big_cover_url.clone().or_else(|| t.small_cover_url.clone()));
                    let mut n = NodeItem::root("local", &format!("album-{aid}"), &name, NodeKind::Album, NodeKind::Track, false, false);
                    n.summary = Some(summary);
                    n.small_cover_url = cover.clone();
                    n.big_cover_url = cover;
                    return Ok(n);
                }
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                let all = self.all_tracks_async().await;
                let matching: Vec<&Track> = all
                    .iter()
                    .filter(|t| t.artist_ids.first().map(|s| s.as_str()) == Some(aid))
                    .collect();
                if let Some(first) = matching.first() {
                    let name = first.artist_names.first().cloned().unwrap_or_else(|| "Исполнитель".into());
                    let cover = matching
                        .iter()
                        .find_map(|t| t.big_cover_url.clone().or_else(|| t.small_cover_url.clone()));
                    let mut n = NodeItem::root("local", &format!("artist-{aid}"), &name, NodeKind::Artist, NodeKind::Track, false, false);
                    n.small_cover_url = cover.clone();
                    n.big_cover_url = cover;
                    return Ok(n);
                }
            }
            if let Some(n) = self.root_nodes().into_iter().find(|n| n.path == path || n.id == rest) {
                return Ok(n);
            }
            anyhow::bail!("Раздел {path} не найден")
        })
    }

    fn get_node_content(&self, path: &str, _page: Option<usize>) -> BoxFut<'_, anyhow::Result<Vec<NodeItem>>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("local/").unwrap_or(&path);
            if rest == "tracks" {
                return Ok(self.all_tracks_async().await.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "folders" {
                let mut by_dir: HashMap<String, (String, String, usize, Option<String>)> = HashMap::new();
                for t in self.all_tracks_async().await {
                    let Some(dir) = t.extra.get("path").and_then(|p| Path::new(p).parent()) else {
                        continue;
                    };
                    let dstr = dir.to_string_lossy().to_string();
                    let did = Self::short_hash(&dstr);
                    let name = dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&dstr)
                        .to_string();
                    let cov = t.small_cover_url.clone().or(t.big_cover_url.clone());
                    let entry = by_dir.entry(did).or_insert((name, dstr, 0, None));
                    entry.2 += 1;
                    if entry.3.is_none() && cov.is_some() {
                        entry.3 = cov;
                    }
                }
                let mut out: Vec<NodeItem> = by_dir
                    .into_iter()
                    .map(|(did, (name, full_path, cnt, cov))| {
                        let mut n = NodeItem::root(
                            "local",
                            &format!("dir-{did}"),
                            &name,
                            NodeKind::Directory,
                            NodeKind::Track,
                            false,
                            false,
                        );
                        n.summary = Some(format!("{cnt} треков · {full_path}"));
                        n.small_cover_url = cov.clone();
                        n.big_cover_url = cov;
                        n
                    })
                    .collect();
                out.sort_by_key(|a| a.name.to_lowercase());
                return Ok(out);
            }
            if let Some(did) = rest.strip_prefix("dir-") {
                let mut tr: Vec<Track> = self
                    .all_tracks_async()
                    .await
                    .into_iter()
                    .filter(|t| {
                        t.extra
                            .get("path")
                            .and_then(|p| Path::new(p).parent())
                            .is_some_and(|d| Self::short_hash(&d.to_string_lossy()) == did)
                    })
                    .collect();
                tr.sort_by(|a, b| {
                    a.index_in_album
                        .unwrap_or(i32::MAX)
                        .cmp(&b.index_in_album.unwrap_or(i32::MAX))
                        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                });
                return Ok(tr.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "albums" {
                let mut by_id: HashMap<String, NodeItem> = HashMap::new();
                for t in self.all_tracks_async().await {
                    if let Some(aid) = t.album_id.clone() {
                        let entry = by_id.entry(aid.clone()).or_insert_with(|| {
                            let name = t.album_name.clone().unwrap_or_else(|| "Без альбома".into());
                            let summary = t
                                .extra
                                .get("album_artist")
                                .cloned()
                                .unwrap_or_else(|| t.artists_str());
                            let mut n = NodeItem::root("local", &format!("album-{aid}"), &name, NodeKind::Album, NodeKind::Track, false, false);
                            n.summary = Some(summary);
                            n.small_cover_url = t.small_cover_url.clone();
                            n.big_cover_url = t.big_cover_url.clone();
                            n
                        });
                        if entry.small_cover_url.is_none() && t.small_cover_url.is_some() {
                            entry.small_cover_url = t.small_cover_url.clone();
                            entry.big_cover_url = t.big_cover_url.clone();
                        }
                    }
                }
                let mut out: Vec<NodeItem> = by_id.into_values().collect();
                out.sort_by_key(|a| a.name.to_lowercase());
                return Ok(out);
            }
            if rest == "artists" {
                let mut by_id: HashMap<String, NodeItem> = HashMap::new();
                for t in self.all_tracks_async().await {
                    if let (Some(aid), Some(name)) = (t.artist_ids.first().cloned(), t.artist_names.first().cloned()) {
                        let entry = by_id.entry(aid.clone()).or_insert_with(|| {
                            let mut n = NodeItem::root("local", &format!("artist-{aid}"), &name, NodeKind::Artist, NodeKind::Track, false, false);
                            n.small_cover_url = t.small_cover_url.clone();
                            n.big_cover_url = t.big_cover_url.clone();
                            n
                        });
                        if entry.small_cover_url.is_none() && t.small_cover_url.is_some() {
                            entry.small_cover_url = t.small_cover_url.clone();
                            entry.big_cover_url = t.big_cover_url.clone();
                        }
                    }
                }
                let mut out: Vec<NodeItem> = by_id.into_values().collect();
                out.sort_by_key(|a| a.name.to_lowercase());
                return Ok(out);
            }
            if let Some((_, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_lowercase();
                let words: Vec<&str> = q.split_whitespace().collect();
                return Ok(self
                    .all_tracks_async()
                    .await
                    .into_iter()
                    .filter(|t| {
                        let hay = format!(
                            "{} {} {}",
                            t.title,
                            t.artists_str(),
                            t.album_name.as_deref().unwrap_or("")
                        )
                        .to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    })
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("album-") {
                let mut tr: Vec<Track> = self
                    .all_tracks_async()
                    .await
                    .into_iter()
                    .filter(|t| t.album_id.as_deref() == Some(aid))
                    .collect();
                tr.sort_by_key(|t| t.index_in_album.unwrap_or(0));
                return Ok(tr.into_iter().map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(self
                    .all_tracks_async()
                    .await
                    .into_iter()
                    .filter(|t| t.artist_ids.first().map(|s| s.as_str()) == Some(aid))
                    .map(NodeItem::from_track)
                    .collect());
            }
            Ok(Vec::new())
        })
    }

    fn get_tracks_by_media_ids(&self, media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: HashSet<String> = media_ids.iter().map(|m| parse_media_id(m).1.to_string()).collect();
        Box::pin(async move {
            Ok(self
                .all_tracks_async()
                .await
                .into_iter()
                .filter(|t| ids.contains(&t.id))
                .collect())
        })
    }

    fn resolve_best_source(&self, track: &Track, _for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let src = track.sources.first().cloned();
        let path_str = track.extra.get("path").cloned();
        Box::pin(async move {
            let src = src.ok_or_else(|| anyhow::anyhow!("Нет файла"))?;
            if let Some(p) = path_str {
                let exists = tokio::task::spawn_blocking(move || Path::new(&p).is_file())
                    .await
                    .unwrap_or(false);
                if !exists {
                    invalidate_local_index();
                    anyhow::bail!("Локальный файл удалён или перемещён");
                }
            }
            Ok(src)
        })
    }

    fn get_lyrics(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<Lyrics>>> {
        let path = track.extra.get("path").cloned();
        let artists = track.artists_str();
        let title = track.title.clone();
        Box::pin(async move {
            let Some(p) = path else { return Ok(None); };
            let res = tokio::task::spawn_blocking(move || {
                let audio_path = Path::new(&p);
                let lrc_sub = audio_path
                    .parent()
                    .zip(audio_path.file_stem())
                    .map(|(dir, stem)| {
                        let mut name = stem.to_os_string();
                        name.push(".lrc");
                        dir.join("lyrics").join(name)
                    });
                let lrc_legacy = audio_path.with_extension("lrc");
                for lrc in lrc_sub.into_iter().chain(std::iter::once(lrc_legacy)) {
                    if lrc.is_file() {
                        if let Ok(text) = fs::read_to_string(&lrc) {
                            if !text.trim().is_empty() {
                                return Some(crate::lyrics::parse_lrc(&text, &artists, &title));
                            }
                        }
                    }
                }
                if let Ok(tagged) = Probe::open(&p).and_then(|pr| pr.read()) {
                    if let Some(text) = tagged
                        .primary_tag()
                        .or_else(|| tagged.first_tag())
                        .and_then(|t| t.get_string(&ItemKey::Lyrics))
                    {
                        if !text.trim().is_empty() {
                            if crate::lyrics::looks_like_lrc(text) {
                                return Some(crate::lyrics::parse_lrc(text, &artists, &title));
                            }
                            return Some(Lyrics::plain_only(text.to_string()));
                        }
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();
            Ok(res)
        })
    }
}

/// Поиск обложки папки без учёта регистра (критично для регистрозависимых ФС Linux ext4/btrfs/xfs).
fn find_dir_cover(dir: &Path) -> Option<String> {
    const PRIORITY: &[&str] = &[
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.jpeg",
        "folder.png",
        "front.jpg",
        "front.png",
        "album.jpg",
        "album.png",
    ];
    let mut best: Option<(usize, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if let Some(rank) = PRIORITY.iter().position(|&c| c == lower) {
            if best.as_ref().is_none_or(|(cur, _)| rank < *cur) {
                best = Some((rank, p));
                if rank == 0 {
                    break;
                }
            }
        }
    }
    best.and_then(|(_, p)| url::Url::from_file_path(&p).ok().map(|u| u.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_dir_cover_matches_mixed_case_and_priority() {
        let dir = tempfile::tempdir().unwrap();
        let front = dir.path().join("FRONT.PNG");
        fs::write(&front, b"png").unwrap();
        let found = find_dir_cover(dir.path()).expect("should match FRONT.PNG");
        assert!(found.ends_with("FRONT.PNG"));

        let cover = dir.path().join("Cover.JPG");
        fs::write(&cover, b"jpg").unwrap();
        let found2 = find_dir_cover(dir.path()).expect("Cover.JPG should outrank FRONT.PNG");
        assert!(found2.ends_with("Cover.JPG"));
    }

    #[test]
    fn scan_folders_scans_dot_root_and_skips_empty_or_corrupt_files() {
        let base = tempfile::tempdir().unwrap();
        let hidden_root = base.path().join(".hidden_music");
        fs::create_dir_all(&hidden_root).unwrap();
        // 0-байтный и битый файлы должны быть отфильтрованы
        fs::write(hidden_root.join("empty.mp3"), b"").unwrap();
        fs::write(hidden_root.join("corrupt.mp3"), b"not an mp3 file").unwrap();
        // Валидный короткий WAV должен проиндексироваться даже внутри .hidden_music
        let mut wav = Vec::new();
        let samples = 441u32;
        let data_bytes = samples * 2;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend_from_slice(&44100u32.to_le_bytes());
        wav.extend_from_slice(&88200u32.to_le_bytes());
        wav.extend_from_slice(b"\x02\0\x10\0data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.resize(wav.len() + data_bytes as usize, 0);
        fs::write(hidden_root.join("good.wav"), &wav).unwrap();

        let entries = LocalService::scan_folders(&[hidden_root]);
        assert_eq!(entries.len(), 1, "expected only good.wav, got {entries:?}");
        assert_eq!(entries[0].title, "good");
    }
}
