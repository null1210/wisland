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

// 连续曲率圆角（Squircle）：角落区域采用 n=4 超椭圆 x^4 + y^4 = r^4，
// 从直边进入圆角时曲率由 0 连续增大、离开时再连续归零（G2 连续），
// 消除普通 1/4 圆弧与直线接口处的曲率突变。
// 输入 q 为角点中心坐标（两轴均 > 0），返回到超椭圆边界的近似欧氏有符号距离。
fn sd_squircle_corner(q: vec2<f32>, rr: f32) -> f32 {
    let inv = 1.0 / max(rr, 0.001);
    let x = max(q.x, 0.0) * inv;
    let y = max(q.y, 0.0) * inv;
    let f0 = x * x * x * x + y * y * y * y;
    // 先沿径向投到超椭圆上，再用 3 步牛顿迭代求最近点，保证描边/阴影距离准确
    let radial = pow(max(f0, 1e-8), -0.25);
    var u = max(x * radial, 1e-4);
    var v = max(y * radial, 1e-4);
    for (var i = 0; i < 3; i = i + 1) {
        let u2 = u * u;
        let v2 = v * v;
        let u3 = u2 * u;
        let v3 = v2 * v;
        let g1 = u2 * u2 + v2 * v2 - 1.0;
        let g2 = (x - u) * v3 - (y - v) * u3;
        let j11 = 4.0 * u3;
        let j12 = 4.0 * v3;
        let j21 = -v3 - 3.0 * u2 * (y - v);
        let j22 = 3.0 * v2 * (x - u) + u3;
        let det = j11 * j22 - j12 * j21;
        if (abs(det) > 1e-7) {
            let du = (g1 * j22 - g2 * j12) / det;
            let dv = (j11 * g2 - j21 * g1) / det;
            u = clamp(u - du, 0.0, 2.0);
            v = clamp(v - dv, 0.0, 2.0);
        }
    }
    let sign_sd = select(1.0, -1.0, f0 < 1.0);
    return length(vec2<f32>(x - u, y - v)) * rr * sign_sd;
}

fn sd_rbox(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>) -> f32 {
    var rr = r.x;
    if (p.x >= 0.0 && p.y < 0.0) { rr = r.y; }
    else if (p.x >= 0.0 && p.y >= 0.0) { rr = r.z; }
    else if (p.x < 0.0 && p.y >= 0.0) { rr = r.w; }
    rr = min(rr, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(rr, rr);
    if (rr <= 0.001) {
        return max(q.x, q.y);
    }
    if (q.x <= 0.0 && q.y <= 0.0) {
        return max(q.x, q.y) - rr;
    }
    if (q.x <= 0.0) {
        return q.y - rr;
    }
    if (q.y <= 0.0) {
        return q.x - rr;
    }
    return sd_squircle_corner(q, rr);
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

// 像素游戏风车票格网占用判定（纯整数格索引，零亚像素羽化）：
// a 为沿票长方向格号（拼接缝法向），b 为跨票厚方向格号（沿拼接缝方向），seam_a 为拼接缝中心格号。
// 外四角为 4-2-0 像素阶梯圆角（用户钦定存根外侧圆角与像素圆角语言统一）；
// 拼接缝两端（b=0 与 b=nb-1 外缘）各切 2 格深、3→1 格收窄的像素半圆撕票缺口。
fn create_cell_inside(a: i32, b: i32, na: i32, nb: i32, seam_a: i32, has_seam: bool) -> bool {
    if (a < 0 || b < 0 || a >= na || b >= nb) {
        return false;
    }
    let ad = min(a, na - 1 - a);
    let bd = min(b, nb - 1 - b);
    if ((ad == 0 && bd <= 1) || (bd == 0 && ad <= 1)) {
        return false;
    }
    if (has_seam && bd < 2) {
        let ds = abs(a - seam_a);
        if ((bd == 0 && ds <= 1) || (bd == 1 && ds == 0)) {
            return false;
        }
    }
    return true;
}

// 1 格（2px）外黑框：凡与轮廓外部相邻的内部格即为外框（含圆角与缺口边缘）。
fn create_cell_rim(a: i32, b: i32, na: i32, nb: i32, seam_a: i32, has_seam: bool) -> bool {
    if (!create_cell_inside(a, b, na, nb, seam_a, has_seam)) {
        return false;
    }
    if (!create_cell_inside(a - 1, b, na, nb, seam_a, has_seam)) { return true; }
    if (!create_cell_inside(a + 1, b, na, nb, seam_a, has_seam)) { return true; }
    if (!create_cell_inside(a, b - 1, na, nb, seam_a, has_seam)) { return true; }
    if (!create_cell_inside(a, b + 1, na, nb, seam_a, has_seam)) { return true; }
    return false;
}

// 2 格带中的第 2 格（内圈 2px 彩色细线）：只沿票面外周四边直走，不绕进拼接缺口形成 U 形台阶。
fn create_cell_band(a: i32, b: i32, na: i32, nb: i32, seam_a: i32, has_seam: bool) -> bool {
    if (!create_cell_inside(a, b, na, nb, seam_a, has_seam)) {
        return false;
    }
    if (create_cell_rim(a, b, na, nb, seam_a, has_seam)) {
        return false;
    }
    let ad = min(a, na - 1 - a);
    let bd = min(b, nb - 1 - b);
    return min(ad, bd) == 1;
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

// 把片元对齐到车票局部 2px 像素格中心：天气特效统一走像素风，不出现柔边/亚像素曲线
fn fx_cell_center(p: vec2<f32>, b: vec2<f32>, cell: f32) -> vec2<f32> {
    let lp = p + b;
    let q = (floor(lp / cell) + vec2<f32>(0.5, 0.5)) * cell;
    return q - b;
}

// 4×4 Bayer 有序抖动阈值（用于焦痕像素渐变过渡）
fn bayer4(cx: u32, cy: u32) -> f32 {
    var m = array<f32, 16>(
        0.0, 8.0, 2.0, 10.0,
        12.0, 4.0, 14.0, 6.0,
        3.0, 11.0, 1.0, 9.0,
        15.0, 7.0, 13.0, 5.0
    );
    return (m[(cy & 3u) * 4u + (cx & 3u)] + 0.5) / 16.0;
}

// 阴天底部大云朵：多个圆并集 + 底边横条，SDF 负值为云内。cx 为已做循环包裹的云朵中心。
fn fx_cloud_big_sdf(
    p: vec2<f32>,
    b: vec2<f32>,
    cx: f32,
    w: f32,
    h: f32,
    sc: f32,
    dy: f32,
) -> f32 {
    let px = p.x + b.x;
    let bottom = b.y - 0.5 * sc - dy;
    let c1 = length(vec2<f32>(px - (cx - w * 0.34), p.y - (bottom - h * 0.27))) - h * 0.46;
    let c2 = length(vec2<f32>(px - (cx - w * 0.12), p.y - (bottom - h * 0.58))) - h * 0.66;
    let c3 = length(vec2<f32>(px - (cx + w * 0.16), p.y - (bottom - h * 0.50))) - h * 0.60;
    let c4 = length(vec2<f32>(px - (cx + w * 0.36), p.y - (bottom - h * 0.26))) - h * 0.40;
    let bar = max(abs(px - cx) - w * 0.50, max((bottom - h * 0.26) - p.y, p.y - bottom));
    return min(min(c1, c2), min(c3, min(c4, bar)));
}

// 单朵半透明双色灰云：按 2px 像素格取整，硬边像素阶梯轮廓 + 上下两档平涂灰度。
// 云朵沿单一方向（向右）匀速漂移，完全移出右侧后从左侧外重新进入，循环无缝。
fn cloud_layer(
    col: vec3<f32>,
    p: vec2<f32>,
    b: vec2<f32>,
    cx01: f32,
    w: f32,
    h: f32,
    sc: f32,
    speed: f32,
    wt: f32,
    dy: f32,
    alpha: f32,
    dark_g: f32,
    light_g: f32,
    fxk: f32,
) -> vec3<f32> {
    let cell = 2.0 * sc;
    let q = fx_cell_center(p, b, cell);
    let total_w = 2.0 * b.x;
    let loop_w = total_w + w * 1.6;
    let ts = wt * 4.7746483; // wt 换算成秒
    let raw = cx01 * total_w + speed * sc * ts + w * 0.8;
    let u = raw - floor(raw / loop_w) * loop_w;
    let cx = u - w * 0.8;
    let sd = fx_cloud_big_sdf(q, b, cx, w, h, sc, dy);
    if (sd >= 0.0) {
        return col;
    }
    let bottom = b.y - 0.5 * sc - dy;
    let top_light = q.y < bottom - h * 0.42;
    let gg = select(dark_g, light_g, top_light);
    let c = vec3<f32>(gg, gg * 0.985, gg * 0.96);
    return mix(col, c, alpha * fxk);
}

// 雨天：2px 像素格像素雨滴，整格匀速向下落；落出底边后新的雨滴从顶部重新落入。
// 颜色按 6 档平涂色阶从尾部奶油色逐格过渡到滴头存根紫铜红。
fn rain_strip(
    bg: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    cx01: f32,
    hw: f32,
    phase01: f32,
    len01: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    cream: vec3<f32>,
    copper: vec3<f32>,
) -> vec3<f32> {
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
    let total_cols = w / cell;
    let total_rows = h / cell;
    let center = round(cx01 * total_cols);
    let cw = clamp(round(hw), 1.0, 2.0);
    let left = center - floor(cw * 0.5);
    if (gc < left || gc >= left + cw) {
        return bg;
    }
    let len_c = clamp(round(len01 * total_rows), 4.0, total_rows - 2.0);
    let span = total_rows + len_c;
    let ts = wt * 4.7746483; // wt 换算成秒
    let speed = 7.0 + 3.0 * fract(cx01 * 7.31 + 0.17); // 每滴 7–10 格/秒
    let raw = phase01 * span + speed * ts;
    let pos = floor(raw - floor(raw / span) * span);
    let top_c = pos - len_c;
    let r = gr - top_c;
    if (r < 0.0 || r >= len_c) {
        return bg;
    }
    let gt = clamp(r / max(len_c - 1.0, 1.0), 0.0, 1.0);
    let band = floor(gt * 6.0);
    let k = clamp(band / 5.0, 0.0, 1.0);
    var strip = mix(cream, copper, k);
    // 左侧一列提亮一档，做出像素条的受光边
    if (gc == left && cw > 1.0) {
        strip = mix(strip, cream, 0.22);
    }
    let aa = mix(0.38, 0.84, k) * fxk;
    return mix(bg, strip, aa);
}

// 冰雹：3×3 像素格冰粒匀速下落；左上高光、右下冷影，出底后从顶部重新落入。
fn hail_stone(
    bg: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    cx01: f32,
    phase01: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    hi: vec3<f32>,
    mid: vec3<f32>,
    sh: vec3<f32>,
) -> vec3<f32> {
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
    let total_cols = w / cell;
    let total_rows = h / cell;
    let center = round(cx01 * total_cols);
    let span = total_rows + 4.0;
    let ts = wt * 4.7746483;
    let speed = 9.0 + 4.0 * fract(cx01 * 5.77 + 0.31); // 每粒 9–13 格/秒，比雨滴更快
    let raw = phase01 * span + speed * ts;
    let pos = floor(raw - floor(raw / span) * span);
    let top = pos - 3.0;
    let dx = gc - center;
    let dy = gr - top;
    if (dx < 0.0 || dx > 2.0 || dy < 0.0 || dy > 2.0) {
        return bg;
    }
    var pc = mid;
    if (dx == 0.0 && dy == 0.0) {
        pc = hi;
    } else if (dy == 2.0 || dx == 2.0) {
        pc = sh;
    }
    return mix(bg, pc, 0.94 * fxk);
}

// 霾 / 浮尘 / 扬沙：2px 像素格横向尘粒条，全部朝右匀速飘过并循环进场；两端切角避免死板矩形。
fn dust_wisp(
    bg: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    row01: f32,
    cx01: f32,
    len01: f32,
    speed: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    color: vec3<f32>,
    light: vec3<f32>,
    alpha: f32,
) -> vec3<f32> {
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
    let total_cols = w / cell;
    let total_rows = h / cell;
    let row = clamp(floor(row01 * (total_rows - 2.0)), 0.0, total_rows - 2.0);
    if (gr < row || gr > row + 1.0) {
        return bg;
    }
    let len_c = clamp(round(len01 * total_cols), 5.0, total_cols * 0.45);
    let span = total_cols + len_c;
    let ts = wt * 4.7746483;
    let raw = cx01 * span + speed * ts;
    let pos = floor(raw - floor(raw / span) * span);
    let left = pos - len_c;
    if (gc < left || gc >= left + len_c) {
        return bg;
    }
    if ((gc == left || gc == left + len_c - 1.0) && gr == row) {
        return bg;
    }
    var pc = color;
    if (gr == row) {
        pc = mix(color, light, 0.28);
    }
    return mix(bg, pc, alpha * fxk);
}

// 雪天顶部的像素积雪带 + 阶梯像素冰挂：全部在 2px 格上按整格宽高/偏斜生成。
fn snow_pixel(
    bg: vec3<f32>,
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    wt: f32,
    sc: f32,
    fxk: f32,
    hi: vec3<f32>,
    mid: vec3<f32>,
    sh: vec3<f32>,
) -> vec3<f32> {
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
    let total_cols = w / cell;
    let total_rows = h / cell;
    var out = bg;
    // 顶部积雪：逐列 1–2 格高，随位置与时间明显起伏（约 4–6 秒一轮）
    let cap_px = 2.1
        + 0.70 * sin((gc + 0.5) * cell / sc * 0.075 + wt * 4.0)
        + 0.42 * sin((gc + 0.5) * cell / sc * 0.21 - wt * 5.0);
    let cap_cells = clamp(round(cap_px / cell + 0.25), 1.0, 2.0);
    if (gr >= 0.0 && gr < cap_cells) {
        return mix(bg, hi, 0.94 * fxk);
    }
    if (gr == cap_cells) {
        out = mix(bg, sh, 0.55 * fxk);
    }
    // 12 根像素冰挂：宽 2–3 格、逐格收窄到 1 格，偏斜与波动都按整格跳动
    for (var i = 0; i < 12; i = i + 1) {
        let fi = f32(i);
        let r1 = hash11(fi * 3.17 + 1.3);
        let r2 = hash11(fi * 5.71 + 2.1);
        let r3 = hash11(fi * 7.39 + 4.7);
        let r4 = hash11(fi * 9.13 + 0.6);
        let cx01 = 0.03 + 0.94 * fract(fi * 0.6180339 + 0.07);
        let base_col = floor(cx01 * total_cols);
        let len_c = max(2.0, round((4.2 + 11.0 * r1 * r1 + 1.8 * r2) / cell));
        let w0 = clamp(round(1.7 + 1.8 * r3 * r3), 2.0, 3.0);
        let lean = (r4 - 0.5) * 2.4;
        let wave = (hash11(fi * 11.7 + 3.3) - 0.5) * 1.4;
        let d = gr - 2.0;
        if (d < 0.0 || d >= len_c) {
            continue;
        }
        let t = d / max(len_c, 1.0);
        let wc = max(1.0, round(w0 * (1.0 - 0.82 * t)));
        let center = base_col + round(lean * t * t + wave * sin(t * 3.2) * 0.5);
        let left = center - floor(wc * 0.5);
        if (gc < left || gc >= left + wc) {
            continue;
        }
        var ic = mid;
        if (gc == left) {
            ic = hi;
        } else if (gc == left + wc - 1.0 && wc > 1.0) {
            ic = sh;
        }
        let glint = select(0.74, 0.98, sin(wt * 5.0 + cx01 * 70.0) > 0.2);
        out = mix(out, ic, 0.95 * glint * fxk);
    }
    return out;
}

// 像素雪花：5×5 像素菱形大雪花 / 3×3 十字小雪花。整格大幅漂移（左右 ±2 格多、上下 ±1 格）
// 与快速明暗跳闪，约 6–7 秒一轮。
fn snow_flake_anim(
    bg: vec3<f32>,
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
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
    let total_cols = w / cell;
    let total_rows = h / cell;
    let cx = floor(x01 * total_cols + round(2.4 * sin(wt * 4.0 + seed * 2.1)));
    let cy = floor(y01 * total_rows + round(1.1 * sin(wt * 5.0 + seed * 1.3)));
    let dx = gc - cx;
    let dy = gr - cy;
    let adx = abs(dx);
    let ady = abs(dy);
    var on = false;
    if (radius < 3.1) {
        // 3×3 十字小雪花
        if (adx + ady <= 1.0) {
            on = true;
        }
    } else {
        // 5×5 菱形雪花
        if ((adx == 0.0 && (ady == 0.0 || ady == 2.0))
            || (adx == 1.0 && ady == 1.0)
            || (adx == 2.0 && ady == 0.0)) {
            on = true;
        }
    }
    if (!on) {
        return bg;
    }
    let bright = sin(wt * 5.0 + seed * 3.7) > 0.15;
    let cc = select(mid, hi, bright || (adx == 0.0 && ady == 0.0));
    let aa = select(0.58, 0.90, bright) * fxk;
    return mix(bg, cc, aa);
}

// 抗锯齿矩形覆盖（像素硬边色块，灯笼/窗格用）
fn box_cov(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, aa: f32) -> f32 {
    let cx = clamp((px - x0) / aa + 0.5, 0.0, 1.0) * clamp((x1 - px) / aa + 0.5, 0.0, 1.0);
    let cy = clamp((py - y0) / aa + 0.5, 0.0, 1.0) * clamp((y1 - py) / aa + 0.5, 0.0, 1.0);
    return cx * cy;
}

// 焦痕像素色阶：焦黑 → 焦褐 → 余烬暖红 → 烤黄 → 羊皮纸（6 档平涂色，用 Bayer 抖动过渡）
fn heat_scorch_pal(idx: i32, glow: f32) -> vec3<f32> {
    let c0 = vec3<f32>(18.0, 13.0, 11.0) / 255.0;
    let c1 = vec3<f32>(50.0, 31.0, 28.0) / 255.0;
    let c2 = vec3<f32>(103.0, 56.0, 44.0) / 255.0;
    let c3 = mix(
        vec3<f32>(134.0, 58.0, 47.0) / 255.0,
        vec3<f32>(214.0, 112.0, 64.0) / 255.0,
        glow,
    );
    let c4 = vec3<f32>(194.0, 142.0, 86.0) / 255.0;
    let c5 = vec3<f32>(228.0, 204.0, 169.0) / 255.0;
    var out = c0;
    if (idx <= 0) {
        out = c0;
    } else if (idx == 1) {
        out = c1;
    } else if (idx == 2) {
        out = c2;
    } else if (idx == 3) {
        out = c3;
    } else if (idx == 4) {
        out = c4;
    } else {
        out = c5;
    }
    return out;
}

// 按 4×4 抖动在两个相邻色阶之间选一个像素色，既保留像素块又让焦边过渡自然
fn heat_scorch_dith(t: f32, glow: f32, bx: u32, by: u32) -> vec3<f32> {
    let pos = clamp(t, 0.0, 1.0) * 5.0;
    let base = floor(pos);
    let frac = pos - base;
    var idx = i32(base);
    if (frac > bayer4(bx, by)) {
        idx = min(idx + 1, 5);
    }
    return heat_scorch_pal(idx, glow);
}

// 非预乘颜色盖到预乘底色上
fn premul_over(bg: vec4<f32>, col: vec3<f32>, a: f32) -> vec4<f32> {
    let aa = clamp(a, 0.0, 1.0);
    return vec4<f32>(col * aa + bg.rgb * (1.0 - aa), aa + bg.a * (1.0 - aa));
}

// 像素灰烬块：整格矩形，wc×hc 格，可切掉一个角变成不规则纸灰碎片
fn ash_pixel_cov(
    col: f32,
    row: f32,
    pcx: f32,
    pcy: f32,
    wc: f32,
    hc: f32,
    cut: f32,
) -> f32 {
    let left = pcx - floor((wc - 1.0) * 0.5);
    let top = pcy - floor((hc - 1.0) * 0.5);
    let lx = col - left;
    let ly = row - top;
    if (lx < 0.0 || ly < 0.0 || lx >= wc || ly >= hc) {
        return 0.0;
    }
    if (wc >= 2.0 && hc >= 2.0) {
        let cut_x = select(wc - 1.0, 0.0, cut < 0.5);
        let cut_y = select(hc - 1.0, 0.0, fract(cut * 2.0) < 0.5);
        if (lx == cut_x && ly == cut_y) {
            return 0.0;
        }
    }
    return 1.0;
}

// 烧毁区的灰烬：从焦边升起/飘散的像素纸灰块与少量像素余烬，可飘出缺口到透明区域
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
    let cell = 2.0 * sc;
    let gc = floor(px / cell);
    let gr = floor(py / cell);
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
        let pcx = floor(x / cell);
        let pcy = floor(y / cell);
        if (abs(gc - pcx) > 4.0 || abs(gr - pcy) > 4.0) {
            continue;
        }
        let fade_in = smoothstep(0.0, 0.14, age);
        let fade_out = 1.0 - smoothstep(0.68, 1.0, age);
        let life_a = fade_in * fade_out;
        // 4 档像素式淡入淡出，避免连续半透明糊边
        let life_q = floor(clamp(life_a, 0.0, 1.0) * 4.0) / 4.0;
        if (life_q <= 0.0) {
            continue;
        }
        let scale = (0.62 + 0.38 * smoothstep(0.0, 0.18, age))
            * (1.0 - 0.30 * smoothstep(0.72, 1.0, age));
        if (is_ember) {
            let cov = ash_pixel_cov(gc, gr, pcx, pcy, 1.0, 1.0, 0.0);
            if (cov > 0.0) {
                let glow = sin(t * 6.0 + phase) > 0.0;
                let ecol = select(
                    vec3<f32>(168.0, 68.0, 42.0) / 255.0,
                    vec3<f32>(255.0, 188.0, 102.0) / 255.0,
                    glow,
                );
                bg = premul_over(bg, ecol, cov * life_q * 0.92 * fxk);
            }
        } else {
            let wc = clamp(
                floor((2.0 + 2.2 * hash11(fi * 15.7 + 0.3)) * scale + 0.5),
                1.0,
                4.0,
            );
            let hc = clamp(
                floor((1.0 + 0.9 * hash11(fi * 16.9 + 1.9)) * scale + 0.5),
                1.0,
                2.0,
            );
            let cut = hash11(fi * 19.3 + 4.4);
            let cov = ash_pixel_cov(gc, gr, pcx, pcy, wc, hc, cut);
            if (cov > 0.0) {
                let ash_light = hash11(fi * 18.1 + 3.1);
                var ash_col = vec3<f32>(44.0, 40.0, 38.0) / 255.0;
                if (ash_light > 0.72) {
                    ash_col = vec3<f32>(162.0, 152.0, 140.0) / 255.0;
                } else if (ash_light > 0.36) {
                    ash_col = vec3<f32>(88.0, 80.0, 74.0) / 255.0;
                }
                let alpha = select(0.62, 0.82, ash_light > 0.5);
                bg = premul_over(bg, ash_col, cov * life_q * alpha * fxk);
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
    // 天气特效全部按 2px 像素格取整；烧角缺口也按整格裁切
    let burn_q = fx_cell_center(p, u.half, 2.0 * sc);
    let burn = fx_burn_sdf(burn_q, u.half, sc);
    if (is_heat && burn < 0.0) {
        // 烧掉右上角：整格挖掉，边缘是清晰的像素阶梯缺口
        sd = 10.0;
    }
    let mask = clamp(0.5 - sd, 0.0, 1.0);

    // Create 主题（像素游戏风）：2px 像素格阶梯切角轮廓 + 方形拼接缺口 + 零抗锯齿像素双层框；
    // 羊皮纸大底 #e4cca9、紫铜存根 #875a4d，天气像素动效全部保留并收在像素框内。
    if (u.extra.y > 0.5) {
        let cell = 2.0 * sc;
        // half 已由 glass_uniform_for 按「整格原点 + 整格数」对齐物理像素网格，直接作为格线基准；
        // 收起态待机呼吸按 1 格（2px）整格改变 half，格线仍落在偶数物理像素上。
        let be = u.half;
        let nx = i32(floor(2.0 * be.x / cell + 0.5));
        let ny = i32(floor(2.0 * be.y / cell + 0.5));
        let ix = i32(floor((p.x + be.x) / cell));
        let iy = i32(floor((p.y + be.y) / cell));
        let has_seam = u.seam.z > 0.3;
        let is_vert_seam = u.seam.w < 0.5;
        var a = ix;
        var b = iy;
        var na = nx;
        var nb = ny;
        var seam_a = i32(floor((be.x + u.seam.x) / cell));
        if (!is_vert_seam) {
            a = iy;
            b = ix;
            na = ny;
            nb = nx;
            seam_a = i32(floor((be.y + u.seam.y) / cell));
        }
        let inside_cell = create_cell_inside(a, b, na, nb, seam_a, has_seam);
        let is_rim = create_cell_rim(a, b, na, nb, seam_a, has_seam);
        let is_band = create_cell_band(a, b, na, nb, seam_a, has_seam);
        let is_seam_line = has_seam && inside_cell && !is_rim && abs(a - seam_a) == 0;
        // 撕线打孔齿孔：深紫铜实线段之间夹奶油色方孔（孔位用高对比奶油色实填，深壁纸下也清晰如打孔亮孔），
        // 孔距 6px（3 格），上下避开半圆缺口黑框并对称排布。
        let is_hole_row = b >= 4 && b <= (nb - 5) && ((b - 4) % 3 == 0);
        let hole_square = is_seam_line && is_hole_row && smoothstep(0.3, 0.8, u.seam.z) > 0.6;
        let line_seg = is_seam_line && !hole_square && smoothstep(0.3, 0.8, u.seam.z) > 0.5;

        let cream = vec3<f32>(251.0, 243.0, 223.0) / 255.0;
        let dark = vec3<f32>(69.0, 51.0, 44.0) / 255.0; // #45332c 暖炭褐外描边（比纯黑柔和，贴羊皮纸/紫铜都不过分刺眼）
        let copper = vec3<f32>(135.0, 90.0, 77.0) / 255.0; // #875a4d 存根紫铜
        let copper_main = vec3<f32>(153.0, 116.0, 98.0) / 255.0; // #997462 主票内框柔和紫铜线
        let stub_band = vec3<f32>(208.0, 168.0, 146.0) / 255.0; // #d0a892 存根内框柔和奶油线
        let paper = vec3<f32>(228.0, 204.0, 169.0) / 255.0; // #e4cca9 羊皮纸
        let tear_ink = vec3<f32>(92.0, 60.0, 58.0) / 255.0; // #5c3c3a 撕线柔和深紫铜

        var in_stub = false;
        if (has_seam) {
            if (is_vert_seam) {
                in_stub = select(a > seam_a, a < seam_a, u.seam.x < 0.0);
            } else {
                in_stub = select(a > seam_a, a < seam_a, u.seam.y < 0.0);
            }
        }
        let wt = u.fx_time.x * 0.20943951;
        if (!inside_cell || (is_heat && burn < 0.0)) {
            // 纯像素硬边轮廓（含缺口与像素圆角）：外部完全透明
            let empty = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            if (is_heat) {
                return heat_ash_over(empty, p, u.half, sc, wt, fxk);
            }
            return empty;
        }

        var col = select(paper, copper, in_stub);
        if (is_band) {
            col = select(copper_main, stub_band, in_stub);
        }
        if (is_rim) {
            col = dark;
        }
        if (line_seg) {
            col = tear_ink;
        } else if (hole_square) {
            col = cream;
        }

        // ── 天气特效（Create 收起态：全部在 2px 像素格上绘制，硬边平涂 + 整格动画）──
        // 1) 雨天：12 条像素雨滴持续向下落，出底后新的雨滴从顶部落回；奶油色→存根紫铜红
        if (fx > 0.5 && fx < 1.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let strip_cream = vec3<f32>(251.0, 243.0, 223.0) / 255.0;
            let strip_red = vec3<f32>(135.0, 90.0, 77.0) / 255.0;
            col = rain_strip(col, px, py, w, h, 0.045, 1.6, 0.03, 0.52, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.118, 1.2, 0.58, 0.40, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.176, 1.8, 0.27, 0.60, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.255, 1.4, 0.81, 0.46, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.315, 1.9, 0.12, 0.55, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.395, 1.6, 0.38, 0.58, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.450, 1.2, 0.92, 0.48, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.530, 1.8, 0.47, 0.54, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.590, 1.4, 0.85, 0.45, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.670, 1.6, 0.17, 0.62, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.725, 1.2, 0.54, 0.47, wt, sc, fxk, strip_cream, strip_red);
            col = rain_strip(col, px, py, w, h, 0.800, 1.9, 0.36, 0.41, wt, sc, fxk, strip_cream, strip_red);
        }
        // 2) 雪天：像素积雪带 + 阶梯像素冰挂 + 像素雪花结霜
        if (fx > 1.5 && fx < 2.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let ice_hi = vec3<f32>(251.0, 246.0, 234.0) / 255.0;
            let ice_mid = vec3<f32>(222.0, 235.0, 231.0) / 255.0;
            let ice_sh = vec3<f32>(143.0, 176.0, 189.0) / 255.0;
            col = snow_pixel(col, px, py, w, h, wt, sc, fxk, ice_hi, ice_mid, ice_sh);
            // 雪花结霜：5 枚 5×5 菱形大雪花 + 3 枚 3×3 十字小雪花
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
        // 3) 炎热：像素阶梯烧角 + 6 档焦痕色 Bayer 抖动的像素焦边，余烬亮带按 3 档呼吸
        if (is_heat) {
            let px = burn_q.x + u.half.x;
            let py = burn_q.y + u.half.y;
            if (px > 2.0 * u.half.x - 72.0 * sc && py < 58.0 * sc) {
                let bd = max(burn, 0.0);
                // 焦痕宽度随位置轻微起伏，避免机械等宽
                let char_w = (14.5
                    + 1.9 * sin(px / sc * 0.11 + py / sc * 0.17 - 1.1)
                    + 0.8 * sin(px / sc * 0.27 - py / sc * 0.13 + 2.3)) * sc;
                let t = clamp(bd / max(char_w, 1.0), 0.0, 1.0);
                if (bd < char_w) {
                    // 余烬亮带沿焦边缓缓流动 + 整体呼吸，量化成 3 档像素亮度
                    let flow = 0.5 + 0.5 * sin(px / sc * 0.16 + py / sc * 0.10 - wt * 10.0);
                    let breath = 0.82 + 0.18 * sin(wt * 8.0);
                    let glow_raw = clamp((0.28 + 0.72 * flow) * breath, 0.0, 1.0);
                    let glow = min(floor(glow_raw * 3.0), 2.0) / 2.0;
                    let gx = u32(floor(px / (2.0 * sc)));
                    let gy = u32(floor(py / (2.0 * sc)));
                    col = heat_scorch_dith(t, glow, gx, gy);
                }
            }
        }
        // 4) 阴天/多云：底部几朵半透明像素灰云，灰度各不相同，全部朝右匀速移动并循环进场
        if (fx > 3.5 && fx < 4.5 && fxk > 0.01) {
            col = cloud_layer(
                col, p, u.half, 0.085, 42.0 * sc, 9.5 * sc, sc,
                6.0, wt, 0.0,
                0.66, 0.68, 0.84, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.27, 58.0 * sc, 11.5 * sc, sc,
                4.6, wt, 0.8 * sc,
                0.56, 0.60, 0.78, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.54, 64.0 * sc, 12.5 * sc, sc,
                7.2, wt, -0.5 * sc,
                0.48, 0.56, 0.74, fxk,
            );
            col = cloud_layer(
                col, p, u.half, 0.84, 52.0 * sc, 10.5 * sc, sc,
                5.4, wt, 0.4 * sc,
                0.62, 0.64, 0.81, fxk,
            );
        }
        // 5) 大雾：右上角向下挂 Minecraft 像素小灯笼，整格摆动、3 档像素呼吸发光
        if (fx > 4.5 && fx < 5.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let cell = 2.0 * sc;
            let gc = floor(px / cell);
            let gr = floor(py / cell);
            let total_cols = floor(w / cell);
            let anchor_col = total_cols - 7.0;
            let sway_c = round(1.1 * sin(wt * 12.0));
            let iron = vec3<f32>(16.0, 12.0, 10.0) / 255.0;
            let slate = vec3<f32>(64.0, 64.0, 64.0) / 255.0;
            let amber = vec3<f32>(191.0, 154.0, 68.0) / 255.0;
            let ember = vec3<f32>(162.0, 75.0, 63.0) / 255.0;
            let glow_raw = 0.5 + 0.5 * sin(wt * 8.0);
            let glow = min(floor(glow_raw * 3.0), 2.0) / 2.0;
            let amber_lit = mix(amber, vec3<f32>(232.0, 190.0, 102.0) / 255.0, glow * 0.7);
            let amber_low = mix(amber_lit, ember, 0.35);
            let core_lit = mix(cream, vec3<f32>(255.0, 232.0, 174.0) / 255.0, glow * 0.5);
            // 两节像素吊链：上节固定，下节随摆动偏半格
            if (gr == 0.0 && gc == anchor_col) {
                col = mix(col, iron, fxk);
            }
            let chain1 = anchor_col + round(sway_c * 0.5);
            if (gr == 1.0 && gc == chain1) {
                col = mix(col, iron, fxk);
            }
            // 5×8 像素灯笼精灵（2px 整格）
            let cx = anchor_col + sway_c;
            let lx = gc - (cx - 2.0);
            let ly = gr - 2.0;
            if (lx >= 0.0 && lx <= 4.0 && ly >= 0.0 && ly <= 7.0) {
                var has = true;
                var pc = iron;
                if (ly == 0.0) {
                    if (lx != 2.0) { has = false; }
                } else if (ly == 1.0) {
                    if (lx < 1.0 || lx > 3.0) { has = false; } else if (lx == 2.0) { pc = slate; }
                } else if (ly == 2.0 || ly == 6.0) {
                    pc = iron;
                } else if (ly == 7.0) {
                    if (lx < 1.0 || lx > 3.0) { has = false; }
                } else {
                    if (lx == 0.0 || lx == 4.0) {
                        pc = iron;
                    } else if (ly == 4.0 && lx == 2.0) {
                        pc = core_lit;
                    } else if (ly == 5.0) {
                        pc = amber_low;
                    } else {
                        pc = amber_lit;
                    }
                }
                if (has) {
                    col = mix(col, pc, fxk);
                }
            }
        }
        // 6) 雷暴：冷蓝像素骤雨 + 每 3 秒两次锯齿像素闪电；闪电瞬间整张票面轻微提亮
        if (fx > 5.5 && fx < 6.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let storm_hi = vec3<f32>(190.0, 210.0, 220.0) / 255.0;
            let storm_lo = vec3<f32>(64.0, 84.0, 104.0) / 255.0;
            col = rain_strip(col, px, py, w, h, 0.055, 1.6, 0.12, 0.50, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.130, 1.2, 0.57, 0.42, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.210, 1.8, 0.29, 0.58, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.305, 1.4, 0.84, 0.46, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.400, 1.9, 0.16, 0.54, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.505, 1.6, 0.63, 0.50, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.605, 1.2, 0.38, 0.44, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.700, 1.8, 0.91, 0.60, wt, sc, fxk, storm_hi, storm_lo);
            col = rain_strip(col, px, py, w, h, 0.780, 1.4, 0.22, 0.47, wt, sc, fxk, storm_hi, storm_lo);
            let ts = wt * 4.7746483;
            let cyc = ts - floor(ts / 3.0) * 3.0;
            let flash = select(0.0, 1.0, cyc < 0.18 || (cyc > 0.28 && cyc < 0.42));
            if (flash > 0.5) {
                let flash_col = vec3<f32>(255.0, 248.0, 214.0) / 255.0;
                col = mix(col, flash_col, 0.12 * fxk);
                let cell = 2.0 * sc;
                let gc = floor(px / cell);
                let gr = floor(py / cell);
                let total_cols = floor(w / cell);
                let cx = round(0.34 * total_cols);
                if (gr >= 1.0 && gr <= 11.0) {
                    var off = 0.0;
                    if (gr >= 3.0 && gr <= 4.0) {
                        off = -1.0;
                    } else if (gr >= 6.0 && gr <= 7.0) {
                        off = 1.0;
                    } else if (gr >= 9.0) {
                        off = -1.0;
                    }
                    let wide = gr <= 1.0 || gr >= 10.0;
                    let on_bolt = gc == cx + off || (wide && gc == cx + off + 1.0);
                    if (on_bolt) {
                        col = mix(col, flash_col, 0.96 * fxk);
                    }
                }
            }
        }
        // 7) 冰雹：3×3 像素冰粒从顶部落下，冷白高光 + 冰蓝阴影，出底循环
        if (fx > 6.5 && fx < 7.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let hail_hi = vec3<f32>(251.0, 246.0, 234.0) / 255.0;
            let hail_mid = vec3<f32>(222.0, 235.0, 231.0) / 255.0;
            let hail_sh = vec3<f32>(143.0, 176.0, 189.0) / 255.0;
            col = hail_stone(col, px, py, w, h, 0.040, 0.55, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.080, 0.18, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.120, 0.82, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.160, 0.36, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.200, 0.68, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.240, 0.08, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.280, 0.47, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.320, 0.90, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.360, 0.25, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.400, 0.62, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.440, 0.11, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.480, 0.73, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.520, 0.39, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.560, 0.95, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.600, 0.52, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.640, 0.20, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.680, 0.77, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.720, 0.43, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.760, 0.86, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
            col = hail_stone(col, px, py, w, h, 0.800, 0.30, wt, sc, fxk, hail_hi, hail_mid, hail_sh);
        }
        // 8) 雨夹雪 / 冻雨：稀疏雨条 + 像素雪花同时出现，既有下落雨也有飘落雪
        if (fx > 7.5 && fx < 8.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            col = rain_strip(col, px, py, w, h, 0.075, 1.6, 0.15, 0.46, wt, sc, fxk, cream, copper);
            col = rain_strip(col, px, py, w, h, 0.215, 1.2, 0.68, 0.40, wt, sc, fxk, cream, copper);
            col = rain_strip(col, px, py, w, h, 0.355, 1.8, 0.32, 0.54, wt, sc, fxk, cream, copper);
            col = rain_strip(col, px, py, w, h, 0.500, 1.4, 0.87, 0.44, wt, sc, fxk, cream, copper);
            col = rain_strip(col, px, py, w, h, 0.645, 1.6, 0.49, 0.50, wt, sc, fxk, cream, copper);
            col = rain_strip(col, px, py, w, h, 0.775, 1.2, 0.20, 0.42, wt, sc, fxk, cream, copper);
            let flake_hi = vec3<f32>(255.0, 252.0, 244.0) / 255.0;
            let flake_mid = vec3<f32>(205.0, 229.0, 232.0) / 255.0;
            col = snow_flake_anim(col, px, py, w, h, 0.14, 0.30, 3.6, 1.4, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.29, 0.72, 2.8, 3.6, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.44, 0.22, 3.2, 5.2, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.59, 0.78, 3.4, 2.1, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.73, 0.45, 2.7, 4.7, wt, sc, fxk, flake_hi, flake_mid);
            col = snow_flake_anim(col, px, py, w, h, 0.82, 0.14, 3.0, 6.1, wt, sc, fxk, flake_hi, flake_mid);
        }
        // 9) 霾 / 浮尘 / 扬沙：黄铜与紫铜像素尘带全部朝右匀速飘过并循环
        if (fx > 8.5 && fx < 9.5 && fxk > 0.01) {
            let px = p.x + u.half.x;
            let py = p.y + u.half.y;
            let w = 2.0 * u.half.x;
            let h = 2.0 * u.half.y;
            let dust_brass = vec3<f32>(191.0, 154.0, 68.0) / 255.0;
            let dust_copper = vec3<f32>(135.0, 90.0, 77.0) / 255.0;
            let dust_light = vec3<f32>(228.0, 204.0, 169.0) / 255.0;
            col = dust_wisp(col, px, py, w, h, 0.20, 0.05, 0.26, 5.0, wt, sc, fxk, dust_brass, dust_light, 0.42);
            col = dust_wisp(col, px, py, w, h, 0.48, 0.42, 0.34, 7.0, wt, sc, fxk, dust_copper, cream, 0.34);
            col = dust_wisp(col, px, py, w, h, 0.72, 0.68, 0.30, 4.2, wt, sc, fxk, dust_brass, dust_light, 0.38);
            col = dust_wisp(col, px, py, w, h, 0.34, 0.86, 0.20, 8.0, wt, sc, fxk, dust_copper, paper, 0.26);
        }

        // 天气像素动效绘制完成后重描内框细线、外框黑边与撕线齿孔，保证边框与打孔撕线始终利落不被雨雪盖住
        if (is_band) {
            col = select(copper_main, stub_band, in_stub);
        }
        if (is_rim) {
            col = dark;
        }
        if (line_seg) {
            col = tear_ink;
        } else if (hole_square) {
            col = cream;
        }
        var result = vec4<f32>(col, 1.0);
        if (is_heat) {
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
    // Create 像素票面的 2px 像素格必须与物理像素网格严格对齐：左上角（格线原点）与整格数量都取 cell 整数倍，
    // 消除亚像素中心把每格拆到 3 列物理像素产生的灰边，同时允许收起态呼吸按 1 格（2px）整格改变票面高度；
    // 拼接缝按全局位置回算保持对齐边界。
    let cell = 2.0 * scale;
    let qcell = |v: f32| (v / cell).round() * cell;
    let (cx, cy, hw, hh) = if g.solid {
        let ox = qcell((g.cx - g.half_w) * scale);
        let oy = qcell((g.cy - g.half_h) * scale);
        let nx = ((2.0 * g.half_w * scale) / cell).round().max(1.0);
        let ny = ((2.0 * g.half_h * scale) / cell).round().max(1.0);
        let hw = nx * cell * 0.5;
        let hh = ny * cell * 0.5;
        (ox + hw, oy + hh, hw, hh)
    } else {
        (g.cx * scale, g.cy * scale, g.half_w * scale, g.half_h * scale)
    };
    let seam_x = (g.cx + g.seam_x) * scale - cx;
    let seam_y = (g.cy + g.seam_y) * scale - cy;
    GlassUniform {
        window: [win_w, win_h],
        center: [cx, cy],
        half: [hw, hh],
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
            seam_x,
            seam_y,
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