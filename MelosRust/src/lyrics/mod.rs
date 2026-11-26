use crate::core::model::{Lyrics, SyncedLine, Track};
use crate::core::{PageCache, HTTP};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

static STAMP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]").unwrap());
static OFFSET_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\[offset:\s*([+-]?\d+)\s*\]").unwrap());
static WORD_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"<\d{1,3}:\d{2}(?:[.:]\d{1,3})?>").unwrap());
static CLEAN_BRACKETS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s*[\[(].*?[\])]").unwrap());
static CLEAN_FEAT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\s+(?:feat|ft)\..*$").unwrap());

pub fn looks_like_lrc(text: &str) -> bool {
    text.lines().take(30).filter(|l| STAMP_RE.is_match(l)).count() >= 3
}

pub fn parse_lrc(text: &str, artist: &str, title: &str) -> Lyrics {
    let offset: i64 = OFFSET_RE
        .captures(text)
        .and_then(|c| c.get(1)?.as_str().parse::<i64>().ok())
        .unwrap_or(0);

    let mut lines: Vec<SyncedLine> = Vec::new();
    for raw in text.lines() {
        let stamps: Vec<_> = STAMP_RE.captures_iter(raw).collect();
        if stamps.is_empty() {
            continue;
        }
        let without_stamps = STAMP_RE.replace_all(raw, "");
        let words = WORD_TAG_RE.replace_all(&without_stamps, "").trim().to_string();
        for cap in stamps {
            let mm: i64 = cap.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let ss: i64 = cap.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let frac = cap.get(3).map(|m| m.as_str()).unwrap_or("");
            let ms: i64 = match frac.len() {
                0 => 0,
                1 => frac.parse::<i64>().unwrap_or(0) * 100,
                2 => frac.parse::<i64>().unwrap_or(0) * 10,
                _ => frac[..3].parse::<i64>().unwrap_or(0),
            };
            let at = (mm * 60_000 + ss * 1000 + ms + offset).max(0);
            lines.push(SyncedLine {
                start_ms: at,
                text: words.clone(),
            });
        }
    }
    lines.sort_by_key(|l| l.start_ms);
    if lines.is_empty() {
        return Lyrics::plain_only(text.to_string());
    }
    let plain = lines
        .iter()
        .filter(|l| !l.text.trim().is_empty())
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Lyrics {
        plain,
        synced: Some(lines),
        artist: artist.to_string(),
        title: title.to_string(),
    }
}

pub async fn search_lrclib(track: &Track) -> Option<Lyrics> {
    let title = CLEAN_FEAT_RE
        .replace(&CLEAN_BRACKETS_RE.replace_all(&track.title, ""), "")
        .trim()
        .to_string();
    let artist = track
        .artist_names
        .first()
        .map(|s| s.as_str())
        .unwrap_or("")
        .split([',', '&'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    let mut found = fetch_lrclib(&[("track_name", title.as_str()), ("artist_name", artist.as_str())])
        .await
        .unwrap_or_default();
    if found.is_empty() {
        let q = format!("{artist} {title}");
        found = fetch_lrclib(&[("q", q.as_str())]).await.unwrap_or_default();
    }
    let sec = track.duration_ms / 1000;
    found.sort_by_key(|o| {
        let d = o
            .get("duration")
            .and_then(|v| v.as_f64())
            .map(|d| (d.round() as i64 - sec).abs())
            .unwrap_or(99);
        let pen = if o.get("syncedLyrics").and_then(|v| v.as_str()).is_none() {
            30
        } else {
            0
        };
        d + pen
    });
    let best = found.into_iter().find(|o| {
        sec == 0
            || o.get("duration")
                .and_then(|v| v.as_f64())
                .map(|d| (d.round() as i64 - sec).abs() <= 4)
                .unwrap_or(false)
    })?;
    if let Some(sync) = best
        .get("syncedLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(parse_lrc(sync, &track.artists_str(), &track.title));
    }
    best.get("plainLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|p| Lyrics::plain_only(p.to_string()))
}

async fn fetch_lrclib(params: &[(&str, &str)]) -> Option<Vec<serde_json::Map<String, Value>>> {
    let resp = HTTP
        .get("https://lrclib.net/api/search")
        .header("User-Agent", "Melos/1.0 (https://github.com/melos)")
        .query(params)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let arr = resp.json::<Value>().await.ok()?.as_array()?.clone();
    Some(
        arr.into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect(),
    )
}

pub async fn find_lyrics(track: &Track) -> Option<Lyrics> {
    let cache_key = format!("lyrics:{}", track.media_id);
    if let Some(cached) = PageCache::get_json::<Lyrics>(&cache_key) {
        return Some(cached);
    }
    // 1) Try native service lyrics first
    let mut best: Option<Lyrics> = None;
    if let Some(svc) = crate::services::SERVICES.by_id(&track.service_id) {
        if let Ok(Some(l)) = svc.get_lyrics(track).await {
            if l.synced.is_some() {
                PageCache::put_json(&cache_key, &l);
                return Some(l);
            }
            best = Some(l);
        }
    }
    // 2) Fallback to LRCLIB (prefers synced lyrics)
    if let Some(lrc) = search_lrclib(track).await {
        if lrc.synced.is_some() || best.is_none() {
            best = Some(lrc);
        }
    }
    if let Some(ref l) = best {
        PageCache::put_json(&cache_key, l);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_parses_timestamps_and_offset() {
        let raw = "[offset:100]\n[00:05.50]First line\n[00:10.2]Second <00:10.5>line\n[01:02.05][02:00.00]Chorus";
        assert!(looks_like_lrc(raw));
        let l = parse_lrc(raw, "Artist", "Song");
        let lines = l.synced.expect("synced");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].start_ms, 5600);
        assert_eq!(lines[0].text, "First line");
        assert_eq!(lines[1].start_ms, 10300);
        assert_eq!(lines[1].text, "Second line");
        assert_eq!(lines[2].start_ms, 62150);
        assert_eq!(lines[3].start_ms, 120100);
    }
}
