use crate::audio::analyzer::BANDS;
use crate::audio::beat_structure::SpinGovernor;
use crate::audio::engine::DeckStatus;
use crate::audio::player::{RepeatMode, PLAYER};
use crate::core::now_ms;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::kit::paint_cover;
use crate::ui::state::{ImmersionState, PulseState};
use crate::ui::theme::{lerp_c as lerp_color, with_alpha, Accent, Look, Palette, R_LG};
use egui::epaint::{Mesh, Vertex};
use egui::{
    Color32, ColorImage, Context, CornerRadius, Pos2, Rect, Sense, Shape, TextureHandle,
    TextureOptions, Ui, Vec2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::PI;

const CELL: f32 = 2.5;
const ASSEMBLE_MS: f32 = 1700.0;
const NODE_GROW_MS: f32 = 450.0;
const ALIVE_S: f32 = 1.1;
const ALIVE_LEAD_MS: f32 = 300.0;
const KICK_AMP_INIT: f32 = 10.0;
const KICK_TAU: f32 = 0.28;
const KICK_DELAY: f32 = -0.04;
const ZOOM_IN: f32 = 0.3;
const WAVE_MS: f32 = 1100.0;
const LISTEN_MS: f32 = 420.0;
const SLEEP_AFTER_MS: i64 = 60_000;
const ABSORB_MS: f32 = 2200.0;
const GROW_F: f32 = 0.22;
const PULL_F: f32 = 0.82;
const SAY_OUT: f32 = 480.0;
const SAY_CHAR: f32 = 45.0;
const SAY_HOLD: f32 = 2000.0;
const SAY_IN: f32 = 460.0;
const SAY_JITTER: f32 = 90.0;

const CIRCLE_QUAD_SCALE: f32 = 16.0 / 14.5;

const HEART: [&str; 8] = [
    "011000110",
    "111101111",
    "111111111",
    "111111111",
    "011111110",
    "001111100",
    "000111000",
    "000010000",
];

// Детерминированный mulberry32 как в art-net.js — геометрия мозга идентична
struct Rng(u32);
impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed)
    }
    fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x6D2B_79F5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        ((t ^ (t >> 14)) as f32) / 4_294_967_296.0
    }
    fn gauss(&mut self) -> f32 {
        (self.next_f32() + self.next_f32() + self.next_f32() - 1.5) / 1.5
    }
    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        ((self.next_f32() * bound as f32) as usize).min(bound - 1)
    }
}

#[derive(Clone)]
struct Node {
    x: f32,
    y: f32,
    z: f32,
    size: f32,
    beat: f32,
    appear: f32,
    order: f32,
    r: f32,
    idx: usize,
    fire_at: i64,
    band: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct BrainEdgeView {
    pub p0: Pos2,
    pub p1: Pos2,
    pub mid: Pos2,
    pub glow: f32,
    pub disp: f32,
}

#[derive(Clone)]
struct Edge {
    a: usize,
    b: usize,
    dotted: bool,
    phase: f32,
    out: bool,
    idx: usize,
    cls: u8, // 0 икосаэдр, 1 додекаэдр, 2 спицы слоёв, 3 спицы к ядру
}

#[derive(Clone)]
struct Adj {
    to: usize,
    edge_idx: usize,
    len: f32,
}

#[derive(Clone)]
struct Walker {
    from: usize,
    to: usize,
    edge_idx: usize,
    len: f32,
    t: f32,
}

#[derive(Clone)]
struct Star {
    x: f32,
    y: f32,
    r: f32,
    tw: f32,
    ph: f32,
    base: f32,
    tint: bool,
    appear: f32,
    spark: bool,
}

struct SayState {
    start: i64,
    dots: Vec<[f32; 5]>, // x, y, d0, d1, arc
    out_end: f32,
    text: String,
    origin_cx: f32,
    origin_cy: f32,
}

struct ListenSpark {
    start: i64,
    node: isize,
    x: Option<f32>,
}

struct AbsorbState {
    start: i64,
    x: f32,
    y: f32,
    links: Option<Vec<usize>>,
}

struct TentacleState {
    active: bool,
    start_at: i64,
    node_idx: usize,
    target: Pos2,
    last_fired_track: String,
}

impl TentacleState {
    fn new() -> Self {
        Self {
            active: false,
            start_at: 0,
            node_idx: 0,
            target: Pos2::ZERO,
            last_fired_track: String::new(),
        }
    }
}

struct Spark {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    born: i64,
    life: f32,
}

#[derive(Clone, Copy)]
struct Mood {
    spin: f32,
    pulse: f32,
    heads: f32,
    dir: f32,
    core: f32,
    blink: f32,
    tint: f32,
    walk: f32,
}

const MOOD_IDLE: Mood = Mood { spin: 1.0, pulse: 0.35, heads: 1.0, dir: 1.0, core: 1.0, blink: 0.0, tint: 0.0, walk: 0.0 };
const MOOD_THINKING: Mood = Mood { spin: 0.5, pulse: 0.25, heads: 1.0, dir: -1.0, core: 1.9, blink: 0.0, tint: 0.0, walk: 1.0 };
const MOOD_PAUSED: Mood = Mood { spin: 0.45, pulse: 0.18, heads: 1.0, dir: 1.0, core: 0.95, blink: 0.0, tint: 0.0, walk: 0.0 };
const MOOD_ERROR: Mood = Mood { spin: 0.6, pulse: 0.2, heads: 1.0, dir: 1.0, core: 0.8, blink: 0.0, tint: 0.6, walk: 0.0 };
const MOOD_ABSORBING: Mood = Mood { spin: 0.7, pulse: 0.2, heads: 1.0, dir: -1.0, core: 1.6, blink: 0.0, tint: 0.0, walk: 0.0 };
const MOOD_LISTENING: Mood = Mood { spin: 0.55, pulse: 0.3, heads: 1.0, dir: -1.0, core: 1.45, blink: 0.0, tint: 0.0, walk: 0.0 };

// ── Choreography (faces, scanline, pre-drop batch detachment & snapback) ──

#[derive(Clone)]
struct Face {
    edges: Vec<usize>,
    nodes: Vec<usize>,
    dx: f32,
    dy: f32,
    dz: f32,
    fill: Vec<f32>, // packed x, y, z triples
}

struct FaceFx {
    face_idx: usize, // index into d_faces
    start: i64,
    dur_ms: f32,
    amp: f32,
    env: f32,
}

struct RateGate {
    min_gap: i64,
    times: Vec<i64>,
    cursor: usize,
    last: i64,
}

impl RateGate {
    fn new(min_gap: i64, per_sec: usize) -> Self {
        Self {
            min_gap,
            times: vec![0; per_sec.max(1)],
            cursor: 0,
            last: 0,
        }
    }
    fn reset(&mut self) {
        self.times.fill(0);
        self.cursor = 0;
        self.last = 0;
    }
    fn ok(&mut self, now: i64) -> bool {
        if now - self.last < self.min_gap || now - self.times[self.cursor] < 1000 {
            return false;
        }
        self.times[self.cursor] = now;
        self.cursor = (self.cursor + 1) % self.times.len();
        self.last = now;
        true
    }
}

struct Choreo {
    glow: Vec<f32>,
    disp: Vec<f32>,
    node_glow: Vec<f32>,
    ux: Vec<f32>,
    uy: Vec<f32>,
    uz: Vec<f32>,
    hash: Vec<f32>,
    scan_on: bool,
    scan_s: f32,
    scan_i: f32,
    scan_speed: f32,
    sax: f32,
    say: f32,
    saz: f32,

    d_faces: Vec<Face>,
    spread_ico: Vec<Face>,
    outer_edges: Vec<usize>,
    spoke_edges: Vec<usize>,

    d_pos: Vec<f32>,
    d_vel: Vec<f32>,
    d_target: Vec<f32>,
    armed: Vec<bool>,
    hi: Vec<bool>,
    edge_batch: Vec<i8>,
    batch_d_faces: Vec<usize>,
    loose_on: bool,
    stiff_until: i64,
    face_list: Vec<FaceFx>,

    rng: Rng,
    last_now: i64,
    last_kick: i64,
    last_snare: i64,
    last_hat: i64,
    last_down: i64,
    last_phrase: i64,
    last_section: i64,
    last_drop_kick: i64,
    last_face_wave: i64,
    last_scan: i64,
    last_kick_face: i64,
    face_rot: usize,
    snare_rot: usize,
    hat_idx: usize,
    kick_gate: RateGate,
    snare_gate: RateGate,
    hat_gate: RateGate,
}

impl Choreo {
    fn new(nodes: &[Node], edges: &[Edge], adj: &[Vec<Adj>]) -> Self {
        let ne = edges.len();
        let nn = nodes.len();
        let mut edge_of = HashMap::<usize, usize>::new();
        let mut ux = vec![0.0; ne];
        let mut uy = vec![1.0; ne];
        let mut uz = vec![0.0; ne];
        let mut hash = vec![0.0; ne];

        for e in edges {
            edge_of.insert(e.a * 64 + e.b, e.idx);
            let a = &nodes[e.a];
            let b = &nodes[e.b];
            let mx = (a.x + b.x) * 0.5;
            let my = (a.y + b.y) * 0.5;
            let mz = (a.z + b.z) * 0.5;
            let l = (mx * mx + my * my + mz * mz).sqrt();
            if l >= 1e-4 {
                ux[e.idx] = mx / l;
                uy[e.idx] = my / l;
                uz[e.idx] = mz / l;
            }
            hash[e.idx] = ((e.idx * 7919) % 1000) as f32 / 1000.0;
        }

        let centroid = |vs: &[usize]| -> [f32; 3] {
            let mut x = 0.0;
            let mut y = 0.0;
            let mut z = 0.0;
            for &v in vs {
                x += nodes[v].x;
                y += nodes[v].y;
                z += nodes[v].z;
            }
            let l = (x * x + y * y + z * z).sqrt().max(1e-6);
            [x / l, y / l, z / l]
        };
        let lattice = |out: &mut Vec<f32>, a: [f32; 3], b: [f32; 3], c: [f32; 3], n: usize| {
            for i in 1..n {
                for j in 1..(n - i) {
                    let wa = i as f32 / n as f32;
                    let wb = j as f32 / n as f32;
                    let wc = 1.0 - wa - wb;
                    out.push(a[0] * wa + b[0] * wb + c[0] * wc);
                    out.push(a[1] * wa + b[1] * wb + c[1] * wc);
                    out.push(a[2] * wa + b[2] * wb + c[2] * wc);
                }
            }
        };
        let pos = |v: usize| [nodes[v].x, nodes[v].y, nodes[v].z];

        // 20 треугольников внешнего икосаэдра
        let mut i_faces = Vec::new();
        for p in 0..12 {
            for q in (p + 1)..12 {
                for r in (q + 1)..12 {
                    if let (Some(&pq), Some(&qr), Some(&pr)) = (
                        edge_of.get(&(p * 64 + q)),
                        edge_of.get(&(q * 64 + r)),
                        edge_of.get(&(p * 64 + r)),
                    ) {
                        let c = centroid(&[p, q, r]);
                        let mut fill = Vec::new();
                        lattice(&mut fill, pos(p), pos(q), pos(r), 10);
                        i_faces.push(Face {
                            edges: vec![pq, qr, pr],
                            nodes: vec![p, q, r],
                            dx: c[0],
                            dy: c[1],
                            dz: c[2],
                            fill,
                        });
                    }
                }
            }
        }

        // 12 пятиугольников внутреннего додекаэдра (DFS 5-циклов по cls == 1)
        let mut d_faces = Vec::new();
        let mut seen_pent = HashSet::<Vec<usize>>::new();
        #[allow(clippy::too_many_arguments)]
        fn dfs(
            path: &mut Vec<usize>,
            edges: &[Edge],
            adj: &[Vec<Adj>],
            edge_of: &HashMap<usize, usize>,
            nodes: &[Node],
            seen: &mut HashSet<Vec<usize>>,
            out: &mut Vec<Face>,
        ) {
            let last = *path.last().unwrap();
            if path.len() == 5 {
                let a0 = last.min(path[0]);
                let b0 = last.max(path[0]);
                if let Some(&closing) = edge_of.get(&(a0 * 64 + b0)) {
                    if edges[closing].cls == 1 {
                        let mut key = path.clone();
                        key.sort_unstable();
                        if seen.insert(key) {
                            let mut es = Vec::with_capacity(5);
                            for h in 0..5 {
                                let u = path[h];
                                let v = path[(h + 1) % 5];
                                es.push(*edge_of.get(&(u.min(v) * 64 + u.max(v))).unwrap());
                            }
                            let mut mx = 0.0;
                            let mut my = 0.0;
                            let mut mz = 0.0;
                            for &v in path.iter() {
                                mx += nodes[v].x / 5.0;
                                my += nodes[v].y / 5.0;
                                mz += nodes[v].z / 5.0;
                            }
                            let cl = (mx * mx + my * my + mz * mz).sqrt().max(1e-6);
                            let mid = [mx, my, mz];
                            let mut fill = Vec::new();
                            for h in 0..5 {
                                let pa = [nodes[path[h]].x, nodes[path[h]].y, nodes[path[h]].z];
                                let pn = path[(h + 1) % 5];
                                let pb = [nodes[pn].x, nodes[pn].y, nodes[pn].z];
                                for i in 1..6 {
                                    for j in 1..(6 - i) {
                                        let wa = i as f32 / 6.0;
                                        let wb = j as f32 / 6.0;
                                        let wc = 1.0 - wa - wb;
                                        fill.push(mid[0] * wa + pa[0] * wb + pb[0] * wc);
                                        fill.push(mid[1] * wa + pa[1] * wb + pb[1] * wc);
                                        fill.push(mid[2] * wa + pa[2] * wb + pb[2] * wc);
                                    }
                                }
                            }
                            out.push(Face {
                                edges: es,
                                nodes: path.clone(),
                                dx: mx / cl,
                                dy: my / cl,
                                dz: mz / cl,
                                fill,
                            });
                        }
                    }
                }
                return;
            }
            for a in &adj[last] {
                if edges[a.edge_idx].cls != 1 || path.contains(&a.to) {
                    continue;
                }
                path.push(a.to);
                dfs(path, edges, adj, edge_of, nodes, seen, out);
                path.pop();
            }
        }
        for s0 in 12..32 {
            let mut p = vec![s0];
            dfs(&mut p, edges, adj, &edge_of, nodes, &mut seen_pent, &mut d_faces);
        }

        // Треугольники вразброс для 4 пачек отсоединения перед дропом
        let mut spread_ico = Vec::with_capacity(i_faces.len());
        if !i_faces.is_empty() {
            spread_ico.push(i_faces.remove(0));
            while !i_faces.is_empty() {
                let mut best = 0;
                let mut best_d = -1.0f32;
                for (i, f) in i_faces.iter().enumerate() {
                    let dmin = spread_ico
                        .iter()
                        .map(|o| 1.0 - (f.dx * o.dx + f.dy * o.dy + f.dz * o.dz))
                        .fold(f32::MAX, f32::min);
                    if dmin > best_d {
                        best_d = dmin;
                        best = i;
                    }
                }
                spread_ico.push(i_faces.remove(best));
            }
        }

        let shuffle = |mut v: Vec<usize>, seed: u32| {
            let mut r = Rng::new(seed);
            for i in (1..v.len()).rev() {
                let j = r.next_usize(i + 1);
                v.swap(i, j);
            }
            v
        };
        let outer_edges = shuffle(edges.iter().filter(|e| e.cls == 0).map(|e| e.idx).collect(), 99);
        let spoke_edges = shuffle(
            edges.iter().filter(|e| e.cls == 2 || e.cls == 3).map(|e| e.idx).collect(),
            77,
        );

        Self {
            glow: vec![0.0; ne],
            disp: vec![0.0; ne],
            node_glow: vec![0.0; nn],
            ux,
            uy,
            uz,
            hash,
            scan_on: false,
            scan_s: 0.0,
            scan_i: 0.0,
            scan_speed: 2.4,
            sax: 0.0,
            say: 1.0,
            saz: 0.0,
            d_faces,
            spread_ico,
            outer_edges,
            spoke_edges,
            d_pos: vec![0.0; ne],
            d_vel: vec![0.0; ne],
            d_target: vec![0.0; ne],
            armed: vec![false; ne],
            hi: vec![false; ne],
            edge_batch: vec![-1; ne],
            batch_d_faces: Vec::new(),
            loose_on: false,
            stiff_until: 0,
            face_list: Vec::new(),
            rng: Rng::new(4242),
            last_now: 0,
            last_kick: 0,
            last_snare: 0,
            last_hat: 0,
            last_down: 0,
            last_phrase: 0,
            last_section: 0,
            last_drop_kick: 0,
            last_face_wave: 0,
            last_scan: 0,
            last_kick_face: 0,
            face_rot: 0,
            snare_rot: 0,
            hat_idx: 0,
            kick_gate: RateGate::new(200, 5),
            snare_gate: RateGate::new(230, 4),
            hat_gate: RateGate::new(110, 6),
        }
    }

    fn reset(&mut self) {
        self.glow.fill(0.0);
        self.disp.fill(0.0);
        self.node_glow.fill(0.0);
        self.d_pos.fill(0.0);
        self.d_vel.fill(0.0);
        self.d_target.fill(0.0);
        self.armed.fill(false);
        self.hi.fill(false);
        self.edge_batch.fill(-1);
        self.batch_d_faces.clear();
        self.face_list.clear();
        self.loose_on = false;
        self.scan_on = false;
        self.stiff_until = 0;
        self.last_drop_kick = 0;
        self.last_kick = 0;
        self.last_snare = 0;
        self.last_hat = 0;
        self.last_down = 0;
        self.last_phrase = 0;
        self.last_section = 0;
        self.last_face_wave = 0;
        self.last_scan = 0;
        self.last_kick_face = 0;
        self.kick_gate.reset();
        self.snare_gate.reset();
        self.hat_gate.reset();
    }

    fn rand_unit(&mut self) -> [f32; 3] {
        let x = self.rng.gauss();
        let y = self.rng.gauss();
        let z = self.rng.gauss();
        let l = (x * x + y * y + z * z).sqrt().max(1e-4);
        [x / l, y / l, z / l]
    }

    fn add_face(&mut self, face_idx: usize, start: i64, dur_ms: f32, amp: f32) {
        if self.face_list.len() < 56 {
            self.face_list.push(FaceFx { face_idx, start, dur_ms, amp, env: 0.0 });
        }
    }

    fn face_wave(&mut self, now: i64, k: f32) {
        if self.face_list.len() > 26 || self.d_faces.is_empty() {
            return;
        }
        self.last_face_wave = now;
        let ax = self.rand_unit();
        let mut order: Vec<usize> = (0..self.d_faces.len()).collect();
        order.sort_by(|&a, &b| {
            let fa = &self.d_faces[a];
            let fb = &self.d_faces[b];
            let da = fa.dx * ax[0] + fa.dy * ax[1] + fa.dz * ax[2];
            let db = fb.dx * ax[0] + fb.dy * ax[1] + fb.dz * ax[2];
            da.total_cmp(&db)
        });
        for (r, fi) in order.into_iter().enumerate() {
            self.add_face(fi, now + (r as i64) * 40, 520.0, 0.7 + 0.3 * k);
        }
    }

    fn start_scan(&mut self, now: i64, k: f32, vertical: bool, bpm: f32) {
        self.last_scan = now;
        self.scan_on = true;
        self.scan_s = -1.15;
        self.scan_i = (0.7 + 0.5 * k).min(1.2);
        let b = if bpm > 40.0 { bpm } else { 120.0 };
        self.scan_speed = 2.3 * (b / 120.0).clamp(0.6, 1.5);
        if vertical {
            self.sax = 0.0;
            self.say = 1.0;
            self.saz = 0.0;
        } else {
            let a = self.rand_unit();
            self.sax = a[0];
            self.say = a[1];
            self.saz = a[2];
        }
    }

    fn pick_batches(&mut self) {
        self.batch_d_faces.clear();
        self.edge_batch.fill(-1);
        if self.spread_ico.is_empty() {
            return;
        }
        let start = self.rng.next_usize(self.spread_ico.len());
        let len = self.spread_ico.len();
        for j in 0..len {
            let f = &self.spread_ico[(start + j) % len];
            let b = (j / 5).min(3) as i8;
            for &e in &f.edges {
                if self.edge_batch[e] < 0 {
                    self.edge_batch[e] = b;
                }
            }
        }
        for (fi, f) in self.d_faces.iter().enumerate() {
            self.batch_d_faces.push(fi);
            for &e in &f.edges {
                if self.edge_batch[e] < 0 {
                    self.edge_batch[e] = 4;
                }
            }
        }
        self.loose_on = true;
    }

    fn release_soft(&mut self) {
        for i in 0..self.edge_batch.len() {
            if self.edge_batch[i] >= 0 {
                self.d_target[i] = 0.0;
                self.edge_batch[i] = -1;
            }
        }
        self.batch_d_faces.clear();
        self.loose_on = false;
    }

    fn on_drop(&mut self, now: i64, edges: &[Edge], bpm: f32) {
        if self.loose_on {
            self.stiff_until = now + 1500;
            for i in 0..edges.len() {
                if self.edge_batch[i] >= 0 {
                    self.d_target[i] = 0.0;
                    self.d_vel[i] -= 0.6;
                    self.armed[i] = edges[i].cls != 0;
                    self.hi[i] = self.d_pos[i] > 0.03;
                }
            }
            self.face_list.clear();
            let dfs: Vec<usize> = std::mem::take(&mut self.batch_d_faces);
            for fi in dfs {
                self.add_face(fi, now + 140, 560.0, 1.0);
            }
            self.edge_batch.fill(-1);
            self.loose_on = false;
        } else {
            self.face_wave(now, 1.0);
        }
        self.start_scan(now, 1.0, true, bpm);
    }

    #[allow(clippy::too_many_arguments)]
    fn update(
        &mut self,
        now: i64,
        dt0: f32,
        on: bool,
        energy: f32,
        tension: f32,
        calm: f32,
        outro: f32,
        drop_kick_at: i64,
        sec_e: f32,
        pulse: &PulseState,
        nodes: &mut [Node],
        edges: &[Edge],
    ) {
        if now == self.last_now {
            return;
        }
        self.last_now = now;
        let dt = dt0.clamp(0.001, 0.05);
        let tsec = (now % 1_000_000) as f32 / 1000.0;

        let dg = (-dt * 7.8).exp();
        for g in &mut self.glow {
            *g *= dg;
            if *g < 0.01 {
                *g = 0.0;
            }
        }
        let dn = (-dt * 7.2).exp();
        for ng in &mut self.node_glow {
            *ng *= dn;
        }

        let k = if on {
            ((0.3 + 0.7 * energy) * (1.0 - 0.8 * calm) * (1.0 - 0.7 * outro)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let hush = on && tension > 0.2;
        let big = self.scan_on || now - self.last_drop_kick < 1400 || now - self.last_face_wave < 1000;

        // 1) Бочка — ровно одна грань внутреннего додекаэдра (чёткий отклик только на подтверждённый сильный удар)
        if on && pulse.kick_at != self.last_kick && now - pulse.kick_at < 180 {
            self.last_kick = pulse.kick_at;
            let kp = pulse.kick_power.clamp(0.0, 1.2) * (0.55 + 0.45 * k);
            if kp > 0.42 && !self.d_faces.is_empty() && !big && self.kick_gate.ok(now) {
                self.last_kick_face = pulse.kick_at;
                let fi = (self.face_rot * 5 + 3) % self.d_faces.len();
                self.face_rot += 1;
                let amp = (0.85 + 0.15 * kp.min(1.0)) * if hush { 0.6 } else { 1.0 };
                self.add_face(fi, pulse.kick_at, 220.0, amp);
            }
        }
        // 2) Малый барабан — две спицы к ядру (молчит 95 мс после бочки)
        if on && pulse.snare_at != self.last_snare && now - pulse.snare_at < 180 {
            self.last_snare = pulse.snare_at;
            let sp = pulse.snare_power.clamp(0.0, 1.2) * (0.55 + 0.45 * k);
            if sp > 0.40 && !big && now - self.last_kick_face > 95 && self.snare_gate.ok(now) {
                let hs = if hush { 0.6 } else { 1.0 };
                if !self.spoke_edges.is_empty() {
                    for j in 0..2 {
                        let e = self.spoke_edges[(self.snare_rot * 2 + j) % self.spoke_edges.len()];
                        self.glow[e] = self.glow[e].max(0.82 * sp.min(1.0) * hs);
                    }
                }
                self.snare_rot += 1;
            }
        }
        // 3) Хэт — ровно одно ребро внешней оболочки (короткий чистый штрих)
        if on && pulse.hat_at != self.last_hat && now - pulse.hat_at < 140 {
            self.last_hat = pulse.hat_at;
            let hp = pulse.hat_power.clamp(0.0, 1.2) * (0.55 + 0.45 * k);
            if hp > 0.42 && !big && !self.outer_edges.is_empty() && self.hat_gate.ok(now) {
                let hs = if hush { 0.5 } else { 1.0 };
                let e = self.outer_edges[(self.hat_idx * 11) % self.outer_edges.len()];
                self.hat_idx += 1;
                self.glow[e] = self.glow[e].max((0.58 + 0.30 * hp.min(1.0)) * hs);
            }
        }
        if on && pulse.down_at != self.last_down && now - pulse.down_at < 300 {
            self.last_down = pulse.down_at;
        }
        if on && pulse.phrase_at != self.last_phrase && now - pulse.phrase_at < 400 {
            self.last_phrase = pulse.phrase_at;
            if !hush && energy > 0.35 && k > 0.35 && now - self.last_scan > 12_000 {
                self.start_scan(now, k * 0.8, false, pulse.bpm);
            }
        }
        if on && drop_kick_at > 0 && drop_kick_at != self.last_drop_kick {
            self.last_drop_kick = drop_kick_at;
            self.on_drop(now, edges, pulse.bpm);
        }
        if on && pulse.section_at != self.last_section && now - pulse.section_at < 600 {
            self.last_section = pulse.section_at;
            if !hush && now - self.last_drop_kick > 600 {
                if sec_e > 0.5 {
                    self.face_wave(now, 1.0);
                } else if energy > 0.25 && now - self.last_scan > 1500 {
                    self.start_scan(now, k * 0.6, false, pulse.bpm);
                }
            }
            if self.loose_on && tension < 0.35 && now - self.last_drop_kick > 1200 {
                self.release_soft();
            }
        }

        // Отсоединение пачек граней перед дропом
        if on && tension > 0.06 && !self.loose_on && now - self.last_drop_kick > 1500 {
            self.pick_batches();
        }
        if self.loose_on {
            if !on || tension < 0.02 {
                self.release_soft();
            } else {
                for i in 0..edges.len() {
                    let b = self.edge_batch[i];
                    if b < 0 {
                        continue;
                    }
                    let th = if b < 4 { 0.06 + 0.10 * b as f32 } else { 0.48 };
                    let amp = if b < 4 {
                        0.16 + 0.14 * self.hash[i]
                    } else {
                        0.10 + 0.08 * self.hash[i]
                    };
                    self.d_target[i] = amp * smooth01((tension - th) / 0.10);
                }
            }
        }

        // Пружинная физика смещения рёбер
        let stiff = now < self.stiff_until;
        let (kc, cc) = if stiff { (120.0, 9.5) } else { (26.0, 5.2) };
        for i in 0..edges.len() {
            let pos = self.d_pos[i];
            let mut vel = self.d_vel[i];
            if pos == 0.0 && vel == 0.0 && self.d_target[i] == 0.0 {
                self.disp[i] = 0.0;
                continue;
            }
            vel += (-kc * (pos - self.d_target[i]) - cc * vel) * dt;
            let np = pos + vel * dt;
            if np > 0.02 {
                self.hi[i] = true;
            }
            if self.armed[i] && self.hi[i] && np <= 0.0 {
                self.armed[i] = false;
                self.hi[i] = false;
                self.glow[i] = 1.0;
                let a = edges[i].a;
                let b = edges[i].b;
                self.node_glow[a] = 1.0;
                nodes[a].fire_at = now;
                self.node_glow[b] = 1.0;
                nodes[b].fire_at = now;
            }
            self.d_pos[i] = np;
            self.d_vel[i] = vel;
            if np.abs() < 0.0004 && vel.abs() < 0.004 && self.d_target[i] == 0.0 {
                self.d_pos[i] = 0.0;
                self.d_vel[i] = 0.0;
                self.armed[i] = false;
                self.hi[i] = false;
            }
            let sway = if self.d_target[i] > 0.02 {
                0.012 * (tsec * 2.2 + i as f32 * 1.3).sin()
            } else {
                0.0
            };
            self.disp[i] = self.d_pos[i] + sway;
        }

        // Огибающие граней
        let mut idx = 0;
        while idx < self.face_list.len() {
            let u = (now - self.face_list[idx].start) as f32 / self.face_list[idx].dur_ms;
            if u < 0.0 {
                self.face_list[idx].env = 0.0;
                idx += 1;
                continue;
            }
            if u > 1.0 {
                self.face_list.swap_remove(idx);
                continue;
            }
            let env = if u < 0.18 { u / 0.18 } else { (1.0 - u) / 0.82 };
            let val = self.face_list[idx].amp * env;
            self.face_list[idx].env = val;
            let fi = self.face_list[idx].face_idx;
            for &e in &self.d_faces[fi].edges {
                self.glow[e] = self.glow[e].max(val);
            }
            for &nd in &self.d_faces[fi].nodes {
                self.node_glow[nd] = self.node_glow[nd].max(val * 0.7);
            }
            idx += 1;
        }

        // Скан-линия
        if self.scan_on {
            self.scan_s += dt * self.scan_speed;
            if self.scan_s > 1.2 {
                self.scan_on = false;
            } else {
                for (i, nd) in nodes.iter().enumerate() {
                    if (nd.x * self.sax + nd.y * self.say + nd.z * self.saz - self.scan_s).abs()
                        < 0.07
                    {
                        self.node_glow[i] = self.node_glow[i].max(0.85 * self.scan_i);
                    }
                }
            }
        }
    }
}

// ── Main 3D Brain Engine (single-draw-call GPU mesh batching) ──

pub struct BrainEngine {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    adj: Vec<Vec<Adj>>,
    stars: Vec<Star>,

    // Плоские SoA-массивы ~5000 точек сети
    pt_x: Vec<f32>,
    pt_y: Vec<f32>,
    pt_z: Vec<f32>,
    pt_w: Vec<f32>,
    pt_t: Vec<f32>,
    pt_r: Vec<f32>,
    pt_j: Vec<f32>,
    pt_appear: Vec<f32>,
    pt_edge_idx: Vec<i32>,
    pt_core: Vec<bool>,
    pt_edge_out: Vec<bool>,

    choreo: Choreo,
    spin: SpinGovernor,
    rng: Rng,

    // Анимационное состояние
    start_at: i64,
    angle: f32,
    star_drift: f32,
    pulse_clock: f32,
    blink_clock: f32,
    mood: [f32; 8],
    tint_color: Color32,
    waves: VecDeque<(i64, f32)>,
    flash: Option<(i64, f32, Color32)>,
    squeeze: Option<[f32; 4]>,
    squeeze_at: i64,
    listens: Vec<ListenSpark>,
    typed_at: i64,
    last_listen_at: i64,
    active_at: i64,
    sleep: f32,
    say: Option<SayState>,
    pending_say: Option<String>,
    say_size: Vec2,
    say_side_last: bool,
    say_cell_last: f32,
    absorb: Option<AbsorbState>,
    tentacle: TentacleState,
    think_until: i64,
    spawn_from: Vec<usize>,
    poke_at: i64,
    poke_seed: i32,
    error_at: i64,
    last_kick_seen: i64,
    shock_at: i64,
    shock_power: f32,
    walkers: Vec<Walker>,
    edge_walk_cnt: Vec<u8>,
    edge_walk_pos: Vec<f32>,
    edge_walk_dir: Vec<f32>,
    edge_walk_total: usize,
    dim: f32,
    origin: Pos2,
    last_status: Option<DeckStatus>,
    sparks: Vec<Spark>,
    rewire_at: i64,
    rewire_front: f32,
    last_track: Option<String>,
    heart_at: i64,
    heart_burst: bool,
    scrub_at: i64,
    scrub_dir: f32,
    last_time_ms: i64,
    last_time_at: i64,
    was_playing: bool,
    last_drop_at: i64,
    last_drop_seq: u64,
    drop_kick_at: i64,
    yaw: f32,
    yaw_to: f32,
    yaw_dir: f32,
    rest_p: f32,
    say_shift: f32,
    tilt_off: f32,
    tilt_to: f32,
    last_section_at: i64,
    last_phrase_at: i64,
    last_down_at: i64,
    pub node_win: Vec<Pos2>,
    projected_outer_edges: Vec<BrainEdgeView>,
    projected_outer_verts: Vec<Pos2>,
    pub cell_px: f32,
    drawn_at: i64,

    // Переиспользуемые кадровые буферы (0 аллокаций на кадр)
    edge_u: Vec<f32>,
    grid_v: Vec<f32>,
    grid_d: Vec<f32>,
    grid_used: Vec<usize>,
    grid_n: usize,
    halos: Vec<[f32; 4]>,
    circle_tex: Option<TextureHandle>,
    halo_tex: Option<TextureHandle>,
    dot_font: HashMap<char, (i32, Vec<[i32; 2]>)>,
    last_click_pos: Option<(Pos2, i64)>,
}

impl BrainEngine {
    pub fn new() -> Self {
        let mut rand = Rng::new(2026_1016);
        let phi = (1.0 + 5.0_f32.sqrt()) * 0.5;
        let norm3 = |v: [f32; 3], r: f32| -> [f32; 3] {
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / l * r, v[1] / l * r, v[2] / l * r]
        };

        let mut nodes = Vec::with_capacity(33);
        // Внешний икосаэдр (12 вершин, радиус 0.95)
        for &a in &[-1.0_f32, 1.0] {
            for &b in &[-1.0_f32, 1.0] {
                for raw in [[0.0, a, b * phi], [a, b * phi, 0.0], [b * phi, 0.0, a]] {
                    let v = norm3(raw, 0.95);
                    nodes.push(Node {
                        x: v[0],
                        y: v[1],
                        z: v[2],
                        size: 1.6,
                        beat: rand.next_f32() * std::f32::consts::TAU,
                        appear: 0.0,
                        order: 0.0,
                        r: 0.0,
                        idx: 0,
                        fire_at: 0,
                        band: 0,
                    });
                }
            }
        }
        // Внутренний додекаэдр (20 вершин, радиус 0.52)
        for &a in &[-1.0_f32, 1.0] {
            for &b in &[-1.0_f32, 1.0] {
                for &c in &[-1.0_f32, 1.0] {
                    let v = norm3([a, b, c], 0.52);
                    nodes.push(Node {
                        x: v[0],
                        y: v[1],
                        z: v[2],
                        size: 1.0,
                        beat: rand.next_f32() * std::f32::consts::TAU,
                        appear: 0.0,
                        order: 0.0,
                        r: 0.0,
                        idx: 0,
                        fire_at: 0,
                        band: 0,
                    });
                }
            }
        }
        for &a in &[-1.0_f32, 1.0] {
            for &b in &[-1.0_f32, 1.0] {
                for raw in [
                    [0.0, a / phi, b * phi],
                    [a / phi, b * phi, 0.0],
                    [b * phi, 0.0, a / phi],
                ] {
                    let v = norm3(raw, 0.52);
                    nodes.push(Node {
                        x: v[0],
                        y: v[1],
                        z: v[2],
                        size: 1.0,
                        beat: rand.next_f32() * std::f32::consts::TAU,
                        appear: 0.0,
                        order: 0.0,
                        r: 0.0,
                        idx: 0,
                        fire_at: 0,
                        band: 0,
                    });
                }
            }
        }
        // Центральное ядро
        let hub = nodes.len();
        nodes.push(Node {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            size: 1.8,
            beat: 0.0,
            appear: 0.0,
            order: 0.0,
            r: 0.0,
            idx: hub,
            fire_at: 0,
            band: 0,
        });

        let dist = |a: &Node, b: &Node| -> f32 {
            ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
        };

        let mut edge_map: Vec<((usize, usize), Edge)> = Vec::new();
        let mut seen_e = HashSet::<(usize, usize)>::new();
        let mut link = |a: usize, b: usize, dotted: bool, rng: &mut Rng| {
            if a == b {
                return;
            }
            let key = (a.min(b), a.max(b));
            if seen_e.insert(key) {
                edge_map.push((
                    key,
                    Edge {
                        a: key.0,
                        b: key.1,
                        dotted,
                        phase: rng.next_f32(),
                        out: true,
                        idx: 0,
                        cls: 0,
                    },
                ));
            }
        };

        // Оболочки икосаэдра (0..12) и додекаэдра (12..32)
        for &(from, count) in &[(0usize, 12usize), (12usize, 20usize)] {
            let mut min_d = f32::MAX;
            for a in from..(from + count) {
                for b in (a + 1)..(from + count) {
                    min_d = min_d.min(dist(&nodes[a], &nodes[b]));
                }
            }
            for a in from..(from + count) {
                for b in (a + 1)..(from + count) {
                    if dist(&nodes[a], &nodes[b]) < min_d * 1.05 {
                        link(a, b, false, &mut rand);
                    }
                }
            }
        }
        // Спицы между слоями и к ядру
        for d in 12..32 {
            let mut ico_idx: Vec<usize> = (0..12).collect();
            ico_idx.sort_by(|&a, &b| dist(&nodes[d], &nodes[a]).total_cmp(&dist(&nodes[d], &nodes[b])));
            for &i in ico_idx.iter().take(3) {
                link(d, i, true, &mut rand);
            }
            link(hub, d, true, &mut rand);
        }

        let mut edges: Vec<Edge> = edge_map.into_iter().map(|(_, e)| e).collect();
        for (k, e) in edges.iter_mut().enumerate() {
            e.idx = k;
            e.cls = if e.b == hub {
                3
            } else if e.b < 12 {
                0
            } else if e.a >= 12 {
                1
            } else {
                2
            };
        }

        // Генерация точек вдоль рёбер + ядро + пыль
        struct RawPt {
            x: f32,
            y: f32,
            z: f32,
            w: f32,
            edge_idx: i32,
            t: f32,
            core: bool,
            j: f32,
            r: f32,
            at: f32,
            appear: f32,
        }
        let mut pts = Vec::<RawPt>::with_capacity(6200);
        let lens: Vec<f32> = edges.iter().map(|e| dist(&nodes[e.a], &nodes[e.b])).collect();
        for (k, e) in edges.iter().enumerate() {
            let a = &nodes[e.a];
            let b = &nodes[e.b];
            let steps = ((lens[k] * 80.0).round() as usize).max(10);
            for s in 0..=steps {
                if e.dotted && s % 3 == 1 {
                    continue;
                }
                if rand.next_f32() < 0.03 {
                    continue;
                }
                let t = s as f32 / steps as f32;
                let gx = rand.gauss();
                let gy = rand.gauss();
                let gz = rand.gauss();
                let x = a.x + (b.x - a.x) * t + gx * 0.006;
                let y = a.y + (b.y - a.y) * t + gy * 0.006;
                let z = a.z + (b.z - a.z) * t + gz * 0.006;
                pts.push(RawPt {
                    x,
                    y,
                    z,
                    w: if e.dotted { 0.95 } else { 1.1 },
                    edge_idx: k as i32,
                    t,
                    core: false,
                    j: 0.0,
                    r: (x * x + y * y + z * z).sqrt(),
                    at: 0.0,
                    appear: 0.0,
                });
            }
        }
        for _ in 0..900 {
            let r = rand.next_f32().powf(1.7) * 0.32;
            let u = rand.next_f32() * 2.0 - 1.0;
            let phi_a = rand.next_f32() * PI * 2.0;
            let s = (1.0 - u * u).max(0.0).sqrt();
            let x = s * phi_a.cos() * r;
            let y = u * r;
            let z = s * phi_a.sin() * r;
            pts.push(RawPt {
                x,
                y,
                z,
                w: 0.8,
                edge_idx: -1,
                t: 0.0,
                core: true,
                j: rand.next_f32() * std::f32::consts::TAU,
                r: (x * x + y * y + z * z).sqrt(),
                at: 0.0,
                appear: 0.0,
            });
        }
        for _ in 0..90 {
            let x = rand.gauss() * 0.9;
            let y = rand.gauss() * 0.9;
            let z = rand.gauss() * 0.9;
            pts.push(RawPt {
                x,
                y,
                z,
                w: 0.3,
                edge_idx: -1,
                t: 0.0,
                core: false,
                j: 0.0,
                r: (x * x + y * y + z * z).sqrt(),
                at: 0.0,
                appear: 0.0,
            });
        }

        // Dijkstra для порядка прорисовки и направления импульсов от ядра
        let dijkstra = |src: usize| -> Vec<f32> {
            let mut d = vec![f32::INFINITY; nodes.len()];
            d[src] = 0.0;
            let mut done = vec![false; nodes.len()];
            for _ in 0..nodes.len() {
                let mut u = None;
                for i in 0..nodes.len() {
                    if !done[i] && d[i].is_finite() && u.is_none_or(|bu| d[i] < d[bu]) {
                        u = Some(i);
                    }
                }
                let Some(u) = u else { break };
                done[u] = true;
                for (k, e) in edges.iter().enumerate() {
                    let v = if e.a == u {
                        Some(e.b)
                    } else if e.b == u {
                        Some(e.a)
                    } else {
                        None
                    };
                    if let Some(v) = v {
                        if d[u] + lens[k] < d[v] {
                            d[v] = d[u] + lens[k];
                        }
                    }
                }
            }
            d
        };

        let start = (0..nodes.len())
            .max_by(|&a, &b| nodes[a].x.total_cmp(&nodes[b].x))
            .unwrap_or(0);
        let mut t_dist = dijkstra(start);
        let max_t = t_dist
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(1.0_f32, f32::max);
        for v in &mut t_dist {
            if !v.is_finite() {
                *v = max_t;
            }
        }
        for p in &mut pts {
            p.at = if p.edge_idx >= 0 {
                let k = p.edge_idx as usize;
                let e = &edges[k];
                if t_dist[e.a] <= t_dist[e.b] {
                    t_dist[e.a] + p.t * lens[k]
                } else {
                    t_dist[e.b] + (1.0 - p.t) * lens[k]
                }
            } else if p.core {
                t_dist[hub] + p.r * 1.4
            } else {
                max_t * (0.75 + rand.next_f32() * 0.35)
            };
        }
        let end = pts.iter().map(|p| p.at).fold(1.0_f32, f32::max);
        for p in &mut pts {
            p.appear = p.at / end * 0.94;
        }
        let h_dist = dijkstra(hub);
        for (i, nd) in nodes.iter_mut().enumerate() {
            nd.appear = t_dist[i] / end * 0.94;
        }
        for e in &mut edges {
            let da = if h_dist[e.a].is_finite() { h_dist[e.a] } else { 0.0 };
            let db = if h_dist[e.b].is_finite() { h_dist[e.b] } else { 0.0 };
            e.out = da <= db;
        }

        let mut adj = vec![Vec::<Adj>::new(); nodes.len()];
        for (k, e) in edges.iter().enumerate() {
            adj[e.a].push(Adj { to: e.b, edge_idx: k, len: lens[k] });
            adj[e.b].push(Adj { to: e.a, edge_idx: k, len: lens[k] });
        }
        for (i, nd) in nodes.iter_mut().enumerate() {
            nd.order = ((nd.z.atan2(nd.x) / (PI * 2.0)) + 1.0).rem_euclid(1.0);
            nd.idx = i;
            nd.r = (nd.x * nd.x + nd.y * nd.y + nd.z * nd.z).sqrt();
            nd.band = if nd.r < 0.7 {
                i % 4
            } else {
                (4 + (nd.order * (BANDS - 4) as f32) as usize).min(BANDS - 1)
            };
        }

        let pt_count = pts.len();
        let mut pt_x = Vec::with_capacity(pt_count);
        let mut pt_y = Vec::with_capacity(pt_count);
        let mut pt_z = Vec::with_capacity(pt_count);
        let mut pt_w = Vec::with_capacity(pt_count);
        let mut pt_t = Vec::with_capacity(pt_count);
        let mut pt_r = Vec::with_capacity(pt_count);
        let mut pt_j = Vec::with_capacity(pt_count);
        let mut pt_appear = Vec::with_capacity(pt_count);
        let mut pt_edge_idx = Vec::with_capacity(pt_count);
        let mut pt_core = Vec::with_capacity(pt_count);
        let mut pt_edge_out = Vec::with_capacity(pt_count);
        for p in pts {
            pt_x.push(p.x);
            pt_y.push(p.y);
            pt_z.push(p.z);
            pt_w.push(p.w);
            pt_t.push(p.t);
            pt_r.push(p.r);
            pt_j.push(p.j);
            pt_appear.push(p.appear);
            pt_edge_idx.push(p.edge_idx);
            pt_core.push(p.core);
            pt_edge_out.push(if p.edge_idx >= 0 { edges[p.edge_idx as usize].out } else { false });
        }

        let mut sr = Rng::new(777);
        let mut stars: Vec<Star> = (0..160)
            .map(|_| Star {
                x: sr.next_f32(),
                y: sr.next_f32(),
                r: 0.5 + sr.next_f32().powf(2.4) * 1.5,
                tw: 0.6 + sr.next_f32() * 1.8,
                ph: sr.next_f32() * std::f32::consts::TAU,
                base: 0.25 + sr.next_f32() * 0.5,
                tint: sr.next_f32() < 0.18,
                appear: sr.next_f32() * 0.9,
                spark: false,
            })
            .collect();
        let mut spark_count = 0;
        for st in &mut stars {
            if st.r > 1.3 && spark_count < 12 {
                st.spark = true;
                spark_count += 1;
            }
        }

        let choreo = Choreo::new(&nodes, &edges, &adj);
        let ne = edges.len();
        let nn = nodes.len();
        let now = now_ms();

        Self {
            nodes,
            edges,
            adj,
            stars,
            pt_x,
            pt_y,
            pt_z,
            pt_w,
            pt_t,
            pt_r,
            pt_j,
            pt_appear,
            pt_edge_idx,
            pt_core,
            pt_edge_out,
            choreo,
            spin: SpinGovernor::new(),
            rng: Rng::new(98765),
            start_at: now,
            angle: 0.6,
            star_drift: 0.0,
            pulse_clock: 0.0,
            blink_clock: 0.0,
            mood: [1.0, 0.35, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0],
            tint_color: Color32::from_rgb(0xEF, 0x53, 0x50),
            waves: VecDeque::new(),
            flash: None,
            squeeze: None,
            squeeze_at: 0,
            listens: Vec::new(),
            typed_at: -1_000_000,
            last_listen_at: 0,
            active_at: now,
            sleep: 0.0,
            say: None,
            pending_say: None,
            say_size: Vec2::ZERO,
            say_side_last: false,
            say_cell_last: 0.0,
            absorb: None,
            tentacle: TentacleState::new(),
            think_until: 0,
            spawn_from: Vec::new(),
            poke_at: -1_000_000,
            poke_seed: 0,
            error_at: -1_000_000,
            last_kick_seen: 0,
            shock_at: 0,
            shock_power: 0.0,
            walkers: Vec::new(),
            edge_walk_cnt: vec![0; ne],
            edge_walk_pos: vec![0.0; ne * 4],
            edge_walk_dir: vec![0.0; ne * 4],
            edge_walk_total: 0,
            dim: 1.0,
            origin: Pos2::ZERO,
            last_status: None,
            sparks: Vec::new(),
            rewire_at: 0,
            rewire_front: 0.0,
            last_track: None,
            heart_at: 0,
            heart_burst: false,
            scrub_at: 0,
            scrub_dir: 0.0,
            last_time_ms: 0,
            last_time_at: 0,
            was_playing: false,
            last_drop_at: 0,
            last_drop_seq: 0,
            drop_kick_at: 0,
            yaw: 0.0,
            yaw_to: 0.0,
            yaw_dir: 1.0,
            rest_p: 0.0,
            say_shift: 0.0,
            tilt_off: 0.0,
            tilt_to: 0.0,
            last_section_at: 0,
            last_phrase_at: 0,
            last_down_at: 0,
            node_win: vec![Pos2::ZERO; nn],
            projected_outer_edges: Vec::with_capacity(30),
            projected_outer_verts: Vec::with_capacity(60),
            cell_px: 2.5,
            drawn_at: 0,
            edge_u: vec![0.0; ne],
            grid_v: Vec::new(),
            grid_d: Vec::new(),
            grid_used: Vec::new(),
            grid_n: 0,
            halos: Vec::with_capacity(64),
            circle_tex: None,
            halo_tex: None,
            dot_font: build_dot_font(),
            last_click_pos: None,
        }
    }

    pub fn record_click(&mut self, pos: Pos2) {
        self.last_click_pos = Some((pos, now_ms()));
    }

    pub fn wave(&mut self, s: f32) {
        let now = now_ms();
        self.waves.push_back((now, s));
        while self.waves.len() > 4 {
            self.waves.pop_front();
        }
        self.active_at = now;
    }

    pub fn say(&mut self, text: String) {
        self.pending_say = Some(text);
    }

    pub fn on_layout_mode_changed(&mut self) {
        self.say = None;
        self.pending_say = None;
        self.say_shift = 0.0;
        self.say_size = Vec2::ZERO;
        self.say_cell_last = 0.0;
        self.sparks.clear();
        self.halos.clear();
        for i in 0..self.grid_n {
            let idx = self.grid_used[i];
            if idx < self.grid_v.len() {
                self.grid_v[idx] = 0.0;
            }
        }
        self.grid_n = 0;
    }

    fn prepare_grid(&mut self, gsize: usize) {
        for i in 0..self.grid_n {
            let idx = self.grid_used[i];
            if idx < self.grid_v.len() {
                self.grid_v[idx] = 0.0;
            }
        }
        self.grid_n = 0;
        if self.grid_v.len() < gsize {
            self.grid_v.resize(gsize, 0.0);
            self.grid_d.resize(gsize, 0.0);
            self.grid_used.resize(gsize, 0);
            self.grid_v.fill(0.0);
        } else if self.grid_v.capacity() > 65_536 && gsize.saturating_mul(4) < self.grid_v.capacity() {
            let cap = gsize.max(4096);
            self.grid_v.truncate(cap);
            self.grid_d.truncate(cap);
            self.grid_used.truncate(cap);
            self.grid_v.shrink_to(cap);
            self.grid_d.shrink_to(cap);
            self.grid_used.shrink_to(cap);
        }
    }

    pub fn flash_color(&mut self, c: Color32, dur_ms: f32) {
        let now = now_ms();
        self.flash = Some((now, dur_ms, c));
        self.wave(0.8);
    }

    pub fn shake_error(&mut self, critical: Color32) {
        let now = now_ms();
        self.error_at = now;
        self.flash = Some((now, 650.0, critical));
        self.squeeze_at = now;
        self.squeeze = Some([0.0, 520.0, 0.07, 0.0]);
        self.active_at = now;
    }

    pub fn poke(&mut self) {
        let now = now_ms();
        self.poke_at = now;
        self.poke_seed = self.poke_seed.wrapping_add(1);
        self.spin.kick(0.08);
        self.active_at = now;
    }

    pub fn typed(&mut self) {
        let now = now_ms();
        self.typed_at = now;
        self.active_at = now;
        if now - self.last_listen_at >= 70 && self.listens.len() <= 10 {
            self.last_listen_at = now;
            self.listens.push(ListenSpark { start: now, node: -1, x: None });
        }
    }

    pub fn heart(&mut self, acc: Color32) {
        let now = now_ms();
        self.heart_at = now;
        self.heart_burst = false;
        self.flash = Some((now, 700.0, acc));
        self.active_at = now;
    }

    pub fn absorb(&mut self, motion: bool) {
        if !motion {
            return;
        }
        let now = now_ms();
        if let Some((pos, at)) = self.last_click_pos {
            if now - at < 1500 {
                // Храним оконные координаты, чтобы переход с подэкрана на Главную не смещал точку втягивания
                self.absorb = Some(AbsorbState {
                    start: now,
                    x: pos.x,
                    y: pos.y,
                    links: None,
                });
            }
        }
    }

    pub fn wake(&mut self, motion: bool) {
        if self.sleep > 0.5 && motion {
            self.wave(0.6);
            self.poke();
        }
        self.active_at = now_ms();
    }

    pub fn clear_transient(&mut self) {
        self.say = None;
        self.pending_say = None;
        self.absorb = None;
        self.tentacle.active = false;
        self.waves.clear();
        self.flash = None;
        self.sparks.clear();
    }

    pub fn is_animating(&self, decorative: bool) -> bool {
        if decorative {
            return !self.waves.is_empty() || self.flash.is_some();
        }
        self.say.is_some()
            || self.pending_say.is_some()
            || self.absorb.is_some()
            || self.tentacle.active
            || !self.waves.is_empty()
            || self.flash.is_some()
            || !self.sparks.is_empty()
    }

    pub fn halo_tex(&mut self, ctx: &Context) -> &TextureHandle {
        self.ensure_textures(ctx);
        self.halo_tex.as_ref().unwrap()
    }

    fn ensure_textures(&mut self, ctx: &Context) {
        if self.circle_tex.is_none() {
            let sz = 32usize;
            let mut pixels = vec![Color32::TRANSPARENT; sz * sz];
            for y in 0..sz {
                for x in 0..sz {
                    let dx = x as f32 + 0.5 - 16.0;
                    let dy = y as f32 + 0.5 - 16.0;
                    let d = (dx * dx + dy * dy).sqrt();
                    let a = (15.0 - d).clamp(0.0, 1.0);
                    let av = (a * 255.0).round() as u8;
                    pixels[y * sz + x] = Color32::from_rgba_premultiplied(av, av, av, av);
                }
            }
            let img = ColorImage { size: [sz, sz], pixels };
            self.circle_tex = Some(ctx.load_texture("brain_circle_32", img, TextureOptions::LINEAR));
        }
        if self.halo_tex.is_none() {
            let sz = 64usize;
            let mut pixels = vec![Color32::TRANSPARENT; sz * sz];
            for y in 0..sz {
                for x in 0..sz {
                    let dx = x as f32 + 0.5 - 32.0;
                    let dy = y as f32 + 0.5 - 32.0;
                    let u = ((dx * dx + dy * dy).sqrt() / 31.0).clamp(0.0, 1.0);
                    // 3-стоповый радиальный градиент (1.0 -> 0.32 -> 0.0) в sRGB-преумноженном пространстве.
                    let a = if u < 0.5 {
                        1.0 - (u / 0.5) * 0.68
                    } else {
                        0.32 * (1.0 - (u - 0.5) / 0.5)
                    };
                    let av = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                    pixels[y * sz + x] = Color32::from_rgba_premultiplied(av, av, av, av);
                }
            }
            let img = ColorImage { size: [sz, sz], pixels };
            self.halo_tex = Some(ctx.load_texture("brain_halo_64", img, TextureOptions::LINEAR));
        }
    }

    pub fn projected_outer_edges(&self) -> &[BrainEdgeView] {
        &self.projected_outer_edges
    }

    pub fn projected_outer_verts(&self) -> &[Pos2] {
        &self.projected_outer_verts
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        imm: &mut ImmersionState,
        dt: f32,
        interactive: bool,
        center: Vec2,
        scale_k: f32,
        light: f32,
        text_bottom_inset: f32,
        text_scale: f32,
        say_side: bool,
        calm_camera: bool,
        immersion_host: bool,
        portal_clip: Option<Rect>,
        alpha_mul: f32,
    ) {
        self.projected_outer_edges.clear();
        self.projected_outer_verts.clear();
        if !rect.is_finite() || rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        self.ensure_textures(ui.ctx());
        let circle_id = self.circle_tex.as_ref().unwrap().id();
        let halo_id = self.halo_tex.as_ref().unwrap().id();

        let now = now_ms();
        let dt = dt.clamp(0.001, 0.08);
        let motion = look.motion;
        let decorative = alpha_mul < 0.5;
        let draw_origin = rect.min;
        if !decorative {
            self.origin = draw_origin;
        }

        // Интеракция с курсором (короткий клик — волна); на macOS не перекрываем верхнюю полосу перетаскивания окна
        if interactive {
            let interact_r = if immersion_host && imm.depth < 0.25 && cfg!(target_os = "macos") {
                Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 30.0), rect.max)
            } else {
                rect
            };
            let resp = ui.interact(
                interact_r,
                ui.id().with(if immersion_host { "brain_imm" } else { "brain" }),
                Sense::click(),
            );
            if resp.hovered()
                && ui.input(|i| i.pointer.delta().length_sq() > 1.0) {
                    self.wake(motion);
                }
            if motion && resp.clicked() {
                self.wake(motion);
                self.wave(1.0);
                self.poke();
            }
        }

        let status = PLAYER.status();
        let playing = status == DeckStatus::Playing;
        let loading = matches!(status, DeckStatus::Opening | DeckStatus::Buffering);

        if self.last_status != Some(status) {
            if status == DeckStatus::Error {
                self.shake_error(p.critical);
            }
            if status == DeckStatus::Playing && self.last_status == Some(DeckStatus::Paused) && motion {
                self.wave(1.0);
                self.poke();
            }
            self.last_status = Some(status);
        }

        let track_id = PLAYER.current().map(|t| t.media_id);
        if track_id != self.last_track {
            let had_track = self.last_track.is_some();
            self.last_track = track_id;
            self.last_time_at = 0;
            self.scrub_at = 0;
            self.scrub_dir = 0.0;
            self.drop_kick_at = 0;
            self.last_drop_seq = pulse.drop_seq;
            self.last_drop_at = pulse.drop_at;
            self.last_kick_seen = pulse.kick_at;
            self.shock_at = 0;
            self.shock_power = 0.0;
            self.last_section_at = 0;
            self.last_phrase_at = 0;
            self.last_down_at = 0;
            self.spin.reset();
            self.choreo.reset();
            if had_track && motion {
                self.rewire_at = now;
                self.rewire_front = 0.0;
                self.spin.kick(0.10);
            }
        }

        let t_now = PLAYER.time_ms();
        if playing && self.was_playing && self.last_time_at > 0 {
            let jump = t_now - (self.last_time_ms + (now - self.last_time_at));
            if jump.abs() > 2500 {
                self.scrub_at = now;
                self.scrub_dir = if jump > 0 { 1.0 } else { -1.0 };
            }
        }
        if t_now != self.last_time_ms || !playing {
            self.last_time_ms = t_now;
            self.last_time_at = now;
        }
        self.was_playing = playing;

        // Покой на паузе
        let rest_target = if !playing
            && !loading
            && self.absorb.is_none()
            && status != DeckStatus::Error
            && now - self.error_at > 1500
        {
            1.0
        } else {
            0.0
        };
        let rest_dur = if rest_target > self.rest_p { 1.1 } else { 0.8 };
        self.rest_p += (rest_target - self.rest_p).clamp(-dt / rest_dur, dt / rest_dur);
        let rest_k = ease_in_out(self.rest_p);
        let fade = 1.0 - rest_k;

        let bass = if playing { pulse.bass } else { 0.0 };
        let st_d = if playing && motion && !pulse.map_active { pulse.st_drop } else { 0.0 };
        let drop = if motion { pulse.drop.max(st_d) * fade } else { 0.0 };
        let punch = if motion { pulse.punch(now) * (1.0 + 0.6 * drop) * fade } else { 0.0 };

        // Ударная волна (3D-пульсация) от центра — редко: только сильная бочка и не чаще раза в ~1,3 с
        if playing && motion && pulse.kick_at != self.last_kick_seen {
            self.last_kick_seen = pulse.kick_at;
            if pulse.kick_power >= 0.78 && pulse.kick_at - self.shock_at > 1300 {
                self.shock_at = pulse.kick_at;
                self.shock_power = pulse.kick_power;
            }
        }
        let kick_t = (now - self.shock_at) as f32 / 1000.0;
        let kick_front = kick_t / 0.32 * 1.4;
        let energy = if playing { pulse.energy.clamp(0.0, 1.0) } else { 0.0 };
        let tension = if motion {
            if pulse.map_active {
                pulse.tension * fade
            } else {
                pulse.tension.max(pulse.st_tension) * fade
            }
        } else {
            0.0
        };
        let inhale = if motion { pulse.st_inhale * fade } else { 0.0 };
        let kick_amp = if playing && motion && (0.0..=0.45).contains(&kick_t) {
            self.shock_power * (0.04 + 0.08 * energy + 0.15 * drop) * (1.0 - kick_t / 0.45)
        } else {
            0.0
        };

        // Дроп — взрыв, толчок через губернатор и однократный кувырок наклона
        let drop_hit = (pulse.drop_seq != self.last_drop_seq
            || (pulse.drop_at != self.last_drop_at && now - pulse.drop_at < 400))
            && now - self.drop_kick_at > 400;
        if playing && motion && drop_hit {
            self.last_drop_seq = pulse.drop_seq;
            self.last_drop_at = pulse.drop_at;
            self.drop_kick_at = now;
            self.spin.kick(0.18);
            self.wave(1.5);
            let cap = if immersion_host { 48 } else { 200 };
            let burst_n = if immersion_host { 12 } else { 24 };
            if self.sparks.len() < cap {
                for _ in 0..burst_n {
                    let i = self.rng.next_usize(self.nodes.len());
                    self.nodes[i].fire_at = now;
                    let nw = self.node_win[i];
                    self.sparks.push(Spark {
                        x: nw.x - self.origin.x,
                        y: nw.y - self.origin.y,
                        vx: (self.rng.next_f32() - 0.5) * 500.0,
                        vy: (self.rng.next_f32() - 0.5) * 500.0,
                        born: now,
                        life: 0.5 + self.rng.next_f32() * 0.4,
                    });
                }
            }
        }

        let sec_e = pulse.section_energy;
        let calm = (((0.5 - sec_e) / 0.3).clamp(0.0, 1.0)).max(pulse.st_calm * fade);
        let antic = if motion { pulse.antic * fade } else { 0.0 };
        let outro = if motion { pulse.outro * fade } else { 0.0 };

        if playing && motion && pulse.section_at != self.last_section_at && now - pulse.section_at < 600 {
            self.last_section_at = pulse.section_at;
            self.yaw_dir = if self.rng.next_f32() < 0.5 { -1.0 } else { 1.0 };
            self.yaw_to += self.yaw_dir * (PI * 0.5) * (0.7 + 0.6 * sec_e);
            self.tilt_to = (self.rng.next_f32() - 0.5) * 0.5 + if sec_e > 0.7 { 0.12 } else { -0.05 };
            self.wave(0.6 + 0.6 * sec_e);
            self.active_at = now;
        }
        if playing && motion && pulse.phrase_at != self.last_phrase_at && now - pulse.phrase_at < 400 {
            self.last_phrase_at = pulse.phrase_at;
            self.yaw_to += self.yaw_dir * 0.35 * (0.5 + sec_e);
            self.tilt_to = (self.tilt_to + (self.rng.next_f32() - 0.5) * 0.16).clamp(-0.3, 0.35);
        }
        if playing && motion && pulse.down_at != self.last_down_at && now - pulse.down_at < 300 {
            self.last_down_at = pulse.down_at;
            self.yaw_to += self.yaw_dir * 0.05 * (0.3 + energy + drop) * (1.0 - calm * 0.7);
        }

        self.yaw += (self.yaw_to - self.yaw) * (dt * (3.2 - 1.4 * calm) * (1.0 - rest_k)).min(1.0);
        let two_pi = 2.0 * PI;
        let turns = (self.yaw / two_pi).floor() * two_pi;
        if turns != 0.0 {
            self.yaw -= turns;
            self.yaw_to -= turns;
        }
        self.tilt_off += (self.tilt_to - self.tilt_off) * (dt * 1.6 * (1.0 - rest_k)).min(1.0);

        let bang_t = (now - self.drop_kick_at) as f32 / 1000.0;
        let bang = if self.drop_kick_at > 0 && (0.0..=2.5).contains(&bang_t) && motion {
            0.75 * (-bang_t * 3.2).exp() * (bang_t * 10.0).cos()
        } else {
            0.0
        };
        let bang_flash = if self.drop_kick_at > 0 && (0.0..=1.0).contains(&bang_t) && motion {
            (-bang_t * 4.0).exp()
        } else {
            0.0
        };
        let drop_t = (now - self.drop_kick_at).max(0) as f32 / 1000.0;
        let flip = if self.drop_kick_at > 0 && drop_t < 2.0 {
            0.38 * if drop_t < 0.55 {
                ease_out_cubic(drop_t / 0.55)
            } else {
                1.0 - smooth01((drop_t - 0.55) / 1.45)
            }
        } else {
            0.0
        };

        let target = if self.absorb.is_some() {
            MOOD_ABSORBING
        } else if now < self.think_until || loading {
            MOOD_THINKING
        } else if status == DeckStatus::Error || now - self.error_at < 1500 {
            MOOD_ERROR
        } else if playing {
            Mood {
                spin: (1.0 + energy * 0.55 + drop * 0.85 + tension * 0.9)
                    * (1.0 - 0.45 * calm)
                    * (1.0 - 0.6 * antic)
                    * (1.0 - 0.7 * outro),
                pulse: (0.22 + energy * 0.18 + drop * 0.25) * (1.0 - 0.4 * calm),
                heads: 1.0,
                dir: if tension > 0.25 { -1.0 } else { 1.0 },
                core: 1.1 + bass * 0.5 + drop * 0.45 + tension * 0.45,
                blink: 0.0,
                tint: 0.0,
                walk: 1.0,
            }
        } else if now - self.typed_at < 1400 {
            MOOD_LISTENING
        } else if status == DeckStatus::Paused {
            MOOD_PAUSED
        } else {
            MOOD_IDLE
        };
        if target.tint > 0.0 {
            self.tint_color = p.critical;
        }
        let tk = (dt * 3.0).min(1.0);
        let tv = [
            target.spin,
            target.pulse,
            target.heads,
            target.dir,
            target.core,
            target.blink,
            target.tint,
            target.walk,
        ];
        for i in 0..8 {
            if i == 2 || i == 3 {
                self.mood[i] = tv[i];
            } else {
                self.mood[i] += (tv[i] - self.mood[i]) * tk;
            }
        }
        let m_pulse = self.mood[1];
        let m_heads = self.mood[2];
        let m_dir = self.mood[3];
        let m_core = self.mood[4];
        let m_blink = self.mood[5];
        let m_tint = self.mood[6];
        let m_walk = self.mood[7];
        self.pulse_clock += dt * m_pulse;
        self.blink_clock += dt * 0.9;

        // Огоньки по рёбрам (walkers)
        if self.edge_walk_total > 0 {
            self.edge_walk_cnt.fill(0);
            self.edge_walk_total = 0;
        }
        if m_walk < 0.3 || !motion {
            self.walkers.clear();
        } else {
            let (count, speed) = if now < self.think_until || loading {
                (6usize, 2.0_f32)
            } else if playing {
                // Во время музыки минимум фонового шума, чтобы настоящие удары читались с кристальной точностью
                let c = if drop > 0.35 { 2usize } else { 1usize };
                (c, (1.15 + energy * 0.30) * (1.0 - 0.3 * calm))
            } else {
                (3, 1.6)
            };
            while self.walkers.len() > count {
                self.walkers.pop();
            }
            while self.walkers.len() < count {
                let from = if !self.spawn_from.is_empty() {
                    self.spawn_from[self.walkers.len() % self.spawn_from.len()]
                } else {
                    self.rng.next_usize(self.nodes.len())
                };
                if self.adj[from].is_empty() {
                    break;
                }
                let pick = self.rng.next_usize(self.adj[from].len());
                let o = &self.adj[from][pick];
                let t0 = if !self.spawn_from.is_empty() {
                    self.nodes[from].fire_at = now;
                    0.0
                } else {
                    self.rng.next_f32() * 0.5
                };
                self.walkers.push(Walker {
                    from,
                    to: o.to,
                    edge_idx: o.edge_idx,
                    len: o.len,
                    t: t0,
                });
            }
            self.spawn_from.clear();
            for w in &mut self.walkers {
                w.t += dt * speed / w.len.max(0.15);
                if w.t >= 1.0 {
                    if !playing {
                        self.nodes[w.to].fire_at = now;
                    }
                    let list: &[Adj] = &self.adj[w.to];
                    let opt_cnt = list.iter().filter(|a| a.to != w.from).count();
                    let chosen = if opt_cnt > 0 {
                        let pick = self.rng.next_usize(opt_cnt);
                        list.iter()
                            .filter(|a| a.to != w.from)
                            .nth(pick)
                            .unwrap_or(&list[0])
                    } else {
                        &list[self.rng.next_usize(list.len())]
                    };
                    w.from = w.to;
                    w.to = chosen.to;
                    w.edge_idx = chosen.edge_idx;
                    w.len = chosen.len;
                    w.t = 0.0;
                }
                let e = &self.edges[w.edge_idx];
                let pos = if e.a == w.from { w.t } else { 1.0 - w.t };
                let dir = if e.a == w.from { 1.0 } else { -1.0 };
                let c = self.edge_walk_cnt[w.edge_idx] as usize;
                if c < 4 {
                    let o = (w.edge_idx << 2) + c;
                    self.edge_walk_pos[o] = pos;
                    self.edge_walk_dir[o] = dir;
                    self.edge_walk_cnt[w.edge_idx] = (c + 1) as u8;
                    self.edge_walk_total += 1;
                }
            }
        }

        let asleep = !playing && !loading && self.absorb.is_none() && now - self.active_at > SLEEP_AFTER_MS;
        self.sleep += ((if asleep { 1.0 } else { 0.0 }) - self.sleep)
            * (dt * if asleep { 0.35 } else { 4.0 }).min(1.0);
        let dim_target = (if self.absorb.is_some() { 0.9 } else { 1.0 })
            * (1.0 - 0.5 * self.sleep)
            * (1.0 - 0.3 * rest_k);
        self.dim += (dim_target - self.dim) * (dt * 2.5).min(1.0);

        let alive_t = (now - self.start_at) as f32 / 1000.0 - (ASSEMBLE_MS - ALIVE_LEAD_MS) / 1000.0;
        let live = if !motion { 1.0 } else { smooth01(alive_t / ALIVE_S) };
        let _kt = (alive_t - KICK_DELAY) / KICK_TAU;
        let _kick_boot = if !motion || _kt <= 0.0 || _kt > 12.0 {
            0.0
        } else {
            KICK_AMP_INIT * _kt * (1.0 - _kt).exp()
        };
        let sq_age = (now - self.squeeze_at) as f32;
        let frozen = match self.squeeze {
            Some(sq) if sq[3] > 0.0 && sq_age < sq[3] => 0.0,
            _ => 1.0,
        };
        let scrub_k = (1.0 - (now - self.scrub_at) as f32 / 700.0).clamp(0.0, 1.0);
        if motion {
            let omega = self.spin.step(dt, playing, bass, calm, tension)
                * frozen
                * (1.0 - 0.8 * self.sleep)
                * (1.0 - rest_k)
                * (1.0 - 0.9 * inhale);
            let d_angle = omega * dt + self.scrub_dir * 3.0 * scrub_k * scrub_k * dt;
            self.angle = (self.angle + d_angle) % two_pi;
            self.star_drift = (self.star_drift + d_angle * 0.012).rem_euclid(1.0);
        }

        let choreo_tension = if pulse.map_active { pulse.tension * fade } else { 0.0 };
        self.choreo.update(
            now,
            dt,
            playing && motion,
            energy,
            choreo_tension,
            calm,
            outro,
            self.drop_kick_at,
            sec_e,
            pulse,
            &mut self.nodes,
            &self.edges,
        );

        let w = rect.width().max(1.0);
        let h = rect.height().max(1.0);
        let ppp = ui.ctx().pixels_per_point().max(1.0);
        let cell_phys = (CELL * ppp).round().max(2.0);
        let cell = cell_phys / ppp;
        self.cell_px = cell;
        let zt = (alive_t / ALIVE_S).clamp(0.0, 1.0);
        let zoom = if !motion { 1.0 } else { 1.0 + ZOOM_IN * (1.0 - zt).powi(3) };
        let shrink_k = if let Some(sq) = self.squeeze {
            let sqk = sq_age / sq[1];
            if sqk >= 1.0 {
                self.squeeze = None;
                0.0
            } else {
                sq[2] * if sqk < 0.18 { smooth01(sqk / 0.18) } else { 1.0 - smooth01((sqk - 0.18) / 0.82) }
            }
        } else {
            0.0
        };

        let time = (now % 10_000_000) as f32 / 1000.0;
        let imm_d = if immersion_host { imm.depth } else { 0.0 };
        let imm_ease = smooth01(imm_d);

        let (base_cx, base_cy, host_scale_k) = if immersion_host
            && imm.stage_rect.width() > 10.0
            && imm.stage_rect.height() > 10.0
        {
            let st = imm.stage_rect;
            let st_cx = st.left() - rect.left() + st.width() * 0.5;
            let st_cy = st.top() - rect.top() + st.height() * 0.45;
            let l_left = imm.layout_left;
            let full_cx = w * (0.50 - 0.25 * l_left);
            let full_cy = h * 0.48;
            let bcx = st_cx + (full_cx - st_cx) * imm_ease;
            let bcy = st_cy + (full_cy - st_cy) * imm_ease;
            let st_play_scale = if st.width() > st.height() * 1.2 { 1.3 } else { 1.15 };
            let st_base_r = st.width().min(st.height() * 0.92);
            let full_base_r = w.min(h * 0.92).max(1.0);
            let matched = (st_base_r / full_base_r) * st_play_scale;
            let max_left_scale = (w * 0.195) / (full_base_r * 0.36).max(1.0);
            let target_full = 1.12 + (max_left_scale.min(0.90) - 1.12) * l_left;
            let hsk = matched + (target_full - matched) * imm_ease;
            imm.brain_center = Some(Pos2::new(rect.left() + bcx, rect.top() + bcy));
            (bcx, bcy, hsk)
        } else {
            (w * center.x, h * center.y, scale_k)
        };

        let shake = if calm_camera { 0.0 } else { bang_flash * 12.0 };
        let say_on = self.say.is_some() || self.pending_say.is_some();
        self.say_shift += ((if say_on && say_side { 1.0 } else { 0.0 }) - self.say_shift) * (dt * 3.5).min(1.0);
        let cx = base_cx - smooth01(self.say_shift) * base_cx.min(w - base_cx) * 0.52
            + (time * 70.0).sin() * shake;
        let cy = base_cy + (time * 90.0).cos() * shake;

        let imm_scale = 1.0 + 0.08 * imm_ease * (0.35 + 0.65 * drop);
        let radius = w.min(h * 0.92)
            * 0.36
            * host_scale_k
            * imm_scale
            * zoom
            * (1.0 - shrink_k)
            * (1.0 - 0.05 * rest_k)
            * (1.0 + punch * (0.02 + 0.01 * energy) + drop * 0.06 + bang.max(0.0) * 0.08
                - tension * 0.12
                - antic * 0.06
                - outro * 0.10
                - 0.05 * calm
                - 0.04 * inhale);

        while let Some(&(at, _)) = self.waves.front() {
            if (now - at) as f32 > WAVE_MS {
                self.waves.pop_front();
            } else {
                break;
            }
        }
        let mut fronts = [[0.0_f32; 2]; 8];
        let mut fronts_n = 0usize;
        for &(at, s) in &self.waves {
            if fronts_n < fronts.len() {
                fronts[fronts_n] = [
                    ((now - at).max(0) as f32) / WAVE_MS * 1.35,
                    s * (1.0 - 0.5 * calm),
                ];
                fronts_n += 1;
            }
        }
        let fronts = &fronts[..fronts_n];

        let assemble = if !motion { 1.0 } else { ((now - self.start_at) as f32 / ASSEMBLE_MS).min(1.0) };
        let yaw = self.angle + self.yaw;
        let tilt = 0.32 + (time * 0.21).sin() * 0.08 * live + flip + self.tilt_off;
        let (ca, sa) = (yaw.cos(), yaw.sin());
        let (ct, stt) = (tilt.cos(), tilt.sin());

        // Подготовка буфера сетки точек
        let gw = (w / cell).ceil() as usize + 2;
        let gh = (h / cell).ceil() as usize + 2;
        let gsize = gw * gh;
        self.prepare_grid(gsize);
        self.halos.clear();

        let rw_front = if self.rewire_at > 0 && now - self.rewire_at < 900 {
            (now - self.rewire_at) as f32 / 900.0 * 1.05
        } else {
            -1.0
        };
        let prev_front = self.rewire_front;
        if rw_front >= 0.0 {
            self.rewire_front = rw_front;
        }

        let core_jit = 0.004 * live * (0.4 + punch * 0.9 + drop * 0.6);
        let core_swell = 1.0 + punch * 0.16;
        let core_absorb = self.absorb.as_ref().is_some_and(|ab| {
            let f = (now - ab.start) as f32 / ABSORB_MS;
            f > GROW_F && f < PULL_F
        });
        let core_mood_mul = 0.78 + 0.22 * m_core * (1.0 + 0.20 * (time * 3.2).sin() * (m_core - 1.2).max(0.0));
        // Дыхание ядра привязано к реальному удару pulse.beat(now), а не к произвольным системным часам
        let core_bpm_mul = if playing {
            0.94 + 0.16 * pulse.beat(now)
        } else {
            1.0
        };
        let core_sleep_mul = if self.sleep > 0.0 {
            1.0 - 0.35 * self.sleep * (0.5 + 0.5 * (time * 0.9).sin())
        } else {
            1.0
        };
        let core_total_mul = (if core_absorb { 1.25 } else { 1.0 }) * core_mood_mul * core_bpm_mul * core_sleep_mul;
        let outro_mul = if outro > 0.0 { 1.0 - 0.35 * outro } else { 1.0 };

        // 1) Растеризация ~5000 точек сети
        let assembled = assemble >= 1.0;
        if assembled {
            for e in &self.edges {
                self.edge_u[e.idx] = (self.pulse_clock + e.phase).rem_euclid(1.0);
            }
        }
        let jitter_active = core_jit > 0.0005;
        let sin_t = (time * 1.3).sin();
        let cos_t = (time * 1.1).cos();
        let inv_cell = 1.0 / cell;
        let gw_m1 = gw as i32 - 1;
        let gh_m1 = gh as i32 - 1;
        let has_kick = kick_amp > 0.0;
        let has_rewire = rw_front >= 0.0;
        let dir_pos = m_dir > 0.0;
        let head_thr = 0.045 * m_heads;
        let head_v = if playing { 1.18 } else { 1.6 };
        let walk_head_v = if playing { 1.38 } else { 1.75 };
        let walk_tail_k = if playing { 0.14 } else { 0.30 };

        for pi in 0..self.pt_x.len() {
            let appear_p = self.pt_appear[pi];
            let age = assemble - appear_p;
            if age < 0.0 {
                continue;
            }
            let mut x = self.pt_x[pi];
            let mut y = self.pt_y[pi];
            let mut z = self.pt_z[pi];
            let is_core = self.pt_core[pi];
            if is_core {
                if jitter_active {
                    let dj = (self.pt_j[pi] - std::f32::consts::PI) * 0.31;
                    x = x * core_swell + sin_t * dj * core_jit;
                    y = y * core_swell - cos_t * dj * core_jit;
                } else {
                    x *= core_swell;
                    y *= core_swell;
                }
            }
            let e_idx = self.pt_edge_idx[pi];
            let mut disp_val = 0.0;
            if e_idx >= 0 {
                let ei = e_idx as usize;
                disp_val = self.choreo.disp[ei];
                if disp_val != 0.0 {
                    x += self.choreo.ux[ei] * disp_val;
                    y += self.choreo.uy[ei] * disp_val;
                    z += self.choreo.uz[ei] * disp_val;
                }
            }
            if has_kick {
                let rr = if !is_core && disp_val == 0.0 {
                    self.pt_r[pi]
                } else {
                    (x * x + y * y + z * z).sqrt()
                };
                let dd = (rr - kick_front) * 7.142_857;
                let f = 1.0 + kick_amp * (-dd * dd).exp();
                x *= f;
                y *= f;
                z *= f;
            }
            let x1 = x * ca - z * sa;
            let z1 = x * sa + z * ca;
            let y2 = y * ct - z1 * stt;
            let z2 = y * stt + z1 * ct;
            let pk = 2.6 / (2.6 + z2).max(0.15);
            let sx = cx + x1 * radius * pk;
            let sy = cy + y2 * radius * pk;

            let mut v = self.pt_w[pi] * (0.35 + age * 22.0).min(1.0);
            if age < 0.018 {
                v = 1.6;
            }
            if e_idx >= 0 && assembled {
                let ei = e_idx as usize;
                let t_val = self.pt_t[pi];
                let along0 = if self.pt_edge_out[pi] { t_val } else { 1.0 - t_val };
                let along = if dir_pos { along0 } else { 1.0 - along0 };
                let m = ((along - self.edge_u[ei]) * m_heads).rem_euclid(1.0);
                if m.min(1.0 - m) < head_thr && v < head_v {
                    v = head_v;
                }
                if self.edge_walk_total > 0 {
                    let cnt = self.edge_walk_cnt[ei] as usize;
                    if cnt > 0 {
                        let base_o = ei << 2;
                        for wi in 0..cnt {
                            let d = (self.edge_walk_pos[base_o + wi] - t_val) * self.edge_walk_dir[base_o + wi];
                            if (-0.03..0.04).contains(&d) {
                                if v < walk_head_v {
                                    v = walk_head_v;
                                }
                                if !playing && (-0.005..0.012).contains(&d) {
                                    self.halos.push([sx, sy, cell * 4.2, 1.0]);
                                }
                            } else if (0.04..0.22).contains(&d) {
                                let tv = 1.0 + walk_tail_k * (1.0 - (d - 0.04) * 5.555_555_3);
                                if v < tv {
                                    v = tv;
                                }
                            }
                        }
                    }
                }
                if disp_val > 0.04 {
                    v *= 0.8;
                }
                let gl = self.choreo.glow[ei];
                if gl > 0.02 {
                    v = v.max(1.0 + 0.90 * gl);
                }
                if self.choreo.scan_on {
                    let dd = self.choreo.scan_s
                        - (self.pt_x[pi] * self.choreo.sax
                            + self.pt_y[pi] * self.choreo.say
                            + self.pt_z[pi] * self.choreo.saz);
                    if dd.abs() < 0.06 {
                        v = v.max(1.4 + 0.35 * self.choreo.scan_i);
                    } else if (0.06..=0.4).contains(&dd) {
                        v = v.max(1.0 + 0.4 * self.choreo.scan_i * (1.0 - (dd - 0.06) * 2.941_176_4));
                    }
                }
            }
            if is_core {
                v *= core_total_mul;
            }
            if outro_mul != 1.0 {
                v *= outro_mul;
            }
            if has_rewire {
                if appear_p > rw_front {
                    v *= 0.45;
                } else if rw_front - appear_p < 0.03 {
                    v = v.max(1.6);
                }
            }
            if !fronts.is_empty() {
                let pr = self.pt_r[pi];
                for fr in fronts {
                    if (pr - fr[0]).abs() < 0.045 {
                        v = v.max(1.45 + 0.3 * fr[1]);
                    }
                }
            }
            let gx = (sx * inv_cell).floor() as i32;
            let gy = (sy * inv_cell).floor() as i32;
            if v > 0.0 && gx >= -1 && gy >= -1 && gx < gw_m1 && gy < gh_m1 {
                let gk = ((gy + 1) as usize) * gw + (gx + 1) as usize;
                let o = self.grid_v[gk];
                if o == 0.0 && self.grid_n < self.grid_used.len() {
                    self.grid_used[self.grid_n] = gk;
                    self.grid_n += 1;
                }
                if o < v {
                    self.grid_v[gk] = v;
                    self.grid_d[gk] = z2;
                }
            }
        }

        // Хелперы проекции и записи в сетку для граней, узлов, эффектов
        let project = |x0: f32, y0: f32, z0: f32| -> (f32, f32, f32, f32) {
            let (mut x, mut y, mut z) = (x0, y0, z0);
            if has_kick {
                let r = (x * x + y * y + z * z).sqrt();
                let d = (r - kick_front) / 0.14;
                let f = 1.0 + kick_amp * (-d * d).exp();
                x *= f;
                y *= f;
                z *= f;
            }
            let x1 = x * ca - z * sa;
            let z1 = x * sa + z * ca;
            let y2 = y * ct - z1 * stt;
            let z2 = y * stt + z1 * ct;
            let pk = 2.6 / (2.6 + z2).max(0.15);
            (cx + x1 * radius * pk, cy + y2 * radius * pk, z2, pk)
        };

        macro_rules! put_grid {
            ($gx:expr, $gy:expr, $v:expr, $d:expr) => {{
                let gx_i: i32 = $gx;
                let gy_i: i32 = $gy;
                let vv: f32 = $v;
                if vv > 0.0 && gx_i >= -1 && gy_i >= -1 && gx_i < gw_m1 && gy_i < gh_m1 {
                    let gk = ((gy_i + 1) as usize) * gw + (gx_i + 1) as usize;
                    let o = self.grid_v[gk];
                    if o == 0.0 && self.grid_n < self.grid_used.len() {
                        self.grid_used[self.grid_n] = gk;
                        self.grid_n += 1;
                    }
                    if o < vv {
                        self.grid_v[gk] = vv;
                        self.grid_d[gk] = $d;
                    }
                }
            }};
        }

        // 2) Заливка подсвеченных внутренних пятиугольников
        if assembled {
            for fx in &self.choreo.face_list {
                if fx.env < 0.05 {
                    continue;
                }
                let fl = &self.choreo.d_faces[fx.face_idx].fill;
                let mut j = 0;
                while j + 2 < fl.len() {
                    let (qx, qy, qd, _) = project(fl[j], fl[j + 1], fl[j + 2]);
                    let tw = 0.6 + 0.4 * (time * 9.0 + j as f32 * 0.37).sin();
                    put_grid!((qx * inv_cell).floor() as i32, (qy * inv_cell).floor() as i32, 0.5 + fx.env * tw, qd);
                    j += 3;
                }
            }
        }

        // 3) Узлы-вершины (дышат полосой спектра + вспышки с ореолом)
        for i in 0..self.nodes.len() {
            let nd_x = self.nodes[i].x;
            let nd_y = self.nodes[i].y;
            let nd_z = self.nodes[i].z;
            let nd_size = self.nodes[i].size;
            let nd_beat = self.nodes[i].beat;
            let nd_appear = self.nodes[i].appear;
            let nd_order = self.nodes[i].order;
            let nd_r = self.nodes[i].r;
            let nd_band = self.nodes[i].band;

            let (px, py, pd, pkk) = project(nd_x, nd_y, nd_z);
            if !decorative {
                self.node_win[i] = Pos2::new(draw_origin.x + px, draw_origin.y + py);
            }
            let grow = if !motion {
                1.0
            } else {
                ((now - self.start_at) as f32 - nd_appear * ASSEMBLE_MS) / NODE_GROW_MS
            };
            if grow <= 0.0 {
                continue;
            }
            if rw_front >= 0.0 && nd_appear >= prev_front && nd_appear <= rw_front {
                self.nodes[i].fire_at = now;
            }
            let fire_at = self.nodes[i].fire_at;
            let fr = if fire_at > 0 { (now - fire_at) as f32 / 320.0 } else { 9.0 };
            let band = if playing { pulse.bands[nd_band] } else { 0.0 };
            let cg = self.choreo.node_glow[i];
            let r = (nd_size * 0.62
                + if !playing { (time * 1.4 + nd_beat).sin() * 0.12 } else { 0.0 }
                + if (0.0..=1.0).contains(&fr) { 0.55 * (1.0 - fr) * (1.0 - fr) } else { 0.0 }
                + band * (0.12 + 0.28 * drop)
                + cg * 0.45)
                * pkk;
            let g0x = (px * inv_cell).floor() as i32;
            let g0y = (py * inv_cell).floor() as i32;
            let ri = r.ceil() as i32;
            let mut node_v = 1.02_f32;
            if rw_front >= 0.0 && nd_appear > rw_front {
                node_v = 0.6;
            }
            if m_blink > 0.05 {
                let b = (self.blink_clock - nd_order).rem_euclid(1.0);
                if b < 0.07 {
                    node_v = 1.05 + 0.6 * m_blink;
                }
            }
            if (0.0..1.0).contains(&fr) {
                let env = (1.0 - fr) * (1.0 - fr);
                let fv = 1.05 + 0.72 * env;
                node_v = node_v.max(fv);
                self.halos.push([px, py, cell * (5.0 + nd_size * 2.0) * pkk, 1.15 * env]);
            }
            if cg > 0.05 {
                node_v = node_v.max(1.05 + 0.7 * cg);
                if cg > 0.3 {
                    self.halos.push([px, py, cell * (4.0 + nd_size * 2.0) * pkk, 0.9 * cg]);
                }
            }
            let pkn = (now - self.poke_at) as f32 / 350.0;
            if (0.0..=1.0).contains(&pkn) && cell_hash(i as f32 * 3.1, self.poke_seed as f32) < 0.3 {
                node_v = node_v.max(1.65 - 0.5 * pkn);
            }
            for f in fronts {
                if (nd_r - f[0]).abs() < 0.09 {
                    node_v = node_v.max(1.75);
                    self.halos.push([px, py, cell * (4.0 + nd_size * 2.0) * pkk, f[1]]);
                }
            }
            let r_sq = r * r;
            if grow >= 1.1 {
                for dy in -ri..=ri {
                    let dy2 = (dy * dy) as f32;
                    for dx in -ri..=ri {
                        if (dx * dx) as f32 + dy2 > r_sq {
                            continue;
                        }
                        put_grid!(g0x + dx, g0y + dy, node_v, pd - 0.05);
                    }
                }
            } else {
                let inv_r = 1.0 / r.max(1.0);
                for dy in -ri..=ri {
                    let dy2 = (dy * dy) as f32;
                    for dx in -ri..=ri {
                        let dd = (dx * dx) as f32 + dy2;
                        if dd > r_sq {
                            continue;
                        }
                        let at = 0.25 * dd.sqrt() * inv_r + 0.75 * cell_hash(dx as f32 + nd_beat * 13.0, dy as f32);
                        let age = grow - at;
                        if age < 0.0 {
                            continue;
                        }
                        let vv = if age < 0.12 { 1.4 } else { node_v };
                        put_grid!(g0x + dx, g0y + dy, vv, pd - 0.05);
                    }
                }
            }
        }
        if !decorative {
            self.drawn_at = now;
        }
        if immersion_host && !decorative && assembled {
            for e in &self.edges {
                if e.cls != 0 {
                    continue;
                }
                let a = &self.nodes[e.a];
                let b = &self.nodes[e.b];
                let disp = self.choreo.disp[e.idx];
                let ox = self.choreo.ux[e.idx] * disp;
                let oy = self.choreo.uy[e.idx] * disp;
                let oz = self.choreo.uz[e.idx] * disp;
                let (x0, y0, _, _) = project(a.x + ox, a.y + oy, a.z + oz);
                let (x1, y1, _, _) = project(b.x + ox, b.y + oy, b.z + oz);
                let p0 = Pos2::new(draw_origin.x + x0, draw_origin.y + y0);
                let p1 = Pos2::new(draw_origin.x + x1, draw_origin.y + y1);
                if p0.is_finite() && p1.is_finite() {
                    let mid = Pos2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
                    self.projected_outer_verts.push(p0);
                    self.projected_outer_verts.push(p1);
                    self.projected_outer_edges.push(BrainEdgeView {
                        p0,
                        p1,
                        mid,
                        glow: self.choreo.glow[e.idx],
                        disp,
                    });
                }
            }
        }

        // Хелпер: ближайшие вершины в координатах холста
        let nearest = |nodes: &[Node], bx: f32, by: f32, take: usize| -> Vec<usize> {
            let mut v: Vec<(usize, f32)> = nodes
                .iter()
                .enumerate()
                .map(|(i, nd)| {
                    let (qx, qy, _, _) = project(nd.x, nd.y, nd.z);
                    (i, (qx - bx).hypot(qy - by))
                })
                .collect();
            v.sort_by(|a, b| a.1.total_cmp(&b.1));
            v.into_iter().take(take).map(|(i, _)| i).collect()
        };

        // 4) Подключение к клику (absorb) — на декоративном фоне подэкранов сразу подчищаем устаревший absorb
        if decorative {
            if let Some(ab) = &self.absorb {
                if (now - ab.start) as f32 >= ABSORB_MS {
                    self.absorb = None;
                }
            }
            if !self.sparks.is_empty() {
                self.sparks.retain(|sp| (now - sp.born) < 900);
            }
        } else {
            if let Some(mut ab) = self.absorb.take() {
                let f = (now - ab.start) as f32 / ABSORB_MS;
                if f >= 1.0 {
                    if let Some(l) = ab.links {
                        self.spawn_from = l;
                    }
                    self.think_until = now + 1200;
                } else {
                    let bx = (ab.x - draw_origin.x).clamp(cell, (w - cell).max(cell));
                    let by = (ab.y - draw_origin.y).clamp(cell, (h - cell).max(cell));
                    let links = ab.links.get_or_insert_with(|| nearest(&self.nodes, bx, by, 3)).clone();
                    let reach = if f < GROW_F {
                        f / GROW_F
                    } else if f < PULL_F {
                        1.0
                    } else {
                        1.0 - (f - PULL_F) / (1.0 - PULL_F)
                    };
                    for (li, &ni) in links.iter().enumerate() {
                        let nd = &self.nodes[ni];
                        let (px, py, _, _) = project(nd.x, nd.y, nd.z);
                        let len = (bx - px).hypot(by - py);
                        let steps = ((len / cell).round() as usize).max(4);
                        let max_k = (steps as f32 * reach) as usize;
                        for k in 0..=max_k {
                            let t = k as f32 / steps as f32;
                            if !(k % 2 == 1 && t < reach - 0.05) {
                                let sx = px + (bx - px) * t;
                                let sy = py + (by - py) * t;
                                put_grid!(
                                    (sx * inv_cell).floor() as i32,
                                    (sy * inv_cell).floor() as i32,
                                    if t > reach - 0.05 { 1.6 } else { 1.0 },
                                    -0.6
                                );
                            }
                        }
                        if (GROW_F..PULL_F).contains(&f) {
                            let pf = (f - GROW_F) / (PULL_F - GROW_F);
                            for j in 0..4 {
                                let u = 1.0 - (pf * 3.2 + j as f32 * 0.25 + li as f32 * 0.13).rem_euclid(1.0);
                                let x = px + (bx - px) * u;
                                let y = py + (by - py) * u;
                                put_grid!((x * inv_cell).floor() as i32, (y * inv_cell).floor() as i32, 1.75, -0.8);
                                put_grid!(((x + cell) * inv_cell).floor() as i32, (y * inv_cell).floor() as i32, 1.4, -0.8);
                            }
                            self.nodes[ni].fire_at = now - (120.0 * self.rng.next_f32()) as i64;
                        }
                    }
                    // Пульсирующий кластер точек в месте клика во время втягивания трека в мозг
                    if (GROW_F..PULL_F).contains(&f) {
                        let pulse_r = cell * (1.2 + 0.6 * (time * 12.0).sin().abs());
                        for k in 0..5 {
                            let a = time * 4.5 + (k as f32 / 5.0) * std::f32::consts::TAU;
                            let qx = bx + a.cos() * pulse_r;
                            let qy = by + a.sin() * pulse_r;
                            put_grid!((qx * inv_cell).floor() as i32, (qy * inv_cell).floor() as i32, 1.65, -0.85);
                        }
                    }
                    self.absorb = Some(ab);
                }
            }
        }

        // 5) «Слушает» ввод в поиске
        let mut li = 0;
        while li < self.listens.len() {
            let f = ((now - self.listens[li].start) as f32 / LISTEN_MS).max(0.0);
            if f >= 1.0 {
                let ni = self.listens[li].node;
                if ni >= 0 {
                    self.nodes[ni as usize].fire_at = now;
                }
                self.listens.swap_remove(li);
                continue;
            }
            let bx = self.listens[li].x.unwrap_or(w * 0.5);
            let by = h - cell;
            if self.listens[li].node < 0 {
                let near = nearest(&self.nodes, bx, by, 5);
                if !near.is_empty() {
                    self.listens[li].node = near[self.rng.next_usize(near.len())] as isize;
                }
            }
            if self.listens[li].node >= 0 {
                let nd = &self.nodes[self.listens[li].node as usize];
                let (qx, qy, _, _) = project(nd.x, nd.y, nd.z);
                let u = smooth01(f);
                for k in 0..4 {
                    let t = (u - k as f32 * 0.04).clamp(0.0, 1.0);
                    let sx = bx + (qx - bx) * t;
                    let sy = by + (qy - by) * t;
                    let vv = if k > 0 { 1.35 - k as f32 * 0.1 } else { 1.75 };
                    put_grid!((sx * inv_cell).floor() as i32, (sy * inv_cell).floor() as i32, vv, -0.8);
                }
            }
            li += 1;
        }

        // 7) Сердце из точек на лайк + искры (только на основном Brain, не на 8%-фоне подэкранов)
        if !decorative && motion && assembled {
            let hk = now - self.heart_at;
            if self.heart_at > 0 && (0..=1100).contains(&hk) {
                let grow = ease_out_cubic(hk as f32 / 260.0);
                let sc = cell * 2.0 * grow;
                if hk <= 850 {
                    for (hy, row) in HEART.iter().enumerate() {
                        for (hx, ch) in row.bytes().enumerate() {
                            if ch != b'1' {
                                continue;
                            }
                            let x = cx + (hx as f32 - 4.0) * sc;
                            let y = cy + (hy as f32 - 3.5) * sc;
                            for dy in 0..=1 {
                                for dx in 0..=1 {
                                    put_grid!(
                                        ((x + dx as f32 * cell * grow) * inv_cell).floor() as i32,
                                        ((y + dy as f32 * cell * grow) * inv_cell).floor() as i32,
                                        1.25,
                                        -0.9
                                    );
                                }
                            }
                        }
                    }
                } else if !self.heart_burst {
                    self.heart_burst = true;
                    for (hy, row) in HEART.iter().enumerate() {
                        for (hx, ch) in row.bytes().enumerate() {
                            if ch == b'1' {
                                let x = cx + (hx as f32 - 4.0) * cell * 2.0;
                                let y = cy + (hy as f32 - 3.5) * cell * 2.0;
                                let dx0 = x - cx;
                                let dy0 = y - cy + 0.01;
                                let l0 = dx0.hypot(dy0).max(1.0);
                                let sp = radius * (0.8 + self.rng.next_f32());
                                self.sparks.push(Spark {
                                    x,
                                    y,
                                    vx: dx0 / l0 * sp,
                                    vy: dy0 / l0 * sp,
                                    born: now,
                                    life: 0.8,
                                });
                            }
                        }
                    }
                }
            }
            let drag = 0.94_f32.powf(dt * 60.0);
            let mut si = 0;
            while si < self.sparks.len() {
                let age = (now - self.sparks[si].born) as f32 / 1000.0;
                if age > self.sparks[si].life {
                    self.sparks.swap_remove(si);
                    continue;
                }
                let sp = &mut self.sparks[si];
                sp.x += sp.vx * dt;
                sp.y += sp.vy * dt;
                sp.vx *= drag;
                sp.vy *= drag;
                let vv = 1.75 * (1.0 - age / sp.life) + 0.2;
                put_grid!((sp.x * inv_cell).floor() as i32, (sp.y * inv_cell).floor() as i32, vv, -0.8);
                si += 1;
            }
        }

        // Цветовая температура от тембра и вспышек
        let tint = m_tint * (0.75 + 0.25 * (time * 4.0).sin());
        let bright = if playing && motion { (pulse.brightness - 0.5) * 2.0 } else { 0.0 };
        let timbre = if bright >= 0.0 {
            lerp_color(p.acc, p.c2, bright * 0.35)
        } else {
            lerp_color(p.acc, p.c3, -bright * 0.30)
        };
        // В светлой теме пик вспышек остаётся живым акцентом (не чёрной сажей)
        let hi_col = if p.dark { Color32::WHITE } else { p.acc };
        let flash_white = if p.dark {
            (0.85 - 0.28 * p.fx_boost().max(0.0)).clamp(0.50, 0.85)
        } else {
            0.35
        };
        let struct_col = if !p.dark && !p.covered && look.accent == Accent::Auto {
            Color32::from_rgb(0x2E, 0x33, 0x40)
        } else if !p.dark {
            lerp_color(Color32::from_rgb(0x2E, 0x33, 0x40), timbre, 0.65)
        } else {
            timbre
        };
        let mut base = lerp_color(lerp_color(struct_col, self.tint_color, tint), hi_col, bang_flash * flash_white);
        if st_d > 0.0 {
            base = lerp_color(base, p.acc, 0.35 * st_d);
        }
        let dim_ef = self.dim * (1.0 - 0.6 * calm);
        if let Some((at, dur, c)) = self.flash {
            let ff = ((now - at) as f32 / dur).max(0.0);
            if ff >= 1.0 {
                self.flash = None;
            } else {
                let env = if ff < 0.2 { ff / 0.2 } else { 1.0 - (ff - 0.2) / 0.8 }.clamp(0.0, 1.0);
                base = lerp_color(base, c, env * 0.85);
            }
        }

        // Фраза матричным шрифтом (смена трека) — не тратим её на 8%-фоне подэкранов
        let say_cell_phys = (cell_phys * text_scale).round().max(2.0);
        let say_cell = say_cell_phys / ppp;
        let say_cx = if say_side {
            base_cx - base_cx.min(w - base_cx) * 0.52
        } else {
            cx
        };
        if decorative {
            self.pending_say = None;
        } else {
            if let Some(text) = self.pending_say.take() {
                if motion {
                    self.say = layout_say(
                        &self.dot_font,
                        &mut self.rng,
                        &text,
                        w,
                        h - text_bottom_inset,
                        say_cell,
                        say_cx,
                        cy,
                        radius,
                        now,
                        say_side,
                    );
                    self.say_size = Vec2::new(w, h);
                    self.say_side_last = say_side;
                    self.say_cell_last = say_cell;
                }
            }
            if let Some(ref s) = self.say {
                let layout_changed = (w - self.say_size.x).abs() > 4.0
                    || (h - self.say_size.y).abs() > 4.0
                    || say_side != self.say_side_last
                    || (say_cell - self.say_cell_last).abs() > 0.05;
                if !s.text.is_empty() && layout_changed {
                    let txt = s.text.clone();
                    let st_at = s.start;
                    self.say = layout_say(
                        &self.dot_font,
                        &mut self.rng,
                        &txt,
                        w,
                        h - text_bottom_inset,
                        say_cell,
                        say_cx,
                        cy,
                        radius,
                        st_at,
                        say_side,
                    );
                    self.say_size = Vec2::new(w, h);
                    self.say_side_last = say_side;
                    self.say_cell_last = say_cell;
                }
            }
        }

        // ── GPU Mesh Batching (всё в 2–3 draw call) ──
        let clip_r = portal_clip.unwrap_or(rect);
        let painter = ui.painter_at(clip_r);

        // A) Мягкое свечение ядра + ореолы узлов (halo_tex)
        let fxb = p.fx_boost();
        let fx_pos = fxb.max(0.0);
        let fx_mul = if fxb >= 0.0 { 1.0 + 0.70 * fxb } else { 1.0 + 0.95 * fxb };
        let mut halo_mesh = Mesh::with_texture(halo_id);
        halo_mesh.vertices.reserve(8 + self.halos.len() * 4);
        halo_mesh.indices.reserve(18 + self.halos.len() * 6);
        if light > 0.0 && motion {
            let eff = ((0.12 + 0.5 * tension + 0.45 * drop + 0.15 * bang_flash) * light * fx_mul).min(1.0);
            if eff > 0.02 {
                let lc = if !p.dark {
                    if p.covered {
                        p.glow
                    } else {
                        lerp_color(p.acc, Color32::from_rgb(0xD8, 0xDF, 0xEC), 0.55)
                    }
                } else if look.accent == Accent::Auto && p.covered {
                    lerp_color(p.glow, Color32::WHITE, 0.14)
                } else {
                    Color32::from_rgb(0xC8, 0xCE, 0xDA)
                };
                let glow_r = radius * (0.50 + 0.14 * fx_pos);
                let theme_glow = if p.dark { 1.0 } else { 0.62 };
                let ga = (eff * (0.13 + 0.13 * fx_pos) * theme_glow * if fxb < 0.0 { 1.0 + fxb * 0.7 } else { 1.0 }).clamp(0.0, 0.26 + 0.20 * fx_pos);
                crate::ui::immersion::add_halo_oct(
                    &mut halo_mesh,
                    rect.left() + cx,
                    rect.top() + cy,
                    glow_r,
                    with_alpha(lc, ga),
                );
            }
        }
        if !self.halos.is_empty() {
            let hc = if p.dark {
                lerp_color(base, Color32::WHITE, 0.42)
            } else if p.covered {
                p.glow
            } else {
                p.acc
            };
            let h_alpha = if p.dark { 0.22 } else { 0.16 };
            for hl in &self.halos {
                let rad = hl[2] * (0.5 + 0.22 * fx_pos);
                let a = (h_alpha * fx_mul * hl[3]).clamp(0.0, 1.0);
                if rad >= 1.0 && a >= 0.01 {
                    add_quad(&mut halo_mesh, rect.left() + hl[0], rect.top() + hl[1], rad, with_alpha(hc, a));
                }
            }
        }
        let alpha_mul = alpha_mul.clamp(0.0, 1.0);
        if alpha_mul < 0.005 {
            return;
        }
        let scale_mesh_alpha = |mesh: &mut Mesh| {
            if alpha_mul < 0.995 {
                for v in &mut mesh.vertices {
                    let a = ((v.color.a() as f32) * alpha_mul).round().clamp(0.0, 255.0) as u8;
                    v.color = Color32::from_rgba_premultiplied(
                        ((v.color.r() as f32) * alpha_mul).round() as u8,
                        ((v.color.g() as f32) * alpha_mul).round() as u8,
                        ((v.color.b() as f32) * alpha_mul).round() as u8,
                        a,
                    );
                }
            }
        };

        if !halo_mesh.indices.is_empty() {
            scale_mesh_alpha(&mut halo_mesh);
            painter.add(Shape::mesh(halo_mesh));
        }

        // B) Звёздное поле + 4-лучевые искры (circle_tex)
        let mut star_mesh = Mesh::with_texture(circle_id);
        star_mesh.vertices.reserve(self.stars.len() * 6);
        star_mesh.indices.reserve(self.stars.len() * 9);
        let since = if !motion { 99.0 } else { alive_t };
        if since > 0.0 {
            let drift = self.star_drift;
            for st in &self.stars {
                let vis = smooth01((since - st.appear * 0.2) / (ALIVE_S * 0.8));
                if vis <= 0.0 {
                    continue;
                }
                let star_k = if p.dark {
                    1.0
                } else if st.tint {
                    0.70
                } else {
                    0.34
                };
                let a = (vis * st.base * (0.55 + 0.45 * (time * st.tw + st.ph).sin()) * dim_ef * fx_mul * star_k).clamp(0.0, 1.0);
                if a <= 0.03 {
                    continue;
                }
                let sx = rect.left() + (st.x - drift).rem_euclid(1.0) * w;
                let sy = rect.top() + st.y * h;
                let r = st.r.max(0.75);
                let col = if st.tint {
                    base
                } else if p.dark {
                    p.txt
                } else {
                    Color32::from_rgb(0x52, 0x58, 0x66)
                };
                add_quad(&mut star_mesh, sx, sy, r * CIRCLE_QUAD_SCALE, with_alpha(col, a));
                if st.spark && (p.dark || st.tint) {
                    let l_ray = r * (5.2 + 1.6 * fx_pos);
                    let hw = (r * (0.28 + 0.08 * fx_pos)).max(0.5);
                    let c_mid = with_alpha(col, (a * (0.55 + 0.30 * fx_pos)).min(1.0));
                    let c_tip = Color32::TRANSPARENT;
                    add_ray(&mut star_mesh, sx, sy, sx - l_ray, sy, hw, c_mid, c_tip);
                    add_ray(&mut star_mesh, sx, sy, sx + l_ray, sy, hw, c_mid, c_tip);
                    add_ray(&mut star_mesh, sx, sy, sx, sy - l_ray, hw, c_mid, c_tip);
                    add_ray(&mut star_mesh, sx, sy, sx, sy + l_ray, hw, c_mid, c_tip);
                }
            }
        }
        if !star_mesh.indices.is_empty() {
            scale_mesh_alpha(&mut star_mesh);
            painter.add(Shape::mesh(star_mesh));
        }

        // C) Все клетки сети + матричная фраза (один Mesh из точных пиксельных квадратов без круговой текстуры)
        let dot_phys = (cell_phys * 0.72).round().max(1.0).min(cell_phys - 1.0);
        let dot_hot_phys = (dot_phys * 1.35).round().max(dot_phys + 1.0).min(cell_phys);
        let dot = dot_phys / ppp;
        let dot_hot = dot_hot_phys / ppp;
        let origin_x = (rect.left() * ppp).round() / ppp;
        let origin_y = (rect.top() * ppp).round() / ppp;
        let off = ((cell_phys - dot_phys) * 0.5).floor() / ppp;
        let off_hot = ((cell_phys - dot_hot_phys) * 0.5).floor() / ppp;
        let split = bang_flash * 3.4;
        let split_px = (split * ppp).round() / ppp;
        let hot_col = lerp_color(base, hi_col, 0.95);

        let mut dot_mesh = Mesh::default();
        dot_mesh.vertices.reserve(self.grid_n * 4);
        dot_mesh.indices.reserve(self.grid_n * 6);

        let do_split = split_px > 0.7 && (p.c2 != p.acc || p.c3 != p.acc);
        let mut split_l = if do_split {
            let mut m = Mesh::default();
            m.vertices.reserve(self.grid_n * 4);
            m.indices.reserve(self.grid_n * 6);
            Some(m)
        } else {
            None
        };
        let mut split_r = if do_split {
            let mut m = Mesh::default();
            m.vertices.reserve(self.grid_n * 4);
            m.indices.reserve(self.grid_n * 6);
            Some(m)
        } else {
            None
        };

        for i in 0..self.grid_n {
            let k = self.grid_used[i];
            let v = self.grid_v[k];
            let depth = self.grid_d[k];
            let near = (0.5 - depth * 0.55).clamp(0.0, 1.0);
            let hot = v > 1.3;
            let is_line = v >= 0.95 && !hot;
            let gx = (k % gw) as i32 - 1;
            let gy = (k / gw) as i32 - 1;

            let (x0, y0, sz, col) = if v >= 1.7 {
                (
                    origin_x + gx as f32 * cell + off_hot,
                    origin_y + gy as f32 * cell + off_hot,
                    dot_hot,
                    hot_col,
                )
            } else {
                let c01 = p.contrast01();
                let mix = if hot {
                    0.9 - 0.14 * c01
                } else {
                    near * if is_line { 0.6 - 0.12 * c01 } else { 0.4 - 0.12 * c01 }
                };
                let line_mul = if fxb >= 0.0 { 1.0 + 0.35 * fxb } else { 1.0 + 0.80 * fxb };
                let alpha = ((0.25 + near * 0.75) * v.min(1.0) * if is_line { 1.15 * line_mul } else { line_mul }).clamp(0.10, 1.0);
                let bright_k = if hot { 0.55 + 0.45 * dim_ef } else { dim_ef };
                (
                    origin_x + gx as f32 * cell + off,
                    origin_y + gy as f32 * cell + off,
                    dot,
                    with_alpha(lerp_color(base, hi_col, mix), (alpha * bright_k).min(1.0)),
                )
            };
            add_pixel_rect(&mut dot_mesh, x0, y0, sz, col);
            if do_split {
                let a_frac = (col.a() as f32 / 255.0 * (0.28 + 0.28 * fx_pos) * if fxb < 0.0 { 1.0 + fxb } else { 1.0 }).clamp(0.0, 1.0);
                if let Some(ml) = split_l.as_mut() {
                    add_pixel_rect(ml, x0 - split_px, y0, sz, with_alpha(p.c3, a_frac));
                }
                if let Some(mr) = split_r.as_mut() {
                    add_pixel_rect(mr, x0 + split_px, y0, sz, with_alpha(p.c2, a_frac));
                }
            }
        }

        // Матричная фраза (вылетает из ядра и возвращается — только на основном Brain)
        let mut clear_say = false;
        if !decorative {
            if let Some(ref s) = self.say {
                let k = (now - s.start) as f32;
                let back = s.out_end + SAY_HOLD;
                let dx_say = if say_side { 0.0 } else { cx - s.origin_cx };
                let dy_say = if say_side { 0.0 } else { cy - s.origin_cy };
                let say_full = lerp_color(base, hi_col, 0.85);
                let say_mid = with_alpha(say_full, 0.85);
                let say_dot_phys = (say_cell_phys * 0.72).round().max(1.0).min(say_cell_phys - 1.0);
                let say_dot_hot_phys = (say_dot_phys * 1.35).round().max(say_dot_phys + 1.0).min(say_cell_phys);
                let say_dot = say_dot_phys / ppp;
                let say_dot_hot = say_dot_hot_phys / ppp;
                let snap_px = |v: f32, d: f32| ((v - d * 0.5) * ppp).round() / ppp;
                for d in &s.dots {
                    let f = if k < back {
                        ease_out_cubic(((k - d[2]) / SAY_OUT).max(0.0))
                    } else {
                        let t = ((k - back - d[3]) / SAY_IN).clamp(0.0, 1.0);
                        1.0 - t * t
                    };
                    if f <= 0.0 {
                        continue;
                    }
                    let tx = d[0] + dx_say;
                    let ty = d[1] + dy_say;
                    let x = rect.left() + cx + (tx - cx) * f;
                    let y = rect.top() + cy + (ty - cy) * f - (PI * f).sin() * d[4];
                    if f > 0.97 {
                        add_pixel_rect(
                            &mut dot_mesh,
                            snap_px(x, say_dot),
                            snap_px(y, say_dot),
                            say_dot,
                            say_full,
                        );
                    } else {
                        add_pixel_rect(
                            &mut dot_mesh,
                            snap_px(x, say_dot_hot),
                            snap_px(y, say_dot_hot),
                            say_dot_hot,
                            say_mid,
                        );
                    }
                }
                if k > back + SAY_IN + SAY_JITTER {
                    clear_say = true;
                }
            }
        } else if let Some(ref s) = self.say {
            let k = (now - s.start) as f32;
            let back = s.out_end + SAY_HOLD;
            if k > back + SAY_IN + SAY_JITTER {
                clear_say = true;
            }
        }
        if clear_say {
            self.say = None;
        }

        if let Some(mut mr) = split_r {
            if !mr.indices.is_empty() {
                scale_mesh_alpha(&mut mr);
                painter.add(Shape::mesh(mr));
            }
        }
        if let Some(mut ml) = split_l {
            if !ml.indices.is_empty() {
                scale_mesh_alpha(&mut ml);
                painter.add(Shape::mesh(ml));
            }
        }
        if !dot_mesh.indices.is_empty() {
            scale_mesh_alpha(&mut dot_mesh);
            painter.add(Shape::mesh(dot_mesh));
        }
    }

    /// Щупальце мозга (Tentacle): за ~1 с до конца трека на Главной тянется к кнопке «Следующий», нажимает её и втягивается.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tentacle_overlay(
        &mut self,
        ctx: &Context,
        p: &Palette,
        look: &Look,
        pulse: &mut PulseState,
        on_home: bool,
        dt: f32,
    ) {
        let now = now_ms();
        let status = PLAYER.status();
        let track = PLAYER.current();

        // Перевзводим щупальце при перемотке назад или повторном прослушивании того же трека
        if let Some(ref _tr) = track {
            let dur = PLAYER.length_ms();
            let pos = PLAYER.time_ms();
            if dur > 12_000 && dur - pos > 2650 && !self.tentacle.active {
                self.tentacle.last_fired_track.clear();
            }
        }

        // Триггер за ~1.1 с до конца трека (только когда Brain видим на Главной, не RepeatOne и есть следующий трек)
        if !self.tentacle.active
            && look.brain
            && look.motion
            && on_home
            && status == DeckStatus::Playing
            && PLAYER.repeat() != RepeatMode::One
            && PLAYER.has_next()
            && now - self.drawn_at < 250
        {
            if let (Some(tr), Some(next_pos)) = (track.as_ref(), pulse.next_btn_pos) {
                let dur = PLAYER.length_ms();
                let pos = PLAYER.time_ms();
                let rem = dur - pos;
                if dur > 12_000
                    && (120..=1150).contains(&rem)
                    && self.tentacle.last_fired_track != tr.media_id
                {
                    // Выбираем ближайшую вершину Brain к кнопке «Следующий»
                    if let Some((best_i, _)) = self
                        .node_win
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (**a - next_pos).length_sq().total_cmp(&(**b - next_pos).length_sq())
                        })
                    {
                        self.tentacle.active = true;
                        self.tentacle.start_at = now;
                        self.tentacle.node_idx = best_i;
                        self.tentacle.target = next_pos;
                        self.tentacle.last_fired_track = tr.media_id.clone();
                        self.nodes[best_i].fire_at = now;
                    }
                }
            }
        }

        if !self.tentacle.active {
            pulse.tentacle_press *= (-dt.clamp(0.001, 0.1) * 14.0).exp();
            if pulse.tentacle_press < 0.005 {
                pulse.tentacle_press = 0.0;
            }
            return;
        }

        const TOTAL_MS: f32 = 1280.0;
        let u = (now - self.tentacle.start_at) as f32 / TOTAL_MS;
        if u >= 1.0 || !look.motion || !look.brain || !on_home {
            self.tentacle.active = false;
            pulse.tentacle_press = 0.0;
            return;
        }

        let target = pulse.next_btn_pos.unwrap_or(self.tentacle.target);
        self.tentacle.target = target;
        let ni = self.tentacle.node_idx.min(self.node_win.len().saturating_sub(1));
        let src = self.node_win[ni];
        let mid = Pos2::new(
            (src.x + target.x) * 0.5 + (target.y - src.y) * 0.18,
            (src.y + target.y) * 0.5 + (src.x - target.x).abs() * 0.08,
        );
        let quad = |t: f32| -> Pos2 {
            let inv = 1.0 - t;
            Pos2::new(
                inv * inv * src.x + 2.0 * inv * t * mid.x + t * t * target.x,
                inv * inv * src.y + 2.0 * inv * t * mid.y + t * t * target.y,
            )
        };

        // Фазы: 0..0.38 вытягивание, 0.38..0.68 нажатие присоской, 0.68..1.0 возврат импульсов и втягивание
        let reach = if u < 0.38 {
            ease_out_cubic(u / 0.38)
        } else if u < 0.72 {
            1.0
        } else {
            1.0 - smooth01((u - 0.72) / 0.28)
        };
        let press = if (0.38..=0.70).contains(&u) {
            let p_u = (u - 0.38) / 0.32;
            (p_u * PI).sin()
        } else {
            0.0
        };
        pulse.tentacle_press = press;
        if (0.50..=0.58).contains(&u) {
            self.nodes[ni].fire_at = now;
        }

        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("brain_tentacle_overlay"),
        ));
        let ppp = ctx.pixels_per_point().max(1.0);
        let cell = self.cell_px.max(2.0);
        let dot_sz = ((cell * 0.72 * ppp).round().max(1.5)) / ppp;
        let fxb = p.fx_boost();
        let fx_mul = if fxb >= 0.0 { 1.0 + 0.55 * fxb } else { 1.0 + 0.85 * fxb };
        let hi_col = if p.dark { Color32::WHITE } else { p.acc };
        let col = if p.dark {
            lerp_color(p.acc, hi_col, 0.28)
        } else {
            p.acc
        };
        let snap_px = |v: f32, d: f32| ((v - d * 0.5) * ppp).round() / ppp;

        let len = (target - src).length();
        let steps = ((len / (cell * 2.1)) as usize).clamp(8, 96);
        let max_k = (steps as f32 * reach) as usize;
        for k in 0..=max_k {
            let t = k as f32 / steps as f32;
            let pt = quad(t);
            let gx = (pt.x / cell).round() * cell;
            let gy = (pt.y / cell).round() * cell;
            let a = ((0.35 + 0.58 * t) * fx_mul * reach).clamp(0.0, 1.0);
            let d = (dot_sz * (0.85 + 0.35 * t) * ppp).round().max(1.0) / ppp;
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(snap_px(gx, d), snap_px(gy, d)), Vec2::splat(d)),
                CornerRadius::ZERO,
                with_alpha(col, a),
            );
        }

        // Кольцо-присоска из 10 точек вокруг кнопки «Следующий»
        if press > 0.02 {
            let ring_r = 16.0 - 5.0 * press;
            let d = (dot_sz * (1.0 + 0.4 * press) * ppp).round().max(1.0) / ppp;
            for k in 0..10 {
                let ang = (k as f32 / 10.0) * std::f32::consts::TAU + u * 2.5;
                let pt = Pos2::new(target.x + ang.cos() * ring_r, target.y + ang.sin() * ring_r);
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(snap_px(pt.x, d), snap_px(pt.y, d)), Vec2::splat(d)),
                    CornerRadius::ZERO,
                    with_alpha(hi_col, 0.85 * press),
                );
            }
        }

        // 3 обратных импульса летят от кнопки «Следующий» обратно в Мозг
        if (0.64..=0.96).contains(&u) {
            let pu = (u - 0.64) / 0.32;
            let d = (dot_sz * 1.85 * ppp).round().max(2.0) / ppp;
            for j in 0..3 {
                let t = (1.0 - (pu * 1.25 - j as f32 * 0.14)).clamp(0.0, 1.0);
                if t > 0.0 && t < reach {
                    let pt = quad(t);
                    painter.rect_filled(
                        Rect::from_min_size(Pos2::new(snap_px(pt.x, d), snap_px(pt.y, d)), Vec2::splat(d)),
                        CornerRadius::ZERO,
                        with_alpha(hi_col, 0.95 * (1.0 - pu * 0.5)),
                    );
                }
            }
        }
    }
}

/// Отрисовка искр-всплесков (Bursts: расширяющийся ореол + 12 частиц) и кликовых колец (Ripples: 10 вращающихся точек).
pub fn draw_bursts_and_ripples(ctx: &Context, pulse: &PulseState, p: &Palette) {
    if pulse.bursts.is_empty() && pulse.ripples.is_empty() {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("fx_burst_ripple"),
    ));
    let fxb = p.fx_boost();
    let fx_pos = fxb.max(0.0);
    let fx_mul = if fxb >= 0.0 { 1.0 + 0.70 * fxb } else { 1.0 + 0.85 * fxb };
    for r in &pulse.ripples {
        let u = (r.age / 0.56).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(3);
        let rad = 6.0 + 22.0 * ease;
        let dot_r = (1.6 * (1.0 + 0.25 * fx_pos) * (1.0 - u * 0.6)).max(0.5);
        let a = ((1.0 - u) * 0.9 * fx_mul).clamp(0.0, 1.0);
        // 10 вращающихся точек без сплошного круга.
        for i in 0..10 {
            let ang = (i as f32 / 10.0) * std::f32::consts::TAU + u * 0.6;
            let pt = Pos2::new(r.pos.x + ang.cos() * rad, r.pos.y + ang.sin() * rad);
            painter.circle_filled(pt, dot_r, with_alpha(p.acc, a));
        }
    }
    for b in &pulse.bursts {
        let u = (b.age / 0.9).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(3);
        // Расширяющийся ореол вокруг источника всплеска
        let halo_r = 12.0 + 42.0 * b.power * ease;
        let halo_a = ((1.0 - u) * (1.0 - u) * 0.34 * fx_mul).clamp(0.0, 0.72);
        painter.circle_stroke(
            b.pos,
            halo_r,
            egui::Stroke::new((2.2 + 1.0 * fx_pos) * (1.0 - 0.5 * u), with_alpha(b.color, halo_a)),
        );
        // 12 частиц с разными скоростями и размерами
        let count = 12usize;
        for i in 0..count {
            let h1 = cell_hash(i as f32 * 3.7, b.pos.x * 0.13);
            let h2 = cell_hash(i as f32 * 7.1, b.pos.y * 0.17);
            let ang = (i as f32 / count as f32) * std::f32::consts::TAU + (h1 - 0.5) * 0.35;
            let dist = (10.0 + 52.0 * b.power * (0.55 + 0.65 * h2)) * ease;
            let pos = Pos2::new(b.pos.x + ang.cos() * dist, b.pos.y + ang.sin() * dist);
            let a = ((1.0 - u) * 0.88 * fx_mul).clamp(0.0, 1.0);
            let rad = ((1.8 + 1.8 * h1) * (1.0 + 0.30 * fx_pos) * (1.0 - 0.55 * u)).max(0.7);
            painter.circle_filled(pos, rad, with_alpha(b.color, a));
        }
    }
}

// ── DotCover (обложка с честным 16×16 UV-клеточным проявлением и 64-точечной рамкой спектра) ──

pub struct DotCoverState {
    shown_url: Option<String>,
    pending_url: Option<String>,
    prev_url: Option<String>,
    changed_at: i64,
}

impl DotCoverState {
    pub fn new() -> Self {
        Self {
            shown_url: None,
            pending_url: None,
            prev_url: None,
            changed_at: 0,
        }
    }

    pub fn is_transitioning(&self) -> bool {
        self.prev_url.is_some() && (now_ms() - self.changed_at) < 960
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        center: Pos2,
        size: f32,
        url: Option<&str>,
        p: &Palette,
        look: &Look,
        pulse: &PulseState,
        images: &mut ImageCache,
        atlas: &mut IconAtlas,
    ) {
        let now = now_ms();
        // Фиксированный бакет 480 px, чтобы пульсация обложки на дропе не переключала @240 ↔ @480 и не давала серую вспышку
        let px = 480u32;
        let target = url.map(|s| s.to_string());

        // Ждём загрузки новой текстуры перед запуском мозаичного перехода (без серой вспышки)
        if target != self.shown_url {
            match target.as_deref() {
                None => {
                    self.prev_url = self.shown_url.clone();
                    self.shown_url = None;
                    self.pending_url = None;
                    self.changed_at = now;
                }
                Some(u) => {
                    self.pending_url = Some(u.to_string());
                    if images.get_cover(ui.ctx(), u, px).is_some() {
                        self.prev_url = self.shown_url.clone();
                        self.shown_url = Some(u.to_string());
                        self.pending_url = None;
                        self.changed_at = now;
                    }
                }
            }
        }

        let transitioning = self.prev_url.is_some() && look.motion && (now - self.changed_at) < 950;
        if !transitioning {
            self.prev_url = None;
        }

        let cover_rect = Rect::from_center_size(center, Vec2::splat(size));
        let painter = ui.painter();
        painter.rect_filled(cover_rect, CornerRadius::same(R_LG as u8), p.chip);

        if transitioning {
            if let Some(ref prev) = self.prev_url {
                paint_cover(
                    ui.ctx(),
                    painter,
                    cover_rect,
                    R_LG,
                    false,
                    Some(prev.as_str()),
                    Ic::Note,
                    images,
                    atlas,
                    p,
                );
            }
            if let Some(ref shown) = self.shown_url {
                if let Some(new_tex) = images.get_cover(ui.ctx(), shown, px) {
                    // Честное 16×16 UV-клеточное проявление новой обложки поверх старой + белые вспышки клеток
                    let u = (now - self.changed_at) as f32 / 700.0;
                    let cells = 16usize;
                    let c = size / cells as f32;
                    let inv_cells = 1.0 / cells as f32;
                    let mut tex_mesh = Mesh::with_texture(new_tex.id());
                    let mut pops: Vec<(Rect, f32)> = Vec::new();

                    for gy in 0..cells {
                        for gx in 0..cells {
                            let delay = dot_cover_delay(gx, gy);
                            if u < delay {
                                continue;
                            }
                            let x0 = cover_rect.left() + gx as f32 * c;
                            let y0 = cover_rect.top() + gy as f32 * c;
                            let x1 = x0 + c;
                            let y1 = y0 + c;
                            // Обрезаем крайние угловые клетки, если любой из углов выходит за скругление R_LG
                            if !cell_rect_in_rounded(x0, y0, x1, y1, cover_rect, R_LG) {
                                continue;
                            }
                            let u0 = gx as f32 * inv_cells;
                            let v0 = gy as f32 * inv_cells;
                            let u1 = (gx + 1) as f32 * inv_cells;
                            let v1 = (gy + 1) as f32 * inv_cells;
                            let base = tex_mesh.vertices.len() as u32;
                            tex_mesh.vertices.push(Vertex { pos: Pos2::new(x0, y0), uv: Pos2::new(u0, v0), color: Color32::WHITE });
                            tex_mesh.vertices.push(Vertex { pos: Pos2::new(x1, y0), uv: Pos2::new(u1, v0), color: Color32::WHITE });
                            tex_mesh.vertices.push(Vertex { pos: Pos2::new(x1, y1), uv: Pos2::new(u1, v1), color: Color32::WHITE });
                            tex_mesh.vertices.push(Vertex { pos: Pos2::new(x0, y1), uv: Pos2::new(u0, v1), color: Color32::WHITE });
                            tex_mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);

                            let pop = 1.0 - ((u - delay) / 0.14);
                            if (0.0..=1.0).contains(&pop) {
                                pops.push((Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)), pop));
                            }
                        }
                    }
                    if !tex_mesh.indices.is_empty() {
                        painter.add(Shape::mesh(tex_mesh));
                    }
                    for (pr, pop) in pops {
                        painter.rect_filled(pr, CornerRadius::ZERO, with_alpha(Color32::WHITE, 0.45 * pop));
                    }
                }
            }
        } else {
            paint_cover(
                ui.ctx(),
                painter,
                cover_rect,
                R_LG,
                false,
                self.shown_url.as_deref(),
                Ic::Note,
                images,
                atlas,
                p,
            );
        }

        // Рамка из 64 точек по периметру — каждая слушает свою полосу спектра
        let beat = if look.motion { pulse.beat(now) } else { 0.0 };
        let count = 64usize;
        let side = size + 12.0;
        let left = center.x - side * 0.5;
        let top = center.y - side * 0.5;
        let dot = 2.6_f32;
        for k in 0..count {
            let t = k as f32 / count as f32 * 4.0;
            let e = t - t.floor();
            let pt = match t as usize {
                0 => Pos2::new(left + side * e, top),
                1 => Pos2::new(left + side, top + side * e),
                2 => Pos2::new(left + side * (1.0 - e), top + side),
                _ => Pos2::new(left, top + side * (1.0 - e)),
            };
            let b = if look.motion {
                pulse.bands[(k * BANDS / count) % BANDS]
            } else {
                0.0
            };
            let fxb = p.fx_boost();
            let fx_pos = fxb.max(0.0);
            let fx_mul = if fxb >= 0.0 { 1.0 + 0.55 * fxb } else { 1.0 + 0.90 * fxb };
            let a = ((0.18 + b * 0.8 + beat * 0.3) * fx_mul).clamp(0.0, 1.0);
            let col = with_alpha(lerp_color(p.acc, p.c2, k as f32 / count as f32), a);
            painter.circle_filled(pt, dot * (1.0 + b * (0.8 + 0.38 * fx_pos)) * 0.5, col);
        }
    }
}

fn pt_in_rounded_rect(x: f32, y: f32, r: Rect, rad: f32) -> bool {
    let cx = x.clamp(r.left() + rad, r.right() - rad);
    let cy = y.clamp(r.top() + rad, r.bottom() - rad);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= rad * rad + 0.25
}

fn cell_rect_in_rounded(x0: f32, y0: f32, x1: f32, y1: f32, r: Rect, rad: f32) -> bool {
    pt_in_rounded_rect(x0, y0, r, rad)
        && pt_in_rounded_rect(x1, y0, r, rad)
        && pt_in_rounded_rect(x1, y1, r, rad)
        && pt_in_rounded_rect(x0, y1, r, rad)
}

fn dot_cover_delay(gx: usize, gy: usize) -> f32 {
    let v = ((gx as f64 * 12.9898 + gy as f64 * 78.233).sin()) * 43758.5453;
    ((v - v.floor()) * 0.75) as f32
}

// ── GPU Mesh Helpers & Math ──

#[inline]
fn add_pixel_rect(mesh: &mut Mesh, x0: f32, y0: f32, size: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let x1 = x0 + size;
    let y1 = y0 + size;
    mesh.vertices.push(Vertex { pos: Pos2::new(x0, y0), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1, y0), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1, y1), uv: Pos2::ZERO, color });
    mesh.vertices.push(Vertex { pos: Pos2::new(x0, y1), uv: Pos2::ZERO, color });
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[inline]
fn add_quad(mesh: &mut Mesh, cx: f32, cy: f32, half: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let l = cx - half;
    let t = cy - half;
    let r = cx + half;
    let b = cy + half;
    mesh.vertices.push(Vertex { pos: Pos2::new(l, t), uv: Pos2::new(0.0, 0.0), color });
    mesh.vertices.push(Vertex { pos: Pos2::new(r, t), uv: Pos2::new(1.0, 0.0), color });
    mesh.vertices.push(Vertex { pos: Pos2::new(r, b), uv: Pos2::new(1.0, 1.0), color });
    mesh.vertices.push(Vertex { pos: Pos2::new(l, b), uv: Pos2::new(0.0, 1.0), color });
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_ray(
    mesh: &mut Mesh,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    half_w: f32,
    c_center: Color32,
    c_tip: Color32,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 0.01 {
        return;
    }
    let nx = -dy / len * half_w;
    let ny = dx / len * half_w;
    let uv = Pos2::new(0.5, 0.5);
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex { pos: Pos2::new(x0 + nx, y0 + ny), uv, color: c_center });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1 + nx, y1 + ny), uv, color: c_tip });
    mesh.vertices.push(Vertex { pos: Pos2::new(x1 - nx, y1 - ny), uv, color: c_tip });
    mesh.vertices.push(Vertex { pos: Pos2::new(x0 - nx, y0 - ny), uv, color: c_center });
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[inline]
fn cell_hash(x: f32, y: f32) -> f32 {
    let v = ((x as f64 * 127.1 + y as f64 * 311.7).sin()) * 43758.5453;
    (v - v.floor()) as f32
}

#[inline]
pub fn smooth01(t: f32) -> f32 {
    let v = t.clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

#[inline]
fn ease_in_out(t: f32) -> f32 {
    let v = t.clamp(0.0, 1.0);
    if v < 0.5 {
        4.0 * v * v * v
    } else {
        1.0 - (-2.0 * v + 2.0).powi(3) * 0.5
    }
}

// ── 5×7 Dot Matrix Font & Say Layout ──

const DOT_GAP: i32 = 1;
const DOT_SPACE: i32 = 3;
const DOT_LINE: i32 = 11;
const SAY_TOO_LONG_CHARS: usize = 48;
const SAY_TOO_LONG_TEXT: &str = "Bruh, the title is too long";

fn resolve_say_lines(
    font: &HashMap<char, (i32, Vec<[i32; 2]>)>,
    text: &str,
    max_w: i32,
    side: bool,
) -> Vec<String> {
    let glyph = |ch: char| -> Option<&(i32, Vec<[i32; 2]>)> {
        font.get(&ch).or_else(|| ch.to_uppercase().next().and_then(|u| font.get(&u)))
    };
    let width = |word: &str| -> i32 {
        word.chars().enumerate().fold(0, |acc, (i, ch)| {
            acc + glyph(ch).map_or(DOT_SPACE, |g| g.0) + if i > 0 { DOT_GAP } else { 0 }
        })
    };
    let wrap = |src: &str| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for word in src.split_whitespace() {
            if let Some(cur) = out.last_mut() {
                if width(cur) + DOT_SPACE + 2 * DOT_GAP + width(word) <= max_w {
                    cur.push(' ');
                    cur.push_str(word);
                    continue;
                }
            }
            out.push(word.to_string());
        }
        out
    };

    let clean = text.replace('…', "...");
    let mut lines = wrap(&clean);
    let overflows = lines.len() > 2 || lines.iter().any(|l| width(l) > max_w);
    if clean != SAY_TOO_LONG_TEXT
        && (clean.chars().count() > SAY_TOO_LONG_CHARS || (!side && overflows))
    {
        lines = wrap(SAY_TOO_LONG_TEXT);
    }

    let mut shown: Vec<String> = lines.iter().take(2).cloned().collect();
    if lines.len() > 2 && shown.len() == 2 {
        let s = shown[1].trim_end().to_string();
        shown[1] = format!("{s}...");
    }
    for s in &mut shown {
        if width(s) > max_w {
            let mut base = s.strip_suffix("...").unwrap_or(s).trim_end().to_string();
            while base.chars().count() > 1 && width(&format!("{base}...")) > max_w {
                base.pop();
                base = base.trim_end().to_string();
            }
            *s = format!("{base}...");
        }
    }
    shown
}

#[allow(clippy::too_many_arguments)]
fn layout_say(
    font: &HashMap<char, (i32, Vec<[i32; 2]>)>,
    rng: &mut Rng,
    text: &str,
    w: f32,
    h: f32,
    cell: f32,
    cx: f32,
    cy: f32,
    r: f32,
    start_at: i64,
    side: bool,
) -> Option<SayState> {
    let glyph = |ch: char| -> Option<&(i32, Vec<[i32; 2]>)> {
        font.get(&ch).or_else(|| ch.to_uppercase().next().and_then(|u| font.get(&u)))
    };
    let width = |word: &str| -> i32 {
        word.chars().enumerate().fold(0, |acc, (i, ch)| {
            acc + glyph(ch).map_or(DOT_SPACE, |g| g.0) + if i > 0 { DOT_GAP } else { 0 }
        })
    };

    let (cxt, half) = if side {
        let x0 = cx + r * 1.08;
        ((x0 + w - 12.0) * 0.5, (w - 12.0 - x0) * 0.5)
    } else {
        let margin = cx.min(w - cx);
        (cx, (margin - 10.0).min((r * 1.25).max(margin * 0.88)).max(10.0))
    };
    let max_w = ((half * 2.0 / cell) as i32).max(10);
    let shown = resolve_say_lines(font, text, max_w, side);
    if shown.is_empty() {
        return None;
    }
    let bh = (shown.len() as i32 - 1) * DOT_LINE + 7;
    let pad = 6.0;
    let max_y = (h - bh as f32 * cell - pad).max(pad);
    let oy = if side {
        (cy - bh as f32 * cell * 0.5).clamp(pad, max_y)
    } else {
        (cy + r * 1.02 + 12.0 * cell / 2.5).min(max_y).max(pad)
    };

    let mut dots = Vec::new();
    let mut order = 0;
    for (line_idx, line) in shown.iter().enumerate() {
        let mut gx = ((cxt / cell) - width(line) as f32 * 0.5).round() as i32;
        for ch in line.chars() {
            if let Some(gl) = glyph(ch) {
                for xy in &gl.1 {
                    dots.push([
                        (gx + xy[0]) as f32 * cell + 0.5 * cell,
                        oy + (line_idx as i32 * DOT_LINE + xy[1]) as f32 * cell + 0.5 * cell,
                        order as f32 * SAY_CHAR + rng.next_f32() * 40.0,
                        rng.next_f32() * SAY_JITTER,
                        (rng.next_f32() - 0.5) * 22.0,
                    ]);
                }
                gx += gl.0 + DOT_GAP;
            } else {
                gx += DOT_SPACE + DOT_GAP;
            }
            order += 1;
        }
        order += 1;
    }
    if dots.is_empty() {
        return None;
    }
    let out_end = dots.iter().map(|d| d[2]).fold(0.0_f32, f32::max) + SAY_OUT;
    Some(SayState {
        start: start_at,
        dots,
        out_end,
        text: text.to_string(),
        origin_cx: cx,
        origin_cy: cy,
    })
}

fn build_dot_font() -> HashMap<char, (i32, Vec<[i32; 2]>)> {
    let raw: &[(char, &str)] = &[
        ('А', "01110 10001 10001 11111 10001 10001 10001"),
        ('Б', "11111 10000 10000 11110 10001 10001 11110"),
        ('В', "11110 10001 10001 11110 10001 10001 11110"),
        ('Г', "11111 10000 10000 10000 10000 10000 10000"),
        ('Д', "00110 01010 01010 01010 01010 11111 10001"),
        ('Е', "11111 10000 10000 11110 10000 10000 11111"),
        ('Ё', "01010 00000 11111 10000 11110 10000 11111"),
        ('Ж', "10101 10101 10101 01110 10101 10101 10101"),
        ('З', "01110 10001 00001 00110 00001 10001 01110"),
        ('И', "10001 10001 10011 10101 11001 10001 10001"),
        ('Й', "01010 00100 10001 10011 10101 11001 10001"),
        ('К', "10001 10010 10100 11000 10100 10010 10001"),
        ('Л', "00111 01001 01001 01001 01001 01001 10001"),
        ('М', "10001 11011 10101 10101 10001 10001 10001"),
        ('Н', "10001 10001 10001 11111 10001 10001 10001"),
        ('О', "01110 10001 10001 10001 10001 10001 01110"),
        ('П', "11111 10001 10001 10001 10001 10001 10001"),
        ('Р', "11110 10001 10001 11110 10000 10000 10000"),
        ('С', "01110 10001 10000 10000 10000 10001 01110"),
        ('Т', "11111 00100 00100 00100 00100 00100 00100"),
        ('У', "10001 10001 10001 01111 00001 10001 01110"),
        ('Ф', "00100 01110 10101 10101 10101 01110 00100"),
        ('Х', "10001 10001 01010 00100 01010 10001 10001"),
        ('Ц', "10010 10010 10010 10010 10010 11111 00001"),
        ('Ч', "10001 10001 10001 01111 00001 00001 00001"),
        ('Ш', "10101 10101 10101 10101 10101 10101 11111"),
        ('Щ', "10101 10101 10101 10101 10101 11111 00001"),
        ('Ъ', "11000 01000 01000 01110 01001 01001 01110"),
        ('Ы', "10001 10001 10001 11101 10011 10011 11101"),
        ('Ь', "10000 10000 10000 11110 10001 10001 11110"),
        ('Э', "01110 10001 00001 00111 00001 10001 01110"),
        ('Ю', "10010 10101 10101 11101 10101 10101 10010"),
        ('Я', "01111 10001 10001 01111 00101 01001 10001"),
        ('D', "11110 10001 10001 10001 10001 10001 11110"),
        ('F', "11111 10000 10000 11110 10000 10000 10000"),
        ('G', "01110 10001 10000 10111 10001 10001 01111"),
        ('I', "01110 00100 00100 00100 00100 00100 01110"),
        ('J', "00111 00010 00010 00010 00010 10010 01100"),
        ('L', "10000 10000 10000 10000 10000 10000 11111"),
        ('N', "10001 10001 11001 10101 10011 10001 10001"),
        ('Q', "01110 10001 10001 10001 10101 10010 01101"),
        ('R', "11110 10001 10001 11110 10100 10010 10001"),
        ('S', "01111 10000 10000 01110 00001 00001 11110"),
        ('U', "10001 10001 10001 10001 10001 10001 01110"),
        ('V', "10001 10001 10001 10001 10001 01010 00100"),
        ('W', "10001 10001 10001 10101 10101 10101 01010"),
        ('Y', "10001 10001 01010 00100 00100 00100 00100"),
        ('Z', "11111 00001 00010 00100 01000 10000 11111"),
        ('0', "01110 10001 10011 10101 11001 10001 01110"),
        ('1', "00100 01100 00100 00100 00100 00100 01110"),
        ('2', "01110 10001 00001 00010 00100 01000 11111"),
        ('3', "11111 00010 00100 00010 00001 10001 01110"),
        ('4', "00010 00110 01010 10010 11111 00010 00010"),
        ('5', "11111 10000 11110 00001 00001 10001 01110"),
        ('6', "00110 01000 10000 11110 10001 10001 01110"),
        ('7', "11111 00001 00010 00100 01000 01000 01000"),
        ('8', "01110 10001 10001 01110 10001 10001 01110"),
        ('9', "01110 10001 10001 01111 00001 00010 01100"),
        ('.', "00000 00000 00000 00000 00000 00000 00100"),
        (',', "00000 00000 00000 00000 00000 00100 01000"),
        ('!', "00100 00100 00100 00100 00100 00000 00100"),
        ('?', "01110 10001 00001 00010 00100 00000 00100"),
        (':', "00000 00000 00100 00000 00000 00100 00000"),
        (';', "00000 00000 00100 00000 00000 00100 01000"),
        ('-', "00000 00000 00000 01110 00000 00000 00000"),
        ('—', "00000 00000 00000 11111 00000 00000 00000"),
        ('\'', "00100 00100 00000 00000 00000 00000 00000"),
        ('"', "01010 01010 00000 00000 00000 00000 00000"),
        ('«', "00000 00101 01010 10100 01010 00101 00000"),
        ('»', "00000 10100 01010 00101 01010 10100 00000"),
        ('(', "00010 00100 01000 01000 01000 00100 00010"),
        (')', "01000 00100 00010 00010 00010 00100 01000"),
        ('/', "00001 00010 00010 00100 01000 01000 10000"),
        ('&', "01100 10010 10100 01000 10101 10010 01101"),
        ('+', "00000 00100 00100 11111 00100 00100 00000"),
        ('#', "01010 01010 11111 01010 11111 01010 01010"),
        ('*', "00000 10101 01110 11111 01110 10101 00000"),
        ('[', "01110 01000 01000 01000 01000 01000 01110"),
        (']', "01110 00010 00010 00010 00010 00010 01110"),
        ('_', "00000 00000 00000 00000 00000 00000 11111"),
        ('$', "00100 01111 10100 01110 00101 11110 00100"),
        ('%', "11001 11010 00100 01000 10011 00011 00000"),
        ('@', "01110 10001 10111 10101 10110 10000 01110"),
        ('~', "00000 00000 01001 10110 00000 00000 00000"),
        ('№', "10100 11111 10111 10100 10111 10100 00000"),
    ];
    let mut map = HashMap::new();
    let parse = |s: &str| -> (i32, Vec<[i32; 2]>) {
        let rows: Vec<&[u8]> = s.split(' ').map(|r| r.as_bytes()).collect();
        let mut x0 = 4usize;
        let mut x1 = 0usize;
        let mut any = false;
        for x in 0..5 {
            if rows.iter().any(|r| r.get(x) == Some(&b'1')) {
                if !any {
                    x0 = x;
                    any = true;
                }
                x1 = x;
            }
        }
        if !any {
            return (1, Vec::new());
        }
        let mut pts = Vec::new();
        for (y, r) in rows.iter().enumerate() {
            for x in x0..=x1 {
                if r.get(x) == Some(&b'1') {
                    pts.push([(x - x0) as i32, y as i32]);
                }
            }
        }
        ((x1 - x0 + 1) as i32, pts)
    };
    for &(ch, pat) in raw {
        map.insert(ch, parse(pat));
    }
    for (lat, cyr) in [
        ('A', 'А'), ('B', 'В'), ('C', 'С'), ('E', 'Е'), ('H', 'Н'),
        ('K', 'К'), ('M', 'М'), ('O', 'О'), ('P', 'Р'), ('T', 'Т'), ('X', 'Х'),
        ('–', '-'), ('’', '\''), ('‘', '\''), ('„', '"'), ('“', '"'), ('”', '"'),
    ] {
        if let Some(v) = map.get(&cyr).cloned() {
            map.insert(lat, v);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_font_covers_symbols_and_uniform_grid() {
        let font = build_dot_font();
        for ch in [
            ';', '"', '«', '»', '+', '#', '*', '[', ']', '_', '$', '%', '@', '~', '№', '„', '“',
            '”', 'А', 'Я', 'D', 'Z',
        ] {
            let g = font.get(&ch).unwrap_or_else(|| panic!("missing glyph for {ch}"));
            assert!(!g.1.is_empty(), "empty glyph for {ch}");
        }

        let ppp = 2.0_f32;
        let say_cell = (CELL * 1.0 * ppp).round().max(2.0) / ppp;
        let say_dot = (say_cell * 0.72 * ppp).round().max(1.0) / ppp;
        let snap_edge = |v: f32, d: f32| ((v - d * 0.5) * ppp).round() / ppp + d * 0.5;

        let mut rng = Rng::new(42);
        let say = layout_say(&font, &mut rng, "HI — #1!", 900.0, 600.0, say_cell, 450.0, 270.0, 140.0, 0, false)
            .expect("layout_say should produce dots");
        let xs: Vec<f32> = say.dots.iter().map(|d| snap_edge(d[0], say_dot)).collect();
        let mut unique_x = xs.clone();
        unique_x.sort_by(|a, b| a.total_cmp(b));
        unique_x.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        // Minimum spacing between distinct glyph columns must equal say_cell (uniform 5 px grid on 2x Retina)
        for pair in unique_x.windows(2) {
            let step = pair[1] - pair[0];
            assert!(
                step >= say_cell - 1e-3,
                "collapsed dot spacing {step} < {say_cell} between {} and {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn pixel_grid_metrics_align_on_all_dpi_scales() {
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let cell_phys = (CELL * ppp).round().max(2.0);
            let dot_phys = (cell_phys * 0.72).round().max(1.0).min(cell_phys - 1.0);
            let dot_hot_phys = (dot_phys * 1.35).round().max(dot_phys + 1.0).min(cell_phys);
            assert_eq!(cell_phys.fract(), 0.0);
            assert_eq!(dot_phys.fract(), 0.0);
            assert_eq!(dot_hot_phys.fract(), 0.0);
            assert!(dot_phys < cell_phys, "ppp={ppp}: dot_phys={dot_phys} >= cell_phys={cell_phys}");
            assert!(dot_hot_phys <= cell_phys);
        }
    }

    #[test]
    fn grid_buffer_clears_before_growth_on_resize() {
        let mut brain = BrainEngine::new();

        // 1) Small grid (mini-window) with populated cells
        brain.prepare_grid(200);
        for (slot, &idx) in [3usize, 42, 155, 199].iter().enumerate() {
            brain.grid_v[idx] = 1.4;
            brain.grid_used[slot] = idx;
        }
        brain.grid_n = 4;

        // 2) Grow grid (expanding back to full window): old cells must all be zeroed
        brain.prepare_grid(2000);
        assert_eq!(brain.grid_n, 0);
        assert!(brain.grid_v.iter().all(|&v| v == 0.0));

        // 3) Populate large grid, shrink to mini-window, then grow past previous peak
        for (slot, &idx) in [10usize, 512, 1888].iter().enumerate() {
            brain.grid_v[idx] = 1.6;
            brain.grid_used[slot] = idx;
        }
        brain.grid_n = 3;

        brain.prepare_grid(400);
        assert_eq!(brain.grid_n, 0);
        assert!(brain.grid_v.iter().all(|&v| v == 0.0));

        brain.grid_v[17] = 1.2;
        brain.grid_used[0] = 17;
        brain.grid_n = 1;

        brain.prepare_grid(4000);
        assert_eq!(brain.grid_n, 0);
        assert!(brain.grid_v.iter().all(|&v| v == 0.0));

        // 4) Layout mode reset clears say_shift, pending_say, sparks, and grid_v
        brain.say("Test Track".to_string());
        brain.say_shift = 0.85;
        brain.grid_v[99] = 1.5;
        brain.grid_used[0] = 99;
        brain.grid_n = 1;
        brain.on_layout_mode_changed();
        assert_eq!(brain.say_shift, 0.0);
        assert!(brain.pending_say.is_none());
        assert!(brain.say.is_none());
        assert_eq!(brain.grid_n, 0);
        assert!(brain.grid_v.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn long_title_say_uses_bruh_message() {
        let font = build_dot_font();
        for ch in SAY_TOO_LONG_TEXT.chars().filter(|c| !c.is_whitespace()) {
            let has = font.contains_key(&ch)
                || ch.to_uppercase().next().is_some_and(|u| font.contains_key(&u));
            assert!(has, "missing dot-font glyph for '{ch}' in SAY_TOO_LONG_TEXT");
        }

        // Обычное название остаётся как есть
        let normal = resolve_say_lines(&font, "Bohemian Rhapsody", 240, false);
        assert_eq!(normal, vec!["Bohemian Rhapsody".to_string()]);

        // Слишком длинное название (> 48 символов) даже на широком экране заменяется на фразу
        let long = resolve_say_lines(
            &font,
            "Lying Is the Most Fun a Girl Can Have Without Taking Her Clothes Off",
            360,
            false,
        );
        assert_eq!(long.join(" "), SAY_TOO_LONG_TEXT);

        // Название, не влезающее в 2 строки обычного окна, тоже заменяется на фразу
        let overflow = resolve_say_lines(
            &font,
            "One Two Three Four Five Six Seven Eight",
            95,
            false,
        );
        assert_eq!(overflow.join(" "), SAY_TOO_LONG_TEXT);
    }
}
