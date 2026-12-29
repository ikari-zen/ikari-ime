# 計測なしの値の一覧

「値は計測で決める」（[user-feedback.md](user-feedback.md)）に対して、まだ計測で決めていない値が、どこにいくつ残っているかの索引。元は各ファイルの「仮置き」「暫定」「計測なし」の注記で、この表は見つけやすくするためだけのもの（**値は書かない**。値は元のファイルが正）。

使い方:

- 値を計測して決めたら、元のファイルの注記を直し、この表の行から外す（全部が済んだファイルは行ごと消す）。
- 新しく計測なしの値を足すときは、元のファイルに注記を書き、この表に 1 行足す（PR で明示してユーザーに確認する）。
- 探し直すには `git grep -n "仮置き\|暫定\|計測なし\|未計測\|掃引していない\|実測していない\|実測が要る"`（`docs/adr/` と `eval/reports/` は記録なので除く。「暫定」は表の値が暫定（`resource/src/models.rs`）の意味でも出る）。2026-12-25 時点の確認。

| 場所 | 何の値 | 決め方の状態 |
| --- | --- | --- |
| `fetch/src/limits.rs` | 取得の転送の回数、接続と無通信の締め切り、版の確認の締め切りと本文の上限、ディスクの余裕、進み具合の間隔、書く先の大きさを見る間隔 | 仮置き。VM の確認で見直す（2026-11-17 ユーザー決定） |
| `pipe/src/limits.rs`、`pipe/src/duplex.rs` | 口ごとの同時の接続数、枠の途中の締め切り、枠の大きさ、書きの締め切り | 仮置き（ADR 0068 §7）。実機で接続数を数えて決める |
| `windows/engine-host/src/run.rs`（`BIND_ATTEMPTS`、`BIND_RETRY_INTERVAL`） | 受け口を作れなかったときの、作り直しの回数と間隔 | 仮置き（#765） |
| `windows/candidate/src/limits.rs`、`windows/candidate/src/metrics.rs` | 候補窓の行数と文字列の上限、座標と倍率の範囲、行の高さ（macOS の値を写した） | 仮置き。見た目の値はユーザーに見せて決める |
| `shell-core/src/panel_limits.rs` | 候補の行数と文字列の長さの上限 | 仮置き |
| `shell-core/src/engine/mod.rs` | 返事の時間切れが続いたら休む回数 | 仮置き（落ちた回数の上限と同じ値を流用） |
| `shell-core/src/controller/mod.rs` | 結果を見回る間隔 | 暫定。実機で見直す |
| `shell-core/src/bridge/relay_gate.rs`、`macos/Sources/IkariIME/BridgeServer.swift` | 設定アプリとの中継の同時数と大きさの上限、相手が止まったときに送る側を待たせる上限 | 暫定（Swift で掃引なしで決めた値を写した） |
| `shell-core/src/timeouts.rs` | 住所の問い合わせの待ちの上限 | 暫定。実測が要る（ADR 0032 §9.1） |
| `shell-core/src/timeouts.rs` の `DICTIONARY_ALLOWANCE`（`macos/Sources/IkariXPC/EngineClientTypes.swift` に写し） | 殻が変換の返事をあきらめる（かなの候補だけにする）までの余裕 | 仮。計測で決める（#808）。実機で遅かった 5 件が入る値。負荷をかけた再生で、かなだけになる割合と、主スレッドを止める長さを見て決める |
| `shell-core/src/machine/mod.rs` | 合成の最初の何打鍵目まで左文脈を読み直すか | 暫定（#1） |
| `textfile/src/lib.rs` | `romaji.tsv` を読む量の上限（`MAX_ROMAJI_FILE_BYTES`） | 暫定・未計測（`settings.tsv` の上限と同じ値を仮置き） |
| `shell-core/src/settings/lm_notice.rs`、`shell-core/src/settings/values.rs`、`engine/src/settings.rs`（範囲） | LM の読み込み中の案内の秒数、`lm_deadline_ms` と `convert_wait_ms` の範囲 | 暫定（ADR 0089 §1.5 など） |
| `windows/tip/src/transport.rs` | エンジンにつなぎ直す間隔の初めと上限 | 暫定。W2 の実機で見直す |
| `macos/Sources/IkariSettings/View/ContentView.swift`、`macos/Sources/IkariEngineService/main.swift` | 設定画面のサイドバーと窓の幅、エンジンの XPC の締め切り | 暫定（実測していない。#61） |
| `engine/src/convert.rs`、`engine/src/lib.rs` | 確信度の閾値（LM なしとあり）、LM の解放の上書き | 暫定。診断ログの `gap=` を見て見直す（ADR 0089 §11） |
| `dict-builder/src/town.rs` | 住所の連なりのコストの既定 | 掃引の結果からの暫定値。ユーザー確認待ち（ADR 0030 §12.3） |
| `resource/src/models.rs` | reranker の行の値（`alpha`、締め切り、左文脈の長さ、sha256 と大きさ） | 暫定（ADR 0089 §11）。値が決まったら `PROVISIONAL_SHA256` から外れる |
| `lm/src/config.rs` | LM の減点の上限 `lm.max_total`（整数のほか `unlimited` も書ける） | 既定は上限なし（2026-12-29 ユーザー決定。susanoo の測定による。ADR 0090 §0 の追記）。`DEFAULT_MAX_TOTAL`（6000）は非有限 NLL の拠り所と例外の上限の既定だけに使う |
| `lm/src/host/cage.rs` | 檻役への依頼の返事の締め切り（停止、挨拶、起動、事前の起動）、親の見張りの間隔、子の数の上限 | 仮置き。実装のレーンで計測してユーザーに確かめる |
| `lm/src/host/cage.rs`（`INSTALL_*`）、`engine/src/core_ai.rs` | Core AI の組を置く・消すときの返事と作業の上限、子を降ろす待ち、`busy` で試し直す回数と間隔 | 暫定。実機で測る（[coreai-cage-check.md](coreai-cage-check.md) §3） |
| `resource/src/core_ai.rs` | Core AI の manifest の行数、パスの長さと深さ、大きさの上限、使える macOS の下限 | 暫定。実物の最大（10 ファイル、185 字、深さ 7）に余裕をもたせた。下限は 27.0〜27.2 で読めるかを確かめて決める |
| `lm/src/host/scorer.rs` | LM の子の起動と採点 1 回の締め切り（取り消した要求の待ちの合計にも同じ値を使う）、取り消して返事のない要求の数の上限、失敗で諦める回数、全部読む締め切り | 仮置き（ADR 0060 Q4 の (3)）。`MAX_ABANDONED`: 取り消しの間隔が約 470ms より短いと 30 秒より先に回収する。一時的に詰まった正常な子も対象になりうる。送り口の枠の上限（`SEND_QUEUE_BOUND`）は `MAX_ABANDONED` から決まる |
| `core/src/converter/options.rs` | A* の取り出し回数の上限（`DEFAULT_MAX_ASTAR_POPS`） | 測った範囲は、評価の全 48 セットと人工の長い読みで打ち切り 0 回（#794）。値は掃引していない。`ikari-eval` の「A* 打ち切り」で回数を見る |
| `engine/src/settings.rs` | GPU に載せているときのアイドル解放までの時間 | 計測なしの暫定値。ユーザー了承済み（2026-11-14。ADR 0059） |
| `engine/src/rewarm.rs`、`core/src/mapped.rs` | 辞書の温め直しの、入力の途切れ、間隔、最後の入力からの上限（`QUIET` `INTERVAL` `ACTIVE_WINDOW`）と、1 度に読む大きさ（`CHUNK_BYTES`） | 暫定・未計測（#808）。メモリ圧をかけた再生の前後比較と、`dict_rewarm` の行を見て決める |
| `core/src/dict/system.rs`、`core/src/postal.rs`、`core/src/user/util.rs` | 索引のキー数の上限、郵便番号の表を読む量の上限、学習・ユーザー辞書などの TSV を読む量の上限 | 仮置き（余裕をもたせた値）。郵便番号の性能も未計測（`core/src/postal.rs` の冒頭） |
| `core/src/user/learning.rs` | 学習を保存する大きさの上限（バイト）、上限を超えたときに刈る余裕、インポートで受け取る 1 行の長さの上限、残す退避ファイル（`.bad`）の数 | 暫定・未計測。大きさの上限と余裕は [learning-retention-20261225.md](../eval/reports/learning-retention-20261225.md) の続き（長い左文脈の流れ、行の大きさの分布、余裕を並べる）で掃引して決める。1 行の長さは今の版が書ける行を断らない値、`.bad` の数は最大のディスクの量を示してユーザーに確認する（#761） |
| `resource/src/app_version.rs`、`resource/src/manifest.rs`、`resource/src/model_list.rs` | 版の各数字の桁の上限、束の記録を読む量の上限、自由指定のモデルの大きさの上限 | 仮置き。モデルの大きさの上限は ADR 0060 §4 の値が未定 |
| `textfile/src/lib.rs` | 設定ファイルと絵文字の表を読む量の上限 | 仮置き |
| `windows/engine-host/src/candidate_window.rs` | 候補窓を起動し直すまでの間隔 | 仮置き |
| `windows/installer/helper/src/stop.rs` | インストーラがエンジンを止めるときの待ち時間 | 仮置き。実機で測る（実機の手順書の項目 51） |
| `tools/npu-probe/src/report.rs` | NPU を採るかの判定の基準 | 仮置き（ADR 0075 §5。ユーザー決定 2026-11-16）。製品には入らない |
| `eval/src/replay.rs`、`eval/data/replay-quantiles.tsv` | 再生の静まり待ち、分位数の端の扱い | 仮置き。結果に書く（評価の道具で、製品には入らない） |
| `xtask/src/check.rs` | `swift test` の時間切れ | 暫定。開発の道具で、製品には入らない |
| `engine/src/lib.rs`、`engine/src/data.rs` | 読み直しの失敗が続くときの再試行の間隔（初め 1 秒、失敗のたびに 2 倍、上限 10 秒） | 暫定・未計測（#801）。ファイルの新しい変化（ユーザー辞書、郵便番号の表）は待たせず、失敗の再試行だけを延ばす。上限を延ばすと、復帰前に失われる学習が増える（待つ間は stale で確定分が保存されない）。組み立ての所要を測って決める |
| `lm/src/host/scorer.rs`（`GAVE_UP_RETRY_INTERVAL`） | 諦めてから LM を試し直すまでの間隔（10 分） | 暫定（#743。ADR 0089 §8.3・§11）。susanoo と測って決める |
