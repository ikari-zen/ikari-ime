# アプリのアイコンの元

`../AppIcon.icns` は `icon.svg`（紺の地に赤い弧、白い錨。`layer-*.svg` は層ごとの元）から作った生成物。作り直す手順（`rsvg-convert` は Homebrew の librsvg）:

```sh
cd macos/Resources/settings/app-icon-src
mkdir AppIcon.iconset
for s in 16 32 128 256 512; do
  rsvg-convert -w $s -h $s icon.svg -o AppIcon.iconset/icon_${s}x${s}.png
  rsvg-convert -w $((s*2)) -h $((s*2)) icon.svg -o AppIcon.iconset/icon_${s}x${s}@2x.png
done
iconutil -c icns AppIcon.iconset -o ../AppIcon.icns && rm -r AppIcon.iconset
```

`icon-1024.png` は 1024px の書き出し（確認用）。
