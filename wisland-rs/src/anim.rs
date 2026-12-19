// 弹簧动画：半隐式欧拉 + 固定子步长，保证 60fps 下稳定丝滑。
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
    pub k: f32,    // 刚度
    pub zeta: f32, // 阻尼比
}

impl Spring {
    pub fn new(x: f32, k: f32, zeta: f32) -> Self {
        Self {
            x,
            v: 0.0,
            target: x,
            k,
            zeta,
        }
    }

    pub fn to(&mut self, target: f32, k: f32, zeta: f32) {
        self.target = target;
        self.k = k;
        self.zeta = zeta;
    }

    pub fn snap(&mut self) {
        self.x = self.target;
        self.v = 0.0;
    }

    pub fn active(&self) -> bool {
        (self.x - self.target).abs() > 0.02 || self.v.abs() > 0.2
    }

    pub fn step(&mut self, dt: f32) {
        if !self.active() {
            if (self.x - self.target).abs() > 0.0 || self.v != 0.0 {
                self.x = self.target;
                self.v = 0.0;
            }
            return;
        }
        // 固定 1/240s 子步，避免大帧间隔导致发散
        let sub = 1.0 / 240.0;
        let mut remain = dt.clamp(0.0, 0.05);
        while remain > 0.0 {
            let h = remain.min(sub);
            // 临界阻尼系数 c = 2 * zeta * sqrt(k)
            let c = 2.0 * self.zeta * self.k.sqrt();
            let a = -self.k * (self.x - self.target) - c * self.v;
            self.v += a * h;
            self.x += self.v * h;
            remain -= h;
        }
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = clamp01((x - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}