//! Native execution, output and immutable review projections for Project mode.

use super::orchestration_browser::{self as browser, Content, Projection, View};
use super::*;
use std::collections::BTreeMap;

const LINE: f32 = 24.0;

fn show(view: View) -> Action {
    Action::ExecutionControl(browser::Action::Show(view))
}

fn short(input: &str) -> String {
    input.chars().take(12).collect()
}

fn safe(input: &str) -> String {
    input
        .chars()
        .take(600)
        .filter(|ch| !ch.is_control() || *ch == '\t')
        .collect()
}

fn text(value: &Value, field: &str) -> String {
    safe(super::value(value, field))
}

fn line(p: &mut Paint<'_>, area: ui::Bounds, index: usize, text: impl Into<String>) {
    let top = area.y + LINE * index as f32;
    if top + LINE <= area.y + area.height {
        p.text(
            rect(area.x + 6.0, top + 3.0, area.width - 12.0, LINE - 4.0),
            text,
            13.0,
            p.foreground,
        );
    }
}

fn caption(p: &mut Paint<'_>, area: ui::Bounds, title: impl Into<String>) {
    p.fill(rect(area.x, area.y, area.width, LINE), p.chrome);
    p.text(
        rect(area.x + 6.0, area.y + 3.0, area.width - 12.0, LINE - 4.0),
        title,
        13.0,
        p.muted,
    );
}

fn capacity(area: ui::Bounds, row: f32) -> usize {
    (area.height / row).max(0.0) as usize
}

pub(super) fn paint(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    view: Option<&View>,
    projection: Option<&Result<Projection, String>>,
    loading: bool,
) {
    let Some(view) = view else { return };
    let t = |en, zh| browser::label(lang, en, zh);
    let wide = area.width >= 835.0;
    p.text(
        rect(area.x, area.y, area.width - 220.0, 28.0),
        view.title(lang),
        19.0,
        p.foreground,
    );
    p.button(
        rect(area.x + area.width - 95.0, area.y, 95.0, 27.0),
        t("Back", "返回"),
        Action::BrowserBack,
        false,
    );
    if !wide
        && !matches!(
            view,
            View::Agents { .. } | View::ReviewAgents { .. } | View::WorkflowCatalog { .. }
        )
    {
        let label = if p.state.execution_actions {
            t("Content", "内容")
        } else {
            t("Actions", "操作")
        };
        p.button(
            rect(area.x + area.width - 194.0, area.y, 90.0, 27.0),
            label,
            Action::BrowserActions,
            p.state.execution_actions,
        );
    }
    let mut body = rect(area.x, area.y + 37.0, area.width, area.height - 37.0);
    let Some(projection) = projection else {
        if loading {
            line(p, body, 0, t("Loading…", "正在加载…"));
        }
        return;
    };
    let projection = match projection {
        Ok(projection) => projection,
        Err(error) => {
            p.text(
                rect(body.x, body.y, body.width, 85.0),
                error,
                14.0,
                p.warning,
            );
            p.button(
                rect(body.x, body.y + 88.0, 110.0, 28.0),
                t("Refresh", "刷新"),
                show(view.clone()),
                false,
            );
            return;
        }
    };
    if let Some(error) = &projection.operation_error {
        p.text(
            rect(body.x, body.y, body.width, 44.0),
            error,
            13.0,
            p.warning,
        );
        body.y += 48.0;
        body.height = (body.height - 48.0).max(0.0);
    }
    if matches!(
        view,
        View::Agents { .. } | View::ReviewAgents { .. } | View::WorkflowCatalog { .. }
    ) {
        revision_picker(p, lang, body, projection);
        return;
    }
    let content = if wide {
        let width = (body.width * 0.26).clamp(205.0, 280.0);
        let actions = rect(body.x + body.width - width, body.y, width, body.height);
        action_panel(p, lang, actions, view, projection);
        p.fill(
            rect(actions.x - 8.0, actions.y, 1.0, actions.height),
            p.line,
        );
        rect(body.x, body.y, body.width - width - 18.0, body.height)
    } else if p.state.execution_actions {
        action_panel(p, lang, body, view, projection);
        return;
    } else {
        body
    };
    match &projection.content {
        Content::History { task, page } => history(p, lang, content, view, task, page),
        Content::Execution(graph) => graph_view(p, lang, content, view, graph),
        Content::Node { node, gate } => node_view(p, lang, content, node, gate.as_ref()),
        Content::Run {
            run,
            turns,
            transcript,
            requests,
        } => run_view(p, lang, content, run, turns, transcript, requests),
        Content::Snapshot { details, page } => {
            files(p, lang, content, view, details, page, &projection.rows)
        }
        Content::Patch(value) => patch(p, lang, content, view, value),
        Content::Review(review) => review_view(p, lang, content, review),
        Content::Artifact(value) => {
            caption(
                p,
                content,
                format!(
                    "{} · SHA-256 {}",
                    t("Artifact", "工件"),
                    text(value, "sha256")
                ),
            );
            data_rows(
                p,
                rect(
                    content.x,
                    content.y + 28.0,
                    content.width,
                    content.height - 28.0,
                ),
                projection,
            );
        }
        Content::Collection(_) | Content::None | Content::Retry(_) => {
            data_rows(p, content, projection)
        }
    }
}

fn revision_picker(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, projection: &Projection) {
    let t = |en, zh| browser::label(lang, en, zh);
    let entries = projection
        .rows
        .iter()
        .filter(|row| {
            matches!(
                row.action,
                browser::Action::Command { .. } | browser::Action::Prompt(_)
            )
        })
        .collect::<Vec<_>>();
    let head = rect(area.x, area.y, area.width, LINE);
    p.columns(head, &[(t("Available revisions", "可用修订版"), 1.0)], true);
    let capacity = ((area.height - 70.0) / ROW).max(0.0) as usize;
    let visible = ui::scrolled_range(entries.len(), p.state.execution_scroll, capacity);
    if entries.is_empty() {
        line(
            p,
            area,
            2,
            t("No eligible revisions", "没有符合条件的修订版"),
        );
    }
    for (i, row) in entries[visible].iter().enumerate() {
        let cell = rect(
            area.x,
            area.y + LINE + i as f32 * ROW,
            area.width,
            ROW - 2.0,
        );
        p.button(
            cell,
            &row.title,
            Action::ExecutionControl(row.action.clone()),
            false,
        );
    }
    let nav = projection.rows.iter().filter(|row| {
        matches!(
            row.action,
            browser::Action::Show(View::WorkflowCatalog { page: Some(_), .. })
        )
    });
    for row in nav {
        p.button(
            rect(
                area.x,
                area.y + area.height - 29.0,
                area.width.min(220.0),
                27.0,
            ),
            &row.title,
            Action::ExecutionControl(row.action.clone()),
            false,
        );
    }
}

fn action_panel(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    view: &View,
    projection: &Projection,
) {
    let t = |en, zh| browser::label(lang, en, zh);
    caption(p, area, t("Actions and navigation", "操作与导航"));
    let rows = projection
        .rows
        .iter()
        .filter(|row| {
            !matches!(
                (&projection.content, &row.action),
                (_, browser::Action::None)
                    | (
                        Content::Execution(_),
                        browser::Action::Show(View::WorkflowNode { .. })
                    )
                    | (
                        Content::Snapshot { .. },
                        browser::Action::Show(View::Patch { .. })
                    )
            )
        })
        .collect::<Vec<_>>();
    let visible = ui::scrolled_range(
        rows.len(),
        p.state.action_scroll,
        capacity(rect(area.x, area.y, area.width, area.height - 34.0), 29.0),
    );
    for (index, row) in rows[visible].iter().enumerate() {
        p.button(
            rect(
                area.x,
                area.y + 30.0 + index as f32 * 29.0,
                area.width,
                27.0,
            ),
            &row.title,
            Action::ExecutionControl(row.action.clone()),
            false,
        );
    }
    if matches!(view, View::History { .. }) && rows.is_empty() {
        line(p, area, 2, t("No available actions", "暂无可用操作"));
    }
}

fn data_rows(p: &mut Paint<'_>, area: ui::Bounds, projection: &Projection) {
    let rows = projection
        .rows
        .iter()
        .filter(|row| {
            matches!(row.action, browser::Action::None)
                || matches!(projection.content, Content::Collection(_))
                    && matches!(
                        row.action,
                        browser::Action::Show(View::Diff { .. } | View::Review { .. })
                    )
        })
        .collect::<Vec<_>>();
    let visible = ui::scrolled_range(rows.len(), p.state.execution_scroll, capacity(area, LINE));
    for (index, row) in rows[visible].iter().enumerate() {
        if matches!(row.action, browser::Action::None) {
            line(p, area, index, &row.title);
        } else {
            p.button(
                rect(area.x, area.y + index as f32 * LINE, area.width, LINE - 2.0),
                &row.title,
                Action::ExecutionControl(row.action.clone()),
                false,
            );
        }
    }
}

fn history(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    view: &View,
    task: &Value,
    page: &Value,
) {
    let View::History {
        project,
        task: task_id,
        state,
        before,
        previous,
    } = view
    else {
        return;
    };
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {}",
            text(task, "title"),
            state_text(lang, value(task, "state"))
        ),
    );
    let route = |state, before, previous| View::History {
        project: project.clone(),
        task: task_id.clone(),
        state,
        before,
        previous,
    };
    let next_state = state.map_or(Some(browser::HISTORY_STATES[0]), |current| {
        browser::HISTORY_STATES
            .iter()
            .position(|state| *state == current)
            .and_then(|position| browser::HISTORY_STATES.get(position + 1).copied())
    });
    let filter = state.map_or(t("All execution states", "全部执行状态"), |state| {
        state_text(lang, state)
    });
    p.button(
        rect(area.x, area.y + 30.0, 175.0, 28.0),
        filter,
        show(route(next_state, None, Vec::new())),
        state.is_some(),
    );
    let table = rect(area.x, area.y + 67.0, area.width, area.height - 101.0);
    p.fill(rect(table.x, table.y, table.width, LINE), p.chrome);
    p.columns(
        rect(table.x, table.y, table.width, LINE),
        &[
            (t("Batch", "批次"), 0.16),
            (t("State", "状态"), 0.26),
            ("Base OID", 0.30),
            (t("Parent", "来源批次"), 0.28),
        ],
        true,
    );
    let rows = items(page);
    let mut previous = previous.clone();
    if let Some(cursor) = previous.pop() {
        p.button(
            rect(area.x, area.y + area.height - 28.0, 96.0, 27.0),
            t("Previous", "上一页"),
            show(route(*state, cursor, previous)),
            false,
        );
    }
    if let Some(cursor) = page["next_before"].as_i64() {
        let View::History { previous, .. } = view else {
            unreachable!()
        };
        let mut previous = previous.clone();
        if previous.len() == 128 {
            previous.remove(0);
        }
        previous.push(*before);
        p.button(
            rect(area.x + 104.0, area.y + area.height - 28.0, 96.0, 27.0),
            t("Next page", "下一页"),
            show(route(*state, Some(cursor), previous)),
            false,
        );
    }
    if rows.is_empty() {
        line(
            p,
            table,
            1,
            t("No matching executions", "没有匹配的执行批次"),
        );
    }
    let visible = ui::scrolled_range(
        rows.len(),
        p.state.execution_scroll,
        capacity(table, LINE).saturating_sub(1),
    );
    for (index, entry) in rows[visible].iter().enumerate() {
        let bounds = rect(
            table.x,
            table.y + (index + 1) as f32 * LINE,
            table.width,
            LINE,
        );
        let batch = format!("#{}", entry["execution_no"]);
        p.columns(
            bounds,
            &[
                (&batch, 0.16),
                (state_text(lang, value(entry, "state")), 0.26),
                (&short(value(entry, "base_oid")), 0.30),
                (&short(value(entry, "parent_execution_id")), 0.28),
            ],
            false,
        );
        p.fill(
            rect(bounds.x, bounds.y + LINE - 1.0, bounds.width, 1.0),
            p.line,
        );
        p.hits.push((
            bounds,
            show(View::WorkflowDag {
                task: task_id.clone(),
                execution: value(entry, "id").into(),
            }),
        ));
    }
}

pub(super) fn levels(graph: &Value) -> BTreeMap<&str, usize> {
    let nodes = graph["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let edges = graph["edges"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut depth = BTreeMap::new();
    for _ in 0..=nodes.len().min(64) {
        let before = depth.len();
        for node in nodes.iter().take(64) {
            let Some(id) = string(node, "id") else {
                continue;
            };
            if depth.contains_key(id) {
                continue;
            }
            let parents = edges
                .iter()
                .filter(|edge| edge["child_id"] == id)
                .map(|edge| {
                    string(edge, "parent_id").and_then(|parent| depth.get(parent).copied())
                });
            if let Some(list) = parents.collect::<Option<Vec<usize>>>() {
                depth.insert(id, list.into_iter().max().map_or(0, |level| level + 1));
            }
        }
        if depth.len() == before {
            break;
        }
    }
    depth
}

fn graph_view(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, view: &View, graph: &Value) {
    let View::WorkflowDag { execution, task } = view else {
        return;
    };
    let t = |en, zh| browser::label(lang, en, zh);
    let name = text(&graph["current_task"], "title");
    caption(
        p,
        area,
        format!(
            "{name} · #{} · {}",
            graph["execution_no"],
            state_text(lang, value(graph, "state"))
        ),
    );
    line(
        p,
        area,
        1,
        format!(
            "Base {}   ·   {}",
            short(value(graph, "base_oid")),
            text(graph, "primary_worktree_id")
        ),
    );
    let retry = graph["workflow"] == true
        && graph["current_task"]["execution_id"] == graph["id"]
        && matches!(graph["state"].as_str(), Some("failed" | "cancelled"));
    if retry {
        p.button(
            rect(area.x, area.y + 50.0, 215.0_f32.min(area.width), 27.0),
            t("Preview selected retry", "预览所选节点重跑"),
            Action::RetryNodes,
            false,
        );
    }
    let table = rect(
        area.x,
        area.y + if retry { 83.0 } else { 56.0 },
        area.width,
        area.height - if retry { 83.0 } else { 56.0 },
    );
    caption(p, table, t("Nodes and dependencies", "节点与依赖"));
    let Some(nodes) = graph["nodes"].as_array() else {
        return;
    };
    let depths = levels(graph);
    let names = nodes
        .iter()
        .filter_map(|node| Some((string(node, "id")?, string(node, "key")?)))
        .collect::<BTreeMap<_, _>>();
    let mut ordered = nodes.iter().take(64).collect::<Vec<_>>();
    ordered.sort_by_key(|node| {
        (
            depths.get(value(node, "id")).copied().unwrap_or(usize::MAX),
            value(node, "key"),
        )
    });
    let visible = ui::scrolled_range(
        ordered.len(),
        p.state.execution_scroll,
        capacity(table, 36.0).saturating_sub(1),
    );
    for (index, node) in ordered[visible].iter().enumerate() {
        let id = value(node, "id");
        let depth = depths.get(id).copied().unwrap_or(0).min(8);
        let y = table.y + 29.0 + index as f32 * 36.0;
        let inset = depth as f32 * 13.0;
        p.fill(rect(table.x, y, table.width, 34.0), p.panel);
        p.fill(rect(table.x + inset, y + 4.0, 2.0, 26.0), p.active);
        let parents = graph["edges"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|edge| edge["child_id"] == id)
            .filter_map(|edge| names.get(value(edge, "parent_id")).copied())
            .collect::<Vec<_>>()
            .join(", ");
        let title = format!(
            "{} · {}   {}",
            text(node, "key"),
            state_text(lang, value(node, "state")),
            if parents.is_empty() {
                String::new()
            } else {
                format!("← {parents}")
            }
        );
        p.text(
            rect(
                table.x + inset + 8.0,
                y + 7.0,
                table.width - inset - if retry { 62.0 } else { 9.0 },
                23.0,
            ),
            title,
            13.0,
            p.foreground,
        );
        p.hits.push((
            rect(table.x, y, table.width, 34.0),
            show(View::WorkflowNode {
                execution: execution.clone(),
                task: task.clone(),
                id: id.into(),
            }),
        ));
        if retry {
            let selected = p.state.retry_nodes.iter().any(|item| item == id);
            p.button(
                rect(table.x + table.width - 37.0, y + 3.0, 33.0, 27.0),
                if selected { "✓" } else { "+" },
                Action::ToggleRetryNode(id.into()),
                selected,
            );
        }
    }
}

fn node_view(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    node: &Value,
    gate: Option<&Value>,
) {
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {}",
            text(node, "key"),
            state_text(lang, value(node, "state"))
        ),
    );
    line(
        p,
        area,
        1,
        format!("{} · {}", t("Node ID", "节点 ID"), text(node, "id")),
    );
    line(
        p,
        area,
        2,
        format!(
            "{} · {}",
            t("Worktree", "工作树"),
            text(node, "worktree_id")
        ),
    );
    if let Some(gate) = gate {
        let panel = rect(area.x, area.y + 80.0, area.width, area.height - 80.0);
        caption(
            p,
            panel,
            t("Human Gate · candidate evidence", "人工门 · 候选证据"),
        );
        line(
            p,
            panel,
            1,
            format!("{} · {}", t("Gate state", "门状态"), text(gate, "state")),
        );
        line(
            p,
            panel,
            2,
            format!(
                "{} · {}",
                t("Snapshot", "快照"),
                text(&gate["review"], "snapshot_id")
            ),
        );
        line(
            p,
            panel,
            3,
            format!("{} · {}", t("Review", "审查"), text(&gate["review"], "id")),
        );
        line(
            p,
            panel,
            4,
            format!(
                "{} · {}",
                t("Review revision", "审查修订"),
                gate["review"]["revision"]
            ),
        );
        if gate["revoked"] == true {
            line(
                p,
                panel,
                5,
                t("Candidate approval revoked", "候选批准已撤销"),
            );
        }
    } else {
        let panel = rect(area.x, area.y + 80.0, area.width, area.height - 80.0);
        caption(p, panel, t("Node result", "节点结果"));
        let output = serde_json::to_string_pretty(&node["result"]).unwrap_or_default();
        let lines = output.lines().take(100).collect::<Vec<_>>();
        let visible = ui::scrolled_range(
            lines.len(),
            p.state.execution_scroll,
            capacity(panel, LINE).saturating_sub(1),
        );
        for (index, row) in lines[visible].iter().enumerate() {
            line(p, panel, index + 1, safe(row));
        }
    }
}

fn run_view(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    run: &Value,
    turns: &Value,
    transcript: &Value,
    requests: &Value,
) {
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {} · #{}",
            t("Run", "运行"),
            text(run, "state"),
            run["generation"]
        ),
    );
    line(
        p,
        area,
        1,
        format!("{} · {}", t("Session", "会话"), text(run, "session_id")),
    );
    line(
        p,
        area,
        2,
        format!("{} · {}", t("Reason", "原因"), text(run, "reason_code")),
    );
    let mut entries = Vec::new();
    for request in items(requests)
        .iter()
        .filter(|row| row["state"] == "pending")
    {
        entries.push(format!(
            "{} · {} · {}",
            t("Pending request", "待处理请求"),
            short(value(request, "id")),
            text(request, "method"),
        ));
        let summary = &request["summary"];
        if summary["scope"] == "workspace_read" {
            entries.push(
                t(
                    "Read access to this Worktree for one Turn",
                    "允许在本轮读取当前工作树",
                )
                .into(),
            );
        }
        for question in summary["questions"].as_array().into_iter().flatten() {
            entries.push(text(question, "question"));
        }
    }
    entries.extend(items(turns).iter().map(|turn| {
        format!(
            "{} {} · {} · {} Token",
            t("Turn", "轮次"),
            short(value(turn, "id")),
            text(turn, "state"),
            turn["usage"]["total_tokens"]
        )
    }));
    if transcript["output_pruned_through_seq"]
        .as_i64()
        .is_some_and(|num| num > 0)
    {
        entries.push(format!(
            "{} {}",
            t("Retained after event", "保留自事件"),
            transcript["output_pruned_through_seq"]
        ));
    }
    for row in items(transcript) {
        let event = &row["item"];
        if let Some(tool) = string(event, "tool") {
            entries.push(format!(
                "{} · {} · {}{}",
                t("Tool", "工具"),
                safe(tool),
                text(event, "status"),
                event["exit_code"]
                    .as_i64()
                    .map_or_else(String::new, |code| format!(
                        " · {} {code}",
                        t("Exit", "退出码")
                    )),
            ));
        }
        if let Some(delta) = string(event, "delta") {
            entries.extend(delta.lines().take(16).map(safe));
        }
    }
    let panel = rect(area.x, area.y + 76.0, area.width, area.height - 76.0);
    caption(
        p,
        panel,
        t("Requests, Turns and Transcript", "请求、轮次与 Transcript"),
    );
    if entries.is_empty() {
        line(p, panel, 1, t("No output on this page", "本页暂无输出"));
    }
    let visible = ui::scrolled_range(
        entries.len(),
        p.state.execution_scroll,
        capacity(panel, LINE).saturating_sub(1),
    );
    for (index, row) in entries[visible].iter().enumerate() {
        line(p, panel, index + 1, row);
    }
}

fn files(
    p: &mut Paint<'_>,
    lang: Language,
    area: ui::Bounds,
    view: &View,
    details: &Value,
    page: &Value,
    rows: &[browser::Row],
) {
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {} · {}",
            t("Snapshot", "快照"),
            short(value(details, "id")),
            if details["superseded"] == true {
                t("Superseded", "已过时")
            } else {
                value(details, "status")
            }
        ),
    );
    let View::Diff {
        snapshot,
        execution,
        task,
        directory,
        ..
    } = view
    else {
        return;
    };
    let included = page["files"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| items(page));
    let entries = rows
        .iter()
        .filter(|row| {
            matches!(&row.action, browser::Action::Show(View::Patch { .. }))
                || matches!(&row.action,
            browser::Action::Show(View::Diff{directory:other,..}) if other != directory)
        })
        .collect::<Vec<_>>();
    let visible = ui::scrolled_range(
        entries.len(),
        p.state.execution_scroll,
        capacity(area, LINE).saturating_sub(2),
    );
    for (index, row) in entries[visible].iter().enumerate() {
        p.button(
            rect(
                area.x,
                area.y + 29.0 + index as f32 * LINE,
                area.width,
                LINE - 2.0,
            ),
            &row.title,
            Action::ExecutionControl(row.action.clone()),
            false,
        );
    }
    if entries.is_empty() {
        if let Some(entry) = included.first()
            && let Some(id) = entry["file_id"].as_i64()
        {
            p.button(
                rect(area.x, area.y + 29.0, area.width, LINE),
                value(entry, "path"),
                show(View::Patch {
                    snapshot: snapshot.clone(),
                    execution: execution.clone(),
                    task: task.clone(),
                    file: id,
                    offset: 0,
                    split: false,
                    directory: directory.clone(),
                }),
                false,
            );
        } else {
            line(p, area, 2, t("No displayable files", "暂无可展示文件"));
        }
    }
}

fn patch(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, view: &View, data: &Value) {
    let View::Patch {
        snapshot,
        file,
        split,
        ..
    } = view
    else {
        return;
    };
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {} · #{}",
            if *split {
                t("Side by side", "并排差异")
            } else {
                t("Unified diff", "统一差异")
            },
            short(snapshot),
            file
        ),
    );
    if data["binary"] == true || data["truncated"] == true {
        line(
            p,
            area,
            1,
            if data["binary"] == true {
                t("Binary file", "二进制文件")
            } else {
                t("Diff truncated", "差异已截断")
            },
        );
    }
    let Some(lines) = data["lines"].as_array() else {
        return;
    };
    let table = rect(area.x, area.y + 46.0, area.width, area.height - 46.0);
    let visible = ui::scrolled_range(lines.len(), p.state.execution_scroll, capacity(table, LINE));
    for (index, item) in lines[visible].iter().enumerate() {
        let y = table.y + index as f32 * LINE;
        let code = safe(value(item, "text")).replace('\t', "    ");
        let old = item["old_line"].as_i64();
        let new = item["new_line"].as_i64();
        let marker = |number: Option<i64>| number.map_or(String::new(), |num| num.to_string());
        let color = match value(item, "kind") {
            "added" => [117, 201, 154, 255],
            "deleted" => [237, 140, 140, 255],
            _ => p.foreground,
        };
        let mut column = |bounds: ui::Bounds,
                          old_column: bool,
                          a: Option<i64>,
                          b: Option<i64>,
                          body: &str| {
            let prefix = if *split {
                format!("{:>4}", marker(a.or(b)))
            } else {
                format!("{:>4} {:>4}", marker(a), marker(b))
            };
            p.fill(bounds, if index % 2 == 0 { p.chrome } else { p.base });
            p.text(
                rect(
                    bounds.x + 5.0,
                    bounds.y + 3.0,
                    bounds.width - 10.0,
                    LINE - 4.0,
                ),
                format!("{prefix}  {body}"),
                13.0,
                color,
            );
            if let Some(line) = b.or(a) {
                p.hits.push((bounds,Action::ExecutionControl(browser::Action::Prompt(browser::Prompt::DiffComment {
                    params:json!({"snapshot_id":snapshot,"file_id":file,"side":if old_column || b.is_none(){"old"}else{"new"},"line":line}),
                    view:view.clone(),editing:false,
                }))));
            }
        };
        if *split {
            let half = table.width * 0.5;
            column(
                rect(table.x, y, half - 1.0, LINE - 1.0),
                true,
                old,
                None,
                if old.is_some() { &code } else { "" },
            );
            column(
                rect(table.x + half, y, half, LINE - 1.0),
                false,
                None,
                new,
                if new.is_some() { &code } else { "" },
            );
        } else {
            column(
                rect(table.x, y, table.width, LINE - 1.0),
                new.is_none(),
                old,
                new,
                &code,
            );
        }
    }
}

fn review_view(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, review: &Value) {
    let t = |en, zh| browser::label(lang, en, zh);
    caption(
        p,
        area,
        format!(
            "{} · {}",
            t("Review evidence", "审查证据"),
            text(review, "state")
        ),
    );
    line(
        p,
        area,
        1,
        format!(
            "{} · {}",
            t("Snapshot", "快照"),
            text(review, "snapshot_id")
        ),
    );
    line(
        p,
        area,
        2,
        format!("{} · {}", t("Review ID", "审查 ID"), text(review, "id")),
    );
    let mut list = review["decisions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            format!(
                "{} · {} · {}",
                text(entry, "decision"),
                text(entry, "state"),
                text(entry, "note")
            )
        })
        .collect::<Vec<_>>();
    for finding in review["result"]["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .take(30)
    {
        list.push(format!(
            "P{} · {} · {}:{}",
            finding["severity"],
            text(finding, "title"),
            text(finding, "path"),
            finding["start_line"]
        ));
        list.push(text(finding, "description"));
    }
    if let Some(raw) = string(&review["result"], "untrusted_text").filter(|raw| !raw.is_empty()) {
        list.push(t("Provider text · unverified", "Provider 原文 · 未核验").into());
        list.extend(raw.lines().take(100).map(safe));
    }
    let panel = rect(area.x, area.y + 79.0, area.width, area.height - 79.0);
    caption(p, panel, t("Decisions and findings", "决定与审查发现"));
    let visible = ui::scrolled_range(
        list.len(),
        p.state.execution_scroll,
        capacity(panel, LINE).saturating_sub(1),
    );
    for (index, row) in list[visible].iter().enumerate() {
        line(p, panel, index + 1, row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m3_dependency_layout_uses_node_ids_independent_of_input_order() {
        let graph = json!({
            "nodes": [
                {"id":"final","key":"same"}, {"id":"b","key":"same"},
                {"id":"root","key":"root"}, {"id":"a","key":"same"}
            ],
            "edges": [
                {"parent_id":"a","child_id":"final"},
                {"parent_id":"b","child_id":"final"},
                {"parent_id":"root","child_id":"a"},
                {"parent_id":"root","child_id":"b"}
            ],
        });
        let depth = levels(&graph);
        assert_eq!(
            depth,
            BTreeMap::from([("a", 1), ("b", 1), ("final", 2), ("root", 0)])
        );
    }
}
