use crate::core::{active_toasts, now_ms};
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::images::ImageCache;
use crate::ui::theme::{font_bold, font_medium, font_semibold, lerp_c, with_alpha, Palette, R_BTN, R_LG, R_MD, R_SM};
use egui::epaint::{Mesh, RectShape, Vertex};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Painter, Pos2,
    Rect, Response, Sense, TextEdit, Ui, Vec2,
};

pub fn font_id(size: f32, family: FontFamily) -> FontId {
    FontId::new(size, family)
}

pub fn cap(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .font(font_id(11.0, font_bold()))
            .color(p.muted),
    );
}

pub fn text_trunc(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    if max_width <= 4.0 || text.is_empty() {
        return;
    }
    let galley = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if galley.size().x <= max_width {
        painter.text(pos, align, text, font, color);
        return;
    }
    // Binary-search char boundary for clean ellipsis truncation
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        let w = painter.layout_no_wrap(cand, font.clone(), color).size().x;
        if w <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let out: String = if lo > 0 {
        chars[..lo].iter().collect::<String>() + "…"
    } else {
        "…".to_string()
    };
    painter.text(pos, align, out, font, color);
}

/// Определяет узлы разделов с лайкнутыми/избранными треками для сердечка на обложке.
pub fn is_likes_node(node: &crate::core::model::NodeItem) -> bool {
    let id = node.id.to_lowercase();
    let path = node.path.to_lowercase();
    let name = node.name.trim().to_lowercase();
    id == "mytracks"
        || id.contains("like")
        || path.ends_with("/mytracks")
        || path.contains("/likes")
        || matches!(
            name.as_str(),
            "мне нравится" | "понравившиеся" | "лайки" | "любимые" | "избранное"
        )
}

/// Рисует скруглённую (или круглую) обложку на GPU без артефактов, с фолбэк-иконкой при загрузке.
pub fn paint_cover(
    ctx: &Context,
    painter: &Painter,
    rect: Rect,
    radius: f32,
    round: bool,
    url: Option<&str>,
    fallback: Ic,
    images: &mut ImageCache,
    atlas: &mut IconAtlas,
    p: &Palette,
) {
    let cr = if round {
        CornerRadius::same((rect.width().min(rect.height()) * 0.5).min(255.0) as u8)
    } else {
        CornerRadius::same(radius.min(255.0) as u8)
    };
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let px = (rect.width().max(rect.height()) * ctx.pixels_per_point()).round() as u32;
    if let Some(u) = url {
        if let Some(tex) = images.get_cover(ctx, u, px.max(64)) {
            let shape = RectShape::filled(rect, cr, Color32::WHITE).with_texture(tex.id(), uv);
            painter.add(shape);
            return;
        }
    }

    let is_heart = matches!(fallback, Ic::Heart | Ic::HeartOn);
    if is_heart {
        let tex_id = atlas.cover_heart_texture(ctx);
        let c_tl = lerp_c(p.acc, p.txt, if p.dark { 0.14 } else { 0.08 });
        let c_tr = p.acc;
        let c_bl = lerp_c(p.acc, p.c2, 0.55);
        let c_br = lerp_c(
            p.c2,
            if p.dark {
                lerp_c(p.acc, p.bg, 0.25)
            } else {
                lerp_c(p.acc, p.txt, 0.20)
            },
            0.35,
        );
        let mut mesh = Mesh::with_texture(tex_id);
        mesh.vertices = vec![
            Vertex {
                pos: rect.left_top(),
                uv: Pos2::new(0.0, 0.0),
                color: c_tl,
            },
            Vertex {
                pos: rect.right_top(),
                uv: Pos2::new(1.0, 0.0),
                color: c_tr,
            },
            Vertex {
                pos: rect.right_bottom(),
                uv: Pos2::new(1.0, 1.0),
                color: c_br,
            },
            Vertex {
                pos: rect.left_bottom(),
                uv: Pos2::new(0.0, 1.0),
                color: c_bl,
            },
        ];
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        painter.add(egui::Shape::mesh(mesh));
        return;
    }

    // Авторская процедурная заглушка Melos: тёплый/тёмный градиент, дуохромное свечение, тематический паттерн и центральная эмблема
    let base_bg = if p.dark {
        lerp_c(p.bg, p.card2, 0.55)
    } else {
        lerp_c(p.card2, p.chip, 0.60)
    };
    painter.rect_filled(rect, cr, base_bg);

    let (glow_a, glow_b, pat_tex) = atlas.cover_placeholder_textures(ctx, fallback);
    let sz = rect.width().min(rect.height());

    let ga_a = if p.dark { 0.34 } else { 0.22 };
    let gb_a = if p.dark { 0.22 } else { 0.14 };
    painter.add(RectShape::filled(rect, cr, with_alpha(p.acc, ga_a)).with_texture(glow_a, uv));
    painter.add(RectShape::filled(rect, cr, with_alpha(p.c2, gb_a)).with_texture(glow_b, uv));

    let pat_col = with_alpha(lerp_c(p.txt, p.acc, 0.22), if p.dark { 0.42 } else { 0.34 });
    painter.add(RectShape::filled(rect, cr, pat_col).with_texture(pat_tex, uv));

    let ic_col = with_alpha(lerp_c(p.txt, p.acc, 0.18), if p.dark { 0.88 } else { 0.80 });
    if sz >= 52.0 {
        let badge_col = with_alpha(if p.dark { p.bg } else { p.card }, if p.dark { 0.48 } else { 0.54 });
        painter.circle_filled(rect.center(), sz * 0.21, badge_col);
        atlas.paint_icon(ctx, painter, rect.center(), sz * 0.29, fallback, ic_col);
    } else {
        atlas.paint_icon(ctx, painter, rect.center(), sz * 0.42, fallback, ic_col);
    }
}

/// Рисует бесшовную вкладку, втекающую вправо в Stage с вогнутыми ушками (верх/низ) — 100% без выпуклых артефактов.
pub fn paint_concave_tab_right(
    painter: &Painter,
    left_x: f32,
    right_x: f32,
    top_y: f32,
    bot_y: f32,
    r: f32,
    ear: f32,
    color: Color32,
) {
    if right_x <= left_x || bot_y <= top_y || color.a() == 0 {
        return;
    }
    let r = r.min((bot_y - top_y) * 0.45).min((right_x - left_x) * 0.45);
    let ear = ear.min((bot_y - top_y) * 0.48).min((right_x - left_x) * 0.45);
    let cr = CornerRadius {
        nw: r.round() as u8,
        sw: r.round() as u8,
        ne: 0,
        se: 0,
    };
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(left_x, top_y), Pos2::new(right_x, bot_y)),
        cr,
        color,
    );

    // Верхнее вогнутое ушко: веер треугольников из (right_x, top_y) к кривой Безье
    paint_concave_corner_fan(
        painter,
        Pos2::new(right_x, top_y),
        Pos2::new(right_x - ear, top_y),
        Pos2::new(right_x, top_y - ear),
        color,
    );
    // Нижнее вогнутое ушко
    paint_concave_corner_fan(
        painter,
        Pos2::new(right_x, bot_y),
        Pos2::new(right_x, bot_y + ear),
        Pos2::new(right_x - ear, bot_y),
        color,
    );
}

/// Рисует вогнутую вкладку-корешок (FolderTab), втекающую вниз в тело панели.
pub fn paint_concave_tab_bottom(
    painter: &Painter,
    rect: Rect,
    nw_r: f32,
    ne_r: f32,
    ear: f32,
    left_ear: bool,
    right_ear: bool,
    color: Color32,
) {
    let cr = CornerRadius {
        nw: nw_r.round() as u8,
        ne: ne_r.round() as u8,
        sw: 0,
        se: 0,
    };
    painter.rect_filled(rect, cr, color);
    if left_ear {
        paint_concave_corner_fan(
            painter,
            Pos2::new(rect.left(), rect.bottom()),
            Pos2::new(rect.left() - ear, rect.bottom()),
            Pos2::new(rect.left(), rect.bottom() - ear),
            color,
        );
    }
    if right_ear {
        paint_concave_corner_fan(
            painter,
            Pos2::new(rect.right(), rect.bottom()),
            Pos2::new(rect.right(), rect.bottom() - ear),
            Pos2::new(rect.right() + ear, rect.bottom()),
            color,
        );
    }
}

/// Заполняет вогнутый уголок между вершиной `corner` и двумя точками `p0`, `p2` на расстоянии `r`
/// по точной четверти окружности (0.00 px зазора при стыковке с `CornerRadius(r)`).
pub fn paint_concave_corner_fan(painter: &Painter, corner: Pos2, p0: Pos2, p2: Pos2, color: Color32) {
    const SEG: usize = 16;
    let u = p0 - corner;
    let v = p2 - corner;
    let center = corner + u + v;
    let mut mesh = Mesh::default();
    let white_uv = Pos2::ZERO;
    mesh.vertices.push(Vertex {
        pos: corner,
        uv: white_uv,
        color,
    });
    for i in 0..=SEG {
        let theta = std::f32::consts::FRAC_PI_2 * (i as f32 / SEG as f32);
        let (s, c) = theta.sin_cos();
        let pt = center - u * s - v * c;
        mesh.vertices.push(Vertex {
            pos: pt,
            uv: white_uv,
            color,
        });
    }
    for i in 1..=SEG as u32 {
        mesh.indices.push(0);
        mesh.indices.push(i);
        mesh.indices.push(i + 1);
    }
    painter.add(egui::Shape::mesh(mesh));
}

pub fn icon_btn(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    icon: Ic,
    box_size: f32,
    icon_size: f32,
    active: bool,
    tint_override: Option<Color32>,
    round: bool,
    tooltip: Option<&str>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(box_size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let cr = if round {
        CornerRadius::same((box_size * 0.5).min(255.0) as u8)
    } else {
        CornerRadius::same(R_BTN as u8)
    };
    let bg = if active {
        with_alpha(p.acc, if p.dark { 0.18 } else { 0.13 })
    } else if resp.hovered() {
        with_alpha(p.txt, if p.dark { 0.08 } else { 0.06 })
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, cr, bg);
    }
    let tint = tint_override.unwrap_or_else(|| {
        if active {
            p.acc
        } else if resp.hovered() {
            p.txt
        } else {
            with_alpha(p.txt, 0.78)
        }
    });
    atlas.paint_icon(ui.ctx(), ui.painter(), rect.center(), icon_size, icon, tint);
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip)
    } else {
        resp
    }
}

pub fn round_filled_btn(
    ui: &mut Ui,
    atlas: &mut IconAtlas,
    icon: Ic,
    size: f32,
    icon_size: f32,
    fill: Color32,
    tint: Color32,
    round: bool,
    tooltip: Option<&str>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let cr = if round {
        CornerRadius::same((size * 0.5).min(255.0) as u8)
    } else {
        CornerRadius::same(R_BTN as u8)
    };
    let bg = if resp.is_pointer_button_down_on() {
        lerp_c(fill, Color32::BLACK, 0.12)
    } else if resp.hovered() {
        lerp_c(fill, Color32::WHITE, 0.08)
    } else {
        fill
    };
    ui.painter().rect_filled(rect, cr, bg);
    atlas.paint_icon(ui.ctx(), ui.painter(), rect.center(), icon_size, icon, tint);
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip)
    } else {
        resp
    }
}

pub fn pill(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    text: &str,
    on: bool,
    icon: Option<Ic>,
) -> Response {
    let font = font_id(13.5, if on { font_semibold() } else { font_medium() });
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), p.txt);
    let icon_w = if icon.is_some() { 21.0 } else { 0.0 };
    let size = Vec2::new((galley.size().x + icon_w + 24.0).min(280.0), 33.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let bg = if on {
        with_alpha(p.acc, if p.dark { 0.22 } else { 0.16 })
    } else if resp.hovered() {
        with_alpha(p.txt, if p.dark { 0.12 } else { 0.09 })
    } else {
        with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 })
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);

    let mut x = rect.left() + 12.0;
    if let Some(ic) = icon {
        let ic_col = if on { p.acc } else { with_alpha(p.txt, 0.80) };
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            Pos2::new(x + 7.5, rect.center().y),
            15.0,
            ic,
            ic_col,
        );
        x += 21.0;
    }
    let txt_col = if on { p.txt } else { with_alpha(p.txt, 0.88) };
    text_trunc(
        ui.painter(),
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        txt_col,
        (rect.right() - 12.0 - x).max(10.0),
    );
    resp
}

pub fn primary_btn(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    text: &str,
    icon: Option<Ic>,
) -> Response {
    let font = font_id(14.5, font_semibold());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), p.acc_ink);
    let icon_w = if icon.is_some() { 24.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + icon_w + 34.0, 40.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if resp.hovered() {
        lerp_c(p.acc, Color32::WHITE, 0.08)
    } else {
        p.acc
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);
    let mut x = rect.left() + 17.0;
    if let Some(ic) = icon {
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            Pos2::new(x + 8.5, rect.center().y),
            17.0,
            ic,
            p.acc_ink,
        );
        x += 24.0;
    }
    ui.painter()
        .text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, p.acc_ink);
    resp
}

pub fn secondary_btn(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    text: &str,
    icon: Option<Ic>,
    danger: bool,
) -> Response {
    let font = font_id(13.5, font_semibold());
    let ink = if danger { p.critical } else { p.txt };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), ink);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + icon_w + 28.0, 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let base = if danger {
        with_alpha(p.critical, if p.dark { 0.16 } else { 0.12 })
    } else {
        with_alpha(p.txt, if p.dark { 0.09 } else { 0.07 })
    };
    let bg = if resp.hovered() {
        if danger {
            with_alpha(p.critical, if p.dark { 0.24 } else { 0.18 })
        } else {
            with_alpha(p.txt, if p.dark { 0.14 } else { 0.11 })
        }
    } else {
        base
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_BTN as u8), bg);
    let mut x = rect.left() + 14.0;
    if let Some(ic) = icon {
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            Pos2::new(x + 8.0, rect.center().y),
            16.0,
            ic,
            ink,
        );
        x += 22.0;
    }
    ui.painter()
        .text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, ink);
    resp
}

pub fn seg_width<T>(ui: &Ui, p: &Palette, options: &[(T, &str)], small: bool) -> f32 {
    let pad_x = if small { 11.0 } else { 14.0 };
    let fsz = if small { 13.0 } else { 13.5 };
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let bold = font_id(fsz, font_semibold());
    let sum: f32 = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), bold.clone(), p.txt)
                .size()
                .x
                + pad_x * 2.0
        })
        .sum();
    sum + gap * (options.len().saturating_sub(1) as f32) + pad * 2.0
}

pub fn seg<T: PartialEq + Copy>(
    ui: &mut Ui,
    p: &Palette,
    options: &[(T, &str)],
    selected: &mut T,
    small: bool,
) -> bool {
    let mut changed = false;
    let h = if small { 28.0 } else { 34.0 };
    let pad = 3.0_f32;
    let gap = 2.0_f32;
    let outer_h = h + pad * 2.0;
    let pad_x = if small { 11.0 } else { 14.0 };
    let fsz = if small { 13.0 } else { 13.5 };
    let bold_font = font_id(fsz, font_semibold());
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), bold_font.clone(), p.txt)
                .size()
                .x
                + pad_x * 2.0
        })
        .collect();
    let total_w = widths.iter().sum::<f32>()
        + gap * (options.len().saturating_sub(1) as f32)
        + pad * 2.0;

    let control_id = ui.next_auto_id();
    let mut draw_inner = |ui: &mut Ui, outer: Rect| {
        ui.painter()
            .rect_filled(outer, CornerRadius::same(11), p.chip);
        let mut x = outer.left() + pad;
        let y = outer.top() + pad;
        for (idx, &(val, label)) in options.iter().enumerate() {
            let w = widths[idx];
            let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
            let on = *selected == val;
            let resp = ui
                .interact(rect, control_id.with(("seg_opt", idx)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let bg = if on {
                p.acc
            } else if resp.hovered() {
                with_alpha(p.txt, 0.08)
            } else {
                Color32::TRANSPARENT
            };
            if bg.a() > 0 {
                ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
            }
            let tc = if on {
                p.acc_ink
            } else if resp.hovered() {
                p.txt
            } else {
                with_alpha(p.txt, 0.80)
            };
            let font = font_id(fsz, if on { font_semibold() } else { font_medium() });
            ui.painter()
                .text(rect.center(), Align2::CENTER_CENTER, label, font, tc);
            if resp.clicked() && !on {
                *selected = val;
                changed = true;
            }
            x += w + gap;
        }
    };

    if total_w <= ui.available_width() + 1.0 {
        let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, outer_h), Sense::hover());
        draw_inner(ui, outer);
    } else {
        egui::ScrollArea::horizontal()
            .id_salt(control_id.with("seg_sc"))
            .max_height(outer_h)
            .min_scrolled_height(outer_h)
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, outer_h), Sense::hover());
                draw_inner(ui, outer);
            });
    }
    changed
}

pub fn switch_row(ui: &mut Ui, p: &Palette, label: &str, subtitle: Option<&str>, val: &mut bool) -> bool {
    let mut changed = false;
    let avail_w = ui.available_width();
    let text_w = (avail_w - 58.0).max(60.0);
    let sub_galley = subtitle.map(|sub| {
        ui.painter()
            .layout(sub.to_string(), font_id(12.0, FontFamily::Proportional), p.muted, text_w)
    });
    let h = if let Some(ref g) = sub_galley {
        (26.0 + g.size().y + 6.0).max(46.0)
    } else {
        34.0
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        *val = !*val;
        changed = true;
    }
    if let Some(galley) = sub_galley {
        text_trunc(
            ui.painter(),
            Pos2::new(rect.left(), rect.top() + 12.0),
            Align2::LEFT_CENTER,
            label,
            font_id(14.0, font_medium()),
            p.txt,
            text_w,
        );
        ui.painter()
            .galley(Pos2::new(rect.left(), rect.top() + 24.0), galley, p.muted);
    } else {
        text_trunc(
            ui.painter(),
            Pos2::new(rect.left(), rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font_id(14.0, font_medium()),
            p.txt,
            text_w,
        );
    }

    let sw = Rect::from_center_size(Pos2::new(rect.right() - 22.0, rect.center().y), Vec2::new(40.0, 22.0));
    let track_col = if *val {
        p.acc
    } else {
        with_alpha(p.txt, if p.dark { 0.16 } else { 0.14 })
    };
    ui.painter()
        .rect_filled(sw, CornerRadius::same(11), track_col);
    let knob_x = if *val { sw.right() - 11.0 } else { sw.left() + 11.0 };
    let knob_col = if *val { p.acc_ink } else { Color32::WHITE };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, sw.center().y), 8.0, knob_col);
    changed
}

/// Подсвечивает слова поискового запроса (регистронезависимо + ё→е) жирным акцентом, с обрезкой в одну строку.
pub fn text_trunc_highlighted(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    query: &str,
    size: f32,
    base_family: FontFamily,
    color: Color32,
    acc: Color32,
    max_width: f32,
) {
    let q = query.trim();
    if q.is_empty() || max_width <= 4.0 || text.is_empty() {
        text_trunc(painter, pos, align, text, FontId::new(size, base_family), color, max_width);
        return;
    }
    let norm_ch = |c: char| -> char {
        let lc = c.to_lowercase().next().unwrap_or(c);
        if lc == 'ё' { 'е' } else { lc }
    };
    let words: Vec<Vec<char>> = q
        .split_whitespace()
        .map(|w| w.chars().map(norm_ch).collect::<Vec<_>>())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        text_trunc(painter, pos, align, text, FontId::new(size, base_family), color, max_width);
        return;
    }
    let orig_chars: Vec<char> = text.chars().collect();
    let norm_chars: Vec<char> = orig_chars.iter().map(|&c| norm_ch(c)).collect();
    let mut hi = vec![false; orig_chars.len()];
    let mut any_hit = false;
    for w in &words {
        if w.len() > norm_chars.len() {
            continue;
        }
        for i in 0..=(norm_chars.len() - w.len()) {
            if &norm_chars[i..i + w.len()] == w.as_slice() {
                for slot in &mut hi[i..i + w.len()] {
                    *slot = true;
                }
                any_hit = true;
            }
        }
    }
    if !any_hit {
        text_trunc(painter, pos, align, text, FontId::new(size, base_family), color, max_width);
        return;
    }

    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.overflow_character = Some('…');
    let normal_fmt = egui::TextFormat {
        font_id: FontId::new(size, base_family),
        color,
        ..Default::default()
    };
    let hi_fmt = egui::TextFormat {
        font_id: FontId::new(size, font_bold()),
        color: acc,
        ..Default::default()
    };
    let mut run_start = 0usize;
    while run_start < orig_chars.len() {
        let is_hi = hi[run_start];
        let mut run_end = run_start + 1;
        while run_end < orig_chars.len() && hi[run_end] == is_hi {
            run_end += 1;
        }
        let seg: String = orig_chars[run_start..run_end].iter().collect();
        job.append(&seg, 0.0, if is_hi { hi_fmt.clone() } else { normal_fmt.clone() });
        run_start = run_end;
    }
    let galley = painter.layout_job(job);
    let top_left = align.anchor_size(pos, galley.size()).min;
    painter.galley(top_left, galley, color);
}

/// Плавные скелетоны-заглушки при загрузке списков треков (как Kotlin SkeletonRows).
pub fn skeleton_rows(ui: &mut Ui, p: &Palette, count: usize) {
    let t = (now_ms() % 1400) as f32 / 1400.0;
    let pulse = 0.05 + 0.04 * (t * std::f32::consts::TAU).sin().abs();
    let col = with_alpha(p.txt, pulse);
    let col_sub = with_alpha(p.txt, pulse * 0.65);
    for i in 0..count {
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::hover());
        let cov = Rect::from_min_size(Pos2::new(r.left() + 8.0, r.center().y - 20.0), Vec2::splat(40.0));
        ui.painter().rect_filled(cov, CornerRadius::same(R_SM as u8), col);
        let w1 = (140.0 + ((i * 53) % 110) as f32).min((r.width() - 90.0).max(60.0));
        let w2 = (w1 * 0.62).max(50.0);
        ui.painter().rect_filled(
            Rect::from_min_size(Pos2::new(cov.right() + 12.0, r.center().y - 11.0), Vec2::new(w1, 10.0)),
            CornerRadius::same(5),
            col,
        );
        ui.painter().rect_filled(
            Rect::from_min_size(Pos2::new(cov.right() + 12.0, r.center().y + 5.0), Vec2::new(w2, 8.0)),
            CornerRadius::same(4),
            col_sub,
        );
    }
}

pub fn search_input(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    id: Id,
    text: &mut String,
    placeholder: &str,
    height: f32,
) -> (Response, bool) {
    let mut enter = false;
    let avail_w = ui.available_width().max(60.0);
    // Строго фиксируем размер (avail_w × height): никогда не используем horizontal_centered на внешнем Ui!
    let (rect, bg_resp) = ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::click());
    let fill = with_alpha(p.txt, if p.dark { 0.07 } else { 0.055 });
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_MD as u8), fill);

    // Иконка лупы слева
    atlas.paint_icon(
        ui.ctx(),
        ui.painter(),
        Pos2::new(rect.left() + 18.0, rect.center().y),
        15.5,
        Ic::Search,
        p.muted,
    );

    let has_text = !text.is_empty();
    let clear_w = if has_text { 28.0 } else { 0.0 };
    let text_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top()),
        Pos2::new((rect.right() - clear_w - 8.0).max(rect.left() + 44.0), rect.bottom()),
    );
    let mut te_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    te_ui.set_clip_rect(text_rect);
    let resp = te_ui.add_sized(
        Vec2::new(text_rect.width(), height),
        TextEdit::singleline(text)
            .id(id)
            .frame(false)
            .font(font_id(14.0, FontFamily::Proportional))
            .hint_text(
                egui::RichText::new(placeholder)
                    .font(font_id(13.5, FontFamily::Proportional))
                    .color(with_alpha(p.muted, 0.72)),
            )
            .vertical_align(egui::Align::Center),
    );
    if bg_resp.clicked() {
        resp.request_focus();
    }
    if (resp.lost_focus() || resp.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter)) {
        enter = true;
    }

    if has_text {
        let cr = Rect::from_center_size(
            Pos2::new(rect.right() - 16.0, rect.center().y),
            Vec2::splat(24.0),
        );
        let cresp = ui
            .interact(cr, id.with("clear"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if cresp.hovered() {
            ui.painter().rect_filled(
                cr,
                CornerRadius::same(R_SM as u8),
                with_alpha(p.txt, if p.dark { 0.08 } else { 0.06 }),
            );
        }
        atlas.paint_icon(
            ui.ctx(),
            ui.painter(),
            cr.center(),
            12.0,
            Ic::X,
            if cresp.hovered() { p.txt } else { p.muted },
        );
        if cresp.clicked() {
            text.clear();
        }
    }

    (resp, enter)
}

pub struct FolderTab<'a, T> {
    pub id: T,
    pub label: &'a str,
    pub icon: Ic,
    pub badge: Option<String>,
}

/// Полоса вкладок-корешков (Текст | Очередь): 1-в-1 с Kotlin Kit.kt FolderTabBar.
/// Активная вкладка бесшовно втекает вниз в тело панели через вогнутые ушки (11 px), без наложения альфы.
pub fn folder_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    atlas: &mut IconAtlas,
    tabs: &[FolderTab<'_, T>],
    selected: &mut T,
    on_close: Option<&mut bool>,
) -> bool {
    let mut changed = false;
    let strip_bg = p.side_bg();
    let ppp = ui.ctx().pixels_per_point().max(1.0);
    let snap_px = |v: f32| (v * ppp).round() / ppp;
    let total_w = ui.available_width();
    let h = snap_px(ui.cursor().top() + 42.0) - ui.cursor().top();
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h.max(36.0)), Sense::hover());

    let close_w = if on_close.is_some() { 38.0 } else { 0.0 };
    let tabs_w = (total_w - close_w).max(60.0);
    let n = tabs.len().max(1);
    let tab_w = tabs_w / n as f32;
    let r_inner = 10.0_f32.min(tab_w * 0.35).min(h * 0.45);
    let ear = 11.0_f32.min(h * 0.48);

    // Фон полосы рисуем строго в непересекающихся с активной вкладкой областях (0 двойного блендинга):
    // нижние углы неактивных половин скругляем на `ear` ровно по контуру вогнутого ушка активной вкладки,
    // а верхние внутренние уголки дополняем вогнутыми клиньями под `r_inner` активной вкладки.
    if let Some(active_idx) = tabs.iter().position(|t| *selected == t.id) {
        let ax0 = if active_idx == 0 {
            bar_rect.left()
        } else {
            snap_px(bar_rect.left() + active_idx as f32 * tab_w)
        };
        let ax1 = if active_idx + 1 == n && close_w <= 0.0 {
            bar_rect.right()
        } else {
            snap_px(bar_rect.left() + (active_idx + 1) as f32 * tab_w)
        };
        let flush_left = active_idx == 0;
        let flush_right = active_idx + 1 == n && close_w <= 0.0;

        if !flush_left && ax0 > bar_rect.left() + 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_max(bar_rect.min, Pos2::new(ax0, bar_rect.bottom())),
                CornerRadius {
                    nw: R_LG as u8,
                    ne: 0,
                    sw: 0,
                    se: ear.round() as u8,
                },
                strip_bg,
            );
            paint_concave_corner_fan(
                ui.painter(),
                Pos2::new(ax0, bar_rect.top()),
                Pos2::new(ax0 + r_inner, bar_rect.top()),
                Pos2::new(ax0, bar_rect.top() + r_inner),
                strip_bg,
            );
        }
        if !flush_right && ax1 < bar_rect.right() - 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_max(Pos2::new(ax1, bar_rect.top()), bar_rect.max),
                CornerRadius {
                    nw: 0,
                    ne: R_LG as u8,
                    sw: ear.round() as u8,
                    se: 0,
                },
                strip_bg,
            );
            paint_concave_corner_fan(
                ui.painter(),
                Pos2::new(ax1, bar_rect.top()),
                Pos2::new(ax1, bar_rect.top() + r_inner),
                Pos2::new(ax1 - r_inner, bar_rect.top()),
                strip_bg,
            );
        }
    } else {
        ui.painter().rect_filled(
            bar_rect,
            CornerRadius {
                nw: R_LG as u8,
                ne: R_LG as u8,
                sw: 0,
                se: 0,
            },
            strip_bg,
        );
    }

    for (idx, t) in tabs.iter().enumerate() {
        let on = *selected == t.id;
        let prev_on = idx > 0 && *selected == tabs[idx - 1].id;
        let flush_left = idx == 0;
        let flush_right = idx + 1 == n && close_w <= 0.0;
        let x0 = if flush_left {
            bar_rect.left()
        } else {
            snap_px(bar_rect.left() + idx as f32 * tab_w)
        };
        let x1 = if flush_right {
            bar_rect.right()
        } else {
            snap_px(bar_rect.left() + (idx + 1) as f32 * tab_w)
        };
        let rect = Rect::from_min_max(
            Pos2::new(x0, bar_rect.top()),
            Pos2::new(x1, bar_rect.bottom()),
        );
        let resp = ui
            .interact(rect, ui.id().with(("ftab", idx)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);

        // Тонкий разделитель только между соседними неактивными вкладками (как в Kotlin Kit.kt)
        if idx > 0 && !on && !prev_on {
            ui.painter().line_segment(
                [
                    Pos2::new(x0, bar_rect.bottom() - 29.0),
                    Pos2::new(x0, bar_rect.bottom() - 13.0),
                ],
                egui::Stroke::new(1.0_f32, with_alpha(p.bd, 0.45)),
            );
        }

        if on {
            let nw_r = if flush_left { R_LG } else { r_inner };
            let ne_r = if flush_right { R_LG } else { r_inner };
            paint_concave_tab_bottom(
                ui.painter(),
                rect,
                nw_r,
                ne_r,
                ear,
                !flush_left,
                !flush_right,
                p.card,
            );
        }

        let ink = if on || resp.hovered() { p.txt } else { p.muted };
        let font = font_id(13.0, if on { font_semibold() } else { font_medium() });
        let galley = ui
            .painter()
            .layout_no_wrap(t.label.to_string(), font.clone(), ink);
        let badge_w = t
            .badge
            .as_ref()
            .map(|b| {
                ui.painter()
                    .layout_no_wrap(b.clone(), font_id(11.5, FontFamily::Proportional), ink)
                    .size()
                    .x
                    + 6.0
            })
            .unwrap_or(0.0);
        let content_w = 15.0 + 6.0 + galley.size().x + badge_w;
        let cx = rect.center().x - content_w * 0.5;
        let cy = bar_rect.center().y;

        atlas.paint_icon(ui.ctx(), ui.painter(), Pos2::new(cx + 7.5, cy), 15.0, t.icon, ink);
        ui.painter().text(
            Pos2::new(cx + 21.0, cy),
            Align2::LEFT_CENTER,
            t.label,
            font,
            ink,
        );
        if let Some(ref b) = t.badge {
            ui.painter().text(
                Pos2::new(cx + 21.0 + galley.size().x + 6.0, cy),
                Align2::LEFT_CENTER,
                b,
                font_id(11.5, FontFamily::Proportional),
                with_alpha(ink, 0.62),
            );
        }

        if resp.clicked() && !on {
            *selected = t.id;
            changed = true;
        }
    }

    if let Some(closed) = on_close {
        let cr = Rect::from_center_size(
            Pos2::new(bar_rect.right() - 20.0, bar_rect.center().y),
            Vec2::splat(28.0),
        );
        let resp = ui
            .interact(cr, ui.id().with("ftab_close"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_filled(
                cr,
                CornerRadius::same(R_SM as u8),
                with_alpha(p.txt, 0.08),
            );
        }
        atlas.paint_icon(ui.ctx(), ui.painter(), cr.center(), 14.0, Ic::X, p.muted);
        if resp.clicked() {
            *closed = true;
        }
    }

    changed
}

pub fn paint_bars(painter: &Painter, center: Pos2, playing: bool, color: Color32, time: f32) {
    let w = 3.0;
    let gap = 2.0;
    let max_h = 13.0;
    let total_w = w * 3.0 + gap * 2.0;
    let x0 = center.x - total_w * 0.5;
    let bot = center.y + max_h * 0.5;
    for i in 0..3 {
        let phase = time * 7.5 + i as f32 * 1.45;
        let frac = if playing {
            0.30 + 0.70 * (phase.sin() * 0.5 + 0.5)
        } else {
            0.42
        };
        let h = max_h * frac;
        let r = Rect::from_min_max(
            Pos2::new(x0 + i as f32 * (w + gap), bot - h),
            Pos2::new(x0 + i as f32 * (w + gap) + w, bot),
        );
        painter.rect_filled(r, CornerRadius::same(2), color);
    }
}

pub fn paint_toasts(ctx: &Context, p: &Palette) {
    let list = active_toasts();
    if list.is_empty() {
        return;
    }
    let now = now_ms();
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        Id::new("melos_toasts"),
    ));
    let mut y = if screen.height() < 320.0 {
        screen.bottom() - 12.0
    } else {
        screen.bottom() - 108.0
    };
    for t in list.iter().rev() {
        let age = (now - t.born_ms).max(0) as f32;
        let left = (t.dur_ms - (now - t.born_ms)).max(0) as f32;
        let a = (age / 140.0).min(1.0).min((left / 260.0).min(1.0));
        if a <= 0.01 {
            continue;
        }
        let font = font_id(13.5, font_medium());
        let max_text_w = (screen.width() - 52.0).clamp(100.0, 440.0);
        let text_col = with_alpha(if t.error { p.critical } else { p.txt }, a);
        let galley = painter.layout(t.text.clone(), font, text_col, max_text_w);
        let box_w = (galley.size().x + 28.0).min((screen.width() - 24.0).max(120.0));
        let box_h = (galley.size().y + 18.0).clamp(36.0, 112.0);
        let rect = Rect::from_center_size(Pos2::new(screen.center().x, y - box_h * 0.5), Vec2::new(box_w, box_h));
        let bg = if t.error {
            lerp_c(p.card2, p.critical, 0.24)
        } else {
            p.card2
        };
        painter.rect_filled(rect, CornerRadius::same(R_BTN as u8), with_alpha(bg, 0.96 * a));
        let gpos = Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(gpos, galley, text_col);
        y -= box_h + 6.0;
    }
}
