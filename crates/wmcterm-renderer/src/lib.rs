//! GPU presentation boundary for terminal snapshots.

use std::{collections::VecDeque, sync::Arc};

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use glyphon::cosmic_text::{Fallback, PlatformFallback};
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, Style,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight,
};
use unicode_script::Script;
use wgpu::{
    CommandEncoderDescriptor, CompositeAlphaMode, DeviceDescriptor, Instance, InstanceDescriptor,
    LoadOp, MultisampleState, Operations, PresentMode, RenderPassColorAttachment,
    RenderPassDescriptor, RequestAdapterOptions, SurfaceColorSpace, SurfaceConfiguration,
    TextureFormat, TextureUsages, TextureViewDescriptor,
};
use winit::{event_loop::ActiveEventLoop, window::Window};
pub use wmcterm_terminal::ScreenSnapshot;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
    pub underline_y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextBlock {
    pub text: String,
    pub spans: Vec<TextSpan>,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub color: [u8; 4],
    pub font_size: f32,
    pub line_height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextSpan {
    pub text: String,
    pub color: [u8; 4],
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectBlock {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub color: [u8; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct RectVertex {
    position: [f32; 2],
    color: [f32; 4],
}

struct PreparedBlock {
    buffer: Buffer,
    left: f32,
    top: f32,
    bounds: TextBounds,
    color: Color,
}

// Process-local frame IDs correlate UI construction and rendering phases.
thread_local! {
    static FRAME_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn frame_profile_enabled() -> bool {
    static PROFILE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PROFILE
        .get_or_init(|| std::env::var_os("WMCTERM_FRAME_PROFILE").as_deref() == Some("1".as_ref()))
}

pub fn set_frame_profile_id(id: u64) {
    if frame_profile_enabled() {
        FRAME_ID.set(id);
    }
}

pub fn frame_profile_count(name: &str, count: usize) {
    if frame_profile_enabled() {
        eprintln!("wmcterm_count {name} {} {count}", FRAME_ID.get());
    }
}

/// Optional sampled phase timings for the physical GPU acceptance driver.
pub struct FramePhase(&'static str, Option<(u64, std::time::Instant)>);

impl FramePhase {
    #[inline]
    pub fn new(name: &'static str) -> Self {
        Self(
            name,
            frame_profile_enabled().then(|| (FRAME_ID.get(), std::time::Instant::now())),
        )
    }
}

impl Drop for FramePhase {
    fn drop(&mut self) {
        if let Some((id, started)) = self.1 {
            use std::time::{SystemTime, UNIX_EPOCH};
            let elapsed = started.elapsed().as_micros();
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            eprintln!(
                "wmcterm_phase {} {} {} {id}",
                self.0,
                stamp.as_micros(),
                elapsed
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum RenderOutcome {
    PresentRequested,
    Timeout,
    Occluded,
    Outdated,
    Suboptimal,
    Lost,
}

pub fn preferred_backends() -> wgpu::Backends {
    wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY)
}

pub fn default_window_attributes() -> winit::window::WindowAttributes {
    Window::default_attributes().with_title("wmcterm")
}

const MAPLE_MONO_FAMILY: &str = "Maple Mono Normal NF";
const MAPLE_MONO_REGULAR: &[u8] = include_bytes!(
    "../../../assets/fonts/MapleMonoNormal-NF-unhinted/MapleMonoNormal-NF-Regular.ttf"
);
const MAPLE_MONO_BOLD: &[u8] =
    include_bytes!("../../../assets/fonts/MapleMonoNormal-NF-unhinted/MapleMonoNormal-NF-Bold.ttf");
const MAPLE_MONO_ITALIC: &[u8] = include_bytes!(
    "../../../assets/fonts/MapleMonoNormal-NF-unhinted/MapleMonoNormal-NF-Italic.ttf"
);
const MAPLE_MONO_BOLD_ITALIC: &[u8] = include_bytes!(
    "../../../assets/fonts/MapleMonoNormal-NF-unhinted/MapleMonoNormal-NF-BoldItalic.ttf"
);
const TERMINAL_CELL_WIDTH_FACTOR: f32 = 0.6;

// Prefer fonts designed for terminal cells. Platform UI fonts remain last-resort
// fallbacks; the renderer still snaps their advance to the terminal grid.
const CJK_SC_TERMINAL_FALLBACKS: &[&str] = &[
    "Maple Mono Normal NF CN",
    "Sarasa Mono SC",
    "Sarasa Fixed SC",
    "Noto Sans Mono CJK SC",
    "WenQuanYi Zen Hei Mono",
    "WenQuanYi Micro Hei Mono",
    "NSimSun",
    "SimSun",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    "WenQuanYi Zen Hei",
];
const CJK_TC_TERMINAL_FALLBACKS: &[&str] = &[
    "Sarasa Mono TC",
    "Sarasa Fixed TC",
    "Noto Sans Mono CJK TC",
    "MingLiU",
    "Microsoft JhengHei UI",
    "Microsoft JhengHei",
    "Noto Sans CJK TC",
];
const CJK_HK_TERMINAL_FALLBACKS: &[&str] = &[
    "Sarasa Mono HC",
    "Sarasa Fixed HC",
    "Noto Sans Mono CJK HK",
    "MingLiU_HKSCS",
    "Microsoft JhengHei UI",
    "Noto Sans CJK HK",
];
const CJK_JP_TERMINAL_FALLBACKS: &[&str] = &[
    "Sarasa Mono J",
    "Sarasa Fixed J",
    "Noto Sans Mono CJK JP",
    "BIZ UDGothic",
    "MS Gothic",
    "Yu Gothic UI",
    "Noto Sans CJK JP",
];
const CJK_KR_TERMINAL_FALLBACKS: &[&str] = &[
    "D2Coding",
    "Sarasa Mono K",
    "Sarasa Fixed K",
    "Noto Sans Mono CJK KR",
    "GulimChe",
    "BatangChe",
    "Malgun Gothic",
    "Noto Sans CJK KR",
];

#[derive(Debug)]
struct TerminalFontFallback(PlatformFallback);

impl Fallback for TerminalFontFallback {
    fn common_fallback(&self) -> &[&'static str] {
        self.0.common_fallback()
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        self.0.forbidden_fallback()
    }

    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
        match script {
            Script::Han | Script::Bopomofo => cjk_terminal_fallbacks(locale),
            Script::Hiragana | Script::Katakana => CJK_JP_TERMINAL_FALLBACKS,
            Script::Hangul => CJK_KR_TERMINAL_FALLBACKS,
            _ => self.0.script_fallback(script, locale),
        }
    }
}

fn cjk_terminal_fallbacks(locale: &str) -> &'static [&'static str] {
    let locale = locale.to_ascii_lowercase().replace('_', "-");
    if locale.starts_with("zh-tw") || locale.starts_with("zh-hant") {
        CJK_TC_TERMINAL_FALLBACKS
    } else if locale.starts_with("zh-hk") || locale.starts_with("zh-mo") {
        CJK_HK_TERMINAL_FALLBACKS
    } else if locale.starts_with("ja") {
        CJK_JP_TERMINAL_FALLBACKS
    } else if locale.starts_with("ko") {
        CJK_KR_TERMINAL_FALLBACKS
    } else {
        CJK_SC_TERMINAL_FALLBACKS
    }
}

pub struct GpuRenderer {
    instance: Instance,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: SurfaceConfiguration,
    font_system: FontSystem,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    overlay_atlas: TextAtlas,
    text_renderer: TextRenderer,
    overlay_text_renderer: TextRenderer,
    base_text_dirty: bool,
    overlay_text_dirty: bool,
    font_family: String,
    blocks: Vec<PreparedBlock>,
    overlay_blocks: Vec<PreparedBlock>,
    scene_blocks: Option<Vec<TextBlock>>,
    scene_rectangles: Option<Vec<RectBlock>>,
    scene_overlay_blocks: Option<Vec<TextBlock>>,
    scene_overlay_rectangles: Option<Vec<RectBlock>>,
    overlay_layouts: VecDeque<(TextBlock, PreparedBlock)>,
    rect_pipeline: wgpu::RenderPipeline,
    rect_buffer: wgpu::Buffer,
    rect_vertex_count: u32,
    overlay_rect_buffer: wgpu::Buffer,
    overlay_rect_vertex_count: u32,
    rect_buffer_capacity: usize,
    overlay_rect_buffer_capacity: usize,
    supported_alpha_modes: Vec<CompositeAlphaMode>,
    transparent: bool,
    scale_factor: f64,
    window: Arc<Window>,
}

impl GpuRenderer {
    pub fn new(
        window: Arc<Window>,
        event_loop: &ActiveEventLoop,
        font_family: impl Into<String>,
        transparent: bool,
        scale_factor: f64,
    ) -> Result<Self> {
        pollster::block_on(Self::new_async(
            window,
            event_loop,
            font_family.into(),
            transparent,
            scale_factor,
        ))
    }

    async fn new_async(
        window: Arc<Window>,
        event_loop: &ActiveEventLoop,
        font_family: String,
        transparent: bool,
        scale_factor: f64,
    ) -> Result<Self> {
        let size = window.inner_size();
        window.set_transparent(transparent);
        let instance = Instance::new(InstanceDescriptor::new_with_display_handle_from_env(
            Box::new(event_loop.owned_display_handle()),
        ));
        let adapter = instance
            .request_adapter(&RequestAdapterOptions::default())
            .await
            .context("no compatible GPU adapter")?;
        if std::env::var_os("WMCTERM_FRAME_METRICS").as_deref() == Some("1".as_ref()) {
            eprintln!("wmcterm_adapter {:?}", adapter.get_info());
        }
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor::default())
            .await
            .context("requesting GPU device")?;
        let surface = instance
            .create_surface(window.clone())
            .context("creating window surface")?;
        let surface_capabilities = surface.get_capabilities(&adapter);
        let supported_alpha_modes = surface_capabilities.alpha_modes;
        let format = TextureFormat::Bgra8UnormSrgb;
        let alpha_mode = select_alpha_mode(transparent, &supported_alpha_modes);
        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let mut font_db = glyphon::cosmic_text::fontdb::Database::new();
        font_db.load_system_fonts();
        for font in [
            MAPLE_MONO_REGULAR,
            MAPLE_MONO_BOLD,
            MAPLE_MONO_ITALIC,
            MAPLE_MONO_BOLD_ITALIC,
        ] {
            font_db.load_font_data(font.to_vec());
        }
        font_db.set_monospace_family(MAPLE_MONO_FAMILY);
        let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_owned());
        let font_system = FontSystem::new_with_locale_and_db_and_fallback(
            locale,
            font_db,
            TerminalFontFallback(PlatformFallback),
        );
        let swash_cache = SwashCache::new();
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::new(&device, &queue, &cache, format);
        let text_renderer =
            TextRenderer::new(&mut atlas, &device, MultisampleState::default(), None);
        let mut overlay_atlas = TextAtlas::new(&device, &queue, &cache, format);
        let overlay_text_renderer = TextRenderer::new(
            &mut overlay_atlas,
            &device,
            MultisampleState::default(),
            None,
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wmcterm rect shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("rect.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("wmcterm rect layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let rect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wmcterm rect pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<RectVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let rect_buffer = create_rect_buffer(&device, "wmcterm scene rects", 1);
        let overlay_rect_buffer = create_rect_buffer(&device, "wmcterm overlay rects", 1);
        Ok(Self {
            instance,
            device,
            queue,
            surface,
            config,
            font_system,
            swash_cache,
            viewport,
            atlas,
            overlay_atlas,
            text_renderer,
            overlay_text_renderer,
            base_text_dirty: true,
            overlay_text_dirty: true,
            font_family,
            blocks: Vec::new(),
            overlay_blocks: Vec::new(),
            scene_blocks: None,
            scene_rectangles: None,
            scene_overlay_blocks: None,
            scene_overlay_rectangles: None,
            overlay_layouts: VecDeque::new(),
            rect_pipeline,
            rect_buffer,
            rect_vertex_count: 0,
            overlay_rect_buffer,
            overlay_rect_vertex_count: 0,
            rect_buffer_capacity: 1,
            overlay_rect_buffer_capacity: 1,
            supported_alpha_modes,
            transparent: transparent && alpha_mode != CompositeAlphaMode::Opaque,
            scale_factor: normalize_scale_factor(scale_factor),
            window,
        })
    }

    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.base_text_dirty = true;
        self.overlay_text_dirty = true;
        self.overlay_layouts.clear();
        self.scene_rectangles = None;
        self.scene_overlay_rectangles = None;
    }

    pub fn set_transparent(&mut self, transparent: bool) {
        self.window.set_transparent(transparent);
        let alpha_mode = select_alpha_mode(transparent, &self.supported_alpha_modes);
        self.transparent = transparent && alpha_mode != CompositeAlphaMode::Opaque;
        if self.config.alpha_mode != alpha_mode {
            self.config.alpha_mode = alpha_mode;
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn transparency_active(&self) -> bool {
        self.transparent
    }

    pub fn set_scale_factor(&mut self, scale_factor: f64) {
        let scale_factor = normalize_scale_factor(scale_factor);
        if self.scale_factor != scale_factor {
            self.scale_factor = scale_factor;
            // Keep the prepared content until the application submits its next scene, but
            // invalidate equality caches so that identical logical content is re-scaled.
            self.scene_blocks = None;
            self.scene_rectangles = None;
            self.scene_overlay_blocks = None;
            self.scene_overlay_rectangles = None;
            self.overlay_layouts.clear();
            self.base_text_dirty = true;
            self.overlay_text_dirty = true;
        }
    }

    pub fn set_snapshot(&mut self, snapshot: &ScreenSnapshot) {
        self.set_scene(vec![TextBlock {
            text: snapshot.lines.join("\n"),
            spans: snapshot
                .cells
                .iter()
                .enumerate()
                .flat_map(|(row_index, row)| {
                    row.iter()
                        .map(|cell| TextSpan {
                            text: cell.text.clone(),
                            color: [cell.foreground.r, cell.foreground.g, cell.foreground.b, 255],
                            bold: cell.bold,
                            italic: cell.italic,
                        })
                        .chain((row_index + 1 < snapshot.cells.len()).then_some(TextSpan {
                            text: "\n".into(),
                            color: [220, 223, 228, 255],
                            bold: false,
                            italic: false,
                        }))
                })
                .collect(),
            left: 12.0,
            top: 10.0,
            width: self.config.width as f32 / self.scale_factor as f32 - 12.0,
            height: self.config.height as f32 / self.scale_factor as f32 - 10.0,
            color: [220, 223, 228, 255],
            font_size: 16.0,
            line_height: 21.0,
        }]);
    }

    pub fn set_scene(&mut self, blocks: Vec<TextBlock>) {
        self.set_scene_with_rects(blocks, Vec::new());
    }

    pub fn set_scene_with_rects(&mut self, blocks: Vec<TextBlock>, rectangles: Vec<RectBlock>) {
        self.overlay_text_dirty |= !self.overlay_blocks.is_empty();
        self.overlay_layouts.clear();
        self.overlay_blocks.clear();
        self.overlay_rect_vertex_count = 0;
        self.scene_overlay_blocks = None;
        self.scene_overlay_rectangles = None;
        self.update_scene_blocks(blocks, rectangles);
    }

    pub fn set_scene_with_overlays(
        &mut self,
        blocks: Vec<TextBlock>,
        rectangles: Vec<RectBlock>,
        overlay_blocks: Vec<TextBlock>,
        overlay_rectangles: Vec<RectBlock>,
    ) {
        self.update_scene_blocks(blocks, rectangles);
        self.overlay_text_dirty |= update_prepared_text_blocks(
            &mut self.font_system,
            &self.font_family,
            self.scale_factor,
            &mut self.scene_overlay_blocks,
            &mut self.overlay_blocks,
            overlay_blocks,
            Some(&mut self.overlay_layouts),
        );
        if self.overlay_blocks.is_empty() {
            self.overlay_layouts.clear();
        }
        if self.scene_overlay_rectangles.as_ref() != Some(&overlay_rectangles) {
            let vertices = rect_vertices(
                &overlay_rectangles,
                self.config.width,
                self.config.height,
                self.scale_factor,
            );
            self.overlay_rect_vertex_count = vertices.len() as u32;
            update_rect_buffer(
                &self.device,
                &self.queue,
                &mut self.overlay_rect_buffer,
                &mut self.overlay_rect_buffer_capacity,
                "wmcterm overlay rects",
                &vertices,
            );
            self.scene_overlay_rectangles = Some(overlay_rectangles);
        }
    }

    fn update_scene_blocks(&mut self, blocks: Vec<TextBlock>, rectangles: Vec<RectBlock>) {
        self.base_text_dirty |= update_prepared_text_blocks(
            &mut self.font_system,
            &self.font_family,
            self.scale_factor,
            &mut self.scene_blocks,
            &mut self.blocks,
            blocks,
            None,
        );
        if self.scene_rectangles.as_ref() != Some(&rectangles) {
            let vertices = rect_vertices(
                &rectangles,
                self.config.width,
                self.config.height,
                self.scale_factor,
            );
            self.rect_vertex_count = vertices.len() as u32;
            update_rect_buffer(
                &self.device,
                &self.queue,
                &mut self.rect_buffer,
                &mut self.rect_buffer_capacity,
                "wmcterm scene rects",
                &vertices,
            );
            self.scene_rectangles = Some(rectangles);
        }
    }

    pub fn render(&mut self) -> Result<RenderOutcome> {
        self.viewport.update(
            &self.queue,
            Resolution {
                width: self.config.width,
                height: self.config.height,
            },
        );
        // Each lane owns its atlas, so preparing a newer base cannot evict
        // textures referenced by cached overlay vertices (or vice versa).
        if self.base_text_dirty {
            frame_profile_count("base_text_areas", self.blocks.len());
            let _base = FramePhase::new("prepare_base");
            self.atlas.trim();
            self.text_renderer.prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                self.blocks.iter().map(|block| TextArea {
                    buffer: &block.buffer,
                    left: block.left,
                    top: block.top,
                    scale: 1.0,
                    bounds: block.bounds,
                    default_color: block.color,
                    custom_glyphs: &[],
                }),
                &mut self.swash_cache,
            )?;
            self.base_text_dirty = false;
        }
        if self.overlay_text_dirty {
            frame_profile_count("overlay_text_areas", self.overlay_blocks.len());
            let _overlay = FramePhase::new("prepare_overlay");
            self.overlay_atlas.trim();
            self.overlay_text_renderer.prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.overlay_atlas,
                &self.viewport,
                self.overlay_blocks.iter().map(|block| TextArea {
                    buffer: &block.buffer,
                    left: block.left,
                    top: block.top,
                    scale: 1.0,
                    bounds: block.bounds,
                    default_color: block.color,
                    custom_glyphs: &[],
                }),
                &mut self.swash_cache,
            )?;

            self.overlay_text_dirty = false;
        }
        let acquire = FramePhase::new("surface_acquire");
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(RenderOutcome::Timeout),
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(RenderOutcome::Occluded),
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(RenderOutcome::Outdated);
            }
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                self.surface.configure(&self.device, &self.config);
                return Ok(RenderOutcome::Suboptimal);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self.instance.create_surface(self.window.clone())?;
                self.surface.configure(&self.device, &self.config);
                return Ok(RenderOutcome::Lost);
            }
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("wgpu validation error"),
        };
        drop(acquire);
        let encode = FramePhase::new("encode_draws");
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("wmcterm"),
            });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("wmcterm terminal pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color {
                            r: srgb_byte_to_linear(28) as f64,
                            g: srgb_byte_to_linear(28) as f64,
                            b: srgb_byte_to_linear(28) as f64,
                            a: if self.transparent { 0.0 } else { 1.0 },
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if self.rect_vertex_count > 0 {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_vertex_buffer(0, self.rect_buffer.slice(..));
                pass.draw(0..self.rect_vertex_count, 0..1);
            }
            self.text_renderer
                .render(&self.atlas, &self.viewport, &mut pass)?;
            if self.overlay_rect_vertex_count > 0 {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_vertex_buffer(0, self.overlay_rect_buffer.slice(..));
                pass.draw(0..self.overlay_rect_vertex_count, 0..1);
            }
            self.overlay_text_renderer
                .render(&self.overlay_atlas, &self.viewport, &mut pass)?;
        }
        let commands = encoder.finish();
        drop(encode);
        let submit = FramePhase::new("queue_submit");
        self.queue.submit(Some(commands));
        drop(submit);
        let present = FramePhase::new("queue_present");
        self.queue.present(frame);
        drop(present);
        Ok(RenderOutcome::PresentRequested)
    }
}

fn span_attrs<'a>(defaults: &Attrs<'a>, span: &TextSpan) -> Attrs<'a> {
    defaults
        .clone()
        .color(Color::rgba(
            span.color[0],
            span.color[1],
            span.color[2],
            span.color[3],
        ))
        .weight(if span.bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        })
        .style(if span.italic {
            Style::Italic
        } else {
            Style::Normal
        })
}

fn prepare_text_block(
    font_system: &mut FontSystem,
    font_family: &str,
    block: &TextBlock,
    scale_factor: f64,
    prior: Option<Buffer>,
) -> PreparedBlock {
    let scale_factor = normalize_scale_factor(scale_factor) as f32;
    let left = block.left * scale_factor;
    let top = block.top * scale_factor;
    let width = block.width * scale_factor;
    let height = block.height * scale_factor;
    let font_size = block.font_size * scale_factor;
    let line_height = block.line_height * scale_factor;
    let construct = FramePhase::new("layout_construct");
    let mut buffer = Buffer::new_empty(Metrics::new(font_size, line_height));
    buffer.set_size(Some(width.max(1.0)), Some(height.max(1.0)));
    buffer.set_monospace_width(Some(font_size * TERMINAL_CELL_WIDTH_FACTOR));
    let family = if font_family.trim().is_empty() {
        MAPLE_MONO_FAMILY
    } else {
        font_family
    };
    let default_attrs = Attrs::new().family(Family::Name(family));
    if block.spans.is_empty() {
        buffer.set_text(&block.text, &default_attrs, Shaping::Advanced, None);
    } else {
        buffer.set_rich_text(
            block
                .spans
                .iter()
                .map(|span| (span.text.as_str(), span_attrs(&default_attrs, span))),
            &default_attrs,
            Shaping::Advanced,
            None,
        );
    }
    drop(construct);
    let reuse = FramePhase::new("layout_reuse");
    if let Some(mut prior) = prior
        && buffer.lines.len() > 1
    {
        let mut hits = 0;
        let mut last_match = None::<(usize, usize)>;
        for (index, next_line) in buffer.lines.iter_mut().enumerate() {
            let matches = |line: &glyphon::BufferLine| {
                line.layout_opt().is_some()
                    && line.text() == next_line.text()
                    && line.attrs_list() == next_line.attrs_list()
                    && line.ending() == next_line.ending()
                    && line.align() == next_line.align()
            };
            // A prior match predicts the displacement for the next visible
            // row during a scroll. Validate the entire layout key before reuse.
            let predicted =
                last_match.map_or(index, |(current, previous)| previous + (index - current));
            let previous = if prior.lines.get(predicted).is_some_and(matches) {
                Some(predicted)
            } else {
                prior.lines.iter().position(matches)
            };
            if let Some(previous) = previous {
                std::mem::swap(next_line, &mut prior.lines[previous]);
                last_match = Some((index, previous));
                hits += 1;
            }
        }
        frame_profile_count("paragraph_layout_hits", hits);
        frame_profile_count("paragraph_layout_misses", buffer.lines.len() - hits);
    }
    drop(reuse);
    let shape = FramePhase::new("layout_shape");
    buffer.shape_until_scroll(&mut *font_system, false);
    drop(shape);
    PreparedBlock {
        buffer,
        left,
        top,
        bounds: TextBounds {
            left: left as i32,
            top: top as i32,
            right: (left + width) as i32,
            bottom: (top + height) as i32,
        },
        color: Color::rgba(
            block.color[0],
            block.color[1],
            block.color[2],
            block.color[3],
        ),
    }
}

fn same_layout(old: &TextBlock, next: &TextBlock) -> bool {
    old.width == next.width
        && old.height == next.height
        && old.font_size == next.font_size
        && old.line_height == next.line_height
        && old.text == next.text
        && old.spans == next.spans
}

fn update_prepared_text_blocks(
    font_system: &mut FontSystem,
    font_family: &str,
    scale_factor: f64,
    previous_blocks: &mut Option<Vec<TextBlock>>,
    prepared_blocks: &mut Vec<PreparedBlock>,
    next_blocks: Vec<TextBlock>,
    mut overlay_layouts: Option<&mut VecDeque<(TextBlock, PreparedBlock)>>,
) -> bool {
    if previous_blocks.as_ref() == Some(&next_blocks) {
        return false;
    }

    let mut previous: Vec<_> = previous_blocks
        .take()
        .unwrap_or_default()
        .into_iter()
        .zip(std::mem::take(prepared_blocks))
        .map(Some)
        .collect();
    let mut next_prepared = Vec::with_capacity(next_blocks.len());
    let scale = normalize_scale_factor(scale_factor) as f32;
    for (index, next) in next_blocks.iter().enumerate() {
        let same_position = previous
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|(old, _)| old == next);
        let prior = if same_position {
            previous[index].take()
        } else if let Some(history) = overlay_layouts.as_deref_mut() {
            let moved = previous
                .iter()
                .position(|entry| {
                    entry
                        .as_ref()
                        .is_some_and(|(old, _)| same_layout(old, next))
                })
                .and_then(|index| previous[index].take());
            moved.or_else(|| {
                let index = history.iter().position(|(old, _)| same_layout(old, next))?;
                history.remove(index)
            })
        } else {
            None
        };
        if let Some((_, mut prepared)) = prior {
            if !same_position {
                prepared.left = next.left * scale;
                prepared.top = next.top * scale;
                prepared.color =
                    Color::rgba(next.color[0], next.color[1], next.color[2], next.color[3]);
                prepared.bounds = TextBounds {
                    left: prepared.left as i32,
                    top: prepared.top as i32,
                    right: (prepared.left + next.width * scale) as i32,
                    bottom: (prepared.top + next.height * scale) as i32,
                };
            }
            next_prepared.push(prepared);
        } else {
            // Terminal scrolling keeps most visible lines intact. Reuse their
            // cached layouts when the viewport and shaping metrics match.
            let prior = if overlay_layouts.is_none() {
                previous
                    .get_mut(index)
                    .and_then(Option::take)
                    .filter(|(old, _)| {
                        old.width == next.width
                            && old.height == next.height
                            && old.font_size == next.font_size
                            && old.line_height == next.line_height
                    })
                    .map(|(_, prepared)| prepared.buffer)
            } else {
                None
            };
            next_prepared.push(prepare_text_block(
                font_system,
                font_family,
                next,
                scale_factor,
                prior,
            ));
        }
    }
    if let Some(history) = overlay_layouts {
        // Keep prior normal and selected layouts for a bounded visible set.
        history.extend(previous.into_iter().flatten().filter(|(block, _)| {
            block.spans.len() <= 32
                && block.text.len()
                    + block
                        .spans
                        .iter()
                        .map(|span| span.text.len())
                        .sum::<usize>()
                    <= 4096
        }));
        while history.len() > 64 {
            history.pop_front();
        }
    }
    *prepared_blocks = next_prepared;
    *previous_blocks = Some(next_blocks);
    true
}

fn rect_vertices(
    rectangles: &[RectBlock],
    width: u32,
    height: u32,
    scale_factor: f64,
) -> Vec<RectVertex> {
    let scale_factor = normalize_scale_factor(scale_factor) as f32;
    let mut vertices = Vec::with_capacity(rectangles.len() * 6);
    for rect in rectangles {
        let left = rect.left * scale_factor / width as f32 * 2.0 - 1.0;
        let right = (rect.left + rect.width) * scale_factor / width as f32 * 2.0 - 1.0;
        let top = 1.0 - rect.top * scale_factor / height as f32 * 2.0;
        let bottom = 1.0 - (rect.top + rect.height) * scale_factor / height as f32 * 2.0;
        let color = rgba_to_gpu(rect.color);
        vertices.extend(
            [
                [left, top],
                [left, bottom],
                [right, bottom],
                [left, top],
                [right, bottom],
                [right, top],
            ]
            .map(|position| RectVertex { position, color }),
        );
    }
    vertices
}

fn normalize_scale_factor(scale_factor: f64) -> f64 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn select_alpha_mode(
    transparent: bool,
    supported_alpha_modes: &[CompositeAlphaMode],
) -> CompositeAlphaMode {
    if !transparent {
        return CompositeAlphaMode::Opaque;
    }
    [
        CompositeAlphaMode::PreMultiplied,
        CompositeAlphaMode::PostMultiplied,
        CompositeAlphaMode::Inherit,
    ]
    .into_iter()
    .find(|mode| supported_alpha_modes.contains(mode))
    .or_else(|| {
        supported_alpha_modes
            .contains(&CompositeAlphaMode::Opaque)
            .then_some(CompositeAlphaMode::Opaque)
    })
    .or_else(|| supported_alpha_modes.first().copied())
    .unwrap_or(CompositeAlphaMode::Opaque)
}

fn create_rect_buffer(
    device: &wgpu::Device,
    label: &'static str,
    vertex_capacity: usize,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (vertex_capacity.max(1) * std::mem::size_of::<RectVertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn update_rect_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffer: &mut wgpu::Buffer,
    capacity: &mut usize,
    label: &'static str,
    vertices: &[RectVertex],
) {
    if vertices.is_empty() {
        return;
    }
    if vertices.len() > *capacity {
        *capacity = vertices.len().next_power_of_two();
        *buffer = create_rect_buffer(device, label, *capacity);
        frame_profile_count("rect_buffer_allocation", 1);
    }
    frame_profile_count("rect_vertices_uploaded", vertices.len());
    queue.write_buffer(buffer, 0, bytemuck::cast_slice(vertices));
}

fn srgb_byte_to_linear(value: u8) -> f32 {
    let channel = value as f32 / 255.0;
    if channel <= 0.040_45 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn rgba_to_gpu([red, green, blue, alpha]: [u8; 4]) -> [f32; 4] {
    [
        srgb_byte_to_linear(red),
        srgb_byte_to_linear(green),
        srgb_byte_to_linear(blue),
        alpha as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_text_keeps_new_line_order_and_position() {
        let mut fonts = FontSystem::new();
        let spec = TextBlock {
            text: "alpha\nbeta\ngamma".into(),
            spans: Vec::new(),
            left: 12.0,
            top: 24.0,
            width: 250.0,
            height: 100.0,
            color: [255; 4],
            font_size: 14.0,
            line_height: 18.0,
        };
        let old = prepare_text_block(&mut fonts, "monospace", &spec, 1.0, None);
        let next = TextBlock {
            text: "beta\ngamma\ndelta".into(),
            ..spec
        };
        let reused = prepare_text_block(&mut fonts, "monospace", &next, 1.0, Some(old.buffer));
        let cold = prepare_text_block(&mut fonts, "monospace", &next, 1.0, None);
        let positioned = |block: &PreparedBlock| {
            block
                .buffer
                .layout_runs()
                .map(|run| (run.text.to_owned(), run.line_y, run.line_w))
                .collect::<Vec<_>>()
        };
        assert_eq!(positioned(&reused), positioned(&cold));
        assert_eq!(positioned(&reused).len(), 3);
    }

    #[test]
    fn scrolled_layout_reuse_preserves_styles_and_unicode_glyph_positions() {
        let span = |text: &str, bold| TextSpan {
            text: text.into(),
            color: if bold { [80, 120, 160, 255] } else { [255; 4] },
            bold,
            italic: false,
        };
        let before = TextBlock {
            text: String::new(),
            spans: vec![
                span("skip\n", false),
                span("中文👩‍💻é\n", true),
                span("same\n", true),
                span("same\nend", false),
            ],
            left: 8.0,
            top: 16.0,
            width: 250.0,
            height: 100.0,
            color: [255; 4],
            font_size: 14.0,
            line_height: 18.0,
        };
        let after = TextBlock {
            spans: vec![
                span("中文👩‍💻é\n", true),
                span("same\n", false),
                span("same\n", true),
                span("new", false),
            ],
            ..before.clone()
        };
        let mut fonts = FontSystem::new();
        let old = prepare_text_block(&mut fonts, MAPLE_MONO_FAMILY, &before, 1.25, None);
        let reused = prepare_text_block(
            &mut fonts,
            MAPLE_MONO_FAMILY,
            &after,
            1.25,
            Some(old.buffer),
        );
        let fresh = prepare_text_block(&mut fonts, MAPLE_MONO_FAMILY, &after, 1.25, None);
        let observed = |block: &PreparedBlock| {
            block
                .buffer
                .layout_runs()
                .flat_map(|run| {
                    run.glyphs.iter().map(move |glyph| {
                        (
                            glyph.physical((0.0, run.line_y), 1.0).cache_key,
                            glyph.x,
                            glyph.w,
                            glyph.color_opt,
                        )
                    })
                })
                .collect::<Vec<_>>()
        };
        assert!(!observed(&fresh).is_empty());
        assert_eq!(observed(&reused), observed(&fresh));
    }

    #[test]
    fn overlay_reuses_alternating_layouts_at_new_positions() {
        let normal = TextBlock {
            text: "unchanged row".into(),
            spans: Vec::new(),
            left: 12.0,
            top: 24.0,
            width: 250.0,
            height: 24.0,
            color: [255; 4],
            font_size: 14.0,
            line_height: 18.0,
        };
        let mut selected = normal.clone();
        selected.spans.push(TextSpan {
            text: normal.text.clone(),
            color: normal.color,
            bold: true,
            italic: false,
        });
        let mut moved = normal.clone();
        moved.top = 48.0;
        let mut fonts = FontSystem::new();
        let (mut previous, mut prepared, mut history) = (None, Vec::new(), VecDeque::new());
        for block in [normal.clone(), selected.clone(), moved] {
            assert!(update_prepared_text_blocks(
                &mut fonts,
                "monospace",
                1.0,
                &mut previous,
                &mut prepared,
                vec![block],
                Some(&mut history)
            ));
        }
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].0, selected);
        assert_eq!(prepared[0].top, 48.0);
        assert_eq!(prepared[0].buffer.lines[0].text(), normal.text);
    }

    #[test]
    fn renderer_defaults_have_a_window_title_and_gpu_backend() {
        let attributes = default_window_attributes();
        assert_eq!(attributes.title, "wmcterm");
        assert!(!preferred_backends().is_empty());
    }

    #[test]
    fn converts_configured_srgb_colors_for_the_gpu_target() {
        assert!((srgb_byte_to_linear(0) - 0.0).abs() < f32::EPSILON);
        assert!((srgb_byte_to_linear(255) - 1.0).abs() < f32::EPSILON);
        assert!((srgb_byte_to_linear(30) - 0.012_983).abs() < 0.000_01);
        let converted = rgba_to_gpu([30, 30, 46, 128]);
        assert!((converted[3] - 128.0 / 255.0).abs() < f32::EPSILON);
    }

    #[test]
    fn chinese_fallbacks_prefer_terminal_monospace_fonts() {
        let simplified = cjk_terminal_fallbacks("zh_CN.UTF-8");
        assert_eq!(simplified[0], "Maple Mono Normal NF CN");
        assert_eq!(simplified[1], "Sarasa Mono SC");
        assert_eq!(simplified[3], "Noto Sans Mono CJK SC");
        assert_eq!(simplified[4], "WenQuanYi Zen Hei Mono");

        let traditional = cjk_terminal_fallbacks("zh-Hant");
        assert_eq!(traditional[0], "Sarasa Mono TC");
        assert_eq!(traditional[2], "Noto Sans Mono CJK TC");

        let hong_kong = cjk_terminal_fallbacks("zh_HK.UTF-8");
        assert_eq!(hong_kong[0], "Sarasa Mono HC");
        assert_eq!(hong_kong[2], "Noto Sans Mono CJK HK");
    }

    #[test]
    fn east_asian_locale_selects_matching_glyph_variant() {
        assert_eq!(cjk_terminal_fallbacks("ja_JP")[0], "Sarasa Mono J");
        assert_eq!(cjk_terminal_fallbacks("ko_KR")[0], "D2Coding");
        assert_eq!(
            cjk_terminal_fallbacks("en_US")[0],
            "Maple Mono Normal NF CN"
        );
    }

    #[test]
    fn renderer_uses_the_same_terminal_cell_width_factor_as_layout() {
        assert!((16.0 * TERMINAL_CELL_WIDTH_FACTOR - 9.6).abs() < f32::EPSILON);
    }

    #[test]
    fn transparent_surfaces_prefer_premultiplied_alpha() {
        let modes = [
            CompositeAlphaMode::Opaque,
            CompositeAlphaMode::PreMultiplied,
            CompositeAlphaMode::PostMultiplied,
            CompositeAlphaMode::Inherit,
        ];
        assert_eq!(
            select_alpha_mode(true, &modes),
            CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(select_alpha_mode(false, &modes), CompositeAlphaMode::Opaque);
    }

    #[test]
    fn transparent_surfaces_fall_back_only_to_supported_modes() {
        assert_eq!(
            select_alpha_mode(
                true,
                &[CompositeAlphaMode::Opaque, CompositeAlphaMode::Inherit]
            ),
            CompositeAlphaMode::Inherit
        );
        assert_eq!(
            select_alpha_mode(true, &[CompositeAlphaMode::Opaque]),
            CompositeAlphaMode::Opaque
        );
    }

    #[test]
    fn rectangle_vertices_scale_logical_coordinates_to_physical_pixels() {
        let rect = RectBlock {
            left: 10.0,
            top: 20.0,
            width: 30.0,
            height: 40.0,
            color: [255, 0, 0, 255],
        };
        let logical = rect_vertices(&[rect], 100, 100, 1.0);
        let hidpi = rect_vertices(&[rect], 200, 200, 2.0);
        assert_eq!(logical, hidpi);
        assert_eq!(logical[0].position, [-0.8, 0.6]);
        assert!((logical[2].position[0] + 0.2).abs() < f32::EPSILON * 2.0);
        assert!((logical[2].position[1] + 0.2).abs() < f32::EPSILON * 2.0);
    }

    #[test]
    fn invalid_scale_factors_fall_back_to_one() {
        assert_eq!(normalize_scale_factor(0.0), 1.0);
        assert_eq!(normalize_scale_factor(-2.0), 1.0);
        assert_eq!(normalize_scale_factor(f64::NAN), 1.0);
        assert_eq!(normalize_scale_factor(1.5), 1.5);
    }
}
