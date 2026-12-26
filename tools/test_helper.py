#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (C) 2026 MOSSLS
"""Verification harness for effectcraft-helper-mos-optics (mos.optics)."""

import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

MAGIC = "@ec-helper "
EFFECT_ID = "mos.optics"
CLI_BIN = Path("/run/media/koggua/43B58C294509EAD9/ruanjian/EffectCraft/effectcraft-cli")
REPO_ROOT = Path(__file__).resolve().parent.parent
HELPER_BIN = REPO_ROOT / "helper" / "target" / "release" / "effectcraft-helper-mos-optics"
OUT_DIR = REPO_ROOT / "tests" / "out"

# Flat parameter indices (10 f64 values)
I_FOV = 0
I_REVERSE = 1
I_FOV_ORIENTATION = 2
I_CENTER_X = 3
I_CENTER_Y = 4
I_OPTIMAL_PIXELS = 5
I_SCALE = 6
I_WRAP_MODE = 7
I_QUALITY = 8
I_MIX = 9


def write_png(path: Path, width: int, height: int, rgba_f32: list[float]) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = bytearray()
    for y in range(height):
        raw.append(0)
        row_off = y * width * 4
        for x in range(width):
            i = row_off + x * 4
            r, g, b, a = rgba_f32[i], rgba_f32[i + 1], rgba_f32[i + 2], rgba_f32[i + 3]
            a_c = max(0.0, min(1.0, a))
            if a_c > 1e-6:
                ur = max(0.0, min(1.0, r / a_c))
                ug = max(0.0, min(1.0, g / a_c))
                ub = max(0.0, min(1.0, b / a_c))
            else:
                ur = ug = ub = 0.0
            raw.extend((
                int(round(ur * 255.0)),
                int(round(ug * 255.0)),
                int(round(ub * 255.0)),
                int(round(a_c * 255.0)),
            ))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(png)


def make_grid_scene(w: int, h: int) -> list[float]:
    buf = [0.0] * (w * h * 4)
    cell = max(16, min(w, h) // 12)
    cx, cy = w * 0.5, h * 0.5
    min_dim = min(w, h)
    for y in range(h):
        for x in range(w):
            dx = (x + 0.5) - cx
            dy = (y + 0.5) - cy
            r = math.hypot(dx, dy)
            on_grid = (x % cell < 2) or (y % cell < 2)
            on_border = (x < 4) or (x >= w - 4) or (y < 4) or (y >= h - 4)
            on_ring = abs(r / min_dim - 0.30) < 0.012
            off = (y * w + x) * 4
            if on_border:
                buf[off:off + 4] = [0.95, 0.35, 0.25, 1.0]
            elif on_ring:
                buf[off:off + 4] = [0.25, 0.90, 0.95, 1.0]
            elif on_grid:
                buf[off:off + 4] = [0.92, 0.92, 0.95, 1.0]
            else:
                fx = x / max(1, w - 1)
                fy = y / max(1, h - 1)
                buf[off:off + 4] = [0.06 + 0.08 * fx, 0.07 + 0.08 * fy, 0.10, 1.0]
    return buf


def make_flat(w: int, h: int, **overrides) -> list[float]:
    vals = [
        0.0,            # fov
        0.0,            # reverse
        0.0,            # fov_orientation (Horizontal)
        w * 0.5,        # view_center x
        h * 0.5,        # view_center y
        0.0,            # optimal_pixels
        100.0,          # scale %
        0.0,            # wrap_mode (Transparent)
        0.0,            # quality (Bicubic)
        100.0,          # mix %
    ]
    mapping = {
        "fov": I_FOV,
        "reverse": I_REVERSE,
        "fov_orientation": I_FOV_ORIENTATION,
        "cx": I_CENTER_X,
        "cy": I_CENTER_Y,
        "optimal_pixels": I_OPTIMAL_PIXELS,
        "scale": I_SCALE,
        "wrap_mode": I_WRAP_MODE,
        "quality": I_QUALITY,
        "mix": I_MIX,
    }
    for k, v in overrides.items():
        vals[mapping[k]] = float(v)
    return vals


class HelperClient:
    def __init__(self, binary: Path, env_extra: dict[str, str] | None = None):
        env = os.environ.copy()
        if env_extra:
            env.update(env_extra)
        self.tmp = tempfile.NamedTemporaryFile(prefix="mos_optics_", suffix=".frames", delete=False)
        self.frames_path = Path(self.tmp.name)
        self.tmp.close()
        self.proc = subprocess.Popen(
            [str(binary)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )

    def send(self, obj: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def recv(self) -> dict:
        assert self.proc.stdout is not None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"helper exited unexpectedly; stderr={err!r}")
            if line.startswith(MAGIC):
                return json.loads(line[len(MAGIC):])

    def hello(self) -> dict:
        self.send({"op": "hello", "version": 1, "frames": str(self.frames_path)})
        resp = self.recv()
        assert resp["op"] == "hello", resp
        return resp

    def describe(self) -> dict:
        self.send({"op": "describe"})
        resp = self.recv()
        assert resp["op"] == "effects", resp
        assert not resp["errors"], resp["errors"]
        return resp["effects"][0]["manifest"]

    def render(self, w: int, h: int, rgba: list[float], flat: list[float]) -> tuple[list[float], float]:
        raw = struct.pack(f"<{len(rgba)}f", *rgba)
        self.frames_path.write_bytes(raw)
        t0 = time.perf_counter()
        self.send({
            "op": "render",
            "effect": EFFECT_ID,
            "instance": 1,
            "time": 0.0,
            "frame": {"offset": 0, "width": w, "height": h, "origin": [0.0, 0.0], "scale": 1.0},
            "layer_size": [float(w), float(h)],
            "flat": flat,
            "texts": [],
        })
        resp = self.recv()
        dt_ms = (time.perf_counter() - t0) * 1000.0
        assert resp["op"] == "done", resp
        out_bytes = self.frames_path.read_bytes()
        out = list(struct.unpack(f"<{w * h * 4}f", out_bytes))
        return out, dt_ms

    def close(self) -> None:
        try:
            self.send({"op": "shutdown"})
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()
        finally:
            self.frames_path.unlink(missing_ok=True)


def test_localization() -> None:
    for lang, exp_cat, exp_name in [
        ("zh", "MOS 形变", "mos_光学补偿"),
        ("en", "MOS Deform", "mos_optics"),
    ]:
        hc = HelperClient(HELPER_BIN, {"MOS_LANG": lang})
        try:
            h = hc.hello()
            assert h["name"] == exp_name, h
            m = hc.describe()
            assert m["id"] == EFFECT_ID
            assert m["category"] == exp_cat, m["category"]
            assert m["name"] == exp_name, m["name"]
            hc.send({"op": "ping"})
            assert hc.recv()["op"] == "pong"
        finally:
            hc.close()
    print("[ok] protocol & zh/en localization")


def test_render_cases() -> None:
    w, h = 640, 360
    raw_scene = make_grid_scene(w, h)
    # Round-trip through IEEE 754 f32 so identity checks compare exact f32 bit values.
    scene = list(struct.unpack(f"<{len(raw_scene)}f", struct.pack(f"<{len(raw_scene)}f", *raw_scene)))
    hc = HelperClient(HELPER_BIN, {"MOS_LANG": "zh"})
    try:
        hc.hello()
        # 1. Bit-exact identity at fov=0 and mix=0
        out_fov0, _ = hc.render(w, h, scene, make_flat(w, h, fov=0.0))
        assert out_fov0 == scene, "fov=0 must be bit-exact identity"
        out_mix0, _ = hc.render(w, h, scene, make_flat(w, h, fov=120.0, reverse=1.0, mix=0.0))
        assert out_mix0 == scene, "mix=0 must be bit-exact identity"

        # 2. Forward barrel vs Reverse pincushion
        out_fwd, _ = hc.render(w, h, scene, make_flat(w, h, fov=110.0, reverse=0.0, wrap_mode=0.0))
        out_rev, _ = hc.render(w, h, scene, make_flat(w, h, fov=110.0, reverse=1.0, wrap_mode=0.0))
        diff_fwd = sum(abs(a - b) for a, b in zip(out_fwd, scene)) / len(scene)
        diff_rev = sum(abs(a - b) for a, b in zip(out_rev, scene)) / len(scene)
        assert diff_fwd > 0.02, f"forward distortion too subtle: {diff_fwd}"
        assert diff_rev > 0.02, f"reverse distortion too subtle: {diff_rev}"
        # Reverse with Transparent leaves corner transparent? Actually forward barrel at high FOV can exceed 90° or reverse stays inside.
        write_png(OUT_DIR / "grid_input.png", w, h, scene)
        write_png(OUT_DIR / "optics_forward_110.png", w, h, out_fwd)
        write_png(OUT_DIR / "optics_reverse_110.png", w, h, out_rev)

        # 3. Round-trip interior error
        tmp, _ = hc.render(w, h, scene, make_flat(w, h, fov=60.0, reverse=0.0, wrap_mode=2.0, quality=1.0))
        rt, _ = hc.render(w, h, tmp, make_flat(w, h, fov=60.0, reverse=1.0, wrap_mode=2.0, quality=1.0))
        err_sum = 0.0
        cnt = 0
        for y in range(h // 4, 3 * h // 4):
            for x in range(w // 4, 3 * w // 4):
                off = (y * w + x) * 4
                for c in range(3):
                    err_sum += abs(rt[off + c] - scene[off + c])
                    cnt += 1
        mae = err_sum / cnt
        assert mae < 0.08, f"round-trip MAE too high: {mae}"

        # 4. Optimal pixels, orientations, wrap modes, scale, quality
        for orient in (0, 1, 2):
            for wrap in (0, 1, 2, 3):
                out, _ = hc.render(
                    w, h, scene,
                    make_flat(w, h, fov=130.0, reverse=1.0, fov_orientation=orient, wrap_mode=wrap, optimal_pixels=1.0, scale=110.0),
                )
                assert all(math.isfinite(v) for v in out)
        out_rev_opt, _ = hc.render(w, h, scene, make_flat(w, h, fov=140.0, reverse=1.0, optimal_pixels=1.0, wrap_mode=1.0))
        write_png(OUT_DIR / "optics_reverse_140_mirror_opt.png", w, h, out_rev_opt)

        # 5. 1080p benchmark
        bw, bh = 1920, 1080
        big = make_grid_scene(bw, bh)
        _, ms_bicubic = hc.render(bw, bh, big, make_flat(bw, bh, fov=120.0, reverse=1.0, quality=0.0))
        _, ms_bilinear = hc.render(bw, bh, big, make_flat(bw, bh, fov=120.0, reverse=1.0, quality=1.0))
        print(f"[ok] render cases passed (round-trip MAE={mae:.4f}, diff_fwd={diff_fwd:.4f}, diff_rev={diff_rev:.4f})")
        print(f"[ok] 1080p benchmark: bicubic={ms_bicubic:.1f} ms, bilinear={ms_bilinear:.1f} ms")
    finally:
        hc.close()


def test_effectcraft_cli_integration() -> None:
    if not CLI_BIN.exists():
        print("[skip] effectcraft-cli not found")
        return
    # Verify helper registration and plugin presence
    res_h = subprocess.run([str(CLI_BIN), "effect.helpers.list"], capture_output=True, text=True, timeout=30)
    assert res_h.returncode == 0, res_h.stderr
    assert "effectcraft-helper-mos-optics" in res_h.stdout, res_h.stdout

    res_p = subprocess.run([str(CLI_BIN), "effect.plugins.list"], capture_output=True, text=True, timeout=30)
    assert res_p.returncode == 0, res_p.stderr
    assert EFFECT_ID in res_p.stdout, res_p.stdout
    print("[ok] effectcraft-cli helper & plugin registered")


def main() -> int:
    if not HELPER_BIN.exists():
        print(f"error: helper binary missing: {HELPER_BIN}", file=sys.stderr)
        return 1
    test_localization()
    test_render_cases()
    if "--cli" in sys.argv:
        test_effectcraft_cli_integration()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
