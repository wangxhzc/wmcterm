//! Navigation widgets share physical bounds with the window and pane drag handlers.
use super::*;
use crate::gui::{BODY_SIZE, DETAIL_SIZE, bounds, color};
use egui::{Color32, FontId, Rect as ERect, RichText, Ui, pos2, vec2};
use unicode_segmentation::UnicodeSegmentation;

struct ChromeColors {
    background: Color32,
    panel: Color32,
    hover: Color32,
    selected: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    success: Color32,
    warning: Color32,
    error: Color32,
}

impl ChromeColors {
    fn new(app: &WmctermApplication) -> Self {
        let theme = &app.config.theme;
        let opacity = if app
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.transparency_active())
        {
            app.config.window.opacity.clamp(0., 1.)
        } else {
            1.
        };
        Self {
            background: color(background_opacity(
                theme_rgba(theme.sidebar_background),
                opacity,
            )),
            panel: color(background_opacity(
                theme_rgba(theme.panel_background),
                opacity,
            )),
            hover: color(theme_rgba(theme.hover_background)),
            selected: color(theme_rgba(theme.selection_background)),
            border: color(theme_rgba(theme.border)),
            text: color(theme_rgba(theme.foreground)),
            muted: color(theme_rgba(theme.muted_foreground)),
            accent: color(theme_rgba(theme.active_border)),
            success: color(theme_rgba(theme.success)),
            warning: color(theme_rgba(theme.warning)),
            error: color(theme_rgba(theme.error)),
        }
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> ERect {
    ERect::from_min_size(pos2(x, y), vec2(width.max(0.), height.max(0.)))
}

fn label(ui: &mut Ui, area: ERect, text: impl Into<egui::WidgetText>) {
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.shrink_clip_rect(area);
    row.add(egui::Label::new(text).selectable(false).truncate());
}

// The top border and two-pixel selection underline leave 22 pixels for content.
fn tab_content_center(area: ERect) -> egui::Pos2 {
    area.center() - vec2(0., 0.5)
}

// Use the same digit as a vertical reference for every title and number so
// descenders, spinners and changing titles never move the baseline.
fn tab_text(
    ui: &Ui,
    area: ERect,
    text: String,
    size: f32,
    fg: Color32,
    align: egui::Align,
) -> ERect {
    let font = FontId::proportional(size);
    let reference = ui.painter().layout_no_wrap("0".into(), font.clone(), fg);
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, fg);
    job.wrap = egui::text::TextWrapping::truncate_at_width(area.width());
    let galley = ui.painter().layout_job(job);
    let x = align
        .align_size_within_range(galley.size().x, area.x_range())
        .min;
    let y = tab_content_center(area).y - reference.mesh_bounds.center().y;
    let rendered = ERect::from_min_size(pos2(x, y), galley.size());
    ui.painter()
        .with_clip_rect(area)
        .galley(rendered.min, galley, fg);
    rendered
}

fn tab_button(ui: &Ui, area: ERect, text: &str, size: f32, fg: Color32, bg: Color32) {
    if !area.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 2., bg);
    let icon = painter.layout_no_wrap(text.into(), FontId::proportional(size), fg);
    let origin = tab_content_center(area) - icon.mesh_bounds.center().to_vec2();
    painter.galley(origin, icon, fg);
}

fn workspace_title(name: &str, color: Color32) -> RichText {
    RichText::new(name)
        .font(FontId::proportional(BODY_SIZE))
        .color(color)
}

fn workspace_path(ui: &Ui, path: &str, width: f32) -> String {
    elide_text(ui, path, width, DETAIL_SIZE, false)
}

fn elide_text(ui: &Ui, text: &str, width: f32, size: f32, keep_prefix: bool) -> String {
    let font = FontId::proportional(size);
    let fits = |candidate: &str| {
        ui.painter()
            .layout_no_wrap(candidate.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= width
    };
    if fits(text) {
        return text.to_owned();
    }
    if !fits("…") {
        return String::new();
    }
    let starts: Vec<_> = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    // Grow both ends together, giving the final path component more room.
    let candidate = |count: usize| {
        let head = if keep_prefix { (count + 1) / 3 } else { 0 };
        let tail = count - head;
        format!(
            "{}…{}",
            &text[..starts[head]],
            &text[starts[starts.len() - 1 - tail]..]
        )
    };
    // Each candidate hides at least one grapheme. Zero leaves just the ellipsis.
    let mut low = 0;
    let mut high = starts.len() - 1;
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if fits(&candidate(mid)) {
            low = mid;
        } else {
            high = mid;
        }
    }
    candidate(low)
}

fn detail(ui: &mut Ui, area: ERect, prefix: &str, value: &str, muted: Color32, fg: Color32) {
    let mut job = egui::text::LayoutJob::default();
    for (text, color) in [(prefix, muted), (value, fg)] {
        job.append(
            text,
            0.,
            egui::TextFormat::simple(FontId::proportional(DETAIL_SIZE), color),
        );
    }
    label(ui, area, job);
}

fn centered(ui: &Ui, area: ERect, text: &str, size: f32, fg: Color32) {
    ui.painter().with_clip_rect(area).text(
        area.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(size),
        fg,
    );
}

fn badge_width(text: &str) -> f32 {
    (ui::display_width(text) as f32 * 6.6 + 8.).max(18.)
}

fn badge(ui: &Ui, area: ERect, text: &str, fg: Color32, bg: Color32) {
    ui.painter().rect_filled(area, 4., bg);
    centered(ui, area, text, 11., fg);
}

// Pointer-down starts a native drag or captures a specific pane in winit.
// These controls report hover only so a release cannot run the action twice.
fn navigation_button(ui: &mut Ui, area: ERect, text: &str, size: f32, fg: Color32, bg: Color32) {
    if !area.is_positive() {
        return;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    child.shrink_clip_rect(area);
    child.spacing_mut().button_padding = egui::Vec2::ZERO;
    child.place(
        area,
        egui::Button::new(RichText::new(text).size(size).color(fg))
            .sense(egui::Sense::hover())
            .fill(bg)
            .stroke(egui::Stroke::NONE)
            .corner_radius(2.),
    );
}

fn titlebar_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    action: TitlebarAction,
    fg: Color32,
    sidebar_right: bool,
    maximized: bool,
) {
    use TitlebarAction::*;
    let stroke = egui::Stroke::new(1.4, fg);
    let line = |a, b| {
        painter.line_segment([center + a, center + b], stroke);
    };
    let outline = |area, radius| {
        painter.rect_stroke(area, radius, stroke, egui::StrokeKind::Inside);
    };
    let glyph = |text: &str, size| {
        let icon = painter.layout_no_wrap(text.into(), FontId::proportional(size), fg);
        painter.galley(center - icon.mesh_bounds.center().to_vec2(), icon, fg);
    };
    match action {
        Workspace => {
            outline(ERect::from_center_size(center, vec2(18., 16.)), 3.);
            let x = if sidebar_right { 3. } else { -3. };
            line(vec2(x, -7.), vec2(x, 7.));
        }
        Minimize => line(vec2(-6., 0.), vec2(6., 0.)),
        ToggleMaximize if maximized => {
            outline(
                ERect::from_center_size(center + vec2(-1.5, 1.5), vec2(10., 10.)),
                1.,
            );
            painter.add(egui::Shape::line(
                vec![
                    center + vec2(-2.5, -3.),
                    center + vec2(-2.5, -5.8),
                    center + vec2(5.8, -5.8),
                    center + vec2(5.8, 2.5),
                    center + vec2(3., 2.5),
                ],
                stroke,
            ));
        }
        ToggleMaximize => outline(ERect::from_center_size(center, vec2(12., 12.)), 1.),
        Close => {
            line(vec2(-5., -5.), vec2(5., 5.));
            line(vec2(-5., 5.), vec2(5., -5.));
        }
        Settings => glyph("\u{f013}", 16.),
        ToggleNotifications => glyph("\u{f0f3}", 16.),
        NewWorkspace => glyph("+", 20.),
        CommandPalette => glyph(">_", 14.),
    }
}

fn empty_button(
    ui: &mut Ui,
    id: egui::Id,
    area: ERect,
    message: &str,
    caption: &str,
    colors: &ChromeColors,
) -> bool {
    let note = area.translate(vec2(0., -34.));
    centered(ui, note, message, BODY_SIZE, colors.muted);
    let mut child = ui.new_child(egui::UiBuilder::new().scope_id(id).max_rect(area));
    child.shrink_clip_rect(area);
    let response = gui::button(
        &mut child,
        area,
        caption,
        colors.text,
        colors.background,
        None,
    );
    let stroke = if response.hovered() {
        colors.accent
    } else {
        colors.border
    };
    child.painter().rect_stroke(
        area,
        4.,
        egui::Stroke::new(1., stroke),
        egui::StrokeKind::Inside,
    );
    response.clicked()
}

impl WmctermApplication {
    pub(super) fn paint_gui_chrome(&mut self, ui: &mut Ui) {
        let colors = ChromeColors::new(self);
        let mut create_workspace = false;
        let mut create_tab = None;
        if self.state.workspaces.is_empty() {
            create_workspace = empty_button(
                ui,
                ui.scope_id().with("empty-workspace"),
                bounds(self.empty_workspace_button()),
                self.language.empty_workspace(),
                self.language.new_workspace(),
                &colors,
            );
        }
        for (pane, area) in self.pane_rects() {
            if self.paint_gui_pane(ui, pane, area, &colors) {
                create_tab = Some(pane);
            }
        }
        self.paint_gui_dividers(ui, &colors);
        if self.sidebar_width() > 0. {
            self.paint_gui_sidebar(ui, &colors);
        }
        if let Some(action) = self.paint_gui_titlebar(ui, &colors) {
            self.execute_titlebar_action(action);
        } else if create_workspace {
            self.new_workspace();
        } else if let Some(id) = create_tab {
            let _ = self
                .state
                .execute(AppCommand::Pane(PaneCommand::Focus { id }));
            self.new_surface();
        }
    }

    fn paint_gui_dividers(&self, ui: &Ui, colors: &ChromeColors) {
        let Some(workspace) = self.state.active_workspace() else {
            return;
        };
        if self
            .state
            .panes
            .get(&workspace.active_pane)
            .is_some_and(|pane| pane.zoomed)
        {
            return;
        }
        let area = self.workspace_area();
        let mut dividers = Vec::new();
        collect_dividers(&workspace.root, area, &mut Vec::new(), &mut dividers);
        let hovered = divider_at(
            &workspace.root,
            area,
            self.cursor_position.0,
            self.cursor_position.1,
            &mut Vec::new(),
        );
        for divider in dividers {
            let dragging = self
                .split_drag
                .as_ref()
                .is_some_and(|active| active.path == divider.path);
            let highlighted = dragging
                || hovered
                    .as_ref()
                    .is_some_and(|active| active.path == divider.path);
            let thickness = if dragging {
                4.
            } else if highlighted {
                2.
            } else {
                1.
            };
            let line = divider_line(&divider, thickness);
            ui.painter().rect_filled(
                rect(line.x, line.y, line.width, line.height),
                0.,
                if highlighted {
                    colors.accent
                } else {
                    colors.muted
                },
            );
        }
    }

    fn paint_gui_titlebar(&self, ui: &mut Ui, colors: &ChromeColors) -> Option<TitlebarAction> {
        let width = self.window_size.width as f32;
        ui.painter()
            .rect_filled(rect(0., 0., width, 40.), 0., colors.background);
        if self.bottom_navigation() {
            ui.painter().rect_filled(
                rect(0., self.workspace_height(), width, 40.),
                0.,
                colors.background,
            );
        }
        let maximized = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.window().is_maximized());
        let mut action = None;
        for (index, item) in self.titlebar_buttons().into_iter().enumerate() {
            let area = bounds(item.bounds);
            let id = ui.scope_id().with(("titlebar", item.action as u8));
            let t = |en, zh| super::label(self.language, en, zh);
            let hint = match item.action {
                TitlebarAction::Workspace if item.active => t("Hide sidebar", "收起侧栏"),
                TitlebarAction::Workspace => t("Show sidebar", "展开侧栏"),
                TitlebarAction::Settings => t("Settings", "设置"),
                TitlebarAction::ToggleNotifications => t("Notifications", "通知"),
                TitlebarAction::NewWorkspace => t("New workspace", "新建工作区"),
                TitlebarAction::CommandPalette => t("Command palette", "命令面板"),
                TitlebarAction::Minimize => t("Minimize", "最小化"),
                TitlebarAction::ToggleMaximize if maximized => t("Restore", "还原"),
                TitlebarAction::ToggleMaximize => t("Maximize", "最大化"),
                TitlebarAction::Close => t("Close", "关闭"),
            };
            let hovered = self.navigation_hover == Some(NavigationHover::TitlebarButton(index));
            let fill = match (hovered, item.action) {
                (true, TitlebarAction::Close) => colors.error,
                (true, _) => colors.hover,
                _ => Color32::TRANSPARENT,
            };
            let response = ui
                .interact(area, id, egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(hint);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), hint)
            });
            let painter = ui.painter().with_clip_rect(area);
            painter.rect_filled(area, 0., fill);
            if let Some(label) = &item.badge {
                let count = ERect::from_center_size(area.center(), vec2(badge_width(label), 18.));
                badge(
                    ui,
                    count.intersect(area),
                    label,
                    colors.background,
                    colors.accent,
                );
            } else {
                titlebar_icon(
                    &painter,
                    area.center(),
                    item.action,
                    colors.text,
                    self.sidebar_right(),
                    maximized,
                );
            }
            if item.active && area.width() > 16. {
                painter.rect_filled(
                    rect(area.left() + 8., area.bottom() - 3., area.width() - 16., 3.),
                    0.,
                    colors.accent,
                );
            }
            if response.is_pointer_button_down_on() {
                painter.rect_filled(area, 0., Color32::from_white_alpha(35));
            }
            if response.clicked() {
                action = Some(item.action);
            }
        }
        action
    }

    fn paint_gui_sidebar(&mut self, ui: &mut Ui, colors: &ChromeColors) {
        let sidebar = self.sidebar_layout();
        self.sidebar_scroll = self.sidebar_scroll.min(sidebar.max_scroll as f32);
        if let Some(motion) = &mut self.sidebar_motion {
            motion.target = motion.target.min(sidebar.max_scroll as f32);
        }
        // A stationary pointer can cross rows while the list moves underneath it.
        let (x, y) = self.cursor_position;
        if sidebar.viewport.contains(x, y)
            && !self.pointer_over_overlay()
            && matches!(
                self.navigation_hover,
                None | Some(NavigationHover::Workspace(_))
            )
        {
            self.navigation_hover = sidebar
                .row_at(x, y)
                .map(|row| NavigationHover::Workspace(row.index));
        }
        ui.painter().rect_filled(
            rect(
                self.sidebar_left(),
                40.,
                self.sidebar_width(),
                self.workspace_height() - 40.,
            ),
            0.,
            colors.background,
        );
        let mut list = ui.new_child(egui::UiBuilder::new().max_rect(bounds(sidebar.viewport)));
        list.shrink_clip_rect(bounds(sidebar.viewport));
        for row in &sidebar.rows {
            self.paint_workspace_row(&mut list, row, sidebar.scrollbar.is_some(), colors);
        }
        if let Some((track, thumb)) = sidebar.scrollbar {
            let active = self.sidebar_scrollbar_drag.is_some()
                || self.navigation_hover == Some(NavigationHover::SidebarScrollbar);
            ui.painter().rect_filled(bounds(track), 0., colors.panel);
            ui.painter().rect_filled(
                bounds(thumb).shrink2(vec2(1., 0.)),
                2.,
                if active { colors.accent } else { colors.muted },
            );
        }
        let area = bounds(sidebar.new_workspace);
        let hovered = self.navigation_hover == Some(NavigationHover::NewWorkspace);
        ui.painter().rect_filled(area, 2., colors.panel);
        navigation_button(
            ui,
            area.shrink(1.),
            "+",
            18.,
            colors.text,
            if hovered {
                colors.hover
            } else {
                colors.background
            },
        );
        if let Some(drag) = self.workspace_drag.filter(|drag| drag.active) {
            self.paint_workspace_drag(&mut list, &sidebar, drag, colors);
        }
        let highlight = self.sidebar_drag
            || (!self.pointer_over_overlay()
                && self.sidebar_resize_hit(self.cursor_position.0, self.cursor_position.1));
        let edge = ui::sidebar_edge_bounds(
            self.sidebar_edge(),
            self.workspace_height(),
            if highlight { 3. } else { 1. },
        );
        ui.painter().rect_filled(
            bounds(edge),
            0.,
            if highlight {
                colors.accent
            } else {
                colors.border
            },
        );
    }

    fn paint_workspace_drag(
        &self,
        ui: &mut Ui,
        sidebar: &ui::SidebarLayout,
        drag: WorkspaceDrag,
        colors: &ChromeColors,
    ) {
        let Some(source) = sidebar
            .rows
            .iter()
            .find(|row| row.index == drag.source_index)
        else {
            return;
        };
        let Some(workspace) = self
            .state
            .workspaces
            .get(drag.source_index)
            .filter(|item| item.id == drag.workspace)
        else {
            return;
        };
        let limit = (self.workspace_height() - source.bounds.height - 32.).max(88.);
        let top = (self.cursor_position.1 - drag.grab_y).clamp(88., limit);
        let area = bounds(source.bounds).translate(vec2(0., top - source.bounds.y));
        ui.painter()
            .rect_filled(area.shrink2(vec2(6., 1.)), 2., colors.selected);
        label(
            ui,
            rect(area.left() + 16., top + 2., area.width() - 28., 20.),
            workspace_title(&workspace.name, colors.text),
        );
        if let Some(target) = sidebar
            .rows
            .iter()
            .find(|row| row.index == drag.target_index)
        {
            let target = bounds(target.bounds);
            let y = if drag.target_index < drag.source_index {
                target.top()
            } else {
                target.bottom()
            };
            ui.painter().rect_filled(
                rect(target.left() + 8., y - 1.5, target.width() - 16., 3.),
                0.,
                colors.accent,
            );
        }
    }

    fn paint_workspace_row(
        &self,
        ui: &mut Ui,
        row: &ui::SidebarRow,
        scrollbar: bool,
        colors: &ChromeColors,
    ) {
        let item = &self.state.workspaces[row.index];
        let area = bounds(row.bounds);
        ui.interact(
            area,
            ui.scope_id().with(("workspace-row", item.id)),
            egui::Sense::hover(),
        );
        let active = row.index == self.state.active_workspace;
        let hovered = self.navigation_hover == Some(NavigationHover::Workspace(row.index));
        let left = area.left() + 16.;
        let right = area.right() - if scrollbar { 6. } else { 12. };
        let highlight = rect(
            area.left() + 6.,
            area.top() + 1.,
            area.width() - if scrollbar { 8. } else { 12. },
            area.height() - 2.,
        );
        if active || hovered {
            ui.painter().rect_filled(
                highlight,
                2.,
                if active {
                    colors.selected
                } else {
                    colors.hover
                },
            );
        }
        let priority = self.workspace_agent_priority(row.index);
        if active || priority > 0 {
            ui.painter().rect_filled(
                rect(highlight.left(), highlight.top(), 3., highlight.height()),
                0.,
                if active { colors.accent } else { colors.muted },
            );
        }
        ui.painter().rect_filled(
            rect(
                area.left() + 12.,
                area.bottom() - 1.,
                right - area.left() - 12.,
                1.,
            ),
            0.,
            colors.border,
        );
        let mut count = 0;
        let mut attention = AttentionState::None;
        for notice in self
            .state
            .notifications
            .iter()
            .filter(|n| n.workspace == item.id && !n.read)
        {
            count += 1;
            match notice.attention {
                AttentionState::Error => attention = AttentionState::Error,
                AttentionState::NeedsInput if attention != AttentionState::Error => {
                    attention = AttentionState::NeedsInput
                }
                _ => {}
            }
        }
        let mut title_left = left;
        if let Some(text) = unread_badge_label(count) {
            let width = badge_width(&text);
            badge(
                ui,
                rect(left, area.top() + 3., width, 18.),
                &text,
                colors.background,
                match attention {
                    AttentionState::Error => colors.error,
                    AttentionState::NeedsInput => colors.warning,
                    _ => colors.accent,
                },
            );
            title_left += width + 7.;
        }
        let fg = if active {
            colors.text
        } else {
            colors.muted.lerp_to_gamma(colors.text, 0.6)
        };
        label(
            ui,
            rect(title_left, area.top() + 2., right - title_left, 20.),
            workspace_title(&item.name, fg),
        );
        let mut line = rect(left, area.top() + 24., right - left, 18.);
        if priority > 0 {
            let fg = match priority {
                5 => colors.error,
                4 => colors.warning,
                3 => colors.accent,
                2 => colors.success,
                _ => colors.muted,
            };
            let mut status = self.agent_state_text(priority).to_owned();
            let subagents = self.workspace_claude_subagent_count(row.index);
            if subagents > 0 {
                status.push_str(" · ");
                status.push_str(&self.language.subagent_count(subagents));
            }
            let mode = match self.workspace_agent_run_mode(row.index) {
                AgentRunMode::Interactive => None,
                AgentRunMode::Unattended => Some(self.language.unattended()),
                AgentRunMode::FullAccess => Some(self.language.full_access()),
            };
            if let Some(mode) = mode {
                status.push_str(" · ");
                status.push_str(mode);
            }
            detail(
                ui,
                line,
                &format!("{}: ", self.language.agent()),
                &status,
                colors.muted,
                fg,
            );
            line = line.translate(vec2(0., 19.));
        }
        if let Some(branch) = &item.git_branch {
            detail(ui, line, "Git: ", branch, colors.muted, colors.success);
            line = line.translate(vec2(0., 19.));
        }
        let path = workspace_path(ui, &item.cwd.to_string_lossy(), line.width());
        label(
            ui,
            line,
            RichText::new(path)
                .font(FontId::proportional(DETAIL_SIZE))
                .color(colors.muted),
        );
    }

    fn paint_gui_scrollbar(
        &self,
        ui: &Ui,
        terminal: TerminalId,
        area: Rect,
        colors: &ChromeColors,
    ) {
        let Some(runtime) = self.terminals.get(&terminal) else {
            return;
        };
        let snapshot = &runtime.snapshot;
        let Some(scrollbar) = ui::terminal_scrollbar_layout(
            ui::Bounds {
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
            },
            snapshot.rows as usize,
            snapshot.scrollback_rows,
            snapshot.viewport_offset,
        ) else {
            return;
        };
        let hovered = scrollbar
            .track
            .contains(self.cursor_position.0, self.cursor_position.1)
            || self
                .scrollbar_drag
                .is_some_and(|drag| drag.terminal == terminal);
        let track = bounds(scrollbar.track);
        ui.interact(
            track,
            ui.scope_id().with(("terminal-scrollbar", terminal)),
            egui::Sense::hover(),
        );
        let muted = colors.muted.to_opaque();
        ui.painter().rect_filled(
            track,
            0.,
            muted.gamma_multiply(if hovered { 55. / 255. } else { 28. / 255. }),
        );
        ui.painter().rect_filled(
            bounds(scrollbar.thumb),
            2.,
            if hovered {
                colors.accent
            } else {
                muted.gamma_multiply(150. / 255.)
            },
        );
    }

    fn paint_gui_pane(
        &self,
        ui: &mut Ui,
        pane_id: PaneId,
        area: Rect,
        colors: &ChromeColors,
    ) -> bool {
        let Some(pane) = self.state.panes.get(&pane_id) else {
            return false;
        };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect(
            area.x,
            area.y,
            area.width,
            area.height,
        )));
        child.shrink_clip_rect(child.max_rect());
        let ui = &mut child;
        let tabs = self.surface_tabs_layout(pane_id, area);
        ui.painter().rect_filled(
            rect(area.x, area.y + 1., area.width, 23.),
            0.,
            colors.background,
        );
        ui.painter().rect_filled(
            rect(area.x, area.y + 24., area.width, 1.),
            0.,
            colors.border,
        );
        let hovered = self.navigation_hover == Some(NavigationHover::TabNew(pane_id));
        tab_button(
            ui,
            bounds(self.surface_new_tab_bounds(area)).shrink(2.),
            "+",
            16.,
            if hovered { colors.text } else { colors.muted },
            if hovered {
                colors.hover
            } else {
                Color32::TRANSPARENT
            },
        );
        if let Some(overflow) = self.surface_tab_overflow_bounds(pane_id, area) {
            let hidden = pane.surfaces.len().saturating_sub(tabs.len());
            let hovered = self.navigation_hover == Some(NavigationHover::TabOverflow(pane_id));
            let area = bounds(overflow).shrink(2.);
            let painter = ui.painter().with_clip_rect(area);
            if hovered {
                painter.rect_filled(area, 2., colors.hover);
            }
            let fg = if hovered { colors.text } else { colors.muted };
            let center = tab_content_center(area);
            let count =
                painter.layout_no_wrap(hidden.to_string(), FontId::proportional(DETAIL_SIZE), fg);
            let x = center.x - (count.size().x + 12.) * 0.5;
            let tip = pos2(x + count.size().x + 8., center.y + 2.);
            painter.galley(pos2(x, center.y - count.mesh_bounds.center().y), count, fg);
            painter.add(egui::Shape::line(
                vec![tip - vec2(4., 4.), tip, tip + vec2(4., -4.)],
                egui::Stroke::new(1.4, fg),
            ));
        }
        if pane.surfaces.is_empty() {
            ui.shrink_clip_rect(rect(area.x, area.y + 25., area.width, area.height - 25.));
            return empty_button(
                ui,
                ui.scope_id().with(("empty-pane", pane_id)),
                bounds(empty_pane_button(area)),
                self.language.empty_pane(),
                self.language
                    .action_title("surface.new", "New Terminal Tab"),
                colors,
            );
        }
        if let Some(surface) = pane
            .active_surface()
            .and_then(|id| self.state.surfaces.get(&id))
            && let SurfaceKind::Terminal(terminal) = surface.kind
        {
            self.paint_gui_scrollbar(ui, terminal, area, colors);
        }
        for tab in tabs {
            let Some(surface) = pane
                .surfaces
                .get(tab.index)
                .and_then(|id| self.state.surfaces.get(id))
            else {
                continue;
            };
            let selected = tab.index == pane.active_surface;
            let hovered = self.navigation_hover == Some(NavigationHover::Tab(pane_id, tab.index));
            let area = bounds(tab.bounds);
            let response = ui.interact(
                area,
                ui.scope_id().with(("surface-tab", surface.id)),
                egui::Sense::hover(),
            );
            if selected || hovered {
                ui.painter().rect_filled(
                    area.shrink2(vec2(0., 1.)),
                    0.,
                    if selected {
                        colors.selected
                    } else {
                        colors.hover
                    },
                );
            }
            ui.painter().rect_filled(
                rect(area.right() - 1., area.top() + 5., 1., 15.),
                0.,
                colors.border,
            );
            if selected {
                ui.painter().rect_filled(
                    rect(area.left(), area.bottom() - 2., area.width(), 2.),
                    0.,
                    colors.accent,
                );
            }
            let attention = match surface.attention {
                AttentionState::NeedsInput => Some(colors.warning),
                AttentionState::Error => Some(colors.error),
                AttentionState::Activity => Some(colors.accent),
                AttentionState::None => None,
            };
            if let Some(fg) = attention {
                ui.painter()
                    .rect_filled(rect(area.left() + 2., area.top() + 5., 2., 14.), 0., fg);
            }
            let size = BODY_SIZE;
            let fg = if selected { colors.text } else { colors.muted };
            let (title, number) =
                ui::surface_tab_text_bounds(tab.bounds, tab.close, tab.index, size * 0.6);
            let full = ui::surface_tab_title(&surface.title, surface.agent.is_some());
            let label = elide_text(ui, &full, title.width, size, true);
            if label != full {
                response.on_hover_text(full);
            }
            tab_text(ui, bounds(title), label, size, fg, egui::Align::LEFT);
            tab_text(
                ui,
                bounds(number),
                (tab.index + 1).to_string(),
                size,
                fg,
                egui::Align::Center,
            );
            if let Some(close) = tab.close {
                let hovered =
                    self.navigation_hover == Some(NavigationHover::TabClose(pane_id, tab.index));
                tab_button(
                    ui,
                    bounds(close).shrink2(vec2(0., 1.)),
                    "×",
                    size,
                    fg,
                    if hovered {
                        colors.error.gamma_multiply(0.7)
                    } else {
                        Color32::TRANSPARENT
                    },
                );
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_pane() -> WmctermApplication {
        let cwd = env::temp_dir().join(WorkspaceId::new_v4().to_string());
        let mut config = Config::default();
        config.workspace.default_cwd = Some(cwd.clone());
        let mut state = AppState::new("工作区 👩‍💻 e\u{301}", cwd);
        state.surfaces.clear();
        state.panes.values_mut().next().unwrap().surfaces.clear();
        WmctermApplication::new_configured(
            AppEventProxy::Headless,
            config,
            Some(state),
            HashMap::new(),
            HashMap::new(),
            None,
            HashMap::new(),
            HashMap::new(),
            false,
        )
        .unwrap()
    }

    #[test]
    fn terminal_zoom_preserves_tab_geometry() {
        let mut app = empty_pane();
        app.state = AppState::new("workspace", env::temp_dir());
        let pane = *app.state.panes.keys().next().unwrap();
        app.state.surfaces.values_mut().next().unwrap().title = "中文 terminal workspace".into();
        let area = Rect {
            x: 0.,
            y: 0.,
            width: 800.,
            height: 500.,
        };
        app.terminal_font_size = 8.;
        let tabs = app.surface_tabs_layout(pane, area);
        assert_eq!(tabs.len(), 1);
        app.terminal_font_size = 40.;
        assert_eq!(app.surface_tabs_layout(pane, area), tabs);
    }

    #[test]
    fn tab_elision_keeps_graphemes_and_the_directory_suffix() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let width = |s: &str| {
                ui.painter()
                    .layout_no_wrap(s.into(), FontId::proportional(BODY_SIZE), Color32::WHITE)
                    .size()
                    .x
            };
            let full = "开发👩‍💻e\u{301}host:/long/project/path/wmcterm";
            let fit = |limit| elide_text(ui, full, limit, BODY_SIZE, true);
            assert_eq!(fit(width(full)), full);
            assert_eq!(fit(0.), "");
            assert_eq!(fit(width("…")), "…");
            let short = fit(width("开发👩‍💻e\u{301}…/wmcterm"));
            assert!(
                short.starts_with("开发") && short.ends_with("/wmcterm"),
                "{short}"
            );
            for limit in 1..width(full) as usize {
                let label = fit(limit as f32);
                assert!(width(&label) <= limit as f32);
                if let Some((head, tail)) = label.split_once('…') {
                    assert!(full.grapheme_indices(true).any(|(i, _)| i == head.len()));
                    assert!(
                        tail.is_empty()
                            || full.grapheme_indices(true).any(|(i, _)| &full[i..] == tail)
                    );
                }
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn tab_titles_and_numbers_share_a_centered_line_at_each_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = ctx.run_ui(input, |ui| {
                let area = rect(5., 40., 120., 25.);
                let number = tab_text(
                    ui,
                    area,
                    "10".into(),
                    BODY_SIZE,
                    Color32::WHITE,
                    egui::Align::Center,
                );
                let digit = ui.painter().layout_no_wrap(
                    "0".into(),
                    FontId::proportional(BODY_SIZE),
                    Color32::WHITE,
                );
                assert!((number.top() + digit.mesh_bounds.center().y - 52.).abs() < 0.01);
                for title in ["WANGXH", "中文终端", "⠙ compiling workspace…"] {
                    let text = tab_text(
                        ui,
                        area,
                        title.into(),
                        BODY_SIZE,
                        Color32::WHITE,
                        egui::Align::LEFT,
                    );
                    assert_eq!(text.top(), number.top());
                }
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn tab_number_stays_next_to_close_for_short_and_elided_titles() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let cell = BODY_SIZE * 0.6;
            for (index, text) in [
                "Shell",
                "iiiiiiiiiiiiiiiiiiii",
                "中文 e\u{301}",
                "a very long terminal title that must be elided",
            ]
            .into_iter()
            .enumerate()
            {
                let width = ui
                    .painter()
                    .layout_no_wrap(text.into(), FontId::proportional(BODY_SIZE), Color32::WHITE)
                    .size()
                    .x;
                let pane = ui::Bounds {
                    x: 0.,
                    y: 0.,
                    width: 500.,
                    height: 300.,
                };
                let index = index * 9;
                let tab =
                    &ui::surface_tabs_layout(pane, &[ui::surface_tab_width(width, index, cell)], 0)
                        [0];
                let (title, number) =
                    ui::surface_tab_text_bounds(tab.bounds, tab.close, index, cell);
                let close = tab.close.unwrap();
                assert!((close.x - number.x - number.width - 1.).abs() < 0.01);
                assert!(title.x + title.width < number.x);
                if width < 180. {
                    assert!(title.width >= width && title.width - width < 5.);
                }
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn workspace_path_measures_proportional_text_and_keeps_graphemes() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = ctx.run_ui(input, |ui| {
                let width = |s: &str| {
                    ui.painter()
                        .layout_no_wrap(s.into(), FontId::proportional(DETAIL_SIZE), Color32::WHITE)
                        .size()
                        .x
                };
                let narrow = "/iiiiiiiiiiii";
                assert_eq!(workspace_path(ui, narrow, width(narrow)), narrow);
                assert_ne!(
                    workspace_path(ui, "/WWWWWWWWWWWW", width(narrow)),
                    "/WWWWWWWWWWWW"
                );
                for suffix in ["项目/test", "e\u{301}/test", "👩‍💻/test"] {
                    let path = format!("/very/long/directory/{suffix}");
                    let expected = format!("…{suffix}");
                    assert_eq!(workspace_path(ui, &path, width(&expected)), expected);
                    assert_eq!(workspace_path(ui, &path, width("…/test")), "…/test");
                }
                assert_eq!(workspace_path(ui, narrow, width("…")), "…");
                assert_eq!(workspace_path(ui, narrow, 0.), "");
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn sidebar_wheel_accumulates_reverses_and_yields_to_touchpad() {
        let mut app = empty_pane();
        app.window_size = PhysicalSize::new(800, 300);
        app.scale_factor = 2.;
        for i in 0..12 {
            app.state
                .execute(AppCommand::Workspace(WorkspaceCommand::Create {
                    name: i.to_string(),
                    cwd: env::temp_dir(),
                }))
                .unwrap();
        }
        app.scroll_sidebar(MouseScrollDelta::LineDelta(0., -1.));
        app.scroll_sidebar(MouseScrollDelta::LineDelta(0., -1.));
        let motion = app.sidebar_motion.as_ref().unwrap();
        assert_eq!(motion.target, 192.);
        app.advance_sidebar_scroll(motion.started + std::time::Duration::from_millis(40));
        let mid = app.sidebar_scroll;
        assert!((96.0..192.0).contains(&mid));
        app.scroll_sidebar(MouseScrollDelta::LineDelta(0., 1.));
        let motion = app.sidebar_motion.as_ref().unwrap();
        assert_eq!(motion.target, mid - 96.);
        app.advance_sidebar_scroll(motion.started + std::time::Duration::from_millis(130));
        assert!(app.sidebar_motion.is_none());
        assert_eq!(app.sidebar_scroll, mid - 96.);
        app.scroll_sidebar(MouseScrollDelta::LineDelta(0., -1.));
        for _ in 0..4 {
            app.scroll_sidebar(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                0., -0.5,
            )));
        }
        assert!(app.sidebar_motion.is_none());
        assert_eq!(app.sidebar_scroll, mid - 96. + 1.);
        assert_eq!(app.pixel_scroll_remainder, 0.);
    }

    #[test]
    fn workspace_drag_preview_fits_a_window_with_no_trailing_space() {
        let mut app = empty_pane();
        app.window_size = PhysicalSize::new(800, 140);
        app.workspace_drag = Some(WorkspaceDrag {
            workspace: app.state.workspaces[0].id,
            source_index: 0,
            source_row: 0,
            target_index: 0,
            press_y: 90.,
            grab_y: 2.,
            active: true,
        });
        app.cursor_position = (64., 138.);
        assert_eq!(app.sidebar_layout().rows.len(), 1);
        egui::Context::default()
            .run_ui(Default::default(), |ui| app.paint_gui_chrome(ui))
            .textures_delta
            .clear();
    }

    #[test]
    fn workspace_toggles_sidebar_and_legacy_items_leave_no_gap() {
        let mut app = empty_pane();
        app.config.navigation.items = vec![NavigationItem::Sidebar];
        app.config.navigation.position = NavigationPosition::Bottom;
        assert!(!app.bottom_navigation());
        assert_eq!(app.workspace_height(), app.window_size.height as f32);
        app.config.navigation.position = NavigationPosition::Top;
        assert_eq!(app.titlebar_layout().workspace.x, 0.);
        let sidebar_button = |app: &WmctermApplication| {
            app.titlebar_buttons()
                .into_iter()
                .find(|b| matches!(b.action, TitlebarAction::Workspace))
                .unwrap()
        };
        let expanded = sidebar_button(&app);
        assert!(expanded.active);
        app.workspace_search_focused = true;
        app.execute_titlebar_action(TitlebarAction::Workspace);
        let collapsed = sidebar_button(&app);
        assert!(!collapsed.active);
        assert_eq!(expanded.bounds, collapsed.bounds);
        assert!(!app.sidebar_visible && !app.workspace_search_focused);
        app.execute_titlebar_action(TitlebarAction::Workspace);
        assert!(app.sidebar_visible);
    }

    #[test]
    fn titlebar_click_survives_workspace_metadata_change_and_fires_on_release() {
        let mut app = empty_pane();
        let button = app
            .titlebar_buttons()
            .into_iter()
            .find(|item| matches!(item.action, TitlebarAction::Workspace))
            .unwrap();
        let pos = bounds(button.bounds).center();
        let ctx = egui::Context::default();
        let frame = |app: &mut WmctermApplication, events| {
            let input = egui::RawInput {
                screen_rect: Some(rect(
                    0.,
                    0.,
                    app.window_size.width as f32,
                    app.window_size.height as f32,
                )),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.paint_gui_chrome(ui))
                .textures_delta
                .clear();
        };
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut app, vec![click(true)]);
        assert!(app.sidebar_visible);
        app.state.workspaces[0].git_branch = Some("feature/测试".to_owned());
        frame(&mut app, vec![click(false)]);
        assert!(!app.sidebar_visible);
        frame(&mut app, vec![]);
        assert!(!app.sidebar_visible);
    }
}
