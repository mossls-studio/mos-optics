// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! Pure-Rust FOV-based radial optics compensation rendering engine (`mos.optics`).
//!
//! Decoupled from EffectCraft protocol, JSON serialization, I/O, and localization so
//! it can be embedded directly in future `storytold/craft-extensions` targets.

use std::f32::consts::FRAC_PI_2;
use std::thread;

pub const MAX_FOV_DEG: f32 = 179.5;
const PARALLEL_PIXEL_THRESHOLD: usize = 16_384;
const MAX_THREADS: usize = 16;

/// Reference span used to normalize radial distance for FOV mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FovOrientation {
    /// FOV spans the layer width (`R = width / 2`).
    Horizontal,
    /// FOV spans the layer height (`R = height / 2`).
    Vertical,
    /// FOV spans the layer diagonal (`R = hypot(width, height) / 2`).
    Diagonal,
}

impl FovOrientation {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => FovOrientation::Vertical,
            2 => FovOrientation::Diagonal,
            _ => FovOrientation::Horizontal,
        }
    }
}

/// Boundary sampling behavior when warped coordinates fall outside `[0, width - 1] × [0, height - 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapMode {
    /// Treat out-of-bounds samples as transparent black `(0, 0, 0, 0)`.
    Transparent,
    /// Seamless ping-pong reflection (`0, 1, ..., n-1, n-2, ..., 0`).
    Mirror,
    /// Clamp to the nearest edge pixel.
    Clamp,
    /// Tile periodically modulo frame dimensions.
    Repeat,
}

impl WrapMode {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => WrapMode::Mirror,
            2 => WrapMode::Clamp,
            3 => WrapMode::Repeat,
            _ => WrapMode::Transparent,
        }
    }
}

/// Resampling filter quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleQuality {
    /// 4×4 Catmull-Rom bicubic interpolation with overshoot-safe alpha/RGB clamping.
    Bicubic,
    /// 2×2 bilinear interpolation.
    Bilinear,
}

impl SampleQuality {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => SampleQuality::Bilinear,
            _ => SampleQuality::Bicubic,
        }
    }
}

/// Typed render parameters for a single frame (all spatial quantities in buffer pixels).
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Field of view in degrees (`0.0..=180.0`, clamped internally to `179.5`).
    pub fov_deg: f32,
    /// `false` = forward inward barrel compression; `true` = reverse outward expansion (AE standard).
    pub reverse: bool,
    /// Axis defining the normalized reference radius `R`.
    pub fov_orientation: FovOrientation,
    /// Optical view center in buffer pixel coordinates.
    pub center_px: [f32; 2],
    /// Scaled layer dimensions `[width, height]` in buffer pixels.
    pub layer_size_px: [f32; 2],
    /// When `false` (default, AE standard), preserves unit derivative at center (`du_src / du |_{u=0} = 1`).
    /// When `true`, pins the boundary `u = 1.0 -> 1.0`.
    pub optimal_pixels: bool,
    /// Scale multiplier (`0.1..=4.0`, default `1.0`). Values `> 1.0` zoom in.
    pub scale: f32,
    /// Out-of-bounds edge sampling mode.
    pub wrap_mode: WrapMode,
    /// Resampling kernel quality.
    pub quality: SampleQuality,
    /// Dry/wet blend fraction in `[0.0, 1.0]` (`0.0` = bit-exact identity).
    pub mix: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            fov_deg: 0.0,
            reverse: false,
            fov_orientation: FovOrientation::Horizontal,
            center_px: [0.0, 0.0],
            layer_size_px: [1920.0, 1080.0],
            optimal_pixels: false,
            scale: 1.0,
            wrap_mode: WrapMode::Transparent,
            quality: SampleQuality::Bicubic,
            mix: 1.0,
        }
    }
}

/// Compute the reference half-span `R` in buffer pixels for the selected orientation.
#[inline]
pub fn reference_radius(layer_size_px: [f32; 2], orientation: FovOrientation) -> f32 {
    let lw = layer_size_px[0].max(1.0);
    let lh = layer_size_px[1].max(1.0);
    match orientation {
        FovOrientation::Horizontal => (lw * 0.5).max(1.0),
        FovOrientation::Vertical => (lh * 0.5).max(1.0),
        FovOrientation::Diagonal => (0.5 * lw.hypot(lh)).max(1.0),
    }
}

/// Precomputed constants shared across all pixels of a frame.
#[derive(Clone, Copy, Debug)]
struct FrameLut {
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    inv_scale: f32,
    inv_ref_r: f32,
    half_fov: f32,
    tan_half_fov: f32,
    reverse: bool,
    optimal_pixels: bool,
    apply_fov: bool,
    wrap_mode: WrapMode,
    quality: SampleQuality,
    mix: f32,
}

impl FrameLut {
    fn new(w: usize, h: usize, p: &Params) -> Self {
        let fov = p.fov_deg.clamp(0.0, MAX_FOV_DEG);
        let half_fov = fov.to_radians() * 0.5;
        let scale = if p.scale.is_finite() && p.scale > 0.0 {
            p.scale.clamp(0.1, 4.0)
        } else {
            1.0
        };
        let ref_r = reference_radius(p.layer_size_px, p.fov_orientation);
        Self {
            w,
            h,
            cx: p.center_px[0],
            cy: p.center_px[1],
            inv_scale: 1.0 / scale,
            inv_ref_r: 1.0 / ref_r,
            half_fov,
            tan_half_fov: half_fov.tan(),
            reverse: p.reverse,
            optimal_pixels: p.optimal_pixels,
            apply_fov: fov > 1e-4,
            wrap_mode: p.wrap_mode,
            quality: p.quality,
            mix: p.mix.clamp(0.0, 1.0),
        }
    }
}

/// Map normalized output radius `u` to normalized source radius `u_src`.
/// Returns `None` when the ray falls past the 90° hemisphere horizon in `Transparent` mode.
#[inline]
fn map_radius(u: f32, lut: &FrameLut) -> Option<f32> {
    if !lut.apply_fov || u <= 1e-6 {
        return Some(u);
    }
    let half_fov = lut.half_fov;
    let k = lut.tan_half_fov;
    if lut.reverse {
        // Reverse lens distortion (AE standard): outward expansion everywhere when optimal_pixels is false.
        let atan_val = (u * k).atan();
        let u_src = if lut.optimal_pixels {
            atan_val / half_fov
        } else {
            atan_val / k
        };
        Some(u_src)
    } else {
        // Forward lens distortion: inward barrel compression (exact inverse of reverse).
        let mut angle = if lut.optimal_pixels {
            u * half_fov
        } else {
            u * k
        };
        let limit = FRAC_PI_2 - 1e-4;
        if angle >= limit {
            if lut.wrap_mode == WrapMode::Transparent {
                return None;
            }
            angle = limit;
        }
        Some(angle.tan() / k)
    }
}

#[inline]
fn fold_mirror(i: i32, len: i32) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * len - 2;
    let m = i.rem_euclid(period);
    if m < len {
        m as usize
    } else {
        (period - m) as usize
    }
}

#[inline]
fn resolve_coord(i: i32, len: usize, wrap: WrapMode) -> Option<usize> {
    let li = len as i32;
    if i >= 0 && i < li {
        return Some(i as usize);
    }
    match wrap {
        WrapMode::Transparent => None,
        WrapMode::Clamp => Some(i.clamp(0, li - 1) as usize),
        WrapMode::Repeat => Some(i.rem_euclid(li) as usize),
        WrapMode::Mirror => Some(fold_mirror(i, li)),
    }
}

#[inline]
fn fetch_pixel(src: &[f32], w: usize, h: usize, x: i32, y: i32, wrap: WrapMode) -> [f32; 4] {
    let (Some(ix), Some(iy)) = (resolve_coord(x, w, wrap), resolve_coord(y, h, wrap)) else {
        return [0.0, 0.0, 0.0, 0.0];
    };
    let off = (iy * w + ix) * 4;
    [src[off], src[off + 1], src[off + 2], src[off + 3]]
}

#[inline]
fn sample_bilinear(src: &[f32], w: usize, h: usize, sx: f32, sy: f32, wrap: WrapMode) -> [f32; 4] {
    let x0f = sx.floor();
    let y0f = sy.floor();
    let tx = sx - x0f;
    let ty = sy - y0f;
    let x0 = x0f as i32;
    let y0 = y0f as i32;

    let p00 = fetch_pixel(src, w, h, x0, y0, wrap);
    let p10 = fetch_pixel(src, w, h, x0 + 1, y0, wrap);
    let p01 = fetch_pixel(src, w, h, x0, y0 + 1, wrap);
    let p11 = fetch_pixel(src, w, h, x0 + 1, y0 + 1, wrap);

    let itx = 1.0 - tx;
    let ity = 1.0 - ty;
    let w00 = itx * ity;
    let w10 = tx * ity;
    let w01 = itx * ty;
    let w11 = tx * ty;

    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let v = p00[c] * w00 + p10[c] * w10 + p01[c] * w01 + p11[c] * w11;
        out[c] = if v.is_finite() { v } else { 0.0 };
    }
    out[3] = out[3].clamp(0.0, 1.0);
    out[0] = out[0].max(0.0);
    out[1] = out[1].max(0.0);
    out[2] = out[2].max(0.0);
    out
}

#[inline]
fn catmull_rom_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t + t2 - 0.5 * t3,
        1.0 - 2.5 * t2 + 1.5 * t3,
        0.5 * t + 2.0 * t2 - 1.5 * t3,
        -0.5 * t2 + 0.5 * t3,
    ]
}

#[inline]
fn sample_bicubic(src: &[f32], w: usize, h: usize, sx: f32, sy: f32, wrap: WrapMode) -> [f32; 4] {
    let x0f = sx.floor();
    let y0f = sy.floor();
    let tx = sx - x0f;
    let ty = sy - y0f;
    let x0 = x0f as i32;
    let y0 = y0f as i32;

    let wx = catmull_rom_weights(tx);
    let wy = catmull_rom_weights(ty);

    let mut acc = [0.0f32; 4];
    for j in 0..4 {
        let py = y0 + (j as i32 - 1);
        let wy_j = wy[j];
        let mut row = [0.0f32; 4];
        for i in 0..4 {
            let px = x0 + (i as i32 - 1);
            let p = fetch_pixel(src, w, h, px, py, wrap);
            let wx_i = wx[i];
            row[0] += p[0] * wx_i;
            row[1] += p[1] * wx_i;
            row[2] += p[2] * wx_i;
            row[3] += p[3] * wx_i;
        }
        acc[0] += row[0] * wy_j;
        acc[1] += row[1] * wy_j;
        acc[2] += row[2] * wy_j;
        acc[3] += row[3] * wy_j;
    }

    for v in &mut acc {
        if !v.is_finite() {
            *v = 0.0;
        }
    }
    // Keep premultiplied RGBA valid and free of negative Catmull-Rom overshoot fringes.
    acc[3] = acc[3].clamp(0.0, 1.0);
    acc[0] = acc[0].max(0.0);
    acc[1] = acc[1].max(0.0);
    acc[2] = acc[2].max(0.0);
    acc
}

fn render_rows(src: &[f32], dst: &mut [f32], y_start: usize, lut: &FrameLut) {
    let w = lut.w;
    let h = lut.h;
    let row_stride = w * 4;
    let num_rows = dst.len() / row_stride;
    let mix = lut.mix;
    let inv_mix = 1.0 - mix;
    let full_wet = mix >= 1.0 - 1e-6;

    for ry in 0..num_rows {
        let y = y_start + ry;
        let dy = ((y as f32 + 0.5) - lut.cy) * lut.inv_scale;
        let dy2 = dy * dy;
        let row_dst = &mut dst[ry * row_stride..(ry + 1) * row_stride];
        let row_orig_off = y * row_stride;

        for x in 0..w {
            let dx = ((x as f32 + 0.5) - lut.cx) * lut.inv_scale;
            let r = (dx * dx + dy2).sqrt();

            let warped = if r <= 1e-6 {
                let sx = lut.cx - 0.5;
                let sy = lut.cy - 0.5;
                match lut.quality {
                    SampleQuality::Bicubic => sample_bicubic(src, w, h, sx, sy, lut.wrap_mode),
                    SampleQuality::Bilinear => sample_bilinear(src, w, h, sx, sy, lut.wrap_mode),
                }
            } else {
                let u = r * lut.inv_ref_r;
                match map_radius(u, lut) {
                    None => [0.0, 0.0, 0.0, 0.0],
                    Some(u_src) => {
                        let ratio = u_src / u;
                        let sx = lut.cx + dx * ratio - 0.5;
                        let sy = lut.cy + dy * ratio - 0.5;
                        match lut.quality {
                            SampleQuality::Bicubic => {
                                sample_bicubic(src, w, h, sx, sy, lut.wrap_mode)
                            }
                            SampleQuality::Bilinear => {
                                sample_bilinear(src, w, h, sx, sy, lut.wrap_mode)
                            }
                        }
                    }
                }
            };

            let out_i = x * 4;
            if full_wet {
                row_dst[out_i] = warped[0];
                row_dst[out_i + 1] = warped[1];
                row_dst[out_i + 2] = warped[2];
                row_dst[out_i + 3] = warped[3];
            } else {
                let orig_i = row_orig_off + out_i;
                row_dst[out_i] = src[orig_i] * inv_mix + warped[0] * mix;
                row_dst[out_i + 1] = src[orig_i + 1] * inv_mix + warped[1] * mix;
                row_dst[out_i + 2] = src[orig_i + 2] * inv_mix + warped[2] * mix;
                row_dst[out_i + 3] = (src[orig_i + 3] * inv_mix + warped[3] * mix).clamp(0.0, 1.0);
            }
        }
    }
}

/// Apply FOV-based radial optics compensation in-place on a premultiplied RGBA `f32` buffer.
pub fn render(px: &mut [f32], w: usize, h: usize, params: &Params) -> Result<(), String> {
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "frame dimensions overflow usize".to_string())?;
    if px.len() < expected {
        return Err(format!(
            "buffer too small: got {} floats, expected {expected}",
            px.len()
        ));
    }
    if w == 0 || h == 0 {
        return Ok(());
    }

    let mix = params.mix.clamp(0.0, 1.0);
    let fov = params.fov_deg.clamp(0.0, MAX_FOV_DEG);
    let scale = if params.scale.is_finite() && params.scale > 0.0 {
        params.scale.clamp(0.1, 4.0)
    } else {
        1.0
    };
    // Fast bit-exact identity path.
    if mix <= 0.0 || (fov <= 1e-4 && (scale - 1.0).abs() <= 1e-6) {
        return Ok(());
    }

    let lut = FrameLut::new(w, h, params);
    let src = px[..expected].to_vec();
    let dst = &mut px[..expected];
    let total_pixels = w * h;

    if total_pixels < PARALLEL_PIXEL_THRESHOLD || h < 2 {
        render_rows(&src, dst, 0, &lut);
        return Ok(());
    }

    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(MAX_THREADS)
        .min(h);
    if threads <= 1 {
        render_rows(&src, dst, 0, &lut);
        return Ok(());
    }

    let row_stride = w * 4;
    let rows_per_chunk = h.div_ceil(threads);
    let chunk_floats = rows_per_chunk * row_stride;

    thread::scope(|s| {
        for (idx, chunk) in dst.chunks_mut(chunk_floats).enumerate() {
            let y_start = idx * rows_per_chunk;
            let src_ref = src.as_slice();
            let lut_copy = lut;
            s.spawn(move || {
                render_rows(src_ref, chunk, y_start, &lut_copy);
            });
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pattern(w: usize, h: usize) -> Vec<f32> {
        let mut buf = vec![0.0f32; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let off = (y * w + x) * 4;
                let fx = (x as f32 + 0.5) / w as f32;
                let fy = (y as f32 + 0.5) / h as f32;
                let checker = (((x / 16) + (y / 16)) % 2) as f32;
                buf[off] = (0.15 + 0.7 * fx) * (0.6 + 0.4 * checker);
                buf[off + 1] = (0.15 + 0.7 * fy) * (0.6 + 0.4 * checker);
                buf[off + 2] = 0.2 + 0.6 * checker;
                buf[off + 3] = 1.0;
            }
        }
        buf
    }

    #[test]
    fn identity_at_zero_fov_and_zero_mix() {
        let w = 64;
        let h = 48;
        let orig = make_pattern(w, h);

        let mut buf = orig.clone();
        let p_zero_fov = Params {
            fov_deg: 0.0,
            center_px: [w as f32 * 0.5, h as f32 * 0.5],
            layer_size_px: [w as f32, h as f32],
            scale: 1.0,
            mix: 1.0,
            ..Params::default()
        };
        render(&mut buf, w, h, &p_zero_fov).unwrap();
        assert_eq!(buf, orig, "fov=0 must be bit-exact identity");

        let mut buf2 = orig.clone();
        let p_zero_mix = Params {
            fov_deg: 110.0,
            reverse: true,
            center_px: [w as f32 * 0.5, h as f32 * 0.5],
            layer_size_px: [w as f32, h as f32],
            mix: 0.0,
            ..Params::default()
        };
        render(&mut buf2, w, h, &p_zero_mix).unwrap();
        assert_eq!(buf2, orig, "mix=0 must be bit-exact identity");
    }

    #[test]
    fn forward_and_reverse_radius_directions_and_roundtrip() {
        let lut_fwd = FrameLut::new(
            200,
            100,
            &Params {
                fov_deg: 90.0,
                reverse: false,
                optimal_pixels: false,
                center_px: [100.0, 50.0],
                layer_size_px: [200.0, 100.0],
                ..Params::default()
            },
        );
        let lut_rev = FrameLut::new(
            200,
            100,
            &Params {
                fov_deg: 90.0,
                reverse: true,
                optimal_pixels: false,
                center_px: [100.0, 50.0],
                layer_size_px: [200.0, 100.0],
                ..Params::default()
            },
        );

        let u = 0.5;
        let uf = map_radius(u, &lut_fwd).unwrap();
        let ur = map_radius(u, &lut_rev).unwrap();
        let ur1 = map_radius(1.0, &lut_rev).unwrap();
        // Forward barrel compresses inward (samples farther from center).
        assert!(uf > u, "expected forward u_src ({uf}) > u ({u})");
        // Reverse expands outward everywhere (samples closer to center, zero inward sucking).
        assert!(ur < u, "expected reverse u_src ({ur}) < u ({u})");
        assert!(ur1 < 1.0, "expected reverse u_src(1.0) ({ur1}) < 1.0");
        // Exact analytical inverse.
        let back = map_radius(uf, &lut_rev).unwrap();
        assert!((back - u).abs() < 1e-5, "analytical inverse mismatch: {back} vs {u}");

        // Image-space round-trip at moderate FOV (60°).
        let w = 128;
        let h = 96;
        let orig = make_pattern(w, h);
        let mut buf = orig.clone();
        let base = Params {
            fov_deg: 60.0,
            center_px: [w as f32 * 0.5, h as f32 * 0.5],
            layer_size_px: [w as f32, h as f32],
            wrap_mode: WrapMode::Clamp,
            quality: SampleQuality::Bilinear,
            ..Params::default()
        };
        render(&mut buf, w, h, &Params { reverse: false, ..base }).unwrap();
        render(&mut buf, w, h, &Params { reverse: true, ..base }).unwrap();

        let mut mae = 0.0f64;
        let mut count = 0usize;
        for y in 20..(h - 20) {
            for x in 24..(w - 24) {
                let off = (y * w + x) * 4;
                for c in 0..3 {
                    mae += (buf[off + c] - orig[off + c]).abs() as f64;
                    count += 1;
                }
            }
        }
        mae /= count as f64;
        assert!(mae < 0.06, "round-trip interior MAE too high: {mae}");
    }

    #[test]
    fn default_has_unit_center_derivative_and_optimal_pixels_pins_edge() {
        let eps = 1e-3f32;
        for reverse in [false, true] {
            let lut_default = FrameLut::new(
                100,
                100,
                &Params {
                    fov_deg: 90.0,
                    reverse,
                    optimal_pixels: false,
                    center_px: [50.0, 50.0],
                    layer_size_px: [100.0, 100.0],
                    ..Params::default()
                },
            );
            let deriv = map_radius(eps, &lut_default).unwrap() / eps;
            assert!(
                (deriv - 1.0).abs() < 1e-3,
                "reverse={reverse} default center derivative={deriv}"
            );

            let lut_pinned = FrameLut::new(
                100,
                100,
                &Params {
                    fov_deg: 90.0,
                    reverse,
                    optimal_pixels: true,
                    center_px: [50.0, 50.0],
                    layer_size_px: [100.0, 100.0],
                    ..Params::default()
                },
            );
            let edge = map_radius(1.0, &lut_pinned).unwrap();
            assert!(
                (edge - 1.0).abs() < 1e-5,
                "reverse={reverse} optimal_pixels edge={edge}"
            );
        }
    }

    #[test]
    fn all_modes_and_extremes_are_finite_and_valid() {
        for (w, h) in [(1usize, 1usize), (33, 25)] {
            let orig = make_pattern(w, h);
            for wrap_mode in [
                WrapMode::Transparent,
                WrapMode::Mirror,
                WrapMode::Clamp,
                WrapMode::Repeat,
            ] {
                for quality in [SampleQuality::Bicubic, SampleQuality::Bilinear] {
                    for reverse in [false, true] {
                        for orientation in [
                            FovOrientation::Horizontal,
                            FovOrientation::Vertical,
                            FovOrientation::Diagonal,
                        ] {
                            let mut buf = orig.clone();
                            let p = Params {
                                fov_deg: 180.0,
                                reverse,
                                fov_orientation: orientation,
                                center_px: [w as f32 * 0.5, h as f32 * 0.5],
                                layer_size_px: [w as f32, h as f32],
                                optimal_pixels: false,
                                scale: 1.0,
                                wrap_mode,
                                quality,
                                mix: 1.0,
                            };
                            render(&mut buf, w, h, &p).unwrap();
                            for (i, &v) in buf.iter().enumerate() {
                                assert!(v.is_finite(), "non-finite value at {i}");
                                assert!(v >= 0.0, "negative value {v} at {i}");
                                if i % 4 == 3 {
                                    assert!(v <= 1.0, "alpha out of range {v} at {i}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
