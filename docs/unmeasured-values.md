# 計測なしの値の一覧

「値は計測で決める」（[user-feedback.md](user-feedback.md)）に対して、まだ計測で決めていない値が、どこにいくつ残っているかの索引。元は各ファイルの「仮置き」「計測なし」の注記で、この表は見つけやすくするためだけのもの（**値は書かない**。値は元のファイルが正）。

使い方:

- 値を計測して決めたら、元のファイルの注記を直し、この表の行から外す（全部が済んだファイルは行ごと消す）。
- 新しく計測なしの値を足すときは、元のファイルに注記を書き、この表に 1 行足す（PR で明示してユーザーに確認する）。
- 探し直すには `git grep -n "仮置き\|計測なし\|未計測"`（`docs/adr/` と `eval/reports/` は記録なので除く）。2026-12-25 時点の確認。

| 場所 | 何の値 | 決め方の状態 |
| --- | --- | --- |
| `fetch/src/limits.rs` | 取得の転送の回数、接続と無通信の締め切り、版の確認の締め切りと本文の上限、ディスクの余裕、進み具合の間隔、書く先の大きさを見る間隔 | 仮置き。VM の確認で見直す（2026-11-17 ユーザー決定） |
| `pipe/src/limits.rs`、`pipe/src/duplex.rs` | 口ごとの同時の接続数、枠の途中の締め切り、枠の大きさ、書きの締め切り | 仮置き（ADR 0068 §7）。実機で接続数を数えて決める |
| `windows/candidate/src/limits.rs`、`windows/candidate/src/metrics.rs` | 候補窓の行数と文字列の上限、座標と倍率の範囲、行の高さ（macOS の値を写した） | 仮置き。見た目の値はユーザーに見せて決める |
| `shell-core/src/panel_limits.rs` | 候補の行数と文字列の長さの上限 | 仮置き |
| `shell-core/src/engine/mod.rs` | 返事の時間切れが続いたら休む回数 | 仮置き（落ちた回数の上限と同じ値を流用） |
| `shell-core/src/controller/mod.rs` | 結果を見回る間隔 | 暫定。実機で見直す |
| `lm/src/host/cage.rs` | 檻役への依頼の返事の締め切り（停止、挨拶、起動、事前の起動）、親の見張りの間隔、子の数の上限 | 仮置き。実装のレーンで計測してユーザーに確かめる |
| `lm/src/host/scorer.rs` | LM の子の起動と採点 1 回の締め切り、失敗で諦める回数、全部読む締め切り | 仮置き（ADR 0060 Q4 の (3)） |
| `engine/src/settings.rs` | GPU に載せているときのアイドル解放までの時間 | 計測なしの暫定値。ユーザー了承済み（2026-11-14。ADR 0059） |
| `core/src/dict/system.rs`、`core/src/postal.rs`、`core/src/user/util.rs` | 索引のキー数の上限、郵便番号の表を読む量の上限、学習・ユーザー辞書などの TSV を読む量の上限 | 仮置き（余裕をもたせた値）。郵便番号の性能も未計測（`core/src/postal.rs` の冒頭） |
| `resource/src/app_version.rs`、`resource/src/manifest.rs`、`resource/src/model_list.rs` | 版の各数字の桁の上限、束の記録を読む量の上限、自由指定のモデルの大きさの上限 | 仮置き。モデルの大きさの上限は ADR 0060 §4 の値が未定 |
| `textfile/src/lib.rs` | 設定ファイルと絵文字の表を読む量の上限 | 仮置き |
| `windows/engine-host/src/candidate_window.rs` | 候補窓を起動し直すまでの間隔 | 仮置き |
| `windows/installer/helper/src/stop.rs` | インストーラがエンジンを止めるときの待ち時間 | 仮置き。実機で測る（実機の手順書の項目 51） |
| `tools/npu-probe/src/report.rs` | NPU を採るかの判定の基準 | 仮置き（ADR 0075 §5。ユーザー決定 2026-11-16）。製品には入らない |
| `eval/src/replay.rs`、`eval/data/replay-quantiles.tsv` | 再生の静まり待ち、分位数の端の扱い | 仮置き。結果に書く（評価の道具で、製品には入らない） |
| `xtask/src/check.rs` | `swift test` の時間切れ | 暫定。開発の道具で、製品には入らない |
