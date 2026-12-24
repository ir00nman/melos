use crate::core::{atomic_write_bytes, now_ms, sha_hex, PageCache, HTTP_STATELESS, PATHS, RUNTIME};
use crate::ui::theme::lerp_c;
use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
static IMAGE_FETCH_SEM: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(10));

struct DecodedEntry {
    key: String,
    image: Option<ColorImage>,
    palette: Option<Vec<Color32>>,
}

static WRITES: AtomicUsize = AtomicUsize::new(0);

pub struct ImageCache {
    textures: HashMap<String, TextureHandle>,
    lru: VecDeque<String>,
    failed_at: HashMap<String, i64>,
    palettes: HashMap<String, Vec<Color32>>,
    palette_lru: VecDeque<String>,
    in_flight: HashSet<String>,
    ready: Arc<Mutex<Vec<DecodedEntry>>>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self {
            textures: HashMap::new(),
            lru: VecDeque::new(),
            failed_at: HashMap::new(),
            palettes: HashMap::new(),
            palette_lru: VecDeque::new(),
            in_flight: HashSet::new(),
            ready: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn poll(&mut self, ctx: &Context) -> bool {
        let items: Vec<DecodedEntry> = {
            let mut g = self.ready.lock();
            if g.is_empty() {
                return false;
            }
            std::mem::take(&mut *g)
        };
        let now = now_ms();
        for item in items {
            self.in_flight.remove(&item.key);
            if let Some(pal) = item.palette {
                let url = item
                    .key
                    .rsplit_once('@')
                    .map(|(u, _)| u)
                    .unwrap_or(&item.key)
                    .to_string();
                let existed = self.palettes.insert(url.clone(), pal).is_some();
                if !existed {
                    self.palette_lru.push_back(url);
                    while self.palette_lru.len() > 256 {
                        if let Some(old) = self.palette_lru.pop_front() {
                            self.palettes.remove(&old);
                        }
                    }
                }
            }
            if let Some(img) = item.image {
                self.failed_at.remove(&item.key);
                let handle = ctx.load_texture(&item.key, img, TextureOptions::LINEAR);
                let existed = self.textures.insert(item.key.clone(), handle).is_some();
                if !existed {
                    self.lru.push_back(item.key);
                    while self.lru.len() > 256 {
                        if let Some(old) = self.lru.pop_front() {
                            self.textures.remove(&old);
                        }
                    }
                }
            } else {
                // Повторная попытка загрузки обложки через 15 секунд (вместо вечного кэша ошибки)
                self.failed_at.insert(item.key, now);
                if self.failed_at.len() > 256 {
                    self.failed_at.retain(|_, &mut t| now - t < 15_000);
                }
            }
        }
        true
    }

    pub fn get_cover(&mut self, ctx: &Context, url: &str, max_px: u32) -> Option<TextureHandle> {
        let bucket = if max_px <= 96 {
            96
        } else if max_px <= 256 {
            256
        } else {
            512
        };
        let key = format!("{url}@{bucket}");
        if let Some(tex) = self.textures.get(&key) {
            if self.lru.back().map(String::as_str) != Some(key.as_str()) {
                if let Some(pos) = self.lru.iter().position(|k| k == &key) {
                    if let Some(k) = self.lru.remove(pos) {
                        self.lru.push_back(k);
                    }
                }
            }
            return Some(tex.clone());
        }
        if let Some(&t) = self.failed_at.get(&key) {
            if now_ms() - t < 15_000 {
                return None;
            }
            self.failed_at.remove(&key);
        }
        if self.in_flight.insert(key.clone()) {
            let url_s = url.to_string();
            let ready = self.ready.clone();
            let ctx_c = ctx.clone();
            let want_meta = bucket >= 240 && !self.palettes.contains_key(url);
            RUNTIME.spawn(async move {
                let bytes = fetch_bytes(&url_s).await;
                let key_err = key.clone();
                let entry = tokio::task::spawn_blocking(move || {
                    let Some(b) = bytes else {
                        return DecodedEntry {
                            key,
                            image: None,
                            palette: None,
                        };
                    };
                    decode_cover(&key, &b, bucket, want_meta)
                })
                .await
                .unwrap_or(DecodedEntry {
                    key: key_err,
                    image: None,
                    palette: None,
                });
                ready.lock().push(entry);
                ctx_c.request_repaint();
            });
        }
        None
    }

    pub fn request_palette(&mut self, ctx: &Context, url: &str) {
        if self.palettes.contains_key(url) {
            return;
        }
        let _ = self.get_cover(ctx, url, 240);
    }

    pub fn palette_of(&self, url: &str) -> Option<&Vec<Color32>> {
        self.palettes.get(url)
    }

    pub fn is_palette_failed(&self, url: &str) -> bool {
        let key256 = format!("{url}@256");
        let key512 = format!("{url}@512");
        self.failed_at.contains_key(&key256) || self.failed_at.contains_key(&key512)
    }

    /// Загружает картинку без квадратной обрезки (например, широкую капчу VK).
    pub fn get_raw(&mut self, ctx: &Context, url: &str) -> Option<TextureHandle> {
        let key = format!("{url}@raw");
        if let Some(tex) = self.textures.get(&key) {
            return Some(tex.clone());
        }
        if let Some(&t) = self.failed_at.get(&key) {
            if now_ms() - t < 15_000 {
                return None;
            }
            self.failed_at.remove(&key);
        }
        if self.in_flight.insert(key.clone()) {
            let url_s = url.to_string();
            let ready = self.ready.clone();
            let ctx_c = ctx.clone();
            RUNTIME.spawn(async move {
                let bytes = fetch_bytes(&url_s).await;
                let key_err = key.clone();
                let entry = tokio::task::spawn_blocking(move || {
                    let Some(b) = bytes else {
                        return DecodedEntry { key, image: None, palette: None };
                    };
                    let Ok(dyn_img) = image::load_from_memory(&b) else {
                        return DecodedEntry { key, image: None, palette: None };
                    };
                    let (w, h) = (dyn_img.width(), dyn_img.height());
                    if w == 0 || h == 0 {
                        return DecodedEntry { key, image: None, palette: None };
                    }
                    let clamped = if w > 2048 || h > 2048 {
                        dyn_img.resize(2048, 2048, FilterType::Triangle)
                    } else {
                        dyn_img
                    };
                    let rgba = clamped.to_rgba8();
                    let img = ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    DecodedEntry { key, image: Some(img), palette: None }
                })
                .await
                .unwrap_or(DecodedEntry { key: key_err, image: None, palette: None });
                ready.lock().push(entry);
                ctx_c.request_repaint();
            });
        }
        None
    }
}

async fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    use futures_util::StreamExt;

    if let Some(path_str) = url.strip_prefix("file://") {
        let p = url::Url::parse(url)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .unwrap_or_else(|| std::path::PathBuf::from(path_str));
        return tokio::task::spawn_blocking(move || {
            let meta = fs::metadata(&p).ok()?;
            if meta.len() == 0 || meta.len() as usize > MAX_IMAGE_BYTES {
                return None;
            }
            fs::read(&p).ok()
        })
        .await
        .ok()
        .flatten();
    }
    let disk = PATHS.covers_dir().join(sha_hex(url));
    let disk_read = disk.clone();
    if let Ok(Some(b)) = tokio::task::spawn_blocking(move || {
        if disk_read.is_file() {
            if let Ok(b) = fs::read(&disk_read) {
                if !b.is_empty() && b.len() <= MAX_IMAGE_BYTES {
                    return Some(b);
                }
            }
        }
        None
    })
    .await
    {
        return Some(b);
    }
    if crate::core::NetStatus::is_offline() {
        return None;
    }
    let _permit = IMAGE_FETCH_SEM.acquire().await.ok()?;
    let resp = HTTP_STATELESS
        .get(url)
        .timeout(std::time::Duration::from_secs(12))
        .header("User-Agent", "Mozilla/5.0 Melos")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp
        .content_length()
        .is_some_and(|n| n as usize > MAX_IMAGE_BYTES)
    {
        return None;
    }
    let cap = resp
        .content_length()
        .unwrap_or(0)
        .min(MAX_IMAGE_BYTES as u64) as usize;
    let mut bytes = Vec::with_capacity(cap);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let b = chunk.ok()?;
        if bytes.len().saturating_add(b.len()) > MAX_IMAGE_BYTES {
            return None;
        }
        bytes.extend_from_slice(&b);
    }
    if !bytes.is_empty() {
        let to_save = bytes.clone();
        let do_trim = WRITES.fetch_add(1, Ordering::Relaxed).is_multiple_of(40);
        let _ = tokio::task::spawn_blocking(move || {
            let _ = atomic_write_bytes(&disk, &to_save);
            if do_trim {
                PageCache::trim();
            }
        })
        .await;
    }
    Some(bytes)
}

fn decode_cover(key: &str, bytes: &[u8], max_px: u32, with_meta: bool) -> DecodedEntry {
    let Ok(dyn_img) = image::load_from_memory(bytes) else {
        return DecodedEntry {
            key: key.to_string(),
            image: None,
            palette: None,
        };
    };
    let (w, h) = (dyn_img.width(), dyn_img.height());
    if w == 0 || h == 0 {
        return DecodedEntry {
            key: key.to_string(),
            image: None,
            palette: None,
        };
    }
    // Center-crop square for consistent cover display
    let side = w.min(h);
    let cropped = dyn_img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let resized = if side > max_px {
        cropped.resize_exact(max_px, max_px, FilterType::Triangle)
    } else {
        cropped.clone()
    };
    let rgba = resized.to_rgba8();
    let img = ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );

    let palette = if with_meta {
        let small = cropped.resize_exact(32, 32, FilterType::Triangle).to_rgba8();
        let mut pixels = Vec::with_capacity(32 * 32);
        for px in small.pixels() {
            pixels.push(Color32::from_rgb(px[0], px[1], px[2]));
        }
        Some(extract_palette(&pixels))
    } else {
        None
    };

    DecodedEntry {
        key: key.to_string(),
        image: Some(img),
        palette,
    }
}

/// 24-hue bucket palette extractor: строго фильтрует серые/почти белые/почти чёрные пиксели
/// и не подмешивает искусственные неоновые оттенки на монохромные обложки.
fn extract_palette(px: &[Color32]) -> Vec<Color32> {
    let mut buckets = [0.0f32; 24];
    let mut sum_r = [0.0f32; 24];
    let mut sum_g = [0.0f32; 24];
    let mut sum_b = [0.0f32; 24];
    let mut chromatic_px = 0usize;
    for &c in px {
        let r = c.r() as f32 / 255.0;
        let g = c.g() as f32 / 255.0;
        let b = c.b() as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let chroma = max - min;
        let l = (max + min) * 0.5;
        let sat = if max <= 0.0 { 0.0 } else { chroma / max };
        if chroma < 0.14 || sat < 0.24 || !(0.12..=0.86).contains(&l) {
            continue;
        }
        chromatic_px += 1;
        let d = chroma.max(1e-6);
        let hue = if (max - r).abs() < 1e-6 {
            (((g - b) / d) + 6.0) % 6.0
        } else if (max - g).abs() < 1e-6 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        } / 6.0;
        let k = ((hue * 24.0) as usize).min(23);
        let mid = (1.0 - (2.0 * l - 1.0).powi(2)).max(0.10);
        let w = sat * sat * chroma * mid;
        buckets[k] += w;
        sum_r[k] += r * w;
        sum_g[k] += g * w;
        sum_b[k] += b * w;
    }
    if chromatic_px < 24 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..24).collect();
    order.sort_by(|&a, &b| buckets[b].partial_cmp(&buckets[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut picked: Vec<usize> = Vec::new();
    for k in order {
        if buckets[k] < 1.8 || picked.len() == 3 {
            break;
        }
        if picked.iter().all(|&p| {
            let d = p.abs_diff(k);
            d.min(24 - d) >= 3
        }) {
            picked.push(k);
        }
    }
    let mut colors: Vec<Color32> = picked
        .into_iter()
        .map(|k| {
            Color32::from_rgb(
                ((sum_r[k] / buckets[k]).clamp(0.0, 1.0) * 255.0) as u8,
                ((sum_g[k] / buckets[k]).clamp(0.0, 1.0) * 255.0) as u8,
                ((sum_b[k] / buckets[k]).clamp(0.0, 1.0) * 255.0) as u8,
            )
        })
        .collect();
    if colors.is_empty() {
        return colors;
    }
    // Если на обложке один чистый цвет — строим родственные оттенки по её же тону (±24°)
    let first = colors[0];
    let shift_hue = |c: Color32, deg: f32| -> Color32 {
        let r = c.r() as f32 / 255.0;
        let g = c.g() as f32 / 255.0;
        let b = c.b() as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        if d < 1e-4 {
            return c;
        }
        let l = (max + min) * 0.5;
        let s = if l > 0.5 {
            d / (2.0 - max - min).max(1e-6)
        } else {
            d / (max + min).max(1e-6)
        };
        let mut h = if (max - r).abs() < 1e-6 {
            ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
        } else if (max - g).abs() < 1e-6 {
            ((b - r) / d + 2.0) / 6.0
        } else {
            ((r - g) / d + 4.0) / 6.0
        };
        h = (h + deg / 360.0).rem_euclid(1.0);
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p_val = 2.0 * l - q;
        let h2r = |t0: f32| -> f32 {
            let t = t0.rem_euclid(1.0);
            if t < 1.0 / 6.0 {
                p_val + (q - p_val) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p_val + (q - p_val) * (2.0 / 3.0 - t) * 6.0
            } else {
                p_val
            }
        };
        Color32::from_rgb(
            (h2r(h + 1.0 / 3.0).clamp(0.0, 1.0) * 255.0).round() as u8,
            (h2r(h).clamp(0.0, 1.0) * 255.0).round() as u8,
            (h2r(h - 1.0 / 3.0).clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    };
    let shifts = [24.0_f32, -24.0_f32];
    let mut idx = 0;
    while colors.len() < 3 {
        colors.push(lerp_c(first, shift_hue(first, shifts[idx % 2]), 0.72));
        idx += 1;
    }
    colors
}
