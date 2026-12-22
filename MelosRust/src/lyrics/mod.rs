use crate::core::model::{Lyrics, SyncedLine, Track};
use crate::core::PageCache;
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;

// Строго ASCII [0-9], иначе \d матчит юникодные цифры и срез байтов может запаниковать
static STAMP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[([0-9]{1,3}):([0-9]{2})(?:[.:]([0-9]{1,3}))?\]").unwrap());
static OFFSET_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\[offset:\s*([+-]?[0-9]+)\s*\]").unwrap());
static WORD_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"<[0-9]{1,3}:[0-9]{2}(?:[.:][0-9]{1,3})?>").unwrap());
static CLEAN_BRACKETS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s*[\[(].*?[\])]").unwrap());
static CLEAN_FEAT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\b.*$").unwrap());

pub fn looks_like_lrc(text: &str) -> bool {
    text.lines().take(30).filter(|l| STAMP_RE.is_match(l)).count() >= 3
}

pub fn parse_lrc(text: &str, artist: &str, title: &str) -> Lyrics {
    let offset: i64 = OFFSET_RE
        .captures(text)
        .and_then(|c| c.get(1)?.as_str().parse::<i64>().ok())
        .unwrap_or(0)
        .clamp(-600_000, 600_000);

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
            let frac: String = cap
                .get(3)
                .map(|m| m.as_str().chars().take(3).collect())
                .unwrap_or_default();
            let ms: i64 = match frac.len() {
                0 => 0,
                1 => frac.parse::<i64>().unwrap_or(0) * 100,
                2 => frac.parse::<i64>().unwrap_or(0) * 10,
                _ => frac.parse::<i64>().unwrap_or(0),
            };
            // По спецификации LRC положительный [offset:+N] сдвигает строки РАНЬШЕ (−N мс)
            let base = mm
                .saturating_mul(60_000)
                .saturating_add(ss.saturating_mul(1000))
                .saturating_add(ms);
            let at = base.saturating_sub(offset).max(0);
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

    if crate::core::NetStatus::is_offline() {
        return None;
    }
    let mut found = fetch_lrclib(&[("track_name", title.as_str()), ("artist_name", artist.as_str())])
        .await
        .unwrap_or_default();
    let mut used_q_fallback = false;
    if found.is_empty() {
        let q = format!("{artist} {title}");
        found = fetch_lrclib(&[("q", q.as_str())]).await.unwrap_or_default();
        used_q_fallback = true;
    }
    if used_q_fallback {
        // Для свободного q-поиска требуем непустое совпадение названия и артиста
        let want_title = crate::search::norm(&title);
        let want_artist = crate::search::norm(&artist);
        found.retain(|o| {
            let ct = crate::search::norm(o.get("trackName").and_then(|v| v.as_str()).unwrap_or(""));
            let ca = crate::search::norm(o.get("artistName").and_then(|v| v.as_str()).unwrap_or(""));
            let title_ok = !want_title.is_empty()
                && !ct.is_empty()
                && (ct.contains(&want_title)
                    || want_title.contains(&ct)
                    || want_title
                        .split(' ')
                        .filter(|w| w.chars().count() >= 3)
                        .any(|w| ct.contains(w)));
            let artist_ok = want_artist.is_empty()
                || (!ca.is_empty() && (ca.contains(&want_artist) || want_artist.contains(&ca)));
            title_ok && artist_ok
        });
    }
    let sec = track.duration_ms / 1000;
    found.sort_by_key(|o| {
        let d = if sec > 0 {
            o.get("duration")
                .and_then(|v| v.as_f64())
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| (d.round() as i64 - sec).abs())
                .unwrap_or(99)
        } else {
            0
        };
        let has_synced = o
            .get("syncedLyrics")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let pen = if has_synced { 0 } else { 30 };
        d + pen
    });
    let best = found.into_iter().find(|o| {
        sec <= 0
            || o.get("duration")
                .and_then(|v| v.as_f64())
                .filter(|d| d.is_finite() && *d > 0.0)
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
    let resp = crate::core::HTTP_STATELESS
        .get("https://lrclib.net/api/search")
        .header("User-Agent", "Melos/1.0 (https://github.com/melos)")
        .timeout(std::time::Duration::from_secs(6))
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

fn read_local_file_lyrics(audio_path: &std::path::Path, artists: &str, title: &str) -> Option<Lyrics> {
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
            if let Ok(text) = std::fs::read_to_string(&lrc) {
                if !text.trim().is_empty() {
                    return Some(parse_lrc(&text, artists, title));
                }
            }
        }
    }
    if let Ok(tagged) = Probe::open(audio_path).and_then(|pr| pr.read()) {
        if let Some(text) = tagged
            .primary_tag()
            .or_else(|| tagged.first_tag())
            .and_then(|t| t.get_string(&ItemKey::Lyrics))
        {
            if !text.trim().is_empty() {
                if looks_like_lrc(text) {
                    return Some(parse_lrc(text, artists, title));
                }
                return Some(Lyrics::plain_only(text.to_string()));
            }
        }
    }
    None
}

pub async fn find_lyrics(track: &Track) -> Option<Lyrics> {
    let cache_key = format!("lyrics:{}", track.media_id);
    if let Some(cached) = PageCache::get_json::<Lyrics>(&cache_key) {
        return Some(cached);
    }
    // 0) Проверяем локальный .lrc и встроенный тег для скачанных треков (мгновенно и работает в офлайне)
    let mut best: Option<Lyrics> = None;
    if let Some(dl) = crate::download::DOWNLOAD_INDEX.get(&track.media_id) {
        let p = PathBuf::from(dl.path);
        let artists = track.artists_str();
        let title = track.title.clone();
        if let Ok(Some(local_lrc)) =
            tokio::task::spawn_blocking(move || read_local_file_lyrics(&p, &artists, &title)).await
        {
            if local_lrc.synced.is_some() {
                PageCache::put_json(&cache_key, &local_lrc);
                return Some(local_lrc);
            }
            best = Some(local_lrc);
        }
    }
    if crate::core::NetStatus::is_offline() && track.service_id != "local" {
        return best;
    }
    // 1) Try native service lyrics first
    if let Some(svc) = crate::services::SERVICES.by_id(&track.service_id) {
        if let Ok(Some(l)) = svc.get_lyrics(track).await {
            if l.synced.is_some() {
                PageCache::put_json(&cache_key, &l);
                return Some(l);
            }
            if best.is_none() {
                best = Some(l);
            }
        }
    }
    // 2) Fallback to LRCLIB (prefers synced lyrics)
    if !crate::core::NetStatus::is_offline() {
        if let Some(lrc) = search_lrclib(track).await {
            if lrc.synced.is_some() || best.is_none() {
                best = Some(lrc);
            }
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
        assert_eq!(lines[0].start_ms, 5400);
        assert_eq!(lines[0].text, "First line");
        assert_eq!(lines[1].start_ms, 10100);
        assert_eq!(lines[1].text, "Second line");
        assert_eq!(lines[2].start_ms, 61950);
        assert_eq!(lines[3].start_ms, 119900);
    }

    #[test]
    fn parse_lrc_handles_unicode_digits_without_panic_and_negative_offset() {
        // Арабско-индийские юникодные цифры (٠١:٢٣.٤٥٦) раньше вызывали панику на байтовом срезе frac[..3]
        let tricky = "[٠١:٢٣.٤٥٦]Unicode stamp\n[offset:-250]\n[00:02.5]Ascii line";
        let l = parse_lrc(tricky, "Artist", "Song");
        let lines = l.synced.expect("ascii line parsed");
        assert_eq!(lines.len(), 1);
        // [offset:-250] задерживает текст: 2500 - (-250) = 2750 мс
        assert_eq!(lines[0].start_ms, 2750);
        assert_eq!(lines[0].text, "Ascii line");
    }

    #[test]
    fn parse_lrc_handles_extreme_offsets_without_overflow_panic() {
        let extreme = "[offset:-9223372036854775808]\n[00:01.00]Start\n[999:59.999]End";
        let l = parse_lrc(extreme, "Artist", "Song");
        let lines = l.synced.expect("parsed");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].start_ms >= 0);

        let extreme_pos = "[offset:9223372036854775807]\n[00:01.00]Start";
        let l2 = parse_lrc(extreme_pos, "Artist", "Song");
        let lines2 = l2.synced.expect("parsed");
        assert_eq!(lines2.len(), 1);
        assert_eq!(lines2[0].start_ms, 0);
    }
}
