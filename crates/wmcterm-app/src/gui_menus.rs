//! Window context menus. Actions retain their original pane, workspace or notification target.
use super::*;
use crate::gui::{bounds, color};
use egui::{RichText, Ui};

#[derive(Clone, Copy)]
enum MenuAction {
    Terminal(TerminalContextAction),
    Workspace(WorkspaceContextAction),
    Tab(TabContextAction),
    Notification(NotificationContextAction),
    NewWorkspace,
    SelectTab(SurfaceId),
}

struct Row {
    caption: String,
    action: MenuAction,
    enabled: bool,
    selected: bool,
}

impl Row {
    fn new(caption: impl Into<String>, action: MenuAction, enabled: bool) -> Self {
        Self {
            caption: caption.into(),
            action,
            enabled,
            selected: false,
        }
    }
}

impl WmctermApplication {
    pub(super) fn gui_menu_visible(&self) -> bool {
        self.tab_context_menu.is_some()
            || self.workspace_context_menu.is_some()
            || self.sidebar_context_menu.is_some()
            || self.terminal_context_menu.is_some()
            || self.notification_context_menu.is_some()
            || self.tab_overflow_menu.is_some()
    }

    fn context_panel(&self, anchor: (f32, f32), labels: &[&str]) -> ui::Bounds {
        ui::popup_menu(
            anchor.0,
            anchor.1,
            self.window_size.width as f32,
            self.window_size.height as f32,
            ui::context_menu_width(labels),
            30.,
            labels.len(),
        )
    }

    pub(super) fn paint_gui_menus(&mut self, ui: &mut Ui) {
        let (panel, rows, id) = if let Some(menu) = self.tab_overflow_menu {
            let Some(pane) = self.state.panes.get(&menu.pane) else {
                self.tab_overflow_menu = None;
                return;
            };
            let lines = self.tab_overflow_lines(menu.pane);
            let layout = self.tab_overflow_layout(menu, &lines);
            let rows = (0..layout.visible.len())
                .filter_map(|row| {
                    let index = layout.surface_index(row)?;
                    Some(Row {
                        caption: layout.line(&lines, index),
                        action: MenuAction::SelectTab(*pane.surfaces.get(index)?),
                        enabled: true,
                        selected: pane.active_surface == index,
                    })
                })
                .collect::<Vec<_>>();
            (
                layout.panel,
                rows,
                ui.scope_id().with(("overflow", menu.pane)),
            )
        } else if let Some(menu) = self.notification_context_menu {
            let read = self
                .state
                .notifications
                .iter()
                .find(|i| i.id == menu.notification)
                .is_some_and(|i| i.read);
            let labels = self.language.notification_context_labels(read);
            let rows = labels
                .into_iter()
                .zip(NOTIFICATION_CONTEXT_ACTIONS)
                .map(|(l, a)| Row::new(l, MenuAction::Notification(a), true))
                .collect();
            (
                self.context_panel(
                    menu.anchor,
                    &self.language.notification_context_labels(false),
                ),
                rows,
                ui.scope_id().with(("notification", menu.notification)),
            )
        } else if let Some(menu) = self.terminal_context_menu {
            let labels = self.language.terminal_context_labels();
            let rows = labels
                .into_iter()
                .zip(TERMINAL_CONTEXT_ACTIONS)
                .map(|(l, a)| {
                    Row::new(
                        l,
                        MenuAction::Terminal(a),
                        terminal_context_action_enabled(a, self.selection, menu.pane),
                    )
                })
                .collect();
            (
                self.context_panel(menu.anchor, &labels),
                rows,
                ui.scope_id().with(("terminal", menu.terminal)),
            )
        } else if let Some(menu) = self.tab_context_menu {
            let labels = self.language.tab_context_labels();
            let count = self
                .state
                .panes
                .get(&menu.pane)
                .map_or(0, |p| p.surfaces.len());
            let rows = labels
                .into_iter()
                .zip(TAB_CONTEXT_ACTIONS)
                .map(|(l, a)| Row::new(l, MenuAction::Tab(a), tab_context_action_enabled(a, count)))
                .collect();
            (
                self.context_panel(menu.anchor, &labels),
                rows,
                ui.scope_id().with(("tab", menu.surface)),
            )
        } else if let Some(menu) = self.workspace_context_menu {
            let labels = self.language.workspace_context_labels();
            let rows = labels
                .into_iter()
                .zip(WORKSPACE_CONTEXT_ACTIONS)
                .map(|(l, a)| {
                    Row::new(
                        l,
                        MenuAction::Workspace(a),
                        workspace_context_action_enabled(a, self.state.workspaces.len()),
                    )
                })
                .collect();
            (
                self.context_panel(menu.anchor, &labels),
                rows,
                ui.scope_id().with(("workspace", menu.workspace)),
            )
        } else if let Some(menu) = self.sidebar_context_menu {
            let label = self.language.new_workspace();
            (
                self.context_panel(menu.anchor, &[label]),
                vec![Row::new(label, MenuAction::NewWorkspace, true)],
                ui.scope_id().with("sidebar"),
            )
        } else {
            return;
        };
        let h = if self.tab_overflow_menu.is_some() {
            ui::TAB_OVERFLOW_ROW_HEIGHT
        } else {
            30.
        };
        if ui.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .press_origin()
                    .is_some_and(|p| ui::menu_row_at(panel, p.x, p.y, h, rows.len()).is_none())
        }) {
            if self.notification_context_menu.take().is_some() {
                self.dismiss_notifications_outside_cursor();
            }
            self.tab_overflow_menu = None;
            self.terminal_context_menu = None;
            self.workspace_context_menu = None;
            self.tab_context_menu = None;
            self.sidebar_context_menu = None;
            self.rebuild_scene();
            return;
        }
        let panel = bounds(panel);
        let theme = &self.config.theme;
        let mut menu = ui.new_child(egui::UiBuilder::new().scope_id(id).max_rect(panel));
        menu.shrink_clip_rect(panel);
        gui::menu_style(&mut menu);
        menu.painter().rect(
            panel,
            5.,
            color(theme_rgba(theme.panel_background)),
            egui::Stroke::new(1., color(theme_rgba(theme.border))),
            egui::StrokeKind::Inside,
        );
        for (index, row) in rows.into_iter().enumerate() {
            let fg = match row.action {
                MenuAction::Notification(NotificationContextAction::Clear)
                | MenuAction::Workspace(WorkspaceContextAction::Close)
                | MenuAction::Tab(TabContextAction::Close) => theme.error,
                MenuAction::Tab(TabContextAction::CloseOthers) => theme.warning,
                _ if row.selected => theme.active_border,
                _ => theme.foreground,
            };
            let r = egui::Rect::from_min_size(
                panel.min + egui::vec2(3., index as f32 * h + 2.),
                egui::vec2((panel.width() - 6.).max(1.), h - 4.),
            );
            let key = match row.action {
                MenuAction::SelectTab(id) => menu.scope_id().with(id),
                _ => menu.scope_id().with(index),
            };
            let mut item = menu.new_child(egui::UiBuilder::new().scope_id(key).max_rect(r));
            if !row.enabled {
                item.disable();
            }
            let button = gui::menu_button(
                RichText::new(&row.caption)
                    .size(gui::BODY_SIZE)
                    .color(color(theme_rgba(fg))),
                r.size(),
            );
            let response = item
                .place(r, button)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked_by(egui::PointerButton::Primary) {
                self.activate_menu_row(row.action);
                return;
            }
        }
    }

    fn activate_menu_row(&mut self, action: MenuAction) {
        match action {
            MenuAction::Terminal(a) => self.execute_terminal_context_action(a),
            MenuAction::Workspace(a) => self.execute_workspace_context_action(a),
            MenuAction::Tab(a) => self.execute_tab_context_action(a),
            MenuAction::Notification(a) => self.execute_notification_context_action(a),
            MenuAction::NewWorkspace => {
                self.sidebar_context_menu = None;
                self.new_workspace();
            }
            MenuAction::SelectTab(surface) => {
                if let Some(menu) = self.tab_overflow_menu.take()
                    && let Some(pane) = self.state.panes.get_mut(&menu.pane)
                    && let Some(index) = pane.surfaces.iter().position(|s| *s == surface)
                {
                    pane.active_surface = index;
                    self.resize_terminals();
                }
                self.rebuild_scene();
            }
        }
    }
}
