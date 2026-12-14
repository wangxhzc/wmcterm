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

fn gui_fonts(db: &Database) -> egui::FontDefinitions {
    use Family::{Name, SansSerif};
    use egui::FontFamily::{Monospace, Proportional};

    let mut fonts = egui::FontDefinitions::default();
    let sans = system_font(
        db,
        &[
            Name("Inter"),
            Name("Inter Variable"),
            #[cfg(windows)]
            Name("Segoe UI"),
            SansSerif,
            Name("DejaVu Sans"),
            Name("Liberation Sans"),
        ],
        Weight::NORMAL,
    );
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
    // Use one face for Latin and Chinese, independent of installed bold weights.
    let mut card = fonts.families[&Proportional].clone();
    card.retain(|name| name != "noto-sc");
    card.insert(0, "noto-sc".into());
    fonts
        .families
        .insert(egui::FontFamily::Name("workspace-card".into()), card);
    fonts
}

impl GpuRenderer {
    pub fn gui_fonts(&self) -> egui::FontDefinitions {
        gui_fonts(self.font_system.db())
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

    #[test]
    fn gui_without_system_fonts_keeps_cjk_and_monospace_metrics_at_each_scale() {
        let ctx = egui::Context::default();
        let definitions = gui_fonts(&Database::new());
        assert_eq!(definitions.families[&FontFamily::Monospace][0], "maple");
        assert_eq!(
            definitions.families[&FontFamily::Name("workspace-card".into())][0],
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
                    let card = FontId::new(14., FontFamily::Name("workspace-card".into()));
                    for font in [&body, &code, &card] {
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
