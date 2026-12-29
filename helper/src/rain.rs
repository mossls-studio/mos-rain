// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! mos_rain v6.0.0:
//! - Deterministic droplet-to-droplet physics simulation (`SimWorld`) in virtual glass
//!   coordinates `[0..aspect, 0..1.0]` with fixed `dt = 1/30 s` sub-stepping, pre-warmed for
//!   4.0 s (120 steps), spatial-hash O(N) neighbor lookup, surface-roughness stick-slip pinning,
//!   true volume-conserving coalescence with center-of-mass meandering, and Rayleigh-Plateau
//!   trailing bead shedding along clear wiped rivulet channels.
//! - Crisp tile-binned (32×32 px) multi-threaded optical renderer with sharp organic contact-angle
//!   silhouettes, steep hemispherical dome normals, true inverted convex-lens refraction,
//!   3-channel chromatic dispersion, Fresnel TIR dark rim, specular crescent & caustic highlights,
//!   and fine background micro-condensation mist wiped crystal-clear by sliding trails.
//! - Preserves 100% manifest compatibility (all 30 params & indices `0..30`) and the custom map
//!   layer pipeline (`custom_mode` / `custom_layer`).

use crate::blur;
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};
use std::thread;

pub const I_BIG_DENSITY: usize = 0;
pub const I_BIG_SIZE: usize = 1;
pub const I_BIG_PHASE: usize = 2;
pub const I_BIG_DISP: usize = 3;

pub const I_SMALL_DENSITY: usize = 4;
pub const I_SMALL_SIZE: usize = 5;
pub const I_SMALL_PHASE: usize = 6;
pub const I_SMALL_DISP: usize = 7;

pub const I_STREAK_DENSITY: usize = 8;
pub const I_STREAK_SIZE: usize = 9;
pub const I_STREAK_PHASE: usize = 10;
pub const I_STREAK_DISP: usize = 11;

pub const I_FLOW_SPEED: usize = 12;
pub const I_IRREGULARITY: usize = 13;
pub const I_DISPLACEMENT: usize = 14;
pub const I_DISPERSION: usize = 15;
pub const I_HIGHLIGHT: usize = 16;
pub const I_LIGHT_ANGLE: usize = 17;
pub const I_BG_BLUR: usize = 18;

pub const I_CUSTOM_MODE: usize = 19;
pub const I_CUSTOM_LAYER: usize = 20;
pub const I_CUSTOM_CHANNEL: usize = 21;
pub const I_CUSTOM_INVERT: usize = 22;
pub const I_CUSTOM_THRESHOLD: usize = 23;
pub const I_CUSTOM_BEVEL: usize = 24;
pub const I_CUSTOM_DISP: usize = 25;

pub const I_SEED: usize = 26;
pub const I_SAMPLING: usize = 27;
pub const I_EDGE_MODE: usize = 28;
pub const I_MIX: usize = 29;

const HELPER_VERSION: &str = "6.0.0";

// ---------------------------------------------------------------- Physics Constants

const DT: f32 = 1.0 / 30.0;
const PREWARM_SEC: f32 = 4.0;
const PREWARM_STEPS: usize = (PREWARM_SEC / DT) as usize; // 120 steps
const CELL_SIZE: f32 = 0.032;
const INV_CELL_SIZE: f32 = 1.0 / CELL_SIZE;
const WET_CELL_SIZE: f32 = 0.025;
const INV_WET_CELL_SIZE: f32 = 1.0 / WET_CELL_SIZE;

/// Hemispherical cap radius factor: `r = R_COEFF * vol.cbrt()`.
const R_COEFF: f32 = 0.781_592_6; // (3 / (2 * pi))^(1/3)
const INV_R_COEFF_3: f32 = 1.0 / (R_COEFF * R_COEFF * R_COEFF);

const MAX_DROPS: usize = 2200;
const MAX_TRAIL_NODES: usize = 5600;
const MERGE_FACTOR: f32 = 0.94;
const GRAVITY_K: f32 = 185.0;
const PIN_K: f32 = 0.038;

const TILE_PX: usize = 32;
const MAX_BIN_DROPS_PER_TILE: usize = 96;
const MAX_BIN_TRAILS_PER_TILE: usize = 96;

pub trait Layers {
    fn layer_image(
        &mut self,
        param: &str,
        layer_id: i64,
        time: f64,
        target_w: usize,
        target_h: usize,
    ) -> Option<(usize, usize, Vec<f32>)>;
}

pub fn manifest() -> serde_json::Value {
    serde_json::json!({
        "api": 2,
        "id": "mos.rain",
        "name": "mos_雨滴",
        "category": "MOS 形变",
        "version": HELPER_VERSION,
        "author": "MOSSLS",
        "description": "真实雨天玻璃窗：支持自定义图层按亮度或 Alpha 提取轮廓，把自定义光照与边缘套用液态折射、三通道色散与弯月面高光；内置确定性液滴碰撞融合物理模拟、粘滑流动与细微雾化冷凝水珠，可单独或融合使用。",
        "params": [
            {"id": "big_density", "name": "大雨滴密度 %", "type": "slider", "default": 55, "min": 0, "max": 100, "decimals": 1, "group": "大雨滴"},
            {"id": "big_size", "name": "大雨滴大小 %", "type": "slider", "default": 55, "min": 10, "max": 200, "decimals": 1, "group": "大雨滴"},
            {"id": "big_phase", "name": "大雨滴相位", "type": "slider", "default": 0, "min": 0, "max": 100, "decimals": 1, "group": "大雨滴"},
            {"id": "big_disp", "name": "大雨滴置换强度 %", "type": "slider", "default": 100, "min": 0, "max": 300, "decimals": 1, "group": "大雨滴"},

            {"id": "small_density", "name": "小雨滴密度 %", "type": "slider", "default": 65, "min": 0, "max": 100, "decimals": 1, "group": "小雨滴"},
            {"id": "small_size", "name": "小雨滴大小 %", "type": "slider", "default": 50, "min": 10, "max": 200, "decimals": 1, "group": "小雨滴"},
            {"id": "small_phase", "name": "小雨滴相位", "type": "slider", "default": 0, "min": 0, "max": 100, "decimals": 1, "group": "小雨滴"},
            {"id": "small_disp", "name": "小雨滴置换强度 %", "type": "slider", "default": 100, "min": 0, "max": 300, "decimals": 1, "group": "小雨滴"},

            {"id": "streak_density", "name": "长条密度 %", "type": "slider", "default": 55, "min": 0, "max": 100, "decimals": 1, "group": "长条雨滴"},
            {"id": "streak_size", "name": "长条大小 %", "type": "slider", "default": 55, "min": 10, "max": 200, "decimals": 1, "group": "长条雨滴"},
            {"id": "streak_phase", "name": "长条相位", "type": "slider", "default": 0, "min": 0, "max": 100, "decimals": 1, "group": "长条雨滴"},
            {"id": "streak_disp", "name": "长条置换强度 %", "type": "slider", "default": 100, "min": 0, "max": 300, "decimals": 1, "group": "长条雨滴"},

            {"id": "flow_speed", "name": "下落流速 %", "type": "slider", "default": 60, "min": 0, "max": 300, "decimals": 1, "group": "流动与光学"},
            {"id": "irregularity", "name": "形态不规则度 %", "type": "slider", "default": 70, "min": 0, "max": 100, "decimals": 1, "group": "流动与光学"},
            {"id": "displacement", "name": "总置换强度 %", "type": "slider", "default": 100, "min": 0, "max": 300, "decimals": 1, "group": "流动与光学"},
            {"id": "dispersion", "name": "色散强度 %", "type": "slider", "default": 22, "min": 0, "max": 100, "decimals": 1, "group": "流动与光学"},
            {"id": "highlight", "name": "高光强度 %", "type": "slider", "default": 85, "min": 0, "max": 300, "decimals": 1, "group": "流动与光学"},
            {"id": "light_angle", "name": "光照角度", "type": "angle", "default": 120, "group": "流动与光学"},
            {"id": "bg_blur", "name": "玻璃雾气 %", "type": "slider", "default": 18, "min": 0, "max": 100, "decimals": 1, "group": "流动与光学"},

            {"id": "custom_mode", "name": "来源模式", "type": "popup", "options": ["仅自定义贴图", "与程序雨滴融合", "仅程序雨滴"], "default": 0, "group": "自定义贴图"},
            {"id": "custom_layer", "name": "自定义图层", "type": "layer", "group": "自定义贴图"},
            {"id": "custom_channel", "name": "提取方式", "type": "popup", "options": ["亮度", "Alpha"], "default": 0, "group": "自定义贴图"},
            {"id": "custom_invert", "name": "反转提取", "type": "checkbox", "default": false, "group": "自定义贴图"},
            {"id": "custom_threshold", "name": "边缘阈值 %", "type": "slider", "default": 18, "min": 0, "max": 95, "decimals": 1, "group": "自定义贴图"},
            {"id": "custom_bevel", "name": "边缘曲率 px", "type": "slider", "default": 16, "min": 1, "max": 80, "sliderMax": 50, "decimals": 1, "group": "自定义贴图"},
            {"id": "custom_disp", "name": "自定义置换强度 %", "type": "slider", "default": 100, "min": 0, "max": 300, "decimals": 1, "group": "自定义贴图"},

            {"id": "seed", "name": "随机种子", "type": "slider", "default": 0, "min": 0, "max": 100, "decimals": 0, "group": "输出"},
            {"id": "sampling", "name": "采样", "type": "popup", "options": ["双线性", "双三次", "最近邻"], "default": 0, "group": "输出"},
            {"id": "edge_mode", "name": "边缘", "type": "popup", "options": ["拉伸", "重复", "镜像", "透明"], "default": 0, "group": "输出"},
            {"id": "mix", "name": "混合 %", "type": "slider", "default": 100, "min": 0, "max": 100, "decimals": 0, "group": "输出"}
        ]
    })
}

struct Params {
    custom_layer: i64,
    custom_mode: i32,
    custom_channel: i32,
    custom_invert: bool,
    custom_threshold: f32,
    custom_bevel: f32,
    custom_disp: f32,

    big_density: f32,
    big_size: f32,
    big_phase: f32,
    big_disp: f32,

    small_density: f32,
    small_size: f32,
    small_phase: f32,
    small_disp: f32,

    streak_density: f32,
    streak_size: f32,
    streak_phase: f32,
    streak_disp: f32,

    flow_speed: f32,
    master_disp: f32,
    dispersion: f32,
    hi_k: f32,
    light_angle: f32,
    bg_blur: f32,

    seed: f32,
    sampling: i32,
    edge_mode: i32,
    mix: f32,
    irregularity: f32,
}

impl Params {
    fn parse(flat: &[f64]) -> Self {
        let f = |i: usize, d: f64| -> f32 {
            let v = flat.get(i).copied().unwrap_or(d);
            if v.is_finite() { v as f32 } else { d as f32 }
        };
        let layer_v = flat.get(I_CUSTOM_LAYER).copied().unwrap_or(-1.0);
        let custom_layer = if layer_v.is_finite() { layer_v as i64 } else { -1 };
        Self {
            custom_layer,
            custom_mode: (f(I_CUSTOM_MODE, 0.0).round() as i32).clamp(0, 2),
            custom_channel: (f(I_CUSTOM_CHANNEL, 0.0).round() as i32).clamp(0, 1),
            custom_invert: f(I_CUSTOM_INVERT, 0.0) != 0.0,
            custom_threshold: f(I_CUSTOM_THRESHOLD, 18.0).clamp(0.0, 95.0),
            custom_bevel: f(I_CUSTOM_BEVEL, 16.0).clamp(1.0, 80.0),
            custom_disp: f(I_CUSTOM_DISP, 100.0).clamp(0.0, 300.0) * 0.01,

            big_density: clamp01(f(I_BIG_DENSITY, 55.0) * 0.01),
            big_size: f(I_BIG_SIZE, 55.0).clamp(10.0, 200.0),
            big_phase: f(I_BIG_PHASE, 0.0),
            big_disp: f(I_BIG_DISP, 100.0).clamp(0.0, 300.0) * 0.01,

            small_density: clamp01(f(I_SMALL_DENSITY, 65.0) * 0.01),
            small_size: f(I_SMALL_SIZE, 50.0).clamp(10.0, 200.0),
            small_phase: f(I_SMALL_PHASE, 0.0),
            small_disp: f(I_SMALL_DISP, 100.0).clamp(0.0, 300.0) * 0.01,

            streak_density: clamp01(f(I_STREAK_DENSITY, 55.0) * 0.01),
            streak_size: f(I_STREAK_SIZE, 55.0).clamp(10.0, 200.0),
            streak_phase: f(I_STREAK_PHASE, 0.0),
            streak_disp: f(I_STREAK_DISP, 100.0).clamp(0.0, 300.0) * 0.01,

            flow_speed: f(I_FLOW_SPEED, 60.0).clamp(0.0, 300.0),
            master_disp: f(I_DISPLACEMENT, 100.0).clamp(0.0, 300.0) * 0.01,
            dispersion: clamp01(f(I_DISPERSION, 22.0) * 0.01),
            hi_k: f(I_HIGHLIGHT, 85.0).clamp(0.0, 300.0) * 0.01,
            light_angle: f(I_LIGHT_ANGLE, 120.0),
            bg_blur: clamp01(f(I_BG_BLUR, 18.0) * 0.01),

            seed: f(I_SEED, 0.0).clamp(0.0, 100.0),
            sampling: f(I_SAMPLING, 0.0).round() as i32,
            edge_mode: f(I_EDGE_MODE, 0.0).round() as i32,
            mix: clamp01(f(I_MIX, 100.0) * 0.01),
            irregularity: clamp01(f(I_IRREGULARITY, 70.0) * 0.01),
        }
    }
}

// ---------------------------------------------------------------- Math & Sampling Helpers

#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn inv_sqrt(v: f32) -> f32 {
    if v > 0.0 { 1.0 / v.sqrt() } else { 0.0 }
}

#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline]
fn unit_u32(v: u32) -> f32 {
    (v >> 8) as f32 * (1.0 / 16_777_216.0)
}

#[inline]
fn vol_from_r(r: f32) -> f32 {
    r * r * r * INV_R_COEFF_3
}

#[inline]
fn r_from_vol(vol: f32) -> f32 {
    R_COEFF * vol.max(0.0).cbrt()
}

/// Deterministic fast PRNG (SplitMix64 state step).
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn from_seed(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    #[inline]
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

#[inline]
fn value_noise_2d(x: f32, y: f32, seed: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let xf = x - xi as f32;
    let yf = y - yi as f32;
    let u = xf * xf * (3.0 - 2.0 * xf);
    let v = yf * yf * (3.0 - 2.0 * yf);

    let h = |ix: i32, iy: i32| -> f32 {
        let mut k = (ix as u32).wrapping_mul(0x8da6_b343);
        k ^= (iy as u32).wrapping_mul(0xd816_3841);
        k ^= seed;
        unit_u32(hash_u32(k)) * 2.0 - 1.0
    };

    let n00 = h(xi, yi);
    let n10 = h(xi + 1, yi);
    let n01 = h(xi, yi + 1);
    let n11 = h(xi + 1, yi + 1);
    let nx0 = n00 + (n10 - n00) * u;
    let nx1 = n01 + (n11 - n01) * u;
    nx0 + (nx1 - nx0) * v
}

/// Multi-octave glass surface roughness field in `[0.35, 1.65]`.
#[inline]
fn glass_roughness(x: f32, y: f32, seed: u32) -> f32 {
    let n1 = value_noise_2d(x * 7.5, y * 7.5, seed ^ 0x1357_9bdf);
    let n2 = value_noise_2d(x * 19.0 + 3.1, y * 19.0 - 1.7, seed ^ 0x2468_ace0);
    let n3 = value_noise_2d(x * 43.0 - 2.3, y * 43.0 + 5.9, seed ^ 0x7f4a_7c15);
    (1.0 + 0.34 * n1 + 0.20 * n2 + 0.11 * n3).clamp(0.35, 1.65)
}

#[derive(Clone, Copy, Default)]
struct Rgba {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

#[inline]
fn wrap1(i: i32, n: i32, edge: i32) -> (usize, bool) {
    match edge {
        1 => ((i.rem_euclid(n)) as usize, true),
        2 => {
            let p = n * 2;
            let m = i.rem_euclid(p);
            ((if m < n { m } else { p - 1 - m }) as usize, true)
        }
        3 => {
            if i < 0 || i >= n {
                (0, false)
            } else {
                (i as usize, true)
            }
        }
        _ => (i.clamp(0, n - 1) as usize, true),
    }
}

#[inline]
fn cubic_weight(t: f32) -> f32 {
    let a = t.abs();
    if a <= 1.0 {
        (1.5 * a - 2.5) * a * a + 1.0
    } else if a < 2.0 {
        ((-0.5 * a + 2.5) * a - 4.0) * a + 2.0
    } else {
        0.0
    }
}

#[inline]
fn sample_nearest(src: &[f32], w: i32, h: i32, edge: i32, fx: f32, fy: f32) -> Rgba {
    let xi = fx.round() as i32;
    let yi = fy.round() as i32;
    let (xx, okx) = wrap1(xi, w, edge);
    let (yy, oky) = wrap1(yi, h, edge);
    if !okx || !oky {
        return Rgba::default();
    }
    let o = (yy * w as usize + xx) * 4;
    Rgba {
        r: src[o],
        g: src[o + 1],
        b: src[o + 2],
        a: src[o + 3],
    }
}

#[inline]
fn sample_bilinear(src: &[f32], w: i32, h: i32, edge: i32, fx: f32, fy: f32) -> Rgba {
    if fx >= 0.0 && fy >= 0.0 && fx < (w - 1) as f32 && fy < (h - 1) as f32 {
        let x0f = fx.floor();
        let y0f = fy.floor();
        let x0 = x0f as usize;
        let y0 = y0f as usize;
        let tx = fx - x0f;
        let ty = fy - y0f;
        let wi = w as usize;
        let o00 = (y0 * wi + x0) * 4;
        let o01 = o00 + 4;
        let o10 = o00 + wi * 4;
        let o11 = o10 + 4;
        let w00 = (1.0 - tx) * (1.0 - ty);
        let w01 = tx * (1.0 - ty);
        let w10 = (1.0 - tx) * ty;
        let w11 = tx * ty;
        return Rgba {
            r: src[o00] * w00 + src[o01] * w01 + src[o10] * w10 + src[o11] * w11,
            g: src[o00 + 1] * w00 + src[o01 + 1] * w01 + src[o10 + 1] * w10 + src[o11 + 1] * w11,
            b: src[o00 + 2] * w00 + src[o01 + 2] * w01 + src[o10 + 2] * w10 + src[o11 + 2] * w11,
            a: src[o00 + 3] * w00 + src[o01 + 3] * w01 + src[o10 + 3] * w10 + src[o11 + 3] * w11,
        };
    }
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let mut acc = Rgba::default();
    let wi = w as usize;
    for (dy, wy) in [(0, 1.0 - ty), (1, ty)] {
        let (yy, oky) = wrap1(y0 + dy, h, edge);
        if !oky {
            continue;
        }
        for (dx, wx) in [(0, 1.0 - tx), (1, tx)] {
            let (xx, okx) = wrap1(x0 + dx, w, edge);
            if !okx {
                continue;
            }
            let wt = wx * wy;
            let o = (yy * wi + xx) * 4;
            acc.r += src[o] * wt;
            acc.g += src[o + 1] * wt;
            acc.b += src[o + 2] * wt;
            acc.a += src[o + 3] * wt;
        }
    }
    acc
}

fn sample_bicubic(src: &[f32], w: i32, h: i32, edge: i32, fx: f32, fy: f32) -> Rgba {
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let tx = fx - ix as f32;
    let ty = fy - iy as f32;
    let wx = [
        cubic_weight(tx + 1.0),
        cubic_weight(tx),
        cubic_weight(tx - 1.0),
        cubic_weight(tx - 2.0),
    ];
    let wy = [
        cubic_weight(ty + 1.0),
        cubic_weight(ty),
        cubic_weight(ty - 1.0),
        cubic_weight(ty - 2.0),
    ];
    let wi = w as usize;
    let mut acc = Rgba::default();
    for j in 0..4 {
        let (yy, oky) = wrap1(iy + j as i32 - 1, h, edge);
        if !oky {
            continue;
        }
        let mut r_row = 0.0f32;
        let mut g_row = 0.0f32;
        let mut b_row = 0.0f32;
        let mut a_row = 0.0f32;
        for i in 0..4 {
            let (xx, okx) = wrap1(ix + i as i32 - 1, w, edge);
            if !okx {
                continue;
            }
            let o = (yy * wi + xx) * 4;
            let wt = wx[i];
            r_row += src[o] * wt;
            g_row += src[o + 1] * wt;
            b_row += src[o + 2] * wt;
            a_row += src[o + 3] * wt;
        }
        let wj = wy[j];
        acc.r += r_row * wj;
        acc.g += g_row * wj;
        acc.b += b_row * wj;
        acc.a += a_row * wj;
    }
    acc
}

#[inline]
fn sample(src: &[f32], w: i32, h: i32, edge: i32, method: i32, fx: f32, fy: f32) -> Rgba {
    match method {
        1 => sample_bicubic(src, w, h, edge, fx, fy),
        2 => sample_nearest(src, w, h, edge, fx, fy),
        _ => sample_bilinear(src, w, h, edge, fx, fy),
    }
}

fn resample_rgba(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut dst = vec![0.0f32; dw * dh * 4];
    let sx = sw as f32 / dw as f32;
    let sy = sh as f32 / dh as f32;
    let swi = sw as i32;
    let shi = sh as i32;
    for y in 0..dh {
        let fy = (y as f32 + 0.5) * sy - 0.5;
        let row = y * dw * 4;
        for x in 0..dw {
            let fx = (x as f32 + 0.5) * sx - 0.5;
            let c = sample_bilinear(src, swi, shi, 0, fx, fy);
            let o = row + x * 4;
            dst[o] = c.r;
            dst[o + 1] = c.g;
            dst[o + 2] = c.b;
            dst[o + 3] = c.a;
        }
    }
    dst
}

// ---------------------------------------------------------------- Physics Simulation (SimWorld)

#[derive(Clone, Debug)]
struct Drop {
    id: u32,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    vol: f32,
    r: f32,
    pin_bias: f32,
    seed: u32,
    lobes: [f32; 4],
    stretch: f32,
    wobble: f32,
    sliding: bool,
    age: f32,
    /// 0 = small/micro, 1 = big, 2 = streak/rivulet
    kind: u8,
    trail_acc: f32,
    shed_acc: f32,
    alive: bool,
}

#[derive(Clone, Copy, Debug)]
struct TrailNode {
    x: f32,
    y: f32,
    r: f32,
    wetness: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SimKey {
    big_density: i32,
    big_size: i32,
    big_phase: i32,
    small_density: i32,
    small_size: i32,
    small_phase: i32,
    streak_density: i32,
    streak_size: i32,
    streak_phase: i32,
    flow_speed: i32,
    irregularity: i32,
    seed: i32,
    aspect_q: i32,
}

impl SimKey {
    fn from_params(p: &Params, aspect: f32) -> Self {
        let q = |v: f32, scale: f32| (v * scale).round() as i32;
        Self {
            big_density: q(p.big_density, 1000.0),
            big_size: q(p.big_size, 10.0),
            big_phase: q(p.big_phase, 10.0),
            small_density: q(p.small_density, 1000.0),
            small_size: q(p.small_size, 10.0),
            small_phase: q(p.small_phase, 10.0),
            streak_density: q(p.streak_density, 1000.0),
            streak_size: q(p.streak_size, 10.0),
            streak_phase: q(p.streak_phase, 10.0),
            flow_speed: q(p.flow_speed, 10.0),
            irregularity: q(p.irregularity, 1000.0),
            seed: q(p.seed, 1.0),
            aspect_q: q(aspect.clamp(0.2, 5.0), 100.0),
        }
    }
}

#[derive(Clone)]
struct SimWorld {
    aspect: f32,
    step_count: usize,
    next_id: u32,
    rng: Rng,
    rough_seed: u32,
    drops: Vec<Drop>,
    trails: Vec<TrailNode>,
    trail_head: usize,
    /// Flat spatial hash grid (`CELL_SIZE = 0.032`)
    grid_w: usize,
    grid_h: usize,
    grid_head: Vec<i32>,
    grid_next: Vec<i32>,
    /// Coarse wetness grid (`WET_CELL_SIZE = 0.025`) for O(1) trail steering & roughness reduction
    wet_w: usize,
    wet_h: usize,
    wet_grid: Vec<f32>,
    /// Spawn accumulators
    acc_small: f32,
    acc_big: f32,
    acc_streak: f32,
    /// Cached sim-relevant settings
    big_density: f32,
    big_size: f32,
    small_density: f32,
    small_size: f32,
    streak_density: f32,
    streak_size: f32,
    flow_speed: f32,
    irregularity: f32,
}

impl SimWorld {
    fn new(p: &Params, aspect: f32) -> Self {
        let aspect = aspect.clamp(0.2, 5.0);
        let grid_w = ((aspect + 0.08) * INV_CELL_SIZE).ceil() as usize + 2;
        let grid_h = (1.16 * INV_CELL_SIZE).ceil() as usize + 2;
        let wet_w = ((aspect + 0.08) * INV_WET_CELL_SIZE).ceil() as usize + 2;
        let wet_h = (1.16 * INV_WET_CELL_SIZE).ceil() as usize + 2;

        // Deterministic seed incorporating user seed and layer phases
        let seed_bits = (p.seed.round() as u32).wrapping_mul(0x9e37_79b9)
            ^ ((p.big_phase * 13.7) as u32).wrapping_mul(0x85eb_ca6b)
            ^ ((p.small_phase * 29.3) as u32).wrapping_mul(0xc2b2_ae35)
            ^ ((p.streak_phase * 47.1) as u32).wrapping_mul(0x27d4_eb2f);
        let seed_u64 = (seed_bits as u64) ^ 0xd1b5_4a32_d192_ed03;

        let mut world = Self {
            aspect,
            step_count: 0,
            next_id: 1,
            rng: Rng::from_seed(seed_u64),
            rough_seed: hash_u32(seed_bits ^ 0x517c_c1b7),
            drops: Vec::with_capacity(1024),
            trails: Vec::with_capacity(2048),
            trail_head: 0,
            grid_w,
            grid_h,
            grid_head: vec![-1; grid_w * grid_h],
            grid_next: Vec::with_capacity(1024),
            wet_w,
            wet_h,
            wet_grid: vec![0.0; wet_w * wet_h],
            acc_small: 0.0,
            acc_big: 0.0,
            acc_streak: 0.0,
            big_density: p.big_density,
            big_size: p.big_size * 0.01,
            small_density: p.small_density,
            small_size: p.small_size * 0.01,
            streak_density: p.streak_density,
            streak_size: p.streak_size * 0.01,
            flow_speed: p.flow_speed * 0.01,
            irregularity: p.irregularity,
        };

        // Pre-seed initial drops across glass so early warm-up quickly develops rich structure
        world.seed_initial_drops();
        world
    }

    fn seed_initial_drops(&mut self) {
        let area = self.aspect;
        let small_n = ((self.small_density * 320.0 * area).round() as usize).min(700);
        for _ in 0..small_n {
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(0.0, 1.0);
            let u = self.rng.next_f32();
            let r = (0.0022 + 0.0052 * u * u) * self.small_size.max(0.25);
            let d = self.make_drop(x, y, r, 0, false);
            self.spawn_or_merge(d);
        }

        let big_n = ((self.big_density * 72.0 * area).round() as usize).min(240);
        for _ in 0..big_n {
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(0.0, 1.0);
            let u = self.rng.next_f32();
            let r = (0.0075 + 0.0105 * u * u) * self.big_size.max(0.25);
            let d = self.make_drop(x, y, r, 1, false);
            self.spawn_or_merge(d);
        }

        let streak_n = ((self.streak_density * 14.0 * area).round() as usize).min(48);
        for _ in 0..streak_n {
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(0.0, 0.72);
            let r = self.rng.range(0.0135, 0.0195) * self.streak_size.max(0.25);
            let mut d = self.make_drop(x, y, r, 2, true);
            d.vy = self.rng.range(0.05, 0.14) * self.flow_speed.max(0.2);
            d.pin_bias = self.rng.range(0.45, 0.78);
            self.spawn_or_merge(d);
        }
    }

    fn make_drop(&mut self, x: f32, y: f32, r: f32, kind: u8, sliding: bool) -> Drop {
        let r = r.clamp(0.0018, 0.042);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let seed = self.rng.next_u32();
        let lobes = [
            self.rng.range(-0.14, 0.14),
            self.rng.range(-0.11, 0.11),
            self.rng.range(-0.08, 0.08),
            self.rng.range(-0.05, 0.05),
        ];
        let pin_bias = match kind {
            2 => self.rng.range(0.42, 0.80),
            1 => self.rng.range(0.75, 1.38),
            _ => self.rng.range(0.85, 1.45),
        };
        Drop {
            id,
            x,
            y,
            vx: 0.0,
            vy: 0.0,
            vol: vol_from_r(r),
            r,
            pin_bias,
            seed,
            lobes,
            stretch: 0.0,
            wobble: 0.0,
            sliding,
            age: 0.0,
            kind,
            trail_acc: 0.0,
            shed_acc: 0.0,
            alive: true,
        }
    }

    #[inline]
    fn grid_coord(&self, x: f32, y: f32) -> (usize, usize) {
        let cx = ((x + 0.04) * INV_CELL_SIZE).floor() as i32;
        let cy = ((y + 0.04) * INV_CELL_SIZE).floor() as i32;
        (
            cx.clamp(0, self.grid_w as i32 - 1) as usize,
            cy.clamp(0, self.grid_h as i32 - 1) as usize,
        )
    }

    fn rebuild_spatial_hash(&mut self) {
        self.grid_head.fill(-1);
        self.grid_next.resize(self.drops.len(), -1);
        for (i, d) in self.drops.iter().enumerate() {
            if !d.alive {
                self.grid_next[i] = -1;
                continue;
            }
            let (cx, cy) = self.grid_coord(d.x, d.y);
            let cell = cy * self.grid_w + cx;
            self.grid_next[i] = self.grid_head[cell];
            self.grid_head[cell] = i as i32;
        }
    }

    #[inline]
    fn wetness_at(&self, x: f32, y: f32) -> f32 {
        let cx = ((x + 0.04) * INV_WET_CELL_SIZE).floor() as i32;
        let cy = ((y + 0.04) * INV_WET_CELL_SIZE).floor() as i32;
        if cx < 0 || cy < 0 || cx >= self.wet_w as i32 || cy >= self.wet_h as i32 {
            return 0.0;
        }
        self.wet_grid[cy as usize * self.wet_w + cx as usize]
    }

    #[inline]
    fn deposit_wetness(&mut self, x: f32, y: f32, r: f32, amount: f32) {
        let cx0 = ((x - r + 0.04) * INV_WET_CELL_SIZE).floor().max(0.0) as usize;
        let cx1 = (((x + r + 0.04) * INV_WET_CELL_SIZE).floor() as usize).min(self.wet_w - 1);
        let cy0 = ((y - r + 0.04) * INV_WET_CELL_SIZE).floor().max(0.0) as usize;
        let cy1 = (((y + r + 0.04) * INV_WET_CELL_SIZE).floor() as usize).min(self.wet_h - 1);
        for cy in cy0..=cy1 {
            let row = cy * self.wet_w;
            for cx in cx0..=cx1 {
                let v = &mut self.wet_grid[row + cx];
                *v = (*v + amount).min(1.0);
            }
        }
    }

    fn push_trail(&mut self, x: f32, y: f32, r: f32, wetness: f32) {
        let node = TrailNode { x, y, r, wetness };
        if self.trails.len() < MAX_TRAIL_NODES {
            self.trails.push(node);
        } else {
            self.trails[self.trail_head] = node;
            self.trail_head = (self.trail_head + 1) % MAX_TRAIL_NODES;
        }
        self.deposit_wetness(x, y, r * 1.15, 0.55 * wetness);
    }

    /// Merge drop `j` into drop `i` with exact volume conservation, center-of-mass shift,
    /// momentum transfer, and wobble impulse.
    fn merge_pair(&mut self, i: usize, j: usize) {
        if i == j || !self.drops[i].alive || !self.drops[j].alive {
            return;
        }
        // Keep the larger drop's identity in slot `keep`, absorb `drop_idx`.
        let (keep, absorb) = if self.drops[i].vol >= self.drops[j].vol {
            (i, j)
        } else {
            (j, i)
        };
        let a = self.drops[keep].clone();
        let b = self.drops[absorb].clone();

        let vol_new = a.vol + b.vol;
        let inv_vol = 1.0 / vol_new.max(1.0e-12);
        let r_new = r_from_vol(vol_new).min(0.046);

        let x_new = (a.x * a.vol + b.x * b.vol) * inv_vol;
        let y_new = (a.y * a.vol + b.y * b.vol) * inv_vol;
        let vx_new = (a.vx * a.vol + b.vx * b.vol) * inv_vol;
        let vy_new = (a.vy * a.vol + b.vy * b.vol) * inv_vol;

        let wa = a.vol * inv_vol;
        let wb = b.vol * inv_vol;
        let mut lobes = [0.0f32; 4];
        for k in 0..4 {
            lobes[k] = a.lobes[k] * wa + b.lobes[k] * wb;
        }
        // Impact direction perturbs harmonic lobe slightly for organic coalesced neck wobble
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let mass_ratio = b.vol.min(a.vol) * inv_vol; // up to 0.5
        if dx.abs() + dy.abs() > 1.0e-5 {
            let ang = dy.atan2(dx);
            lobes[0] = (lobes[0] + 0.14 * mass_ratio * (ang * 2.0).cos()).clamp(-0.24, 0.24);
            lobes[1] = (lobes[1] + 0.08 * mass_ratio * (ang * 3.0).sin()).clamp(-0.18, 0.18);
        }

        let wobble_new = (a.wobble.max(b.wobble) + 0.42 * mass_ratio + 0.12).min(1.0);
        let kind_new = a.kind.max(b.kind).max(if r_new > 0.0155 { 2 } else if r_new > 0.0085 { 1 } else { 0 });

        // Instant gravity breakaway check on impact
        let speed_scale = self.flow_speed.max(0.05);
        let pin_bias_new = (a.pin_bias * wa + b.pin_bias * wb).min(a.pin_bias);
        let wet = self.wetness_at(x_new, y_new);
        let rough = glass_roughness(x_new, y_new, self.rough_seed);
        let g_force = GRAVITY_K * vol_new * speed_scale;
        let f_pin = PIN_K * r_new * rough * pin_bias_new * (1.0 - 0.65 * wet) * 0.78;

        let dst = &mut self.drops[keep];
        dst.x = x_new;
        dst.y = y_new;
        dst.vx = vx_new;
        dst.vy = vy_new;
        dst.vol = vol_new;
        dst.r = r_new;
        dst.lobes = lobes;
        dst.wobble = wobble_new;
        dst.sliding = a.sliding || b.sliding;
        dst.pin_bias = pin_bias_new;
        dst.kind = kind_new;
        if g_force > f_pin {
            dst.sliding = true;
            dst.vy = dst.vy.max(0.028 * speed_scale);
        }

        self.drops[absorb].alive = false;
    }

    /// Spawn a drop, immediately merging if it lands on any existing drop via spatial hash.
    fn spawn_or_merge(&mut self, cand: Drop) {
        if !self.drops.is_empty() && !self.grid_head.is_empty() {
            let (cx, cy) = self.grid_coord(cand.x, cand.y);
            let x0 = cx.saturating_sub(1);
            let x1 = (cx + 1).min(self.grid_w - 1);
            let y0 = cy.saturating_sub(1);
            let y1 = (cy + 1).min(self.grid_h - 1);
            for gy in y0..=y1 {
                let row = gy * self.grid_w;
                for gx in x0..=x1 {
                    let mut idx = self.grid_head[row + gx];
                    while idx >= 0 {
                        let di = idx as usize;
                        if di < self.drops.len() && self.drops[di].alive {
                            let dx = self.drops[di].x - cand.x;
                            let dy = self.drops[di].y - cand.y;
                            let thr = (self.drops[di].r + cand.r) * MERGE_FACTOR;
                            if dx * dx + dy * dy < thr * thr {
                                let new_idx = self.drops.len();
                                self.drops.push(cand);
                                self.merge_pair(di, new_idx);
                                if !self.drops[new_idx].alive {
                                    self.drops.pop();
                                } else {
                                    // Rare case where new drop absorbed existing drop
                                    self.drops.swap_remove(di);
                                }
                                return;
                            }
                        }
                        idx = if di < self.grid_next.len() { self.grid_next[di] } else { -1 };
                    }
                }
            }
        }
        if self.drops.len() < MAX_DROPS {
            self.drops.push(cand);
        }
    }

    /// Run one coalescence pass across all touching spatial-hash neighbors.
    /// Returns the number of merges performed.
    fn resolve_coalescence(&mut self) -> usize {
        self.rebuild_spatial_hash();
        let mut merges = 0usize;
        let len = self.drops.len();
        for i in 0..len {
            if !self.drops[i].alive {
                continue;
            }
            let (cx, cy) = self.grid_coord(self.drops[i].x, self.drops[i].y);
            let x0 = cx.saturating_sub(1);
            let x1 = (cx + 1).min(self.grid_w - 1);
            let y0 = cy.saturating_sub(1);
            let y1 = (cy + 1).min(self.grid_h - 1);
            for gy in y0..=y1 {
                let row = gy * self.grid_w;
                for gx in x0..=x1 {
                    let mut j_idx = self.grid_head[row + gx];
                    while j_idx >= 0 {
                        let j = j_idx as usize;
                        j_idx = if j < self.grid_next.len() { self.grid_next[j] } else { -1 };
                        if j <= i || j >= len || !self.drops[j].alive {
                            continue;
                        }
                        let dx = self.drops[j].x - self.drops[i].x;
                        let dy = self.drops[j].y - self.drops[i].y;
                        let thr = (self.drops[i].r + self.drops[j].r) * MERGE_FACTOR;
                        if dx * dx + dy * dy < thr * thr {
                            self.merge_pair(i, j);
                            merges += 1;
                            if !self.drops[i].alive {
                                break;
                            }
                        }
                    }
                    if !self.drops[i].alive {
                        break;
                    }
                }
                if !self.drops[i].alive {
                    break;
                }
            }
        }
        self.drops.retain(|d| d.alive);
        merges
    }

    fn step(&mut self) {
        self.step_count += 1;

        // 1. Slow evaporation of wetness grid & trails
        for v in &mut self.wet_grid {
            *v *= 0.9965;
        }
        for tr in &mut self.trails {
            tr.wetness *= 0.9982;
        }

        // 2. Rainfall spawning (with immediate merge on overlap)
        self.rebuild_spatial_hash();
        let area = self.aspect;
        self.acc_small += self.small_density * 28.0 * area * DT;
        while self.acc_small >= 1.0 {
            self.acc_small -= 1.0;
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(0.0, 1.0);
            let u = self.rng.next_f32();
            let r = (0.0020 + 0.0046 * u * u) * self.small_size.max(0.25);
            let d = self.make_drop(x, y, r, 0, false);
            self.spawn_or_merge(d);
        }

        self.acc_big += self.big_density * 4.6 * area * DT;
        while self.acc_big >= 1.0 {
            self.acc_big -= 1.0;
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(0.0, 0.95);
            let u = self.rng.next_f32();
            let r = (0.0072 + 0.0102 * u * u) * self.big_size.max(0.25);
            let d = self.make_drop(x, y, r, 1, false);
            self.spawn_or_merge(d);
        }

        self.acc_streak += self.streak_density * 2.1 * area * DT;
        while self.acc_streak >= 1.0 {
            self.acc_streak -= 1.0;
            let x = self.rng.range(0.0, self.aspect);
            let y = self.rng.range(-0.02, 0.42);
            let r = self.rng.range(0.0130, 0.0185) * self.streak_size.max(0.25);
            let mut d = self.make_drop(x, y, r, 2, true);
            d.vy = 0.06 * self.flow_speed.max(0.25);
            self.spawn_or_merge(d);
        }

        // 3. Stick-slip gravity integration + roughness & trail steering + shedding
        let speed_scale = self.flow_speed;
        let rough_seed = self.rough_seed;
        let aspect = self.aspect;
        let mut new_beads: Vec<Drop> = Vec::new();
        let mut new_trails: Vec<(f32, f32, f32, f32)> = Vec::new();

        for i in 0..self.drops.len() {
            let mut d = self.drops[i].clone();
            if !d.alive {
                continue;
            }
            d.age += DT;
            d.wobble *= 0.88;

            let wet = self.wetness_at(d.x, d.y);
            let rough = glass_roughness(d.x, d.y, rough_seed);
            let g_force = GRAVITY_K * d.vol * speed_scale;
            let f_pin = PIN_K * d.r * rough * d.pin_bias * (1.0 - 0.65 * wet);

            if !d.sliding {
                // Breakaway threshold slightly lowered by active wobble impulse
                let break_thr = f_pin * (1.0 - 0.20 * d.wobble);
                if speed_scale > 0.001 && g_force > break_thr {
                    d.sliding = true;
                    d.vy = d.vy.max(0.022 * speed_scale);
                } else {
                    d.vx *= 0.5;
                    d.vy *= 0.5;
                    d.stretch *= 0.82;
                }
            }

            if d.sliding {
                // Lateral steering: gradient of roughness (prefer smoother) + wetness (follow channels)
                let eps = 0.012;
                let r_l = glass_roughness(d.x - eps, d.y, rough_seed);
                let r_r = glass_roughness(d.x + eps, d.y, rough_seed);
                let w_l = self.wetness_at(d.x - eps, d.y + eps * 0.5);
                let w_r = self.wetness_at(d.x + eps, d.y + eps * 0.5);
                let lat_force = ((r_l - r_r) * 0.35 + (w_r - w_l) * 0.55) * (0.4 + 0.6 * self.irregularity);

                let accel_y = (g_force - f_pin * 0.52).max(-0.08) * 14.0;
                let drag = (7.2 / (d.r * 22.0 + 0.42)).clamp(1.2, 10.0);

                d.vx = (d.vx + lat_force * DT) * (1.0 - (drag * 1.4 * DT).min(0.85));
                d.vy = (d.vy + accel_y * DT) * (1.0 - (drag * DT).min(0.80));
                d.vy = d.vy.clamp(0.0, 0.85 * speed_scale.max(0.1));
                d.vx = d.vx.clamp(-0.18 * speed_scale.max(0.1), 0.18 * speed_scale.max(0.1));

                let dx = d.vx * DT;
                let dy = d.vy * DT;
                d.x = (d.x + dx).clamp(0.0, aspect);
                d.y += dy;

                let moved = (dx * dx + dy * dy).sqrt();
                d.trail_acc += moved;
                d.shed_acc += moved;

                // Deposit rivulet trail node & wipe background condensation
                let trail_step = (d.r * 0.85).clamp(0.008, 0.018);
                if d.trail_acc >= trail_step {
                    d.trail_acc = 0.0;
                    new_trails.push((d.x - dx * 0.5, d.y - dy * 0.5, (d.r * 0.62).max(0.0045), 1.0));
                }

                // Rayleigh-Plateau trailing bead shedding (volume conserved!)
                let shed_dist = (0.042 + 0.036 * self.rng.next_f32()) * (0.7 + 0.6 * d.r / 0.015);
                if d.shed_acc >= shed_dist && d.r > 0.0075 && new_beads.len() < 24 {
                    d.shed_acc = 0.0;
                    let bead_r = (d.r * self.rng.range(0.24, 0.36)).clamp(0.0022, 0.0056);
                    let vol_shed = vol_from_r(bead_r);
                    if d.vol > vol_shed * 2.5 {
                        d.vol -= vol_shed;
                        d.r = r_from_vol(d.vol);
                        let bx = d.x + self.rng.range(-0.0025, 0.0025);
                        let by = d.y - d.r * 1.15;
                        let id = self.next_id;
                        self.next_id = self.next_id.wrapping_add(1);
                        new_beads.push(Drop {
                            id,
                            x: bx.clamp(0.0, aspect),
                            y: by,
                            vx: 0.0,
                            vy: 0.0,
                            vol: vol_shed,
                            r: bead_r,
                            pin_bias: self.rng.range(1.05, 1.55),
                            seed: self.rng.next_u32(),
                            lobes: [
                                self.rng.range(-0.10, 0.10),
                                self.rng.range(-0.08, 0.08),
                                self.rng.range(-0.06, 0.06),
                                self.rng.range(-0.04, 0.04),
                            ],
                            stretch: 0.0,
                            wobble: 0.18,
                            sliding: false,
                            age: 0.0,
                            kind: 0,
                            trail_acc: 0.0,
                            shed_acc: 0.0,
                            alive: true,
                        });
                    }
                }

                // Re-pin if drop slows and volume fell below pinning force
                if g_force < f_pin * 0.72 && d.vy < 0.018 {
                    d.sliding = false;
                    d.vx = 0.0;
                    d.vy = 0.0;
                }

                let target_stretch = (d.vy * 2.6).clamp(0.0, 0.65);
                d.stretch += (target_stretch - d.stretch) * 0.25;
            }

            if d.y > 1.0 + d.r * 2.6 + 0.05 {
                d.alive = false;
            }
            self.drops[i] = d;
        }

        for (tx, ty, tr, tw) in new_trails {
            self.push_trail(tx, ty, tr, tw);
        }
        for b in new_beads {
            if self.drops.len() < MAX_DROPS {
                self.drops.push(b);
            }
        }
        self.drops.retain(|d| d.alive);

        // 4. TRUE droplet-to-droplet coalescence pass (O(N) spatial hash)
        self.resolve_coalescence();
    }

    fn advance_to(&mut self, target_step: usize) {
        while self.step_count < target_step {
            self.step();
        }
    }
}

struct CachedSim {
    key: SimKey,
    world: SimWorld,
}

static SIM_CACHE: OnceLock<Mutex<Option<CachedSim>>> = OnceLock::new();

fn with_cached_sim<R>(p: &Params, aspect: f32, time: f32, f: impl FnOnce(&SimWorld) -> R) -> R {
    let key = SimKey::from_params(p, aspect);
    let target_step = PREWARM_STEPS + (time.max(0.0) / DT).round() as usize;
    let mutex = SIM_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());

    let needs_rebuild = match guard.as_ref() {
        Some(c) => c.key != key || target_step < c.world.step_count,
        None => true,
    };

    if needs_rebuild {
        let mut world = SimWorld::new(p, aspect);
        world.advance_to(target_step);
        *guard = Some(CachedSim { key, world });
    } else if let Some(c) = guard.as_mut() {
        c.world.advance_to(target_step);
    }

    let world_ref = &guard.as_ref().unwrap().world;
    f(world_ref)
}

// ---------------------------------------------------------------- Tile-Binned Optical Renderer

#[derive(Clone, Copy)]
struct RenderDrop {
    x_px: f32,
    y_px: f32,
    rx: f32,
    ry: f32,
    inv_rx: f32,
    inv_ry: f32,
    r_px: f32,
    lobes: [f32; 4],
    phase: f32,
    wobble: f32,
    disp_mul: f32,
    sag: f32,
}

#[derive(Clone, Copy)]
struct RenderTrail {
    x_px: f32,
    y_px: f32,
    r_px: f32,
    wetness: f32,
}

struct TileBins {
    tx_count: usize,
    drops: Vec<RenderDrop>,
    trails: Vec<RenderTrail>,
    drop_offsets: Vec<usize>,
    drop_indices: Vec<u32>,
    trail_offsets: Vec<usize>,
    trail_indices: Vec<u32>,
}

fn build_tile_bins(world: &SimWorld, w: usize, h: usize, p: &Params) -> TileBins {
    let h_f = h as f32;
    let tx_count = w.div_ceil(TILE_PX);
    let ty_count = h.div_ceil(TILE_PX);
    let num_tiles = tx_count * ty_count;

    let mut drops = Vec::with_capacity(world.drops.len());
    let mut trails = Vec::with_capacity(world.trails.len());

    for d in &world.drops {
        let r_px = (d.r * h_f).max(1.2);
        let wobble_amp = 1.0 + 0.14 * d.wobble * (d.age * 22.0 + (d.id as f32) * 1.7).sin();
        let rx = r_px * wobble_amp * (1.0 - 0.14 * d.stretch);
        let ry = r_px / wobble_amp.max(0.75) * (1.0 + 0.42 * d.stretch);
        let disp_mul = match d.kind {
            2 => p.streak_disp,
            1 => p.big_disp,
            _ => p.small_disp,
        };
        let sag = if d.kind >= 1 {
            (0.08 + 0.14 * ((r_px - 6.0) / 22.0).clamp(0.0, 1.0)) * p.irregularity
        } else {
            0.03 * p.irregularity
        };
        let phase = unit_u32(d.seed) * TAU;
        drops.push(RenderDrop {
            x_px: d.x * h_f,
            y_px: d.y * h_f,
            rx,
            ry,
            inv_rx: 1.0 / rx.max(0.5),
            inv_ry: 1.0 / ry.max(0.5),
            r_px,
            lobes: d.lobes,
            phase,
            wobble: d.wobble,
            disp_mul,
            sag,
        });
    }

    for tr in &world.trails {
        if tr.wetness < 0.08 {
            continue;
        }
        trails.push(RenderTrail {
            x_px: tr.x * h_f,
            y_px: tr.y * h_f,
            r_px: (tr.r * h_f).max(2.0),
            wetness: tr.wetness.clamp(0.0, 1.0),
        });
    }

    // Two-pass counting bin for drops
    let mut drop_counts = vec![0usize; num_tiles];
    let mut drop_boxes = Vec::with_capacity(drops.len());
    for rd in &drops {
        let pad = 4.0 + rd.r_px * 0.45;
        let x0 = ((rd.x_px - rd.rx - pad).floor() as i32 / TILE_PX as i32).clamp(0, tx_count as i32 - 1) as usize;
        let x1 = ((rd.x_px + rd.rx + pad).ceil() as i32 / TILE_PX as i32).clamp(0, tx_count as i32 - 1) as usize;
        let y0 = ((rd.y_px - rd.ry - pad).floor() as i32 / TILE_PX as i32).clamp(0, ty_count as i32 - 1) as usize;
        let y1 = ((rd.y_px + rd.ry + pad * 1.4).ceil() as i32 / TILE_PX as i32).clamp(0, ty_count as i32 - 1) as usize;
        drop_boxes.push((x0, x1, y0, y1));
        for ty in y0..=y1 {
            let row = ty * tx_count;
            for tx in x0..=x1 {
                if drop_counts[row + tx] < MAX_BIN_DROPS_PER_TILE {
                    drop_counts[row + tx] += 1;
                }
            }
        }
    }

    let mut drop_offsets = vec![0usize; num_tiles + 1];
    for t in 0..num_tiles {
        drop_offsets[t + 1] = drop_offsets[t] + drop_counts[t];
    }
    let mut drop_indices = vec![0u32; drop_offsets[num_tiles]];
    let mut drop_cursor = drop_offsets[..num_tiles].to_vec();
    for (di, &(x0, x1, y0, y1)) in drop_boxes.iter().enumerate() {
        for ty in y0..=y1 {
            let row = ty * tx_count;
            for tx in x0..=x1 {
                let tile = row + tx;
                if drop_cursor[tile] < drop_offsets[tile + 1] {
                    drop_indices[drop_cursor[tile]] = di as u32;
                    drop_cursor[tile] += 1;
                }
            }
        }
    }

    // Two-pass counting bin for trails
    let mut trail_counts = vec![0usize; num_tiles];
    let mut trail_boxes = Vec::with_capacity(trails.len());
    for rt in &trails {
        let pad = rt.r_px * 1.4 + 2.0;
        let x0 = ((rt.x_px - pad).floor() as i32 / TILE_PX as i32).clamp(0, tx_count as i32 - 1) as usize;
        let x1 = ((rt.x_px + pad).ceil() as i32 / TILE_PX as i32).clamp(0, tx_count as i32 - 1) as usize;
        let y0 = ((rt.y_px - pad).floor() as i32 / TILE_PX as i32).clamp(0, ty_count as i32 - 1) as usize;
        let y1 = ((rt.y_px + pad).ceil() as i32 / TILE_PX as i32).clamp(0, ty_count as i32 - 1) as usize;
        trail_boxes.push((x0, x1, y0, y1));
        for ty in y0..=y1 {
            let row = ty * tx_count;
            for tx in x0..=x1 {
                if trail_counts[row + tx] < MAX_BIN_TRAILS_PER_TILE {
                    trail_counts[row + tx] += 1;
                }
            }
        }
    }

    let mut trail_offsets = vec![0usize; num_tiles + 1];
    for t in 0..num_tiles {
        trail_offsets[t + 1] = trail_offsets[t] + trail_counts[t];
    }
    let mut trail_indices = vec![0u32; trail_offsets[num_tiles]];
    let mut trail_cursor = trail_offsets[..num_tiles].to_vec();
    for (ti, &(x0, x1, y0, y1)) in trail_boxes.iter().enumerate() {
        for ty in y0..=y1 {
            let row = ty * tx_count;
            for tx in x0..=x1 {
                let tile = row + tx;
                if trail_cursor[tile] < trail_offsets[tile + 1] {
                    trail_indices[trail_cursor[tile]] = ti as u32;
                    trail_cursor[tile] += 1;
                }
            }
        }
    }

    TileBins {
        tx_count,
        drops,
        trails,
        drop_offsets,
        drop_indices,
        trail_offsets,
        trail_indices,
    }
}

/// Evaluate sharp organic contact-angle drop SDF (`d_norm`: < 1.0 inside, 1.0 on rim).
/// Returns `(u_norm, nx_dir, ny_dir, disp_px_x, disp_px_y, shadow, aa_px)`.
#[inline]
fn eval_drop_at(rd: &RenderDrop, px: f32, py: f32, irreg: f32) -> (f32, f32, f32, f32, f32, f32) {
    let dx = px - rd.x_px;
    let dy = py - rd.y_px;

    // Quick bounding reject
    let max_r = rd.rx.max(rd.ry) * 1.45 + 5.0;
    if dx.abs() > max_r || dy.abs() > max_r {
        return (2.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    }

    let mut nx = dx * rd.inv_rx;
    let ny = dy * rd.inv_ry;

    // Gravity D-shape bottom flattening & slight top taper
    if ny > 0.0 {
        nx *= 1.0 - rd.sag * ny * 0.45;
    } else {
        nx *= 1.0 + rd.sag * (-ny) * 0.22;
    }

    let r2 = nx * nx + ny * ny;
    if r2 > 1.85 {
        return (2.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    }
    let r = r2.sqrt();
    let (ux, uy) = if r > 1.0e-5 { (nx / r, ny / r) } else { (0.0, 0.0) };

    // 4-harmonic organic contact-angle perimeter driven by lobes + irregularity
    let mut shape_scale = 1.0f32;
    if irreg > 0.001 {
        let ang = ny.atan2(nx) + rd.phase;
        let l = (rd.lobes[0] * (ang * 2.0).cos()
            + rd.lobes[1] * (ang * 3.0 + 0.7).sin()
            + rd.lobes[2] * (ang * 4.0 - 0.5).cos()
            + rd.lobes[3] * (ang * 5.0 + 1.2).sin())
            * irreg
            * (1.0 + 0.55 * rd.wobble);
        shape_scale = (1.0 + l).clamp(0.72, 1.32);
    }

    let u = r / shape_scale;
    // Soft downward gravity contact shadow just below bottom rim
    let shadow = if u >= 0.92 && u <= 1.38 && uy > 0.15 {
        let s = 1.0 - ((u - 0.92) / 0.46);
        smoothstep01(s) * uy * (rd.r_px / 18.0).clamp(0.0, 1.0) * 0.85
    } else {
        0.0
    };

    (u, ux, uy, dx, dy, shadow)
}

/// Evaluate fine procedural micro-condensation mist bead at screen pixel `(px, py)`.
/// Returns `(alpha, nx_out, ny_out, nz, r_px)`.
#[inline]
fn eval_micro_mist(px: f32, py: f32, scale_f: f32, seed: u32, density: f32) -> (f32, f32, f32, f32, f32) {
    if density <= 0.05 {
        return (0.0, 0.0, 0.0, 1.0, 0.0);
    }
    let cell = (9.5 * scale_f).max(4.5);
    let gx = px / cell;
    let gy = py / cell;
    let ix = gx.floor() as i32;
    let iy = gy.floor() as i32;

    let h0 = hash_u32((ix as u32).wrapping_mul(0x8da6_b343) ^ (iy as u32).wrapping_mul(0xd816_3841) ^ seed);
    let occ = unit_u32(h0);
    if occ > (0.34 + 0.48 * density).min(0.84) {
        return (0.0, 0.0, 0.0, 1.0, 0.0);
    }

    let h1 = hash_u32(h0.wrapping_add(0x9e37_79b9));
    let h2 = hash_u32(h1.wrapping_add(0x85eb_ca6b));
    let h3 = hash_u32(h2.wrapping_add(0xc2b2_ae35));

    let cx = (ix as f32 + 0.22 + 0.56 * unit_u32(h1)) * cell;
    let cy = (iy as f32 + 0.22 + 0.56 * unit_u32(h2)) * cell;
    let br = (0.14 + 0.24 * unit_u32(h3)) * cell;

    let dx = px - cx;
    let dy = py - cy;
    let d2 = dx * dx + dy * dy;
    let lim = br + 0.9;
    if d2 > lim * lim {
        return (0.0, 0.0, 0.0, 1.0, 0.0);
    }
    let d = d2.sqrt();
    let alpha = smoothstep01((br + 0.65 - d) / 1.15);
    if alpha <= 0.01 {
        return (0.0, 0.0, 0.0, 1.0, 0.0);
    }
    let inv_br = 1.0 / br.max(0.5);
    let ux = dx * inv_br;
    let uy = dy * inv_br;
    let u2 = (ux * ux + uy * uy).min(1.0);
    let nz = (1.0 - u2).sqrt();
    (alpha, ux, uy, nz, br)
}

// ---------------------------------------------------------------- Custom Layer Pipeline (Preserved)

struct CustomField {
    b_edge: Vec<f32>,
    h_dome: Vec<f32>,
    bevel_px: f32,
    disp_scale: f32,
}

fn build_custom_field(
    layers: &mut dyn Layers,
    w: usize,
    h: usize,
    scale_f: f32,
    time: f64,
    p: &Params,
) -> Option<CustomField> {
    let (cw, ch, cpx) = layers.layer_image("custom_layer", p.custom_layer, time, w, h)?;
    let n = w * h;
    if cw == 0 || ch == 0 || cpx.len() < cw * ch * 4 {
        return None;
    }
    let aligned = if cw == w && ch == h {
        cpx
    } else {
        resample_rgba(&cpx, cw, ch, w, h)
    };

    let thresh = (p.custom_threshold * 0.01).clamp(0.0, 0.95);
    let lo = (thresh - 0.03).max(0.0);
    let hi = (thresh + 0.03).max(lo + 0.05);
    let inv_win = 1.0 / (hi - lo);
    let inv_rel = 1.0 / (1.0 - thresh).max(0.06);

    let mut mask_in = vec![0.0f32; n];
    let mut height_src = vec![0.0f32; n];
    let is_alpha = p.custom_channel == 1;
    let invert = p.custom_invert;
    let threads = thread::available_parallelism()
        .map(|t| t.get())
        .unwrap_or(1)
        .min(h)
        .max(1);
    let rows_per = h.div_ceil(threads);
    let any_wet = if threads <= 1 || h < 64 {
        let mut wet = false;
        for (i, px_c) in aligned[..n * 4].chunks_exact(4).enumerate() {
            let mut raw = if is_alpha {
                px_c[3]
            } else {
                0.2126 * px_c[0] + 0.7152 * px_c[1] + 0.0722 * px_c[2]
            };
            raw = clamp01(raw);
            if invert {
                raw = 1.0 - raw;
            }
            if raw > lo {
                wet = true;
                let m = smoothstep01((raw - lo) * inv_win);
                let rel = clamp01((raw - thresh) * inv_rel);
                mask_in[i] = m;
                height_src[i] = m * (0.52 + 0.48 * rel);
            }
        }
        wet
    } else {
        let aligned_ref = &aligned[..n * 4];
        let mut wet_flags = vec![false; threads];
        thread::scope(|scope| {
            for (((m_chunk, h_chunk), a_chunk), flag) in mask_in
                .chunks_mut(rows_per * w)
                .zip(height_src.chunks_mut(rows_per * w))
                .zip(aligned_ref.chunks(rows_per * w * 4))
                .zip(wet_flags.iter_mut())
            {
                scope.spawn(move || {
                    let mut local_wet = false;
                    for ((m_dst, h_dst), px_c) in m_chunk
                        .iter_mut()
                        .zip(h_chunk.iter_mut())
                        .zip(a_chunk.chunks_exact(4))
                    {
                        let mut raw = if is_alpha {
                            px_c[3]
                        } else {
                            0.2126 * px_c[0] + 0.7152 * px_c[1] + 0.0722 * px_c[2]
                        };
                        raw = clamp01(raw);
                        if invert {
                            raw = 1.0 - raw;
                        }
                        if raw > lo {
                            local_wet = true;
                            let m = smoothstep01((raw - lo) * inv_win);
                            let rel = clamp01((raw - thresh) * inv_rel);
                            *m_dst = m;
                            *h_dst = m * (0.52 + 0.48 * rel);
                        }
                    }
                    *flag = local_wet;
                });
            }
        });
        wet_flags.into_iter().any(|w| w)
    };

    if !any_wet {
        return None;
    }

    let bevel_px = (p.custom_bevel * scale_f).max(1.0);
    let b_edge = blur::gauss_plane(&mask_in, w, h, (0.85 * scale_f).max(0.55));
    let b_mid = blur::gauss_plane(&height_src, w, h, (bevel_px * 0.22).max(1.0));
    let mut b_wide = blur::gauss_plane_downsampled(&height_src, w, h, (bevel_px * 0.55).max(2.0));

    for (wide, mid) in b_wide.iter_mut().zip(b_mid.iter()) {
        *wide = 0.42 * *mid + 0.58 * *wide;
    }
    let h_dome = b_wide;

    Some(CustomField {
        b_edge,
        h_dome,
        bevel_px,
        disp_scale: p.custom_disp,
    })
}

#[inline]
fn sobel_grad(buf: &[f32], w: usize, h: usize, x: usize, y: usize) -> (f32, f32) {
    let xm = x.saturating_sub(1);
    let xp = (x + 1).min(w - 1);
    let ym = y.saturating_sub(1);
    let yp = (y + 1).min(h - 1);

    let r0 = ym * w;
    let r1 = y * w;
    let r2 = yp * w;

    let a = buf[r0 + xm];
    let b = buf[r0 + x];
    let c = buf[r0 + xp];
    let d = buf[r1 + xm];
    let f = buf[r1 + xp];
    let g = buf[r2 + xm];
    let h_v = buf[r2 + x];
    let i = buf[r2 + xp];

    let gx = ((c - a) + 2.0 * (f - d) + (i - g)) * 0.125;
    let gy = ((g - a) + 2.0 * (h_v - b) + (i - c)) * 0.125;
    (gx, gy)
}

// ---------------------------------------------------------------- Main Render Entry

#[derive(Clone, Copy)]
struct OptSample {
    alpha: f32,
    nx: f32,
    ny: f32,
    nz: f32,
    dx: f32,
    dy: f32,
    rim_band: f32,
    spec_aa: f32,
}

impl OptSample {
    const ZERO: Self = Self {
        alpha: 0.0,
        nx: 0.0,
        ny: 0.0,
        nz: 1.0,
        dx: 0.0,
        dy: 0.0,
        rim_band: 0.0,
        spec_aa: 1.0,
    };
}

pub fn render(
    layers: &mut dyn Layers,
    px: &mut [f32],
    w: usize,
    h: usize,
    scale: f64,
    time: f64,
    flat: &[f64],
) -> Result<(), String> {
    if w == 0 || h == 0 || px.len() < w * h * 4 {
        return Err("frame too small".into());
    }
    if w * h > 16_000_000 {
        return Err("frame too large".into());
    }

    let p = Params::parse(flat);
    let scale_f = if scale.is_finite() && scale > 0.0 {
        scale as f32
    } else {
        1.0
    };
    let t = if time.is_finite() {
        (time as f32).max(0.0)
    } else {
        0.0
    };

    let has_custom_layer = p.custom_layer >= 0;
    let use_custom = has_custom_layer && p.custom_mode != 2;
    let use_proc = !has_custom_layer || p.custom_mode != 0;
    let any_proc_drops =
        use_proc && (p.big_density > 0.001 || p.small_density > 0.001 || p.streak_density > 0.001);

    if p.mix <= 0.0 || (!use_custom && !any_proc_drops && p.bg_blur <= 0.001) {
        return Ok(());
    }

    let custom_fld = if use_custom {
        build_custom_field(layers, w, h, scale_f, time, &p)
    } else {
        None
    };

    if custom_fld.is_none() && !any_proc_drops && p.bg_blur <= 0.001 {
        return Ok(());
    }

    let aspect = w as f32 / h as f32;
    let bins = if any_proc_drops {
        Some(with_cached_sim(&p, aspect, t, |world| build_tile_bins(world, w, h, &p)))
    } else {
        None
    };

    let src = px.to_vec();
    let min_dim = (w as f32).min(h as f32);

    let blur_buf = if p.bg_blur > 0.001 {
        let sigma = p.bg_blur * 0.024 * min_dim * 0.35;
        Some(blur::gauss_rgba_downsampled(&src, w, h, sigma))
    } else {
        None
    };

    let wi = w as i32;
    let hi = h as i32;
    let dmax = min_dim * 0.22;
    let ca = p.dispersion * 0.18;
    let three_phase = ca >= 0.03;
    let two_phase = ca > 0.004 && !three_phase;
    let chroma_method = if p.sampling == 1 { 0 } else { p.sampling };

    let la = p.light_angle * std::f32::consts::PI / 180.0;
    let lx = la.cos();
    let ly = -la.sin();
    let lz = 0.62f32;
    let inv_ll = inv_sqrt(lx * lx + ly * ly + lz * lz);
    let lnx = lx * inv_ll;
    let lny = ly * inv_ll;
    let lnz = lz * inv_ll;
    let inv_hl = inv_sqrt(lnx * lnx + lny * lny + (lnz + 1.0) * (lnz + 1.0));
    let hx = lnx * inv_hl;
    let hy = lny * inv_hl;
    let hz = (lnz + 1.0) * inv_hl;

    let mist_seed = hash_u32((p.seed.round() as u32).wrapping_mul(0x517c_c1b7) ^ 0x9e37_79b9);
    let mist_density = (p.small_density * 0.85 + p.bg_blur * 0.45).clamp(0.0, 1.0);

    let src_ref = &src;
    let blur_ref = blur_buf.as_deref();
    let bins_ref = bins.as_ref();
    let custom_ref = custom_fld.as_ref();
    let params_ref = &p;

    let shade_rows = |start_y: usize, slice: &mut [f32]| {
        let rows = slice.len() / (w * 4);
        for ry in 0..rows {
            let y = start_y + ry;
            let row = y * w;
            let yf = y as f32;
            let ty = y / TILE_PX;
            let out_row = ry * w * 4;

            for x in 0..w {
                let idx = row + x;
                let o = out_row + x * 4;
                let so = idx * 4;
                let xf = x as f32;

                let orr = src_ref[so];
                let org = src_ref[so + 1];
                let orb = src_ref[so + 2];
                let ora = src_ref[so + 3];

                let mut ds_p = OptSample::ZERO;
                let mut wipe_p = 0.0f32;
                let mut shadow_p = 0.0f32;

                if let Some(tb) = bins_ref {
                    let tx = x / TILE_PX;
                    let tile = ty * tb.tx_count + tx;

                    // 1. Evaluate trail nodes (clear wiped rivulet track)
                    let t_start = tb.trail_offsets[tile];
                    let t_end = tb.trail_offsets[tile + 1];
                    for &ti in &tb.trail_indices[t_start..t_end] {
                        let tr = &tb.trails[ti as usize];
                        let dx = xf - tr.x_px;
                        let dy = yf - tr.y_px;
                        let d2 = dx * dx + dy * dy;
                        let rr = tr.r_px * 1.25;
                        if d2 < rr * rr {
                            let d = d2.sqrt();
                            let wv = smoothstep01((rr - d) / (rr * 0.55)) * tr.wetness;
                            wipe_p = wipe_p.max(wv);
                        }
                    }

                    // 2. Evaluate drops in tile (sharp organic contact-angle silhouettes +
                    //    smooth neck bridge ONLY for actively coalescing wobble > 0.05 pairs)
                    let d_start = tb.drop_offsets[tile];
                    let d_end = tb.drop_offsets[tile + 1];

                    let mut best_u = 2.0f32;
                    let mut best_nx = 0.0f32;
                    let mut best_ny = 0.0f32;
                    let mut best_r = 1.0f32;
                    let mut best_disp = 1.0f32;

                    // Smooth-min blend accumulator for actively coalescing drops
                    let mut neck_w_sum = 0.0f32;
                    let mut neck_nx = 0.0f32;
                    let mut neck_ny = 0.0f32;
                    let mut neck_u = 2.0f32;

                    for &di in &tb.drop_indices[d_start..d_end] {
                        let rd = &tb.drops[di as usize];
                        let (u, ux, uy, _dx, _dy, sh) =
                            eval_drop_at(rd, xf, yf, params_ref.irregularity);
                        if sh > shadow_p {
                            shadow_p = sh;
                        }
                        if u < best_u {
                            best_u = u;
                            best_nx = ux;
                            best_ny = uy;
                            best_r = rd.r_px;
                            best_disp = rd.disp_mul;
                        }
                        if rd.wobble > 0.05 && u < 1.18 {
                            let wv = ((1.18 - u) * 2.5).clamp(0.0, 1.0) * rd.wobble;
                            neck_w_sum += wv;
                            neck_nx += ux * wv;
                            neck_ny += uy * wv;
                            neck_u = neck_u.min(u);
                        }
                    }

                    // Apply subtle crisp neck bridge only when two wobbling coalescing drops overlap
                    let eff_u = if neck_w_sum > 0.35 && best_u >= 0.96 && neck_u < 1.12 {
                        let bridge = ((neck_w_sum - 0.35) * 0.22).min(0.14);
                        best_u - bridge
                    } else {
                        best_u
                    };

                    if eff_u < 1.08 {
                        let aa_w = (1.35 / best_r.max(2.0)).clamp(0.04, 0.42);
                        let alpha = smoothstep01((1.0 + aa_w * 0.45 - eff_u) / aa_w);
                        if alpha > 0.002 {
                            let u_cl = eff_u.clamp(0.0, 0.998);
                            let (mut nx_d, mut ny_d) = (best_nx, best_ny);
                            if neck_w_sum > 0.35 && eff_u < best_u {
                                let inv = inv_sqrt(neck_nx * neck_nx + neck_ny * neck_ny);
                                if inv > 0.0 {
                                    nx_d = neck_nx * inv;
                                    ny_d = neck_ny * inv;
                                }
                            }
                            // Steep hemispherical high-contact-angle dome profile
                            let nz = (1.0 - u_cl * u_cl).sqrt();
                            let rim_band = smoothstep01((0.46 - nz) / 0.38);
                            let mag_nx = nx_d * u_cl;
                            let mag_ny = ny_d * u_cl;
                            // True inverted/magnified convex-lens refraction offset:
                            // sample_pos = pixel - normal.xy * disp_strength * r_px * scale_factor
                            let disp_strength = 1.65 * best_disp * (1.0 + 0.35 * u_cl * u_cl);
                            let dx = -mag_nx * disp_strength * best_r;
                            let dy = -mag_ny * disp_strength * best_r;
                            let spec_aa = 1.0 - 0.45 * smoothstep01((3.0 - best_r) * 0.5);

                            ds_p = OptSample {
                                alpha,
                                nx: mag_nx,
                                ny: mag_ny,
                                nz,
                                dx,
                                dy,
                                rim_band,
                                spec_aa,
                            };
                            wipe_p = wipe_p.max(alpha);
                        }
                    } else if wipe_p < 0.85 && mist_density > 0.05 {
                        // 3. Fine crisp background micro-condensation mist (wiped clear inside trails!)
                        let (ma, mux, muy, mnz, mbr) =
                            eval_micro_mist(xf, yf, scale_f, mist_seed, mist_density);
                        let mist_a = ma * (1.0 - wipe_p * 0.94);
                        if mist_a > 0.02 {
                            let disp_s = 1.25 * params_ref.small_disp;
                            ds_p = OptSample {
                                alpha: mist_a * 0.82,
                                nx: mux,
                                ny: muy,
                                nz: mnz,
                                dx: -mux * disp_s * mbr,
                                dy: -muy * disp_s * mbr,
                                rim_band: smoothstep01((0.42 - mnz) / 0.36) * 0.65,
                                spec_aa: 0.55,
                            };
                        }
                    }
                }

                // 4. Custom layer contour field (preserved cleanly)
                let mut ds_c = OptSample::ZERO;
                if let Some(cf) = custom_ref {
                    let be = cf.b_edge[idx];
                    if be > 0.20 {
                        let alpha_c = smoothstep01((be - 0.22) / 0.56);
                        if alpha_c > 0.001 {
                            let (hxg, hyg) = sobel_grad(&cf.h_dome, w, h, x, y);
                            let g_scale = cf.bevel_px * 0.92;
                            let sx = hxg * g_scale;
                            let sy = hyg * g_scale;
                            let s_mag = (sx * sx + sy * sy).sqrt();
                            let s_sat = s_mag / (1.0 + 0.25 * s_mag);
                            let (ix, iy) = if s_mag > 1.0e-5 {
                                (sx / s_mag, sy / s_mag)
                            } else {
                                (0.0, 0.0)
                            };
                            let bend = 1.0 + 0.40 * s_sat * s_sat;
                            let disp_gain = cf.bevel_px * 1.45 * cf.disp_scale * bend;
                            let spec_aa_c = 1.0 - 0.55 * smoothstep01((3.0 - cf.bevel_px) * 0.5);
                            let nx_c = -ix * s_sat;
                            let ny_c = -iy * s_sat;
                            let nz_c = (1.0 - (nx_c * nx_c + ny_c * ny_c).min(0.99)).sqrt();
                            ds_c = OptSample {
                                alpha: alpha_c,
                                nx: nx_c,
                                ny: ny_c,
                                nz: nz_c,
                                dx: ix * s_sat * disp_gain,
                                dy: iy * s_sat * disp_gain,
                                rim_band: smoothstep01((s_sat - 0.18) * 1.45),
                                spec_aa: spec_aa_c,
                            };
                        }
                    }
                }

                let combined = if ds_p.alpha > 0.001 && ds_c.alpha > 0.001 {
                    let alpha = clamp01(1.0 - (1.0 - ds_p.alpha) * (1.0 - ds_c.alpha));
                    let nx = ds_p.nx * ds_p.alpha + ds_c.nx * ds_c.alpha;
                    let ny = ds_p.ny * ds_p.alpha + ds_c.ny * ds_c.alpha;
                    let nz = (1.0 - (nx * nx + ny * ny).min(0.99)).sqrt();
                    OptSample {
                        alpha,
                        nx,
                        ny,
                        nz,
                        dx: ds_p.dx * ds_p.alpha + ds_c.dx * ds_c.alpha,
                        dy: ds_p.dy * ds_p.alpha + ds_c.dy * ds_c.alpha,
                        rim_band: (ds_p.rim_band * ds_p.alpha).max(ds_c.rim_band * ds_c.alpha),
                        spec_aa: (ds_p.spec_aa * ds_p.alpha + ds_c.spec_aa * ds_c.alpha)
                            / (ds_p.alpha + ds_c.alpha).max(1.0e-4),
                    }
                } else if ds_c.alpha > 0.001 {
                    ds_c
                } else {
                    ds_p
                };

                let (mut r, mut g, mut b, mut a);
                let wipe = wipe_p.max(ds_c.alpha);
                let sh_k = if params_ref.hi_k > 0.0 && shadow_p > 0.001 {
                    (shadow_p * (0.22 * params_ref.hi_k.min(1.5)).min(0.30)).min(0.34)
                } else {
                    0.0
                };

                if combined.alpha <= 0.001 {
                    if let Some(bbuf) = blur_ref {
                        let fog = params_ref.bg_blur * (1.0 - wipe * 0.92);
                        r = (orr + (bbuf[so] - orr) * fog) * (1.0 - sh_k);
                        g = (org + (bbuf[so + 1] - org) * fog) * (1.0 - sh_k);
                        b = (orb + (bbuf[so + 2] - orb) * fog) * (1.0 - sh_k);
                        a = ora + (bbuf[so + 3] - ora) * fog;
                    } else if sh_k > 0.001 {
                        r = orr * (1.0 - sh_k);
                        g = org * (1.0 - sh_k);
                        b = orb * (1.0 - sh_k);
                        a = ora;
                    } else {
                        continue;
                    }
                } else {
                    let dx = (combined.dx * params_ref.master_disp).clamp(-dmax, dmax);
                    let dy = (combined.dy * params_ref.master_disp).clamp(-dmax, dmax);
                    let fxg = xf + dx;
                    let fyg = yf + dy;

                    if three_phase {
                        let sr = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            chroma_method,
                            xf + dx * (1.0 - ca),
                            yf + dy * (1.0 - ca),
                        );
                        let sg = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            params_ref.sampling,
                            fxg,
                            fyg,
                        );
                        let sb = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            chroma_method,
                            xf + dx * (1.0 + ca),
                            yf + dy * (1.0 + ca),
                        );
                        r = sr.r;
                        g = sg.g;
                        b = sb.b;
                        a = sg.a;
                    } else if two_phase {
                        let sr = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            chroma_method,
                            xf + dx * (1.0 - ca),
                            yf + dy * (1.0 - ca),
                        );
                        let sb = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            chroma_method,
                            xf + dx * (1.0 + ca),
                            yf + dy * (1.0 + ca),
                        );
                        r = sr.r;
                        g = (sr.g + sb.g) * 0.5;
                        b = sb.b;
                        a = (sr.a + sb.a) * 0.5;
                    } else {
                        let s = sample(
                            src_ref,
                            wi,
                            hi,
                            params_ref.edge_mode,
                            params_ref.sampling,
                            fxg,
                            fyg,
                        );
                        r = s.r;
                        g = s.g;
                        b = s.b;
                        a = s.a;
                    }

                    if params_ref.hi_k > 0.0 {
                        // Normal vector on steep hemispherical dome
                        let n_len = inv_sqrt(
                            combined.nx * combined.nx + combined.ny * combined.ny + combined.nz * combined.nz,
                        );
                        let nx = combined.nx * n_len;
                        let ny = combined.ny * n_len;
                        let nz = combined.nz * n_len;

                        // Normalized XY direction for light-angle modulation
                        let xy_inv = inv_sqrt(combined.nx * combined.nx + combined.ny * combined.ny);
                        let ex = combined.nx * xy_inv;
                        let ey = combined.ny * xy_inv;
                        let lit_dot = ex * lnx + ey * lny;
                        let opp = clamp01(-lit_dot);

                        // Crisp Fresnel TIR dark rim near nz < 0.35
                        let tir = smoothstep01((0.36 - nz) / 0.28);
                        let dark_side = 0.48 + 0.52 * opp;
                        let dark_rim = (tir * 0.65 + combined.rim_band * 0.35)
                            * dark_side
                            * (0.50 * params_ref.hi_k.min(1.4)).min(0.58);
                        r *= 1.0 - dark_rim;
                        g *= 1.0 - dark_rim;
                        b *= 1.0 - dark_rim;

                        let lum = clamp01(r * 0.299 + g * 0.587 + b * 0.114);
                        let rim_aa = 0.32 + 0.68 * combined.spec_aa;

                        // Razor-sharp specular highlight crescent (Blinn-Phong)
                        let ndh = clamp01(nx * hx + ny * hy + nz * hz);
                        let d2 = ndh * ndh;
                        let d4 = d2 * d2;
                        let d8 = d4 * d4;
                        let d16 = d8 * d8;
                        let d48 = d16 * d16 * d16;
                        let spec = (d48 * 1.15 * combined.spec_aa + d16 * 0.09 * rim_aa)
                            * params_ref.hi_k
                            * (1.0 - 0.38 * lum);

                        // Internal opposite-side caustic crescent
                        let caustic = combined.rim_band
                            * opp
                            * opp
                            * 0.44
                            * rim_aa
                            * params_ref.hi_k
                            * (0.35 + 0.65 * lum);

                        // Grazing Fresnel edge highlight
                        let fres = (1.0 - nz) * (1.0 - nz);
                        let fres_lit = combined.rim_band
                            * (clamp01(lit_dot) * 0.28 + fres * 0.34)
                            * rim_aa
                            * params_ref.hi_k
                            * (1.0 - 0.32 * lum);

                        let add = (spec + caustic + fres_lit) * a;
                        r += add * 0.98;
                        g += add * 0.99;
                        b += add;
                    }

                    if combined.alpha < 1.0 {
                        let (mut br, mut bg_g, mut bb, mut ba) = (orr, org, orb, ora);
                        if let Some(bbuf) = blur_ref {
                            let fog = params_ref.bg_blur * (1.0 - wipe * 0.92);
                            br += (bbuf[so] - br) * fog;
                            bg_g += (bbuf[so + 1] - bg_g) * fog;
                            bb += (bbuf[so + 2] - bb) * fog;
                            ba += (bbuf[so + 3] - ba) * fog;
                        }
                        if sh_k > 0.001 {
                            br *= 1.0 - sh_k;
                            bg_g *= 1.0 - sh_k;
                            bb *= 1.0 - sh_k;
                        }
                        r = br + (r - br) * combined.alpha;
                        g = bg_g + (g - bg_g) * combined.alpha;
                        b = bb + (b - bb) * combined.alpha;
                        a = ba + (a - ba) * combined.alpha;
                    }
                }

                if params_ref.mix < 1.0 {
                    r = orr + (r - orr) * params_ref.mix;
                    g = org + (g - org) * params_ref.mix;
                    b = orb + (b - orb) * params_ref.mix;
                    a = ora + (a - ora) * params_ref.mix;
                }

                if a >= 0.0 {
                    r = r.clamp(0.0, a);
                    g = g.clamp(0.0, a);
                    b = b.clamp(0.0, a);
                } else {
                    r = r.max(0.0);
                    g = g.max(0.0);
                    b = b.max(0.0);
                    a = 0.0;
                }

                slice[o] = r;
                slice[o + 1] = g;
                slice[o + 2] = b;
                slice[o + 3] = a;
            }
        }
    };

    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(h)
        .max(1);
    let total_px_floats = w * h * 4;
    if threads <= 1 || h < 64 {
        shade_rows(0, &mut px[..total_px_floats]);
    } else {
        let rows_per = h.div_ceil(threads);
        thread::scope(|scope| {
            for (ci, chunk) in px[..total_px_floats].chunks_mut(rows_per * w * 4).enumerate() {
                let start_y = ci * rows_per;
                scope.spawn(move || shade_rows(start_y, chunk));
            }
        });
    }

    Ok(())
}

// ---------------------------------------------------------------- Tests

#[cfg(test)]
mod tests {
    use super::*;

    struct NoLayers;
    impl Layers for NoLayers {
        fn layer_image(
            &mut self,
            _: &str,
            _: i64,
            _: f64,
            _: usize,
            _: usize,
        ) -> Option<(usize, usize, Vec<f32>)> {
            None
        }
    }

    fn make_grid(w: usize, h: usize) -> Vec<f32> {
        let mut buf = vec![0.0f32; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let o = (y * w + x) * 4;
                let line = (x % 16 == 0) || (y % 16 == 0);
                let v = if line {
                    0.92
                } else {
                    0.16 + 0.35 * (y as f32 / h as f32)
                };
                buf[o] = v;
                buf[o + 1] = v * 0.95;
                buf[o + 2] = (v * 1.1).min(1.0);
                buf[o + 3] = 1.0;
            }
        }
        buf
    }

    fn default_flat() -> Vec<f64> {
        let mut flat = vec![0.0; 30];
        flat[I_BIG_DENSITY] = 55.0;
        flat[I_BIG_SIZE] = 55.0;
        flat[I_BIG_PHASE] = 0.0;
        flat[I_BIG_DISP] = 100.0;
        flat[I_SMALL_DENSITY] = 65.0;
        flat[I_SMALL_SIZE] = 50.0;
        flat[I_SMALL_PHASE] = 0.0;
        flat[I_SMALL_DISP] = 100.0;
        flat[I_STREAK_DENSITY] = 55.0;
        flat[I_STREAK_SIZE] = 55.0;
        flat[I_STREAK_PHASE] = 0.0;
        flat[I_STREAK_DISP] = 100.0;
        flat[I_FLOW_SPEED] = 60.0;
        flat[I_IRREGULARITY] = 70.0;
        flat[I_DISPLACEMENT] = 100.0;
        flat[I_DISPERSION] = 22.0;
        flat[I_HIGHLIGHT] = 85.0;
        flat[I_LIGHT_ANGLE] = 120.0;
        flat[I_BG_BLUR] = 18.0;
        flat[I_CUSTOM_MODE] = 2.0;
        flat[I_CUSTOM_LAYER] = -1.0;
        flat[I_CUSTOM_CHANNEL] = 0.0;
        flat[I_CUSTOM_INVERT] = 0.0;
        flat[I_CUSTOM_THRESHOLD] = 18.0;
        flat[I_CUSTOM_BEVEL] = 16.0;
        flat[I_CUSTOM_DISP] = 100.0;
        flat[I_SEED] = 0.0;
        flat[I_SAMPLING] = 0.0;
        flat[I_EDGE_MODE] = 0.0;
        flat[I_MIX] = 100.0;
        flat
    }

    #[test]
    fn manifest_version_order_and_unique_ids() {
        let m = manifest();
        assert_eq!(m["version"].as_str(), Some("6.0.0"));
        let params = m["params"].as_array().unwrap();
        assert_eq!(params.len(), 30);
        let expected: [(usize, &str, &str); 30] = [
            (I_BIG_DENSITY, "big_density", "大雨滴"),
            (I_BIG_SIZE, "big_size", "大雨滴"),
            (I_BIG_PHASE, "big_phase", "大雨滴"),
            (I_BIG_DISP, "big_disp", "大雨滴"),
            (I_SMALL_DENSITY, "small_density", "小雨滴"),
            (I_SMALL_SIZE, "small_size", "小雨滴"),
            (I_SMALL_PHASE, "small_phase", "小雨滴"),
            (I_SMALL_DISP, "small_disp", "小雨滴"),
            (I_STREAK_DENSITY, "streak_density", "长条雨滴"),
            (I_STREAK_SIZE, "streak_size", "长条雨滴"),
            (I_STREAK_PHASE, "streak_phase", "长条雨滴"),
            (I_STREAK_DISP, "streak_disp", "长条雨滴"),
            (I_FLOW_SPEED, "flow_speed", "流动与光学"),
            (I_IRREGULARITY, "irregularity", "流动与光学"),
            (I_DISPLACEMENT, "displacement", "流动与光学"),
            (I_DISPERSION, "dispersion", "流动与光学"),
            (I_HIGHLIGHT, "highlight", "流动与光学"),
            (I_LIGHT_ANGLE, "light_angle", "流动与光学"),
            (I_BG_BLUR, "bg_blur", "流动与光学"),
            (I_CUSTOM_MODE, "custom_mode", "自定义贴图"),
            (I_CUSTOM_LAYER, "custom_layer", "自定义贴图"),
            (I_CUSTOM_CHANNEL, "custom_channel", "自定义贴图"),
            (I_CUSTOM_INVERT, "custom_invert", "自定义贴图"),
            (I_CUSTOM_THRESHOLD, "custom_threshold", "自定义贴图"),
            (I_CUSTOM_BEVEL, "custom_bevel", "自定义贴图"),
            (I_CUSTOM_DISP, "custom_disp", "自定义贴图"),
            (I_SEED, "seed", "输出"),
            (I_SAMPLING, "sampling", "输出"),
            (I_EDGE_MODE, "edge_mode", "输出"),
            (I_MIX, "mix", "输出"),
        ];
        let mut seen = std::collections::HashSet::new();
        for (i, id, grp) in expected {
            assert_eq!(params[i]["id"].as_str(), Some(id));
            assert_eq!(params[i]["group"].as_str(), Some(grp));
            assert!(seen.insert(id));
        }
        assert_eq!(params.last().unwrap()["id"].as_str(), Some("mix"));
    }

    #[test]
    fn coalescence_conserves_volume_exactly() {
        let mut flat = default_flat();
        flat[I_BIG_DENSITY] = 0.0;
        flat[I_SMALL_DENSITY] = 0.0;
        flat[I_STREAK_DENSITY] = 0.0;
        let p = Params::parse(&flat);
        let mut world = SimWorld::new(&p, 16.0 / 9.0);
        world.drops.clear();

        let d1 = world.make_drop(0.50, 0.40, 0.012, 1, false);
        let d2 = world.make_drop(0.51, 0.40, 0.009, 0, false);
        let v_sum = d1.vol + d2.vol;
        let com_x = (d1.x * d1.vol + d2.x * d2.vol) / v_sum;
        world.drops.push(d1);
        world.drops.push(d2);

        let merges = world.resolve_coalescence();
        assert_eq!(merges, 1, "expected two overlapping drops to coalesce");
        assert_eq!(world.drops.len(), 1);
        let merged = &world.drops[0];
        let diff = (merged.vol - v_sum).abs();
        assert!(diff < 1.0e-9, "volume not conserved: {} vs {}", merged.vol, v_sum);
        assert!((merged.x - com_x).abs() < 1.0e-5, "expected volume-weighted COM shift");
        assert!(merged.wobble > 0.1, "expected wobble impulse on coalescence");
    }

    #[test]
    fn determinism_across_scrub_orders() {
        let (w, h) = (320, 180);
        let base = make_grid(w, h);
        let mut flat = default_flat();
        flat[I_SEED] = 7.0;

        // Forward playback to t = 1.2s
        let mut buf_fwd = base.clone();
        for t in [0.0, 0.3, 0.6, 0.9, 1.2] {
            buf_fwd.copy_from_slice(&base);
            render(&mut NoLayers, &mut buf_fwd, w, h, 1.0, t, &flat).unwrap();
        }

        // Scrub backwards past t = 1.2s, then jump back to t = 1.2s
        let mut buf_tmp = base.clone();
        render(&mut NoLayers, &mut buf_tmp, w, h, 1.0, 2.5, &flat).unwrap();
        render(&mut NoLayers, &mut buf_tmp, w, h, 1.0, 0.1, &flat).unwrap();

        let mut buf_jump = base.clone();
        render(&mut NoLayers, &mut buf_jump, w, h, 1.0, 1.2, &flat).unwrap();

        assert_eq!(buf_fwd, buf_jump, "same time + seed must produce bit-exact output regardless of scrub order");
    }

    #[test]
    fn sliding_drops_leave_trail_nodes_and_clear_wetness() {
        let mut flat = default_flat();
        flat[I_BIG_DENSITY] = 40.0;
        flat[I_SMALL_DENSITY] = 60.0;
        flat[I_STREAK_DENSITY] = 80.0;
        flat[I_FLOW_SPEED] = 120.0;
        flat[I_SEED] = 3.0;
        let p = Params::parse(&flat);
        let mut world = SimWorld::new(&p, 16.0 / 9.0);
        world.advance_to(PREWARM_STEPS + 30);

        assert!(!world.trails.is_empty(), "expected sliding drops to deposit TrailNodes");
        let wet_cells = world.wet_grid.iter().filter(|&&v| v > 0.2).count();
        assert!(wet_cells > 15, "expected wetted track cells in wet_grid, got {wet_cells}");
    }

    #[test]
    fn convex_refraction_points_inward_in_drop_eval() {
        let rd = RenderDrop {
            x_px: 64.0,
            y_px: 64.0,
            rx: 20.0,
            ry: 20.0,
            inv_rx: 1.0 / 20.0,
            inv_ry: 1.0 / 20.0,
            r_px: 20.0,
            lobes: [0.0; 4],
            phase: 0.0,
            wobble: 0.0,
            disp_mul: 1.0,
            sag: 0.0,
        };
        // Right side of drop: ux > 0, inward convex lens refraction dx = -nx * disp < 0
        let (u_r, ux_r, uy_r, _, _, _) = eval_drop_at(&rd, 76.0, 64.0, 0.0);
        assert!(u_r < 1.0 && ux_r > 0.5 && uy_r.abs() < 0.01);
        let dx_r = -ux_r * u_r * 1.65 * rd.r_px;
        assert!(dx_r < -1.0, "expected inward convex dx < 0 on right side, got {dx_r}");

        // Bottom side: uy > 0, inward convex lens refraction dy < 0
        let (u_b, _, uy_b, _, _, _) = eval_drop_at(&rd, 64.0, 76.0, 0.0);
        assert!(u_b < 1.0 && uy_b > 0.5);
        let dy_b = -uy_b * u_b * 1.65 * rd.r_px;
        assert!(dy_b < -1.0, "expected inward convex dy < 0 on bottom side, got {dy_b}");
    }

    #[test]
    fn mix_zero_is_identity() {
        let (w, h) = (64, 64);
        let base = make_grid(w, h);
        let mut buf = base.clone();
        let mut flat = default_flat();
        flat[I_BIG_DENSITY] = 80.0;
        flat[I_MIX] = 0.0;
        flat[I_IRREGULARITY] = 85.0;
        render(&mut NoLayers, &mut buf, w, h, 1.0, 0.0, &flat).unwrap();
        assert_eq!(buf, base);
    }

    #[test]
    fn zero_nan_inf_at_parameter_extremes() {
        let (w, h) = (256, 144);
        let base = make_grid(w, h);

        let mut lo = vec![0.0; 30];
        lo[I_CUSTOM_MODE] = 2.0;
        lo[I_CUSTOM_LAYER] = -1.0;
        lo[I_BIG_SIZE] = 10.0;
        lo[I_SMALL_SIZE] = 10.0;
        lo[I_STREAK_SIZE] = 10.0;
        lo[I_CUSTOM_BEVEL] = 1.0;
        lo[I_MIX] = 100.0;

        let mut hi = vec![0.0; 30];
        hi[I_CUSTOM_MODE] = 2.0;
        hi[I_CUSTOM_LAYER] = -1.0;
        hi[I_BIG_DENSITY] = 100.0;
        hi[I_BIG_SIZE] = 200.0;
        hi[I_BIG_DISP] = 300.0;
        hi[I_SMALL_DENSITY] = 100.0;
        hi[I_SMALL_SIZE] = 200.0;
        hi[I_SMALL_DISP] = 300.0;
        hi[I_STREAK_DENSITY] = 100.0;
        hi[I_STREAK_SIZE] = 200.0;
        hi[I_STREAK_DISP] = 300.0;
        hi[I_FLOW_SPEED] = 300.0;
        hi[I_IRREGULARITY] = 100.0;
        hi[I_DISPLACEMENT] = 300.0;
        hi[I_DISPERSION] = 100.0;
        hi[I_HIGHLIGHT] = 300.0;
        hi[I_LIGHT_ANGLE] = 360.0;
        hi[I_BG_BLUR] = 100.0;
        hi[I_SEED] = 100.0;
        hi[I_SAMPLING] = 1.0;
        hi[I_EDGE_MODE] = 3.0;
        hi[I_MIX] = 100.0;

        for (name, flat) in [("low", lo), ("high", hi)] {
            let mut buf = base.clone();
            render(&mut NoLayers, &mut buf, w, h, 1.0, 1.0, &flat).unwrap();
            assert!(
                buf.iter().all(|v| v.is_finite()),
                "found NaN/Inf at {name} extreme"
            );
        }
    }

    #[test]
    #[ignore]
    fn bench_1280x720_release() {
        let (w, h) = (1280, 720);
        let base = make_grid(w, h);
        let flat = default_flat();
        // Warmup (includes initial 4s pre-warm)
        let mut warm = base.clone();
        let t0 = std::time::Instant::now();
        render(&mut NoLayers, &mut warm, w, h, 1.0, 0.0, &flat).unwrap();
        let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH_1280x720_COLD_PREWARM: {cold_ms:.2} ms");

        // Sequential forward playback
        let iters = 10;
        let started = std::time::Instant::now();
        for i in 1..=iters {
            let mut buf = base.clone();
            render(&mut NoLayers, &mut buf, w, h, 1.0, i as f64 * (1.0 / 30.0), &flat).unwrap();
        }
        let avg_ms = started.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!("BENCH_1280x720_SEQUENTIAL: {avg_ms:.2} ms/frame");

        // Dense heavy rainfall (100/100/100)
        let mut heavy = default_flat();
        heavy[I_BIG_DENSITY] = 100.0;
        heavy[I_SMALL_DENSITY] = 100.0;
        heavy[I_STREAK_DENSITY] = 100.0;
        let mut warm_h = base.clone();
        let th0 = std::time::Instant::now();
        render(&mut NoLayers, &mut warm_h, w, h, 1.0, 0.0, &heavy).unwrap();
        println!("BENCH_1280x720_DENSITY100_COLD: {:.2} ms", th0.elapsed().as_secs_f64() * 1000.0);
        let started_h = std::time::Instant::now();
        for i in 1..=iters {
            let mut buf = base.clone();
            render(&mut NoLayers, &mut buf, w, h, 1.0, i as f64 * (1.0 / 30.0), &heavy).unwrap();
        }
        let avg_ms_h = started_h.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!("BENCH_1280x720_DENSITY100_SEQ: {avg_ms_h:.2} ms/frame");
    }
}
