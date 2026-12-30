# 学習の保持の測定の道具（#782。値は決めていない）

学習ファイルが上限に達したあと、どの行を残すかを測る道具。**製品の挙動も、学習ファイルの形式（schema=1）も変えない。** 刈る順・案 D・バイト上限・余裕の口は `dev-knobs`（評価と CLI だけ）にあり、製品のビルドには入らない。LM は使わない。実機の学習の記録（`~/Library/Application Support/ikari-ime/`）は読まない・書かない（人工の確定だけ。評価の学習は一時ディレクトリ）。

## 使い方
```sh
cargo run --release -p ikari-eval -- retention --dict data/build/dict \
  --fillers synth --content-words 0,10,20 \
  --caps max,200000 --ks 1000,3000,6000 --commits-per-day 100 \
  --orders current,c,c2,c+d --floor-percent 100,95,90,80 \
  > eval/reports/learning-retention-<日付>.md
```
- `--fillers`: `real`（評価セットの項目。短い左文脈のまま）、`long`（項目をつないで左文脈を `--long-context-chars` 字、最大 2000 に伸ばす。実辞書で変換するので内容語の数は文脈しだい）、`synth`（辞書を通さない人工の確定。評価セットの詰め物は約 2,160 件しかなく 20 万行に届かないので、これで必要なだけ作る）。
- `synth` の形: `--content-words`（Bag の行の数。カンマ区切りで掃引）、`--synth-noctx-percent`（文脈なしの確定の割合。その確定は Unconditional の行だけ）、`--synth-words`（作る word のセグメント数）、`--synth-readings`（読みの種類。小さいほど同じ行に重なる）、`--synth-vocab`、`--synth-explicit-percent`（明示の選択の割合）、`--synth-seed`。人工の行は実機の行より短い（約 90 バイト。実機の典型は 211 バイト）ので、**バイトの上限の測定は `real`・`long` の行の大きさで読む**。
- `--orders`: `current`（現行）、`c`（案 C）、`c2`（案 C2）。後ろに `+d` を付けると、案 D（1 位のままの確定では Bag の行を作らない。選び直しは作る）を足す。先頭を比較の基準にする。
- `--floor-percent`（余裕。カンマ区切りで掃引）、`--max-bytes`（保存のバイト上限。省略は製品の値）、`--caps`（`max` は刈らない基準）、`--targets`、`--pairs`、`--probes`（害の確認用の件数）。
- `--commits-per-day` と `--ks`: 学習の日の起点は今日の 60 日前なので、`--ks` の最大 K ≦ 60 × `--commits-per-day`。超えると、日が今日より先になる前にエラーで止める（1 日 50 回なら 3,000 回まで）。

## 出る表
- 単独のターゲット / 文脈つきの組（両方の文脈で 1 位が残った数 / 片方だけ）/ 刈り込みの回数。
- 害: 学習なしで 1 位だった確認用の項目が、K 回のあとに 1 位でなくなった数。**上限なしの行との差**が刈り込みの害。「上限を超えた確定回数」は、行数が上限を初めて超えた詰め物の確定の回数。
- 1 確定で増えた行数（平均・中央・p95・最大）、1 行のバイト（同）と合計、save の回数・最大・平均の時間・書き込み量（時間は壁時計で、機械の負荷に左右される目安）、刈り込みの回数、失敗した詰め物。
- 現行で両方残った組が、ほかの案で崩れた一覧。

## 小さい実行の例（動作確認だけ。結論ではない）
`--fillers synth --content-words 0 --targets 10 --pairs 4 --probes 20 --caps max,2000 --ks 100,300 --commits-per-day 20 --orders current,c+d`、辞書は実辞書（内容語 0 は Bag なし。10 のときは同じ条件で 1 位が 0 になった）。

| 案 | 上限 | K=300 の単独の残り（/10） | 害（K=300、/20） |
|---|---|---|---|
| current@100% | 2000 | 4 | 0 |
| c+d@100% | 2000 | 8 | 0 |

## 試験
`cargo test -p ikari-eval --lib retention`、`cargo test -p ikari-core --features dev-knobs --lib user::learning`。既定の挙動が変わらないことは、学習のシナリオ（a-02 / a-03 / a-04 / b23-*）の出力が main と全行一致することで確かめた。
