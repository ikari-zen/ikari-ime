# Windows のアイコン

アプリ全体のアイコン（紺の地、赤い弧、白い錨）。

- `app-icon-src/icon.svg`、`icon-1024.png`: 元画像。macOS 側（`app-icon-src/`、別 PR）と同じ内容
- `ikari.ico`: 16・24・32・48・64・128・256 px（PNG 格納）。`python3 -I windows/assets/make-ico.py` で作る（`rsvg-convert` が要る。`brew install librsvg`）。元の SVG は周りに余白と影があるので、地の四角だけに切って描く
- 使い場所: インストーラ（`windows/installer/ikari.iss` の `SetupIconFile`）、設定画面の exe（`windows/settings-ui/IkariSettings.csproj` の `ApplicationIcon`）

使わない場所: 言語バーの入力モードのアイコン（`windows/tip/src/com/icon.rs`）は、モードの文字（「あ」「A」）を実行時に描く。macOS のメニューバーの単色の錨と同じ種類なので、このデザインには替えない。候補窓は画面に出るアイコンを持たない。
