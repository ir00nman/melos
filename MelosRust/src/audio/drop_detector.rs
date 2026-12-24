use crate::audio::track_analysis::{SPEC_BANDS, SPEC_MS, SPEC_OFFSET_MS};
use once_cell::sync::Lazy;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct LyricTiming {
    pub ms: i64,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct DropResult {
    pub drops: Vec<i64>,
    pub drop_ends: Vec<i64>,
    pub builds: Vec<i64>,
    pub strength: Vec<f32>,
}

const THRESHOLD: f64 = 0.36;
const MIN_THRESHOLD: f64 = 0.30;
const LYRIC_PRIOR_CAP: f64 = 0.12;
const W_BASS: f64 = 0.24;
const W_CONTRAST: f64 = 0.20;
const W_VOCAL: f64 = 0.05;
const W_DENSITY: f64 = 0.09;
const W_FILL: f64 = 0.05;
const W_TIMBRE: f64 = 0.09;
const W_BUILD: f64 = 0.12;
const W_GAP: f64 = 0.08;
const W_REP: f64 = 0.08;
const MIN_JUMP_DB: f64 = 1.5;
const SILENCE_DB: f64 = 28.0;
const GATE_DB: f64 = 9.0;
const GATE_W: f64 = 5.0;
const MIN_GAP_MS: i64 = 16_000;
const DB_RANGE: f64 = 84.0;
const DB_FLOOR: f64 = 30.0;
const LOW_END: usize = 6;
const MID_END: usize = 16;
const VOC_LO: usize = 9;
const VOC_HI: usize = 19;

static DB_LUT: Lazy<[f64; 256]> = Lazy::new(|| {
    let mut a = [0.0; 256];
    for (i, slot) in a.iter_mut().enumerate() {
        *slot = i as f64 / 255.0 * DB_RANGE;
    }
    a
});

static LIN_LUT: Lazy<[f64; 256]> = Lazy::new(|| {
    let mut a = [0.0; 256];
    for i in 0..256 {
        a[i] = (10.0f64.powf((DB_LUT[i] - DB_FLOOR) / 20.0) - 0.032).max(0.0);
    }
    a
});

struct Feat {
    n: usize,
    all: Vec<f64>,
    low: Vec<f64>,
    mid: Vec<f64>,
    high: Vec<f64>,
    voc: Vec<f64>,
    cent: Vec<f64>,
    flux: Vec<f64>,
    width: Vec<f64>,
    lflux: Vec<f64>,
    band: Vec<Vec<f64>>,
}

impl Feat {
    fn build(feat: &[u8]) -> Self {
        let n = feat.len() / SPEC_BANDS;
        let mut all = vec![0.0; n + 1];
        let mut low = vec![0.0; n + 1];
        let mut mid = vec![0.0; n + 1];
        let mut high = vec![0.0; n + 1];
        let mut voc = vec![0.0; n + 1];
        let mut cent = vec![0.0; n + 1];
        let mut flux = vec![0.0; n + 1];
        let mut width = vec![0.0; n + 1];
        let mut lflux = vec![0.0; n + 1];
        let mut band = vec![vec![0.0; n + 1]; SPEC_BANDS];

        let mut cur = [0.0f64; SPEC_BANDS];
        let mut prev = [0.0f64; SPEC_BANDS];
        for f in 0..n {
            let (mut s_all, mut s_low, mut s_mid, mut s_high, mut s_voc) = (0.0, 0.0, 0.0, 0.0, 0.0);
            let (mut w, mut wb, mut fl, mut fll, mut mx) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for b in 0..SPEC_BANDS {
                let idx = feat[f * SPEC_BANDS + b] as usize;
                let x = DB_LUT[idx];
                cur[b] = x;
                s_all += x;
                if b < LOW_END {
                    s_low += x;
                } else if b < MID_END {
                    s_mid += x;
                } else {
                    s_high += x;
                }
                if (VOC_LO..=VOC_HI).contains(&b) {
                    s_voc += x;
                }
                let lin = LIN_LUT[idx];
                w += lin;
                wb += lin * b as f64;
                if x > mx {
                    mx = x;
                }
                if f > 0 {
                    let d = x - prev[b];
                    if d > 0.0 {
                        fl += d;
                        if b < LOW_END {
                            fll += d;
                        }
                    }
                }
            }
            let mut wide = 0usize;
            if mx > 10.0 {
                for &v in &cur {
                    if v > 10.0 && v > mx - 25.0 {
                        wide += 1;
                    }
                }
            }
            all[f + 1] = all[f] + s_all / SPEC_BANDS as f64;
            low[f + 1] = low[f] + s_low / LOW_END as f64;
            mid[f + 1] = mid[f] + s_mid / (MID_END - LOW_END) as f64;
            high[f + 1] = high[f] + s_high / (SPEC_BANDS - MID_END) as f64;
            voc[f + 1] = voc[f] + s_voc / (VOC_HI - VOC_LO + 1) as f64;
            cent[f + 1] = cent[f] + if w > 1e-9 { wb / w / (SPEC_BANDS - 1) as f64 } else { 0.0 };
            flux[f + 1] = flux[f] + fl / SPEC_BANDS as f64;
            lflux[f + 1] = lflux[f] + fll / LOW_END as f64;
            width[f + 1] = width[f] + wide as f64 / SPEC_BANDS as f64;
            for b in 0..SPEC_BANDS {
                band[b][f + 1] = band[b][f] + cur[b];
            }
            prev = cur;
        }
        Self { n, all, low, mid, high, voc, cent, flux, width, lflux, band }
    }

    #[inline]
    fn ms_to_frame(&self, ms: i64) -> isize {
        ((ms as f32 - SPEC_OFFSET_MS) / SPEC_MS).round() as isize
    }

    fn mean(&self, p: &[f64], a: i64, b: i64) -> f64 {
        let fa = self.ms_to_frame(a).clamp(0, self.n as isize) as usize;
        let fb = self.ms_to_frame(b).clamp(0, self.n as isize) as usize;
        if fb <= fa {
            0.0
        } else {
            (p[fb] - p[fa]) / (fb - fa) as f64
        }
    }
}

fn clip01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}
fn pos(x: f64) -> f64 {
    x.max(0.0)
}
fn p90(a: &[f64]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let mut s = a.to_vec();
    s.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (((s.len() - 1) as f64) * 0.9) as usize;
    s[idx.min(s.len() - 1)]
}

fn norm_line(s: &str) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for c in s.to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

pub fn lyric_prior(bars: &[i64], lines: &[LyricTiming]) -> Vec<f64> {
    let nb = bars.len();
    let mut pr = vec![0.0; nb];
    let mut ls: Vec<(i64, String)> = lines
        .iter()
        .map(|l| (l.ms, norm_line(&l.text)))
        .filter(|(_, k)| k.chars().count() >= 2)
        .collect();
    ls.sort_by_key(|(ms, _)| *ms);
    if ls.len() < 4 || nb < 4 {
        return pr;
    }
    let mut put = |ms: i64, v: f64| {
        let mut bi = 0usize;
        let mut bd = i64::MAX;
        for (j, &b) in bars.iter().enumerate() {
            let d = b.saturating_sub(ms).saturating_abs();
            if d < bd {
                bd = d;
                bi = j;
            }
        }
        for d in -1isize..=1 {
            let j = bi as isize + d;
            if j >= 0 && (j as usize) < nb {
                let ju = j as usize;
                pr[ju] = pr[ju].max(if d == 0 { v } else { v * 0.5 });
            }
        }
    };
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (_, k) in &ls {
        *counts.entry(k.as_str()).or_insert(0) += 1;
    }
    let rep: Vec<bool> = ls
        .iter()
        .map(|(_, k)| *counts.get(k.as_str()).unwrap_or(&0) >= 2 && k.chars().count() >= 8)
        .collect();
    for i in 0..ls.len() {
        if let Some((next_ms, _)) = ls.get(i + 1) {
            let sing = (ls[i].1.chars().count() as i64 * 70).clamp(1500, 6000);
            let gap_start = ls[i].0 + sing;
            let gap = next_ms - gap_start;
            if gap >= 6000 {
                put(gap_start, 0.55 * (gap as f64 / 12000.0).min(1.0));
                put(*next_ms, 0.35);
            }
        }
        if rep[i] && (i == 0 || !rep[i - 1]) {
            put(ls[i].0, 0.45);
        }
    }
    pr
}

/// Offline bar/beat-aligned drop detector with bounded lyric prior and 2-bar quiet exit.
pub fn detect(
    bars: &[i64],
    feat: &[u8],
    lyrics: Option<&[LyricTiming]>,
    beats: Option<&[i64]>,
) -> DropResult {
    let nb = bars.len();
    if nb < 12 || feat.len() < SPEC_BANDS * 16 {
        return DropResult::default();
    }
    let f = Feat::build(feat);

    let bar_e: Vec<f64> = (0..nb - 1)
        .map(|i| f.mean(&f.all, bars[i], bars[i + 1]))
        .collect();
    let p90_all = p90(&bar_e);
    let bar_low: Vec<f64> = (0..nb - 1)
        .map(|i| f.mean(&f.low, bars[i], bars[i + 1]))
        .collect();
    let p90_low = p90(&bar_low);

    let step_at: Vec<f64> = (0..nb)
        .map(|k| {
            if k < 2 || k + 2 >= nb {
                0.0
            } else {
                f.mean(&f.all, bars[k], bars[k + 2]) - f.mean(&f.all, bars[k - 2], bars[k])
            }
        })
        .collect();
    let sec_spec: Vec<Option<[f64; SPEC_BANDS]>> = (0..nb)
        .map(|i| {
            if i + 2 >= nb {
                None
            } else {
                let e = bars[(i + 4).min(nb - 1)];
                let mut v = [0.0; SPEC_BANDS];
                for (b, slot) in v.iter_mut().enumerate() {
                    *slot = f.mean(&f.band[b], bars[i], e);
                }
                Some(v)
            }
        })
        .collect();

    let mut rep_at = vec![0.0; nb];
    for i in 2..nb - 3 {
        let Some(a) = &sec_spec[i] else { continue };
        let mut best = 0.0f64;
        for k in 2..nb - 3 {
            if k.abs_diff(i) < 8 || step_at[k] < 1.5 {
                continue;
            }
            let Some(b) = &sec_spec[k] else { continue };
            let mut d = 0.0;
            for q in 0..SPEC_BANDS {
                d += (a[q] - b[q]).abs();
            }
            let sim = clip01(1.0 - d / SPEC_BANDS as f64 / 8.0);
            if sim > best {
                best = sim;
            }
        }
        rep_at[i] = clip01((best - 0.45) / 0.45);
    }

    let mut raw = vec![0.0; nb];
    let mut after_rel = vec![-100.0; nb];
    let mut jump_db = vec![0.0; nb];
    let mut parts = vec![[0.0; 13]; nb];

    for i in 2..nb - 3 {
        for win in [2usize, 4] {
            let k = win.min(nb - 1 - i);
            let k2 = win.min(i);
            if k < 2 || k2 < 2 {
                continue;
            }
            let (a0, a1, b0, b1) = (bars[i], bars[i + k], bars[i - k2], bars[i]);
            let low_a = f.mean(&f.low, a0, a1);
            let low_b = f.mean(&f.low, b0, b1);
            let d_low = low_a - low_b;
            let d_mid = f.mean(&f.mid, a0, a1) - f.mean(&f.mid, b0, b1);
            let d_high = f.mean(&f.high, a0, a1) - f.mean(&f.high, b0, b1);
            let contrast = clip01((0.5 * pos(d_low) + 0.25 * pos(d_mid) + 0.25 * pos(d_high)) / 5.0);
            let lf_b = f.mean(&f.lflux, b0, b1);
            let kick = clip01(pos(f.mean(&f.lflux, a0, a1) - lf_b) / (lf_b + 0.3));
            let low_pres = clip01((low_a - (p90_low - 15.0)) / 8.0);
            let bass = low_pres * (0.65 * clip01(pos(d_low) / 6.0) + 0.35 * kick);
            let vocal = clip01(pos(f.mean(&f.voc, a0, a1) - f.mean(&f.voc, b0, b1)) / 5.0);
            let f_b = f.mean(&f.flux, b0, b1);
            let density = clip01(pos(f.mean(&f.flux, a0, a1) - f_b) / (f_b + 0.3));
            let fill = clip01(pos(f.mean(&f.width, a0, a1) - f.mean(&f.width, b0, b1)) / 0.25);

            let mut diff = 0.0;
            for b in 0..SPEC_BANDS {
                diff += (f.mean(&f.band[b], a0, a1) - f.mean(&f.band[b], b0, b1)).abs();
            }
            let timbre = clip01(diff / SPEC_BANDS as f64 / 6.0);

            let mid = (b0 + b1) / 2;
            let rc = clip01(pos(f.mean(&f.cent, mid, b1) - f.mean(&f.cent, b0, mid)) / 0.04);
            let rh = clip01(pos(f.mean(&f.high, mid, b1) - f.mean(&f.high, b0, mid)) / 3.0);
            let f1 = f.mean(&f.flux, b0, mid);
            let rf = clip01(pos(f.mean(&f.flux, mid, b1) - f1) / (f1 + 0.3));
            let re = clip01(pos(f.mean(&f.all, mid, b1) - f.mean(&f.all, b0, mid)) / 2.5);
            let build = (rc + rh + rf + re) / 4.0;

            let beat = (bars[i + 1] - bars[i]) / 4;
            let ref_lvl = f.mean(&f.all, mid, b1);
            let last_q = f.mean(&f.all, bars[i] - beat, bars[i]);
            let gap = clip01((ref_lvl - last_q) / 8.0);

            let rel = f.mean(&f.all, a0, a1) - p90_all;
            let gate = clip01((rel + GATE_DB) / GATE_W);
            let s_low = pos(f.mean(&f.low, bars[i], bars[i + 1]) - f.mean(&f.low, bars[i - 1], bars[i]));
            let s_mid = pos(f.mean(&f.mid, bars[i], bars[i + 1]) - f.mean(&f.mid, bars[i - 1], bars[i]));
            let s_high = pos(f.mean(&f.high, bars[i], bars[i + 1]) - f.mean(&f.high, bars[i - 1], bars[i]));
            let sharp = 0.4 + 0.6 * clip01((0.4 * s_low + 0.3 * s_mid + 0.3 * s_high) / 4.0);

            let before_all = f.mean(&f.all, b0, b1);
            let jump = f.mean(&f.all, a0, a1) - before_all;
            let start = 0.35 + 0.65 * clip01((before_all - (p90_all - SILENCE_DB)) / 6.0);
            let mut min_bar = f64::MAX;
            for &val in &bar_e[i..(i + 4).min(nb - 1)] {
                min_bar = min_bar.min(val);
            }
            let sustain = 0.6 + 0.4 * clip01((min_bar - (p90_all - 9.0)) / 5.0);
            let rep = rep_at[i];
            let r = gate
                * sharp
                * start
                * sustain
                * (W_BASS * bass
                    + W_CONTRAST * contrast
                    + W_VOCAL * vocal
                    + W_DENSITY * density
                    + W_FILL * fill
                    + W_TIMBRE * timbre
                    + W_BUILD * build
                    + W_GAP * gap
                    + W_REP * rep);
            if r > raw[i] {
                raw[i] = r;
                after_rel[i] = rel;
                jump_db[i] = jump;
                parts[i] = [bass, contrast, vocal, density, fill, timbre, build, gap, gate, sharp, rep, sustain, start];
            }
        }
    }

    // Cap lyric_prior at <= 0.12, strictly gated by sharp & bass (never bypass bass/contrast)
    if let Some(ls) = lyrics {
        let prior = lyric_prior(bars, ls);
        for i in 0..nb {
            if prior[i] > 0.0 {
                let bass_gate = clip01(parts[i][0] / 0.25);
                let sharp_gate = parts[i][9];
                let rel_gate = clip01((after_rel[i] + 12.0) / 6.0);
                let bonus = (LYRIC_PRIOR_CAP * prior[i]).min(LYRIC_PRIOR_CAP)
                    * sharp_gate
                    * bass_gate
                    * rel_gate;
                raw[i] += bonus;
            }
        }
    }

    let mut off: isize = -1;
    if nb >= 24 {
        let mut best = -1.0;
        for o in 0..8 {
            let mut s = 0.0;
            let mut i = o;
            while i < nb {
                s += raw[i];
                i += 8;
            }
            if s > best {
                best = s;
                off = o as isize;
            }
        }
    }
    let sc: Vec<f64> = (0..nb)
        .map(|i| {
            let w = if off < 0 {
                0.9
            } else {
                let r = ((i as isize - off) % 8 + 8) % 8;
                if r == 0 {
                    1.0
                } else if r == 4 {
                    0.88
                } else {
                    0.72
                }
            };
            raw[i] * w
        })
        .collect();

    let top = sc.iter().copied().fold(0.0f64, f64::max);
    let thr = THRESHOLD.min(MIN_THRESHOLD.max(0.6 * top));
    let mut peaks: Vec<usize> = (2..nb - 3)
        .filter(|&i| {
            let bass = parts[i][0];
            let contrast = parts[i][1];
            let has_punch = (bass >= 0.32 || contrast >= 0.22)
                && (jump_db[i] >= MIN_JUMP_DB
                    || bass >= 0.38
                    || (parts[i][5] >= 0.45 && parts[i][10] >= 0.35 && jump_db[i] >= 0.8));
            sc[i] >= thr
                && has_punch
                && (i.saturating_sub(3)..=(i + 3).min(nb - 1)).all(|j| sc[j] <= sc[i])
        })
        .collect();
    peaks.sort_by(|&a, &b| sc[b].partial_cmp(&sc[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut accepted: Vec<usize> = Vec::new();
    for i in peaks {
        if accepted.iter().all(|&j| bars[i].saturating_sub(bars[j]).saturating_abs() >= MIN_GAP_MS) {
            accepted.push(i);
        }
    }
    accepted.sort_unstable();

    let mut drops = Vec::new();
    let mut ends = Vec::new();
    let mut builds = Vec::new();
    let mut strength = Vec::new();

    for i in accepted {
        let beat = (bars[i + 1] - bars[i]) / 4;
        let rise_at = |fr: isize| -> f64 {
            if fr < 3 || fr > f.n as isize - 4 {
                return -1e9;
            }
            let fu = fr as usize;
            let ra = (f.all[fu + 3] - f.all[fu]) / 3.0 - (f.all[fu] - f.all[fu - 3]) / 3.0;
            let rl = (f.low[fu + 3] - f.low[fu]) / 3.0 - (f.low[fu] - f.low[fu - 3]) / 3.0;
            ra + 0.5 * rl
        };
        let mut at = bars[i];
        let mut found = false;
        if let Some(bts) = beats.filter(|b| !b.is_empty()) {
            let mut best_score = 1.2;
            for &bt in bts {
                if bt < bars[i] - beat * 3 / 2 {
                    continue;
                }
                if bt > bars[i] + beat * 3 / 2 {
                    break;
                }
                let fr = f.ms_to_frame(bt);
                let mut rr = -1e9f64;
                for d in -1..=1 {
                    rr = rr.max(rise_at(fr + d));
                }
                let score = rr + if bt == bars[i] { 0.4 } else { 0.0 };
                if score > best_score {
                    best_score = score;
                    at = bt;
                    found = true;
                }
            }
        }
        if !found {
            let g0 = f.ms_to_frame(bars[i] - beat * 3 / 2).max(3);
            let g1 = f.ms_to_frame(bars[i] + beat * 3 / 2).min(f.n as isize - 4);
            let mut best_f = -1isize;
            let mut best_rise = 1.2;
            for fr in g0..=g1 {
                let r = rise_at(fr);
                if r > best_rise {
                    best_rise = r;
                    best_f = fr;
                }
            }
            if best_f >= 0 {
                at = (best_f as f32 * SPEC_MS + SPEC_OFFSET_MS).round() as i64;
            }
        }
        if drops.last().map(|&last| at <= last).unwrap_or(false) {
            continue;
        }
        let rise = |j: usize| -> f64 {
            10.0 * f.mean(&f.cent, bars[j], bars[j + 1])
                + 0.25 * f.mean(&f.high, bars[j], bars[j + 1])
                + 0.5 * f.mean(&f.flux, bars[j], bars[j + 1])
        };
        let mut s = i - 1;
        let lim = i.saturating_sub(8);
        while s > lim && rise(s - 1) < rise(s) - 0.3 {
            s -= 1;
        }
        let mut b = bars[s];
        if let Some(&le) = ends.last() {
            b = b.max(le);
        }
        b = b.min(at - 1);

        // Require 2 consecutive quiet bars to end a drop (ignores single-bar fills/breaths)
        let lvl = f.mean(&f.all, bars[i], bars[(i + 2).min(nb - 1)]);
        let mut e = (i + 2).min(nb - 1);
        let mut quiet_run = 0usize;
        while e < nb - 1 && e < i + 32 {
            if f.mean(&f.all, bars[e], bars[e + 1]) <= lvl - 3.0 {
                quiet_run += 1;
                if quiet_run >= 2 {
                    e -= 1;
                    break;
                }
            } else {
                quiet_run = 0;
            }
            e += 1;
        }
        drops.push(at);
        builds.push(b);
        ends.push(bars[e].max(at + 1));
        strength.push(clip01(sc[i] * 1.1) as f32);
    }

    DropResult {
        drops,
        drop_ends: ends,
        builds,
        strength,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_feat_bytes(bars: &[i64], bar_band_fn: impl Fn(usize, usize, f64) -> u8) -> Vec<u8> {
        let total_ms = *bars.last().unwrap_or(&0) + 2000;
        let n_frames = ((total_ms as f32 / SPEC_MS) as usize).max(32);
        let mut out = vec![0u8; n_frames * SPEC_BANDS];
        for f in 0..n_frames {
            let ms = f as f32 * SPEC_MS + SPEC_OFFSET_MS;
            let bar_idx = bars
                .iter()
                .rposition(|&b| b as f32 <= ms)
                .unwrap_or(0);
            let bar_start = bars[bar_idx] as f32;
            let bar_end = bars.get(bar_idx + 1).copied().unwrap_or(total_ms) as f32;
            let u = ((ms - bar_start) / (bar_end - bar_start).max(1.0)).clamp(0.0, 1.0) as f64;
            for b in 0..SPEC_BANDS {
                out[f * SPEC_BANDS + b] = bar_band_fn(bar_idx, b, u);
            }
        }
        out
    }

    #[test]
    fn calm_track_emits_no_fake_drops_even_with_lyrics() {
        let bars: Vec<i64> = (0..24).map(|i| i * 2000).collect();
        // Gentle calm track with subtle phrase swell (+/- 1.5 dB) and low bass variation
        let feat = make_feat_bytes(&bars, |bar, b, u| {
            let base = if b < 6 { 110.0 } else if b < 16 { 130.0 } else { 95.0 };
            let swell = if (8..16).contains(&bar) { 6.0 } else { 0.0 };
            let ripple = (u * std::f64::consts::PI).sin() * 2.0;
            (base + swell + ripple).clamp(0.0, 255.0) as u8
        });
        let lyrics = vec![
            LyricTiming { ms: 2000, text: "quiet morning rain falls down".into() },
            LyricTiming { ms: 6000, text: "shadows drift across the room".into() },
            LyricTiming { ms: 16000, text: "quiet morning rain falls down".into() },
            LyricTiming { ms: 24000, text: "softly fading into blue".into() },
        ];
        let r1 = detect(&bars, &feat, None, None);
        assert!(r1.drops.is_empty(), "calm track emitted fake drops: {:?}", r1);
        let r2 = detect(&bars, &feat, Some(&lyrics), None);
        assert!(
            r2.drops.is_empty(),
            "calm track with lyrics emitted fake drops: {:?}",
            r2
        );
    }

    #[test]
    fn real_drop_detected_and_requires_two_quiet_bars_to_end() {
        let bars: Vec<i64> = (0..28).map(|i| i * 2000).collect();
        let feat = make_feat_bytes(&bars, |bar, b, _u| {
            if bar < 8 {
                // Realistic breakdown (~14 dB below drop) with mild rising build in bars 4..8
                let build = if bar >= 4 && b >= 14 { (bar - 3) as f64 * 8.0 } else { 0.0 };
                (155.0 + build).clamp(0.0, 255.0) as u8
            } else if bar == 14 {
                // Single-bar quiet fill inside drop — must NOT terminate drop!
                150
            } else if (8..20).contains(&bar) {
                // Loud full-spectrum drop with heavy bass
                if b < 6 { 225 } else { 195 }
            } else {
                // Quiet outro (>= 2 consecutive quiet bars)
                148
            }
        });
        let res = detect(&bars, &feat, None, None);
        assert_eq!(res.drops.len(), 1, "expected 1 drop, got {:?}", res);
        assert!(
            (res.drops[0] - bars[8]).abs() <= 500,
            "drop misaligned: {} vs {}",
            res.drops[0],
            bars[8]
        );
        assert!(
            res.drop_ends[0] >= bars[18],
            "drop ended prematurely on 1-bar fill: end={} vs bars[18]={}",
            res.drop_ends[0],
            bars[18]
        );
    }
}
