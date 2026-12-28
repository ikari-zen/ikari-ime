#!/usr/bin/env python3
"""app-icon-src/icon.svg から ikari.ico を作る（rsvg-convert と Python 標準ライブラリだけ）。

macOS 用の元画像は、周りに約 10% の余白と影がある。Windows は余白なしの角丸の四角を使うので、
viewBox を地の四角（100..924）に切って描く。各サイズは SVG から直接描く（縮小の重ね塗りをしない）。
使い方: python3 -I windows/assets/make-ico.py
"""
import re
import struct
import subprocess
import sys
from pathlib import Path

SIZES = (16, 24, 32, 48, 64, 128, 256)
# 地の四角（x, y, 一辺）。icon.svg の viewBox 0 0 1024 1024 のうち余白と影を除く範囲
CROP_VIEWBOX = "100 100 824 824"
ICO_HEADER = struct.Struct("<HHH")
ICO_ENTRY = struct.Struct("<BBBBHHII")
ICO_TYPE_ICON = 1

here = Path(__file__).resolve().parent
svg = (here / "app-icon-src" / "icon.svg").read_text(encoding="utf-8")
cropped, n = re.subn(r'viewBox="0 0 1024 1024"', f'viewBox="{CROP_VIEWBOX}"', svg, count=1)
if n != 1:
    sys.exit("icon.svg の viewBox が想定と違う")

pngs = []
for size in SIZES:
    out = subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size)],
        input=cropped.encode("utf-8"), capture_output=True, check=True,
    ).stdout
    pngs.append((size, out))

offset = ICO_HEADER.size + ICO_ENTRY.size * len(pngs)
head = ICO_HEADER.pack(0, ICO_TYPE_ICON, len(pngs))
entries, body = b"", b""
for size, data in pngs:
    dim = 0 if size >= 256 else size  # 256 は 0 と書く
    entries += ICO_ENTRY.pack(dim, dim, 0, 0, 1, 32, len(data), offset + len(body))
    body += data
(here / "ikari.ico").write_bytes(head + entries + body)
print(f"ikari.ico: {SIZES}")
