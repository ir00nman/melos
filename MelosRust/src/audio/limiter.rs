/// 5ms look-ahead brickwall limiter (1-to-1 with Kotlin `Limiter.kt`).
pub struct Limiter {
    channels: usize,
    ceiling: f32,
    l: usize,
    w: usize,
    release: f32,
    delay: Vec<f32>,
    pos: usize,
    min_q: Vec<f32>,
    min_idx: Vec<i64>,
    q_head: usize,
    q_len: usize,
    avg_buf: Vec<f32>,
    avg_sum: f64,
    avg_pos: usize,
    r: f32,
    t: i64,
    pub reduction_db: f32,
}

impl Limiter {
    pub fn new(rate: u32, channels: usize) -> Self {
        let l = ((rate as f64 * 0.005) as usize).max(8);
        let w = l + 1;
        let release = 1.0 - (-1.0 / (rate as f32 * 0.12)).exp();
        Self {
            channels: channels.clamp(1, 2),
            ceiling: 0.977, // -0.2 dBFS
            l,
            w,
            release,
            delay: vec![0.0; l * channels.clamp(1, 2)],
            pos: 0,
            min_q: vec![1.0; w],
            min_idx: vec![0; w],
            q_head: 0,
            q_len: 0,
            avg_buf: vec![1.0; l],
            avg_sum: l as f64,
            avg_pos: 0,
            r: 1.0,
            t: 0,
            reduction_db: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        self.pos = 0;
        self.q_head = 0;
        self.q_len = 0;
        self.avg_buf.fill(1.0);
        self.avg_sum = self.l as f64;
        self.avg_pos = 0;
        self.r = 1.0;
        self.reduction_db = 0.0;
    }

    pub fn process(&mut self, x: &mut [f32]) {
        let chs = self.channels;
        let frames = x.len() / chs;
        let mut min_gain = 1.0f32;
        for i in 0..frames {
            let base = i * chs;
            let mut peak = 0.0f32;
            for c in 0..chs {
                let s = x[base + c];
                let clean = if s.is_finite() { s } else { 0.0 };
                x[base + c] = clean;
                peak = peak.max(clean.abs());
            }
            let q = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };
            while self.q_len > 0 && self.min_idx[self.q_head] <= self.t - self.w as i64 {
                self.q_head = (self.q_head + 1) % self.w;
                self.q_len -= 1;
            }
            while self.q_len > 0 && self.min_q[(self.q_head + self.q_len - 1) % self.w] >= q {
                self.q_len -= 1;
            }
            let tail = (self.q_head + self.q_len) % self.w;
            self.min_q[tail] = q;
            self.min_idx[tail] = self.t;
            self.q_len += 1;

            let m = self.min_q[self.q_head];
            self.r = if m < self.r {
                m
            } else {
                self.r + (m - self.r) * self.release
            };
            self.avg_sum += self.r as f64 - self.avg_buf[self.avg_pos] as f64;
            self.avg_buf[self.avg_pos] = self.r;
            self.avg_pos = (self.avg_pos + 1) % self.l;
            let g = (self.avg_sum / self.l as f64).clamp(0.0, 1.0) as f32;
            if g < min_gain {
                min_gain = g;
            }
            for c in 0..chs {
                let d = self.pos * chs + c;
                let out = self.delay[d] * g;
                self.delay[d] = x[base + c];
                x[base + c] = out;
            }
            self.pos = (self.pos + 1) % self.l;
            self.t += 1;
        }
        self.reduction_db = if min_gain < 1.0 {
            20.0 * min_gain.max(1e-6).log10()
        } else {
            0.0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brickwall_prevents_clipping() {
        let mut lim = Limiter::new(44100, 1);
        let mut buf = vec![2.5f32; 2048];
        lim.process(&mut buf);
        let max_after = buf[512..].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(max_after <= 0.985, "max_after={max_after}");
    }

    #[test]
    fn limiter_sanitizes_nan_and_inf_without_poisoning() {
        let mut lim = Limiter::new(44100, 2);
        let mut buf = vec![0.5f32; 512];
        buf[10] = f32::NAN;
        buf[11] = f32::INFINITY;
        buf[12] = f32::NEG_INFINITY;
        lim.process(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite()));
        let mut next = vec![0.4f32; 512];
        lim.process(&mut next);
        assert!(next.iter().all(|v| v.is_finite()));
        assert!(next[500].abs() > 0.3);
    }
}
