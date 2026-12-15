//! Single-line editors shared by the workspace shell and its transient panels.
use super::*;
use crate::gui::{EditCommand, bounds, button, color};
use egui::{
    Color32, Id, PointerButton, Rect as ERect, TextBuffer, TextEdit, Ui, text::CCursorRange,
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Editor {
    Workspace,
    Search,
    Palette,
    Prompt,
}

impl Editor {
    fn id(self) -> Id {
        Id::unique(("shell-editor", self))
    }

    // An editor's undo history and IME candidate belong to one dialog session.
    fn reset(self, ctx: &egui::Context) {
        let id = self.id();
        ctx.memory_mut(|m| m.surrender_focus(id));
        ctx.data_mut(|data| {
            data.remove::<egui::text_edit::TextEditState>(id);
            data.remove::<String>(id.with("composition"));
            data.remove::<Option<CCursorRange>>(id.with("selection"));
        });
    }
}

impl WmctermApplication {
    fn active_gui_editor(&self) -> Option<Editor> {
        if self.prompt.is_some() {
            Some(Editor::Prompt)
        } else if self.palette_visible {
            Some(Editor::Palette)
        } else if self.search_visible && self.search_focused {
            Some(Editor::Search)
        } else if self.workspace_search_focused && self.sidebar_visible {
            Some(Editor::Workspace)
        } else {
            None
        }
    }

    pub(super) fn gui_editor_ime(&mut self, event: egui::ImeEvent) -> bool {
        if self.active_gui_editor().is_none() {
            return false;
        }
        self.gui_event(egui::Event::Ime(event));
        true
    }

    pub(super) fn gui_editor_key(&mut self, event: &KeyEvent) -> bool {
        let Some(editor) = self.active_gui_editor() else {
            return false;
        };
        if editor == Editor::Palette
            && let Some(shortcut) = shortcut_for_event(event, self.modifiers)
        {
            let action = self.keybindings.action_for(&shortcut);
            if action == Some("command.palette")
                || (action.is_none()
                    && self.config.ui.legacy_shortcuts
                    && self.modifiers.control_key()
                    && self.modifiers.shift_key()
                    && physical_ascii_character(event.physical_key) == Some('p'))
            {
                self.set_command_palette_visible(false);
                return true;
            }
        }
        let Key::Named(
            key @ (NamedKey::Escape | NamedKey::Enter | NamedKey::ArrowDown | NamedKey::ArrowUp),
        ) = event.logical_key
        else {
            self.gui_key(event);
            return true;
        };
        self.flush_gui_text();
        if let Some(ctx) = self.gui_context() {
            if egui::Popup::is_any_open(&ctx) {
                self.gui_key(event);
                return true;
            }
            if ctx.data(|data| {
                data.get_temp::<String>(editor.id().with("composition"))
                    .is_some()
            }) {
                return true;
            }
        }
        match (editor, key) {
            (Editor::Workspace, NamedKey::Enter | NamedKey::Escape) => {
                if key == NamedKey::Enter
                    && let Some(index) = self.filtered_workspace_indices().first().copied()
                {
                    self.state.active_workspace = index;
                    self.resize_terminals();
                }
                self.workspace_search_focused = false;
            }
            (Editor::Search, NamedKey::Enter) => {
                self.search_active(if self.modifiers.shift_key() { -1 } else { 1 })
            }
            (Editor::Search, NamedKey::Escape) => self.close_search_box(),
            (Editor::Prompt, NamedKey::Enter) => self.submit_gui_prompt(),
            (Editor::Prompt, NamedKey::Escape) => self.cancel_gui_prompt(),
            (Editor::Prompt, NamedKey::ArrowUp | NamedKey::ArrowDown)
                if !self.agent_input_options().is_empty() =>
            {
                let options = self.agent_input_options();
                let selected = self.prompt.as_ref().and_then(|prompt| {
                    options
                        .iter()
                        .position(|value| value == prompt.editor.text())
                });
                let index = if key == NamedKey::ArrowDown {
                    selected.map_or(0, |index| (index + 1).min(options.len() - 1))
                } else {
                    selected.map_or(options.len() - 1, |index| index.saturating_sub(1))
                };
                self.choose_prompt_option(index);
            }
            (Editor::Palette, NamedKey::Enter) => self.execute_palette_action(),
            (Editor::Palette, NamedKey::Escape) => self.set_command_palette_visible(false),
            (Editor::Palette, NamedKey::ArrowUp | NamedKey::ArrowDown) => {
                self.palette_hover = None;
                let count = self.palette_actions(&ActionRegistry::default()).len();
                self.palette_index = if key == NamedKey::ArrowDown {
                    (self.palette_index + 1).min(count.saturating_sub(1))
                } else {
                    self.palette_index.saturating_sub(1)
                };
                self.ensure_palette_selection_visible(count);
            }
            _ => self.gui_key(event),
        }
        self.rebuild_scene();
        true
    }

    fn choose_prompt_option(&mut self, index: usize) {
        let value = self.agent_input_options()[index].clone();
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.editor = TextEditor::new(value);
            prompt.error = None;
        }
        if let Some(ctx) = self.gui_context() {
            Editor::Prompt.reset(&ctx);
        }
        self.rebuild_scene();
    }

    fn submit_gui_prompt(&mut self) {
        self.submit_prompt();
        // A successful response may immediately open the next Agent field.
        if self
            .prompt
            .as_ref()
            .is_none_or(|prompt| prompt.error.is_none())
            && let Some(ctx) = self.gui_context()
        {
            Editor::Prompt.reset(&ctx);
        }
    }

    fn cancel_gui_prompt(&mut self) {
        self.prompt = None;
        self.agent_input_edit = None;
        self.rebuild_scene();
    }

    fn close_search_box(&mut self) {
        self.search_visible = false;
        self.search_focused = false;
        self.rebuild_scene();
    }

    fn search_box_bounds(&self) -> ui::Bounds {
        let width = 430.0_f32
            .min(self.window_size.width as f32 - 32.0)
            .max(220.0);
        ui::Bounds {
            x: (self.window_size.width as f32 - width - 16.0).max(16.0),
            y: 8.0,
            width,
            height: 30.0,
        }
    }

    pub(super) fn gui_editor_click(&mut self, button: PointerButton) -> bool {
        let (x, y) = self.cursor_position;
        if self.prompt.is_some()
            || (self.active_gui_editor().is_some()
                && self
                    .gui_context()
                    .is_some_and(|ctx| egui::Popup::is_any_open(&ctx)))
        {
            self.gui_press(button);
            return true;
        }
        if self.palette_visible {
            if button == PointerButton::Primary {
                if let Some(action) = self
                    .titlebar_buttons()
                    .iter()
                    .find(|b| b.bounds.contains(x, y))
                    .map(|b| b.action)
                {
                    self.set_command_palette_visible(false);
                    self.execute_titlebar_action(action);
                    return true;
                }
                if self.titlebar_layout().draggable(x, y) {
                    self.set_command_palette_visible(false);
                    return false;
                }
            }
            let count = self.palette_actions(&ActionRegistry::default()).len();
            if self.titlebar_command_bounds().contains(x, y)
                || self.command_palette_panel(count).contains(x, y)
            {
                self.gui_press(button);
            } else {
                self.set_command_palette_visible(false);
            }
            return true;
        }
        let search = self.search_visible && self.search_box_bounds().contains(x, y);
        let workspace = self.sidebar_visible && self.workspace_search_bounds().contains(x, y);
        if search || workspace {
            self.flush_gui_text();
            self.search_focused = search;
            self.workspace_search_focused = !search;
            self.rebuild_scene();
            self.gui_press(button);
            return true;
        }
        if button == PointerButton::Primary && self.active_gui_editor().is_some() {
            self.flush_gui_text();
            self.workspace_search_focused = false;
            self.search_focused = false;
            self.rebuild_scene();
        }
        if self.titlebar_command_bounds().contains(x, y) && button == PointerButton::Primary {
            if self.config_error.is_some() {
                self.open_settings();
            } else {
                self.set_command_palette_visible(true);
            }
            return true;
        }
        false
    }

    fn gui_editor_value(&self, editor: Editor) -> &str {
        match editor {
            Editor::Workspace => self.workspace_search.text(),
            Editor::Search => self.search_editor.text(),
            Editor::Palette => self.palette_query.text(),
            Editor::Prompt => self.prompt.as_ref().map_or("", |p| p.editor.text()),
        }
    }

    fn apply_editor_value(&mut self, editor: Editor, text: String) {
        let value = TextEditor::new(text);
        match editor {
            Editor::Workspace => {
                self.workspace_search = value;
                self.sidebar_scroll = 0.;
                self.sidebar_motion = None;
            }
            Editor::Search => {
                self.search_editor = value;
                self.search_active(1);
            }
            Editor::Palette => {
                self.palette_query = value;
                self.palette_index = 0;
                self.palette_scroll = 0;
                self.palette_hover = None;
            }
            Editor::Prompt => {
                if let Some(prompt) = &mut self.prompt {
                    prompt.editor = value;
                    prompt.error = None;
                }
            }
        }
        self.rebuild_scene();
    }

    fn shell_input(&mut self, ui: &mut Ui, editor: Editor, area: ERect, hint: &str) {
        if !area.is_positive() {
            return;
        }
        let id = editor.id();
        let active = ui.is_enabled() && self.active_gui_editor() == Some(editor);
        if active {
            ui.memory_mut(|m| m.request_focus(id));
        } else if ui.memory(|m| m.has_focus(id)) {
            ui.memory_mut(|m| m.surrender_focus(id));
        }
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(area));
        child.shrink_clip_rect(area);
        if !active && (self.palette_visible || self.prompt.is_some()) {
            child.disable();
        }
        let selection =
            if active && ui.input(|i| i.pointer.button_pressed(PointerButton::Secondary)) {
                TextEdit::load_state(ui.ctx(), id)
                    .and_then(|s| s.cursor.char_range())
                    .filter(|r| !r.is_empty())
            } else {
                None
            };
        let composition = id.with("composition");
        let pending = ui.data_mut(|d| d.remove_temp::<String>(composition));
        let was_composing = pending.is_some();
        if was_composing && !active {
            editor.reset(ui.ctx());
        }
        let mut text = pending
            .filter(|_| active)
            .unwrap_or_else(|| self.gui_editor_value(editor).to_owned());
        let font = egui::FontId::proportional(gui::BODY_SIZE);
        let mut out = gui::single_line(&mut text)
            .id(id)
            .frame(egui::Frame::NONE)
            .margin(0)
            .hint_text(egui::RichText::new(hint).font(font.clone()))
            .font(font)
            .text_color(color(theme_rgba(self.config.theme.foreground)))
            .desired_width(area.width())
            .min_size(area.size())
            .show(&mut child);
        if !active {
            return;
        }
        let composing = ui.input(|i| {
            i.events
                .iter()
                .rev()
                .find_map(|event| match event {
                    egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                        Some(!text.is_empty())
                    }
                    egui::Event::Ime(egui::ImeEvent::Commit(_)) => Some(false),
                    _ => None,
                })
                .unwrap_or(was_composing)
        });
        if composing {
            ui.data_mut(|d| d.insert_temp(composition, text));
            return;
        }
        if let Some(range) = selection {
            out.state.cursor.set_char_range(Some(range));
            out.state.clone().store(ui.ctx(), id);
        }
        let saved = id.with("selection");
        if out.response.secondary_clicked() || selection.is_some() {
            ui.data_mut(|d| d.insert_temp(saved, out.state.cursor.char_range()));
        }
        let range = ui
            .data(|d| d.get_temp::<Option<CCursorRange>>(saved))
            .flatten()
            .unwrap_or_else(|| CCursorRange::one(egui::text::CCursor::end_of_str(&text)));
        out.response.context_menu(|ui| {
            let Some(command) =
                gui::edit_menu(ui, self.language, !range.is_empty(), !text.is_empty())
            else {
                return;
            };
            let next = match command {
                EditCommand::Cut | EditCommand::Copy => {
                    if self
                        .set_clipboard_text(
                            range.slice_str(&text).to_owned(),
                            ClipboardTarget::Clipboard,
                        )
                        .is_err()
                    {
                        return;
                    }
                    if matches!(command, EditCommand::Cut) {
                        CCursorRange::one(text.delete_selected(&range))
                    } else {
                        range
                    }
                }
                EditCommand::Paste => {
                    let Some(content) = self.gui_clipboard().filter(|s| !s.is_empty()) else {
                        return;
                    };
                    let mut cursor = text.delete_selected(&range);
                    let value = content
                        .replace("\r\n", "\n")
                        .replace(['\n', '\r', '\t'], " ");
                    text.insert_text_at(&mut cursor, &value, usize::MAX);
                    CCursorRange::one(cursor)
                }
                EditCommand::SelectAll => CCursorRange::select_all_str(&text),
            };
            out.state.cursor.set_char_range(Some(next));
            out.state.clone().store(ui.ctx(), id);
            ui.close();
            self.rebuild_scene();
        });
        if text != self.gui_editor_value(editor) {
            self.apply_editor_value(editor, text);
        }
    }

    pub(super) fn paint_gui_editors(&mut self, ui: &mut Ui) {
        if self.prompt.is_some() {
            let mut background = ui.new_child(egui::UiBuilder::new().id_salt("prompt-background"));
            background.disable();
            self.draw_editor_bars(&mut background);
            self.draw_gui_prompt(ui);
        } else {
            Editor::Prompt.reset(ui.ctx());
            self.draw_editor_bars(ui);
        }
    }

    fn draw_editor_bars(&mut self, ui: &mut Ui) {
        if self.sidebar_visible {
            let field = bounds(self.workspace_search_bounds());
            let theme = &self.config.theme;
            frame(
                ui,
                field,
                theme.panel_background,
                if self.workspace_search_focused {
                    theme.active_border
                } else {
                    theme.border
                },
            );
            self.shell_input(
                ui,
                Editor::Workspace,
                field.shrink2(egui::vec2(9., 2.)),
                self.language.search_workspaces(),
            );
        } else {
            Editor::Workspace.reset(ui.ctx());
        }
        let command = bounds(self.titlebar_command_bounds());
        let theme = &self.config.theme;
        if self.palette_visible {
            Editor::Search.reset(ui.ctx());
            frame(ui, command, theme.panel_background, theme.active_border);
            let mut inner = command.shrink2(egui::vec2(10., 2.));
            let prefix = label(
                ui,
                inner,
                &self.palette_prefix(),
                theme.active_border,
                gui::BODY_SIZE,
            );
            inner.min.x = prefix.right();
            self.shell_input(ui, Editor::Palette, inner, "");
            self.draw_palette_rows(ui);
        } else {
            Editor::Palette.reset(ui.ctx());
            let warning = self.config_error.is_some();
            let caption = if warning {
                super::label(
                    self.language,
                    "Config error · Settings",
                    "配置错误 · 打开设置",
                )
                .to_owned()
            } else {
                self.palette_prefix()
            };
            let ink = if warning {
                theme.error
            } else {
                theme.muted_foreground
            };
            frame(ui, command, theme.panel_background, theme.border);
            label(
                ui,
                command.shrink2(egui::vec2(10., 2.)),
                &caption,
                ink,
                gui::BODY_SIZE,
            );
            ui.interact(command, Id::unique("open-palette"), egui::Sense::hover())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if self.search_visible {
                self.draw_search_box(ui);
            } else {
                Editor::Search.reset(ui.ctx());
            }
        }
    }

    fn draw_search_box(&mut self, ui: &mut Ui) {
        let area = bounds(self.search_box_bounds());
        let theme = &self.config.theme;
        let fg = theme.foreground;
        let bg = theme.panel_background;
        frame(ui, area, bg, theme.active_border);
        let status = self
            .search_result
            .as_ref()
            .map(|result| format!("{}/{}", result.current, result.total))
            .unwrap_or_else(|| "0/0".into());
        let mut input = area.shrink2(egui::vec2(8., 2.));
        let controls = input.right() - 78.;
        let mut count = input;
        count.min.x = (controls - 9. * status.len() as f32).max(input.left() + 44.);
        count.max.x = controls;
        label(ui, count, &status, theme.muted_foreground, gui::DETAIL_SIZE);
        input.max.x = count.min.x - 4.;
        self.shell_input(ui, Editor::Search, input, self.language.find());
        for (i, caption) in ["↑", "↓", "×"].into_iter().enumerate() {
            let rect = ERect::from_min_size(
                egui::pos2(controls + i as f32 * 26., input.top()),
                egui::vec2(26., input.height()),
            );
            let mut response = button(
                ui,
                rect,
                caption,
                color(theme_rgba(fg)),
                color(theme_rgba(bg)),
                None,
            );
            if i < 2 {
                response = response.on_hover_text(self.language.find_navigation());
            }
            if response.clicked() {
                match i {
                    0 => self.search_active(-1),
                    1 => self.search_active(1),
                    _ => self.close_search_box(),
                }
            }
        }
    }

    fn draw_palette_rows(&mut self, ui: &mut Ui) {
        let actions = self.palette_actions(&ActionRegistry::default());
        let panel = self.command_palette_panel(actions.len());
        let theme = &self.config.theme;
        frame(
            ui,
            bounds(panel),
            theme.sidebar_background,
            theme.active_border,
        );
        if actions.is_empty() {
            let hint = super::label(self.language, "No matching commands", "没有匹配的命令");
            label(
                ui,
                bounds(panel).shrink(14.),
                hint,
                theme.muted_foreground,
                gui::BODY_SIZE,
            );
            return;
        }
        let visible =
            ui::scrolled_range(actions.len(), self.palette_scroll, self.palette_capacity());
        let highlighted = self
            .palette_hover
            .filter(|i| visible.contains(i))
            .unwrap_or(self.palette_index);
        if let Some((track, thumb)) =
            ui::list_scrollbar(panel, actions.len(), visible.len(), self.palette_scroll)
        {
            ui.painter()
                .rect_filled(bounds(track), 2., color(theme_rgba(theme.background)));
            ui.painter()
                .rect_filled(bounds(thumb), 2., color(theme_rgba(theme.muted_foreground)));
        }
        for (row, index) in ui::palette_rows(panel, visible.len())
            .into_iter()
            .zip(visible)
        {
            let (id, title) = &actions[index];
            let area = bounds(row);
            let response = ui
                .interact(
                    area,
                    Id::unique(("palette-action", id)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if index == highlighted {
                ui.painter()
                    .rect_filled(area, 3., color(theme_rgba(theme.selection_background)));
                ui.painter().rect_filled(
                    ERect::from_min_size(area.min, egui::vec2(3., area.height())),
                    1.,
                    color(theme_rgba(theme.active_border)),
                );
            }
            let mut inner = area.shrink2(egui::vec2(14., 0.));
            if let Some(shortcut) = self.shortcut_for_action(id) {
                let rect = ui.painter().with_clip_rect(inner).text(
                    inner.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    shortcut,
                    egui::FontId::proportional(gui::KEYBINDING_SIZE),
                    color(theme_rgba(theme.muted_foreground)),
                );
                inner.max.x = rect.left() - 8.;
            }
            label(ui, inner, title, theme.foreground, gui::BODY_SIZE);
            if response.clicked() {
                self.palette_index = index;
                self.palette_hover = Some(index);
                self.execute_palette_action();
                return;
            }
        }
    }
    fn draw_gui_prompt(&mut self, ui: &mut Ui) {
        let Some(prompt) = self.prompt.as_ref() else {
            return;
        };
        let title = match prompt.kind {
            PromptKind::AgentInput => self
                .agent_input_edit
                .as_ref()
                .and_then(|(id, index, _)| {
                    let form = self.agent_input_forms.get(id)?;
                    let field = form.fields.get(*index)?;
                    Some(format!(
                        "{}/{} {}",
                        index + 1,
                        form.fields.len(),
                        field.label
                    ))
                })
                .unwrap_or_default(),
            PromptKind::RenameWorkspace => self.language.rename_workspace().to_owned(),
            PromptKind::DescribeWorkspace => self.language.workspace_description().to_owned(),
            PromptKind::ChangeWorkspaceDirectory => {
                self.language.change_workspace_directory().to_owned()
            }
            PromptKind::FindDirectory => self.language.find_workspace().to_owned(),
            PromptKind::FilterLogs => self.language.filter_logs().to_owned(),
        };
        let theme = &self.config.theme;
        let panel = bounds(self.prompt_panel());
        let input = bounds(self.prompt_input_bounds());
        let mut scrim = ui.max_rect();
        scrim.min.y = 40.;
        ui.painter()
            .rect_filled(scrim, 0., Color32::from_black_alpha(125));
        frame(ui, panel, theme.panel_background, theme.active_border);
        let header = ERect::from_min_max(
            egui::pos2(input.left(), panel.top() + 10.),
            egui::pos2(input.right(), input.top() - 6.),
        );
        label(
            ui,
            header,
            &title.replace(['\r', '\n'], " "),
            theme.active_border,
            14.,
        );
        frame(ui, input, theme.sidebar_background, theme.active_border);
        self.shell_input(ui, Editor::Prompt, input.shrink2(egui::vec2(10., 3.)), "");
        let theme = &self.config.theme;
        let Some(prompt) = self.prompt.as_ref() else {
            return;
        };
        for (index, row) in self.agent_input_option_rows() {
            let value = &self.agent_input_options()[index];
            let selected = prompt.editor.text() == value;
            let bg = if selected {
                theme.selection_background
            } else {
                theme.sidebar_background
            };
            if button(
                ui,
                bounds(row),
                value,
                color(theme_rgba(theme.foreground)),
                color(theme_rgba(bg)),
                None,
            )
            .clicked()
            {
                self.choose_prompt_option(index);
                return;
            }
        }
        let mut footer = ERect::from_min_size(
            egui::pos2(input.left(), panel.bottom() - 36.),
            egui::vec2(input.width(), 26.),
        );
        let accept = ERect::from_min_size(
            egui::pos2(footer.right() - 82., footer.top()),
            egui::vec2(82., footer.height()),
        );
        let cancel = accept.translate(egui::vec2(-88., 0.));
        footer.max.x = cancel.left() - 6.;
        if let Some(error) = &prompt.error {
            label(ui, footer, error, theme.error, gui::BODY_SIZE);
            ui.interact(footer, Id::unique("prompt-error"), egui::Sense::hover())
                .on_hover_text(error);
        }
        if button(
            ui,
            cancel,
            self.language.cancel(),
            color(theme_rgba(theme.foreground)),
            color(theme_rgba(theme.sidebar_background)),
            None,
        )
        .clicked()
        {
            self.cancel_gui_prompt();
            return;
        }
        let caption = super::label(self.language, "OK", "确定");
        if button(
            ui,
            accept,
            caption,
            color(theme_rgba(theme.background)),
            color(theme_rgba(theme.active_border)),
            None,
        )
        .clicked()
        {
            self.submit_gui_prompt();
        }
    }
}

fn frame(ui: &Ui, area: ERect, fill: ThemeColor, stroke: ThemeColor) {
    ui.painter().rect(
        area,
        4.,
        color(theme_rgba(fill)),
        egui::Stroke::new(1., color(theme_rgba(stroke))),
        egui::StrokeKind::Inside,
    );
}

fn label(ui: &Ui, area: ERect, value: &str, ink: ThemeColor, size: f32) -> ERect {
    ui.painter().with_clip_rect(area).text(
        area.left_center(),
        egui::Align2::LEFT_CENTER,
        value,
        egui::FontId::proportional(size),
        color(theme_rgba(ink)),
    )
}
