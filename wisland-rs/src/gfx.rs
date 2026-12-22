use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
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
    /// Create 主题：不透明羊皮纸平涂面板 + 深色细双线框（不走液态玻璃/背景采样）。
    pub solid: bool,
    /// 车票存根式拼接：在主玻璃拼接线上下（或左右）边缘切出两个小内凹半圆缺口。
    /// seam_x/seam_y 是拼接线相对玻璃中心的逻辑像素偏移，notch_r 为缺口半径；
    /// seam_axis = 0 表示竖向拼接线（缺口在上下边），1 表示横向拼接线（缺口在左右边）。
    pub seam_x: f32,
    pub seam_y: f32,
    pub notch_r: f32,
    pub seam_axis: f32,
    /// 收起态天气特效：0 无 / 1 雨 / 2 雪 / 3 炎热烧角 / 4 阴天云朵 / 5 大雾灯笼
    pub fx: f32,
    pub fx_k: f32,
    /// 天气特效动画时间（秒，模 3600，保证动画无缝循环）
    pub time: f32,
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
    /// 0 = 全局界面字体（原神汉字），1 = Segoe Fluent Icons 图标字体
    pub font: u8,
}

pub struct Scene {
    pub glass: GlassParams,
    /// 附带的小块玻璃（收起态被占用时左侧分裂出的时间胶囊）
    pub aux_glass: Option<GlassParams>,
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
    extra: [f32; 4],  // refraction, solid, fx(天气特效), fx_k
    seam: [f32; 4],   // seam_x, seam_y, notch_r（物理像素）, axis(0=竖缝,1=横缝)
}

const GLASS_WGSL: &str = r#"
struct U {
    window: vec2<f32>,
    center: vec2<f32>,
    half: vec2<f32>,
    /// x = 天气特效动画时间（秒），y 预留
    fx_time: vec2<f32>,
    radii: vec4<f32>,
    params: vec4<f32>,
    extra: vec4<f32>,
    seam: vec4<f32>,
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

// 车票式轮廓：圆角矩形 + 拼接线两端的小内凹缺口。
fn sd_shape(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>, seam: vec4<f32>) -> f32 {
    var sd = sd_rbox(p, b, r);
    if (seam.z > 0.3) {
        let notch = seam.z;
        var cut = 1e9;
        if (seam.w < 0.5) {
            let d1 = length(p - vec2<f32>(seam.x, -b.y)) - notch;
            let d2 = length(p - vec2<f32>(seam.x,  b.y)) - notch;
            cut = min(d1, d2);
        } else {
            let d1 = length(p - vec2<f32>(-b.x, seam.y)) - notch;
            let d2 = length(p - vec2<f32>( b.x, seam.y)) - notch;
            cut = min(d1, d2);
        }
        // 减去圆形区域 = 与圆内部 SDF 取反向后的最大值
        sd = max(sd, -cut);
    }
    return sd;
}

// 平滑并集：让烧毁缺口由几块圆弧自然融合成一条连续柔和的不规则焦边
fn smin_fx(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

// 炎热天气：右上角烧掉一块的纸片缺口（多圆平滑并集，边缘没有生硬折角）
fn fx_burn_sdf(p: vec2<f32>, b: vec2<f32>, sc: f32) -> f32 {
    let c1 = length(p - vec2<f32>(b.x - 19.0 * sc, -b.y + 4.0 * sc)) - 18.0 * sc;
    let c2 = length(p - vec2<f32>(b.x - 32.0 * sc, -b.y + 5.0 * sc)) - 9.0 * sc;
    let c3 = length(p - vec2<f32>(b.x - 5.0 * sc,  -b.y + 21.0 * sc)) - 9.5 * sc;
    let c4 = length(p - vec2<f32>(b.x - 26.0 * sc, -b.y + 15.0 * sc)) - 8.0 * sc;
    let m1 = smin_fx(c1, c2, 9.0 * sc);
    let m2 = smin_fx(m1, c3, 8.0 * sc);
    return smin_fx(m2, c4, 7.0 * sc);
}

// 天气特效辅助：确定性伪随机
fn hash11(n: f32) -> f32 {
    return fract(sin(n * 127.1 + 311.7) * 43758.5453);
}

// 阴天底部大云朵：多个圆并集 + 底边横条，SDF 负值为云内。
fn fx_cloud_big_sdf(
    p: vec2<f32>,
    b: vec2<f32>,
    cx01: f32,
    w: f32,
    h: f32,
    sc: f32,
    dx: f32,
    dy: f32,
) -> f32 {
    let px = p.x + b.x;
    let bottom = b.y - 0.5 * sc - dy;
    let cx = cx01 * 2.0 * b.x + dx;
    let c1 = length(vec2<f32>(px - (cx - w * 0.34), p.y - (bottom - h * 0.27))) - h * 0.46;
    let c2 = length(vec2<f32>(px - (cx - w * 0.12), p.y - (bottom - h * 0.58))) - h * 0.66;
    let c3 = length(vec2<f32>(px - (cx + w * 0.16), p.y - (bottom - h * 0.50))) - h * 0.60;
    let c4 = length(vec2<f32>(px - (cx + w * 0.36), p.y - (bottom - h * 0.26))) - h * 0.40;
    let bar = max(abs(px - cx) - w * 0.50, max((bottom - h * 0.26) - p.y, p.y - bottom));
    return min(min(c1, c2), min(c3, min(c4, bar)));
}

// 单朵半透明双色灰云：上部偏亮、下部偏暗，硬边平涂 + 平滑漂移。
fn cloud_layer(
    col: vec3<f32>,
    p: vec2<f32>,
    b: vec2<f32>,
    cx01: f32,
    w: f32,
    h: f32,
    sc: f32,
    dx: f32,
    dy: f32,
    alpha: f32,
    dark_g: f32,
    light_g: f32,
    fxk: f32,
) -> vec3<f32> {
    let sd = fx_cloud_big_sdf(p, b, cx01, w, h, sc, dx, dy);
    let aa = 1.0 * sc;
    let cov = clamp(0.5 - sd / aa, 0.0, 1.0);
    if (cov <= 0.0) {
        return col;
    }
    let bottom = b.y - 0.5 * sc - dy;
    let top_light = p.y < bottom - h * 0.42;
    let gg = select(dark_g, light_g, top_light);
    let c = vec3<f32>(gg, gg * 0.985, gg * 0.96);
    return mix(col, c, cov * alpha * fxk);
}

// 雨天：一条竖向窄条，颜色从上到下由奶油色渐变到存根紫铜红；缓慢摆动呼吸。
fn rain_strip(
    col: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    cx01: f32,
    hw: f32,
    top01: f32,
    len01: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    cream: vec3<f32>,
    copper: vec3<f32>,
) -> vec3<f32> {
    let phase = cx01 * 23.0;
    let cx = (cx01 + 0.011 * sin(wt * 0.5 + phase)) * w;
    let len = len01 * h * (0.90 + 0.10 * sin(wt * 0.25 + phase * 1.3));
    let top = (top01 + 0.04 * (0.5 + 0.5 * sin(wt * 0.25 + phase * 0.7))) * h;
    let yy = py - top;
    if (yy < 0.0 || yy > len) {
        return col;
    }
    let dx = abs(px - cx);
    let hwp = hw * sc;
    let edge = clamp((hwp - dx) / (1.1 * sc) + 0.5, 0.0, 1.0);
    let cap = clamp(yy / (2.2 * sc), 0.0, 1.0)
        * clamp((len - yy) / (2.2 * sc), 0.0, 1.0);
    let gt = clamp(yy / max(len, 0.001), 0.0, 1.0);
    let strip = mix(cream, copper, gt);
    // 顶部奶油色轻、底部存根红更实，让渐变窄条从浅到深更清楚
    let aa = mix(0.24, 0.84, gt) * (1.0 + 0.08 * sin(wt * 0.5 + phase * 1.7));
    return mix(col, strip, edge * cap * clamp(aa, 0.0, 1.0) * fxk);
}

// 雪天：不规则冰挂（长短/粗细/偏斜/弯曲都不同），带缓慢的冰面闪烁。
fn snow_icicle(
    col: vec3<f32>,
    px: f32,
    depth: f32,
    cx: f32,
    len: f32,
    halfw: f32,
    lean: f32,
    wave: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    hi: vec3<f32>,
    mid: vec3<f32>,
    sh: vec3<f32>,
) -> vec3<f32> {
    if (depth < 0.0 || depth > len) {
        return col;
    }
    let t = clamp(depth / max(len, 0.001), 0.0, 1.0);
    let center = cx + lean * t * t + wave * sin(t * 3.2) * 0.5;
    let dx = px - center;
    let wdt = halfw
        * pow(max(1.0 - t, 0.0), 0.82)
        * (0.86 + 0.14 * sin(t * 9.0 + cx * 0.11));
    let aa = 0.75 * sc;
    let cov = clamp((wdt - abs(dx)) / aa + 0.5, 0.0, 1.0)
        * clamp((len - depth) / aa + 0.5, 0.0, 1.0);
    if (cov <= 0.0) {
        return col;
    }
    var ic = mid;
    if (dx < 0.0 && abs(dx) > wdt * 0.30) {
        ic = hi;
    } else if (dx > 0.0 && abs(dx) > wdt * 0.46) {
        ic = sh;
    }
    let glint = 0.88 + 0.12 * sin(wt * 1.0 + cx * 0.09);
    return mix(col, ic, cov * glint * 0.95 * fxk);
}

// 六角雪花结霜：3 条过中心直线叠成 6 臂，中心菱形高光。
fn snow_flake(
    col: vec3<f32>,
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    rot: f32,
    alpha: f32,
    aa: f32,
    col_hi: vec3<f32>,
    col_mid: vec3<f32>,
) -> vec3<f32> {
    let dx = px - cx;
    let dy = py - cy;
    if (abs(dx) > radius * 1.15 || abs(dy) > radius * 1.15) {
        return col;
    }
    var cov = 0.0;
    for (var k = 0; k < 3; k = k + 1) {
        let a = rot + f32(k) * 1.0471976;
        let lx = dx * cos(a) + dy * sin(a);
        let ly = -dx * sin(a) + dy * cos(a);
        let c1 = clamp((radius - abs(lx)) / aa + 0.5, 0.0, 1.0)
            * clamp((thick * 0.5 - abs(ly)) / aa + 0.5, 0.0, 1.0);
        cov = max(cov, c1);
    }
    if (cov <= 0.0) {
        return col;
    }
    let cc = select(col_mid, col_hi, abs(dx) + abs(dy) < radius * 0.42);
    return mix(col, cc, cov * alpha);
}

// 雪花缓慢旋转、漂浮与明暗呼吸。
fn snow_flake_anim(
    col: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    x01: f32,
    y01: f32,
    radius: f32,
    seed: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    hi: vec3<f32>,
    mid: vec3<f32>,
) -> vec3<f32> {
    let cx = x01 * w + 1.7 * sc * sin(wt * 0.5 + seed * 2.1);
    let cy = y01 * h + 1.0 * sc * sin(wt * 0.75 + seed * 1.3);
    let twinkle = 0.64 + 0.28 * sin(wt * 0.75 + seed * 3.7);
    let rr = radius * sc * (0.92 + 0.10 * sin(wt * 0.5 + seed * 1.7));
    let dir = select(-1.0, 1.0, seed > 2.5);
    let rot = wt * 0.25 * dir + seed * 1.2;
    return snow_flake(
        col,
        px,
        py,
        cx,
        cy,
        rr,
        1.5 * sc,
        rot,
        twinkle * fxk,
        0.75 * sc,
        hi,
        mid,
    );
}

// 抗锯齿矩形覆盖（像素硬边色块，灯笼/窗格用）
fn box_cov(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, aa: f32) -> f32 {
    let cx = clamp((px - x0) / aa + 0.5, 0.0, 1.0) * clamp((x1 - px) / aa + 0.5, 0.0, 1.0);
    let cy = clamp((py - y0) / aa + 0.5, 0.0, 1.0) * clamp((y1 - py) / aa + 0.5, 0.0, 1.0);
    return cx * cy;
}

// 烧焦渐变：从焦黑 → 焦褐 → 余烬暖红 → 烤黄 → 羊皮纸，连续柔和衔接
fn heat_scorch_palette(t: f32, glow: f32) -> vec3<f32> {
    let c0 = vec3<f32>(18.0, 13.0, 11.0) / 255.0;
    let c1 = vec3<f32>(50.0, 31.0, 28.0) / 255.0;
    let c2 = vec3<f32>(103.0, 56.0, 44.0) / 255.0;
    let c3 = mix(
        vec3<f32>(134.0, 58.0, 47.0) / 255.0,
        vec3<f32>(214.0, 112.0, 64.0) / 255.0,
        glow,
    );
    let c4 = vec3<f32>(194.0, 142.0, 86.0) / 255.0;
    let c5 = vec3<f32>(228.0, 200.0, 156.0) / 255.0;
    let tt = clamp(t, 0.0, 1.0);
    if (tt < 0.16) {
        return mix(c0, c1, smoothstep(0.0, 0.16, tt));
    }
    if (tt < 0.34) {
        return mix(c1, c2, smoothstep(0.16, 0.34, tt));
    }
    if (tt < 0.54) {
        return mix(c2, c3, smoothstep(0.34, 0.54, tt));
    }
    if (tt < 0.75) {
        return mix(c3, c4, smoothstep(0.54, 0.75, tt));
    }
    return mix(c4, c5, smoothstep(0.75, 1.0, tt));
}

// 非预乘颜色盖到预乘底色上
fn premul_over(bg: vec4<f32>, col: vec3<f32>, a: f32) -> vec4<f32> {
    let aa = clamp(a, 0.0, 1.0);
    return vec4<f32>(col * aa + bg.rgb * (1.0 - aa), aa + bg.a * (1.0 - aa));
}

// 灰烬碎片：一端略窄、两角带缺口的斜方小片，随旋转角翻飞
fn ash_flake_cov(dx: f32, dy: f32, rot: f32, half_len: f32, half_wid: f32, aa: f32) -> f32 {
    let c = cos(rot);
    let s = sin(rot);
    let lx = dx * c + dy * s;
    let ly = -dx * s + dy * c;
    let ux = clamp(lx / max(half_len, 0.001), -1.0, 1.0);
    let taper = 1.0 - 0.34 * ux;
    let chip = 0.26 * half_wid * smoothstep(0.18, 0.95, abs(ux));
    let wl = max(half_wid * taper - chip, 0.16 * half_wid);
    let d = max(abs(lx) - half_len, abs(ly) - wl);
    return clamp(0.5 - d / aa, 0.0, 1.0);
}

// 烧毁区的灰烬：从焦边不断升起/飘散的深灰纸灰与少量暖橙余烬，可飘出缺口到透明区域
fn heat_ash_over(
    bg_in: vec4<f32>,
    p: vec2<f32>,
    b: vec2<f32>,
    sc: f32,
    wt: f32,
    fxk: f32,
) -> vec4<f32> {
    let px = p.x + b.x;
    let py = p.y + b.y;
    let w = 2.0 * b.x;
    var bg = bg_in;
    if (px < w - 88.0 * sc || py > 72.0 * sc) {
        return bg;
    }
    let tau = 6.2831853;
    let cyc = wt * 0.15915494; // 1 单位 = 30 秒；3600 秒 = 120，整循环无缝
    for (var i = 0; i < 18; i = i + 1) {
        let fi = f32(i);
        let seed = fract(fi * 0.6180339 + 0.17 + 0.31 * hash11(fi * 1.73 + 0.4));
        let spd = 6.0 + floor(hash11(fi * 2.17 + 0.9) * 4.999);
        let age = fract(cyc * spd + seed);
        let t = age * (30.0 / spd);
        // 起火点沿右上角烧毁边缘的曲线分布
        let u = fract(fi * 0.7548777 + 0.11 + 0.23 * hash11(fi * 4.11 + 0.7));
        let b0 = vec2<f32>(w - 37.0 * sc, 0.0);
        let b1 = vec2<f32>(w - 16.0 * sc, 3.0 * sc);
        let b2 = vec2<f32>(w - 1.5 * sc, 27.0 * sc);
        let rim = mix(mix(b0, b1, u), mix(b1, b2, u), u);
        let jx = (hash11(fi * 6.31 + 1.7) - 0.5) * 4.6 * sc;
        let jy = (hash11(fi * 8.17 + 2.3) - 0.5) * 3.6 * sc;
        let base = rim + vec2<f32>(jx, jy);
        let is_ember = hash11(fi * 17.3 + 2.7) > 0.78;
        let wind_mul = select(4.8, 3.1, is_ember);
        let rise_mul = select(1.0, 1.12, is_ember);
        let wind_x = (hash11(fi * 9.37 + 0.2) - 0.35) * wind_mul;
        let rise_v = -(2.4 + 3.0 * hash11(fi * 11.1 + 0.9)) * rise_mul;
        let turb_f = 1.3 + 2.2 * hash11(fi * 12.7 + 0.4);
        let phase = seed * tau * 3.0;
        let flutter = (2.0 + 1.6 * hash11(fi * 14.3 + 1.1)) * sc
            * (0.25 + 0.75 * age) * sin(t * turb_f + phase);
        let x = base.x + wind_x * t * sc + flutter;
        let y = base.y + rise_v * t * sc
            + 1.0 * sc * (0.3 + 0.7 * age) * cos(t * turb_f * 0.8 + phase * 1.3);
        let dx = px - x;
        let dy = py - y;
        if (abs(dx) > 10.0 * sc || abs(dy) > 10.0 * sc) {
            continue;
        }
        let fade_in = smoothstep(0.0, 0.14, age);
        let fade_out = 1.0 - smoothstep(0.68, 1.0, age);
        let life_a = fade_in * fade_out;
        if (life_a <= 0.001) {
            continue;
        }
        let scale = (0.62 + 0.38 * smoothstep(0.0, 0.18, age))
            * (1.0 - 0.30 * smoothstep(0.72, 1.0, age));
        let rot0 = hash11(fi * 13.1 + 0.8) * tau;
        let spin = (hash11(fi * 15.3 + 0.5) - 0.5) * 2.8;
        let rot = rot0 + t * spin + 0.55 * sin(t * turb_f * 1.2 + phase);
        let aa = 0.8 * sc;
        if (is_ember) {
            let cov = ash_flake_cov(dx, dy, rot, 1.15 * sc * scale, 0.72 * sc * scale, aa);
            if (cov > 0.0) {
                let glow = 0.55 + 0.45 * sin(t * 6.0 + phase);
                let ecol = mix(
                    vec3<f32>(168.0, 68.0, 42.0) / 255.0,
                    vec3<f32>(255.0, 188.0, 102.0) / 255.0,
                    glow,
                );
                bg = premul_over(bg, ecol, cov * life_a * 0.92 * fxk);
            }
        } else {
            let cov = ash_flake_cov(
                dx,
                dy,
                rot,
                (1.9 + 2.7 * hash11(fi * 15.7 + 0.3)) * sc * scale,
                (0.9 + 1.1 * hash11(fi * 16.9 + 1.9)) * sc * scale,
                aa,
            );
            if (cov > 0.0) {
                let ash_light = hash11(fi * 18.1 + 3.1);
                let ash_base = mix(
                    vec3<f32>(44.0, 40.0, 38.0) / 255.0,
                    vec3<f32>(168.0, 158.0, 146.0) / 255.0,
                    ash_light * 0.85,
                );
                let ash_dim = ash_base * (0.72 + 0.20 * sin(t * 2.2 + phase));
                bg = premul_over(
                    bg,
                    ash_dim,
                    cov * life_a * (0.70 + 0.18 * ash_light) * fxk,
                );
            }
        }
    }
    return bg;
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
    let fx = u.extra.z;
    let fxk = clamp(u.extra.w, 0.0, 1.0);
    let is_heat = fx > 2.5 && fx < 3.5 && fxk > 0.01;
    var sd = sd_shape(p, u.half, u.radii, u.seam);
    let burn = fx_burn_sdf(p, u.half, sc);
    if (is_heat) {
        // 烧掉右上角：把缺口区域从车票轮廓里挖掉，边缘自然形成透明缺口
        sd = max(sd, -burn);
    }
    let mask = clamp(0.5 - sd, 0.0, 1.0);

    // Create 主题：不透明羊皮纸大底 + 1px 深色描边 + 1px 内侧细线；无渐变/玻璃/柔光/厚投影。
    if (u.extra.y > 0.5) {
        let line_a = clamp(1.25 - abs(sd), 0.0, 1.0) * (245.0 / 255.0);
        let cream = vec3<f32>(251.0, 243.0, 223.0) / 255.0; // 奶油 / 奶茶色描边
        // 车票存根区域：与控制页亮度条填充同色（CR_COPPER_LIGHT #875a4d）
        var in_stub = false;
        if (u.seam.z > 0.3) {
            if (u.seam.w < 0.5) {
                in_stub = select(p.x > u.seam.x, p.x < u.seam.x, u.seam.x < 0.0);
            } else {
                in_stub = select(p.y > u.seam.y, p.y < u.seam.y, u.seam.y < 0.0);
            }
        }
        let dark = vec3<f32>(16.0, 12.0, 10.0) / 255.0;
        let copper = vec3<f32>(135.0, 90.0, 77.0) / 255.0; // 紫铜红 #875a4d（存根底色）
        // 最外沿统一黑色描边：灵动岛与存根的外轮廓高度保持一致。
        let frame = dark;
        let wt = u.fx_time.x * 0.20943951; // 30 秒一个基准周期，3600 秒整循环无缝
        if (sd >= 1.0) {
            let early = vec4<f32>(frame * line_a, line_a);
            if (is_heat) {
                // 缺口/面板外的透明区域也要能接住飘出来的灰烬
                return heat_ash_over(early, p, u.half, sc, wt, fxk);
            }
            return early;
        }
        let d = max(-sd, 0.0);
        let paper = vec3<f32>(228.0, 204.0, 169.0) / 255.0; // 羊皮纸 #e4cca9
        var col = select(paper, copper, in_stub);
        // 内侧细线：存根保留奶油描边；右侧灵动岛/主面板改成和岛身一致的羊皮纸色（不再露出白线）
        let inner_line = clamp(1.0 - abs(d - 3.5), 0.0, 1.0) * 0.92;
        let inner_col = select(paper, cream, in_stub);
        col = mix(col, inner_col, inner_line);
        // 主描边：右侧灵动岛取存根的紫铜红；存根保持原来的黑色外框。
        let primary = select(copper, dark, in_stub);
        let edge_w = select(2.6, 1.15, in_stub);
        let edge = clamp(edge_w - d, 0.0, 1.0);
        col = mix(col, primary, edge);
        // 右侧灵动岛最外沿保留一圈细黑边，与存根的黑色外轮廓对齐高度。
        let hair = select(clamp(0.55 - d, 0.0, 1.0), 0.0, in_stub);
        col = mix(col, dark, hair);

        // ── 天气特效（仅收起态时钟车票启用；全部按时间平滑动画）──
        // 1) 雨天：几条奶油色 → 存根紫铜红的竖向渐变窄条
        if (fx > 0.5 && fx < 1.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let strip_cream = vec3<f32>(251.0, 243.0, 223.0) / 255.0;
            let strip_red = vec3<f32>(135.0, 90.0, 77.0) / 255.0;
            col = rain_strip(col, px, py, w, h, 0.095, 3.0, 0.02, 0.74, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.285, 4.0, 0.10, 0.84, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.475, 2.7, 0.03, 0.66, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.665, 3.6, 0.13, 0.80, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.865, 3.1, 0.05, 0.86, wt, sc, fxk, strip_cream, strip_red);
        }
        // 2) 雪天：不规则积雪带 + 错落冰挂 + 六角雪花结霜
        if (fx > 1.5 && fx < 2.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let depth = py;
            let ice_hi = vec3<f32>(251.0, 246.0, 234.0) / 255.0;
            let ice_mid = vec3<f32>(222.0, 235.0, 231.0) / 255.0;
            let ice_sh = vec3<f32>(143.0, 176.0, 189.0) / 255.0;
            // 不规则顶部积雪带（厚度随位置缓慢起伏）
            let cap = (2.1
                + 0.55 * sin(px / sc * 0.075 + wt * 0.5)
                + 0.28 * sin(px / sc * 0.21 - wt * 0.25)) * sc;
            if (depth >= 0.0 && depth <= cap) {
                col = mix(col, ice_hi, 0.94 * fxk);
            } else if (depth > cap && depth <= cap + 0.9 * sc) {
                col = mix(col, ice_sh, 0.82 * fxk);
            }
            // 不规则冰挂：12 根，位置/长短/粗细/弯折全部错落
            for (var i = 0; i < 12; i = i + 1) {
                let fi = f32(i);
                let r1 = hash11(fi * 3.17 + 1.3);
                let r2 = hash11(fi * 5.71 + 2.1);
                let r3 = hash11(fi * 7.39 + 4.7);
                let r4 = hash11(fi * 9.13 + 0.6);
                let cx01 = 0.03 + 0.94 * fract(fi * 0.6180339 + 0.07);
                let len = (4.2 + 11.0 * r1 * r1 + 1.8 * r2) * sc;
                let halfw = (1.25 + 2.5 * r3 * r3) * sc;
                let lean = (r4 - 0.5) * 4.2 * sc;
                let wave = (hash11(fi * 11.7 + 3.3) - 0.5) * 3.2 * sc;
                col = snow_icicle(
                    col,
                    px,
                    depth,
                    cx01 * w,
                    len,
                    halfw,
                    lean,
                    wave,
                    wt,
                    sc,
                    fxk,
                    ice_hi,
                    ice_mid,
                    ice_sh,
                );
            }
            // 雪花结霜：8 枚缓慢旋转/漂浮/闪烁的六角雪花
            let flake_hi = vec3<f32>(255.0, 252.0, 244.0) / 255.0;
            let flake_mid = vec3<f32>(205.0, 229.0, 232.0) / 255.0;
            col = snow_flake_anim(col, px, py, w, h, 0.045, 0.30, 3.7, 1.2, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.16, 0.74, 3.0, 2.4, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.23, 0.55, 2.6, 5.1, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.31, 0.23, 3.2, 3.1, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.46, 0.79, 3.5, 1.8, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.61, 0.35, 3.0, 2.9, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.70, 0.15, 2.8, 6.3, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.80, 0.78, 3.4, 4.2, wt, sc, fxk, flake_hi, flake_mid);
        }
        // 3) 炎热：右上角烧成平滑缺口，沿缺口向纸面铺开连续焦黑→焦褐→余烬→烤黄渐变
        if (is_heat) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            if (px > 2.0 * u.half.x - 72.0 * sc && py < 58.0 * sc) {
                let bd = max(burn, 0.0);
                // 焦痕宽度随位置轻微起伏，避免机械等宽
                let char_w = (14.5
                    + 1.9 * sin(px / sc * 0.11 + py / sc * 0.17 - 1.1)
                    + 0.8 * sin(px / sc * 0.27 - py / sc * 0.13 + 2.3)) * sc;
                let t = clamp(bd / max(char_w, 1.0), 0.0, 1.0);
                // 余烬亮带沿焦边缓缓流动 + 整体轻微呼吸
                let flow = 0.5 + 0.5 * sin(px / sc * 0.16 + py / sc * 0.10 - wt * 10.0);
                let breath = 0.82 + 0.18 * sin(wt * 8.0);
                let glow = clamp((0.28 + 0.72 * flow) * breath, 0.0, 1.0);
                let scorch = heat_scorch_palette(t, glow);
                let fade = 1.0 - smoothstep(0.84, 1.0, t);
                col = mix(col, scorch, fade);
            }
        }
        // 4) 阴天/多云：底部几朵更大更圆润的半透明灰云，灰度各不相同，缓慢漂移浮动
        if (fx > 3.5 && fx < 4.5 && fxk > 0.01) {
            col = cloud_layer(
                col, p, u.half, 0.085, 42.0 * sc, 9.5 * sc, sc,
                2.3 * sc * sin(wt * 0.5 + 0.4),
                0.4 * sc * sin(wt * 0.25 + 1.1),
                0.66, 0.68, 0.84, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.27, 58.0 * sc, 11.5 * sc, sc,
                2.8 * sc * sin(wt * 0.25 + 2.0),
                0.55 * sc * sin(wt * 0.5 + 0.3),
                0.56, 0.60, 0.78, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.54, 64.0 * sc, 12.5 * sc, sc,
                3.0 * sc * sin(wt * 0.25 + 4.1),
                0.55 * sc * sin(wt * 0.5 + 2.2),
                0.48, 0.56, 0.74, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.84, 52.0 * sc, 10.5 * sc, sc,
                2.4 * sc * sin(wt * 0.5 + 5.3),
                0.4 * sc * sin(wt * 0.25 + 3.4),
                0.62, 0.64, 0.81, fxk,
            );
        }
        // 5) 大雾：灵动岛内右上角向下挂 Minecraft 风格像素小灯笼，缓慢摆动、窗芯呼吸发光
        if (fx > 4.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let anchor_x = 2.0 * u.half.x - 13.2 * sc;
            let sway = 2.4 * sc * sin(wt * 12.0);
            let ax = anchor_x + sway;
            let aa = 0.75 * sc;
            let iron = vec3<f32>(16.0, 12.0, 10.0) / 255.0;
            let slate = vec3<f32>(64.0, 64.0, 64.0) / 255.0;
            let iron_mid = vec3<f32>(48.0, 48.0, 48.0) / 255.0;
            let amber = vec3<f32>(191.0, 154.0, 68.0) / 255.0;
            let ember = vec3<f32>(162.0, 75.0, 63.0) / 255.0;
            let glow = 0.5 + 0.5 * sin(wt * 8.0);
            let amber_lit = mix(amber, vec3<f32>(232.0, 190.0, 102.0) / 255.0, glow * 0.7);
            let core_lit = mix(cream, vec3<f32>(255.0, 232.0, 174.0) / 255.0, glow * 0.5);
            let ember_lit = mix(ember, amber, glow * 0.35);
            // 吊链（随摆动逐段偏移，保持像素方块）
            let c1x = anchor_x + sway * 0.18;
            let c2x = anchor_x + sway * 0.52;
            let c3x = anchor_x + sway * 0.82;
            col = mix(col, iron, box_cov(px, py, c1x - 0.9 * sc, 0.0, c1x + 0.9 * sc, 1.3 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, c2x - 0.9 * sc, 1.15 * sc, c2x + 0.9 * sc, 2.45 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, c3x - 0.9 * sc, 2.3 * sc, c3x + 0.9 * sc, 3.6 * sc, aa) * fxk);
            // 顶盖
            col = mix(col, iron_mid, box_cov(px, py, ax - 4.2 * sc, 2.8 * sc, ax + 4.2 * sc, 5.6 * sc, aa) * fxk);
            col = mix(col, slate, box_cov(px, py, ax - 3.4 * sc, 2.8 * sc, ax + 3.4 * sc, 3.9 * sc, aa) * fxk);
            // 灯笼外框
            col = mix(col, iron, box_cov(px, py, ax - 4.6 * sc, 5.6 * sc, ax + 4.6 * sc, 7.4 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, ax - 4.6 * sc, 5.6 * sc, ax - 2.4 * sc, 16.0 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, ax + 2.4 * sc, 5.6 * sc, ax + 4.6 * sc, 16.0 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, ax - 4.0 * sc, 14.2 * sc, ax + 4.0 * sc, 16.4 * sc, aa) * fxk);
            col = mix(col, iron, box_cov(px, py, ax - 1.8 * sc, 16.4 * sc, ax + 1.8 * sc, 17.6 * sc, aa) * fxk);
            // 左柱高光
            col = mix(col, slate, box_cov(px, py, ax - 4.6 * sc, 7.4 * sc, ax - 3.6 * sc, 14.2 * sc, aa) * fxk);
            // 暖光窗芯
            col = mix(col, amber_lit, box_cov(px, py, ax - 2.4 * sc, 7.4 * sc, ax + 2.4 * sc, 14.2 * sc, aa) * fxk);
            col = mix(col, core_lit, box_cov(px, py, ax - 1.2 * sc, 9.0 * sc, ax + 1.2 * sc, 13.2 * sc, aa) * fxk);
            col = mix(col, ember_lit, box_cov(px, py, ax - 2.4 * sc, 13.3 * sc, ax + 2.4 * sc, 14.2 * sc, aa) * fxk);
        }

        let body = vec4<f32>(col, 1.0);
        let outside = vec4<f32>(frame * line_a, line_a);
        var result = mix(outside, body, mask);
        if (is_heat) {
            // 烧毁区灰烬飘在纸面、缺口与面板外侧之上
            result = heat_ash_over(result, p, u.half, sc, wt, fxk);
        }
        return result;
    }

    // 旧版三层半透明描边阴影：宽 24/14/6、alpha 4/7/12，整体下移 1.5px；逐层 SourceOver 叠加
    let sp = in.frag - (u.center + vec2<f32>(0.0, 1.5));
    let sd_s = sd_shape(sp, u.half, u.radii, u.seam);
    let sc1 = clamp(12.5 - sd_s, 0.0, 1.0) * (4.0 / 255.0);
    let sc2 = clamp(7.5 - sd_s, 0.0, 1.0) * (7.0 / 255.0);
    let sc3 = clamp(3.5 - sd_s, 0.0, 1.0) * (12.0 / 255.0);
    let sh_a = 1.0 - (1.0 - sc1) * (1.0 - sc2) * (1.0 - sc3);

    // 轮廓 1.6px（10,16,32,90）：骑在边界上，外侧半圈也参与合成
    let outline_cov = clamp(1.3 - abs(sd), 0.0, 1.0) * (90.0 / 255.0);
    let outside_a = clamp(outline_cov + sh_a * (1.0 - outline_cov), 0.0, 1.0);
    let outside = vec4<f32>(vec3<f32>(10.0, 16.0, 32.0) / 255.0 * outline_cov, outside_a);
    if (sd >= 1.0) {
        return outside;
    }

    let d = max(-sd, 0.0);              // 距边缘的逻辑像素（内部）
    let wl = u.half.x * 2.0;
    let hl = u.half.y * 2.0;
    let refr_on = u.extra.x;
    let ty = clamp((p.y + u.half.y) / (2.0 * u.half.y), 0.0, 1.0);
    let tx = clamp((p.x + u.half.x) / (2.0 * u.half.x), 0.0, 1.0);

    // 1) 玻璃底：旧版液态主题在 _paint_liquid_edge 的最内圈会把整块面板重新铺一遍清晰背景，
    //    前面 _paint_glass 的 tint / Plus / 压暗 / 纵向光泽因此全部被覆盖掉；
    //    最终面板内部看到的只有「原始背景 + 很薄乳白 + 泛光 + 边缘高光」。
    //    所以折射开启时直接按旧版透镜规则取样背景：内部倍率 1.0008，边缘 12 环最多放大 1.46。
    var col = vec3<f32>(0.08, 0.09, 0.12);
    let lens_on = refr_on > 0.5 && valid > 0.5 && min(wl, hl) >= 120.0;
    if (lens_on) {
        let depth = clamp(min(wl, hl) * 0.09, 10.0, 20.0);
        var ring = 0.0417;
        if (d < depth) {
            let t = clamp(1.0 - d / depth, 0.0, 1.0);
            // 旧版自外向内递减绘制，最后覆盖该点的是「最靠内且仍覆盖它」的那一环：
            // i = ceil(t*12 - 0.5)，倍率取 (i+0.5)/12。
            ring = clamp((ceil(t * 12.0 - 0.5) + 0.5) / 12.0, 0.0417, 0.9583);
        }
        let s = 1.0 + 0.46 * ring * ring;
        let uvs = clamp((u.center + p / s) / u.window, vec2<f32>(0.0), vec2<f32>(1.0));
        col = textureSample(tex, samp, uvs).rgb;
    } else if (valid > 0.5) {
        let uv0 = clamp((u.center + p) / u.window, vec2<f32>(0.0), vec2<f32>(1.0));
        col = textureSample(tex, samp, uv0).rgb;
        // 主题 tint (236,242,252,10)
        col = mix(col, vec3<f32>(236.0, 242.0, 252.0) / 255.0, 10.0 / 255.0);
        // Plus 叠层 (13,15,19)
        col += (vec3<f32>(13.0, 15.0, 19.0) / 255.0) * (0.45 + 0.55 * k);
        // 背景过亮时压暗，保证白字可读
        let dimf = clamp((lum - 0.38) / 0.62, 0.0, 1.0) * (72.0 / 255.0) * k;
        col = mix(col, vec3<f32>(8.0, 11.0, 18.0) / 255.0, dimf);
        // 纵向光泽（暗色主题顶缘 8）
        var sheen = 0.0;
        if (ty < 0.5) { sheen = 8.0 * (1.0 - ty * 2.0) / 255.0; }
        else { sheen = 6.0 * ((ty - 0.5) * 2.0) / 255.0; }
        col = mix(col, vec3<f32>(1.0), sheen);
    }

    // 3) 色散：蓝 9px / 暖橙 4px / 青 1.4px 描边只露内侧一半；收起态（高<120）旧版不画
    if (min(wl, hl) >= 120.0) {
        let a_blue = clamp(5.0 - d, 0.0, 1.0) * (58.0 / 255.0);
        col = mix(col, vec3<f32>(96.0, 168.0, 255.0) / 255.0, a_blue);
        let a_orange = clamp(2.5 - d, 0.0, 1.0) * (38.0 / 255.0);
        col = mix(col, vec3<f32>(255.0, 146.0, 96.0) / 255.0, a_orange);
        let a_cyan = clamp(1.2 - d, 0.0, 1.0) * (44.0 / 255.0);
        col = mix(col, vec3<f32>(150.0, 235.0, 255.0) / 255.0, a_cyan);
    }

    // 4) 很薄一层乳白（多了就成磨砂）
    col = mix(col, vec3<f32>(1.0), (16.0 / 255.0) * k);

    // 对角泛光：按 topLeft→bottomRight 的真实线性投影（宽面板主要由左右主导）
    let gx = p.x / u.half.x;
    let gy = p.y / u.half.y;
    let w2 = wl * wl;
    let h2 = hl * hl;
    let tg = clamp(0.5 + (w2 * gx + h2 * gy) / (2.0 * (w2 + h2)), 0.0, 1.0);
    var ga = 0.0;
    if (tg < 0.3) { ga = (44.0 / 255.0) * (1.0 - tg / 0.3); }
    else if (tg > 0.7) { ga = (32.0 / 255.0) * ((tg - 0.7) / 0.3); }
    col = mix(col, vec3<f32>(1.0), ga * k);

    // 四角径向光斑：线性 alpha 衰减（旧版 QRadialGradient）
    let glf = select(0.0, 1.0, k > 0.6);
    if (glf > 0.001) {
        let lx = p.x / wl + 0.5;
        let ly = p.y / hl + 0.5;
        let dd1 = length((vec2<f32>(lx, ly) - vec2<f32>(0.10, 0.0)) * vec2<f32>(wl, hl));
        let dd2 = length((vec2<f32>(lx, ly) - vec2<f32>(0.90, 0.0)) * vec2<f32>(wl, hl));
        let dd3 = length((vec2<f32>(lx, ly) - vec2<f32>(0.10, 1.0)) * vec2<f32>(wl, hl));
        let dd4 = length((vec2<f32>(lx, ly) - vec2<f32>(0.90, 1.0)) * vec2<f32>(wl, hl));
        var ca = 0.0;
        ca += (38.0 / 255.0) * clamp(1.0 - dd1 / 170.0, 0.0, 1.0) * glf * k;
        ca += (22.0 / 255.0) * clamp(1.0 - dd2 / 120.0, 0.0, 1.0) * glf * k;
        ca += (18.0 / 255.0) * clamp(1.0 - dd3 / 120.0, 0.0, 1.0) * glf * k;
        ca += (28.0 / 255.0) * clamp(1.0 - dd4 / 170.0, 0.0, 1.0) * glf * k;
        col = mix(col, vec3<f32>(1.0), clamp(ca, 0.0, 1.0));
    }

    // 内侧湿润光晕：12px / 5px 描边只露内侧一半（实心带 + 1px 抗锯齿边）
    let wet1 = clamp(6.5 - d, 0.0, 1.0) * (16.0 / 255.0) * k;
    col = mix(col, vec3<f32>(1.0), wet1);
    let wet2 = clamp(3.0 - d, 0.0, 1.0) * (20.0 / 255.0) * k;
    col = mix(col, vec3<f32>(1.0), wet2);

    // 内侧暗线：2.6px 描边露内侧一半，alpha 30
    let dark_line = clamp(1.8 - d, 0.0, 1.0) * (30.0 / 255.0) * k;
    col = mix(col, vec3<f32>(4.0, 8.0, 16.0) / 255.0, dark_line);

    // 亮内线：1.3px 描边，纵向渐变 210→120→60（按 k 打折）
    let hi = 0.55 + 0.45 * k;
    var rim_base = 0.0;
    if (ty < 0.45) { rim_base = mix(210.0, 120.0, ty / 0.45); }
    else { rim_base = mix(120.0, 60.0, (ty - 0.45) / 0.55); }
    let rim = clamp(1.15 - d, 0.0, 1.0) * (rim_base / 255.0) * hi;
    col = mix(col, vec3<f32>(1.0), clamp(rim, 0.0, 1.0));

    // 顶缘 specular：只在上半 42%，左右两端淡出（宽 2.6px，露出内侧一半）
    if (ty <= 0.42) {
        var spec_a = 0.0;
        if (tx < 0.22) { spec_a = mix(0.0, 252.0, tx / 0.22); }
        else if (tx < 0.78) { spec_a = mix(252.0, 218.0, (tx - 0.22) / 0.56); }
        else { spec_a = mix(218.0, 0.0, (tx - 0.78) / 0.22); }
        let spec = clamp(1.8 - d, 0.0, 1.0) * (spec_a / 255.0);
        col = mix(col, vec3<f32>(1.0), clamp(spec, 0.0, 1.0));
    }

    // 底缘反光：下半 42%，宽 1.6px
    if (ty >= 0.58) {
        var bot_a = 0.0;
        if (tx < 0.30) { bot_a = mix(0.0, 55.0, tx / 0.30); }
        else if (tx < 0.70) { bot_a = mix(55.0, 40.0, (tx - 0.30) / 0.40); }
        else { bot_a = mix(40.0, 0.0, (tx - 0.70) / 0.30); }
        let bot = clamp(1.3 - d, 0.0, 1.0) * (bot_a / 255.0);
        col = mix(col, vec3<f32>(1.0), clamp(bot, 0.0, 1.0));
    }

    // 外侧轮廓压在玻璃边上（旧版 paintEvent 最后 strokePath 1.6px）
    col = mix(col, vec3<f32>(10.0, 16.0, 32.0) / 255.0, clamp(1.3 - d, 0.0, 1.0) * (90.0 / 255.0));

    let body = vec4<f32>(col, 1.0);
    return mix(outside, body, mask);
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
    let rot = params.w;
    let cs = cos(rot);
    let sn = sin(rot);
    let local_raw = vec2<f32>(c.x * half.x, c.y * half.y);
    let local = vec2<f32>(local_raw.x * cs - local_raw.y * sn, local_raw.x * sn + local_raw.y * cs);
    let pos = center + local;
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
    if (in.params.z > 0.5) {
        // 纵向渐变填充：color → border（参数 z=1 关闭描边语义）
        let t = clamp(in.local.y / max(in.size.y, 1.0) + 0.5, 0.0, 1.0);
        c = mix(in.color, in.border, t);
    } else {
        let bw = in.params.y;
        if (bw > 0.01) {
            let bm = clamp(bw + sd, 0.0, 1.0);
            c = mix(c, in.border, bm);
        }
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
    glass_aux_bind_group: wgpu::BindGroup,
    glass_aux_uniform_buf: wgpu::Buffer,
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
    icon_font: String,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text_renderer: TextRenderer,
    text_cache: HashMap<u64, TextEntry>,

    has_backdrop: bool,
}

fn glass_uniform_for(g: &GlassParams, scale: f32, win_w: f32, win_h: f32, has_backdrop: bool) -> GlassUniform {
    GlassUniform {
        window: [win_w, win_h],
        center: [g.cx * scale, g.cy * scale],
        half: [g.half_w * scale, g.half_h * scale],
        _pad: [g.time, 0.0],
        radii: [
            g.radii[0] * scale,
            g.radii[1] * scale,
            g.radii[2] * scale,
            g.radii[3] * scale,
        ],
        params: [scale, g.glass_k, if has_backdrop { 1.0 } else { 0.0 }, g.lum],
        extra: [
            if g.refraction { 1.0 } else { 0.0 },
            if g.solid { 1.0 } else { 0.0 },
            g.fx,
            g.fx_k,
        ],
        seam: [
            g.seam_x * scale,
            g.seam_y * scale,
            g.notch_r * scale,
            g.seam_axis,
        ],
    }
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
        let glass_aux_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("glass_aux_uniform"),
            size: std::mem::size_of::<GlassUniform>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glass_aux_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass_aux_bg"),
            layout: &glass_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: glass_aux_uniform_buf.as_entire_binding(),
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
        // 图标字体：Segoe Fluent Icons（旧版导航/按钮同款）；系统自动加载失败时显式读入 SegoeIcons.ttf
        let icon_candidates = ["Segoe Fluent Icons", "Segoe MDL2 Assets"];
        let mut icon_font = String::new();
        for cand in icon_candidates {
            let present = font_system
                .db()
                .faces()
                .any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(cand)));
            if present {
                icon_font = cand.to_string();
                break;
            }
        }
        if icon_font.is_empty() {
            let sys_icons = std::path::Path::new(r"C:\Windows\Fonts\SegoeIcons.ttf");
            if font_system.db_mut().load_font_file(sys_icons).is_ok() {
                for cand in icon_candidates {
                    let present = font_system
                        .db()
                        .faces()
                        .any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(cand)));
                    if present {
                        icon_font = cand.to_string();
                        break;
                    }
                }
            }
        }
        if icon_font.is_empty() {
            eprintln!("[gfx] 未找到 Segoe Fluent Icons，图标回退到界面字体");
            icon_font = ui_font.clone();
        } else {
            eprintln!("[gfx] 图标字体: {icon_font}");
        }
        let swash_cache = SwashCache::new();
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        // 离屏目标是 Rgba8Unorm（非 sRGB），合成时按 sRGB 直出；若用默认 Accurate 模式，
        // glyphon 会把文字颜色再做一次 sRGB→线性压暗（黄铜 #bf9a44 会被压成暗红棕）。
        let mut atlas = TextAtlas::with_color_mode(&device, &queue, &cache, format, ColorMode::Web);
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
            glass_aux_bind_group,
            glass_aux_uniform_buf,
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
            icon_font,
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
        let fam = if spec.font == 1 {
            self.icon_font.as_str()
        } else {
            self.ui_font.as_str()
        };
        let mut attrs = Attrs::new().family(Family::Name(fam));
        if spec.bold && spec.font != 1 {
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
        let uniform = glass_uniform_for(g, scale, win_w, win_h, self.has_backdrop);
        self.queue
            .write_buffer(&self.glass_uniform_buf, 0, bytemuck::bytes_of(&uniform));
        if let Some(ag) = &scene.aux_glass {
            let aux = glass_uniform_for(ag, scale, win_w, win_h, self.has_backdrop);
            self.queue
                .write_buffer(&self.glass_aux_uniform_buf, 0, bytemuck::bytes_of(&aux));
        }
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
            if scene.aux_glass.is_some() {
                pass.set_bind_group(0, &self.glass_aux_bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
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
    spec.font.hash(&mut h);
    scale.to_bits().hash(&mut h);
    h.finish()
}

#[allow(dead_code)]
fn _unused(_: ShapeUniform, _: &dyn Fn() -> BufferAddress) {}