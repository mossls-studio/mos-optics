# mos_光学补偿 / mos_optics

EffectCraft 外部助手效果插件（协议 `Apache-2.0`），归属 `MOS 形变` / `MOS Deform` 分类。

- 效果 ID：`mos.optics`
- 版本：`1.0.0`
- 核心能力：基于视场角（FOV）的径向桶形/枕形镜头畸变与反向拉伸（AE 光学补偿模型），支持水平/垂直/对角线基准、最优像素（中心导数恒为 1）、缩放倍率、4 种边缘模式（Transparent / Mirror / Clamp / Repeat）、Catmull-Rom 双三次与双线性采样及干湿混合（`fov = 0` 或 `mix = 0` 逐位恒等）。

## 目录结构

```
mos_光学补偿/
├── helper/
│   ├── Cargo.toml
│   ├── Cargo.lock
│   └── src/
│       ├── engine.rs       纯 Rust 光学补偿渲染内核（无 serde_json / I/O / lang 依赖）
│       ├── manifest.rs     EffectCraft API 2 清单与 flat 参数映射
│       ├── lang.rs         中英双语本地化（读取 mos-suite.json 与环境变量）
│       ├── i18n.json       参数与分组翻译表
│       └── main.rs         极薄的 Helper 协议壳（v1）
├── tools/
│   └── test_helper.py      协议、双语、几何正确性与 1080p 基准验证脚本
├── tests/
│   └── out/                预览输出目录（已忽略，不入库）
└── dist/                   构建产物（已忽略，不入库）
```

## 参数列表（9 个参数 / 10 个 `flat` 槽位）

| # | id | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| 0 | `fov` | slider | `0.0` | 视场角 (FOV)，`0.0–180.0°`（内部钳位至 `179.5°`） |
| 1 | `reverse` | checkbox | `false` | 反转镜头扭曲（`false`=桶形前向，`true`=枕形反向拉伸） |
| 2 | `fov_orientation` | popup | `0` | 视场方向：`Horizontal` / `Vertical` / `Diagonal` |
| 3–4 | `view_center` | point | `[0.5, 0.5]` | 视图中心（运行时以缓冲区像素传入） |
| 5 | `optimal_pixels` | checkbox | `false` | 最优像素（保持中心区域 1:1 比例） |
| 6 | `scale` | slider | `100.0` | 缩放 %（`10.0–400.0`） |
| 7 | `wrap_mode` | popup | `0` | 边缘模式：`Transparent` / `Mirror` / `Clamp` / `Repeat` |
| 8 | `quality` | popup | `0` | 采样质量：`Bicubic (Catmull-Rom)` / `Bilinear` |
| 9 | `mix` | slider | `100.0` | 总体混合 %（`0.0–100.0`） |

## 构建与测试

```bash
cd helper
cargo test --offline
cargo build --release --offline
cd ..
python3 tools/test_helper.py
```

## 许可证

`Apache-2.0`，详见 [LICENSE](LICENSE)。
