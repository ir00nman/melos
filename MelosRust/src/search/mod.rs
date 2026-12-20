use crate::core::model::{QualityTier, Track};
use crate::core::HTTP;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ── Reference (Deezer + iTunes catalog lookup for official original track matching) ──

#[derive(Clone, Debug)]
pub struct RefTrack {
    pub artists: Vec<String>,
    pub title: String,
    pub duration_ms: i64,
    pub picture: Option<String>,
    pub rank: usize,
    pub source: &'static str,
}

static REF_CACHE: Lazy<RwLock<HashMap<String, Vec<RefTrack>>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

pub async fn reference_lookup(query: &str) -> Vec<RefTrack> {
    let q = query.trim().to_lowercase();
    if q.len() < 2 {
        return Vec::new();
    }
    if let Some(hit) = REF_CACHE.read().get(&q) {
        return hit.clone();
    }
    if crate::core::NetStatus::is_offline() {
        return Vec::new();
    }
    let (dz, it) = tokio::join!(fetch_deezer(&q), fetch_itunes(&q));
    let mut out = dz;
    out.extend(it);
    if !out.is_empty() {
        let mut w = REF_CACHE.write();
        if w.len() > 64 {
            w.clear();
        }
        w.insert(q, out.clone());
    }
    out
}

async fn fetch_deezer(q: &str) -> Vec<RefTrack> {
    let resp = match HTTP
        .get("https://api.deezer.com/search")
        .timeout(std::time::Duration::from_secs(4))
        .query(&[("q", q), ("limit", "15")])
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => return Vec::new(),
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    val.get("data")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(i, o)| {
                    let title = o.get("title")?.as_str()?.to_string();
                    let artist = o
                        .get("artist")
                        .and_then(|a| a.get("name"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let pic = o
                        .get("artist")
                        .and_then(|a| a.get("picture_medium"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let dur = o.get("duration").and_then(|v| v.as_i64()).unwrap_or(0) * 1000;
                    Some(RefTrack {
                        artists: artist.into_iter().collect(),
                        title,
                        duration_ms: dur,
                        picture: pic,
                        rank: i,
                        source: "deezer",
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn fetch_itunes(q: &str) -> Vec<RefTrack> {
    let resp = match HTTP
        .get("https://itunes.apple.com/search")
        .timeout(std::time::Duration::from_secs(4))
        .query(&[("term", q), ("entity", "song"), ("limit", "15")])
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => return Vec::new(),
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    val.get("results")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(i, o)| {
                    let title = o.get("trackName")?.as_str()?.to_string();
                    let artist = o
                        .get("artistName")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let pic = o
                        .get("artworkUrl100")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let dur = o
                        .get("trackTimeMillis")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    Some(RefTrack {
                        artists: artist.into_iter().collect(),
                        title,
                        duration_ms: dur,
                        picture: pic,
                        rank: i,
                        source: "itunes",
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

// ── LyricSearch (auto-search by lyric line via LRCLIB) ──

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct LyricHit {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: i64,
    pub snippet: String,
    pub in_lyrics: bool,
}

static LYRIC_SEARCH_CACHE: Lazy<RwLock<HashMap<String, Vec<LyricHit>>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));
static TIME_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]").unwrap());
static NON_WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());

fn norm_plain(s: &str) -> String {
    let lower = s.to_lowercase().replace('ё', "е");
    NON_WORD_RE.replace_all(&lower, " ").trim().to_string()
}

pub async fn lyric_search(query: &str, limit: usize) -> Vec<LyricHit> {
    let q = query.trim();
    if q.len() < 3 {
        return Vec::new();
    }
    let key = norm_plain(q);
    if key.len() < 3 {
        return Vec::new();
    }
    if let Some(hit) = LYRIC_SEARCH_CACHE.read().get(&key) {
        return hit.iter().take(limit).cloned().collect();
    }
    if crate::core::NetStatus::is_offline() {
        return Vec::new();
    }
    let resp = match HTTP
        .get("https://lrclib.net/api/search")
        .timeout(std::time::Duration::from_secs(4))
        .header("User-Agent", "Melos/1.0 (https://github.com/melos)")
        .query(&[("q", q)])
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => return Vec::new(),
    };
    let Ok(Value::Array(arr)) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let hits = parse_lyric_hits(&arr, q);
    if !hits.is_empty() {
        let mut w = LYRIC_SEARCH_CACHE.write();
        if w.len() > 64 {
            w.clear();
        }
        w.insert(key, hits.clone());
    }
    hits.into_iter().take(limit).collect()
}

fn parse_lyric_hits(arr: &[Value], query: &str) -> Vec<LyricHit> {
    let q_norm = norm_plain(query);
    let q_words: Vec<&str> = q_norm.split(' ').filter(|w| w.chars().count() >= 2).collect();
    if q_words.is_empty() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, LyricHit)> = Vec::new();
    for el in arr {
        let Some(o) = el.as_object() else { continue };
        let Some(title) = o.get("trackName").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(artist) = o.get("artistName").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let album = o.get("albumName").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let dur_ms = (o.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0) as i64;
        let plain = o
            .get("plainLyrics")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                o.get("syncedLyrics")
                    .and_then(|v| v.as_str())
                    .map(|s| TIME_TAG_RE.replace_all(s, "").to_string())
                    .filter(|s| !s.trim().is_empty())
            });
        let Some(plain) = plain else { continue };
        let dedup = format!("{}|{}", norm_plain(artist), norm_plain(title));
        if !seen.insert(dedup) {
            continue;
        }
        let (snippet, score, matched) = extract_snippet(&plain, &q_norm, &q_words);
        let ta_norm = format!("{} {}", norm_plain(artist), norm_plain(title));
        let in_meta_only = !matched && q_words.iter().all(|w| ta_norm.contains(w));
        if !matched && !in_meta_only {
            continue;
        }
        scored.push((
            score + if matched { 100 } else { 0 },
            LyricHit {
                title: title.to_string(),
                artist: artist.to_string(),
                album,
                duration_ms: dur_ms,
                snippet,
                in_lyrics: matched,
            },
        ));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, h)| h).collect()
}

fn extract_snippet(plain: &str, q_norm: &str, q_words: &[&str]) -> (String, i32, bool) {
    let lines: Vec<&str> = plain.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return (String::new(), 0, false);
    }
    for i in 0..lines.len() {
        let n1 = norm_plain(lines[i]);
        if q_norm.len() >= 4 && n1.contains(q_norm) {
            return (lines[i].to_string(), 200, true);
        }
        if i + 1 < lines.len() {
            let pair = format!("{n1} {}", norm_plain(lines[i + 1]));
            if q_norm.len() >= 5 && pair.contains(q_norm) {
                return (format!("{} / {}", lines[i], lines[i + 1]), 180, true);
            }
        }
    }
    let mut best_score = 0usize;
    let mut best_text = String::new();
    for i in 0..lines.len() {
        let n1 = norm_plain(lines[i]);
        let c1 = q_words.iter().filter(|w| n1.contains(*w)).count();
        if c1 > best_score {
            best_score = c1;
            best_text = lines[i].to_string();
        }
        if i + 1 < lines.len() {
            let pair = format!("{n1} {}", norm_plain(lines[i + 1]));
            let c2 = q_words.iter().filter(|w| pair.contains(*w)).count();
            if c2 > c1 && c2 > best_score {
                best_score = c2;
                best_text = format!("{} / {}", lines[i], lines[i + 1]);
            }
        }
    }
    let min_needed = if q_words.len() <= 2 {
        q_words.len()
    } else {
        ((q_words.len() * 2 + 2) / 3).max(2)
    };
    let matched = best_score >= min_needed;
    let fallback = lines.first().copied().unwrap_or("").to_string();
    (
        if matched { best_text } else { fallback },
        (best_score as i32) * 20,
        matched,
    )
}

// ── TrackMatch (1-to-1 unified cross-service dedup, ranking & quality selector) ──

static PREFERRED_SERVICE: Lazy<RwLock<String>> = Lazy::new(|| RwLock::new("ynd".to_string()));

pub fn set_preferred_service(id: &str) {
    *PREFERRED_SERVICE.write() = id.to_string();
}

pub fn preferred_service() -> String {
    PREFERRED_SERVICE.read().clone()
}

static NOISE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[(\[]\s*(?:official|lyrics?|lyric video|audio|video|music video|hq|hd|4k|explicit|clean|premiere|original mix|original|remaster(?:ed)?(?: \d{4})?|\d{4} remaster(?:ed)?|mono|stereo|free download|radio edit|single version|album version|radio version)[^)\]]*[)\]]").unwrap()
});
static FEAT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[(\[]\s*(?:feat|ft|featuring|with|при участии|при уч)\.?\s[^)\]]*[)\]]|\s(?:feat|ft|featuring)\.?\s.*$").unwrap()
});
static SHORT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[(\[]\s*[\p{L}\p{N}]{1,3}\s*[)\]]").unwrap());
static ARTIST_SEP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\s*(?:,|&|/|\bx\b|×|\bfeat\.?|\bft\.?|\band\b|\bи\b)\s*").unwrap());
static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

static TAG_REGEXES: Lazy<Vec<(&'static str, Regex)>> = Lazy::new(|| {
    let groups: &[(&str, &[&str])] = &[
        ("remix", &["remix", "rmx", "ремикс", "rework", "flip", "bootleg", "mashup", "мэшап", "vip mix", "vip", "edit", "re edit", "rerub"]),
        ("cover", &["cover", "кавер", "tribute", "in the style of", "originally performed", "made famous", "по мотивам"]),
        ("karaoke", &["karaoke", "караоке", "instrumental", "инструментал", "минус", "minus", "backing track", "acapella", "a cappella"]),
        ("live", &["live", "концерт", "unplugged", "live at"]),
        ("acoustic", &["acoustic", "акустика", "акустическая", "piano version"]),
        ("speed", &["sped up", "speed up", "speedup", "slowed", "reverb", "nightcore", "daycore", "8d", "bass boosted", "tiktok"]),
        ("extended", &["extended", "club mix", "dub mix"]),
    ];
    groups
        .iter()
        .map(|(k, words)| {
            let pat = format!(
                r"\b({})\b",
                words
                    .iter()
                    .map(|w| regex::escape(w))
                    .collect::<Vec<_>>()
                    .join("|")
            );
            (*k, Regex::new(&pat).unwrap())
        })
        .collect()
});

static ALL_TAGS_RE: Lazy<Regex> = Lazy::new(|| {
    let mut words = vec![
        "remix", "rmx", "ремикс", "rework", "flip", "bootleg", "mashup", "мэшап", "vip mix", "vip", "edit", "re edit", "rerub",
        "cover", "кавер", "tribute", "in the style of", "originally performed", "made famous", "по мотивам",
        "karaoke", "караоке", "instrumental", "инструментал", "минус", "minus", "backing track", "acapella", "a cappella",
        "live", "концерт", "unplugged", "live at",
        "acoustic", "акустика", "акустическая", "piano version",
        "sped up", "speed up", "speedup", "slowed", "reverb", "nightcore", "daycore", "8d", "bass boosted", "tiktok",
        "extended", "club mix", "dub mix",
    ];
    words.sort_by(|a, b| b.len().cmp(&a.len()));
    let pat = format!(
        r"\b({})\b",
        words.into_iter().map(regex::escape).collect::<Vec<_>>().join("|")
    );
    Regex::new(&pat).unwrap()
});

pub fn norm(s: &str) -> String {
    let lower = s.to_lowercase().replace('ё', "е");
    let a = NOISE_RE.replace_all(&lower, " ");
    let b = FEAT_RE.replace_all(&a, " ");
    NON_WORD_RE.replace_all(&b, " ").trim().to_string()
}

pub fn tokens(s: &str) -> Vec<String> {
    norm(s)
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn tags(s: &str) -> HashSet<&'static str> {
    let lower = s.to_lowercase().replace('ё', "е");
    let cleaned = NOISE_RE.replace_all(&lower, " ");
    TAG_REGEXES
        .iter()
        .filter(|(_, re)| re.is_match(&cleaned))
        .map(|(k, _)| *k)
        .collect()
}

fn core_title(title: &str, artists: &[String]) -> String {
    let short_clean = SHORT_RE.replace_all(title, " ");
    let mut t = norm(&short_clean);
    for a in artists.iter().map(|s| norm(s)).filter(|s| !s.is_empty()) {
        let pref = format!("{a} ");
        if let Some(rest) = t.strip_prefix(&pref) {
            t = rest.trim().to_string();
        }
    }
    let no_tags = ALL_TAGS_RE.replace_all(&t, " ");
    WS_RE.replace_all(&no_tags, " ").trim().to_string()
}

fn artist_set(names: &[String]) -> HashSet<String> {
    names
        .iter()
        .flat_map(|n| ARTIST_SEP_RE.split(n))
        .map(norm)
        .filter(|s| !s.is_empty())
        .collect()
}

fn typo(x: &str, y: &str) -> bool {
    let xc: Vec<char> = x.chars().collect();
    let yc: Vec<char> = y.chars().collect();
    let n = xc.len().min(yc.len());
    if n < 5 || xc.len().abs_diff(yc.len()) > 2 {
        return false;
    }
    let mut prev: Vec<usize> = (0..=yc.len()).collect();
    let mut cur = vec![0usize; yc.len() + 1];
    for i in 1..=xc.len() {
        cur[0] = i;
        for j in 1..=yc.len() {
            let cost = if xc[i - 1] == yc[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[yc.len()] <= if n >= 9 { 2 } else { 1 }
}

fn same_artists(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    if a.is_empty() && b.is_empty() {
        return true;
    }
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.iter().any(|x| {
        b.iter().any(|y| {
            x == y
                || (x.chars().count() >= 4
                    && y.chars().count() >= 4
                    && (x.contains(y.as_str()) || y.contains(x.as_str())))
                || typo(x, y)
        })
    })
}

fn same_length(a: i64, b: i64) -> bool {
    a <= 0 || b <= 0 || (a - b).abs() <= 4000.max(a.min(b) * 3 / 100)
}

#[derive(Clone, Debug)]
pub struct TrackVersion {
    pub track: Track,
    pub service_id: String,
    pub kbps: u32,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct MatchGroup {
    pub versions: Vec<TrackVersion>,
    pub best: TrackVersion,
    pub services: Vec<String>,
    pub score: f64,
    pub original: bool,
}

fn standard_kbps(k: u32) -> u32 {
    [96u32, 128, 160, 192, 224, 256, 320]
        .into_iter()
        .min_by_key(|&s| s.abs_diff(k))
        .unwrap_or(k)
}

fn service_rank(service_id: &str) -> i32 {
    let pref = preferred_service();
    if service_id == pref {
        return -1;
    }
    match service_id {
        "ynd" => 0,
        "ytm" | "spotify" => 1,
        "vk" => 2,
        "sc" => 4,
        _ => 3,
    }
}

fn is_official(v: &TrackVersion) -> bool {
    matches!(v.service_id.as_str(), "ynd" | "ytm" | "spotify")
        || (v.service_id == "vk" && v.track.album_id.is_some())
}

pub fn track_quality(track: &Track, ynd_plus: bool, vk_measured: Option<u32>) -> Option<TrackVersion> {
    if track.is_partial() || track.sources.is_empty() {
        return None;
    }
    let sid = track.service_id.clone();
    if sid == "ynd" {
        return Some(if ynd_plus {
            TrackVersion { track: track.clone(), service_id: sid, kbps: 1411, label: "FLAC".into() }
        } else {
            TrackVersion { track: track.clone(), service_id: sid, kbps: 192, label: "MP3 192".into() }
        });
    }
    if sid == "spotify" {
        return Some(TrackVersion { track: track.clone(), service_id: sid, kbps: 160, label: "Spotify".into() });
    }
    if sid == "vk" {
        return Some(if let Some(k) = vk_measured {
            TrackVersion { track: track.clone(), service_id: sid, kbps: k, label: format!("MP3 {}", standard_kbps(k)) }
        } else {
            TrackVersion { track: track.clone(), service_id: sid, kbps: 200, label: "MP3".into() }
        });
    }
    let src = track
        .sources
        .iter()
        .max_by_key(|s| (s.tier, s.bitrate_kbps))?;
    let kbps = match src.tier {
        QualityTier::HiRes => 2300,
        QualityTier::Lossless => 1411,
        _ => if src.bitrate_kbps > 0 { src.bitrate_kbps } else { 128 },
    };
    let mut ext = src.ext.to_uppercase();
    if ext == "M4A" {
        ext = "AAC".into();
    }
    let label = if kbps >= 1411 { ext } else { format!("{ext} {kbps}") };
    Some(TrackVersion {
        track: track.clone(),
        service_id: sid,
        kbps,
        label,
    })
}

#[derive(Clone)]
struct MatchItem {
    v: Option<TrackVersion>,
    core: String,
    tags: HashSet<&'static str>,
    artists: HashSet<String>,
    duration_ms: i64,
}

impl MatchItem {
    fn from_parts(v: Option<TrackVersion>, title: &str, version: Option<&str>, artist_names: &[String], duration_ms: i64) -> Self {
        let full = match version {
            Some(ver) if !ver.is_empty() => format!("{title} {ver}"),
            _ => title.to_string(),
        };
        Self {
            v,
            core: core_title(&full, artist_names),
            tags: tags(&full),
            artists: artist_set(artist_names),
            duration_ms,
        }
    }

    fn same_track(&self, other: &Self) -> bool {
        self.core == other.core
            && self.tags == other.tags
            && same_artists(&self.artists, &other.artists)
            && same_length(self.duration_ms, other.duration_ms)
    }
}

pub fn authors_hint(query: &str, refs: &[RefTrack]) -> Vec<(String, Option<String>)> {
    let q = norm(query);
    if q.len() < 2 {
        return Vec::new();
    }
    let q_tokens: HashSet<&str> = q.split(' ').collect();
    let q_tags = tags(query);
    let mut songs: Vec<&RefTrack> = refs
        .iter()
        .filter(|r| {
            let c = core_title(&r.title, &r.artists);
            (c == q || (q.len() >= 3 && c.starts_with(&format!("{q} "))))
                && tags(&r.title).difference(&q_tags).next().is_none()
        })
        .collect();
    if songs.iter().any(|r| {
        artist_set(&r.artists)
            .iter()
            .any(|a| a.split(' ').all(|w| q_tokens.contains(w)))
    }) {
        return Vec::new();
    }
    songs.sort_by_key(|r| r.rank);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in songs {
        let key = artist_set(&r.artists).into_iter().min().unwrap_or_default();
        if seen.insert(key) {
            out.push((r.artists.join(", "), r.picture.clone()));
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

pub fn likely_author(query: &str, refs: &[RefTrack]) -> Option<String> {
    authors_hint(query, refs).into_iter().next().map(|(n, _)| n)
}

pub fn missing_original(query: &str, refs: &[RefTrack], groups: &[MatchGroup]) -> Option<RefTrack> {
    let q: HashSet<String> = tokens(query).into_iter().collect();
    let q_tags = tags(query);
    let has_authors = !authors_hint(query, refs).is_empty();
    let mut sorted: Vec<&RefTrack> = refs.iter().collect();
    sorted.sort_by_key(|r| r.rank);
    let want = sorted.into_iter().find(|r| {
        let c_tokens: Vec<String> = core_title(&r.title, &r.artists)
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect();
        !c_tokens.is_empty()
            && tags(&r.title) == q_tags
            && c_tokens.iter().all(|w| q.contains(w))
            && (has_authors
                || {
                    let a = artist_set(&r.artists);
                    a.is_empty() || a.iter().any(|x| x.split(' ').all(|w| q.contains(w)))
                })
    })?;
    let w = MatchItem::from_parts(None, &want.title, None, &want.artists, want.duration_ms);
    let present = groups.iter().any(|g| {
        g.versions.iter().any(|v| {
            let cand = MatchItem::from_parts(
                None,
                &v.track.title,
                v.track.subtitle.as_deref(),
                &v.track.artist_names,
                v.track.duration_ms,
            );
            w.same_track(&cand)
        })
    });
    if present { None } else { Some(want.clone()) }
}

pub fn group_tracks(
    query: &str,
    found: &[Track],
    refs: &[RefTrack],
    ynd_plus: bool,
    vk_kbps: &dyn Fn(&str) -> Option<u32>,
) -> Vec<MatchGroup> {
    let items: Vec<MatchItem> = found
        .iter()
        .filter_map(|t| {
            let v = track_quality(t, ynd_plus, if t.service_id == "vk" { vk_kbps(&t.id) } else { None })?;
            Some(MatchItem::from_parts(
                Some(v),
                &t.title,
                t.subtitle.as_deref(),
                &t.artist_names,
                t.duration_ms,
            ))
        })
        .collect();
    let reference: Vec<MatchItem> = refs
        .iter()
        .map(|r| MatchItem::from_parts(None, &r.title, None, &r.artists, r.duration_ms))
        .collect();
    let ref_of = |x: &MatchItem| reference.iter().position(|r| r.same_track(x));

    let mut buckets: Vec<Vec<MatchItem>> = Vec::new();
    for it in items {
        let r_idx = ref_of(&it);
        if let Some(home) = buckets.iter_mut().find(|b| {
            let first = &b[0];
            if let Some(ri) = r_idx {
                ref_of(first) == Some(ri) || first.same_track(&it)
            } else {
                first.same_track(&it)
            }
        }) {
            home.push(it);
        } else {
            buckets.push(vec![it]);
        }
    }

    let dedup: Vec<Vec<MatchItem>> = buckets
        .into_iter()
        .map(|b| {
            let mut by_svc: HashMap<String, MatchItem> = HashMap::new();
            for it in b {
                let sid = it.v.as_ref().unwrap().service_id.clone();
                let kbps = it.v.as_ref().unwrap().kbps;
                match by_svc.get(&sid) {
                    Some(cur) if cur.v.as_ref().unwrap().kbps >= kbps => {}
                    _ => {
                        by_svc.insert(sid, it);
                    }
                }
            }
            let mut vals: Vec<MatchItem> = by_svc.into_values().collect();
            vals.sort_by(|a, b| {
                let va = a.v.as_ref().unwrap();
                let vb = b.v.as_ref().unwrap();
                vb.kbps
                    .cmp(&va.kbps)
                    .then_with(|| service_rank(&va.service_id).cmp(&service_rank(&vb.service_id)))
                    .then_with(|| va.service_id.cmp(&vb.service_id))
                    .then_with(|| va.track.media_id.cmp(&vb.track.media_id))
            });
            vals
        })
        .collect();

    let is_orig = |b: &[MatchItem]| {
        b.iter()
            .any(|it| reference.iter().any(|r| r.same_track(it)))
    };
    let q_tok = tokens(query);
    let q_set: HashSet<String> = q_tok.iter().cloned().collect();
    let q_tags = tags(query);

    let wanted: Vec<&RefTrack> = refs
        .iter()
        .filter(|r| {
            tags(&r.title) == q_tags
                && core_title(&r.title, &r.artists)
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .all(|w| q_set.contains(w))
        })
        .collect();
    let named: Vec<&RefTrack> = wanted
        .iter()
        .copied()
        .filter(|r| {
            artist_set(&r.artists)
                .iter()
                .any(|a| a.split(' ').all(|w| q_set.contains(w)))
        })
        .collect();
    let pool = if named.is_empty() { wanted } else { named };
    let canonical: Vec<MatchItem> = pool
        .iter()
        .filter(|r| {
            let min_r = pool
                .iter()
                .filter(|x| x.source == r.source)
                .map(|x| x.rank)
                .min()
                .unwrap_or(0);
            r.rank == min_r
        })
        .map(|r| MatchItem::from_parts(None, &r.title, None, &r.artists, r.duration_ms))
        .collect();
    let canonical_artists: HashSet<String> = canonical
        .iter()
        .flat_map(|c| c.artists.iter().cloned())
        .collect();
    let is_canonical = |b: &[MatchItem]| {
        b.iter()
            .any(|it| canonical.iter().any(|c| c.same_track(it)))
    };
    let popularity = |b: &[MatchItem]| -> f64 {
        reference
            .iter()
            .enumerate()
            .filter(|(_, r)| b.iter().any(|it| r.same_track(it)))
            .map(|(i, _)| refs[i].rank)
            .min()
            .map(|rk| 0.4 * (1.0 - (rk.min(8) as f64) / 8.0))
            .unwrap_or(0.0)
    };
    let contradicts = |b: &[MatchItem]| {
        !is_orig(b)
            && reference.iter().any(|r| {
                r.core == b[0].core && r.tags == b[0].tags && same_artists(&r.artists, &b[0].artists)
            })
    };
    let confirmed = |b: &[MatchItem]| {
        if is_orig(b) {
            return true;
        }
        if contradicts(b) {
            return false;
        }
        let svcs: HashSet<&str> = b.iter().map(|i| i.v.as_ref().unwrap().service_id.as_str()).collect();
        b.iter().any(|i| is_official(i.v.as_ref().unwrap())) || svcs.len() > 1
    };

    let hit = |tok: &str, pool: &[String]| -> bool {
        pool.iter().any(|p| {
            p == tok
                || (tok.chars().count() >= 3 && p.starts_with(tok))
                || (p.chars().count() >= 3 && tok.starts_with(p.as_str()))
        })
    };
    let artist_share = |arts: &HashSet<String>| -> f64 {
        if q_tok.is_empty() {
            return 0.0;
        }
        let words: Vec<String> = arts
            .iter()
            .flat_map(|a| a.split(' ').map(str::to_string))
            .collect();
        q_tok.iter().filter(|t| hit(t, &words)).count() as f64 / q_tok.len() as f64
    };

    let mut share_pool: Vec<HashSet<String>> = reference.iter().map(|r| r.artists.clone()).collect();
    for b in dedup.iter().filter(|b| confirmed(b)) {
        share_pool.push(b.iter().flat_map(|i| i.artists.iter().cloned()).collect());
    }
    if share_pool.is_empty() {
        for b in &dedup {
            share_pool.push(b.iter().flat_map(|i| i.artists.iter().cloned()).collect());
        }
    }
    let top_artist_share = share_pool
        .iter()
        .map(artist_share)
        .fold(0.0f64, f64::max);
    let any_confirmed = dedup.iter().any(|b| confirmed(b));

    let mut groups: Vec<MatchGroup> = dedup
        .iter()
        .enumerate()
        .map(|(bi, b)| {
            let h = &b[0];
            let t = &h.v.as_ref().unwrap().track;
            let cand = tokens(&format!(
                "{} {} {}",
                t.artist_names.join(" "),
                t.title,
                t.subtitle.as_deref().unwrap_or("")
            ));
            let coverage = if q_tok.is_empty() {
                0.0
            } else {
                q_tok.iter().filter(|tok| hit(tok, &cand)).count() as f64 / q_tok.len() as f64
            };
            let b_arts: HashSet<String> = b.iter().flat_map(|i| i.artists.iter().cloned()).collect();
            let other_artist = if top_artist_share > 0.0 && artist_share(&b_arts) < top_artist_share * 0.75 {
                0.5
            } else {
                0.0
            };
            let title_words: Vec<String> = h
                .core
                .split(' ')
                .filter(|w| !w.is_empty())
                .map(str::to_string)
                .collect();
            let precision = if title_words.is_empty() {
                0.0
            } else {
                title_words
                    .iter()
                    .filter(|w| q_tok.is_empty() || hit(w, &q_tok))
                    .count() as f64
                    / title_words.len() as f64
            };
            let wrong_ver = (h.tags.difference(&q_tags).count() + q_tags.difference(&h.tags).count()) as f64 * 0.45;
            let mut services: Vec<String> = Vec::new();
            for it in b {
                let s = &it.v.as_ref().unwrap().service_id;
                if !services.contains(s) {
                    services.push(s.clone());
                }
            }
            let orig = is_orig(b);
            let ok = confirmed(b);
            let support = (services.len().saturating_sub(1)) as f64 * 0.15
                + if orig { 0.6 + popularity(b) } else { 0.0 }
                + if !contradicts(b) && b.iter().any(|i| is_official(i.v.as_ref().unwrap())) {
                    0.2
                } else {
                    0.0
                };
            let fake = !ok
                && (contradicts(b)
                    || dedup.iter().enumerate().any(|(oi, ob)| {
                        oi != bi
                            && confirmed(ob)
                            && ob[0].core == h.core
                            && ob[0].tags == h.tags
                            && same_artists(&ob[0].artists, &h.artists)
                    }));
            let unverified = !ok && any_confirmed;
            let not_canonical = if canonical_artists.is_empty() {
                0.0
            } else if !same_artists(&h.artists, &canonical_artists) {
                0.4
            } else if h.artists.iter().any(|a| {
                let single: HashSet<String> = [a.clone()].into_iter().collect();
                !same_artists(&single, &canonical_artists)
                    && !a.split(' ').all(|w| q_set.contains(w))
            }) {
                0.3
            } else {
                0.0
            };
            let score = coverage + precision * 0.4 + support
                - wrong_ver
                - other_artist
                - not_canonical
                - if fake { 0.6 } else { 0.0 }
                - if unverified { 0.15 } else { 0.0 }
                + if is_canonical(b) { 0.3 } else { 0.0 };

            let versions: Vec<TrackVersion> = b.iter().filter_map(|i| i.v.clone()).collect();
            let best = versions
                .iter()
                .max_by_key(|v| (v.kbps, -service_rank(&v.service_id)))
                .cloned()
                .unwrap();
            MatchGroup {
                versions,
                best,
                services,
                score,
                original: is_canonical(b) && h.tags == q_tags,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.best.kbps.cmp(&a.best.kbps))
            .then_with(|| a.best.track.media_id.cmp(&b.best.track.media_id))
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{AudioSource, StreamContainer};

    #[test]
    fn norm_and_tags_match_kotlin() {
        assert_eq!(norm("Daft Punk - One More Time (Official Audio)"), "daft punk one more time");
        assert!(tags("Song (Sped Up)").contains("speed"));
        assert!(tags("Song (Radio Edit)").is_empty());
        assert!(typo("alan walker", "allan walker"));
    }

    #[test]
    fn group_tracks_service_order_is_deterministic() {
        let mk = |sid: &str, kbps: u32, ext: &str| Track {
            id: format!("id_{sid}"),
            service_id: sid.to_string(),
            media_id: format!("{sid}_id_{sid}"),
            node_path: format!("{sid}/track-1"),
            title: "Around the World".to_string(),
            subtitle: None,
            artist_ids: vec![],
            artist_names: vec!["Daft Punk".to_string()],
            duration_ms: 210_000,
            sources: vec![AudioSource::new("s", None, ext, kbps, StreamContainer::Progressive)],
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
        let found = vec![
            mk("vk", 320, "mp3"),
            mk("ytm", 256, "m4a"),
            mk("ynd", 1411, "flac"),
        ];
        let first = group_tracks("daft punk around the world", &found, &[], true, &|_| Some(320));
        assert_eq!(first.len(), 1);
        let expected_services = first[0].services.clone();
        let expected_best = first[0].best.service_id.clone();
        for _ in 0..25 {
            let cur = group_tracks("daft punk around the world", &found, &[], true, &|_| Some(320));
            assert_eq!(cur[0].services, expected_services);
            assert_eq!(cur[0].best.service_id, expected_best);
        }
    }
}
