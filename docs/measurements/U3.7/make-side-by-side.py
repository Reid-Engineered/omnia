#!/usr/bin/env python3
"""Builds the U3.7 side-by-side images: candidate (top) over mockup (bottom), 1440x900 each.

Usage (repository root, Pillow installed):
    python3 docs/measurements/U3.7/make-side-by-side.py

Reads  docs/measurements/U3.7/<scene>-<theme>-100.png  (candidates, scale 1.0)
and    design/mockups/<scene>-<theme>.png              (mockups),
writes docs/measurements/U3.7/<scene>-<theme>-side-by-side.png.
"""
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "docs/measurements/U3.7"
BAR = 28


def label(canvas: Image.Image, y: int, text: str) -> None:
    draw = ImageDraw.Draw(canvas)
    draw.rectangle([0, y, canvas.width, y + BAR], fill=(255, 214, 10))
    draw.text((10, y + 8), text, fill=(0, 0, 0))


for scene in ("home", "first-boot"):
    for theme in ("graphite", "gray"):
        candidate = Image.open(OUT / f"{scene}-{theme}-100.png").convert("RGB")
        mockup = Image.open(ROOT / f"design/mockups/{scene}-{theme}.png").convert("RGB")
        assert candidate.size == mockup.size == (1440, 900), (candidate.size, mockup.size)
        canvas = Image.new("RGB", (1440, 900 * 2 + BAR * 2), (0, 0, 0))
        label(canvas, 0, f"CANDIDATE {scene}-{theme} at 1.0 (macOS preview, NOT authoritative)")
        canvas.paste(candidate, (0, BAR))
        label(canvas, BAR + 900, f"MOCKUP design/mockups/{scene}-{theme}.png")
        canvas.paste(mockup, (0, BAR * 2 + 900))
        canvas.save(OUT / f"{scene}-{theme}-side-by-side.png", optimize=True)
        print("wrote", scene, theme)
