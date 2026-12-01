use crate::i18n::tr;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, Ui, vec2};
use std::collections::HashSet;

use super::{Action, menu, theme};
use crate::engine::arena::{Arena, NONE};

const ROW: f32 = 28.0;

#[derive(Default)]
pub struct Tree {
    rows: Vec<(u32, u16)>,
    expanded: HashSet<u32>,
    reveal: Option<u32>,
    filter: Option<Vec<bool>>,
}

impl Tree {
    pub fn reset(&mut self, arena: &Arena) {
        self.expanded.clear();
        self.expanded.insert(0);
        self.reveal = Some(0);
        self.rebuild(arena);
    }

    pub fn set_filter(&mut self, arena: &Arena, filter: Option<&[bool]>) {
        self.filter = filter.map(ToOwned::to_owned);
        self.rebuild(arena);
        self.reveal = Some(0);
    }

    pub fn rebuild(&mut self, arena: &Arena) {
        self.rows.clear();
        let mut stack = Vec::new();
        let (mut id, mut depth) = (0, 0u16);
        loop {
            let visible = id == 0
                || self
                    .filter
                    .as_ref()
                    .is_none_or(|mask| mask.get(id as usize).copied().unwrap_or(false));
            if visible {
                self.rows.push((id, depth));
            }
            let node = arena.node(id);
            if visible
                && node.first_child != NONE
                && (self.filter.is_some() || self.expanded.contains(&id))
            {
                if node.next_sibling != NONE {
                    stack.push((node.next_sibling, depth));
                }
                id = node.first_child;
                depth = depth.saturating_add(1);
            } else if node.next_sibling != NONE {
                id = node.next_sibling;
            } else if let Some(next) = stack.pop() {
                (id, depth) = next;
            } else {
                break;
            }
        }
    }

    pub fn reveal(&mut self, arena: &Arena, id: u32, expand: bool) {
        let mut changed = expand && self.expanded.insert(id);
        let mut parent = arena.node(id).parent;
        while parent != NONE {
            changed |= self.expanded.insert(parent);
            parent = arena.node(parent).parent;
        }
        if changed {
            self.rebuild(arena);
        }
        self.reveal = Some(id);
    }

    pub fn has_expanded_folders(&self) -> bool {
        self.expanded.iter().any(|&id| id != 0)
    }

    pub fn navigate(&mut self, arena: &Arena, id: u32, key: egui::Key) -> u32 {
        let node = arena.node(id);
        let target = match key {
            egui::Key::ArrowRight if node.first_child != NONE => {
                if self.expanded.contains(&id) {
                    node.first_child
                } else {
                    self.reveal(arena, id, true);
                    id
                }
            }
            egui::Key::ArrowLeft if self.expanded.remove(&id) => {
                self.rebuild(arena);
                id
            }
            egui::Key::ArrowLeft if node.parent != NONE => node.parent,
            egui::Key::ArrowUp | egui::Key::ArrowDown => {
                if let Some(position) = self.rows.iter().position(|row| row.0 == id) {
                    let next = if key == egui::Key::ArrowUp {
                        position.saturating_sub(1)
                    } else {
                        position + 1
                    };
                    self.rows.get(next).map_or(id, |row| row.0)
                } else {
                    id
                }
            }
            _ => id,
        };
        self.reveal = Some(target);
        target
    }

    fn columns(width: f32) -> [f32; 5] {
        [
            10.0,
            width - 352.0,
            width - 170.0,
            width - 91.0,
            width - 14.0,
        ]
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        arena: &Arena,
        selected: u32,
        hover: Option<u32>,
        height: f32,
    ) -> Option<Action> {
        let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let show_bar = header.width() >= 720.0;
        let mut columns = Self::columns(header.width());
        if !show_bar {
            columns[1] = columns[2] - 92.0;
        }
        let labels = [
            tr("Name"),
            tr("Parent usage"),
            tr("Allocated"),
            tr("% of parent"),
            tr("Files"),
        ];
        ui.painter().rect_filled(header, 4, theme::SURFACE);
        for (index, (column, label)) in columns.into_iter().zip(labels).enumerate() {
            if index == 1 && !show_bar {
                continue;
            }
            ui.painter().text(
                Pos2::new(header.left() + column, header.center().y),
                if index < 2 {
                    Align2::LEFT_CENTER
                } else {
                    Align2::RIGHT_CENTER
                },
                label,
                FontId::proportional(13.0),
                theme::MUTED,
            );
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("file-tree")
            .max_height(height.max(1.0))
            .auto_shrink([false, false]);
        if let Some(id) = self.reveal.take() {
            if let Some(index) = self.rows.iter().position(|&(row, _)| row == id) {
                scroll =
                    scroll.vertical_scroll_offset((index as f32 * ROW - height * 0.35).max(0.0));
            }
        }
        let mut action = None;
        let mut toggle = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        scroll.show_rows(ui, ROW, self.rows.len(), |ui, range| {
            for index in range {
                let (id, depth) = self.rows[index];
                let node = arena.node(id);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                let response = ui.interact(rect, ui.id().with(("file", id)), Sense::click());
                let bg = if selected == id {
                    theme::SELECTED
                } else if hover == Some(id) || response.hovered() {
                    theme::HOVER
                } else if index % 2 != 0 {
                    theme::SURFACE
                } else {
                    theme::BACKGROUND
                };
                let painter = ui.painter();
                painter.rect_filled(rect, 4, bg);
                let origin = rect.left();
                let y = rect.center().y;
                let x = origin + 10.0 + (depth as f32 * 14.0).min((columns[1] - 90.0).max(0.0));
                let can_expand = node.first_child != NONE;
                let caret = Rect::from_center_size(Pos2::new(x + 5.0, y), vec2(14.0, ROW));
                if can_expand {
                    let c = caret.center();
                    let points = if self.expanded.contains(&id) {
                        [
                            c + vec2(-3.0, -2.0),
                            c + vec2(0.0, 2.0),
                            c + vec2(3.0, -2.0),
                        ]
                    } else {
                        [
                            c + vec2(-2.0, -3.0),
                            c + vec2(2.0, 0.0),
                            c + vec2(-2.0, 3.0),
                        ]
                    };
                    painter.add(egui::Shape::line(
                        points.to_vec(),
                        Stroke::new(1.2, theme::MUTED),
                    ));
                }
                let icon = Pos2::new(x + 16.0, y - 6.0);
                let outline = if node.directory {
                    [
                        (0., 12.),
                        (0., 1.),
                        (6., 1.),
                        (8., 4.),
                        (14., 4.),
                        (14., 12.),
                        (0., 12.),
                    ]
                } else {
                    [
                        (2., 12.),
                        (2., 0.),
                        (8., 0.),
                        (12., 4.),
                        (12., 12.),
                        (2., 12.),
                        (2., 12.),
                    ]
                };
                painter.add(egui::Shape::line(
                    outline
                        .into_iter()
                        .map(|(x, y)| icon + vec2(x, y))
                        .collect(),
                    Stroke::new(1.2, theme::SECONDARY),
                ));
                if selected == id {
                    painter.rect_filled(
                        Rect::from_min_size(rect.min + vec2(0.0, 4.0), vec2(2.0, ROW - 8.0)),
                        1,
                        theme::ACCENT,
                    );
                }
                let name_painter = painter.with_clip_rect(Rect::from_min_max(
                    rect.min,
                    Pos2::new(origin + columns[1] - 8.0, rect.bottom()),
                ));
                let linked = node.hardlinked || node.reparse;
                if linked {
                    let center = Pos2::new(x + 40.0, y);
                    let color = theme::SECONDARY;
                    for offset in [-3.0, 3.0] {
                        name_painter.circle_stroke(
                            center + vec2(offset, -offset * 0.6),
                            3.0,
                            Stroke::new(1.0, color),
                        );
                    }
                }
                name_painter.text(
                    Pos2::new(x + if linked { 52.0 } else { 35.0 }, y),
                    Align2::LEFT_CENTER,
                    arena.name(id),
                    FontId::proportional(15.0),
                    if node.reparse {
                        theme::MUTED
                    } else {
                        theme::TEXT
                    },
                );
                let parent = if node.parent == NONE {
                    node.size
                } else {
                    arena.node(node.parent).size
                };
                let share = if parent == 0 {
                    0.0
                } else {
                    (node.size as f64 / parent as f64).clamp(0.0, 1.0)
                };
                if show_bar {
                    let track = Rect::from_min_size(
                        Pos2::new(origin + columns[1], y - 3.0),
                        vec2(106.0, 6.0),
                    );
                    painter.rect_filled(track, 3, theme::BORDER);
                    if share > 0.0 {
                        painter.rect_filled(
                            Rect::from_min_size(track.min, vec2(track.width() * share as f32, 6.0)),
                            3,
                            if selected == id {
                                theme::ACCENT
                            } else {
                                theme::MUTED
                            },
                        );
                    }
                }
                for (column, label) in columns[2..].iter().zip([
                    if node.unaccounted > 0 {
                        format!("{} *", theme::size(node.unaccounted))
                    } else {
                        theme::size(node.size)
                    },
                    format!("{:.1}%", share * 100.0),
                    theme::count(node.file_count.into()),
                ]) {
                    painter.text(
                        Pos2::new(origin + column, y),
                        Align2::RIGHT_CENTER,
                        label,
                        FontId::monospace(13.0),
                        theme::SECONDARY,
                    );
                }
                if response.clicked() {
                    if can_expand
                        && ui
                            .input(|input| input.pointer.interact_pos())
                            .is_some_and(|p| caret.contains(p))
                    {
                        toggle = Some(id);
                    } else {
                        action = Some(Action::Select(id));
                    }
                }
                response.context_menu(|ui| menu(ui, id, node.directory, &mut action));
            }
        });
        ui.spacing_mut().item_spacing.y = 4.0;
        if let Some(id) = toggle {
            if !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            self.rebuild(arena);
        }
        action
    }
}
