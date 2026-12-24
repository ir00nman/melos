use crate::core::SETTINGS;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Shadow, Stroke, Visuals};
use std::sync::Arc;

pub const R_LG: f32 = 16.0;
pub const R_MD: f32 = 10.0;
pub const R_BTN: f32 = 10.0;
pub const R_SM: f32 = 8.0;

pub const FS_SM: f32 = 12.0;
pub const FS_BODY: f32 = 14.0;
pub const FS_TITLE: f32 = 18.0;
pub const FS_DISPLAY: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light];
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "Системная",
            ThemeMode::Dark => "Тёмная",
            ThemeMode::Light => "Светлая",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::System => "SYSTEM",
            ThemeMode::Dark => "DARK",
            ThemeMode::Light => "LIGHT",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "SYSTEM" => ThemeMode::System,
            "LIGHT" => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Auto,
    Mono,
    Blue,
    Green,
    Orange,
    Violet,
    Rose,
}

impl Accent {
    pub const ALL: [Accent; 7] = [
        Accent::Auto,
        Accent::Mono,
        Accent::Blue,
        Accent::Green,
        Accent::Orange,
        Accent::Violet,
        Accent::Rose,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Accent::Auto => "Обложка",
            Accent::Mono => "Моно",
            Accent::Blue => "Синий",
            Accent::Green => "Зелёный",
            Accent::Orange => "Оранжевый",
            Accent::Violet => "Фиолетовый",
            Accent::Rose => "Розовый",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Accent::Auto => "AUTO",
            Accent::Mono => "MONO",
            Accent::Blue => "BLUE",
            Accent::Green => "GREEN",
            Accent::Orange => "ORANGE",
            Accent::Violet => "VIOLET",
            Accent::Rose => "ROSE",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "AUTO" => Accent::Auto,
            "BLUE" => Accent::Blue,
            "GREEN" => Accent::Green,
            "ORANGE" => Accent::Orange,
            "VIOLET" => Accent::Violet,
            "ROSE" => Accent::Rose,
            _ => Accent::Mono,
        }
    }
    pub fn dark(self) -> Color32 {
        match self {
            Accent::Auto | Accent::Mono => Color32::from_rgb(0xF5, 0xF5, 0xF5),
            Accent::Blue => Color32::from_rgb(0x6E, 0xA8, 0xFF),
            Accent::Green => Color32::from_rgb(0x4A, 0xDE, 0x80),
            Accent::Orange => Color32::from_rgb(0xFB, 0x92, 0x3C),
            Accent::Violet => Color32::from_rgb(0xA7, 0x8B, 0xFA),
            Accent::Rose => Color32::from_rgb(0xFB, 0x71, 0x85),
        }
    }
    pub fn light(self) -> Color32 {
        match self {
            Accent::Auto | Accent::Mono => Color32::from_rgb(0x11, 0x11, 0x11),
            Accent::Blue => Color32::from_rgb(0x25, 0x63, 0xEB),
            Accent::Green => Color32::from_rgb(0x16, 0xA3, 0x4A),
            Accent::Orange => Color32::from_rgb(0xEA, 0x58, 0x0C),
            Accent::Violet => Color32::from_rgb(0x7C, 0x3A, 0xED),
            Accent::Rose => Color32::from_rgb(0xE1, 0x1D, 0x74),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Look {
    pub theme: ThemeMode,
    pub accent: Accent,
    pub motion: bool,
    pub vivid: bool,
    pub brain: bool,
    pub immersion: bool,
    pub fullscreen_click_exit: bool,
    pub preferred_service: String,
    pub sidebar_collapsed: bool,
    pub pinned_services: Vec<String>,
    pub sync_shift_ms: i64,
    pub cover_color: Option<Color32>,
    pub cover_palette: Vec<Color32>,
}

impl Look {
    pub fn load() -> Self {
        let preferred = SETTINGS
            .string("preferred.service")
            .unwrap_or_else(|| "ynd".to_string());
        crate::search::set_preferred_service(&preferred);
        let pinned: Vec<String> = SETTINGS
            .string("sidebar.services")
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            theme: SETTINGS
                .string("theme")
                .map(|s| ThemeMode::parse(&s))
                .unwrap_or(ThemeMode::Dark),
            accent: SETTINGS
                .string("accent")
                .map(|s| Accent::parse(&s))
                .unwrap_or(Accent::Mono),
            motion: SETTINGS.bool("motion").unwrap_or(true),
            vivid: SETTINGS.bool("vivid").unwrap_or(false),
            brain: SETTINGS.bool("brain").unwrap_or(true),
            immersion: SETTINGS.bool("immersion").unwrap_or(false),
            fullscreen_click_exit: SETTINGS.bool("immersion.click_exit").unwrap_or(true),
            preferred_service: preferred,
            sidebar_collapsed: SETTINGS.bool("sidebar.collapsed").unwrap_or(false),
            pinned_services: pinned,
            sync_shift_ms: SETTINGS
                .i64("anim.shift")
                .or_else(|| SETTINGS.i64("sync.shift"))
                .unwrap_or(0)
                .clamp(-400, 400),
            cover_color: None,
            cover_palette: Vec::new(),
        }
    }

    pub fn toggle_pinned_service(&mut self, id: &str) {
        if let Some(pos) = self.pinned_services.iter().position(|x| x == id) {
            self.pinned_services.remove(pos);
        } else {
            self.pinned_services.push(id.to_string());
        }
        self.save();
    }

    pub fn save(&self) {
        crate::search::set_preferred_service(&self.preferred_service);
        SETTINGS.put_str("theme", self.theme.as_str());
        SETTINGS.put_str("accent", self.accent.as_str());
        SETTINGS.put_bool("motion", self.motion);
        SETTINGS.put_bool("vivid", self.vivid);
        SETTINGS.put_bool("brain", self.brain);
        SETTINGS.put_bool("immersion", self.immersion);
        SETTINGS.put_bool("immersion.click_exit", self.fullscreen_click_exit);
        SETTINGS.put_str("preferred.service", self.preferred_service.clone());
        SETTINGS.put_bool("sidebar.collapsed", self.sidebar_collapsed);
        SETTINGS.put_str("sidebar.services", self.pinned_services.join(","));
        SETTINGS.put_i64("anim.shift", self.sync_shift_ms);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub card: Color32,
    pub card2: Color32,
    pub bd: Color32,
    pub chip: Color32,
    pub txt: Color32,
    pub muted: Color32,
    pub critical: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub acc: Color32,
    pub acc_ink: Color32,
    pub scrim: Color32,
    pub c2: Color32,
    pub c3: Color32,
    pub covered: bool,
    /// Плавная сила режима «Повышенный контраст» (0..=1): ярче эффекты и насыщеннее цвета обложек.
    pub vivid: f32,
}

impl Palette {
    pub fn strip_bg(&self) -> Color32 {
        if self.dark {
            self.bg
        } else {
            lerp_c(self.bg, self.bd, 0.28)
        }
    }

    pub fn side_bg(&self) -> Color32 {
        let base = self.strip_bg();
        if self.covered {
            with_alpha(base, 0.72)
        } else {
            base
        }
    }
}

pub struct PaletteAnimator {
    cur_acc: [f32; 3],
    cur_c2: [f32; 3],
    cur_c3: [f32; 3],
    cur_vivid: f32,
    inited: bool,
    animating: bool,
}

impl PaletteAnimator {
    pub fn new() -> Self {
        Self {
            cur_acc: [0.96, 0.96, 0.96],
            cur_c2: [0.96, 0.96, 0.96],
            cur_c3: [0.96, 0.96, 0.96],
            cur_vivid: 0.0,
            inited: false,
            animating: false,
        }
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }

    pub fn update(&mut self, look: &Look, system_dark: bool, dt: f32) -> Palette {
        let dark = match look.theme {
            ThemeMode::System => system_dark,
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        };
        let auto = look.accent == Accent::Auto;
        let shape_color = |c: Color32| {
            if look.vivid {
                boost_vivid(c, dark)
            } else if dark {
                lift_for_dark(c)
            } else {
                drop_for_light(c)
            }
        };
        let target = if auto {
            if let Some(c) = look.cover_color {
                shape_color(c)
            } else if dark {
                look.accent.dark()
            } else {
                look.accent.light()
            }
        } else {
            let base = if dark { look.accent.dark() } else { look.accent.light() };
            if look.vivid {
                boost_vivid(base, dark)
            } else {
                base
            }
        };

        let t2 = look
            .cover_palette
            .get(1)
            .copied()
            .map(shape_color)
            .unwrap_or(target);
        let t3 = look
            .cover_palette
            .get(2)
            .copied()
            .map(shape_color)
            .unwrap_or(target);

        let ta = to_rgb_f(target);
        let tc2 = to_rgb_f(t2);
        let tc3 = to_rgb_f(t3);
        let tv = if look.vivid { 1.0 } else { 0.0 };

        if !self.inited || !look.motion {
            self.cur_acc = ta;
            self.cur_c2 = tc2;
            self.cur_c3 = tc3;
            self.cur_vivid = tv;
            self.inited = true;
            self.animating = false;
        } else {
            let k1 = 1.0 - (-dt * 7.5).exp();
            let k2 = 1.0 - (-dt * 3.5).exp();
            let mut max_diff = (tv - self.cur_vivid).abs();
            self.cur_vivid += (tv - self.cur_vivid) * k1;
            for i in 0..3 {
                self.cur_acc[i] += (ta[i] - self.cur_acc[i]) * k1;
                self.cur_c2[i] += (tc2[i] - self.cur_c2[i]) * k2;
                self.cur_c3[i] += (tc3[i] - self.cur_c3[i]) * k2;
                max_diff = max_diff
                    .max((ta[i] - self.cur_acc[i]).abs())
                    .max((tc2[i] - self.cur_c2[i]).abs())
                    .max((tc3[i] - self.cur_c3[i]).abs());
            }
            self.animating = max_diff > 0.002;
        }

        let vivid = self.cur_vivid.clamp(0.0, 1.0);
        let acc = from_rgb_f(self.cur_acc);
        let c2 = from_rgb_f(self.cur_c2);
        let c3 = from_rgb_f(self.cur_c3);
        let ink = if luminance(acc) > 0.26 {
            Color32::from_rgb(0x0A, 0x0A, 0x0A)
        } else {
            Color32::WHITE
        };
        let covered = auto && !look.cover_palette.is_empty();
        let tn: [f32; 5] = if !auto {
            [0.0; 5]
        } else if dark {
            [
                0.10 - 0.02 * vivid,
                0.16 + 0.04 * vivid,
                0.20 + 0.06 * vivid,
                0.34 + 0.22 * vivid,
                0.22 + 0.08 * vivid,
            ]
        } else {
            [
                0.04 + 0.04 * vivid,
                0.07 + 0.06 * vivid,
                0.09 + 0.07 * vivid,
                0.16 + 0.14 * vivid,
                0.09 + 0.07 * vivid,
            ]
        };

        if dark {
            let glass = if covered { 0.74 - 0.03 * vivid } else { 1.0 };
            Palette {
                dark: true,
                bg: lerp_c(
                    lerp_c(Color32::from_rgb(0x0A, 0x0A, 0x0A), Color32::from_rgb(0x02, 0x02, 0x02), vivid),
                    acc,
                    tn[0] * (0.55 + 0.25 * vivid),
                ),
                card: with_alpha(
                    lerp_c(
                        lerp_c(Color32::from_rgb(0x14, 0x14, 0x14), Color32::from_rgb(0x0A, 0x0A, 0x0A), vivid),
                        acc,
                        tn[1] * (0.50 + 0.20 * vivid),
                    ),
                    glass,
                ),
                card2: with_alpha(
                    lerp_c(
                        lerp_c(Color32::from_rgb(0x1F, 0x1F, 0x1F), Color32::from_rgb(0x13, 0x13, 0x13), vivid),
                        acc,
                        tn[2] * (0.50 + 0.20 * vivid),
                    ),
                    if covered { 0.90 - 0.02 * vivid } else { 1.0 },
                ),
                bd: lerp_c(
                    lerp_c(Color32::from_rgb(0x33, 0x33, 0x33), Color32::from_rgb(0x46, 0x46, 0x46), vivid),
                    acc,
                    tn[3] * (0.60 + 0.30 * vivid),
                ),
                chip: with_alpha(
                    lerp_c(
                        lerp_c(Color32::from_rgb(0x1C, 0x1C, 0x1C), Color32::from_rgb(0x11, 0x11, 0x11), vivid),
                        acc,
                        tn[4] * (0.50 + 0.20 * vivid),
                    ),
                    if covered { 0.85 - 0.03 * vivid } else { 1.0 },
                ),
                txt: lerp_c(Color32::from_rgb(0xF7, 0xF7, 0xF7), Color32::WHITE, vivid),
                muted: lerp_c(Color32::from_rgb(0xBD, 0xBD, 0xBD), Color32::from_rgb(0xD8, 0xD8, 0xD8), vivid),
                critical: Color32::from_rgb(0xFF, 0x6B, 0x66),
                ok: Color32::from_rgb(0x3C, 0xC4, 0x7F),
                warn: Color32::from_rgb(0xFF, 0xB3, 0x3D),
                acc,
                acc_ink: ink,
                scrim: from_straight_srgba(0, 0, 0, (166.0 + 26.0 * vivid).round() as u8),
                c2,
                c3,
                covered,
                vivid,
            }
        } else {
            Palette {
                dark: false,
                bg: lerp_c(Color32::WHITE, acc, tn[0]),
                card: with_alpha(
                    lerp_c(Color32::from_rgb(0xF5, 0xF5, 0xF5), acc, tn[1]),
                    if covered { 0.82 - 0.08 * vivid } else { 1.0 },
                ),
                card2: lerp_c(Color32::WHITE, acc, tn[2]),
                bd: lerp_c(
                    lerp_c(Color32::from_rgb(0xDA, 0xDA, 0xDA), Color32::from_rgb(0xB8, 0xB8, 0xB8), vivid),
                    acc,
                    tn[3],
                ),
                chip: lerp_c(Color32::from_rgb(0xEE, 0xEE, 0xEE), acc, tn[4]),
                txt: lerp_c(Color32::from_rgb(0x0E, 0x0E, 0x0E), Color32::BLACK, vivid),
                muted: lerp_c(Color32::from_rgb(0x4A, 0x4A, 0x4A), Color32::from_rgb(0x2D, 0x2D, 0x2D), vivid),
                critical: Color32::from_rgb(0xC6, 0x2A, 0x1E),
                ok: Color32::from_rgb(0x13, 0x7A, 0x48),
                warn: Color32::from_rgb(0xA8, 0x6A, 0x00),
                acc,
                acc_ink: ink,
                scrim: from_straight_srgba(17, 17, 17, (102.0 + 24.0 * vivid).round() as u8),
                c2,
                c3,
                covered,
                vivid,
            }
        }
    }
}

/// Восстанавливает прямые (unpremultiplied) sRGB-каналы из гамма-преумноженного Color32 (Skia N32Premul / Bgra8Unorm).
#[inline]
pub fn to_straight_srgba(c: Color32) -> [u8; 4] {
    let [r, g, b, a] = c.to_array();
    if a == 0 {
        [0, 0, 0, 0]
    } else if a == 255 {
        [r, g, b, 255]
    } else {
        let inv = 255.0 / a as f32;
        [
            (r as f32 * inv).round().min(255.0) as u8,
            (g as f32 * inv).round().min(255.0) as u8,
            (b as f32 * inv).round().min(255.0) as u8,
            a,
        ]
    }
}

/// Создаёт гамма-преумноженный Color32, который в egui-wgpu (Bgra8Unorm + fs_main_gamma_framebuffer + Src=One, Dst=1-SrcA)
/// смешивается 1-в-1 с Skia/Compose sRGB SrcOver (без «молочного» осветления полупрозрачных слоёв).
#[inline]
pub fn from_straight_srgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    match a {
        0 => Color32::TRANSPARENT,
        255 => Color32::from_rgb(r, g, b),
        _ => {
            let af = a as f32 / 255.0;
            Color32::from_rgba_premultiplied(
                (r as f32 * af + 0.5) as u8,
                (g as f32 * af + 0.5) as u8,
                (b as f32 * af + 0.5) as u8,
                a,
            )
        }
    }
}

pub fn to_rgb_f(c: Color32) -> [f32; 3] {
    let [r, g, b, _] = to_straight_srgba(c);
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

pub fn from_rgb_f(v: [f32; 3]) -> Color32 {
    Color32::from_rgb(
        (v[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (v[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (v[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

pub fn with_alpha(c: Color32, a: f32) -> Color32 {
    let [r, g, b, _] = to_straight_srgba(c);
    let alpha = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    from_straight_srgba(r, g, b, alpha)
}

pub fn mul_alpha(c: Color32, factor: f32) -> Color32 {
    c.gamma_multiply(factor.clamp(0.0, 1.0))
}

pub fn lerp_c(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = to_straight_srgba(a);
    let [br, bg, bb, ba] = to_straight_srgba(b);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + ((y as f32) - (x as f32)) * t).round().clamp(0.0, 255.0) as u8 };
    from_straight_srgba(
        mix(ar, br),
        mix(ag, bg),
        mix(ab, bb),
        mix(aa, ba),
    )
}

fn linearize(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn luminance(c: Color32) -> f32 {
    let [r, g, b, _] = to_straight_srgba(c);
    0.2126 * linearize(r as f32 / 255.0)
        + 0.7152 * linearize(g as f32 / 255.0)
        + 0.0722 * linearize(b as f32 / 255.0)
}

fn lift_for_dark(mut c: Color32) -> Color32 {
    for _ in 0..6 {
        if luminance(c) < 0.18 {
            c = lerp_c(c, Color32::WHITE, 0.18);
        }
    }
    c
}

fn drop_for_light(mut c: Color32) -> Color32 {
    for _ in 0..6 {
        if luminance(c) > 0.22 {
            c = lerp_c(c, Color32::BLACK, 0.18);
        }
    }
    c
}

/// Усиливает насыщенность и выразительность цвета по кривой вибрации (нейтральный моно оставляет чистым).
pub fn boost_vivid(c: Color32, dark: bool) -> Color32 {
    let [r, g, b] = to_rgb_f(c);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) * 0.5;
    if d < 1e-4 {
        return c;
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min).max(1e-6)
    } else {
        d / (max + min).max(1e-6)
    };
    if s < 0.04 {
        return c;
    }
    let h = if (max - r).abs() < 1e-6 {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if (max - g).abs() < 1e-6 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    let s2 = (1.0 - (1.0 - s).powf(2.45)).clamp(0.0, 1.0);
    let l2 = if dark {
        (l * 1.06 + 0.04).clamp(0.46, 0.57)
    } else {
        (l * 0.82).clamp(0.28, 0.44)
    };
    let q = if l2 < 0.5 {
        l2 * (1.0 + s2)
    } else {
        l2 + s2 - l2 * s2
    };
    let p_val = 2.0 * l2 - q;
    let hue2rgb = |t0: f32| -> f32 {
        let mut t = t0;
        if t < 0.0 { t += 1.0; }
        if t > 1.0 { t -= 1.0; }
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
    from_rgb_f([hue2rgb(h + 1.0 / 3.0), hue2rgb(h), hue2rgb(h - 1.0 / 3.0)])
}

pub fn font_medium() -> FontFamily {
    FontFamily::Name(Arc::from("inter-medium"))
}

pub fn font_semibold() -> FontFamily {
    FontFamily::Name(Arc::from("inter-semibold"))
}

pub fn font_bold() -> FontFamily {
    FontFamily::Name(Arc::from("inter-bold"))
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Inter-Regular".to_owned(),
        Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Inter-Regular.ttf"))),
    );
    fonts.font_data.insert(
        "Inter-Medium".to_owned(),
        Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Inter-Medium.ttf"))),
    );
    fonts.font_data.insert(
        "Inter-SemiBold".to_owned(),
        Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"))),
    );
    fonts.font_data.insert(
        "Inter-Bold".to_owned(),
        Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Inter-Bold.ttf"))),
    );

    let default_fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Inter-Regular".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "Inter-Regular".to_owned());
    let with_fallbacks = |mut base: Vec<String>| {
        for f in &default_fallbacks {
            if !base.contains(f) {
                base.push(f.clone());
            }
        }
        base
    };
    fonts.families.insert(
        font_medium(),
        with_fallbacks(vec!["Inter-Medium".to_owned(), "Inter-Regular".to_owned()]),
    );
    fonts.families.insert(
        font_semibold(),
        with_fallbacks(vec!["Inter-SemiBold".to_owned(), "Inter-Regular".to_owned()]),
    );
    fonts.families.insert(
        font_bold(),
        with_fallbacks(vec!["Inter-Bold".to_owned(), "Inter-SemiBold".to_owned()]),
    );
    ctx.set_fonts(fonts);
}

pub fn apply_egui_style(ctx: &egui::Context, p: &Palette) {
    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(egui::TextStyle::Small, egui::FontId::new(FS_SM, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::new(FS_BODY, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Button, egui::FontId::new(FS_BODY, font_medium()));
    style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::new(FS_TITLE, font_semibold()));
    style.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::new(FS_BODY, FontFamily::Monospace));
    // Скрываем полосы скролла; прокрутка колесом и трекпадом работает.
    style.spacing.scroll.bar_width = 0.0;
    style.spacing.scroll.bar_inner_margin = 0.0;
    style.spacing.scroll.bar_outer_margin = 0.0;
    style.spacing.scroll.floating = true;
    style.spacing.scroll.floating_allocated_width = 0.0;
    style.spacing.scroll.floating_width = 0.0;
    style.spacing.scroll.handle_min_length = 0.0;
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    style.interaction.tooltip_delay = 0.35;

    let mut v = if p.dark { Visuals::dark() } else { Visuals::light() };
    let popup_bg = with_alpha(p.card2, 1.0);
    let hover_bg = with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 });
    let field_bg = with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 });
    v.panel_fill = p.bg;
    v.window_fill = popup_bg;
    v.faint_bg_color = p.chip;
    v.extreme_bg_color = field_bg;
    v.override_text_color = Some(p.txt);
    v.selection.bg_fill = with_alpha(p.acc, 0.32);
    v.selection.stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(R_MD as u8);
    v.menu_corner_radius = CornerRadius::same(R_MD as u8);
    v.window_stroke = Stroke::NONE;
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: from_straight_srgba(0, 0, 0, if p.dark { 110 } else { 40 }),
    };
    v.popup_shadow = v.window_shadow;
    v.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    v.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.noninteractive.bg_stroke = Stroke::NONE;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.txt);
    v.widgets.inactive.bg_fill = field_bg;
    v.widgets.inactive.weak_bg_fill = field_bg;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.corner_radius = CornerRadius::same(R_BTN as u8);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.txt);
    v.widgets.hovered.bg_fill = hover_bg;
    v.widgets.hovered.weak_bg_fill = hover_bg;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.corner_radius = CornerRadius::same(R_BTN as u8);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.txt);
    v.widgets.active.bg_fill = with_alpha(p.acc, 0.22);
    v.widgets.active.weak_bg_fill = with_alpha(p.acc, 0.22);
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.corner_radius = CornerRadius::same(R_BTN as u8);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.txt);
    v.widgets.open.bg_fill = hover_bg;
    v.widgets.open.weak_bg_fill = hover_bg;
    v.widgets.open.bg_stroke = Stroke::NONE;
    v.widgets.open.corner_radius = CornerRadius::same(R_BTN as u8);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.txt);
    style.visuals = v;
    // Apply to both Dark and Light theme slots so OS ThemeChanged events on Windows
    // can never expose unstyled default egui colors/borders/scrollbars.
    let style = Arc::new(style);
    ctx.set_style_of(egui::Theme::Dark, Arc::clone(&style));
    ctx.set_style_of(egui::Theme::Light, style);
}

pub fn fmt_ms(ms: i64) -> String {
    if ms <= 0 {
        return "0:00".to_string();
    }
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn tracks_count(n: usize) -> String {
    let m100 = n % 100;
    let m10 = n % 10;
    let word = if (11..=14).contains(&m100) {
        "треков"
    } else if m10 == 1 {
        "трек"
    } else if (2..=4).contains(&m10) {
        "трека"
    } else {
        "треков"
    };
    format!("{n} {word}")
}

pub fn service_name_in(name: &str) -> &str {
    match name {
        "Яндекс Музыка" => "Яндекс Музыке",
        "VK Музыка" => "VK Музыке",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sat_of(c: Color32) -> f32 {
        let [r, g, b] = to_rgb_f(c);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        let l = (max + min) * 0.5;
        if d < 1e-4 {
            0.0
        } else if l > 0.5 {
            d / (2.0 - max - min).max(1e-6)
        } else {
            d / (max + min).max(1e-6)
        }
    }

    #[test]
    fn boost_vivid_enhances_cover_color_and_preserves_neutral() {
        let muted = Color32::from_rgb(120, 145, 175);
        let boosted_dark = boost_vivid(muted, true);
        let boosted_light = boost_vivid(muted, false);
        assert!(sat_of(boosted_dark) > sat_of(muted) + 0.15);
        assert!(sat_of(boosted_light) > sat_of(muted) + 0.15);
        assert!(luminance(boosted_dark) > luminance(boosted_light));

        let white = Color32::from_rgb(0xF5, 0xF5, 0xF5);
        assert_eq!(boost_vivid(white, true), white);
    }

    #[test]
    fn palette_animator_transitions_vivid_contrast_smoothly() {
        let cover = Color32::from_rgb(110, 140, 190);
        let mut look = Look {
            theme: ThemeMode::Dark,
            accent: Accent::Auto,
            motion: true,
            vivid: false,
            brain: true,
            immersion: false,
            fullscreen_click_exit: true,
            preferred_service: "ynd".to_string(),
            sidebar_collapsed: false,
            pinned_services: Vec::new(),
            sync_shift_ms: 0,
            cover_color: Some(cover),
            cover_palette: vec![cover, Color32::from_rgb(180, 120, 160), Color32::from_rgb(110, 175, 150)],
        };
        let mut anim = PaletteAnimator::new();
        let p_norm = anim.update(&look, true, 0.016);
        assert_eq!(p_norm.vivid, 0.0);

        look.vivid = true;
        let p_mid = anim.update(&look, true, 0.05);
        assert!(p_mid.vivid > 0.0 && p_mid.vivid < 1.0);
        assert!(anim.is_animating());

        let mut p_hi = p_mid;
        for _ in 0..40 {
            p_hi = anim.update(&look, true, 0.05);
        }
        assert!(p_hi.vivid > 0.99);
        assert!(sat_of(p_hi.acc) > sat_of(p_norm.acc));
        assert!(p_hi.txt.r() >= p_norm.txt.r());
        assert!(p_hi.card.a() < p_norm.card.a());
    }
}
