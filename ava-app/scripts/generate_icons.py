#!/usr/bin/env python3
"""生成 ava-app 桌面端 icon 资产。

流程：
1. 读取源图（默认 scripts/icon-source.png，1024x1024 人像渲染图）
2. 按裁剪框裁出头像区域（默认参数避开右下角水印、聚焦头肩部）
3. 归一化为 1024x1024（非方形时居中再裁），保存中间产物 icon-1024.png
4. 调用 `npm run tauri -- icon` 由 Tauri CLI 生成 src-tauri/icons/ 下全部资产
   （32x32 / 128x128 / 128x128@2x / icon.icns / icon.ico / Square*Logo / StoreLogo 等）

用法（在 ava/ava-app 下执行）：
    python scripts/generate_icons.py
    python scripts/generate_icons.py --source <path> --crop "100,0,880,780"
    python scripts/generate_icons.py --skip-tauri   # 只产出 1024 中间图
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image

SCRIPT_DIR = Path(__file__).resolve().parent
APP_DIR = SCRIPT_DIR.parent  # ava-app 根目录

# 默认裁剪框（针对 1024x1024 源图）：聚焦头肩部，排除右下角"即梦AI"水印
DEFAULT_CROP = "100,0,880,780"


def dechecker(image: Image.Image) -> Image.Image:
    """去除烙印像素的棋盘格背景，转为真实 RGBA 透明。

    源图为 RGB 时"透明背景"只是棋盘格像素。步骤：
    1. 从边框条带聚类出棋盘格双色（浅色低饱和）；
    2. 与双色相近（ tol 内）的像素视为候选背景，从边框泛洪连通；
    3. 背景掩膜外扩 1px 吞掉抗锯齿光晕，输出真 alpha。
    """
    rgb = np.asarray(image.convert("RGB")).astype(np.int16)
    height, width, _ = rgb.shape
    border = np.concatenate([rgb[0], rgb[-1], rgb[:, 0], rgb[:, -1]])

    light = (border.min(axis=1) >= 190) & (border.max(axis=1) - border.min(axis=1) <= 15)
    if light.sum() == 0:
        raise SystemExit("边框未检测到棋盘格浅色像素，无法去背景")
    quantized = (border[light] // 8).astype(np.int64)
    colors, counts = np.unique(quantized, axis=0, return_counts=True)
    top = colors[np.argsort(-counts)[:2]] * 8 + 4  # 两种棋盘格颜色

    is_bg = np.zeros((height, width), bool)
    for color in top:
        is_bg |= np.abs(rgb - color).max(axis=2) <= 8

    seed = np.zeros_like(is_bg)
    seed[0, :] = seed[-1, :] = seed[:, 0] = seed[:, -1] = True
    background = seed & is_bg
    while True:
        grown = background.copy()
        grown[1:, :] |= background[:-1, :]
        grown[:-1, :] |= background[1:, :]
        grown[:, 1:] |= background[:, :-1]
        grown[:, :-1] |= background[:, 1:]
        grown &= is_bg
        if (grown == background).all():
            break
        background = grown

    halo = background.copy()  # 外扩 1px，吞掉边缘抗锯齿光晕
    halo[1:, :] |= background[:-1, :]
    halo[:-1, :] |= background[1:, :]
    halo[:, 1:] |= background[:, :-1]
    halo[:, :-1] |= background[:, 1:]
    halo[1:, 1:] |= background[:-1, :-1]
    halo[1:, :-1] |= background[:-1, 1:]
    halo[:-1, 1:] |= background[1:, :-1]
    halo[:-1, :-1] |= background[1:, 1:]

    alpha = np.where(halo, 0, 255).astype(np.uint8)
    rgba = np.dstack([np.asarray(image.convert("RGB")), alpha])
    return Image.fromarray(rgba)


def parse_crop(spec: str, image_size: tuple[int, int]) -> tuple[int, int, int, int]:
    """把 'L,T,R,B' 解析为合法像素裁剪框，越界自动钳制。"""
    try:
        left, top, right, bottom = (int(v.strip()) for v in spec.split(","))
    except ValueError as exc:
        raise SystemExit(f"无效的裁剪参数 {spec!r}，应为 'L,T,R,B'：{exc}") from exc

    width, height = image_size
    left = max(0, min(left, width - 1))
    top = max(0, min(top, height - 1))
    right = max(left + 1, min(right, width))
    bottom = max(top + 1, min(bottom, height))
    return left, top, right, bottom


def center_square(image: Image.Image) -> Image.Image:
    """非方形时按短边居中裁成方形。"""
    width, height = image.size
    if width == height:
        return image
    side = min(width, height)
    left = (width - side) // 2
    top = (height - side) // 2
    return image.crop((left, top, left + side, top + side))


def build_source_icon(source: Path, crop: str, out: Path, dechecker_enabled: bool) -> None:
    image = Image.open(source)
    image.load()
    if dechecker_enabled:
        image = dechecker(image)
    if image.mode != "RGBA":
        image = image.convert("RGBA")

    box = parse_crop(crop, image.size)
    cropped = image.crop(box)
    cropped = center_square(cropped).resize((1024, 1024), Image.LANCZOS)
    cropped.save(out)
    print(f"[1/2] 源图裁剪完成: {source.name} {image.size} crop={box} -> {out}")


def run_tauri_icon(source_icon: Path) -> None:
    print("[2/2] 调用 Tauri CLI 生成 icons 资产 ...")
    result = subprocess.run(
        ["npm", "run", "tauri", "--", "icon", str(source_icon)],
        cwd=APP_DIR,
        shell=(sys.platform == "win32"),
    )
    if result.returncode != 0:
        raise SystemExit(f"tauri icon 失败，退出码 {result.returncode}")


def main() -> None:
    parser = argparse.ArgumentParser(description="生成 ava-app icon 资产")
    parser.add_argument("--source", type=Path, default=SCRIPT_DIR / "icon-source.png",
                        help="源图路径（默认 scripts/icon-source.png）")
    parser.add_argument("--crop", default=DEFAULT_CROP,
                        help="裁剪框 'L,T,R,B'（像素，默认聚焦头肩部并避开水印）")
    parser.add_argument("--out", type=Path, default=SCRIPT_DIR / "icon-1024.png",
                        help="1024x1024 中间产物路径")
    parser.add_argument("--dechecker", action="store_true",
                        help="去除烙印棋盘格背景，转为真实透明（RGBA）")
    parser.add_argument("--skip-tauri", action="store_true",
                        help="仅生成 1024 中间图，不调用 Tauri CLI")
    args = parser.parse_args()

    if not args.source.exists():
        raise SystemExit(f"源图不存在: {args.source}")

    build_source_icon(args.source, args.crop, args.out, args.dechecker)
    if not args.skip_tauri:
        run_tauri_icon(args.out)
        print("完成：src-tauri/icons/ 已更新")


if __name__ == "__main__":
    main()
