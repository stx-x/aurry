//! 原生 Rust + GPUI 动态 ASCII 锦鲤池塘引擎（灵感与仿生算法复刻自 MIT 开源项目 `stqfdyr/ascii-pond`）
//! - 20 节脊椎行波游动、胸鳍/尾鳍仿生轮廓、红白/三色/丹顶花纹与湿润鳞光
//! - 尾流扩散、切线字符水纹波圈、点击空白水面投喂颗粒与锦鲤聚拢抢食
//! - 纯 GPU `canvas()` 按活跃行批处理渲染，低 CPU 占用，双主题自动适配

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use gpui_kit::*;
use parking_lot::Mutex;

use crate::ui_kit::mono_font_family;

const NODES: usize = 20;
const BODY_END: f32 = 0.74;
const MAX_BEND: f32 = 0.16;
const RIPPLE_SPEED: f32 = 54.0;
const PELLET_LIFE: f32 = 14.0;
const PELLET_SINK: f32 = 9.0;
const PELLET_MAX: usize = 24;
const BITE_LIFE: f32 = 0.45;
const TILE_GLYPHS: &[u8] = b"t%SX8@#";
const SUBSAMPLES: [(f32, f32); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

const F_NONE: u8 = 0;
const F_BODY: u8 = 1;
const F_FIN: u8 = 2;
const F_EYE: u8 = 3;
const F_BARBEL: u8 = 4;

#[derive(Clone, Copy)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    fn mix(self, other: Self, k: f32) -> Self {
        let k = k.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 + (other.r as f32 - self.r as f32) * k) as u8,
            g: (self.g as f32 + (other.g as f32 - self.g as f32) * k) as u8,
            b: (self.b as f32 + (other.b as f32 - self.b as f32) * k) as u8,
        }
    }

    fn shade(self, k: f32) -> Self {
        Self {
            r: ((self.r as f32) * k).clamp(0.0, 255.0) as u8,
            g: ((self.g as f32) * k).clamp(0.0, 255.0) as u8,
            b: ((self.b as f32) * k).clamp(0.0, 255.0) as u8,
        }
    }

    fn to_hsla(self, alpha: f32) -> Hsla {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        let packed = ((self.r as u32) << 24) | ((self.g as u32) << 16) | ((self.b as u32) << 8) | a;
        rgba(packed).into()
    }
}

#[derive(Clone, Copy)]
struct PondPalette {
    bg: Rgb,
    water: Rgb,
    shadow: Rgb,
    shadow_alpha: f32,
    pellet: Rgb,
    white: Rgb,
    black: Rgb,
    fin: Rgb,
    eye: Rgb,
    hi: [Rgb; 6],
    alpha: f32,
    depth_floor: f32,
    tile_lo: f32,
    tile_hi: f32,
    ink: f32,
}

impl PondPalette {
    fn for_mode(is_dark: bool) -> Self {
        if is_dark {
            Self {
                bg: Rgb::new(14, 18, 29),
                water: Rgb::new(148, 210, 245),
                shadow: Rgb::new(2, 4, 10),
                shadow_alpha: 0.45,
                pellet: Rgb::new(242, 182, 102),
                white: Rgb::new(224, 232, 242),
                black: Rgb::new(72, 80, 102),
                fin: Rgb::new(186, 204, 224),
                eye: Rgb::new(16, 20, 28),
                hi: [
                    Rgb::new(112, 26, 30),
                    Rgb::new(168, 38, 34),
                    Rgb::new(214, 62, 36),
                    Rgb::new(240, 100, 42),
                    Rgb::new(250, 142, 60),
                    Rgb::new(255, 184, 106),
                ],
                alpha: 0.72,
                depth_floor: 0.36,
                tile_lo: 0.62,
                tile_hi: 0.94,
                ink: 0.42,
            }
        } else {
            Self {
                bg: Rgb::new(241, 244, 249),
                water: Rgb::new(56, 82, 112),
                shadow: Rgb::new(82, 96, 118),
                shadow_alpha: 0.16,
                pellet: Rgb::new(186, 114, 42),
                white: Rgb::new(124, 134, 150),
                black: Rgb::new(42, 48, 62),
                fin: Rgb::new(146, 158, 174),
                eye: Rgb::new(26, 32, 44),
                hi: [
                    Rgb::new(140, 28, 26),
                    Rgb::new(186, 42, 28),
                    Rgb::new(222, 66, 34),
                    Rgb::new(238, 104, 42),
                    Rgb::new(244, 144, 72),
                    Rgb::new(248, 178, 120),
                ],
                alpha: 0.76,
                depth_floor: 0.48,
                tile_lo: 0.72,
                tile_hi: 0.50,
                ink: 0.44,
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_f32(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        ((x >> 40) as u32) as f32 / ((1u32 << 24) as f32)
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + self.next_f32() * (hi - lo)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KoiVariety {
    Kohaku,
    Sanke,
    Tancho,
}

#[derive(Clone, Copy)]
struct Patch {
    s: f32,
    v: f32,
    rs: f32,
    rv: f32,
}

#[derive(Clone, Copy)]
struct FinProfile {
    flare: f32,
    c1: f32,
    s1: f32,
    r1: f32,
    c2: f32,
    s2: f32,
    r2: f32,
}

impl FinProfile {
    fn new(flare: f32) -> Self {
        let a1 = 0.85 + 0.5 * (flare - 1.0);
        Self {
            flare,
            c1: a1.cos(),
            s1: a1.sin(),
            r1: 0.066 * flare,
            c2: 0.75f32.cos(),
            s2: 0.75f32.sin(),
            r2: 0.036,
        }
    }
}

#[derive(Clone, Copy)]
enum Mood {
    Cruise,
    Glide,
    Explore,
    Rest,
}

struct Koi {
    id: i32,
    red_patches: Vec<Patch>,
    black_patches: Vec<Patch>,
    length: f32,
    nodes: [(f32, f32); NODES],
    spine: [(f32, f32); NODES],
    arc: [f32; NODES],
    arc_total: f32,
    heading: f32,
    speed: f32,
    turn: f32,
    wander: f32,
    phase: f32,
    fin_phase: f32,
    beat: f32,
    tempo: f32,
    depth: f32,
    depth_target: f32,
    depth_max: f32,
    mood: Mood,
    mood_until: f32,
    goal_x: f32,
    goal_y: f32,
    has_goal: bool,
    next_stroke: f32,
    stroke_until: f32,
    gulp: f32,
}

struct Pellet {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    born: f32,
    land_at: f32,
    landed: bool,
    eaten: bool,
}

struct Ripple {
    x: f32,
    y: f32,
    born: f32,
    strength: f32,
}

struct Bite {
    x: f32,
    y: f32,
    born: f32,
}

#[derive(Default)]
struct CellGrid {
    cols: usize,
    rows: usize,
    cell_w: f32,
    cell_h: f32,
    glyph: Vec<u8>,
    glyph_color: Vec<Rgb>,
    glyph_alpha: Vec<f32>,
    tile_color: Vec<Rgb>,
    tile_alpha: Vec<f32>,
    shadow: Vec<u8>,
    energy: Vec<f32>,
    energy_tmp: Vec<f32>,
    ripple_alpha: Vec<f32>,
    ripple_glyph: Vec<u8>,
}

impl CellGrid {
    fn resize(&mut self, width: f32, height: f32) {
        let cw = (width / 128.0).round().clamp(9.0, 12.0);
        let ch = cw + 2.0;
        let cols = (width / cw).ceil().max(1.0) as usize;
        let rows = (height / ch).ceil().max(1.0) as usize;
        if self.cols == cols && self.rows == rows && (self.cell_w - cw).abs() < 0.1 {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.cell_w = cw;
        self.cell_h = ch;
        let n = cols * rows;
        self.glyph = vec![0; n];
        self.glyph_color = vec![Rgb::new(0, 0, 0); n];
        self.glyph_alpha = vec![0.0; n];
        self.tile_color = vec![Rgb::new(0, 0, 0); n];
        self.tile_alpha = vec![0.0; n];
        self.shadow = vec![0; n];
        self.energy = vec![0.0; n];
        self.energy_tmp = vec![0.0; n];
        self.ripple_alpha = vec![0.0; n];
        self.ripple_glyph = vec![0; n];
    }

    fn cell_index(&self, x: f32, y: f32) -> Option<usize> {
        let c = (x / self.cell_w).floor() as isize;
        let r = (y / self.cell_h).floor() as isize;
        if c < 0 || r < 0 || c as usize >= self.cols || r as usize >= self.rows {
            return None;
        }
        Some(r as usize * self.cols + c as usize)
    }

    fn stir(&mut self, x: f32, y: f32, amount: f32) {
        if let Some(i) = self.cell_index(x, y) {
            self.energy[i] = (self.energy[i] + amount).min(1.5);
        }
    }

    fn diffuse(&mut self, dt: f32) {
        let cols = self.cols;
        let rows = self.rows;
        if cols == 0 || rows == 0 {
            return;
        }
        let decay = (-dt * 1.15).exp();
        // 快速活跃判定：水面能量全归零时跳过整张网格扩散，零视觉差异省下数千次浮点运算
        let mut any_active = false;
        for &e in &self.energy {
            if e > 0.004 {
                any_active = true;
                break;
            }
        }
        if !any_active {
            return;
        }
        for r in 0..rows {
            let row_off = r * cols;
            for c in 0..cols {
                let i = row_off + c;
                let center = self.energy[i];
                let l = if c > 0 { self.energy[i - 1] } else { center };
                let rt = if c + 1 < cols {
                    self.energy[i + 1]
                } else {
                    center
                };
                let u = if r > 0 { self.energy[i - cols] } else { center };
                let d = if r + 1 < rows {
                    self.energy[i + cols]
                } else {
                    center
                };
                let v = (center * 4.0 + l + rt + u + d) * 0.125 * decay;
                self.energy_tmp[i] = if v > 0.002 { v } else { 0.0 };
            }
        }
        std::mem::swap(&mut self.energy, &mut self.energy_tmp);
    }
}

pub struct AsciiPondEngine {
    width: f32,
    height: f32,
    time: f32,
    rng: Rng,
    next_id: i32,
    koi: Vec<Koi>,
    pellets: Vec<Pellet>,
    ripples: Vec<Ripple>,
    bites: Vec<Bite>,
    grid: CellGrid,
    wake_accum: f32,
    // 复用的帧级临时缓冲（杜绝 30 FPS 每帧堆分配）
    order_buf: Vec<usize>,
    line_buf: String,
    runs_buf: Vec<TextRun>,
}

impl AsciiPondEngine {
    pub fn new() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            time: 0.0,
            rng: Rng::new(0xA477_90AD_5EED_4019),
            next_id: 1,
            koi: Vec::new(),
            pellets: Vec::new(),
            ripples: Vec::new(),
            bites: Vec::new(),
            grid: CellGrid::default(),
            wake_accum: 0.0,
            order_buf: Vec::with_capacity(8),
            line_buf: String::with_capacity(160),
            runs_buf: Vec::with_capacity(32),
        }
    }

    pub fn ensure_sized(&mut self, width: f32, height: f32) {
        let w = width.max(320.0);
        let h = height.max(240.0);
        let first = self.koi.is_empty();
        self.width = w;
        self.height = h;
        self.grid.resize(w, h);
        if first {
            // 4 条成鱼 + 2 条深水幼鱼，形成立体层次感
            for _ in 0..4 {
                self.spawn_koi(false);
            }
            for _ in 0..2 {
                self.spawn_koi(true);
            }
        }
    }

    /// 点击空白水面投喂颗粒并泛起双环水纹波圈
    pub fn feed_at(&mut self, x: f32, y: f32) {
        if self.width <= 0.0 || self.height <= 0.0 {
            return;
        }
        self.ripples.push(Ripple {
            x,
            y,
            born: self.time,
            strength: 0.38,
        });
        let room = PELLET_MAX.saturating_sub(self.pellets.len());
        let count = (4 + (self.rng.next_f32() * 3.0) as usize).min(room);
        for _ in 0..count {
            let a = self.rng.range(0.0, TAU);
            let r = self.rng.next_f32().sqrt() * 34.0;
            let drift = self.rng.range(2.5, 6.5);
            self.pellets.push(Pellet {
                x: (x + a.cos() * r * 1.25).clamp(16.0, self.width - 16.0),
                y: (y + a.sin() * r).clamp(16.0, self.height - 16.0),
                vx: a.cos() * drift,
                vy: a.sin() * drift,
                born: self.time,
                land_at: self.rng.range(0.14, 0.42),
                landed: false,
                eaten: false,
            });
        }
    }

    fn spawn_koi(&mut self, young: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let base_len = (self.width.min(self.height) * 0.42).clamp(160.0, 340.0);
        let length = base_len * if young {
            self.rng.range(0.36, 0.48)
        } else {
            self.rng.range(0.66, 0.96)
        };
        let depth_max = if young { 0.65 } else { 1.0 };
        let depth = self.rng.range(0.42, depth_max);
        let seg = length / ((NODES - 1) as f32);
        let x = self.rng.range(self.width * 0.12, self.width * 0.88);
        let y = self.rng.range(self.height * 0.14, self.height * 0.86);
        let heading = self.rng.range(0.0, TAU);

        let mut nodes = [(0.0, 0.0); NODES];
        for (n, pt) in nodes.iter_mut().enumerate() {
            *pt = (
                x - heading.cos() * seg * (n as f32),
                y - heading.sin() * seg * (n as f32),
            );
        }

        let pick = self.rng.next_f32();
        let variety = if pick < 0.52 {
            KoiVariety::Kohaku
        } else if pick < 0.84 {
            KoiVariety::Sanke
        } else {
            KoiVariety::Tancho
        };
        let (red_patches, black_patches) = generate_markings(id, variety);

        self.koi.push(Koi {
            id,
            red_patches,
            black_patches,
            length,
            nodes,
            spine: nodes,
            arc: [0.0; NODES],
            arc_total: length,
            heading,
            speed: self.rng.range(24.0, 42.0),
            turn: 0.0,
            wander: self.rng.range(-0.4, 0.4),
            phase: self.rng.range(0.0, TAU),
            fin_phase: self.rng.range(0.0, TAU),
            beat: 0.35,
            tempo: self.rng.range(0.88, 1.12),
            depth,
            depth_target: depth,
            depth_max,
            mood: Mood::Cruise,
            mood_until: self.rng.range(4.0, 12.0),
            goal_x: x,
            goal_y: y,
            has_goal: false,
            next_stroke: self.rng.range(0.5, 3.5),
            stroke_until: 0.0,
            gulp: 0.0,
        });
    }

    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.004, 0.05);
        self.time += dt;
        let t = self.time;
        let w = self.width;
        let h = self.height;
        if w <= 0.0 || h <= 0.0 {
            return;
        }

        // 1. 更新饵料颗粒下落与水面漂移
        for p in &mut self.pellets {
            if !p.landed {
                if t - p.born >= p.land_at {
                    p.landed = true;
                    self.ripples.push(Ripple {
                        x: p.x,
                        y: p.y,
                        born: t,
                        strength: 0.14,
                    });
                }
                continue;
            }
            let damp = (-dt * 0.22).exp();
            p.vx *= damp;
            p.vy *= damp;
            p.x = (p.x + p.vx * dt).clamp(12.0, w - 12.0);
            p.y = (p.y + p.vy * dt).clamp(12.0, h - 12.0);
        }

        // 2. 收集各鱼头部坐标做轻柔鱼群排斥
        let heads: Vec<(f32, f32, f32)> = self
            .koi
            .iter()
            .map(|k| (k.nodes[0].0, k.nodes[0].1, k.length))
            .collect();

        // 3. 推进每条锦鲤的仿生游动与 20 节脊椎约束
        for idx in 0..self.koi.len() {
            let k = &mut self.koi[idx];
            if t >= k.mood_until {
                let r = self.rng.next_f32();
                k.mood = if r < 0.42 {
                    Mood::Cruise
                } else if r < 0.68 {
                    Mood::Glide
                } else if r < 0.90 {
                    Mood::Explore
                } else {
                    Mood::Rest
                };
                k.mood_until = t + self.rng.range(5.0, 15.0);
                k.depth_target = match k.mood {
                    Mood::Rest => self.rng.range(0.28, 0.55),
                    _ => self.rng.range(0.48, k.depth_max),
                };
                if matches!(k.mood, Mood::Explore) {
                    k.goal_x = self.rng.range(w * 0.12, w * 0.88);
                    k.goal_y = self.rng.range(h * 0.14, h * 0.86);
                    k.has_goal = true;
                } else {
                    k.has_goal = false;
                }
            }

            // 寻找最近落水饵料
            let hx = k.nodes[0].0;
            let hy = k.nodes[0].1;
            let mut nearest_food: Option<(usize, f32)> = None;
            let rush_r2 = 520.0 * 520.0;
            for (pi, p) in self.pellets.iter().enumerate() {
                if !p.landed || p.eaten {
                    continue;
                }
                let d2 = (p.x - hx).powi(2) + (p.y - hy).powi(2);
                if d2 < rush_r2 && nearest_food.is_none_or(|(_, best)| d2 < best) {
                    nearest_food = Some((pi, d2));
                }
            }

            let cruise_speed = k.length * 0.24 * k.tempo;
            let mut target_speed = match k.mood {
                Mood::Cruise => cruise_speed * 0.92,
                Mood::Glide => cruise_speed * 0.72,
                Mood::Explore => cruise_speed * 1.15,
                Mood::Rest => cruise_speed * 0.28,
            };

            let mut desired_angle = k.heading;
            let mut has_steer = false;

            if let Some((pi, d2)) = nearest_food {
                let p = &mut self.pellets[pi];
                let d = d2.sqrt();
                desired_angle = (p.y - hy).atan2(p.x - hx);
                has_steer = true;
                target_speed = cruise_speed * 1.75;
                k.depth_target = k.depth_max;
                if d < k.length * 0.11 {
                    p.eaten = true;
                    k.gulp = 1.0;
                    self.bites.push(Bite {
                        x: p.x,
                        y: p.y,
                        born: t,
                    });
                    self.ripples.push(Ripple {
                        x: p.x,
                        y: p.y,
                        born: t,
                        strength: 0.28,
                    });
                }
            } else if k.has_goal {
                let d = (k.goal_x - hx).hypot(k.goal_y - hy);
                if d < k.length * 0.45 {
                    k.has_goal = false;
                } else {
                    desired_angle = (k.goal_y - hy).atan2(k.goal_x - hx);
                    has_steer = true;
                }
            }

            // 池塘四壁轻柔回游引导
            let margin = (k.length * 0.45).clamp(64.0, 140.0);
            let mut wall_x = 0.0f32;
            let mut wall_y = 0.0f32;
            if hx < margin {
                wall_x += (margin - hx) / margin;
            } else if hx > w - margin {
                wall_x -= (hx - (w - margin)) / margin;
            }
            if hy < margin {
                wall_y += (margin - hy) / margin;
            } else if hy > h - margin {
                wall_y -= (hy - (h - margin)) / margin;
            }

            // 同伴轻柔避让
            for (oi, &(ox, oy, ol)) in heads.iter().enumerate() {
                if oi == idx {
                    continue;
                }
                let dx = hx - ox;
                let dy = hy - oy;
                let d = dx.hypot(dy).max(1.0);
                let sep = (k.length + ol) * 0.22;
                if d < sep {
                    let push = (1.0 - d / sep) * 0.7;
                    wall_x += (dx / d) * push;
                    wall_y += (dy / d) * push;
                }
            }

            if wall_x.abs() > 0.01 || wall_y.abs() > 0.01 {
                let wall_angle = wall_y.atan2(wall_x);
                let blend = (wall_x.hypot(wall_y)).clamp(0.0, 1.0);
                let base_dir = if has_steer { desired_angle } else { k.heading };
                desired_angle = base_dir + angle_diff(base_dir, wall_angle) * blend;
                has_steer = true;
            }

            // 自然游荡角速度
            k.wander += self.rng.range(-1.0, 1.0) * dt * 1.4;
            k.wander *= (-dt * 1.6).exp();

            let turn_cmd = if has_steer {
                angle_diff(k.heading, desired_angle).clamp(-1.6, 1.6)
            } else {
                k.wander * 0.65
            };
            k.turn += (turn_cmd - k.turn) * (1.0 - (-dt * 3.8).exp());
            let max_turn_rate = 1.45;
            k.heading = (k.heading + k.turn.clamp(-max_turn_rate, max_turn_rate) * dt).rem_euclid(TAU);

            // 间歇摆尾爆发与滑行惯性
            if t >= k.next_stroke {
                k.stroke_until = t + self.rng.range(0.55, 1.3);
                k.next_stroke = t + self.rng.range(2.2, 5.5);
            }
            let beating = t < k.stroke_until || nearest_food.is_some();
            let beat_target = if beating { 0.85 } else { 0.22 };
            k.beat += (beat_target - k.beat) * (1.0 - (-dt * 3.2).exp());
            k.speed += (target_speed - k.speed) * (1.0 - (-dt * 2.1).exp());
            k.depth += (k.depth_target - k.depth) * (1.0 - (-dt * 0.9).exp());
            k.gulp = (k.gulp - dt * 2.4).max(0.0);

            k.phase = (k.phase + dt * (2.6 + 4.4 * k.beat) * k.tempo).rem_euclid(TAU);
            k.fin_phase = (k.fin_phase + dt * 2.2 * k.tempo).rem_euclid(TAU);

            // 头部前进 + 20 节脊椎跟随约束（限最大曲率 MAX_BEND）
            let seg = k.length / ((NODES - 1) as f32);
            k.nodes[0].0 += k.heading.cos() * k.speed * dt;
            k.nodes[0].1 += k.heading.sin() * k.speed * dt;

            let mut prev_dir = k.heading + PI;
            for n in 1..NODES {
                let (px, py) = k.nodes[n - 1];
                let (cx, cy) = k.nodes[n];
                let raw_dir = (cy - py).atan2(cx - px);
                let d = angle_diff(prev_dir, raw_dir).clamp(-MAX_BEND, MAX_BEND);
                let dir = prev_dir + d;
                k.nodes[n] = (px + dir.cos() * seg, py + dir.sin() * seg);
                prev_dir = dir;
            }
        }

        // 4. 清理过期的颗粒、水纹和咬合火花
        self.pellets
            .retain(|p| !p.eaten && (t - p.born) < PELLET_LIFE);
        self.ripples.retain(|r| (t - r.born) < ripple_life(r));
        self.bites.retain(|b| (t - b.born) < BITE_LIFE);

        // 5. 60Hz 等效尾流沉积与水波扩散
        self.wake_accum += dt;
        if self.wake_accum >= 1.0 / 60.0 {
            let wake_dt = self.wake_accum.min(0.06);
            self.wake_accum = 0.0;
            for k in &self.koi {
                for n in (NODES - 4)..NODES {
                    let (nx, ny) = k.nodes[n];
                    self.grid.stir(nx, ny, 0.032 + k.speed * 0.0011);
                }
            }
            self.grid.diffuse(wake_dt);
        }
    }

    /// 将当前池塘一帧直接光栅化到 GPU `Window`（按活跃行一次 `shape_line` 批绘，极低开销）
    pub fn paint_frame(
        &mut self,
        bounds: Bounds<Pixels>,
        is_dark: bool,
        intensity: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        if w < 120.0 || h < 100.0 {
            return;
        }
        self.ensure_sized(w, h);

        let pal = PondPalette::for_mode(is_dark);
        let cols = self.grid.cols;
        let rows = self.grid.rows;
        let cw = self.grid.cell_w;
        let ch = self.grid.cell_h;
        let n_cells = cols * rows;

        self.grid.glyph.fill(0);
        self.grid.tile_alpha.fill(0.0);
        self.grid.shadow.fill(0);
        self.grid.glyph_alpha.fill(0.0);

        // 1. 按深度从深到浅绘制每条锦鲤进网格（复用 order_buf，零每帧堆分配）
        self.order_buf.clear();
        self.order_buf.extend(0..self.koi.len());
        self.order_buf.sort_by(|&a, &b| {
            self.koi[a]
                .depth
                .partial_cmp(&self.koi[b].depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for idx in 0..self.order_buf.len() {
            let ki = self.order_buf[idx];
            draw_koi_into_grid(&mut self.koi[ki], &mut self.grid, &pal, self.time);
        }

        // 2. 合成阴影、尾流、双环切线波纹、饵料与咬合闪光（单趟合并阴影与尾流扫描）
        for i in 0..n_cells {
            if self.grid.glyph[i] == 0 {
                if self.grid.shadow[i] != 0 {
                    self.grid.glyph[i] = b':';
                    self.grid.glyph_color[i] = pal.shadow;
                    self.grid.glyph_alpha[i] = pal.shadow_alpha;
                } else {
                    let e = self.grid.energy[i];
                    if e >= 0.22 {
                        self.grid.glyph[i] = if e > 0.50 { b'-' } else { b'.' };
                        self.grid.glyph_color[i] = pal.water;
                        self.grid.glyph_alpha[i] = ((e - 0.22) * 1.4).min(1.0) * 0.34;
                    }
                }
            }
        }
        // 切线字符水纹双环（仅存在活跃涟漪时才清零并合成，平静水面省下全表扫描）
        if !self.ripples.is_empty() {
            self.grid.ripple_alpha.fill(0.0);
            for rp in &self.ripples {
                let age = self.time - rp.born;
                let life = ripple_life(rp);
                let fade = (1.0 - age / life).max(0.0).powf(1.5) * rp.strength;
                for ring in 0..2 {
                    let radius = (age - (ring as f32) * 0.45).max(0.0)
                        * RIPPLE_SPEED
                        * (0.7 + 0.5 * rp.strength);
                    if radius < 2.0 {
                        continue;
                    }
                    let band = cw * 0.95;
                    let c0 = ((rp.x - radius - cw) / cw).floor().max(0.0) as usize;
                    let c1 = (((rp.x + radius + cw) / cw).floor() as usize)
                        .min(cols.saturating_sub(1));
                    let r0 = ((rp.y - radius - ch) / ch).floor().max(0.0) as usize;
                    let r1 = (((rp.y + radius + ch) / ch).floor() as usize)
                        .min(rows.saturating_sub(1));
                    let alpha = fade * if ring == 0 { 0.58 } else { 0.32 };
                    for r in r0..=r1 {
                        let row_off = r * cols;
                        for c in c0..=c1 {
                            let i = row_off + c;
                            if self.grid.tile_alpha[i] > 0.05 {
                                continue;
                            }
                            let dx = (c as f32) * cw + cw * 0.5 - rp.x;
                            let dy = (r as f32) * ch + ch * 0.5 - rp.y;
                            let off = (dx.hypot(dy) - radius).abs();
                            if off > band {
                                continue;
                            }
                            let a = alpha * (1.0 - off / band);
                            if a > self.grid.ripple_alpha[i] {
                                self.grid.ripple_alpha[i] = a;
                                self.grid.ripple_glyph[i] = if ring == 1 {
                                    b'.'
                                } else {
                                    line_glyph(-dy, dx)
                                };
                            }
                        }
                    }
                }
            }
            for i in 0..n_cells {
                let ra = self.grid.ripple_alpha[i];
                if ra > 0.01 && self.grid.tile_alpha[i] == 0.0 {
                    self.grid.glyph[i] = self.grid.ripple_glyph[i];
                    self.grid.glyph_color[i] = pal.water;
                    self.grid.glyph_alpha[i] = ra;
                }
            }
        }
        // 饵料颗粒
        for p in &self.pellets {
            let age = self.time - p.born;
            if !p.landed {
                let fall = (age / p.land_at).clamp(0.0, 1.0);
                if let Some(i) = self.grid.cell_index(p.x, p.y - (1.0 - fall) * ch * 1.4)
                    && self.grid.tile_alpha[i] == 0.0
                {
                    self.grid.glyph[i] = if fall < 0.5 { b'\'' } else { b'.' };
                    self.grid.glyph_color[i] = pal.pellet;
                    self.grid.glyph_alpha[i] = pal.alpha * (0.5 + 0.4 * fall);
                }
            } else if let Some(i) = self.grid.cell_index(p.x, p.y)
                && self.grid.tile_alpha[i] == 0.0
            {
                let sink = smoothstep(PELLET_SINK, PELLET_LIFE, age);
                let bob = 0.82 + 0.18 * (age * 3.0 + p.x).sin();
                self.grid.glyph[i] = if sink > 0.55 { b'.' } else { b'o' };
                self.grid.glyph_color[i] = pal.pellet;
                self.grid.glyph_alpha[i] = pal.alpha * bob * (1.0 - 0.85 * sink);
            }
        }
        // 咬合闪光
        for b in &self.bites {
            if let Some(i) = self.grid.cell_index(b.x, b.y) {
                let prog = ((self.time - b.born) / BITE_LIFE).clamp(0.0, 1.0);
                self.grid.glyph[i] = if prog < 0.35 {
                    b'*'
                } else if prog < 0.7 {
                    b'+'
                } else {
                    b'.'
                };
                self.grid.glyph_color[i] = pal.pellet;
                self.grid.glyph_alpha[i] = (pal.alpha * 1.4).min(1.0) * (1.0 - prog * prog);
            }
        }

        // 3. GPU 绘制柔和锦鲤色块瓦片 + 活跃行批处理 ASCII 字符
        let ox = bounds.origin.x;
        let oy = bounds.origin.y;
        let font = Font {
            family: mono_font_family().into(),
            weight: FontWeight::SEMIBOLD,
            ..Default::default()
        };
        let font_size = px((ch * 0.76).clamp(8.5, 11.5));

        for r in 0..rows {
            let row_off = r * cols;
            let mut min_c = usize::MAX;
            let mut max_c = 0usize;

            for c in 0..cols {
                let i = row_off + c;
                let ta = self.grid.tile_alpha[i] * intensity;
                if ta > 0.008 {
                    let tile_bounds = Bounds::new(
                        point(ox + px(c as f32 * cw + 0.8), oy + px(r as f32 * ch + 0.8)),
                        size(px((cw - 1.2).max(1.0)), px((ch - 1.2).max(1.0))),
                    );
                    window.paint_quad(fill(tile_bounds, self.grid.tile_color[i].to_hsla(ta)));
                }
                let g = self.grid.glyph[i];
                if g != 0 && g != b' ' && self.grid.glyph_alpha[i] * intensity > 0.008 {
                    if c < min_c {
                        min_c = c;
                    }
                    if c > max_c {
                        max_c = c;
                    }
                }
            }

            if min_c > max_c {
                continue;
            }

            self.line_buf.clear();
            self.runs_buf.clear();

            for c in min_c..=max_c {
                let i = row_off + c;
                let g = self.grid.glyph[i];
                let ga = self.grid.glyph_alpha[i] * intensity;
                let (ch_char, color) = if g != 0 && g != b' ' && ga > 0.008 {
                    // 肉眼无感的微级色彩量化（Δ<1.5%），将相邻 TextRun 合并 3~5 倍，大幅降低字形排版开销
                    let qrgb = self.grid.glyph_color[i];
                    let qr = qrgb.r & !3;
                    let qg = qrgb.g & !3;
                    let qb = qrgb.b & !3;
                    let qa = ((ga * 24.0).round() / 24.0).clamp(0.0, 1.0);
                    (g as char, Rgb::new(qr, qg, qb).to_hsla(qa))
                } else {
                    (' ', gpui_kit::transparent_black())
                };
                self.line_buf.push(ch_char);
                if let Some(last) = self.runs_buf.last_mut()
                    && last.color == color
                {
                    last.len += 1;
                } else {
                    self.runs_buf.push(TextRun {
                        len: 1,
                        font: font.clone(),
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
            }

            let shaped = window.text_system().shape_line(
                SharedString::from(self.line_buf.clone()),
                font_size,
                &self.runs_buf,
                Some(px(cw)),
            );
            let _ = shaped.paint(
                point(ox + px(min_c as f32 * cw), oy + px(r as f32 * ch)),
                px(ch),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// 独立隔离的 GPUI 锦鲤画布视图实体：
/// 30 FPS 帧驱动仅刷新本画布实体，彻底避免整棵 `AurryWorkspace`（Markdown/表格/设置）每秒重排 30 次！
pub struct AmbientPondView {
    pond: Arc<Mutex<AsciiPondEngine>>,
    is_dark: bool,
    intensity: f32,
}

impl AmbientPondView {
    pub fn new(pond: Arc<Mutex<AsciiPondEngine>>, is_dark: bool, intensity: f32) -> Self {
        Self {
            pond,
            is_dark,
            intensity,
        }
    }

    pub fn sync_visual(&mut self, is_dark: bool, intensity: f32) {
        self.is_dark = is_dark;
        self.intensity = intensity;
    }
}

impl Render for AmbientPondView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let pond_for_paint = self.pond.clone();
        let is_dark = self.is_dark;
        let intensity = self.intensity;
        div()
            .size_full()
            .overflow_hidden()
            .child(
                canvas(
                    move |_bounds, _win, _cx| {},
                    move |bounds, _pre, window, cx| {
                        pond_for_paint
                            .lock()
                            .paint_frame(bounds, is_dark, intensity, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

/// 将独立锦鲤实体作为底层背景铺设在任意舞台背后（零外层工作区重绘压力）
pub fn render_ambient_pond_entity(
    pond_view: &Entity<AmbientPondView>,
    is_dark: bool,
    intensity: f32,
    cx: &mut App,
) -> impl IntoElement {
    pond_view.update(cx, |view, _| {
        view.sync_visual(is_dark, intensity);
    });
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(pond_view.clone())
}

/// 兼容旧签名（仍供独立场景直接铺设）
#[allow(dead_code)]
pub fn render_ambient_pond_layer(
    pond: Arc<Mutex<AsciiPondEngine>>,
    is_dark: bool,
    intensity: f32,
) -> impl IntoElement {
    let pond_for_paint = pond;
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            canvas(
                move |_bounds, _win, _cx| {},
                move |bounds, _pre, window, cx| {
                    pond_for_paint
                        .lock()
                        .paint_frame(bounds, is_dark, intensity, window, cx);
                },
            )
            .size_full(),
        )
}

// ─── 仿生几何与花纹数学函数 ──────────────────────────────────────────────────

fn ripple_life(r: &Ripple) -> f32 {
    2.2 + r.strength * 1.6
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn angle_diff(a: f32, b: f32) -> f32 {
    let mut d = (b - a) % TAU;
    if d > PI {
        d -= TAU;
    }
    if d < -PI {
        d += TAU;
    }
    d
}

fn hash3(x: i32, y: i32, z: i32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393)
        ^ y.wrapping_mul(668_265_263)
        ^ z.wrapping_mul(1_442_695_041);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    let u = (h ^ (h >> 16)) as u32;
    (u as f32) / 4_294_967_296.0
}

fn value_noise(x: f32, y: f32, seed: i32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let u = smoothstep(0.0, 1.0, x - xi as f32);
    let v = smoothstep(0.0, 1.0, y - yi as f32);
    let a = hash3(xi, yi, seed);
    let b = hash3(xi + 1, yi, seed);
    let c = hash3(xi, yi + 1, seed);
    let d = hash3(xi + 1, yi + 1, seed);
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

fn line_glyph(dx: f32, dy: f32) -> u8 {
    let d = dx.hypot(dy).max(1e-4);
    if dy.abs() < 0.38 * d {
        b'-'
    } else if dx.abs() < 0.38 * d {
        b'|'
    } else if dx * dy > 0.0 {
        b'\\'
    } else {
        b'/'
    }
}

fn ramp(stops: &[Rgb; 6], t: f32) -> Rgb {
    let x = t.clamp(0.0, 1.0) * 5.0;
    let i = (x.floor() as usize).min(4);
    stops[i].mix(stops[i + 1], x - i as f32)
}

fn half_width(s: f32) -> f32 {
    if s < 0.12 {
        0.11 * ((s / 0.12) * PI * 0.5).sin().max(0.0).powf(0.55)
    } else if s < 0.30 {
        0.11 + 0.025 * smoothstep(0.12, 0.30, s)
    } else {
        0.033 + 0.102 * (1.0 - smoothstep(0.30, BODY_END, s))
    }
}

fn tail_half_width(s: f32) -> f32 {
    0.03 + 0.15 * smoothstep(0.7, 1.0, s).powf(0.8)
}

fn in_fin(s: f32, a: f32, root_s: f32, reach: f32, width: f32, cos_a: f32, sin_a: f32) -> bool {
    let root_a = half_width(root_s) * 0.85;
    let du = s - root_s;
    let da = a - root_a;
    let along = du * cos_a + da * sin_a - reach;
    let perp = -du * sin_a + da * cos_a;
    (along / reach).powi(2) + (perp / width).powi(2) <= 1.0
}

#[derive(Clone, Copy)]
struct HitInfo {
    inside: bool,
    flag: u8,
    across: f32,
    s: f32,
    dist: f32,
    v: f32,
    tx: f32,
    ty: f32,
    seg: usize,
}

fn classify(
    s: f32,
    a: f32,
    past: f32,
    prof: FinProfile,
    ahead: f32,
    lateral: f32,
) -> (bool, u8, f32) {
    if ahead > 0.0 {
        if ahead < 0.05 && (lateral - (0.045 + ahead * 0.7)).abs() < 0.016 {
            return (true, F_BARBEL, 1.0);
        }
        return (false, F_NONE, 1.0);
    }
    let w = half_width(s);
    if s <= BODY_END && a <= w {
        let across = if w > 1e-5 { a / w } else { 1.0 };
        let flag = if s > 0.055 && s < 0.10 && across > 0.5 && across < 0.85 {
            F_EYE
        } else {
            F_BODY
        };
        return (true, flag, across);
    }
    if s > 0.68 && past <= 0.0 {
        let tw = tail_half_width(s) * prof.flare;
        if a <= tw && s <= 0.86 + 0.14 * (a / tw.max(1e-5)) {
            return (true, F_FIN, 1.0);
        }
    }
    if in_fin(s, a, 0.19, prof.r1, 0.04, prof.c1, prof.s1)
        || in_fin(s, a, 0.47, prof.r2, 0.018, prof.c2, prof.s2)
    {
        return (true, F_FIN, 1.0);
    }
    (false, F_NONE, 1.0)
}

fn project_onto_koi(
    k: &Koi,
    px: f32,
    py: f32,
    from: usize,
    to: usize,
    fin_l: FinProfile,
    fin_r: FinProfile,
) -> HitInfo {
    let mut best = f32::INFINITY;
    let mut seg = from;
    let mut u = 0.0f32;
    let mut raw = 0.0f32;
    let mut sx = 1.0f32;
    let mut sy = 0.0f32;

    for n in from..=to {
        let (ax, ay) = k.spine[n];
        let (bx, by) = k.spine[n + 1];
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = (dx * dx + dy * dy).max(1e-5);
        let r = ((px - ax) * dx + (py - ay) * dy) / len2;
        let c = r.clamp(0.0, 1.0);
        let qx = px - ax - dx * c;
        let qy = py - ay - dy * c;
        let d2 = qx * qx + qy * qy;
        if d2 < best {
            best = d2;
            seg = n;
            u = c;
            raw = r;
            sx = dx;
            sy = dy;
        }
    }
    let len = sx.hypot(sy).max(1e-4);
    let dist = best.sqrt();
    let l = k.length;
    let (ax, ay) = k.spine[seg];
    let sign = if sx * (py - ay) - sy * (px - ax) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let past = if seg == NODES - 2 && raw > 1.0 {
        (raw - 1.0) * len
    } else {
        0.0
    };
    let ahead = if seg == 0 && raw < 0.0 {
        -raw * len
    } else {
        0.0
    };
    let lateral = (sx * (py - ay) - sy * (px - ax)).abs() / len;
    let s = (k.arc[seg] + u * len) / k.arc_total.max(1.0);
    let prof = if sign > 0.0 { fin_l } else { fin_r };
    let (inside, flag, across) = classify(s, dist / l, past / l, prof, ahead / l, lateral / l);

    HitInfo {
        inside,
        flag,
        across,
        s,
        dist,
        v: dist * sign,
        tx: sx / len,
        ty: sy / len,
        seg,
    }
}

fn generate_markings(id: i32, variety: KoiVariety) -> (Vec<Patch>, Vec<Patch>) {
    let r = |j: i32| hash3(id, j, 41);
    if variety == KoiVariety::Tancho {
        return (
            vec![Patch {
                s: 0.11,
                v: 0.0,
                rs: 0.05,
                rv: 0.055,
            }],
            Vec::new(),
        );
    }
    let mut red = Vec::new();
    if r(0) < 0.78 {
        red.push(Patch {
            s: 0.10,
            v: (r(1) - 0.5) * 0.03,
            rs: 0.055 + r(2) * 0.03,
            rv: 0.11,
        });
    }
    let saddles = 2 + (r(3) * 2.0) as i32;
    for j in 0..saddles {
        let span = 0.42 / (saddles as f32);
        red.push(Patch {
            s: 0.25 + span * (j as f32 + 0.5) + (r(10 + j) - 0.5) * span * 0.3,
            v: (r(20 + j) - 0.5) * 0.05,
            rs: span * (0.32 + r(30 + j) * 0.12),
            rv: 0.09 + r(40 + j) * 0.05,
        });
    }
    let mut black = Vec::new();
    if variety == KoiVariety::Sanke {
        let spots = 4 + (r(50) * 3.0) as i32;
        for j in 0..spots {
            black.push(Patch {
                s: 0.24 + r(60 + j) * 0.44,
                v: (r(70 + j) - 0.5) * 0.16,
                rs: 0.022,
                rv: 0.026,
            });
        }
    }
    (red, black)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SkinTone {
    White,
    Red,
    Black,
}

fn koi_skin_tone(k: &Koi, s: f32, v: f32, across: f32) -> SkinTone {
    let vn = v / k.length;
    if across > 0.90 || s > BODY_END {
        return SkinTone::White;
    }
    let wobble = (value_noise(s * 14.0 + k.id as f32, vn * 30.0, k.id + 3) - 0.5) * 0.6;
    for m in &k.black_patches {
        if ((s - m.s) / m.rs).powi(2) + ((vn - m.v) / m.rv).powi(2) < 1.0 + wobble {
            return SkinTone::Black;
        }
    }
    for m in &k.red_patches {
        if ((s - m.s) / m.rs).powi(2) + ((vn - m.v) / m.rv).powi(2) < 1.0 + wobble {
            return SkinTone::Red;
        }
    }
    SkinTone::White
}

fn draw_koi_into_grid(k: &mut Koi, grid: &mut CellGrid, pal: &PondPalette, t: f32) {
    let l = k.length;
    let swim = 0.2 + 1.1 * k.beat;
    for n in 0..NODES {
        let s = (n as f32) / ((NODES - 1) as f32);
        let a = n.saturating_sub(1);
        let b = (n + 1).min(NODES - 1);
        let mut tx = k.nodes[a].0 - k.nodes[b].0;
        let mut ty = k.nodes[a].1 - k.nodes[b].1;
        let tl = tx.hypot(ty).max(1e-4);
        tx /= tl;
        ty /= tl;
        let amp = l * 0.04 * (0.05 + 0.95 * s.powf(2.2)) * swim;
        let off = amp * (k.phase - s * 4.6).sin();
        k.spine[n] = (k.nodes[n].0 - ty * off, k.nodes[n].1 + tx * off);
    }
    k.arc[0] = 0.0;
    for n in 1..NODES {
        k.arc[n] = k.arc[n - 1]
            + (k.spine[n].0 - k.spine[n - 1].0).hypot(k.spine[n].1 - k.spine[n - 1].1);
    }
    k.arc_total = k.arc[NODES - 1].max(1.0);

    let spread = 1.0 - 0.25 * k.beat;
    let scull = 0.18 * (1.0 - k.beat) * k.fin_phase.sin();
    let bank = (k.turn * 0.6).clamp(-0.35, 0.35);
    let fin_l = FinProfile::new(spread + scull - bank);
    let fin_r = FinProfile::new(spread - scull + bank);

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(sx, sy) in &k.spine {
        min_x = min_x.min(sx);
        max_x = max_x.max(sx);
        min_y = min_y.min(sy);
        max_y = max_y.max(sy);
    }
    let reach = l * 0.26;
    let cw = grid.cell_w;
    let ch = grid.cell_h;
    let cols = grid.cols;
    let rows = grid.rows;

    let c0 = ((min_x - reach) / cw).floor().max(0.0) as usize;
    let c1 = (((max_x + reach) / cw).floor() as usize).min(cols.saturating_sub(1));
    let r0 = ((min_y - reach) / ch).floor().max(0.0) as usize;
    let r1 = (((max_y + reach) / ch).floor() as usize).min(rows.saturating_sub(1));
    if c0 > c1 || r0 > r1 {
        return;
    }

    let diag = cw.hypot(ch);
    let shadow_dc = ((l * 0.07 * k.depth) / cw).round() as usize + 1;
    let shadow_dr = ((l * 0.05 * k.depth) / ch).round() as usize + 1;
    let dim = pal.alpha * (pal.depth_floor + (1.0 - pal.depth_floor) * k.depth);

    for r in r0..=r1 {
        let mut c = c0;
        while c <= c1 {
            let x = (c as f32) * cw;
            let y = (r as f32) * ch;
            let mut hinfo = project_onto_koi(k, x + cw * 0.5, y + ch * 0.5, 0, NODES - 2, fin_l, fin_r);
            let reach_spine = l * if hinfo.s > 0.4 && hinfo.s < 0.62 { 0.15 } else { 0.25 } + diag;
            if !hinfo.inside && hinfo.dist > reach_spine {
                let skip = ((hinfo.dist - l * 0.25 - diag) / cw).floor().max(0.0) as usize;
                c += skip + 1;
                continue;
            }

            let from = hinfo.seg.saturating_sub(2);
            let to = (hinfo.seg + 2).min(NODES - 2);
            let center_hit = hinfo.inside;
            let mut hits: usize = usize::from(center_hit);
            let mut gx = 0.0f32;
            let mut gy = 0.0f32;

            let deep_inside = center_hit
                && hinfo.flag != F_FIN
                && hinfo.flag != F_BARBEL
                && hinfo.s > 0.04
                && hinfo.s < 0.72
                && half_width(hinfo.s) * l - hinfo.dist > diag * 0.35;
            if deep_inside {
                hits = 5;
            } else {
                for &(qx, qy) in &SUBSAMPLES {
                    let sub = project_onto_koi(k, x + qx * cw, y + qy * ch, from, to, fin_l, fin_r);
                    if sub.inside {
                        gx += (qx - 0.5) * cw;
                        gy += (qy - 0.5) * ch;
                        if hits == 0 {
                            hinfo = sub;
                        }
                        hits += 1;
                    }
                }
            }

            if hits == 0 {
                c += 1;
                continue;
            }

            let coverage = (hits as f32) / 5.0;
            let side = if hinfo.v >= 0.0 { 1.0 } else { -1.0 };
            let i = r * cols + c;
            let key = (hash3(
                ((hinfo.s * l) / cw).round() as i32,
                (hinfo.v / (cw * 0.8)).round() as i32,
                k.id,
            ) * 4_294_967_295.0) as u32;
            let solid = center_hit && coverage >= 0.6;

            let mut glyph = b' ';
            let mut rgb = pal.fin;
            let mut alpha = dim;
            let mut tile: Option<Rgb> = None;
            let mut tile_alpha = 0.0f32;

            if hinfo.flag == F_BARBEL {
                glyph = line_glyph(
                    -hinfo.tx - side * hinfo.ty * 0.7,
                    -hinfo.ty + side * hinfo.tx * 0.7,
                );
                rgb = pal.bg.mix(pal.fin, 0.9).shade(pal.ink + 0.3);
            } else if hinfo.flag == F_EYE && solid {
                tile = Some(pal.bg.mix(pal.eye, 0.85));
                tile_alpha = dim;
                glyph = b'o';
                rgb = pal.bg.mix(pal.white, 0.9);
            } else if hinfo.flag == F_FIN {
                tile = Some(pal.bg.mix(pal.fin, 0.55));
                tile_alpha = dim * 0.45 * coverage;
                if key.is_multiple_of(2) {
                    glyph = b'.';
                    alpha *= 0.6 * coverage;
                }
            } else {
                let tone = koi_skin_tone(k, hinfo.s, hinfo.v, hinfo.across);
                let facing = side * (0.6 * hinfo.ty - 0.8 * hinfo.tx) * hinfo.across;
                let lum = (0.22 + 0.5 * (1.0 - hinfo.across * hinfo.across).max(0.0).sqrt()
                    + 0.18 * facing)
                    .clamp(0.0, 1.0);
                let mut tcol = match tone {
                    SkinTone::Red => {
                        let lean = (hash3(k.id, 5, 17) - 0.5) * 0.3;
                        let grain =
                            (value_noise(hinfo.s * 9.0 + k.id as f32, (hinfo.v / l) * 18.0, k.id + 21)
                                - 0.5)
                                * 0.25;
                        let sheen = ((hinfo.s * 11.0 - t * 1.8 + k.id as f32).sin() - 0.7).max(0.0)
                            / 0.3;
                        ramp(&pal.hi, 0.15 + 0.8 * lum + lean + grain + sheen * 0.35)
                    }
                    SkinTone::White => pal
                        .bg
                        .mix(pal.white, pal.tile_lo + (pal.tile_hi - pal.tile_lo) * lum),
                    SkinTone::Black => pal
                        .bg
                        .mix(pal.black, pal.tile_lo + (pal.tile_hi - pal.tile_lo) * lum),
                };

                if hits == 5 {
                    let sc = c + shadow_dc;
                    let sr = r + shadow_dr;
                    if sc < cols && sr < rows {
                        grid.shadow[sr * cols + sc] = 1;
                    }
                    tile_alpha = dim;
                    if hinfo.s < 0.035 && hinfo.across < 0.6 && k.gulp > 0.5 {
                        glyph = b'o';
                        rgb = pal.eye;
                    } else {
                        let jitter = ((key >> 4) % 3) as usize;
                        let g_idx = ((((1.0 - lum) * 4.0).round() as usize) + jitter)
                            .min(TILE_GLYPHS.len() - 1);
                        glyph = TILE_GLYPHS[g_idx];
                        rgb = tcol.shade(pal.ink);
                        if tone == SkinTone::White {
                            alpha *= 0.6;
                        }
                        let tick = (t * 1.4 + ((key % 997) as f32) / 97.0).floor() as i32;
                        if hash3(key as i32, tick, 7) < 0.03 {
                            tcol = tcol.mix(pal.bg, 0.45);
                        }
                    }
                    tile = Some(tcol);
                } else {
                    tile = Some(tcol);
                    tile_alpha = dim * coverage * 0.55;
                    if gx.hypot(gy) > cw * 0.2 && key.is_multiple_of(3) {
                        glyph = b'.';
                        rgb = tcol.shade(pal.ink);
                    }
                }
            }

            if (glyph != b' ' || tile_alpha > 0.0)
                && !(grid.glyph[i] != 0 && grid.tile_alpha[i] > tile_alpha)
            {
                if let Some(tc) = tile {
                    grid.tile_color[i] = tc;
                }
                grid.tile_alpha[i] = tile_alpha;
                grid.glyph[i] = glyph;
                grid.glyph_color[i] = rgb;
                grid.glyph_alpha[i] = alpha;
            }
            c += 1;
        }
    }
}
