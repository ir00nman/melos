use std::f64::consts::PI;

pub const VLC_UNITY_PREAMP: f32 = 12.0;

pub const FREQS: [f32; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
const Q: f32 = 1.41;

/// All 18 standard VLC EQ presets (name, preamp in VLC scale where 12.0 = 0 dB, 10 bands in dB).
pub const VLC_PRESETS: &[(&str, &str, f32, [f32; 10])] = &[
    ("Flat", "Ровно", 12.0, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Classical", "Классика", 12.0, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -7.2, -7.2, -7.2, -9.6]),
    ("Club", "Клуб", 6.0, [0.0, 0.0, 8.0, 5.6, 5.6, 5.6, 3.2, 0.0, 0.0, 0.0]),
    ("Dance", "Танцы", 5.0, [9.6, 7.2, 2.4, 0.0, 0.0, -5.6, -7.2, -7.2, 0.0, 0.0]),
    ("Full bass", "Бас", 5.0, [-8.0, 9.6, 9.6, 5.6, 1.6, -4.0, -8.0, -10.4, -11.2, -11.2]),
    ("Full bass and treble", "Бас и верха", 4.0, [7.2, 5.6, 0.0, -7.2, -4.8, 1.6, 8.0, 11.2, 12.0, 12.0]),
    ("Full treble", "Верха", 3.0, [-9.6, -9.6, -9.6, -4.0, 2.4, 11.2, 16.0, 16.0, 16.0, 16.8]),
    ("Headphones", "Наушники", 4.0, [4.8, 11.2, 5.6, -3.2, -2.4, 1.6, 4.8, 9.6, 12.8, 14.4]),
    ("Large Hall", "Большой зал", 5.0, [10.4, 10.4, 5.6, 5.6, 0.0, -4.8, -4.8, -4.8, 0.0, 0.0]),
    ("Live", "Концерт", 7.0, [-4.8, 0.0, 4.0, 5.6, 5.6, 5.6, 4.0, 2.4, 2.4, 2.4]),
    ("Party", "Вечеринка", 6.0, [7.2, 7.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 7.2, 7.2]),
    ("Pop", "Поп", 6.0, [-1.6, 4.8, 7.2, 8.0, 5.6, 0.0, -2.4, -2.4, -1.6, -1.6]),
    ("Reggae", "Регги", 8.0, [0.0, 0.0, 0.0, -5.6, 0.0, 6.4, 6.4, 0.0, 0.0, 0.0]),
    ("Rock", "Рок", 5.0, [8.0, 4.8, -5.6, -8.0, -3.2, 4.0, 8.8, 11.2, 11.2, 11.2]),
    ("Ska", "Ска", 6.0, [-2.4, -4.8, -4.0, 0.0, 4.0, 5.6, 8.8, 9.6, 11.2, 9.6]),
    ("Soft", "Мягко", 5.0, [4.8, 1.6, 0.0, -2.4, 0.0, 4.0, 8.0, 9.6, 11.2, 12.0]),
    ("Soft rock", "Софт-рок", 7.0, [4.0, 4.0, 2.4, 0.0, -4.0, -5.6, -3.2, 0.0, 2.4, 8.8]),
    ("Techno", "Техно", 5.0, [8.0, 5.6, 0.0, -5.6, -4.8, 0.0, 8.0, 9.6, 9.6, 8.8]),
];

pub fn preset_label(name: &str) -> &str {
    if name == "custom" {
        return "Свой";
    }
    VLC_PRESETS
        .iter()
        .find(|(id, _, _, _)| *id == name)
        .map(|(_, ru, _, _)| *ru)
        .unwrap_or(name)
}

#[derive(Clone, Copy, Debug)]
struct Coef {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone)]
pub struct PcmEqualizer {
    rate: u32,
    channels: usize,
    gain: f64,
    coefs: [Option<Coef>; 10],
    bypass: bool,
    z1: [[f64; 2]; 10],
    z2: [[f64; 2]; 10],
}

impl PcmEqualizer {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate: rate.max(8000),
            channels: channels.clamp(1, 2),
            gain: 1.0,
            coefs: [None; 10],
            bypass: true,
            z1: [[0.0; 2]; 10],
            z2: [[0.0; 2]; 10],
        }
    }

    pub fn reset(&mut self) {
        self.z1 = [[0.0; 2]; 10];
        self.z2 = [[0.0; 2]; 10];
    }

    /// `preamp_db` is real dB (i.e. `vlc_preamp - VLC_UNITY_PREAMP`).
    pub fn set(&mut self, enabled: bool, preamp_db: f32, gains_db: &[f32; 10]) {
        let mut coefs = [None; 10];
        let mut any = false;
        let rate = self.rate as f64;
        if enabled {
            for i in 0..10 {
                let raw = gains_db[i];
                let g = if raw.is_finite() {
                    raw.clamp(-20.0, 20.0) as f64
                } else {
                    0.0
                };
                if g.abs() < 0.05 {
                    self.z1[i] = [0.0; 2];
                    self.z2[i] = [0.0; 2];
                    continue;
                }
                let f0 = (FREQS[i] as f64).min(rate * 0.45);
                let a = 10f64.powf(g / 40.0);
                let w0 = 2.0 * PI * f0 / rate;
                let alpha = w0.sin() / (2.0 * Q as f64);
                let c = w0.cos();
                let a0 = 1.0 + alpha / a;
                coefs[i] = Some(Coef {
                    b0: (1.0 + alpha * a) / a0,
                    b1: (-2.0 * c) / a0,
                    b2: (1.0 - alpha * a) / a0,
                    a1: (-2.0 * c) / a0,
                    a2: (1.0 - alpha / a) / a0,
                });
                any = true;
            }
        }
        let preamp = if preamp_db.is_finite() {
            preamp_db as f64
        } else {
            0.0
        };
        let gain = if enabled {
            10f64.powf(preamp.clamp(-32.0, 12.0) / 20.0)
        } else {
            1.0
        };
        let bypass = !enabled || (!any && preamp.abs() < 0.05);
        if bypass {
            self.reset();
        }
        self.gain = gain;
        self.coefs = coefs;
        self.bypass = bypass;
    }

    pub fn process(&mut self, pcm: &mut [f32]) {
        if self.bypass {
            return;
        }
        let chs = self.channels;
        let frames = pcm.len() / chs;
        for i in 0..frames {
            for ch in 0..chs {
                let idx = i * chs + ch;
                let mut x = pcm[idx] as f64 * self.gain;
                for b in 0..10 {
                    let Some(c) = self.coefs[b] else { continue };
                    let y = c.b0 * x + self.z1[b][ch];
                    let nz1 = c.b1 * x - c.a1 * y + self.z2[b][ch];
                    let nz2 = c.b2 * x - c.a2 * y;
                    self.z1[b][ch] = if nz1.abs() < 1e-24 { 0.0 } else { nz1 };
                    self.z2[b][ch] = if nz2.abs() < 1e-24 { 0.0 } else { nz2 };
                    x = y;
                }
                pcm[idx] = if x.is_finite() { x as f32 } else { 0.0 };
            }
        }
    }

    pub fn peak_db(gains_db: &[f32; 10], rate: u32) -> f32 {
        let rate = rate.max(8000);
        let mut eq = Self::new(rate, 1);
        eq.set(true, 0.0, gains_db);
        let active: Vec<Coef> = eq.coefs.iter().filter_map(|c| *c).collect();
        if active.is_empty() {
            return 0.0;
        }
        let mut best = -100.0f64;
        let max_f = (rate as f64 * 0.49).min(20000.0);
        let mut f = 20.0f64;
        while f <= max_f {
            let w = 2.0 * PI * f / rate as f64;
            let cw = w.cos();
            let sw = w.sin();
            let c2w = (2.0 * w).cos();
            let s2w = (2.0 * w).sin();
            let mut db = 0.0;
            for c in &active {
                let nr = c.b0 + c.b1 * cw + c.b2 * c2w;
                let ni = -(c.b1 * sw + c.b2 * s2w);
                let dr = 1.0 + c.a1 * cw + c.a2 * c2w;
                let di = -(c.a1 * sw + c.a2 * s2w);
                db += 10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10();
            }
            best = best.max(db);
            f *= 1.02;
        }
        best as f32
    }
}

pub fn eq_over_db(amps: &[f32; 10], vlc_preamp: f32) -> f32 {
    PcmEqualizer::peak_db(amps, 44100) + vlc_preamp - VLC_UNITY_PREAMP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bypass_is_bit_exact_and_boost_raises_peak() {
        let mut eq = PcmEqualizer::new(44100, 2);
        let mut buf = [0.25f32, -0.5, 0.75, -0.1];
        let orig = buf;
        eq.set(true, 0.0, &[0.0; 10]);
        eq.process(&mut buf);
        assert_eq!(buf, orig);

        let peak = PcmEqualizer::peak_db(&[6.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 44100);
        assert!(peak > 6.5 && peak < 11.0, "peak={peak}");
    }

    #[test]
    fn nan_and_inf_gains_never_silence_or_poison_audio() {
        let mut eq = PcmEqualizer::new(44100, 2);
        eq.set(
            true,
            f32::NAN,
            &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        );
        let mut buf = [0.5f32, -0.5, 0.4, -0.4, 0.3, -0.3];
        eq.process(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));
        assert!(buf.iter().any(|s| s.abs() > 0.05), "buf was silenced: {buf:?}");
    }

    #[test]
    fn low_freq_biquad_is_clean_and_stable() {
        let mut eq = PcmEqualizer::new(44100, 2);
        let mut gains = [0.0f32; 10];
        gains[0] = 6.0;
        gains[1] = 6.0;
        eq.set(true, -7.0, &gains);

        let frames = 44100usize;
        let mut buf = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let t = n as f32 / 44100.0;
            let s = 0.25 * (2.0 * std::f32::consts::PI * 40.0 * t).sin()
                + 0.25 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            buf.push(s);
            buf.push(s);
        }
        eq.process(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite() && v.abs() < 1.2));

        // Feed 1 s of silence afterwards (~20 time constants of 31.25 Hz Q=1.41) and confirm clean decay
        let mut tail = vec![0.0f32; 44100 * 2];
        eq.process(&mut tail);
        let max_tail = tail[40000 * 2..].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(max_tail < 1e-6, "max_tail={max_tail}");
    }
}
