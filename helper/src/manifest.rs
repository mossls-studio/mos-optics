// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! EffectCraft API 2 manifest definition and flat-parameter mapping for `mos.optics`.

use crate::engine::{FovOrientation, Params, SampleQuality, WrapMode};

pub const EFFECT_ID: &str = "mos.optics";
pub const EFFECT_VERSION: &str = "1.0.0";

// Flat parameter indices (10 f64 slots across 9 parameters)
pub const I_FOV: usize = 0;
pub const I_REVERSE: usize = 1;
pub const I_FOV_ORIENTATION: usize = 2;
pub const I_CENTER_X: usize = 3;
pub const I_CENTER_Y: usize = 4;
pub const I_OPTIMAL_PIXELS: usize = 5;
pub const I_SCALE: usize = 6;
pub const I_WRAP_MODE: usize = 7;
pub const I_QUALITY: usize = 8;
pub const I_MIX: usize = 9;

#[allow(dead_code)]
pub const FLAT_LEN: usize = 10;

pub fn manifest() -> serde_json::Value {
    serde_json::json!({
        "api": 2,
        "id": EFFECT_ID,
        "name": "mos_光学补偿",
        "category": "MOS 形变",
        "version": EFFECT_VERSION,
        "author": "MOSSLS",
        "description": "光学补偿：基于视场角 (FOV) 的径向桶形/枕形镜头畸变与反向拉伸，支持水平/垂直/对角线基准、最优像素缩放、4 种边缘模式、Catmull-Rom 双三次采样与干湿混合。",
        "params": [
            {"id": "fov", "name": "视场角 (FOV)", "type": "slider", "default": 0.0, "min": 0.0, "max": 180.0, "sliderMin": 0.0, "sliderMax": 175.0, "decimals": 1, "group": "镜头扭曲"},
            {"id": "reverse", "name": "反转镜头扭曲", "type": "checkbox", "default": false, "group": "镜头扭曲"},
            {"id": "fov_orientation", "name": "视场方向", "type": "popup", "options": ["水平 (Horizontal)", "垂直 (Vertical)", "对角线 (Diagonal)"], "default": 0, "group": "镜头扭曲"},
            {"id": "view_center", "name": "视图中心", "type": "point", "default": [0.5, 0.5], "group": "镜头扭曲"},
            {"id": "optimal_pixels", "name": "最优像素", "type": "checkbox", "default": false, "group": "镜头扭曲"},

            {"id": "scale", "name": "缩放 %", "type": "slider", "default": 100.0, "min": 10.0, "max": 400.0, "sliderMin": 50.0, "sliderMax": 200.0, "decimals": 1, "group": "缩放与边缘"},
            {"id": "wrap_mode", "name": "边缘模式", "type": "popup", "options": ["透明边界 (Transparent)", "镜像边缘 (Mirror)", "边缘延展 (Clamp)", "平铺重复 (Repeat)"], "default": 0, "group": "缩放与边缘"},

            {"id": "quality", "name": "采样质量", "type": "popup", "options": ["双三次 Catmull-Rom (Bicubic)", "双线性 (Bilinear)"], "default": 0, "group": "采样与输出"},
            {"id": "mix", "name": "总体混合 %", "type": "slider", "default": 100.0, "min": 0.0, "max": 100.0, "decimals": 1, "group": "采样与输出"}
        ]
    })
}

#[inline]
fn get_f64(flat: &[f64], idx: usize, default: f64) -> f64 {
    flat.get(idx)
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

/// Convert EffectCraft API 2 flattened parameter array into typed `engine::Params`.
///
/// Note: `point` coordinates (`view_center`) arrive in buffer pixels relative to `frame.origin`.
pub fn parse_params(
    flat: &[f64],
    _texts: &[String],
    origin: [f64; 2],
    layer_size: [f64; 2],
    scale: f64,
) -> Params {
    let eff_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let lw = (layer_size[0].max(1.0)) * eff_scale;
    let lh = (layer_size[1].max(1.0)) * eff_scale;
    let default_cx = origin[0] + lw * 0.5;
    let default_cy = origin[1] + lh * 0.5;

    let fov_deg = get_f64(flat, I_FOV, 0.0).clamp(0.0, 180.0) as f32;
    let reverse = get_f64(flat, I_REVERSE, 0.0) >= 0.5;
    let fov_orientation =
        FovOrientation::from_index(get_f64(flat, I_FOV_ORIENTATION, 0.0).round() as i32);
    let center_px = [
        get_f64(flat, I_CENTER_X, default_cx) as f32,
        get_f64(flat, I_CENTER_Y, default_cy) as f32,
    ];
    let optimal_pixels = get_f64(flat, I_OPTIMAL_PIXELS, 0.0) >= 0.5;
    let scale_factor = (get_f64(flat, I_SCALE, 100.0) / 100.0).clamp(0.1, 4.0) as f32;
    let wrap_mode = WrapMode::from_index(get_f64(flat, I_WRAP_MODE, 0.0).round() as i32);
    let quality = SampleQuality::from_index(get_f64(flat, I_QUALITY, 0.0).round() as i32);
    let mix = (get_f64(flat, I_MIX, 100.0) / 100.0).clamp(0.0, 1.0) as f32;

    Params {
        fov_deg,
        reverse,
        fov_orientation,
        center_px,
        layer_size_px: [lw as f32, lh as f32],
        optimal_pixels,
        scale: scale_factor,
        wrap_mode,
        quality,
        mix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_slider_and_popup_bounds_are_valid() {
        let m = manifest();
        assert_eq!(m["api"], 2);
        assert_eq!(m["id"], EFFECT_ID);
        let params = m["params"].as_array().unwrap();
        let mut flat_count = 0usize;
        for p in params {
            match p["type"].as_str().unwrap() {
                "slider" => {
                    let min = p["min"].as_f64().unwrap();
                    let def = p["default"].as_f64().unwrap();
                    let max = p["max"].as_f64().unwrap();
                    assert!(min <= def && def <= max, "invalid slider {}", p["id"]);
                    if let (Some(smin), Some(smax)) = (
                        p.get("sliderMin").and_then(|v| v.as_f64()),
                        p.get("sliderMax").and_then(|v| v.as_f64()),
                    ) {
                        assert!(smin <= smax, "invalid slider range {}", p["id"]);
                    }
                    flat_count += 1;
                }
                "angle" | "checkbox" | "layer" => flat_count += 1,
                "popup" => {
                    let opts = p["options"].as_array().unwrap();
                    let def = p["default"].as_i64().unwrap();
                    assert!(def >= 0 && (def as usize) < opts.len());
                    flat_count += 1;
                }
                "point" => flat_count += 2,
                "point3" => flat_count += 3,
                "color" => flat_count += 4,
                "text" | "hidden" => {}
                other => panic!("unexpected type {other}"),
            }
        }
        assert_eq!(flat_count, FLAT_LEN);
    }

    #[test]
    fn parse_params_maps_all_slots_correctly() {
        let flat = vec![
            110.0, // fov
            1.0,   // reverse
            2.0,   // fov_orientation = Diagonal
            320.0, 240.0, // view_center in buffer px
            1.0,   // optimal_pixels
            125.0, // scale 125%
            1.0,   // wrap_mode = Mirror
            1.0,   // quality = Bilinear
            80.0,  // mix 80%
        ];
        let p = parse_params(&flat, &[], [10.0, 20.0], [1920.0, 1080.0], 0.5);
        assert!((p.fov_deg - 110.0).abs() < 1e-6);
        assert!(p.reverse);
        assert_eq!(p.fov_orientation, FovOrientation::Diagonal);
        assert_eq!(p.center_px, [320.0, 240.0]);
        assert_eq!(p.layer_size_px, [960.0, 540.0]);
        assert!(p.optimal_pixels);
        assert!((p.scale - 1.25).abs() < 1e-6);
        assert_eq!(p.wrap_mode, WrapMode::Mirror);
        assert_eq!(p.quality, SampleQuality::Bilinear);
        assert!((p.mix - 0.8).abs() < 1e-6);
    }
}
