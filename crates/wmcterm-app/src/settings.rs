//! Native preferences. Edit a draft, then patch only the changed TOML scalars.
use super::*;
use std::fs;
use std::io::Write;
use ui::Bounds;
use wmcterm_config::UiLanguage;

const TABS: [(&str, &str); 5] = [
    ("General", "常规"),
    ("Appearance", "外观"),
    ("Layout", "布局"),
    ("Terminal", "终端"),
    ("Alerts", "通知"),
];

#[derive(Clone, Copy)]
enum Control {
    Tab(usize),
    Change(usize, i32),
    Reset,
    Edit,
    Cancel,
    Save,
}

pub(super) struct Panel {
    original: String,
    initial: Config,
    draft: Config,
    tab: usize,
    row: usize,
    pub(super) error: Option<String>,
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

fn save(path: &Path, original: &str, initial: &Config, draft: &Config) -> Result<()> {
    let mut doc = original.parse::<toml_edit::DocumentMut>()?;
    let before = toml::Value::try_from(initial)?;
    let after = toml::Value::try_from(draft)?;
    for (section, table) in after.as_table().context("expected a configuration table")? {
        for (key, value) in table.as_table().context("expected a section")? {
            if before[section].get(key) == Some(value) {
                continue;
            }
            let mut replacement = value.to_string().parse::<toml_edit::Value>()?;
            if !doc.contains_key(section) {
                doc[section] = toml_edit::table();
            }
            let fields = doc[section]
                .as_table_like_mut()
                .context("expected a section")?;
            if let Some(old) = fields.get(key).and_then(|item| item.as_value()) {
                *replacement.decor_mut() = old.decor().clone();
            }
            fields.insert(key, toml_edit::Item::Value(replacement));
        }
    }
    let text = doc.to_string();
    wmcterm_config::parse_config(&text, path)?;
    if text == original {
        return Ok(());
    }
    let target = if path.is_symlink() {
        path.canonicalize()?
    } else {
        path.to_owned()
    };
    fs::create_dir_all(target.parent().context("missing config directory")?)?;
    let tmp = target.with_extension(uuid::Uuid::new_v4().to_string());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(text.as_bytes())?;
        if let Ok(metadata) = target.metadata() {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        drop(file);
        anyhow::ensure!(
            read(path)? == original,
            "config.toml changed, reopen settings / 配置已变化，请重新打开设置"
        );
        fs::rename(&tmp, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn cycle<T: PartialEq + Copy>(current: T, options: &[T], step: i32) -> T {
    let n = options.len() as i32;
    let index = options
        .iter()
        .position(|x| *x == current)
        .map_or(0, |i| (i as i32 + step).rem_euclid(n));
    options[index as usize]
}

impl Panel {
    fn new(path: &Path) -> Result<Self> {
        let original = read(path)?;
        let initial = wmcterm_config::parse_config(&original, path)?;
        Ok(Self {
            original,
            draft: initial.clone(),
            initial,
            tab: 0,
            row: 0,
            error: None,
        })
    }

    fn adjust(&mut self, step: i32) {
        let c = &mut self.draft;
        let terminal = &mut c.terminal;
        match (self.tab, self.row) {
            (0, 0) => {
                c.ui.language = cycle(
                    c.ui.language,
                    &[
                        UiLanguage::Auto,
                        UiLanguage::SimplifiedChinese,
                        UiLanguage::English,
                    ],
                    step,
                )
            }
            (0, 1) => c.workspace.inherit_cwd ^= true,
            (0, 2) => c.ui.legacy_shortcuts ^= true,
            (0, 3) => c.window.decorations ^= true,
            (1, 0) => terminal.font_size = (terminal.font_size + step as f32).clamp(8., 40.),
            (1, 1) => {
                c.window.opacity =
                    ((c.window.opacity * 100.).round() + step as f32 * 5.).clamp(5., 100.) / 100.
            }
            (1, 2) => {
                c.theme.background = cycle(
                    c.theme.background,
                    &[
                        ThemeConfig::default().background,
                        ThemeColor::rgb(13, 17, 23),
                        ThemeColor::rgb(26, 27, 38),
                        ThemeColor::rgb(0, 0, 0),
                    ],
                    step,
                )
            }
            (1, 3) => {
                c.theme.active_border = cycle(
                    c.theme.active_border,
                    &[
                        ThemeConfig::default().active_border,
                        ThemeColor::rgb(96, 206, 174),
                        ThemeColor::rgb(212, 164, 94),
                        ThemeColor::rgb(188, 154, 237),
                    ],
                    step,
                )
            }
            (2, 0) => {
                c.sidebar.position = if c.sidebar.position == "left" {
                    "right"
                } else {
                    "left"
                }
                .into()
            }
            (2, 1) => {
                c.sidebar.width = (i32::from(c.sidebar.width) + step * 10).clamp(160, 1200) as u16
            }
            (2, 2) => c.navigation.visible ^= true,
            (2, 3) => {
                c.navigation.position = cycle(
                    c.navigation.position,
                    &[NavigationPosition::Top, NavigationPosition::Bottom],
                    step,
                )
            }
            (3, 0) => {
                terminal.scrollback = cycle(
                    terminal.scrollback,
                    &[
                        8_000_000,
                        32_000_000,
                        64_000_000,
                        128_000_000,
                        256_000_000,
                        512_000_000,
                    ],
                    step,
                )
            }
            (3, 1) => {
                terminal.scrollback_lines = cycle(
                    terminal.scrollback_lines,
                    &[1000, 10000, 50000, 100000, 200000, 500000],
                    step,
                )
            }
            (3, 2) => {
                terminal.bell_notifications = cycle(
                    terminal.bell_notifications,
                    &[
                        BellNotificationMode::Never,
                        BellNotificationMode::Background,
                        BellNotificationMode::Always,
                    ],
                    step,
                )
            }
            (3, 3) => {
                terminal.bell_debounce_ms = cycle(
                    terminal.bell_debounce_ms,
                    &[0, 250, 500, 1000, 2000, 5000],
                    step,
                )
            }
            (4, 0) => c.agent.notifications ^= true,
            (4, 1) => {
                c.notifications.retention_days =
                    cycle(c.notifications.retention_days, &[1, 3, 7, 14, 30, 90], step)
            }
            _ => {}
        }
    }

    fn rows(&self, lang: Language) -> Vec<(&'static str, String)> {
        let t = |en, zh| label(lang, en, zh);
        let toggle = |on| String::from(if on { t("On", "开") } else { t("Off", "关") });
        let c = &self.draft;
        let term = &c.terminal;
        match self.tab {
            0 => vec![
                (
                    t("Language", "界面语言"),
                    match c.ui.language {
                        UiLanguage::Auto => t("System", "跟随系统"),
                        UiLanguage::English => "English",
                        UiLanguage::SimplifiedChinese => "简体中文",
                    }
                    .into(),
                ),
                (
                    t("Inherit working directory", "继承工作区目录"),
                    toggle(c.workspace.inherit_cwd),
                ),
                (
                    t("Built-in shortcuts", "内置快捷键"),
                    toggle(c.ui.legacy_shortcuts),
                ),
                (
                    t("Native window decorations", "系统窗口装饰"),
                    toggle(c.window.decorations),
                ),
            ],
            1 => vec![
                (
                    t("Terminal font size", "终端字号"),
                    term.font_size.to_string(),
                ),
                (
                    t("Window opacity", "窗口不透明度"),
                    format!("{:.0}%", c.window.opacity * 100.),
                ),
                (t("Background", "终端背景"), c.theme.background.to_string()),
                (
                    t("Active border", "活动边框"),
                    c.theme.active_border.to_string(),
                ),
            ],
            2 => vec![
                (
                    t("Workspace sidebar", "工作区侧栏位置"),
                    if c.sidebar.position == "left" {
                        t("Left", "左侧")
                    } else {
                        t("Right", "右侧")
                    }
                    .into(),
                ),
                (
                    t("Sidebar width", "侧栏宽度"),
                    format!("{} px", c.sidebar.width),
                ),
                (
                    t("Workspace navigation", "工作区导航栏"),
                    toggle(c.navigation.visible),
                ),
                (
                    t("Navigation position", "导航栏位置"),
                    if c.navigation.position == NavigationPosition::Top {
                        t("Top", "顶部")
                    } else {
                        t("Bottom", "底部")
                    }
                    .into(),
                ),
            ],
            3 => vec![
                (
                    t("History size", "历史容量"),
                    format!("{} MB", term.scrollback as f64 / 1_000_000.),
                ),
                (
                    t("History lines", "历史行数"),
                    term.scrollback_lines.to_string(),
                ),
                (
                    t("Bell notifications", "终端响铃提醒"),
                    match term.bell_notifications {
                        BellNotificationMode::Never => t("Never", "关闭"),
                        BellNotificationMode::Background => t("Background", "后台"),
                        BellNotificationMode::Always => t("Always", "始终"),
                    }
                    .into(),
                ),
                (
                    t("Bell debounce", "响铃防抖"),
                    format!("{} ms", term.bell_debounce_ms),
                ),
            ],
            _ => vec![
                (
                    t("Desktop notifications", "桌面通知"),
                    toggle(c.agent.notifications),
                ),
                (
                    t("Retention in days", "通知保留天数"),
                    c.notifications.retention_days.to_string(),
                ),
            ],
        }
    }

    fn reset_tab(&mut self) {
        let c = &mut self.draft;
        let defaults = Config::default();
        match self.tab {
            0 => {
                c.ui = defaults.ui;
                c.workspace.inherit_cwd = defaults.workspace.inherit_cwd;
                c.window.decorations = defaults.window.decorations;
            }
            1 => {
                c.terminal.font_size = defaults.terminal.font_size;
                c.window.opacity = defaults.window.opacity;
                c.theme.background = defaults.theme.background;
                c.theme.active_border = defaults.theme.active_border;
            }
            2 => {
                c.sidebar = defaults.sidebar;
                c.navigation.visible = defaults.navigation.visible;
                c.navigation.position = defaults.navigation.position;
            }
            3 => {
                c.terminal.scrollback = defaults.terminal.scrollback;
                c.terminal.scrollback_lines = defaults.terminal.scrollback_lines;
                c.terminal.bell_notifications = defaults.terminal.bell_notifications;
                c.terminal.bell_debounce_ms = defaults.terminal.bell_debounce_ms;
            }
            _ => {
                c.agent = defaults.agent;
                c.notifications = defaults.notifications;
            }
        }
    }
}

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds {
    Bounds {
        x,
        y,
        width,
        height,
    }
}

struct Preferences<'a> {
    ui: &'a mut egui::Ui,
    action: Option<Control>,
    theme: &'a ThemeConfig,
}

impl Preferences<'_> {
    fn fill(&self, area: Bounds, color: ThemeColor) {
        self.ui
            .painter()
            .rect_filled(gui::bounds(area), 3., gui::color(theme_rgba(color)));
    }
    fn label(&mut self, area: Bounds, label: &str, size: f32, color: ThemeColor, center: bool) {
        let area = gui::bounds(area).shrink2(egui::vec2(4., 0.));
        let label = egui::Label::new(
            egui::RichText::new(label)
                .size(size)
                .color(gui::color(theme_rgba(color))),
        )
        .halign(if center {
            egui::Align::Center
        } else {
            egui::Align::LEFT
        })
        .truncate();
        let layout = if center {
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight)
        } else {
            egui::Layout::left_to_right(egui::Align::Center)
        };
        let mut row = self
            .ui
            .new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
        row.shrink_clip_rect(area);
        row.add(label);
    }
    fn button(&mut self, area: Bounds, label: &str, control: Control, active: bool) {
        let t = self.theme;
        let fill = if active {
            t.selection_background
        } else {
            t.hover_background
        };
        if gui::button(
            self.ui,
            gui::bounds(area),
            label,
            gui::color(theme_rgba(t.foreground)),
            gui::color(theme_rgba(fill)),
            active.then(|| gui::color(theme_rgba(t.active_border))),
        )
        .clicked()
        {
            self.action = Some(control);
        }
    }
}

impl WmctermApplication {
    pub(super) fn open_settings(&mut self) {
        self.notifications_visible = false;
        self.palette_visible = false;
        let panel = wmcterm_config::config_path()
            .context("No configuration path")
            .and_then(|p| Panel::new(&p));
        self.settings = Some(panel.unwrap_or_else(|e| Panel {
            original: String::new(),
            initial: self.config.clone(),
            draft: self.config.clone(),
            tab: 0,
            row: 0,
            error: Some(e.to_string()),
        }));
        self.rebuild_scene();
    }

    pub(super) fn paint_settings(&mut self, ui: &mut egui::Ui) {
        let Some(panel) = self.settings.as_mut() else {
            return;
        };

        let lang = self.language;
        let t = |en, zh| label(lang, en, zh);
        let theme = &self.config.theme;
        let width = self.window_size.width as f32;
        let height = self.window_size.height as f32;
        let frame = ui::centered_panel(width, height, 660., 408., 10.);
        let x = frame.x + 16.;
        let w = frame.width - 32.;
        let y = frame.y;
        let mut c = Preferences {
            ui,
            action: None,
            theme,
        };
        c.fill(
            bounds(0., 0., width, height),
            ThemeColor {
                r: 0,
                g: 0,
                b: 0,
                a: 155,
            },
        );
        c.fill(frame, theme.border);
        c.fill(
            bounds(
                frame.x + 1.,
                frame.y + 1.,
                frame.width - 2.,
                frame.height - 2.,
            ),
            theme.panel_background,
        );
        c.label(
            bounds(x, y + 6., w, 36.),
            t("Application settings", "应用设置"),
            16.,
            theme.foreground,
            false,
        );
        c.label(
            bounds(x + w - 285., y + 6., 285., 36.),
            t(
                "Tab · Switch   Enter · Save   Esc",
                "Tab 切换   Enter 保存   Esc 取消",
            ),
            12.,
            theme.muted_foreground,
            true,
        );
        let tw = w / TABS.len() as f32;
        for (i, (en, zh)) in TABS.iter().copied().enumerate() {
            c.button(
                bounds(x + i as f32 * tw, y + 47., tw - 3., 30.),
                t(en, zh),
                Control::Tab(i),
                panel.tab == i,
            );
        }
        let step = (frame.height - 194.) / 4.;
        for (i, (label, value)) in panel.rows(lang).iter().enumerate() {
            let top = y + 84. + i as f32 * step;
            let row = bounds(x, top, w, step - 3.);
            if i == panel.row {
                c.fill(row, theme.selection_background);
                c.fill(bounds(x, top, 3., row.height), theme.active_border);
            }
            c.label(
                bounds(x + 6., top, w - 214., row.height),
                label,
                gui::BODY_SIZE,
                theme.foreground,
                false,
            );
            let mid = top + (row.height - 28.) / 2.;
            let pair = match (panel.tab, i) {
                (0, 1..=3) | (2, 2) | (4, 0) => Some([t("Off", "关"), t("On", "开")]),
                (2, 0) => Some([t("Left", "左侧"), t("Right", "右侧")]),
                (2, 3) => Some([t("Top", "顶部"), t("Bottom", "底部")]),
                _ => None,
            };
            if let Some(options) = pair {
                for (index, option) in options.into_iter().enumerate() {
                    let selected = value == option;
                    c.button(
                        bounds(x + w - 202. + index as f32 * 100., mid, 98., 28.),
                        option,
                        Control::Change(i, if selected { 0 } else { 1 }),
                        selected,
                    );
                }
                continue;
            }
            let choice = matches!((panel.tab, i), (0, 0) | (1, 2..=3) | (3, 2));
            c.button(
                bounds(x + w - 202., mid, 34., 28.),
                if choice { "‹" } else { "−" },
                Control::Change(i, -1),
                false,
            );
            let value_area = bounds(x + w - 168., mid, 130., 28.);
            c.button(value_area, value, Control::Change(i, 1), false);
            c.button(
                bounds(x + w - 38., mid, 34., 28.),
                if choice { "›" } else { "+" },
                Control::Change(i, 1),
                false,
            );
        }
        let foot = y + frame.height - 51.;
        let info = bounds(x, foot - 53., w, 43.);
        if let Some(error) = panel.error.as_ref().or(self.config_error.as_ref()) {
            let detail = error
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or(error);
            let reason = if detail.contains("#rrggbb") && lang.is_chinese() {
                "颜色格式应为 #rrggbb 或 #rrggbbaa"
            } else {
                detail
            };
            c.label(
                bounds(info.x, info.y, info.width, 21.),
                reason,
                gui::BODY_SIZE,
                theme.error,
                false,
            );
            if let Some(path) = wmcterm_config::config_path() {
                c.label(
                    bounds(info.x, info.y + 21., info.width, 21.),
                    &path.to_string_lossy(),
                    12.,
                    theme.muted_foreground,
                    false,
                );
            }
        } else if panel.tab == 1 {
            c.fill(info, panel.draft.theme.background);
            c.fill(
                bounds(info.x, info.y, 3., info.height),
                panel.draft.theme.active_border,
            );
            c.label(
                info,
                "wmcterm  $  Aa 123  终端",
                panel.draft.terminal.font_size.clamp(8., 36.),
                theme.foreground,
                false,
            );
        } else {
            let hint = match panel.tab {
                0 => t(
                    "Edit config.toml for key bindings and the default directory.",
                    "可在配置文件中编辑快捷键和默认目录。",
                ),
                2 => t(
                    "Edit navigation.items to reorder workspace buttons.",
                    "可在 navigation.items 中调整工作区导航按钮顺序。",
                ),
                3 => t(
                    "History limits apply to new terminals. Font changes need a restart.",
                    "历史限制对新终端生效。更改字体族后需重启。",
                ),
                _ => t(
                    "Pending approvals stay available in the notification center.",
                    "待审批请求会保留在通知中心。",
                ),
            };
            c.label(info, hint, gui::BODY_SIZE, theme.muted_foreground, false);
        }
        for (left, width, label, control) in [
            (
                0.,
                146.,
                t("Edit config.toml", "编辑配置文件"),
                Control::Edit,
            ),
            (154., 115., t("Reset tab", "本页默认值"), Control::Reset),
            (w - 184., 86., lang.cancel(), Control::Cancel),
            (w - 90., 90., t("Save", "保存"), Control::Save),
        ] {
            c.button(
                bounds(x + left, foot, width, 33.),
                label,
                control,
                matches!(control, Control::Save),
            );
        }
        if let Some(action) = c.action {
            self.settings_action(action);
        }
    }

    fn settings_action(&mut self, action: Control) {
        let Some(panel) = self.settings.as_mut() else {
            return;
        };
        match action {
            Control::Tab(i) => {
                panel.tab = i;
                panel.row = 0;
            }
            Control::Change(row, step) => {
                panel.row = row;
                if step != 0 {
                    panel.adjust(step);
                }
            }
            Control::Reset => panel.reset_tab(),
            Control::Cancel => self.settings = None,
            Control::Edit => {
                if toml::Value::try_from(&panel.initial).ok()
                    == toml::Value::try_from(&panel.draft).ok()
                {
                    self.settings = None;
                }
                self.edit_config();
            }
            Control::Save => {
                let result = wmcterm_config::config_path()
                    .context("No configuration path")
                    .and_then(|path| save(&path, &panel.original, &panel.initial, &panel.draft));
                match result {
                    Ok(()) => {
                        self.settings = None;
                        self.reload_config_if_changed();
                    }
                    Err(e) => panel.error = Some(e.to_string()),
                }
            }
        }
        self.rebuild_scene();
    }

    pub(super) fn settings_key(&mut self, event: &KeyEvent) {
        let Some(p) = self.settings.as_mut() else {
            return;
        };
        let n = p.rows(self.language).len();
        let action = match event.logical_key {
            Key::Named(NamedKey::Escape) => Control::Cancel,
            Key::Named(NamedKey::Enter) if !event.repeat => Control::Save,
            Key::Named(NamedKey::Tab) => Control::Tab(
                (p.tab
                    + if self.modifiers.shift_key() {
                        TABS.len() - 1
                    } else {
                        1
                    })
                    % TABS.len(),
            ),
            Key::Named(NamedKey::ArrowDown) => {
                p.row = (p.row + 1) % n;
                self.rebuild_scene();
                return;
            }
            Key::Named(NamedKey::ArrowUp) => {
                p.row = (p.row + n - 1) % n;
                self.rebuild_scene();
                return;
            }
            Key::Named(NamedKey::ArrowLeft) => Control::Change(p.row, -1),
            Key::Named(NamedKey::ArrowRight | NamedKey::Space) => Control::Change(p.row, 1),
            _ => return,
        };
        self.settings_action(action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_edits_preserves_unrelated_toml_and_detects_conflicts() {
        let dir = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("config.toml");
        fs::create_dir_all(&dir).unwrap();
        let original = "# Preferences\n[terminal]\nfont-size = 14 # size\ncustom = '原样保留'\n[keybindings]\n";
        fs::write(&path, original).unwrap();
        let mut panel = Panel::new(&path).unwrap();
        panel.tab = 1;
        panel.adjust(1);
        panel.tab = 2;
        panel.adjust(1);
        save(&path, &panel.original, &panel.initial, &panel.draft).unwrap();
        let contents = read(&path).unwrap();
        assert!(contents.contains("15.0 # size"), "{contents}");
        assert!(contents.contains("custom = '原样保留'"));
        let loaded = wmcterm_config::load(&path).unwrap();
        assert!(loaded.keybindings.is_empty());
        assert_eq!(loaded.sidebar.position, "right");
        panel.adjust(-1);
        assert!(save(&path, &panel.original, &panel.initial, &panel.draft).is_err());
        assert_eq!(read(&path).unwrap(), contents);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_tab_can_reset_its_values_without_changing_other_fields() {
        let path = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut p = Panel::new(&path).unwrap();
        p.draft.terminal.font_family = "Custom".into();
        p.draft.navigation.items.reverse();
        let expected = toml::Value::try_from(&p.draft).unwrap();
        for tab in 0..TABS.len() {
            p.tab = tab;
            let rows = p.rows(Language::English);
            for (row, (_, original)) in rows.iter().enumerate() {
                p.row = row;
                p.adjust(if (tab, row) == (1, 1) { -1 } else { 1 });
                assert_ne!(original, &p.rows(Language::English)[row].1);
            }
            p.reset_tab();
            assert_eq!(toml::Value::try_from(&p.draft).unwrap(), expected);
        }
    }
}
