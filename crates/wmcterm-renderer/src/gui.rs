//! The GUI shares the terminal's surface, device and frame submission.
use super::*;
use egui_wgpu::{Renderer, ScreenDescriptor};
use glyphon::cosmic_text::fontdb::{Database, Family, Query, Weight};

pub(super) struct Layer {
    renderer: Renderer,
    jobs: Vec<egui::ClippedPrimitive>,
    screen: ScreenDescriptor,
    free: Vec<egui::TextureId>,
}

// NotoSansCJK-Regular.ttc contains regional variants in JP, KR, SC, TC, HK order.
const NOTO_SC_INDEX: u32 = 2;

fn system_font(db: &Database, families: &[Family<'_>], weight: Weight) -> Option<egui::FontData> {
    families.iter().find_map(|family| {
        let id = db.query(&Query {
            families: std::slice::from_ref(family),
            weight,
            ..Default::default()
        })?;
        db.with_face_data(id, |bytes, index| {
            egui::FontData::from_blob(Arc::new(bytes.to_vec()), index)
        })
    })
}

#[cfg(target_os = "linux")]
fn desktop_font() -> Option<String> {
    use std::{env, process::Command};

    if env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|v| v.split(':').any(|d| d.eq_ignore_ascii_case("KDE")))
    {
        for tool in ["kreadconfig6", "kreadconfig5"] {
            if let Some(font) = setting(
                tool,
                &[
                    "--file",
                    "kdeglobals",
                    "--group",
                    "General",
                    "--key",
                    "font",
                ],
            ) {
                return Some(font.split(',').next()?.trim().to_owned());
            }
        }
    }

    fn setting(tool: &str, args: &[&str]) -> Option<String> {
        let output = Command::new(tool).args(args).output().ok()?;
        let value = String::from_utf8(output.stdout).ok()?;
        let value = value.trim();
        (output.status.success() && !value.is_empty()).then(|| value.to_owned())
    }

    let description = setting("gtk-query-settings", &["gtk-font-name"])
        .and_then(|line| {
            line.split_once(':')
                .map(|(_, value)| value.trim().to_owned())
        })
        .or_else(|| {
            setting(
                "gsettings",
                &["get", "org.gnome.desktop.interface", "font-name"],
            )
        })?;
    Some(pango_family(&description).to_owned())
}

#[cfg(target_os = "linux")]
fn pango_family(description: &str) -> &str {
    let name = description.trim().trim_matches(['\'', '"']);
    // GTK and GSettings include a point size. The UI controls its own sizing.
    let family = name
        .rsplit_once(' ')
        .filter(|(_, size)| size.trim_end_matches("px").parse::<f32>().is_ok())
        .map_or(name, |(family, _)| family.trim_end());
    family.strip_suffix(" Regular").unwrap_or(family)
}

fn gui_fonts(db: &Database, desktop: Option<&str>) -> egui::FontDefinitions {
    use Family::{Name, SansSerif};
    use egui::FontFamily::{Monospace, Proportional};

    let mut fonts = egui::FontDefinitions::default();
    let mut families = Vec::new();
    #[cfg(windows)]
    families.push(Name("Segoe UI"));
    if let Some(name) = desktop {
        families.push(Name(name));
    }
    families.extend([SansSerif, Name("DejaVu Sans"), Name("Liberation Sans")]);
    let sans = system_font(db, &families, Weight::NORMAL);
    fonts.font_data.insert(
        "noto-sc".into(),
        Arc::new(egui::FontData::from_blob(
            Arc::new(NOTO_SANS_CJK),
            NOTO_SC_INDEX,
        )),
    );
    fonts.font_data.insert(
        "maple".into(),
        Arc::new(egui::FontData::from_static(MAPLE_MONO_REGULAR)),
    );

    // Keep egui's default Latin font when no system sans is available, and
    // retain its emoji coverage in both families.
    let body = fonts.families.get_mut(&Proportional).unwrap();
    if let Some(sans) = sans {
        fonts.font_data.insert("ui-sans".into(), Arc::new(sans));
        body.insert(0, "ui-sans".into());
    }
    body.insert(1, "noto-sc".into());
    #[cfg(windows)]
    if let Some(yahei) = system_font(
        db,
        &[Name("Microsoft YaHei"), Name("微软雅黑")],
        Weight::NORMAL,
    ) {
        fonts.font_data.insert("yahei".into(), Arc::new(yahei));
        body.insert(1, "yahei".into());
    }
    body.push("maple".into()); // Nerd Font workspace and tab icons
    let code = fonts.families.get_mut(&Monospace).unwrap();
    code.insert(0, "maple".into());
    code.insert(1, "noto-sc".into());

    if let Some(symbols) = system_font(
        db,
        &[
            Name("Segoe UI Symbol"),
            Name("Symbola"),
            Name("Apple Symbols"),
        ],
        Weight::NORMAL,
    ) {
        fonts.font_data.insert("symbols".into(), Arc::new(symbols));
        for family in fonts.families.values_mut() {
            family.push("symbols".into());
        }
    }
    fonts
}

impl GpuRenderer {
    pub fn gui_fonts(&self) -> egui::FontDefinitions {
        #[cfg(target_os = "linux")]
        let desktop = desktop_font();
        #[cfg(not(target_os = "linux"))]
        let desktop: Option<String> = None;
        gui_fonts(self.font_system.db(), desktop.as_deref())
    }

    pub fn set_gui(&mut self, ctx: &egui::Context, mut output: egui::FullOutput) {
        let layer = self.gui.get_or_insert_with(|| Layer {
            renderer: Renderer::new(
                &self.device,
                self.config.format,
                egui_wgpu::RendererOptions {
                    // Flat fills and one-pixel separators use exact theme colors.
                    dithering: false,
                    ..Default::default()
                },
            ),
            jobs: Vec::new(),
            free: Vec::new(),
            screen: ScreenDescriptor {
                size_in_pixels: [0, 0],
                pixels_per_point: 1.0,
            },
        });
        for id in layer.free.drain(..) {
            layer.renderer.free_texture(&id);
        }
        for (id, delta) in output.textures_delta.set.drain() {
            for patch in delta {
                layer
                    .renderer
                    .update_texture(&self.device, &self.queue, id, &patch);
            }
        }
        layer.free = output.textures_delta.free.drain().collect();
        layer.screen = ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point: output.pixels_per_point,
        };
        layer.jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
    }
}

impl Layer {
    pub(super) fn resize(&mut self, width: u32, height: u32) {
        // A redraw can arrive after a resize but before the next UI layout.
        self.screen.size_in_pixels = [width, height];
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Vec<wgpu::CommandBuffer> {
        if self.jobs.is_empty() {
            return Vec::new();
        }
        self.renderer
            .update_buffers(device, queue, encoder, &self.jobs, &self.screen)
    }
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'static>) {
        if !self.jobs.is_empty() {
            self.renderer.render(pass, &self.jobs, &self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{FontFamily, FontId};

    #[test]
    fn embedded_collection_uses_simplified_chinese_and_has_terminal_fallback() {
        let mut db = Database::new();
        db.load_font_source(glyphon::cosmic_text::fontdb::Source::Binary(Arc::new(
            NOTO_SANS_CJK,
        )));
        let index = |name| {
            let id = db
                .query(&Query {
                    families: &[Family::Name(name)],
                    ..Default::default()
                })
                .unwrap();
            db.face(id).unwrap().index
        };
        assert_eq!(index("Noto Sans CJK SC"), NOTO_SC_INDEX);
        assert_ne!(index("Noto Sans Mono CJK SC"), NOTO_SC_INDEX);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_family_preserves_multiword_names_and_uses_the_requested_face() {
        assert_eq!(pango_family("'Noto Sans CJK SC 10'"), "Noto Sans CJK SC");
        assert_eq!(pango_family("\"Ubuntu Sans 10.5px\""), "Ubuntu Sans");
        assert_eq!(pango_family("DejaVu Sans Regular 11"), "DejaVu Sans");
        let mut db = Database::new();
        db.load_font_source(glyphon::cosmic_text::fontdb::Source::Binary(Arc::new(
            NOTO_SANS_CJK,
        )));
        let fonts = gui_fonts(&db, Some("Noto Sans CJK SC"));
        assert_eq!(fonts.families[&FontFamily::Proportional][0], "ui-sans");
        assert_eq!(fonts.font_data["ui-sans"].index, NOTO_SC_INDEX);
    }

    #[test]
    fn gui_without_system_fonts_keeps_cjk_and_monospace_metrics_at_each_scale() {
        let ctx = egui::Context::default();
        let definitions = gui_fonts(&Database::new(), None);
        assert_eq!(definitions.families[&FontFamily::Monospace][0], "maple");
        assert_eq!(
            definitions.families[&FontFamily::Proportional][1],
            "noto-sc"
        );
        ctx.set_fonts(definitions);
        for scale in [1., 1.25, 1.5, 2.] {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = ctx.run_ui(input, |ui| {
                ui.ctx().fonts_mut(|fonts| {
                    let body = FontId::proportional(14.);
                    let code = FontId::monospace(14.);
                    for font in [&body, &code] {
                        assert!(fonts.has_glyphs(font, "中文，工作树。Aa09{}"));
                    }
                    assert!(fonts.glyph_width(&body, 'W') > fonts.glyph_width(&body, 'i'));
                    assert_eq!(fonts.glyph_width(&code, 'W'), fonts.glyph_width(&code, 'i'));
                });
            });
            output.textures_delta.clear();
        }
    }
}
