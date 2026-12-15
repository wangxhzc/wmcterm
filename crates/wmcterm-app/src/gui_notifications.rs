//! Notification center, Agent requests and security confirmations.
use super::*;
use crate::gui::{bounds, button, color};
use egui::{Color32, PointerButton, Rect as ERect, RichText, Ui, UiBuilder, vec2};

fn tint(value: ThemeColor) -> Color32 {
    color(theme_rgba(value))
}

fn line(area: ERect, top: f32, height: f32) -> ERect {
    ERect::from_min_size(area.min + vec2(0., top), vec2(area.width().max(1.), height))
}

fn label(ui: &mut Ui, area: ERect, text: impl Into<String>, size: f32, fg: Color32) {
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.shrink_clip_rect(area);
    row.add(
        egui::Label::new(RichText::new(text).size(size).color(fg))
            .selectable(false)
            .truncate(),
    );
}

fn frame(ui: &Ui, rect: ERect, fill: Color32, stroke: Color32) {
    ui.painter().rect(
        rect,
        6.,
        fill,
        egui::Stroke::new(1., stroke),
        egui::StrokeKind::Inside,
    );
}

fn dim(ui: &Ui) {
    let mut area = ui.max_rect();
    area.set_top(40.);
    ui.painter()
        .rect_filled(area, 0., Color32::from_black_alpha(150));
}

fn message(ui: &mut Ui, area: ERect, text: &str, fg: Color32) {
    let mut body = ui.new_child(UiBuilder::new().max_rect(area));
    body.shrink_clip_rect(area);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .min_scrolled_height(1.)
        .max_height(area.height())
        .show(&mut body, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(gui::BODY_SIZE)
                        .line_height(Some(gui::line_height(gui::BODY_SIZE)))
                        .color(fg),
                )
                .wrap()
                .selectable(false),
            );
        });
}

// An explicit scope keeps a press bound to the same target even if another
// request takes its position before the release reaches egui.
fn scoped(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, area: ERect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .scope_id(ui.scope_id().with(id))
            .max_rect(area),
    );
    child.shrink_clip_rect(area);
    child
}

fn request_card(ui: &mut Ui, request: &str, lifecycle: &str, row: usize, rect: ERect) -> Ui {
    scoped(ui, ("request", request, lifecycle, row), rect)
}

fn decision_button(
    ui: &mut Ui,
    rect: ERect,
    caption: &str,
    action: AgentApprovalAction,
    fg: Color32,
    bg: Color32,
) -> bool {
    let mut child = scoped(ui, std::mem::discriminant(&action), rect);
    button(&mut child, rect, caption, fg, bg, None).clicked_by(PointerButton::Primary)
}

enum NotificationAction {
    MarkAll,
    Open(uuid::Uuid),
    Clear(uuid::Uuid),
    Details(String),
    Decide(String, usize, usize, AgentApprovalAction),
}

impl WmctermApplication {
    pub(super) fn paint_gui_notifications(&mut self, ui: &mut Ui) {
        if let Some(confirmation) = &self.codex_trust_confirmation {
            let panel = bounds(self.confirmation_panel());
            let (cancel, proceed, trust) = self.codex_trust_buttons();
            let theme = &self.config.theme;
            let accent = tint(theme.active_border);
            let fg = tint(theme.foreground);
            let bg = tint(theme.hover_background);
            dim(ui);
            let mut dialog = scoped(ui, ("trust", &confirmation.project_root), panel);
            frame(&dialog, panel, tint(theme.panel_background), accent);
            let body = panel.shrink2(vec2(20., 0.));
            label(
                &mut dialog,
                line(body, 14., 24.),
                self.language.codex_project_trust_title(),
                16.,
                accent,
            );
            let mut text = self
                .language
                .codex_project_trust_warning(&confirmation.project_root);
            if let Some(error) = &confirmation.error {
                text.push('\n');
                text.push_str(&self.language.codex_project_trust_error(error));
            }
            message(
                &mut dialog,
                line(body, 42., (cancel.y - panel.top() - 48.).max(1.)),
                &text,
                if confirmation.error.is_some() {
                    tint(theme.error)
                } else {
                    fg
                },
            );
            if button(
                &mut dialog,
                bounds(cancel),
                self.language.cancel(),
                fg,
                bg,
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                self.codex_trust_confirmation = None;
                self.update_navigation_hover();
                self.update_cursor_icon();
                self.rebuild_scene();
            } else if button(
                &mut dialog,
                bounds(proceed),
                self.language.continue_without_trust(),
                fg,
                bg,
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                self.continue_untrusted_codex();
            } else if button(
                &mut dialog,
                bounds(trust),
                self.language.trust_and_launch(),
                tint(theme.background),
                accent,
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                self.trust_and_start_unattended_codex();
            }
            return;
        }
        if let Some(confirmation) = &self.close_confirmation {
            let panel = bounds(self.confirmation_panel());
            let (cancel, confirm) = self.confirmation_buttons();
            let theme = &self.config.theme;
            let danger = tint(theme.error);
            let fg = tint(theme.foreground);
            let target = match &confirmation.target {
                CloseTarget::Surfaces(ids) => egui::Id::unique(("surfaces", ids)),
                CloseTarget::Workspace(id) => egui::Id::unique(("workspace", id)),
                CloseTarget::Application => egui::Id::unique("application"),
                CloseTarget::FullAccess(agent, id, cwd) => {
                    egui::Id::unique(("full_access", agent.name(), id, cwd))
                }
            };
            dim(ui);
            let mut dialog = scoped(ui, ("close", target), panel);
            frame(&dialog, panel, tint(theme.panel_background), danger);
            let body = panel.shrink2(vec2(20., 0.));
            label(
                &mut dialog,
                line(body, 14., 24.),
                &confirmation.title,
                16.,
                danger,
            );
            let mut text = confirmation.message.clone();
            let caption = if let CloseTarget::FullAccess(_, _, cwd) = &confirmation.target {
                text.push('\n');
                text.push_str(&cwd.to_string_lossy());
                self.language.start_full_access()
            } else {
                self.language.close_anyway()
            };
            message(
                &mut dialog,
                line(body, 42., (cancel.y - panel.top() - 48.).max(1.)),
                &text,
                fg,
            );
            if button(
                &mut dialog,
                bounds(cancel),
                self.language.cancel(),
                fg,
                tint(theme.hover_background),
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                self.close_confirmation = None;
                self.update_navigation_hover();
                self.update_cursor_icon();
                self.rebuild_scene();
            } else if button(
                &mut dialog,
                bounds(confirm),
                caption,
                tint(theme.background),
                danger,
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                self.confirm_close();
            }
            return;
        }
        if self.settings.is_some() || self.prompt.is_some() || self.palette_visible {
            return;
        }
        let mut action = None;
        if self.notifications_visible {
            let panel = bounds(self.notification_panel());
            let mut center = scoped(ui, "notifications", panel);
            if self.notification_context_menu.is_some() || self.agent_request_detail.is_some() {
                center.disable();
            }
            let theme = &self.config.theme;
            frame(
                &center,
                panel,
                tint(theme.panel_background),
                tint(theme.active_border),
            );
            let requests = self.pending_agent_request_list();
            if !requests.is_empty() {
                action = self.paint_request_cards(&mut center, &requests);
            }
            action = action.or(self.paint_notification_rows(&mut center, requests.len()));
        }
        if let Some((request_id, scroll)) = self.agent_request_detail.clone() {
            self.paint_request_detail(ui, &request_id, scroll);
            return;
        }
        if self.notification_context_menu.is_some() {
            return;
        }
        match action {
            Some(NotificationAction::MarkAll) => self.mark_all_notifications_read(),
            Some(NotificationAction::Open(id)) => self.focus_notification(id),
            Some(NotificationAction::Clear(id)) => self.clear_notification(id),
            Some(NotificationAction::Details(id)) => {
                self.agent_request_detail = Some((id, 0));
                self.rebuild_scene();
            }
            Some(NotificationAction::Decide(id, row, index, decision)) => {
                self.agent_request_selection = row;
                self.agent_request_action = index;
                self.resolve_agent_request_from_ui(id, decision);
            }
            None => {}
        }
    }

    fn paint_request_cards(
        &self,
        ui: &mut Ui,
        requests: &[AgentInteractionRequest],
    ) -> Option<NotificationAction> {
        let theme = &self.config.theme;
        let range = self.agent_request_range(requests.len());
        let sets = requests[range.clone()]
            .iter()
            .map(agent_approval_actions)
            .collect::<Vec<_>>();
        let counts = sets.iter().map(Vec::len).collect::<Vec<_>>();
        let cards = ui::agent_approval_cards(self.agent_approval_region(requests.len()), &counts);
        let panel = ui.max_rect().shrink2(vec2(18., 0.));
        label(
            ui,
            line(panel, 14., 24.),
            format!(
                "{}  {}/{}",
                self.language.agent_approval(),
                range.start + 1,
                requests.len()
            ),
            14.,
            tint(theme.warning),
        );
        let mut result = None;
        for (offset, card) in cards.iter().enumerate() {
            let row = range.start + offset;
            let request = &requests[row];
            let selected = self.agent_request_selection == row;
            let rect = bounds(card.bounds);
            let mut card_ui =
                request_card(ui, &request.request_id, &request.lifecycle_id, row, rect);
            let content = bounds(card.content);
            let details = card_ui
                .interact(
                    content,
                    card_ui.scope_id().with("details"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if details.clicked_by(PointerButton::Primary) {
                result = Some(NotificationAction::Details(request.request_id.clone()));
            }
            let bg = if selected {
                theme.selection_background
            } else if details.hovered() {
                theme.hover_background
            } else {
                theme.sidebar_background
            };
            card_ui.painter().rect_filled(rect, 4., tint(bg));
            card_ui.painter().rect_filled(
                ERect::from_min_size(rect.min, vec2(3., rect.height())),
                1.,
                tint(theme.warning),
            );
            label(
                &mut card_ui,
                line(content, 0., 20.),
                format!(
                    "{} · {}",
                    self.agent_request_source(request),
                    self.language.details()
                ),
                gui::BODY_SIZE,
                tint(theme.active_border),
            );
            for (index, text) in ui::notification_preview(
                &request.message,
                (content.width() / 7.8) as usize,
                2,
                None,
            )
            .into_iter()
            .enumerate()
            {
                label(
                    &mut card_ui,
                    line(content, 22. + index as f32 * 18., 18.),
                    text,
                    gui::BODY_SIZE,
                    tint(theme.foreground),
                );
            }
            for (index, (&decision, &rect)) in sets[offset].iter().zip(&card.buttons).enumerate() {
                let (fg, bg) = if selected && self.agent_request_action == index {
                    (
                        theme.background,
                        if decision == AgentApprovalAction::Deny {
                            theme.error
                        } else {
                            theme.active_border
                        },
                    )
                } else {
                    (theme.foreground, theme.hover_background)
                };
                if decision_button(
                    &mut card_ui,
                    bounds(rect),
                    agent_approval_action_label(self.language, decision, request),
                    decision,
                    tint(fg),
                    tint(bg),
                ) {
                    result = Some(NotificationAction::Decide(
                        request.request_id.clone(),
                        row,
                        index,
                        decision,
                    ));
                }
            }
        }
        result
    }

    fn paint_notification_rows(
        &self,
        ui: &mut Ui,
        pending_count: usize,
    ) -> Option<NotificationAction> {
        let theme = &self.config.theme;
        let panel = self.notification_list_panel(pending_count);
        let visible = self.notification_range();
        let rows = ui::notification_row_layouts(panel, visible.len());
        let notifications = &self.state.notifications;
        let header = if notifications.is_empty() {
            if self.language.is_chinese() {
                "暂无普通通知"
            } else {
                "No notifications"
            }
            .to_owned()
        } else {
            format!(
                "{}  {}  {}/{}",
                self.language.needs_attention(),
                notifications.iter().filter(|item| !item.read).count(),
                (visible.start + 1).min(notifications.len()),
                notifications.len()
            )
        };
        let mark = bounds(ui::notification_mark_all_read_button(panel));
        let mut heading = line(bounds(panel).shrink2(vec2(18., 0.)), 16., 24.);
        heading.set_right(mark.left() - 6.);
        label(ui, heading, header, 14., tint(theme.foreground));
        let mut mark_ui = scoped(ui, "mark_all_read", mark);
        if !self.has_unread_notifications() {
            mark_ui.disable();
        }
        let mut action = if button(
            &mut mark_ui,
            mark,
            self.language.mark_all_read(),
            tint(theme.foreground),
            tint(theme.hover_background),
            None,
        )
        .clicked_by(PointerButton::Primary)
        {
            Some(NotificationAction::MarkAll)
        } else {
            None
        };
        let now = unix_time_ms();
        for (index, (item, row)) in notifications
            .iter()
            .rev()
            .skip(visible.start)
            .zip(rows)
            .enumerate()
        {
            let absolute = visible.start + index;
            let rect = bounds(row.bounds);
            let mut entry = scoped(ui, ("notification", item.id, absolute), rect);
            let open = entry
                .interact(rect, entry.scope_id().with("open"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let hovered = entry.rect_contains_pointer(rect);
            if hovered || self.notification_selection == absolute {
                entry
                    .painter()
                    .rect_filled(rect, 4., tint(theme.hover_background));
            }
            if !item.read {
                let accent = match item.attention {
                    AttentionState::NeedsInput => theme.warning,
                    AttentionState::Error => theme.error,
                    _ => theme.active_border,
                };
                entry
                    .painter()
                    .rect_filled(bounds(row.accent), 1., tint(accent));
            }
            let content = bounds(row.content);
            let age =
                notification_age_label(now, item.created_at_unix_ms, self.language.is_chinese());
            let width = (ui::display_width(&age) as f32 * 7.2 + 8.).min(content.width() * 0.5);
            let mut title = line(content, 0., 22.);
            title.set_right(content.right() - width - 4.);
            let mut age_area = line(content, 1., 20.);
            age_area.set_left(content.right() - width);
            label(
                &mut entry,
                title,
                &item.title,
                gui::BODY_SIZE,
                tint(theme.foreground),
            );
            label(
                &mut entry,
                age_area,
                age,
                gui::DETAIL_SIZE,
                tint(theme.weak_foreground),
            );
            let scroll = hovered
                .then_some(self.notification_marquee_line)
                .filter(|l| *l > 0);
            for (index, text) in
                ui::notification_preview(&item.body, (content.width() / 7.8) as usize, 2, scroll)
                    .into_iter()
                    .enumerate()
            {
                label(
                    &mut entry,
                    line(content, 26. + index as f32 * 20., 20.),
                    text,
                    gui::BODY_SIZE,
                    tint(theme.muted_foreground),
                );
            }
            if button(
                &mut entry,
                bounds(row.close),
                "×",
                tint(theme.muted_foreground),
                Color32::TRANSPARENT,
                None,
            )
            .clicked_by(PointerButton::Primary)
            {
                action = Some(NotificationAction::Clear(item.id));
            } else if open.clicked_by(PointerButton::Primary) {
                action = Some(NotificationAction::Open(item.id));
            }
        }
        action
    }

    fn paint_request_detail(&mut self, ui: &mut Ui, request_id: &str, scroll: usize) {
        let Ok(Some(request)) = self.pending_agent_requests.get(request_id) else {
            self.agent_request_detail = None;
            self.rebuild_scene();
            return;
        };
        let layout = self.agent_request_detail_layout(&request, scroll);
        let panel = bounds(layout.panel);
        let theme = &self.config.theme;
        let outside = ui.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .press_origin()
                    .or_else(|| i.pointer.interact_pos())
                    .is_some_and(|pos| !panel.contains(pos))
        });
        dim(ui);
        let mut dialog = scoped(ui, ("request_detail", request_id), panel);
        frame(
            &dialog,
            panel,
            tint(theme.panel_background),
            tint(theme.warning),
        );
        let header = line(panel.shrink2(vec2(18., 0.)), 12., 24.);
        let close = ERect::from_min_size(header.right_top() - vec2(24., 0.), vec2(24., 24.));
        if button(
            &mut dialog,
            close,
            "×",
            tint(theme.foreground),
            tint(theme.hover_background),
            None,
        )
        .clicked_by(PointerButton::Primary)
            || outside
        {
            self.agent_request_detail = None;
            self.rebuild_scene();
            return;
        }
        let start = scroll.min(layout.max_scroll);
        let mut counter = header;
        counter.set_right(close.left() - 4.);
        counter.set_left(counter.right() - 120.);
        let mut title = header;
        title.set_right(counter.left() - 4.);
        label(
            &mut dialog,
            title,
            format!(
                "{} · {}",
                self.language.agent_approval(),
                request.kind.as_str()
            ),
            15.,
            tint(theme.warning),
        );
        label(
            &mut dialog,
            counter,
            format!(
                "{}–{} / {}",
                start + 1,
                (start + layout.visible_lines).min(layout.total_lines),
                layout.total_lines
            ),
            gui::DETAIL_SIZE,
            tint(theme.muted_foreground),
        );
        let body = bounds(layout.body);
        dialog.shrink_clip_rect(body);
        let columns = ((body.width() - 18.) / (gui::BODY_SIZE * 0.6))
            .floor()
            .max(1.) as usize;
        let lines = agent_request_detail_lines(&request.message, columns);
        for (index, text) in lines
            .into_iter()
            .skip(start)
            .take(layout.visible_lines)
            .enumerate()
        {
            // Preserve every character in the decision text, including wide glyphs.
            let pos = body.min + vec2(6., 4. + index as f32 * 20.);
            let fg = tint(theme.foreground);
            let mut galley = dialog.painter().layout_no_wrap(
                text.clone(),
                egui::FontId::monospace(gui::BODY_SIZE),
                fg,
            );
            if galley.size().x > body.width() - 18. {
                let size = gui::BODY_SIZE * (body.width() - 18.) / galley.size().x;
                galley = dialog
                    .painter()
                    .layout_no_wrap(text, egui::FontId::monospace(size), fg);
            }
            dialog.painter().galley(pos, galley, fg);
        }
        if let Some((track, thumb)) = layout.scrollbar {
            let hit = bounds(track).expand2(vec2(6., 0.));
            let id = dialog.scope_id().with("scrollbar");
            let bar = dialog.interact(hit, id, egui::Sense::click_and_drag());
            dialog
                .painter()
                .rect_filled(bounds(track), 3., tint(theme.hover_background));
            dialog.painter().rect_filled(
                bounds(thumb),
                3.,
                tint(if bar.hovered() || bar.dragged() {
                    theme.active_border
                } else {
                    theme.muted_foreground
                }),
            );
            if (bar.is_pointer_button_down_on()
                || bar.clicked_by(PointerButton::Primary)
                || bar.drag_stopped())
                && let Some(pointer) = bar.interact_pointer_pos()
            {
                let origin = dialog.input(|i| i.pointer.press_origin().unwrap_or(pointer));
                let grab = dialog.data_mut(|data| {
                    *data.get_temp_mut_or_insert_with(id, || {
                        if (thumb.y..=thumb.y + thumb.height).contains(&origin.y) {
                            origin.y - thumb.y
                        } else {
                            thumb.height / 2.
                        }
                    })
                });
                let next =
                    scrollbar_scroll_for_pointer(track, thumb, layout.max_scroll, pointer.y, grab);
                if next != scroll {
                    self.set_agent_request_detail_scroll(next);
                    self.rebuild_scene();
                }
            }
            if !bar.is_pointer_button_down_on() {
                dialog.data_mut(|data| data.remove::<f32>(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_click_is_bound_to_the_pressed_request_and_decision() {
        use AgentApprovalAction::{AllowOnce, Deny};
        for (request, lifecycle, decision, expected) in [
            ("first", "agent1", AllowOnce, true),
            ("second", "agent1", AllowOnce, false),
            ("first", "agent2", AllowOnce, false),
            ("first", "agent1", Deny, false),
        ] {
            let ctx = egui::Context::default();
            let area = ERect::from_min_size(egui::pos2(10., 10.), vec2(150., 28.));
            let render = |request: &str,
                          lifecycle: &str,
                          decision: AgentApprovalAction,
                          pressed: Option<bool>| {
                let pos = area.center();
                let mut input = egui::RawInput::default();
                input.events.push(egui::Event::PointerMoved(pos));
                if let Some(pressed) = pressed {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut clicked = false;
                let mut output = ctx.run_ui(input, |ui| {
                    let mut card = request_card(ui, request, lifecycle, 0, area);
                    clicked |= decision_button(
                        &mut card,
                        area,
                        "decision",
                        decision,
                        Color32::WHITE,
                        Color32::BLACK,
                    );
                });
                output.textures_delta.clear();
                clicked
            };
            assert!(!render("first", "agent1", AllowOnce, None));
            assert!(!render("first", "agent1", AllowOnce, Some(true)));
            assert_eq!(render(request, lifecycle, decision, Some(false)), expected);
        }
    }
}
