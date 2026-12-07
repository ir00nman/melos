use crate::audio::player::PLAYER;
use crate::core::model::{NodeItem, NodeKind};
use crate::download::DOWNLOAD_INDEX;
use crate::library::LIBRARY;
use crate::services::{site_menu_layout, MusicService, SERVICES};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::kit::{paint_concave_corner_fan, paint_concave_tab_right, text_trunc};
use crate::ui::state::{open_node, NavState, Screen, Sheet, MELOS_SECTION};
use crate::ui::theme::{font_bold, font_medium, font_semibold, mul_alpha, with_alpha, Look, Palette, R_BTN, R_LG};
use egui::{Align2, CornerRadius, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, ScrollArea, Sense, Ui, Vec2};
use std::sync::Arc;

pub const SIDEBAR_RAIL_W: f32 = 64.0;
pub const SIDEBAR_FULL_W: f32 = 220.0;

#[derive(Default)]
pub struct GlideState {
    pub active_y: f32,
    pub active_alpha: f32,
    pub hover_y: f32,
    pub hover_alpha: f32,
    pub active_inited: bool,
    pub hover_inited: bool,
    pub animating: bool,
}

impl GlideState {
    pub fn step(
        &mut self,
        dt: f32,
        motion: bool,
        active_target: Option<f32>,
        hover_target: Option<f32>,
    ) {
        let k_act = if motion { 1.0 - (-dt * 26.0).exp() } else { 1.0 };
        let k_hov = if motion { 1.0 - (-dt * 34.0).exp() } else { 1.0 };
        let k_fade = if motion { 1.0 - (-dt * 18.0).exp() } else { 1.0 };
        let mut anim = false;

        if let Some(ty) = active_target {
            if !self.active_inited || self.active_alpha < 0.05 {
                self.active_y = ty;
                self.active_inited = true;
            } else {
                self.active_y += (ty - self.active_y) * k_act;
                if (ty - self.active_y).abs() > 0.2 {
                    anim = true;
                } else {
                    self.active_y = ty;
                }
            }
            self.active_alpha += (1.0 - self.active_alpha) * k_fade;
            if (1.0 - self.active_alpha).abs() > 0.004 {
                anim = true;
            } else {
                self.active_alpha = 1.0;
            }
        } else {
            self.active_alpha += (0.0 - self.active_alpha) * k_fade;
            if self.active_alpha > 0.004 {
                anim = true;
            } else {
                self.active_alpha = 0.0;
            }
        }

        if let Some(ty) = hover_target {
            if !self.hover_inited || self.hover_alpha < 0.05 {
                self.hover_y = ty;
                self.hover_inited = true;
            } else {
                self.hover_y += (ty - self.hover_y) * k_hov;
                if (ty - self.hover_y).abs() > 0.2 {
                    anim = true;
                } else {
                    self.hover_y = ty;
                }
            }
            self.hover_alpha += (1.0 - self.hover_alpha) * k_fade;
            if (1.0 - self.hover_alpha).abs() > 0.004 {
                anim = true;
            } else {
                self.hover_alpha = 1.0;
            }
        } else {
            self.hover_alpha += (0.0 - self.hover_alpha) * k_fade;
            if self.hover_alpha > 0.004 {
                anim = true;
            } else {
                self.hover_alpha = 0.0;
            }
        }
        self.animating = motion && anim;
    }
}

pub struct SidebarAnim {
    pub expand_p: f32,
    pub pinned_glide: GlideState,
    pub nav_glide: GlideState,
    pub footer_glide: GlideState,
    width_animating: bool,
    last_pin_cut: Option<(f32, f32)>,
    last_nav_cut: Option<(f32, f32)>,
}

impl SidebarAnim {
    pub fn new(collapsed: bool) -> Self {
        Self {
            expand_p: if collapsed { 0.0 } else { 1.0 },
            pinned_glide: GlideState::default(),
            nav_glide: GlideState::default(),
            footer_glide: GlideState::default(),
            width_animating: false,
            last_pin_cut: None,
            last_nav_cut: None,
        }
    }

    pub fn is_animating(&self) -> bool {
        self.width_animating
            || self.pinned_glide.animating
            || self.nav_glide.animating
            || self.footer_glide.animating
    }

    pub fn step_width(&mut self, collapsed: bool, motion: bool, dt: f32, full_w: f32) -> f32 {
        let target = if collapsed { 0.0 } else { 1.0 };
        if !motion {
            self.expand_p = target;
            self.width_animating = false;
        } else {
            let k = 1.0 - (-dt * 16.0).exp();
            self.expand_p += (target - self.expand_p) * k;
            if (self.expand_p - target).abs() < 0.002 {
                self.expand_p = target;
                self.width_animating = false;
            } else {
                self.width_animating = true;
            }
        }
        SIDEBAR_RAIL_W + (full_w.max(SIDEBAR_RAIL_W) - SIDEBAR_RAIL_W) * self.expand_p
    }
}

struct NavEntry {
    label: String,
    active: bool,
    icon: Ic,
    badge: Option<String>,
    action: NavAction,
}

enum NavAction {
    Go(Screen),
    OpenNode(NodeItem),
    Login(String),
}

fn service_node_icon(node: &NodeItem) -> Ic {
    let key = node.id.to_lowercase();
    if key.contains("wave") || node.kind == NodeKind::Radio {
        Ic::Wave
    } else if key.contains("chart") || key.contains("top") {
        Ic::Speed
    } else if key.contains("new") || key.contains("release") {
        Ic::Note
    } else if key.contains("mytracks") || key.contains("like") {
        Ic::Heart
    } else if key.contains("playlist") || node.content_kind == NodeKind::Playlist {
        Ic::List
    } else if key.contains("album") || node.content_kind == NodeKind::Album {
        Ic::Disc
    } else if key.contains("artist") || node.content_kind == NodeKind::Artist {
        Ic::User
    } else if key.contains("history") || key.contains("recent") {
        Ic::Clock
    } else if key.contains("stream") || key.contains("recommend") {
        Ic::Radio
    } else if node.content_kind == NodeKind::Track {
        Ic::Note
    } else {
        Ic::Folder
    }
}

pub fn draw_sidebar(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    look: &Look,
    nav: &mut NavState,
    anim: &mut SidebarAnim,
    atlas: &mut IconAtlas,
    dt: f32,
    chrome_alpha: f32,
    enter_immersion_on_brand: &mut bool,
) {
    if chrome_alpha <= 0.01 {
        return;
    }
    // Блокируем прокликивание пустых областей сайдбара сквозь него в Brain
    let _ = ui.interact(rect, Id::new("sidebar_bg"), Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point().max(1.0);
    let snap_px = |v: f32| (v * ppp).round() / ppp;
    let expand_p = anim.expand_p;
    let label_alpha = ((expand_p - 0.18) / 0.82).clamp(0.0, 1.0) * chrome_alpha;
    let side_bg = mul_alpha(p.side_bg(), chrome_alpha);

    // В стеклянном режиме вырезаем полосы под активными вогнутыми вкладками, чтобы p.card и side_bg не складывались по альфе
    let mut cuts: Vec<(f32, f32)> = Vec::new();
    if p.card.a() < 255 {
        if let Some((y0, y1)) = anim.last_pin_cut {
            if y1 > y0 {
                cuts.push((y0.max(rect.top()), y1.min(rect.bottom())));
            }
        }
        if let Some((y0, y1)) = anim.last_nav_cut {
            if y1 > y0 {
                cuts.push((y0.max(rect.top()), y1.min(rect.bottom())));
            }
        }
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    if cuts.is_empty() {
        ui.painter().rect_filled(
            rect,
            CornerRadius {
                nw: R_LG as u8,
                sw: R_LG as u8,
                ne: 0,
                se: 0,
            },
            side_bg,
        );
    } else {
        let cut_l = (rect.left() + 12.0).min(rect.right());
        let tab_r = 10.0_f32;
        let ear_u8 = 9_u8;
        let mut cur_y = rect.top();
        let mut prev_had_cut = false;
        for (cy0, cy1) in cuts {
            if cy0 > cur_y {
                let is_top = (cur_y - rect.top()).abs() < 0.5;
                let max_r = ((cy0 - cur_y) * 0.5).floor().max(0.0) as u8;
                let ne = if prev_had_cut { ear_u8.min(max_r) } else { 0 };
                let se = ear_u8.min(max_r);
                ui.painter().rect_filled(
                    Rect::from_min_max(Pos2::new(rect.left(), cur_y), Pos2::new(rect.right(), cy0)),
                    CornerRadius {
                        nw: if is_top { (R_LG as u8).min(max_r) } else { 0 },
                        sw: 0,
                        ne,
                        se,
                    },
                    side_bg,
                );
            }
            if cy1 > cy0 {
                // Левый узкий край слева от вкладки + вогнутые клинья под её левые скругления 10 px (без наложения альфы)
                ui.painter().rect_filled(
                    Rect::from_min_max(Pos2::new(rect.left(), cy0), Pos2::new(cut_l, cy1)),
                    CornerRadius::ZERO,
                    side_bg,
                );
                let r_eff = tab_r.min((cy1 - cy0) * 0.45);
                paint_concave_corner_fan(
                    ui.painter(),
                    Pos2::new(cut_l, cy0),
                    Pos2::new(cut_l + r_eff, cy0),
                    Pos2::new(cut_l, cy0 + r_eff),
                    side_bg,
                );
                paint_concave_corner_fan(
                    ui.painter(),
                    Pos2::new(cut_l, cy1),
                    Pos2::new(cut_l, cy1 - r_eff),
                    Pos2::new(cut_l + r_eff, cy1),
                    side_bg,
                );
                cur_y = cur_y.max(cy1);
                prev_had_cut = true;
            }
        }
        if cur_y < rect.bottom() {
            let max_r = ((rect.bottom() - cur_y) * 0.5).floor().max(0.0) as u8;
            ui.painter().rect_filled(
                Rect::from_min_max(Pos2::new(rect.left(), cur_y), rect.max),
                CornerRadius {
                    nw: 0,
                    sw: (R_LG as u8).min(max_r),
                    ne: if prev_had_cut { ear_u8.min(max_r) } else { 0 },
                    se: 0,
                },
                side_bg,
            );
        }
    }
    anim.last_pin_cut = None;
    anim.last_nav_cut = None;

    let visible = SERVICES.visible();
    let pinned: Vec<Arc<dyn MusicService>> = visible
        .iter()
        .filter(|s| look.pinned_services.iter().any(|id| id == s.id()))
        .cloned()
        .collect();
    let active_svc = pinned.iter().find(|s| s.id() == nav.section).cloned();

    let mut y = rect.top() + 8.0;
    let right_x = rect.right();

    // 1) Шапка «Melos» (40 px, центр логотипа жёстко в x = rect.left() + 32 px — 0 px скачка при сворачивании)
    let brand_rect = Rect::from_min_max(Pos2::new(rect.left(), y), Pos2::new(right_x, y + 40.0));
    let brand_resp = ui
        .interact(brand_rect, Id::new("sb_brand"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let brand_tip = if PLAYER.current().is_some() {
        "Главная · Полноэкранный режим"
    } else {
        "На главную"
    };
    let brand_resp = brand_resp.on_hover_text(brand_tip);
    atlas.paint_icon(
        &ctx,
        ui.painter(),
        Pos2::new(rect.left() + SIDEBAR_RAIL_W * 0.5, brand_rect.center().y),
        24.0,
        Ic::MelosLogo,
        with_alpha(p.txt, chrome_alpha),
    );
    if label_alpha > 0.01 {
        let clip_r = Rect::from_min_max(
            Pos2::new(rect.left() + SIDEBAR_RAIL_W, brand_rect.top()),
            Pos2::new(right_x - 10.0, brand_rect.bottom()),
        );
        let lp = ui.painter().with_clip_rect(clip_r);
        lp.text(
            Pos2::new(rect.left() + SIDEBAR_RAIL_W, brand_rect.center().y),
            Align2::LEFT_CENTER,
            "Melos",
            FontId::new(17.5, font_bold()),
            with_alpha(p.txt, label_alpha),
        );
    }
    if brand_resp.clicked() {
        nav.select_section(MELOS_SECTION.to_string());
        nav.go(Screen::Home);
        if PLAYER.current().is_some() {
            *enter_immersion_on_brand = true;
        }
    }
    y += 40.0;

    // 2) Закреплённые сервисы: активный так же вогнуто втекает в Stage (как в Kotlin Stage.kt!)
    if !pinned.is_empty() {
        y += 2.0;
        let item_h = 36.0;
        let gap = 2.0;
        let step = item_h + gap;
        let list_top = y;
        let active_idx = active_svc
            .as_ref()
            .and_then(|a| pinned.iter().position(|s| s.id() == a.id()));

        let mut hovered_idx = None;
        let mut clicked_svc: Option<(String, bool)> = None;
        for (i, s) in pinned.iter().enumerate() {
            // Включаем 2px зазор в хитбокс, чтобы подсветка не моргала между строками
            let slot_bot = if i + 1 < pinned.len() { gap } else { 0.0 };
            let r = Rect::from_min_max(
                Pos2::new(rect.left(), list_top + i as f32 * step),
                Pos2::new(right_x, list_top + i as f32 * step + item_h + slot_bot),
            );
            let resp = ui
                .interact(r, Id::new(("sb_pin", s.id())), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() {
                hovered_idx = Some(i);
            }
            if expand_p < 0.25 {
                resp.clone().on_hover_text(s.name());
            }
            if resp.clicked() {
                clicked_svc = Some((s.id().to_string(), active_idx == Some(i)));
            }
        }

        anim.pinned_glide.step(
            dt,
            look.motion,
            active_idx.map(|i| list_top + i as f32 * step),
            hovered_idx
                .filter(|&i| active_idx != Some(i))
                .map(|i| list_top + i as f32 * step),
        );

        let pad_l = rect.left() + 12.0;
        let rail_r = rect.left() + 52.0;
        let exp_r = (right_x - 12.0).max(rail_r);
        let cur_r = rail_r + (exp_r - rail_r) * expand_p;

        if anim.pinned_glide.hover_alpha > 0.005 {
            let hr = Rect::from_min_max(
                Pos2::new(pad_l, anim.pinned_glide.hover_y),
                Pos2::new(cur_r, anim.pinned_glide.hover_y + item_h),
            );
            let tint = with_alpha(
                p.txt,
                (if p.dark { 0.042 } else { 0.045 }) * anim.pinned_glide.hover_alpha * chrome_alpha,
            );
            ui.painter()
                .rect_filled(hr, CornerRadius::same(R_BTN as u8), tint);
        }
        if anim.pinned_glide.active_alpha > 0.005 {
            let ty0 = snap_px(anim.pinned_glide.active_y);
            let ty1 = snap_px(ty0 + item_h);
            if anim.pinned_glide.active_alpha > 0.92 {
                anim.last_pin_cut = Some((ty0, ty1));
            }
            let col = mul_alpha(p.card, anim.pinned_glide.active_alpha * chrome_alpha);
            paint_concave_tab_right(
                ui.painter(),
                pad_l,
                right_x,
                ty0,
                ty1,
                10.0,
                9.0,
                col,
            );
        }

        for (i, s) in pinned.iter().enumerate() {
            let on = active_idx == Some(i);
            let hov = hovered_idx == Some(i);
            let cy = list_top + i as f32 * step + item_h * 0.5;
            if !atlas.paint_logo(
                &ctx,
                ui.painter(),
                Pos2::new(rect.left() + SIDEBAR_RAIL_W * 0.5, cy),
                19.0,
                s.id(),
                chrome_alpha,
            ) {
                ui.painter().text(
                    Pos2::new(rect.left() + SIDEBAR_RAIL_W * 0.5, cy),
                    Align2::CENTER_CENTER,
                    s.name().chars().next().unwrap_or('?').to_uppercase().to_string(),
                    FontId::new(13.0, font_bold()),
                    with_alpha(if on { p.acc } else { p.txt }, chrome_alpha),
                );
            }
            if label_alpha > 0.01 {
                let clip_r = Rect::from_min_max(
                    Pos2::new(rect.left() + SIDEBAR_RAIL_W, list_top + i as f32 * step),
                    Pos2::new(right_x - 14.0, list_top + i as f32 * step + item_h),
                );
                let lp = ui.painter().with_clip_rect(clip_r);
                let tc = if on || hov { p.txt } else { with_alpha(p.txt, 0.84) };
                text_trunc(
                    &lp,
                    Pos2::new(rect.left() + SIDEBAR_RAIL_W, cy),
                    Align2::LEFT_CENTER,
                    s.name(),
                    FontId::new(13.5, if on { font_semibold() } else { font_medium() }),
                    mul_alpha(tc, label_alpha),
                    clip_r.width(),
                );
            }
        }

        if let Some((sid, was_on)) = clicked_svc {
            if was_on {
                nav.select_section(MELOS_SECTION.to_string());
            } else {
                nav.select_section(sid);
            }
        }

        y = list_top + pinned.len() as f32 * step - gap + 2.0;
        // Разделитель под закреплёнными сервисами (отступ 9 px даёт чистый зазор под нижнее вогнутое ушко 12 px)
        y += 9.0;
        ui.painter().line_segment(
            [Pos2::new(rect.left() + 14.0, y), Pos2::new(right_x - 14.0, y)],
            egui::Stroke::new(1.0_f32, with_alpha(p.bd, 0.35 * chrome_alpha)),
        );
        y += 2.0;
    }

    // 3) Футер «Настройки» закреплён снизу (компактный 36 px + разделитель)
    let footer_h = 36.0;
    let footer_top = rect.bottom() - 8.0 - footer_h;
    let div2_y = footer_top - 6.0;
    ui.painter().line_segment(
        [Pos2::new(rect.left() + 14.0, div2_y), Pos2::new(right_x - 14.0, div2_y)],
        egui::Stroke::new(1.0_f32, with_alpha(p.bd, 0.45 * chrome_alpha)),
    );

    // 4) Средняя зона меню: MelosMenu или ServiceMenu (компактные строки 36 px — Яндекс Музыка помещается целиком без скролла!)
    let mid_rect = Rect::from_min_max(Pos2::new(rect.left(), y), Pos2::new(right_x, div2_y - 5.0));
    let groups = build_menu_groups(active_svc.as_ref(), nav);

    let mut mid_ui = ui.new_child(egui::UiBuilder::new().max_rect(mid_rect));
    ScrollArea::vertical()
        .id_salt("sidebar_mid_scroll")
        .auto_shrink([false, false])
        .show(&mut mid_ui, |ui| {
            let item_h = 36.0;
            let gap = 2.0;
            let pad_v = 12.0;
            // Вычисляем точные Y-координаты всех строк внутри скролла для единого перетекающего вогнутого таба
            let mut total_h = pad_v;
            let mut row_ys: Vec<(f32, usize, usize)> = Vec::new();
            let mut header_ys: Vec<(f32, &'static str, bool)> = Vec::new();
            for (gi, (hdr, entries)) in groups.iter().enumerate() {
                if let Some(title) = hdr {
                    header_ys.push((total_h, title, gi > 0));
                    total_h += 22.0 + 2.0;
                }
                for ei in 0..entries.len() {
                    row_ys.push((total_h, gi, ei));
                    total_h += item_h + if ei + 1 < entries.len() { gap } else { 0.0 };
                }
                total_h += 2.0;
            }
            total_h += pad_v;

            let (area_rect, _) =
                ui.allocate_exact_size(Vec2::new(mid_rect.width(), total_h), Sense::hover());
            let base_y = area_rect.top();
            let left_x = area_rect.left();
            let r_x = area_rect.right();

            let mut active_y: Option<f32> = None;
            let mut hover_y: Option<f32> = None;
            let mut hovered_pair: Option<(usize, usize)> = None;
            let mut triggered: Option<NavAction> = None;

            for &(ry, gi, ei) in &row_ys {
                let e = &groups[gi].1[ei];
                let slot_bot = if ei + 1 < groups[gi].1.len() { gap } else { 0.0 };
                let row_r = Rect::from_min_max(
                    Pos2::new(left_x, base_y + ry),
                    Pos2::new(r_x, base_y + ry + item_h + slot_bot),
                );
                let resp = ui
                    .interact(row_r, Id::new(("sb_nav", gi, ei, &e.label)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if expand_p < 0.25 {
                    resp.clone().on_hover_text(&e.label);
                }
                if e.active {
                    active_y = Some(ry);
                }
                if resp.hovered() {
                    if !e.active {
                        hover_y = Some(ry);
                    }
                    hovered_pair = Some((gi, ei));
                }
                if resp.clicked() {
                    triggered = Some(match &e.action {
                        NavAction::Go(sc) => NavAction::Go(sc.clone()),
                        NavAction::OpenNode(n) => NavAction::OpenNode(n.clone()),
                        NavAction::Login(id) => NavAction::Login(id.clone()),
                    });
                }
            }

            anim.nav_glide.step(dt, look.motion, active_y, hover_y);

            let pad_l = left_x + 12.0;
            let rail_r = left_x + 52.0;
            let exp_r = (r_x - 12.0).max(rail_r);
            let cur_r = rail_r + (exp_r - rail_r) * expand_p;

            // 4a) Перетекающая подсветка наведения (мягче активной вкладки, чтобы не сливалась с p.card)
            if anim.nav_glide.hover_alpha > 0.005 {
                let hr = Rect::from_min_max(
                    Pos2::new(pad_l, base_y + anim.nav_glide.hover_y),
                    Pos2::new(cur_r, base_y + anim.nav_glide.hover_y + item_h),
                );
                let tint = with_alpha(
                    p.txt,
                    (if p.dark { 0.042 } else { 0.045 }) * anim.nav_glide.hover_alpha * chrome_alpha,
                );
                ui.painter()
                    .rect_filled(hr, CornerRadius::same(R_BTN as u8), tint);
            }

            // 4b) Активная вкладка: бесшовно вогнуто втекает в Stage (с точной альфой p.card в стеклянном режиме!)
            if anim.nav_glide.active_alpha > 0.005 {
                let ty0 = snap_px(base_y + anim.nav_glide.active_y);
                let ty1 = snap_px(ty0 + item_h);
                if anim.nav_glide.active_alpha > 0.92 && ty1 > mid_rect.top() && ty0 < mid_rect.bottom() {
                    anim.last_nav_cut = Some((ty0.max(mid_rect.top()), ty1.min(mid_rect.bottom())));
                }
                let col = mul_alpha(p.card, anim.nav_glide.active_alpha * chrome_alpha);
                paint_concave_tab_right(
                    ui.painter(),
                    pad_l,
                    r_x,
                    ty0,
                    ty1,
                    10.0,
                    9.0,
                    col,
                );
            }

            // 4c) Заголовки групп («КОЛЛЕКЦИЯ», «БИБЛИОТЕКА»…) с плавным переходом в черту при сворачивании
            for &(hy, title, show_line) in &header_ys {
                let h_cy = base_y + hy + 11.0;
                if show_line && label_alpha < 0.99 {
                    let la = (1.0 - label_alpha) * 0.35 * chrome_alpha;
                    ui.painter().line_segment(
                        [Pos2::new(left_x + 20.0, h_cy), Pos2::new(left_x + SIDEBAR_RAIL_W - 20.0, h_cy)],
                        egui::Stroke::new(1.0_f32, with_alpha(p.bd, la)),
                    );
                }
                if label_alpha > 0.01 {
                    let clip_r = Rect::from_min_max(
                        Pos2::new(left_x, base_y + hy),
                        Pos2::new(r_x - 10.0, base_y + hy + 22.0),
                    );
                    let lp = ui.painter().with_clip_rect(clip_r);
                    lp.text(
                        Pos2::new(left_x + 22.0, h_cy + 2.0),
                        Align2::LEFT_CENTER,
                        title.to_uppercase(),
                        FontId::new(10.5, font_bold()),
                        with_alpha(p.muted, label_alpha),
                    );
                }
            }

            // 4d) Иконки и подписи строк
            for &(ry, gi, ei) in &row_ys {
                let e = &groups[gi].1[ei];
                let hov = hovered_pair == Some((gi, ei));
                let cy = base_y + ry + item_h * 0.5;
                let ic_col = if e.active {
                    p.acc
                } else if hov {
                    p.txt
                } else {
                    with_alpha(p.txt, 0.78)
                };
                atlas.paint_icon(
                    &ctx,
                    ui.painter(),
                    Pos2::new(left_x + SIDEBAR_RAIL_W * 0.5, cy),
                    18.0,
                    e.icon,
                    mul_alpha(ic_col, chrome_alpha),
                );
                if label_alpha > 0.01 {
                    let clip_r = Rect::from_min_max(
                        Pos2::new(left_x + SIDEBAR_RAIL_W, base_y + ry),
                        Pos2::new(r_x - 16.0, base_y + ry + item_h),
                    );
                    let lp = ui.painter().with_clip_rect(clip_r);
                    let tx_col = if e.active || hov { p.txt } else { with_alpha(p.txt, 0.82) };
                    let badge_w = e
                        .badge
                        .as_ref()
                        .map(|b| {
                            lp.layout_no_wrap(b.clone(), FontId::new(11.5, FontFamily::Proportional), p.muted)
                                .size()
                                .x
                                + 8.0
                        })
                        .unwrap_or(0.0);
                    text_trunc(
                        &lp,
                        Pos2::new(left_x + SIDEBAR_RAIL_W, cy),
                        Align2::LEFT_CENTER,
                        &e.label,
                        FontId::new(14.0, if e.active { font_semibold() } else { font_medium() }),
                        mul_alpha(tx_col, label_alpha),
                        (clip_r.width() - badge_w).max(10.0),
                    );
                    if let Some(ref b) = e.badge {
                        lp.text(
                            Pos2::new(clip_r.right(), cy),
                            Align2::RIGHT_CENTER,
                            b,
                            FontId::new(11.5, FontFamily::Proportional),
                            with_alpha(p.muted, label_alpha),
                        );
                    }
                }
            }

            if let Some(act) = triggered {
                match act {
                    NavAction::Go(sc) => nav.go(sc),
                    NavAction::OpenNode(node) => open_node(node),
                    NavAction::Login(sid) => {
                        nav.login_for = Some(sid);
                        nav.sheet = Some(Sheet::Settings);
                    }
                }
            }
        });

    // 5) Нижняя кнопка «Настройки» (одна ровная строка, фиксированная колонка иконок 64 px)
    let set_rect = Rect::from_min_max(
        Pos2::new(rect.left(), footer_top),
        Pos2::new(right_x, footer_top + footer_h),
    );
    let set_resp = ui
        .interact(set_rect, Id::new("sb_settings"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if expand_p < 0.25 {
        set_resp.clone().on_hover_text("Настройки");
    }
    let set_on = nav.sheet == Some(Sheet::Settings);
    anim.footer_glide.step(
        dt,
        look.motion,
        if set_on { Some(footer_top) } else { None },
        if set_resp.hovered() { Some(footer_top) } else { None },
    );
    let pad_l = rect.left() + 12.0;
    let rail_r = rect.left() + 52.0;
    let exp_r = (right_x - 12.0).max(rail_r);
    let cur_r = rail_r + (exp_r - rail_r) * expand_p;
    if anim.footer_glide.hover_alpha > 0.005 {
        let hr = Rect::from_min_max(
            Pos2::new(pad_l, footer_top),
            Pos2::new(cur_r, footer_top + footer_h),
        );
        ui.painter().rect_filled(
            hr,
            CornerRadius::same(R_BTN as u8),
            with_alpha(p.txt, (if p.dark { 0.06 } else { 0.048 }) * anim.footer_glide.hover_alpha * chrome_alpha),
        );
    }
    if set_on {
        let ar = Rect::from_min_max(
            Pos2::new(pad_l, footer_top),
            Pos2::new(cur_r, footer_top + footer_h),
        );
        ui.painter().rect_filled(
            ar,
            CornerRadius::same(R_BTN as u8),
            with_alpha(p.acc, 0.16 * chrome_alpha),
        );
    }
    let set_col = if set_on {
        p.acc
    } else if set_resp.hovered() {
        p.txt
    } else {
        with_alpha(p.txt, 0.78)
    };
    atlas.paint_icon(
        &ctx,
        ui.painter(),
        Pos2::new(rect.left() + SIDEBAR_RAIL_W * 0.5, set_rect.center().y),
        18.0,
        Ic::Gear,
        mul_alpha(set_col, chrome_alpha),
    );
    if label_alpha > 0.01 {
        let clip_r = Rect::from_min_max(
            Pos2::new(rect.left() + SIDEBAR_RAIL_W, set_rect.top()),
            Pos2::new(right_x - 16.0, set_rect.bottom()),
        );
        let lp = ui.painter().with_clip_rect(clip_r);
        let set_tx = if set_on {
            p.acc
        } else if set_resp.hovered() {
            p.txt
        } else {
            with_alpha(p.txt, 0.84)
        };
        text_trunc(
            &lp,
            Pos2::new(rect.left() + SIDEBAR_RAIL_W, set_rect.center().y),
            Align2::LEFT_CENTER,
            "Настройки",
            FontId::new(14.0, if set_on { font_semibold() } else { font_medium() }),
            mul_alpha(set_tx, label_alpha),
            clip_r.width(),
        );
    }
    if set_resp.clicked() {
        nav.login_for = None;
        nav.sheet = if set_on { None } else { Some(Sheet::Settings) };
    }
}

fn build_menu_groups(
    active_svc: Option<&Arc<dyn MusicService>>,
    nav: &NavState,
) -> Vec<(Option<&'static str>, Vec<NavEntry>)> {
    if let Some(svc) = active_svc {
        let roots: Vec<NodeItem> = svc.root_nodes();
        let searchable = roots.iter().any(|n| n.searchable);
        let browse_roots: Vec<NodeItem> = roots.into_iter().filter(|n| !n.searchable).collect();
        let layout = site_menu_layout(svc.id());
        let mut shown = std::collections::HashSet::new();
        let mut groups: Vec<(Option<&'static str>, Vec<NavEntry>)> = Vec::new();
        let mut top = Vec::new();
        if searchable {
            let on = matches!(nav.current(), Screen::Search { service: Some(sid), .. } if sid == svc.id());
            top.push(NavEntry {
                label: "Поиск".to_string(),
                active: on,
                icon: Ic::Search,
                badge: None,
                action: NavAction::Go(Screen::Search {
                    query: String::new(),
                    service: Some(svc.id().to_string()),
                }),
            });
        }
        let radio_path = PLAYER.radio_path();
        let active_path = match nav.current() {
            Screen::Open(n) => Some(n.path.as_str()),
            Screen::Home => radio_path.as_deref(),
            _ => None,
        };
        for (hdr, keys) in layout {
            let mut entries = Vec::new();
            for k in keys {
                if let Some(node) = browse_roots.iter().find(|n| n.id == k) {
                    shown.insert(node.id.clone());
                    entries.push(NavEntry {
                        label: node.name.clone(),
                        active: active_path == Some(node.path.as_str()),
                        icon: service_node_icon(node),
                        badge: None,
                        action: NavAction::OpenNode(node.clone()),
                    });
                }
            }
            if !entries.is_empty() {
                if hdr.is_none() {
                    top.extend(entries);
                } else {
                    groups.push((hdr, entries));
                }
            }
        }
        let extra: Vec<NavEntry> = browse_roots
            .iter()
            .filter(|n| !shown.contains(&n.id))
            .map(|node| NavEntry {
                label: node.name.clone(),
                active: active_path == Some(node.path.as_str()),
                icon: service_node_icon(node),
                badge: None,
                action: NavAction::OpenNode(node.clone()),
            })
            .collect();
        if !top.is_empty() {
            groups.insert(0, (None, top));
        }
        if !extra.is_empty() {
            groups.push((None, extra));
        }
        if !svc.is_logged() && svc.login_descriptor().is_some() {
            groups.push((
                None,
                vec![NavEntry {
                    label: format!("Войти в {}", svc.name()),
                    active: false,
                    icon: Ic::User,
                    badge: None,
                    action: NavAction::Login(svc.id().to_string()),
                }],
            ));
        }
        return groups;
    }

    // Главное меню Melos (с бейджами количества для Медиатеки и Загрузок!)
    let fav_count = LIBRARY.favorites.len();
    let dl_count = DOWNLOAD_INDEX.all().len();
    let cur = nav.current();
    vec![(
        None,
        vec![
            NavEntry {
                label: "Главная".into(),
                active: matches!(cur, Screen::Home),
                icon: Ic::Home,
                badge: None,
                action: NavAction::Go(Screen::Home),
            },
            NavEntry {
                label: "Поиск".into(),
                active: matches!(cur, Screen::Search { service: None, .. }),
                icon: Ic::Search,
                badge: None,
                action: NavAction::Go(Screen::Search {
                    query: String::new(),
                    service: None,
                }),
            },
            NavEntry {
                label: "Медиатека".into(),
                active: matches!(cur, Screen::Favorites),
                icon: Ic::Heart,
                badge: (fav_count > 0).then(|| fav_count.to_string()),
                action: NavAction::Go(Screen::Favorites),
            },
            NavEntry {
                label: "История".into(),
                active: matches!(cur, Screen::History),
                icon: Ic::Clock,
                badge: None,
                action: NavAction::Go(Screen::History),
            },
            NavEntry {
                label: "Загрузки".into(),
                active: matches!(cur, Screen::Downloads),
                icon: Ic::Download,
                badge: (dl_count > 0).then(|| dl_count.to_string()),
                action: NavAction::Go(Screen::Downloads),
            },
        ],
    )]
}
