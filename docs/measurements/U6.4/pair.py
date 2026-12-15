"""Side-by-side sheets: study frame (left) | app render (right), half scale, labelled."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw

study, app, out = map(Path, sys.argv[1:4])
out.mkdir(parents=True, exist_ok=True)
names = {1: "details", 2: "symbol", 3: "pins", 4: "model", 5: "review", 6: "exported",
         7: "mapping-issue", 8: "pin-selection", 9: "model-browser",
         10: "collector-conflict", 11: "model-refused"}
for theme in ("gray", "graphite"):
    for n, name in names.items():
        a = Image.open(study / f"{theme}-{n:02}.png").convert("RGB")
        b = Image.open(app / f"{theme}-{n:02}-{name}.png").convert("RGB")
        assert a.size == b.size == (1440, 900), (a.size, b.size)
        w, h, bar, gap = 720, 450, 28, 12
        sheet = Image.new("RGB", (2 * w + gap, h + bar), (255, 255, 255))
        d = ImageDraw.Draw(sheet)
        d.text((8, 8), f"Study: {n} {name} ({theme})", fill=(0, 0, 0))
        d.text((w + gap + 8, 8), f"App render ({theme})", fill=(0, 0, 0))
        sheet.paste(a.resize((w, h), Image.LANCZOS), (0, bar))
        sheet.paste(b.resize((w, h), Image.LANCZOS), (w + gap, bar))
        sheet.quantize(colors=256, method=Image.Quantize.MEDIANCUT).save(
            out / f"{theme}-{n:02}-{name}.png", optimize=True)
