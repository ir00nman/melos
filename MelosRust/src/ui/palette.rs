use crate::audio::player::PLAYER;
use crate::core::model::{NodeItem, NodeKind};
use crate::core::{toast_error, RUNTIME};
use crate::library::{Library, LIBRARY};
use crate::services::SERVICES;
use crate::ui::icons::{Ic, IconAtlas};
use crate::ui::kit::{search_input, text_trunc};
use crate::ui::state::{open_node, post_ui, NavState, Screen, Sheet, SideTab, UiCmd, PINS};
use crate::ui::theme::{font_medium, with_alpha, Palette, FS_BODY, FS_SM, R_LG, R_SM};
use egui::{
    Align2, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Pos2, Rect, ScrollArea, Sense,
    Vec2,
};

#[derive(Clone)]
enum PaletteAction {
    OpenSheet(Sheet),
    ShowSide(SideTab),
    ContinueHistory,
    Go(Screen),
    OpenNode(NodeItem),
    LoginService(String),
}

#[derive(Clone)]
struct PaletteCmd {
    label: String,
    icon: Option<Ic>,
    kind: String,
    action: PaletteAction,
}

pub struct PaletteState {
    pub query: String,
    pub focus_next: bool,
    selected: usize,
    cached_cmds: Vec<PaletteCmd>,
}

impl PaletteState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            focus_next: true,
            selected: 0,
            cached_cmds: Vec::new(),
        }
    }

    /// Открывает палитру и однократно перестраивает список команд (без пересборки каждый кадр).
    pub fn open(&mut self) {
        self.query.clear();
        self.focus_next = true;
        self.selected = 0;
        self.cached_cmds = build_palette_cmds();
    }

    /// Быстрая палитра команд (⌘K / Ctrl+K): действия, сервисы, разделы и закреплённое.
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        win_rect: Rect,
        p: &Palette,
        nav: &mut NavState,
        atlas: &mut IconAtlas,
    ) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            nav.palette_open = false;
            return;
        }
        if self.cached_cmds.is_empty() {
            self.cached_cmds = build_palette_cmds();
        }

        let fold = |s: &str| s.to_lowercase().replace('ё', "е");
        let words: Vec<String> = fold(self.query.trim())
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let shown: Vec<&PaletteCmd> = if words.is_empty() {
            self.cached_cmds.iter().take(9).collect()
        } else {
            self.cached_cmds
                .iter()
                .filter(|c| {
                    let hay = fold(&format!("{} {}", c.label, c.kind));
                    words.iter().all(|w| hay.contains(w))
                })
                .take(12)
                .collect()
        };

        let mut kb_moved = false;
        if shown.is_empty() {
            self.selected = 0;
        } else {
            if self.selected >= shown.len() {
                self.selected = shown.len() - 1;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                self.selected = (self.selected + 1) % shown.len();
                kb_moved = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                self.selected = if self.selected == 0 {
                    shown.len() - 1
                } else {
                    self.selected - 1
                };
                kb_moved = true;
            }
        }

        let box_w = (win_rect.width() - 32.0).clamp(280.0, 560.0);
        let list_h = if shown.is_empty() {
            42.0
        } else {
            (shown.len() as f32 * 38.0).min(420.0)
        };
        let top_y = win_rect.top() + 72.0;
        let max_box_h = (win_rect.bottom() - top_y - 24.0).max(160.0);
        let box_h = (76.0 + list_h).min(max_box_h);
        let scroll_max_h = (box_h - 76.0).max(60.0);
        let box_rect = Rect::from_min_size(
            Pos2::new(win_rect.center().x - box_w * 0.5, top_y),
            Vec2::new(box_w, box_h),
        );

        let mut close = false;
        let mut run_idx: Option<usize> = None;

        egui::Area::new(Id::new("cmd_palette_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(win_rect.min)
            .show(ctx, |ui| {
                let (_, scrim_resp) = ui.allocate_exact_size(win_rect.size(), Sense::click());
                ui.painter().rect_filled(win_rect, CornerRadius::ZERO, p.scrim);
                if scrim_resp.clicked() {
                    if let Some(pos) = ctx.pointer_interact_pos() {
                        if !box_rect.contains(pos) {
                            close = true;
                        }
                    }
                }

                let box_cr = CornerRadius::same(R_LG as u8);
                ui.painter()
                    .add(egui::Shape::from(p.popup_shadow().as_shape(box_rect, box_cr)));
                ui.painter().rect(
                    box_rect,
                    box_cr,
                    with_alpha(p.card2, 1.0),
                    p.popup_stroke(),
                    egui::StrokeKind::Inside,
                );
                let _ = ui.interact(box_rect, Id::new("cmd_palette_block"), Sense::click());

                let inner = box_rect.shrink(10.0);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));

                let input_id = Id::new("cmd_palette_input");
                let prev_q = self.query.clone();
                let (resp, enter) = search_input(
                    &mut child,
                    p,
                    atlas,
                    input_id,
                    &mut self.query,
                    "Команда, раздел или сервис",
                    38.0,
                );
                if self.query != prev_q {
                    self.selected = 0;
                }
                if self.focus_next {
                    resp.request_focus();
                    self.focus_next = false;
                }
                if enter && !shown.is_empty() {
                    run_idx = Some(self.selected.min(shown.len() - 1));
                }

                child.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("cmd_palette_scroll")
                    .max_height(scroll_max_h)
                    .show(&mut child, |ui| {
                        if shown.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("Ничего не нашлось")
                                    .font(FontId::new(FS_BODY, FontFamily::Proportional))
                                    .color(p.muted),
                            );
                        }
                        for (idx, cmd) in shown.iter().enumerate() {
                            let (r, r_resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 34.0),
                                Sense::click(),
                            );
                            let r_resp = r_resp.on_hover_cursor(CursorIcon::PointingHand);
                            let hi = r_resp.hovered() || idx == self.selected;
                            if hi {
                                ui.painter().rect_filled(
                                    r,
                                    CornerRadius::same(R_SM as u8),
                                    with_alpha(p.txt, 0.065),
                                );
                            }
                            if let Some(ic) = cmd.icon {
                                atlas.paint_icon(
                                    ctx,
                                    ui.painter(),
                                    Pos2::new(r.left() + 18.0, r.center().y),
                                    16.0,
                                    ic,
                                    with_alpha(p.txt, 0.80),
                                );
                            }
                            let kind_w = if cmd.kind.is_empty() {
                                0.0
                            } else {
                                ui.painter()
                                    .layout_no_wrap(
                                        cmd.kind.clone(),
                                        FontId::new(FS_SM, FontFamily::Proportional),
                                        p.muted,
                                    )
                                    .size()
                                    .x
                                    + 18.0
                            };
                            text_trunc(
                                ui.painter(),
                                Pos2::new(r.left() + 38.0, r.center().y),
                                Align2::LEFT_CENTER,
                                &cmd.label,
                                FontId::new(FS_BODY, font_medium()),
                                p.txt,
                                (r.width() - 48.0 - kind_w).max(40.0),
                            );
                            if !cmd.kind.is_empty() {
                                ui.painter().text(
                                    Pos2::new(r.right() - 10.0, r.center().y),
                                    Align2::RIGHT_CENTER,
                                    &cmd.kind,
                                    FontId::new(FS_SM, FontFamily::Proportional),
                                    p.muted,
                                );
                            }
                            if kb_moved && idx == self.selected {
                                r_resp.scroll_to_me(Some(egui::Align::Center));
                            }
                            if r_resp.clicked() {
                                run_idx = Some(idx);
                            }
                        }
                    });
            });

        if let Some(idx) = run_idx {
            if let Some(cmd) = shown.get(idx).cloned() {
                match cmd.action.clone() {
                    PaletteAction::OpenSheet(s) => {
                        nav.login_for = None;
                        nav.sheet = Some(s);
                    }
                    PaletteAction::ShowSide(t) => {
                        nav.set_side_tab(t);
                        nav.side_drawer = true;
                    }
                    PaletteAction::ContinueHistory => continue_history(),
                    PaletteAction::Go(sc) => {
                        if matches!(sc, Screen::Settings) {
                            nav.login_for = None;
                        }
                        nav.go(sc);
                    }
                    PaletteAction::OpenNode(node) => open_node(node),
                    PaletteAction::LoginService(sid) => {
                        nav.login_for = Some(sid);
                        nav.go(Screen::Settings);
                    }
                }
            }
            nav.palette_open = false;
        } else if close {
            nav.palette_open = false;
        }
    }
}

fn build_palette_cmds() -> Vec<PaletteCmd> {
    let mut all = vec![
        PaletteCmd {
            label: "Настройки".into(),
            icon: Some(Ic::Gear),
            kind: String::new(),
            action: PaletteAction::Go(Screen::Settings),
        },
        PaletteCmd {
            label: "Эквалайзер".into(),
            icon: Some(Ic::Eq),
            kind: String::new(),
            action: PaletteAction::OpenSheet(Sheet::Eq),
        },
        PaletteCmd {
            label: "Очередь".into(),
            icon: Some(Ic::Queue),
            kind: String::new(),
            action: PaletteAction::ShowSide(SideTab::Queue),
        },
        PaletteCmd {
            label: "Текст песни".into(),
            icon: Some(Ic::Lyrics),
            kind: String::new(),
            action: PaletteAction::ShowSide(SideTab::Lyrics),
        },
        PaletteCmd {
            label: "Продолжить".into(),
            icon: Some(Ic::Play),
            kind: String::new(),
            action: PaletteAction::ContinueHistory,
        },
        PaletteCmd {
            label: "Медиатека".into(),
            icon: Some(Ic::Heart),
            kind: String::new(),
            action: PaletteAction::Go(Screen::Favorites),
        },
        PaletteCmd {
            label: "История".into(),
            icon: Some(Ic::Clock),
            kind: String::new(),
            action: PaletteAction::Go(Screen::History),
        },
        PaletteCmd {
            label: "Загрузки".into(),
            icon: Some(Ic::Download),
            kind: String::new(),
            action: PaletteAction::Go(Screen::Downloads),
        },
        PaletteCmd {
            label: "Поиск".into(),
            icon: Some(Ic::Search),
            kind: String::new(),
            action: PaletteAction::Go(Screen::Search {
                query: String::new(),
                service: None,
            }),
        },
    ];

    for svc in SERVICES.all() {
        if svc.login_descriptor().is_some() {
            all.push(PaletteCmd {
                label: svc.name().to_string(),
                icon: None,
                kind: "аккаунт".into(),
                action: PaletteAction::LoginService(svc.id().to_string()),
            });
        }
        for node in svc.root_nodes() {
            if node.searchable {
                continue;
            }
            let kind_lbl = match node.content_kind {
                NodeKind::Track => "Треки",
                NodeKind::Album => "Альбомы",
                NodeKind::Artist => "Исполнители",
                NodeKind::Playlist => "Плейлисты",
                NodeKind::Radio => "Радио",
                _ => node.name.split(':').next().unwrap_or("Раздел"),
            };
            all.push(PaletteCmd {
                label: node.name.clone(),
                icon: if node.kind == NodeKind::Radio {
                    Some(Ic::Wave)
                } else {
                    None
                },
                kind: format!("{} · {}", svc.name(), kind_lbl),
                action: PaletteAction::OpenNode(node),
            });
        }
    }
    for node in PINS.list() {
        all.push(PaletteCmd {
            label: node.name.clone(),
            icon: Some(Ic::Pin),
            kind: "закреплённое".into(),
            action: PaletteAction::OpenNode(node),
        });
    }
    all
}

pub fn continue_history() {
    let snaps = LIBRARY.history.snapshot();
    if snaps.is_empty() {
        toast_error("Слушанных треков ещё нет");
        return;
    }
    RUNTIME.spawn(async move {
        let tracks = Library::resolve_snaps(&snaps[..snaps.len().min(50)]).await;
        if tracks.is_empty() {
            toast_error("Сервисы этих треков сейчас недоступны");
            return;
        }
        PLAYER.play_list(tracks, 0, Some("История".into()));
        post_ui(UiCmd::BrainWave(1.0));
    });
}
