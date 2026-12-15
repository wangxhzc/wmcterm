//! Shared egui frame and input routing for the window. PTY events stay in winit.
use super::*;
use egui::{AtomExt, Color32, Rect as ERect, RichText};
use std::time::Instant;

// Logical pixels, scaled once by egui for the window's DPI.
pub(super) const BODY_SIZE: f32 = 13.;
pub(super) const DETAIL_SIZE: f32 = 12.;
pub(super) const KEYBINDING_SIZE: f32 = 11.;

pub(super) struct Gui {
    ctx: egui::Context,
    state: egui_winit::State,
    down: Option<egui::PointerButton>,
    pub(super) repaint: Option<Instant>,
}

pub(super) fn bounds(b: ui::Bounds) -> ERect {
    ERect::from_min_size(egui::pos2(b.x, b.y), egui::vec2(b.width, b.height))
}

pub(super) fn color([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

// The primary Latin face can have a shorter ascent than the CJK fallback.
// Leave room on both sides of the baseline in top-aligned text blocks.
pub(super) fn line_height(size: f32) -> f32 {
    (size * 1.4).ceil()
}

// egui's theme overrides TextEdit's single-line default with LEFT_TOP.
// Align the whole editor so the caret, selection, IME and hint share a baseline.
pub(super) fn single_line(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .return_key(None)
        .align(egui::Align2::LEFT_CENTER)
}

// egui computes padding from the stroke before applying Button overrides.
// Keep the same frame metrics across states and paint highlights behind the text.
pub(super) fn menu_style(ui: &mut egui::Ui) {
    let widgets = &mut ui.visuals_mut().widgets;
    let mut base = widgets.inactive;
    base.bg_stroke = egui::Stroke::NONE;
    base.weak_bg_fill = Color32::TRANSPARENT;
    base.corner_radius = egui::CornerRadius::same(4);
    widgets.inactive = base;
    widgets.hovered = egui::style::WidgetVisuals {
        weak_bg_fill: Color32::from_white_alpha(22),
        ..base
    };
    widgets.active = egui::style::WidgetVisuals {
        weak_bg_fill: Color32::from_white_alpha(40),
        ..base
    };
}

pub(super) fn menu_button(text: RichText, size: egui::Vec2) -> egui::Button<'static> {
    egui::Button::new(text.atom_grow(true).atom_align(egui::Align2::LEFT_CENTER))
        .min_size(size)
        .truncate()
}

pub(super) enum EditCommand {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

pub(super) fn edit_menu(
    ui: &mut egui::Ui,
    lang: Language,
    selected: bool,
    has_text: bool,
) -> Option<EditCommand> {
    let t = |en, zh| label(lang, en, zh);
    menu_style(ui);
    let size = egui::vec2(168., 26.);
    ui.set_min_width(size.x);
    let mut result = None;
    for (caption, shortcut, command, enabled) in [
        (t("Cut", "剪切"), "Ctrl+X", EditCommand::Cut, selected),
        (t("Copy", "复制"), "Ctrl+C", EditCommand::Copy, selected),
        (t("Paste", "粘贴"), "Ctrl+V", EditCommand::Paste, true),
        (
            t("Select all", "全选"),
            "Ctrl+A",
            EditCommand::SelectAll,
            has_text,
        ),
    ] {
        let item = egui::Button::new(caption)
            .shortcut_text(shortcut)
            .min_size(size);
        if ui.add_enabled(enabled, item).clicked() {
            result = Some(command);
        }
    }
    result
}

pub(super) fn button(
    ui: &mut egui::Ui,
    area: ERect,
    caption: &str,
    fg: Color32,
    bg: Color32,
    accent: Option<Color32>,
) -> egui::Response {
    let button = egui::Button::new(RichText::new(caption).size(DETAIL_SIZE).color(fg))
        .truncate()
        .corner_radius(4)
        .min_size(area.size())
        .fill(bg)
        .stroke(egui::Stroke::NONE);
    let r = ui
        .place(area, button)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if let Some(c) = accent {
        ui.painter().hline(
            area.left() + 4. ..=area.right() - 4.,
            area.bottom() - 1.,
            egui::Stroke::new(1.5, c),
        );
    }
    if r.hovered() || r.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            area,
            4.,
            Color32::from_white_alpha(if r.is_pointer_button_down_on() {
                42
            } else {
                20
            }),
        );
    }
    r
}

impl Gui {
    pub(super) fn tab_title_width(&self, title: String) -> f32 {
        self.ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(title, egui::FontId::proportional(BODY_SIZE), Color32::WHITE)
                .size()
                .x
        })
    }

    // Modifiers and a click can arrive before the next egui frame.
    fn modifiers(&self) -> egui::Modifiers {
        self.state
            .egui_input()
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::ModifiersChanged(value) => Some(*value),
                _ => None,
            })
            .unwrap_or_else(|| self.ctx.input(|i| i.modifiers))
    }

    fn new(renderer: &GpuRenderer) -> Self {
        let ctx = egui::Context::default();
        ctx.set_fonts(renderer.gui_fonts());
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.max_passes = std::num::NonZeroUsize::MIN;
        });
        let win = renderer.window();
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            win.as_ref(),
            Some(win.scale_factor() as f32),
            None,
            None,
        );
        Self {
            ctx,
            state,
            down: None,
            repaint: None,
        }
    }
}

impl WmctermApplication {
    pub(super) fn gui_event(&mut self, event: egui::Event) {
        if let Some(gui) = self.gui.as_mut() {
            gui.state.egui_input_mut().events.push(event);
            self.rebuild_scene();
        }
    }

    // A single winit batch can contain typing followed by a click or Tab.
    // Resolve the old editor's input before egui changes its focused widget.
    pub(super) fn flush_gui_text(&mut self) {
        if self.gui.as_ref().is_some_and(|g| {
            g.state.egui_input().events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Cut
                        | egui::Event::Key { pressed: true, .. }
                        | egui::Event::Ime(_)
                )
            })
        }) {
            self.paint_gui();
        }
    }

    pub(super) fn gui_press(&mut self, button: egui::PointerButton) {
        self.flush_gui_text();
        if let Some(gui) = self.gui.as_mut() {
            let pos = egui::pos2(self.cursor_position.0, self.cursor_position.1);
            let modifiers = gui.modifiers();
            let input = gui.state.egui_input_mut();
            input.events.push(egui::Event::PointerMoved(pos));
            input.events.push(egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            });
            gui.down = Some(button);
            self.rebuild_scene();
        }
    }

    pub(super) fn gui_input(&mut self, event: &WindowEvent) {
        if let (Some(gui), Some(renderer)) = (&mut self.gui, &self.renderer) {
            let _ = gui.state.on_window_event(renderer.window(), event);
            self.rebuild_scene();
        }
    }

    pub(super) fn gui_pointer_captured(&self) -> bool {
        self.gui
            .as_ref()
            .is_some_and(|g| g.down.is_some() || egui::Popup::is_any_open(&g.ctx))
    }

    pub(super) fn gui_window_event(&mut self, event: &WindowEvent) {
        let Some(gui) = &mut self.gui else {
            return;
        };
        match event {
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button,
                ..
            } if gui.down.is_some_and(|b| {
                matches!(
                    (b, button),
                    (egui::PointerButton::Primary, MouseButton::Left)
                        | (egui::PointerButton::Secondary, MouseButton::Right)
                )
            }) =>
            {
                let modifiers = gui.modifiers();
                let input = gui.state.egui_input_mut();
                input.events.push(egui::Event::PointerButton {
                    pos: egui::pos2(self.cursor_position.0, self.cursor_position.1),
                    button: gui.down.take().unwrap(),
                    pressed: false,
                    modifiers,
                });
                self.rebuild_scene();
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. } => {
                self.gui_input(event)
            }
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == ElementState::Released =>
            {
                if let Some(renderer) = &self.renderer {
                    let _ = gui.state.on_window_event(renderer.window(), event);
                }
            }
            WindowEvent::Focused(false) => {
                gui.down = None;
                gui.state
                    .egui_input_mut()
                    .events
                    .push(egui::Event::PointerGone);
                if let Some(renderer) = &self.renderer {
                    let _ = gui.state.on_window_event(renderer.window(), event);
                }
            }
            WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(_)
            | WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(renderer) = &self.renderer {
                    let _ = gui.state.on_window_event(renderer.window(), event);
                }
            }
            _ => {}
        }
    }

    pub(super) fn paint_gui(&mut self) {
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let settings = self.settings.is_some()
            && self.close_confirmation.is_none()
            && self.codex_trust_confirmation.is_none()
            && self.agent_request_detail.is_none();
        let gui = self.gui.get_or_insert_with(|| Gui::new(renderer));
        let window = renderer.window().clone();
        let ctx = gui.ctx.clone();
        let mut input = gui.state.take_egui_input(&window);
        input.focused = self.window_focused;
        input.screen_rect = Some(ERect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(
                self.window_size.width as f32,
                self.window_size.height as f32,
            ),
        ));
        if let Some(viewport) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(self.scale_factor as f32);
        }
        let mut output = ctx.run_ui(input, |ui| {
            let theme = &self.config.theme;
            let style = ui.style_mut();
            style.spacing.item_spacing = egui::vec2(4., 4.);
            style.spacing.interact_size = egui::vec2(8., 16.);
            style.visuals.override_text_color = Some(color(theme_rgba(theme.foreground)));
            style.visuals.selection.bg_fill = color(theme_rgba(theme.selection_background));
            style.visuals.selection.stroke =
                egui::Stroke::new(1.5, color(theme_rgba(theme.active_border)));
            style.visuals.panel_fill = color(theme_rgba(theme.panel_background));
            style.visuals.window_fill = style.visuals.panel_fill;
            let mut chrome = ui.new_child(egui::UiBuilder::new().id_salt("window"));
            if self.keyboard_overlay_active() || self.prompt.is_some() || self.palette_visible {
                chrome.disable();
            }
            self.paint_gui_chrome(&mut chrome);
            let mut editors = ui.new_child(egui::UiBuilder::new().id_salt("editors"));
            if self.keyboard_overlay_active() {
                editors.disable();
            }
            self.paint_gui_editors(&mut editors);
            self.paint_gui_notifications(ui);
            if settings {
                self.paint_settings(ui);
            } else if self.close_confirmation.is_none()
                && self.codex_trust_confirmation.is_none()
                && self.agent_request_detail.is_none()
            {
                self.paint_gui_menus(ui);
            }
        });
        let Some(gui) = self.gui.as_mut() else {
            return;
        };
        gui.repaint = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .and_then(|v| Instant::now().checked_add(v.repaint_delay));
        // wmcterm owns the IME enable flag for both PTY and GUI input.
        gui.state
            .set_allow_ime(output.platform_output.ime.is_some());
        let fallback_cursor = output.platform_output.cursor_icon == egui::CursorIcon::Default;
        gui.state
            .handle_platform_output(&window, std::mem::take(&mut output.platform_output));
        if fallback_cursor && !self.keyboard_overlay_active() {
            self.update_cursor_icon();
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.set_gui(&ctx, output);
        }
    }
}

impl WmctermApplication {
    pub(super) fn gui_key(&mut self, event: &KeyEvent) {
        self.gui_input(&WindowEvent::KeyboardInput {
            device_id: winit::event::DeviceId::dummy(),
            event: event.clone(),
            is_synthetic: false,
        });
    }
    pub(super) fn gui_context(&self) -> Option<egui::Context> {
        self.gui.as_ref().map(|g| g.ctx.clone())
    }
    pub(super) fn gui_clipboard(&mut self) -> Option<String> {
        self.gui.as_mut()?.state.clipboard_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_caret_stays_centered_with_hint_text_and_after_typing() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = egui::Context::default();
            let id = egui::Id::unique("centered-input");
            for value in ["", "gHj", "中文", "a long query that scrolls horizontally"] {
                let mut text = value.to_owned();
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut output = ctx.run_ui(input, |ui| {
                    ui.memory_mut(|m| m.request_focus(id));
                    let out = single_line(&mut text)
                        .id(id)
                        .hint_text("Search")
                        .frame(egui::Frame::NONE)
                        .desired_width(140.)
                        .min_size(egui::vec2(140., 32.))
                        .show(ui);
                    let center = out.galley_pos.y + out.galley.size().y / 2.;
                    assert!(
                        (center - out.response.rect.center().y).abs() <= 1.,
                        "{value} at {scale}"
                    );
                });
                output.textures_delta.clear();
                let ime = output.platform_output.ime.unwrap();
                assert!((ime.cursor_rect.center().y - ime.rect.center().y).abs() <= 1.);
            }
        }
    }

    #[test]
    fn menu_highlight_keeps_text_at_the_same_position() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = egui::Context::default();
            let area = ERect::from_min_size(egui::pos2(20., 20.), egui::vec2(190., 26.));
            let render = |hover: bool, pressed: bool| {
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                if hover {
                    input.events.push(egui::Event::PointerMoved(area.center()));
                }
                if pressed {
                    input.events.push(egui::Event::PointerButton {
                        pos: area.center(),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    });
                }
                let mut out = ctx.run_ui(input, |ui| {
                    menu_style(ui);
                    let r = ui.place(area, menu_button(RichText::new("Copy all"), area.size()));
                    assert_eq!(r.hovered(), hover);
                    assert_eq!(r.is_pointer_button_down_on(), pressed);
                });
                out.textures_delta.clear();
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.pos),
                        _ => None,
                    })
                    .unwrap()
            };
            let idle = render(false, false);
            assert_eq!(render(true, false), idle);
            assert_eq!(render(true, true), idle);
        }
    }

    #[test]
    fn context_labels_share_a_left_edge_regardless_of_width() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for caption in ["Copy", "Close other tabs"] {
                ui.add(menu_button(RichText::new(caption), egui::vec2(190., 26.)));
            }
        });
        out.textures_delta.clear();
        let labels: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.pos.x),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 2);
        assert!(
            (labels[0] - labels[1]).abs() <= 1. && labels[0] < 20.,
            "{labels:?}"
        );
    }
}
