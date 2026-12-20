use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache,
    TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use wgpu::{
    BlendComponent, BlendFactor, BlendOperation, BlendState, BufferAddress, BufferDescriptor,
    BufferUsages, ColorTargetState, ColorWrites, CommandEncoderDescriptor,
    DeviceDescriptor, Extent3d, FragmentState, Instance, InstanceDescriptor, LoadOp, MultisampleState,
    Operations, Origin3d, PipelineCompilationOptions, PipelineLayoutDescriptor,
    PrimitiveState, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor,
    RequestAdapterOptions, SamplerDescriptor, ShaderModuleDescriptor, ShaderSource,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
    VertexAttribute, VertexBufferLayout, VertexFormat, VertexState, VertexStepMode,
};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

// ───────────────────────── 场景数据 ─────────────────────────

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ShapeInstance {
    pub rect: [f32; 4],   // 物理像素 x,y,w,h
    pub color: [f32; 4],  // 非预乘 RGBA 0..1
    pub params: [f32; 4], // x=圆角半径(px), y=描边宽度(px), z,w 预留
    pub border: [f32; 4], // 描边色 RGBA
}

#[derive(Clone, Debug)]
pub struct GlassParams {
    pub win_w: f32,
    pub cx: f32,
    pub cy: f32,
    pub half_w: f32,
    pub half_h: f32,
    pub radii: [f32; 4], // tl,tr,br,bl 逻辑像素
    pub glass_k: f32,    // 0..1
    pub lum: f32,
    pub refraction: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ImageInstance {
    pub rect: [f32; 4],   // 物理像素 x,y,w,h
    pub params: [f32; 4], // x=圆角半径, y=透明度, z,w 预留
}

/// 当前歌曲封面（RGBA8，已裁剪缩放到方形纹理）
#[derive(Clone, Debug)]
pub struct CoverData {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub rgba: Arc<Vec<u8>>,
    pub glow: [u8; 3],
}

#[derive(Clone, Debug)]
pub struct TextSpec {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub line_h: f32,
    pub bold: bool,
    pub color: [u8; 4],
    pub max_w: f32,
    pub align: u8, // 0=left 1=center 2=right
    /// 可选裁剪区域（逻辑像素 x,y,w,h），用于歌词跑马灯/换行上移淡出
    pub clip: Option<[f32; 4]>,
}

pub struct Scene {
    pub glass: GlassParams,
    pub shapes: Vec<ShapeInstance>,
    pub images: Vec<ImageInstance>,
    pub cover: Option<CoverData>,
    pub texts: Vec<TextSpec>,
}

// ───────────────────────── Uniforms ─────────────────────────

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlassUniform {
    window: [f32; 2],
    center: [f32; 2],
    half: [f32; 2],
    _pad: [f32; 2],
    radii: [f32; 4],
    params: [f32; 4], // scale, k, valid, lum
    extra: [f32; 4],  // refraction, time, pad, pad
}

const GLASS_WGSL: &str = r#"
struct U {
    window: vec2<f32>,
    center: vec2<f32>,
    half: vec2<f32>,
    radii: vec4<f32>,
    params: vec4<f32>,
    extra: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) frag: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VSOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0)
    );
    let c = corners[vi];
    let sc = u.params.x;
    let pad = 36.0 * sc;
    let ext = u.half + vec2<f32>(pad, pad + 3.0 * sc);
    let p = u.center + vec2<f32>(c.x * ext.x, c.y * ext.y);
    var o: VSOut;
    o.pos = vec4<f32>(p.x / u.window.x * 2.0 - 1.0, 1.0 - p.y / u.window.y * 2.0, 0.0, 1.0);
    o.frag = p;
    return o;
}

fn sd_rbox(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>) -> f32 {
    var rr = r.x;
    if (p.x >= 0.0 && p.y < 0.0) { rr = r.y; }
    else if (p.x >= 0.0 && p.y >= 0.0) { rr = r.z; }
    else if (p.x < 0.0 && p.y >= 0.0) { rr = r.w; }
    let q = abs(p) - b + vec2<f32>(rr, rr);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

fn grad3(t: f32, a: f32, b: f32, c: f32, d: f32) -> f32 {
    if (t < 0.3) { return mix(a, b, t / 0.3); }
    if (t < 0.7) { return mix(b, c, (t - 0.3) / 0.4); }
    return mix(c, d, (t - 0.7) / 0.3);
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
    let sc = u.params.x;
    let k = u.params.y;
    let valid = u.params.z;
    let lum = u.params.w;
    let p = in.frag - u.center;
    let sd = sd_rbox(p, u.half, u.radii);
    let mask = clamp(0.5 - sd, 0.0, 1.0);

    // 外投影（向下偏移 5px，柔和衰减）
    let sp = in.frag - (u.center + vec2<f32>(0.0, 5.0 * sc));
    let sd_s = sd_rbox(sp, u.half, u.radii);
    let sh = pow(clamp(1.0 - max(sd_s, 0.0) / (28.0 * sc), 0.0, 1.0), 2.3) * 0.40;
    let shadow = vec4<f32>(0.0, 0.0, 0.0, sh * (1.0 - mask));
    if (sd >= 1.0) {
        return shadow;
    }

    let d = max(-sd, 0.0) / sc;        // 距边缘的逻辑像素
    let wl = u.half.x * 2.0 / sc;
    let hl = u.half.y * 2.0 / sc;
    let refr_on = u.extra.x;

    // 液态折射：边缘环带采样放大 1.46x，形成光路扭曲
    var s = 1.0;
    if (refr_on > 0.5 && valid > 0.5) {
        let depth = clamp(min(wl, hl) * 0.09, 10.0, 20.0);
        if (d < depth) {
            let t = clamp(1.0 - d / depth, 0.0, 1.0);
            let ring = clamp((floor(t * 12.0) + 0.5) / 12.0, 0.0417, 0.9583);
            s = 1.0 + 0.46 * ring * ring;
        }
    }
    let src = u.center + p / s;
    let uv = clamp(src / u.window, vec2<f32>(0.0), vec2<f32>(1.0));

    var col = vec3<f32>(0.08, 0.09, 0.12);
    if (valid > 0.5) {
        col = textureSample(tex, samp, uv).rgb;
        // 主题 tint (236,242,252,10)
        col = mix(col, vec3<f32>(236.0, 242.0, 252.0) / 255.0, 10.0 / 255.0);
        // Plus 叠层 (13,15,19)
        col += (vec3<f32>(13.0, 15.0, 19.0) / 255.0) * (0.45 + 0.55 * k);
        // 背景过亮时压暗，保证白字可读
        let dimf = clamp((lum - 0.38) / 0.62, 0.0, 1.0) * (72.0 / 255.0) * k;
        col = mix(col, vec3<f32>(8.0, 11.0, 18.0) / 255.0, dimf);
    }

    // 白底填充（展开更实，收起更透）
    col = mix(col, vec3<f32>(1.0), (16.0 / 255.0) * k);

    // 45° 对角光泽
    let gx = p.x / u.half.x;
    let gy = p.y / u.half.y;
    let g = clamp((gx + gy) * 0.25 + 0.5, 0.0, 1.0);
    var ga = 0.0;
    if (g < 0.3) { ga = (44.0 / 255.0) * (1.0 - g / 0.3); }
    else if (g > 0.7) { ga = (32.0 / 255.0) * ((g - 0.7) / 0.3); }
    col = mix(col, vec3<f32>(1.0), ga * k);

    // 四角径向光斑
    let lx = (p.x / sc) / max(wl, 1.0) + 0.5;
    let ly = (p.y / sc) / max(hl, 1.0) + 0.5;
    let glf = clamp((k - 0.35) / 0.65, 0.0, 1.0);
    {
        let d1 = length((vec2<f32>(lx, ly) - vec2<f32>(0.10, 0.0)) * vec2<f32>(wl, hl));
        let a1 = pow(clamp(1.0 - d1 / 170.0, 0.0, 1.0), 2.0) * (38.0 / 255.0) * glf;
        let d2 = length((vec2<f32>(lx, ly) - vec2<f32>(0.90, 0.0)) * vec2<f32>(wl, hl));
        let a2 = pow(clamp(1.0 - d2 / 120.0, 0.0, 1.0), 2.0) * (22.0 / 255.0) * glf;
        let d3 = length((vec2<f32>(lx, ly) - vec2<f32>(0.10, 1.0)) * vec2<f32>(wl, hl));
        let a3 = pow(clamp(1.0 - d3 / 120.0, 0.0, 1.0), 2.0) * (18.0 / 255.0) * glf;
        let d4 = length((vec2<f32>(lx, ly) - vec2<f32>(0.90, 1.0)) * vec2<f32>(wl, hl));
        let a4 = pow(clamp(1.0 - d4 / 170.0, 0.0, 1.0), 2.0) * (28.0 / 255.0) * glf;
        col += vec3<f32>(a1 + a2 + a3 + a4);
    }

    // 内侧湿润光晕
    let wet1 = clamp(1.0 - d / 12.0, 0.0, 1.0);
    col += vec3<f32>(1.0) * wet1 * wet1 * (16.0 / 255.0) * k;
    let wet2 = clamp(1.0 - d / 5.0, 0.0, 1.0);
    col += vec3<f32>(1.0) * wet2 * wet2 * (20.0 / 255.0) * k;

    let ty = clamp((p.y + u.half.y) / (2.0 * u.half.y), 0.0, 1.0);
    let tx = clamp((p.x + u.half.x) / (2.0 * u.half.x), 0.0, 1.0);

    // 色散（蓝 / 橙 / 青，三条边缘色）
    let disp_blue = clamp(1.0 - d / 7.0, 0.0, 1.0);
    col = mix(col, vec3<f32>(96.0, 168.0, 255.0) / 255.0, disp_blue * 0.20);
    let disp_orange = clamp(1.0 - d / 3.4, 0.0, 1.0);
    col = mix(col, vec3<f32>(255.0, 146.0, 96.0) / 255.0, disp_orange * 0.12);
    let disp_cyan = clamp(1.0 - d / 1.4, 0.0, 1.0);
    col = mix(col, vec3<f32>(150.0, 235.0, 255.0) / 255.0, disp_cyan * 0.20);

    // 内侧暗线 2.6px
    let dark_line = clamp(1.0 - abs(d - 2.6) / 1.4, 0.0, 1.0);
    col = mix(col, vec3<f32>(4.0, 8.0, 16.0) / 255.0, dark_line * (34.0 / 255.0) * k);

    // 线性高光描边 1.3px
    let rim = clamp(1.0 - d / 1.4, 0.0, 1.0);
    let hi = 0.55 + 0.45 * k;
    let rim_a = mix(210.0, 60.0, ty) / 255.0 * hi * rim;
    col = mix(col, vec3<f32>(1.0), clamp(rim_a, 0.0, 1.0));

    // 顶缘 specular（顶部 42% 高亮弧）
    let top_mask = 1.0 - smoothstep(0.38, 0.44, ty);
    var spec_a = 0.0;
    if (tx < 0.22) { spec_a = mix(0.0, 252.0, tx / 0.22); }
    else if (tx < 0.78) { spec_a = mix(252.0, 218.0, (tx - 0.22) / 0.56); }
    else { spec_a = mix(218.0, 0.0, (tx - 0.78) / 0.22); }
    let spec = clamp(1.0 - d / 2.8, 0.0, 1.0);
    col += vec3<f32>(1.0) * (spec_a / 255.0) * spec * top_mask * (0.70 + 0.30 * k);

    // 底缘反光
    let bot_mask = smoothstep(0.58, 0.64, ty);
    var bot_a = 0.0;
    if (tx < 0.30) { bot_a = mix(0.0, 55.0, tx / 0.30); }
    else if (tx < 0.70) { bot_a = mix(55.0, 40.0, (tx - 0.30) / 0.40); }
    else { bot_a = mix(40.0, 0.0, (tx - 0.70) / 0.30); }
    let bot = clamp(1.0 - d / 1.8, 0.0, 1.0);
    col += vec3<f32>(1.0) * (bot_a / 255.0) * bot * bot_mask;

    let body = vec4<f32>(col, 1.0);
    return mix(shadow, body, mask);
}
"#;

const SHAPE_WGSL: &str = r#"
struct ShapeU {
    win: vec4<f32>,
};
@group(0) @binding(0) var<uniform> su: ShapeU;

struct VSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
    @location(4) border: vec4<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
    @location(3) border: vec4<f32>,
    @builtin(instance_index) ii: u32,
) -> VSOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0)
    );
    let c = corners[vi];
    let half = rect.zw * 0.5 + vec2<f32>(2.0, 2.0);
    let center = rect.xy + rect.zw * 0.5;
    let pos = center + c * half;
    var o: VSOut;
    o.pos = vec4<f32>(pos.x / su.win.x * 2.0 - 1.0, 1.0 - pos.y / su.win.y * 2.0, 0.0, 1.0);
    o.local = c * half;
    o.size = rect.zw;
    o.color = color;
    o.params = params;
    o.border = border;
    return o;
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
    let hb = in.size * 0.5;
    let rr = min(in.params.x, min(hb.x, hb.y));
    let q = abs(in.local) - hb + vec2<f32>(rr, rr);
    let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
    let mask = clamp(0.5 - sd, 0.0, 1.0);
    if (mask <= 0.001) { discard; }
    var c = in.color;
    let bw = in.params.y;
    if (bw > 0.01) {
        let bm = clamp(bw + sd, 0.0, 1.0);
        c = mix(c, in.border, bm);
    }
    c.a *= mask;
    return vec4<f32>(c.rgb * c.a, c.a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShapeUniform {
    _win: [f32; 4],
}

const IMAGE_WGSL: &str = r#"
struct ImageU {
    win: vec4<f32>,
};
@group(0) @binding(0) var<uniform> iu: ImageU;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) params: vec4<f32>,
    @location(3) uv: vec2<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) params: vec4<f32>,
) -> VSOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0)
    );
    let c = corners[vi];
    let half = rect.zw * 0.5 + vec2<f32>(1.5, 1.5);
    let center = rect.xy + rect.zw * 0.5;
    let p = center + c * half;
    var o: VSOut;
    o.pos = vec4<f32>(p.x / iu.win.x * 2.0 - 1.0, 1.0 - p.y / iu.win.y * 2.0, 0.0, 1.0);
    o.local = c * half;
    o.size = rect.zw;
    o.params = params;
    let n = (c + vec2<f32>(1.0, 1.0)) * 0.5;
    o.uv = n;
    return o;
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
    let hb = in.size * 0.5;
    let rr = min(in.params.x, min(hb.x, hb.y));
    let q = abs(in.local) - hb + vec2<f32>(rr, rr);
    let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
    let mask = clamp(0.5 - sd, 0.0, 1.0);
    if (mask <= 0.001) { discard; }
    let c = textureSample(tex, samp, in.uv);
    let a = c.a * in.params.y * mask;
    return vec4<f32>(c.rgb * a, a);
}
"#;

struct TextEntry {
    buf: Buffer,
    width: f32,
}

pub struct RenderOutput {
    pub width: u32,
    pub height: u32,
    /// 预乘 alpha 的 RGBA8（sRGB 空间）
    pub pixels: Vec<u8>,
}

pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    out_w: u32,
    out_h: u32,
    out_tex: wgpu::Texture,
    out_view: wgpu::TextureView,
    readback_buf: wgpu::Buffer,
    padded_bpr: u32,
    format: TextureFormat,

    glass_pipeline: wgpu::RenderPipeline,
    glass_bind_group: wgpu::BindGroup,
    glass_uniform_buf: wgpu::Buffer,
    backdrop_tex: wgpu::Texture,

    shape_pipeline: wgpu::RenderPipeline,
    shape_bind_group: wgpu::BindGroup,
    shape_uniform_buf: wgpu::Buffer,
    shape_buf: wgpu::Buffer,
    shape_capacity: usize,
    shape_count: usize,

    image_pipeline: wgpu::RenderPipeline,
    image_bgl: wgpu::BindGroupLayout,
    image_uniform_buf: wgpu::Buffer,
    image_buf: wgpu::Buffer,
    image_capacity: usize,
    image_count: usize,
    cover_tex: wgpu::Texture,
    cover_view: wgpu::TextureView,
    cover_bind_group: wgpu::BindGroup,
    cover_sampler: wgpu::Sampler,
    cover_key: Option<u64>,

    font_system: FontSystem,
    ui_font: String,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text_renderer: TextRenderer,
    text_cache: HashMap<u64, TextEntry>,

    has_backdrop: bool,
}

impl Renderer {
    pub async fn new(window: Arc<Window>, event_loop: &ActiveEventLoop) -> Result<Self, String> {
        let physical_size = window.inner_size();
        let instance = Instance::new(InstanceDescriptor::new_with_display_handle(Box::new(
            event_loop.owned_display_handle(),
        )));
        let adapter = instance
            .request_adapter(&RequestAdapterOptions::default())
            .await
            .map_err(|e| format!("找不到可用的 GPU 适配器: {e:?}"))?;
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor::default())
            .await
            .map_err(|e| format!("GPU 设备初始化失败: {e:?}"))?;
        eprintln!("[gfx] adapter={:?}", adapter.get_info().name);

        let format = TextureFormat::Rgba8Unorm;
        let out_w = physical_size.width.max(1);
        let out_h = physical_size.height.max(1);
        let padded_bpr = (out_w * 4).div_ceil(256) * 256;
        let out_tex = device.create_texture(&TextureDescriptor {
            label: Some("output_rgba"),
            size: Extent3d {
                width: out_w,
                height: out_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&TextureViewDescriptor::default());
        let readback_buf = device.create_buffer(&BufferDescriptor {
            label: Some("readback"),
            size: (padded_bpr * out_h) as BufferAddress,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        // ── 背景纹理 ──
        let backdrop_tex = device.create_texture(&TextureDescriptor {
            label: Some("backdrop"),
            size: Extent3d {
                width: 450,
                height: 340,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let backdrop_view = backdrop_tex.create_view(&TextureViewDescriptor::default());
        let backdrop_sample = device.create_sampler(&SamplerDescriptor {
            label: Some("backdrop_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        // ── 玻璃管线 ──
        let glass_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("glass_shader"),
            source: ShaderSource::Wgsl(GLASS_WGSL.into()),
        });
        let glass_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let glass_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("glass_layout"),
            bind_group_layouts: &[Some(&glass_bgl)],
            immediate_size: 0,
        });
        let glass_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("glass_uniform"),
            size: std::mem::size_of::<GlassUniform>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let premul_blend = BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
        };
        let glass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass_pipeline"),
            layout: Some(&glass_layout),
            vertex: VertexState {
                module: &glass_shader,
                entry_point: Some("vs"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &glass_shader,
                entry_point: Some("fs"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(premul_blend),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let glass_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass_bg"),
            layout: &glass_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: glass_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&backdrop_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&backdrop_sample),
                },
            ],
        });

        // ── 图形管线 ──
        let shape_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("shape_shader"),
            source: ShaderSource::Wgsl(SHAPE_WGSL.into()),
        });
        let shape_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shape_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let shape_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("shape_layout"),
            bind_group_layouts: &[Some(&shape_bgl)],
            immediate_size: 0,
        });
        let shape_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("shape_uniform"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shape_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shape_bg"),
            layout: &shape_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: shape_uniform_buf.as_entire_binding(),
            }],
        });
        let shape_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shape_pipeline"),
            layout: Some(&shape_layout),
            vertex: VertexState {
                module: &shape_shader,
                entry_point: Some("vs"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<ShapeInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 32,
                            shader_location: 2,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 48,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shape_shader,
                entry_point: Some("fs"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(premul_blend),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let shape_capacity = 256usize;
        let shape_buf = device.create_buffer(&BufferDescriptor {
            label: Some("shape_instances"),
            size: (shape_capacity * std::mem::size_of::<ShapeInstance>()) as BufferAddress,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // ── 封面图片管线 ──
        let image_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("image_shader"),
            source: ShaderSource::Wgsl(IMAGE_WGSL.into()),
        });
        let image_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let image_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("image_layout"),
            bind_group_layouts: &[Some(&image_bgl)],
            immediate_size: 0,
        });
        let image_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("image_uniform"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cover_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("cover_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let cover_tex = device.create_texture(&TextureDescriptor {
            label: Some("cover_tex"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let cover_view = cover_tex.create_view(&TextureViewDescriptor::default());
        let make_cover_bg = |view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("image_bg"),
                layout: &image_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: image_uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&cover_sampler),
                    },
                ],
            })
        };
        let cover_bind_group = make_cover_bg(&cover_view);
        let image_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("image_pipeline"),
            layout: Some(&image_layout),
            vertex: VertexState {
                module: &image_shader,
                entry_point: Some("vs"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                    ],
                })],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &image_shader,
                entry_point: Some("fs"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(premul_blend),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let image_capacity = 16usize;
        let image_buf = device.create_buffer(&BufferDescriptor {
            label: Some("image_instances"),
            size: (image_capacity * std::mem::size_of::<ImageInstance>()) as BufferAddress,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // ── 文字 ──
        let mut font_system = FontSystem::new();
        // 预热默认字体，减少首帧卡顿
        let _ = font_system.db_mut();
        // 全局界面字体：原神汉字 + Whimscape 桌面字体（找不到时回退微软雅黑 UI）
        let custom_font_path = std::path::Path::new(
            r"C:\Users\Plume\AppData\Local\Microsoft\Windows\Fonts\原神汉字+Whimscape桌面字体.ttf",
        );
        // 字体内部 Typographic Family 名为 HYWenHei（中文名 汉仪文黑），
        // 这是该 TTF 在 fontdb 中的首选 family 名。
        let custom_family = "HYWenHei";
        let fallback_family = "Microsoft YaHei UI";
        let load_res = font_system.db_mut().load_font_file(custom_font_path);
        let has_custom = match &load_res {
            Ok(()) => font_system
                .db()
                .faces()
                .any(|f| f.families.iter().any(|(name, _)| name == custom_family)),
            Err(e) => {
                eprintln!("[gfx] 字体文件读取失败: {e}");
                false
            }
        };
        if load_res.is_ok() && !has_custom {
            let found: Vec<String> = font_system
                .db()
                .faces()
                .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
                .filter(|n| n.contains("Whimscape") || n.contains("原神") || n.contains("Genshin") || n.contains("HYWenHei") || n.contains("汉仪"))
                .collect();
            eprintln!("[gfx] 字体已读入但未匹配到 family={custom_family:?}，候选: {found:?}");
        }
        let ui_font = if has_custom {
            eprintln!("[gfx] 使用全局字体: {custom_family}");
            custom_family.to_string()
        } else {
            eprintln!("[gfx] 未找到原神桌面字体，回退到 {fallback_family}");
            fallback_family.to_string()
        };
        let swash_cache = SwashCache::new();
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::new(&device, &queue, &cache, format);
        let text_renderer = TextRenderer::new(&mut atlas, &device, MultisampleState::default(), None);

        Ok(Self {
            device,
            queue,
            out_w,
            out_h,
            out_tex,
            out_view,
            readback_buf,
            padded_bpr,
            format,
            glass_pipeline,
            glass_bind_group,
            glass_uniform_buf,
            backdrop_tex,
            shape_pipeline,
            shape_bind_group,
            shape_uniform_buf,
            shape_buf,
            shape_capacity,
            shape_count: 0,
            image_pipeline,
            image_bgl,
            image_uniform_buf,
            image_buf,
            image_capacity,
            image_count: 0,
            cover_tex,
            cover_view,
            cover_bind_group,
            cover_sampler,
            cover_key: None,
            font_system,
            ui_font,
            swash_cache,
            viewport,
            atlas,
            text_renderer,
            text_cache: HashMap::new(),
            has_backdrop: false,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if width == self.out_w && height == self.out_h {
            return;
        }
        self.out_w = width;
        self.out_h = height;
        self.padded_bpr = (width * 4).div_ceil(256) * 256;
        self.out_tex = self.device.create_texture(&TextureDescriptor {
            label: Some("output_rgba"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: self.format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.out_view = self.out_tex.create_view(&TextureViewDescriptor::default());
        self.readback_buf = self.device.create_buffer(&BufferDescriptor {
            label: Some("readback"),
            size: (self.padded_bpr * height) as BufferAddress,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
    }

    pub fn upload_backdrop(&mut self, frame: &crate::platform::BackdropFrame) {
        let (w, h) = (frame.w, frame.h);
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.backdrop_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &frame.pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((w * 4) as u32),
                rows_per_image: Some(h as u32),
            },
            Extent3d {
                width: w as u32,
                height: h as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    fn ensure_text(&mut self, spec: &TextSpec, scale: f32) -> u64 {
        let key = text_key(spec, scale);
        if self.text_cache.contains_key(&key) {
            return key;
        }
        // 简单容量控制，避免缓存无限增长
        if self.text_cache.len() > 500 {
            self.text_cache.clear();
        }
        let font_px = spec.size * scale;
        let line_px = (spec.line_h * scale).max(font_px * 1.15);
        let mut buf = Buffer::new(&mut self.font_system, Metrics::new(font_px, line_px));
        buf.set_size(Some(spec.max_w * scale), None);
        buf.set_wrap(Wrap::None);
        buf.set_ellipsize(glyphon::cosmic_text::Ellipsize::End(
            glyphon::cosmic_text::EllipsizeHeightLimit::Lines(1),
        ));
        let mut attrs = Attrs::new().family(Family::Name(self.ui_font.as_str()));
        if spec.bold {
            attrs = attrs.weight(Weight::BOLD);
        }
        buf.set_text(&spec.text, &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.font_system, false);
        let (mut width, mut height) = (0.0f32, 0.0f32);
        for run in buf.layout_runs() {
            width = width.max(run.line_w);
            height = height.max(run.line_top + run.line_height);
        }
        self.text_cache.insert(
            key,
            TextEntry {
                buf,
                width,
            },
        );
        key
    }

    pub fn render(
        &mut self,
        scene: &Scene,
        backdrop: Option<&crate::platform::BackdropFrame>,
    ) -> Result<RenderOutput, String> {
        if let Some(f) = backdrop {
            self.upload_backdrop(f);
            self.has_backdrop = true;
        }
        let scale = self.window_scale(scene);
        let win_w = self.out_w as f32;
        let win_h = self.out_h as f32;
        let g = &scene.glass;
        let uniform = GlassUniform {
            window: [win_w, win_h],
            center: [g.cx * scale, g.cy * scale],
            half: [g.half_w * scale, g.half_h * scale],
            _pad: [0.0, 0.0],
            radii: [
                g.radii[0] * scale,
                g.radii[1] * scale,
                g.radii[2] * scale,
                g.radii[3] * scale,
            ],
            params: [scale, g.glass_k, if self.has_backdrop { 1.0 } else { 0.0 }, g.lum],
            extra: [if g.refraction { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
        };
        self.queue
            .write_buffer(&self.glass_uniform_buf, 0, bytemuck::bytes_of(&uniform));
        let shape_u: [f32; 4] = [win_w, win_h, scale, 0.0];
        self.queue
            .write_buffer(&self.shape_uniform_buf, 0, bytemuck::cast_slice(&shape_u));

        // 封面纹理：仅在曲目封面变化时上传
        if let Some(cover) = &scene.cover {
            if self.cover_key != Some(cover.id) && cover.w > 0 && cover.h > 0 {
                let tex = self.device.create_texture(&TextureDescriptor {
                    label: Some("cover_tex"),
                    size: Extent3d {
                        width: cover.w,
                        height: cover.h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Rgba8Unorm,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                self.queue.write_texture(
                    TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: Origin3d::ZERO,
                        aspect: TextureAspect::All,
                    },
                    &cover.rgba,
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cover.w * 4),
                        rows_per_image: Some(cover.h),
                    },
                    Extent3d {
                        width: cover.w,
                        height: cover.h,
                        depth_or_array_layers: 1,
                    },
                );
                let view = tex.create_view(&TextureViewDescriptor::default());
                self.cover_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("image_bg"),
                    layout: &self.image_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.image_uniform_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.cover_sampler),
                        },
                    ],
                });
                self.cover_tex = tex;
                self.cover_view = view;
                self.cover_key = Some(cover.id);
            }
        }
        let image_u: [f32; 4] = [win_w, win_h, scale, 0.0];
        self.queue
            .write_buffer(&self.image_uniform_buf, 0, bytemuck::cast_slice(&image_u));
        self.image_count = scene.images.len();
        if !scene.images.is_empty() {
            if scene.images.len() > self.image_capacity {
                self.image_capacity = scene.images.len().next_power_of_two();
                self.image_buf = self.device.create_buffer(&BufferDescriptor {
                    label: Some("image_instances"),
                    size: (self.image_capacity * std::mem::size_of::<ImageInstance>()) as BufferAddress,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue
                .write_buffer(&self.image_buf, 0, bytemuck::cast_slice(&scene.images));
        }

        // 图形实例（已是物理像素）
        self.shape_count = scene.shapes.len();
        if !scene.shapes.is_empty() {
            if scene.shapes.len() > self.shape_capacity {
                self.shape_capacity = scene.shapes.len().next_power_of_two();
                self.shape_buf = self.device.create_buffer(&BufferDescriptor {
                    label: Some("shape_instances"),
                    size: (self.shape_capacity * std::mem::size_of::<ShapeInstance>()) as BufferAddress,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue
                .write_buffer(&self.shape_buf, 0, bytemuck::cast_slice(&scene.shapes));
        }

        // 文字准备
        let keys: Vec<u64> = scene
            .texts
            .iter()
            .map(|s| self.ensure_text(s, scale))
            .collect();
        self.viewport.update(
            &self.queue,
            Resolution {
                width: self.out_w,
                height: self.out_h,
            },
        );
        let areas: Vec<TextArea> = scene
            .texts
            .iter()
            .zip(keys.iter())
            .filter_map(|(spec, key)| {
                let entry = self.text_cache.get(key)?;
                let offset_x = match spec.align {
                    1 => -entry.width * 0.5,
                    2 => -entry.width,
                    _ => 0.0,
                };
                Some(TextArea {
                    buffer: &entry.buf,
                    left: (spec.x * scale + offset_x).round(),
                    top: (spec.y * scale).round(),
                    scale: 1.0,
                    bounds: match spec.clip {
                        Some([cx, cy, cw, ch]) => TextBounds {
                            left: (cx * scale).floor().max(0.0) as i32,
                            top: (cy * scale).floor().max(0.0) as i32,
                            right: ((cx + cw) * scale).ceil().min(win_w) as i32,
                            bottom: ((cy + ch) * scale).ceil().min(win_h) as i32,
                        },
                        None => TextBounds {
                            left: 0,
                            top: 0,
                            right: win_w as i32,
                            bottom: win_h as i32,
                        },
                    },
                    default_color: Color::rgba(
                        spec.color[0],
                        spec.color[1],
                        spec.color[2],
                        spec.color[3],
                    ),
                    custom_glyphs: &[],
                })
            })
            .collect();
        if !areas.is_empty() {
            if let Err(e) = self.text_renderer.prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                areas,
                &mut self.swash_cache,
            ) {
                return Err(format!("文字准备失败: {e:?}"));
            }
        }

        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("main_pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.glass_pipeline);
            pass.set_bind_group(0, &self.glass_bind_group, &[]);
            pass.draw(0..6, 0..1);
            if self.shape_count > 0 {
                pass.set_pipeline(&self.shape_pipeline);
                pass.set_bind_group(0, &self.shape_bind_group, &[]);
                pass.set_vertex_buffer(0, self.shape_buf.slice(..));
                pass.draw(0..6, 0..self.shape_count as u32);
            }
            if self.image_count > 0 && scene.cover.is_some() {
                pass.set_pipeline(&self.image_pipeline);
                pass.set_bind_group(0, &self.cover_bind_group, &[]);
                pass.set_vertex_buffer(0, self.image_buf.slice(..));
                pass.draw(0..6, 0..self.image_count as u32);
            }
            if !scene.texts.is_empty() {
                let _ = self.text_renderer.render(&self.atlas, &self.viewport, &mut pass);
            }
        }
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &self.out_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &self.readback_buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bpr),
                    rows_per_image: None,
                },
            },
            Extent3d {
                width: self.out_w,
                height: self.out_h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        self.atlas.trim();

        // 同步读回，交给 UpdateLayeredWindow 做逐像素透明合成
        let (tx, rx) = std::sync::mpsc::channel();
        self.readback_buf
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        match rx.recv() {
            Ok(Ok(())) => {}
            _ => return Err("读回帧缓冲失败".into()),
        }
        let out = {
            let data = self
                .readback_buf
                .slice(..)
                .get_mapped_range()
                .map_err(|e| format!("映射读回缓冲失败: {e:?}"))?;
            let row = (self.out_w * 4) as usize;
            let padded = self.padded_bpr as usize;
            let mut pixels = vec![0u8; row * self.out_h as usize];
            for y in 0..self.out_h as usize {
                let src = &data[y * padded..y * padded + row];
                let dst = &mut pixels[y * row..(y + 1) * row];
                // RGBA -> BGRA（DIB 32bpp 为 BGRA，预乘 alpha 不变）
                for x in 0..self.out_w as usize {
                    dst[x * 4] = src[x * 4 + 2];
                    dst[x * 4 + 1] = src[x * 4 + 1];
                    dst[x * 4 + 2] = src[x * 4];
                    dst[x * 4 + 3] = src[x * 4 + 3];
                }
            }
            pixels
        };
        self.readback_buf.unmap();
        Ok(RenderOutput {
            width: self.out_w,
            height: self.out_h,
            pixels: out,
        })
    }

    fn window_scale(&self, scene: &Scene) -> f32 {
        if scene.glass.win_w > 1.0 {
            self.out_w as f32 / 900.0
        } else {
            1.0
        }
    }
}

fn text_key(spec: &TextSpec, scale: f32) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    spec.text.hash(&mut h);
    spec.size.to_bits().hash(&mut h);
    spec.line_h.to_bits().hash(&mut h);
    spec.bold.hash(&mut h);
    spec.max_w.to_bits().hash(&mut h);
    scale.to_bits().hash(&mut h);
    h.finish()
}

#[allow(dead_code)]
fn _unused(_: ShapeUniform, _: &dyn Fn() -> BufferAddress) {}