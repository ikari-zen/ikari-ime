# eval のレポートの索引

ADR が根拠として参照しているレポートは、リンクを壊さないために場所を変えない。参照がなく、もう再現もできないものだけを `archive/` に置く。
今のコードの振る舞いが変わっていないことは、レポートの数値の比較ではなく `eval/scripts/snapshot.sh`（`scripts/check.sh --eval <基準>`）で確かめる。

区分:

- **現行の基準**: 今の回帰の数値や、`--baseline` に使うファイルの出どころ。
- **判断の根拠（凍結）**: ADR が参照している。当時の数値を残すもので、書き直さない。
- **archive**: 参照がなく、再現できない。

| ファイル | 日付 | 区分 | 何の数値か | 今のコードで再現できるか |
| --- | --- | --- | --- | --- |
| [core-ml-vs-core-ai-310m-20261231.md](core-ml-vs-core-ai-310m-20261231.md) | 2026-12-31 | 現行の基準 | 310m の Core ML（Neural Engine）と Core AI（h16g）の 1 回の LM の時間（交互に 5 往復、各 3,600 回。全体の p50 は 9.87 と 10.27 ms、p99 は 24.07 と 25.19 ms。間隔 1 秒の p50 は 11.44 と 17.44 ms）、冷えた初回読み込み（Core ML 13.9 秒、Core AI は今朝 2.0 秒）、#986「はかってよい」の LM あり・なしの順位（「は買ってよい」は 1 位にならず）。値は決めていない。完全に静かな環境ではない | 条件つき（`packed_bench` の `call_time`・`load_time`。モデルの組は公開していない。`meas/310m-speed` のバイナリ） |
| [load-test-cpu-gpu-ane-310m-20261231.md](load-test-cpu-gpu-ane-310m-20261231.md) | 2026-12-31 | 現行の基準 | 製品の LM（310m、Core ML）が、CPU・GPU・ANE に負荷がかかっているときも Space の時点で間に合うか（`ikari-eval replay`。どの条件も wait_miss 0、LM が付いた率 100%。推論 p50 は負荷なし 21.3、CPU 9.9、GPU 11.4、ANE 13.9 ms、p99 は 21.6〜38.1 ms）。「負荷なし」が約 2 倍遅く出る件は、CPU を 1 コア動かすと消え、`powermetrics` で P クラスタが止まっていた（E コアで動く説。確定していない）。値は決めていない。完全に静かな環境ではない | 条件つき（`ikari-eval replay` と使い捨ての負荷の道具。生データは公開していない） |
| [candidate-rank-distribution-20261231.md](candidate-rank-distribution-20261231.md) | 2026-12-31 | 現行の基準 | 正解の候補が何位までに出るか（49 セット 10,018 行、LM あり・なし、310m）。LM ありで 1 位 83.5%、5 位以内 98.9%、9 位以内 99.6%。1 位を外した行では、3 件で約 79%、5 件で約 94%、9 件で約 98%（`carry-*` 除くと 82・90・94%）。`paging.size` の既定を 3 から 5 にした根拠（#998）。評価セットは難しい例の集まりで実際の分布ではない・学習なし・LM の締め切りは実機より長い | 条件つき（`ikari-eval --ranker full --max-rank 50`。生データは公開していない） |
| [packed-bench-20261230.md](packed-bench-20261230.md) | 2026-12-30 | 現行の基準 | 詰めた並び（Core ML・Core AI）と従来の並び（Core AI）の速さ（130m、Neural Engine、M4）。1 回の LM の時間の p50 は 4.1・4.5 ms 対 15.2 ms（連続の呼び出し）。分割、取り消し、読み込み、常駐。CPU の負荷が一部の周に重なっていた。値は決めていない | 条件つき（`reranker/tests/packed_bench.rs`。モデルの組は公開していない） |
| [data-refresh-20261230.md](data-refresh-20261230.md) | 2026-12-30 | 現行の基準 | ABR の町字マスターと郵便番号変換表の更新の前後（元データの差、辞書の差、全セットの 1 位、増減した町名の変換）。LM なし。全セットで 1 位の変化 0 | 再現できる（前の版は Release `abr-mirror-20261025`、後の版は `abr-mirror-20261230`。手順は文書内） |
| [learning-backoff-m-785-20261230.md](learning-backoff-m-785-20261230.md) | 2026-12-30 | 現行の基準 | 左文脈が少し重なったときの学習の効き（#785 AC-06、ADR 0098 §3.3 の M）の掃引。M = 0.8・1.0・1.7・3.3 と以前の動きの、加点・シナリオ・使いながら学習する流し方の比較。LM なし。M は決めていない（仮に 1.0） | はい（`--learning-backoff-m 値`。流し方のスクリプトは使い捨てで、作り方は文書内） |
| [learning-keep-mark-966-20261230.md](learning-keep-mark-966-20261230.md) | 2026-12-30 | 判断の根拠 | Guard が戻した候補の「学習した」印を残す修正の前後（#966）。Mozc の辞書 + LM あり・なし、M = 0・0.8・1.0・1.7。26 組の順位の落ち込みは 0 組に、流し方 6 通りの 1 位の数は変わらない | 入力は使い捨て（作り方は前回の報告） |
| [learning-backoff-m-mozc-lm-20261230.md](learning-backoff-m-mozc-lm-20261230.md) | 2026-12-30 | 現行の基準 | 上の M の掃引を Mozc の辞書（feat/mozc-dict）・LM あり（130m）で流し直したもの。M = 1.0 に決定。LM ありで M を上げると順位が大きく下がる組がある（別 issue） | はい（`--learning-backoff-m 値`） |
| [learned-reserve-784-20261230.md](learned-reserve-784-20261230.md) | 2026-12-30 | 現行の基準 | 学習した表記を最初のプールに足す件数 N（#784、ADR 0098 §2.4）の表。N = 0・1・2・4・8 の 1 位の数、1 ページ目に出た数、LM の枠からあふれた件数、変換の時間。LM なし、人工の学習。N は決めていない（コードの 2 は仮） | 再現できる（`eval/examples/learned_reserve.rs`。コマンドはレポート） |
| [mozc-notation-policy-20261227.md](mozc-notation-policy-20261227.md) | 2026-12-27 | 現行の基準 | Mozc の辞書に当てる表記の方針（`policy/mozc.tsv`）の掃引。全 48 セットの 1 位は cost 5,609 → 5,644、full 6,334 → 6,369（LM なし）、減ったセット 0。数の無い所の 過酷・箇所、治る・直る の LM ありの確認、入れなかった案 | 再現できる（Mozc の元データが要る。手順はレポート末尾） |
| [topic-multi-exp-sweep-2026-12-29.md](topic-multi-exp-sweep-2026-12-29.md) | 2026-12-29 | 現行の基準 | 話題の加点の `topic.multi_exp`（#930。語をつないだ候補が加点を重ねる問題）の掃引。LM なし。 | はい（`--ranker-config topic.multi_exp=値`） |
| [808-rewarm-20261228.md](808-rewarm-20261228.md) | 2026-12-28 | 現行の基準 | 辞書の温め直し（#808 の第 1 段、#865）の前後の再生。圧（8 GB の固定）× 6 行 × 3 回と、圧なし各 1 回。遅れは「前」でも再現せず（500 ms 超え 0、Convert の majflt 0）、効果は判定できない。温め直しの所要と、圧ありで約 30 秒のうちにページが捨てられること。値は決めていない | 条件つき（圧の道具は使い捨て。再生のコマンドは文書内） |
| [topic-borrow-kana-sweep-2026-12-29.md](topic-borrow-kana-sweep-2026-12-29.md) | 2026-12-29 | 現行の基準 | 話題の加点で、仮名だけの無ベクトル語が同じ読み・品詞の漢字の加点を借りる `topic.borrow_kana`（#895。Mozc 版）の掃引。LM なし。 | はい（`--ranker-config topic.borrow_kana=値`） |
| [small-kana-795-20261226.md](small-kana-795-20261226.md) | 2026-12-26 | 現行の基準 | 読みにない小書き母音かなを足す表記（ねェ・わァ・なァ）の規則（#795）。Sudachi の小書き母音かなを含む項目のうち、外れる 168 件（かなだけ 126、漢字つき 42。漢字つきは main でも外れていた）と代表例。snapshot（LM なし）の前後で 1 位の悪化 0 | 再現できる（`core` の ignore の試験。コマンドはレポート末尾） |
| [learning-retention-20261226-plan-d.md](learning-retention-20261226-plan-d.md) | 2026-12-26 | 現行の基準 | 案 D（1 位のままの確定では Bag の行を作らない）を、現行・C・C2 と組み合わせた保持の測り直し。長い左文脈（long 1500 字、synth の内容語 0・10・20）、上限 250〜4000 行と 20 万行。1 確定の行数は約 55〜65% 減、上限に達するのは 2〜3 倍以上遅くなるが、文脈つきの組を 1 組崩した。値は決めていない | 再現できる（`ikari-eval retention --fillers long|synth ...`。コマンドはレポート冒頭） |
| [learning-retention-20261225.md](learning-retention-20261225.md) | 2026-12-25 | 現行の基準 | 学習の上限（20 万行）での刈り込み（`last_day` の古い順）の保持の曲線（先に学習した 40 項目が K 回の確定のあとも 1 位か。上限 250〜4000 行、K = 50〜1600、LM なし）、save の止まり（20・22・40 万行）、1 行の最大バイト（685 バイト、20 万行で 137 MB）。値は決めていない | 再現できる（`ikari-eval retention`、`core` の ignore の試験。コマンドはレポート冒頭） |
| [learning-prune-blocking-20261225.md](learning-prune-blocking-20261225.md) | 2026-12-25 | 現行の基準 | 上限（20 万行）を超えたあとの保存が、順位付けと確定を待たせる時間の前後（20・22・40 万行）。最大の待ちは 22〜201 ms から 1〜4 ms へ | 再現できる（`cargo test -p ikari-core --release --lib retention_save_blocking -- --ignored --nocapture`） |
| [learning-weight-20261226.md](learning-weight-20261226.md) | 2026-12-26 | 現行の基準 | 学習ファイルの行数と重さ（1 万〜20 万行の open・save・最大 RSS、総行数 20 万で 1 つの読みの行数 k = 10〜1 万の lookup と convert の p50・p99、読みごとの行数の分布）。人工データ、LM なし。値は決めていない | 再現できる（`eval/examples/learning_weight.rs`、`ikari-eval retention --fillers long`。コマンドはレポート） |
| [perf-lookahead-2026-12-24.md](perf-lookahead-2026-12-24.md) | 2026-12-24 | 判断の根拠（凍結） | 文節の先読みのロック（#751）と先行計算の Ready（#753）の前後。`ikari-eval replay` の `segments.tsv`（ikari-reranker-130m-r1、同じプロセス、Neural Engine、k = 1、3）。Convert 直後の Shift+← p99 56.4 → 6.3 ms（k = 1）、2 文節以上の Ready p99 52〜54 → 33〜34 ms（k = 1）、2 文節以上の wait_miss 4.7〜31.8% → 0〜1.2%（k = 3。k = 1 は前後とも 0%）。1 ページ目の候補の順は、k = 1 で LM が付いた行は前後で同じ | 再現できる（`--replay-segment-ops-ms`、`--replay-segment-op`。前は main `5a003c5` のエンジンでビルドする） |
| [perf-qos-baseline-20261225.md](perf-qos-baseline-20261225.md) | 2026-12-25 | 現行の基準 | nice 5 の `yes`（コア数、その 2 倍）を動かしたときの Space の待ち（wait_miss）の基準測定（#776）。ikari-reranker-130m-r1、同じプロセス、225 行 × 3 条件 × 3 回。wait_miss は全回 0 件。ただし負荷は弱く（nice 5）、余裕（約 107 ms）に届いていない。実機の不調は再現できていない | 再現できる（コマンドは文書内） |
| [lm-cancel-replay-486-2026-11-22.md](lm-cancel-replay-486-2026-11-22.md) | 2026-11-22 | 判断の根拠（凍結） | 取り消し（ADR 0074）の前後の再生の評価（ADR 0065 §3.4）。人工の遅延 k = 1、3、6 で、LM が付く率と 1 位。k = 3 で取り消しにより付く率が約 6〜11 ポイント上がる（72〜78% 対 66〜67%）。X は決めていない | 条件つき（`ikari-eval replay` と、取り消しを無効にした捨てブランチが要る） |
| [lm-decode-abort-486-2026-11-21.md](lm-decode-abort-486-2026-11-21.md) | 2026-11-21 | 判断の根拠（凍結） | LM の推論 1 回の中の decode の時間（Mac の Metal・CPU、N150 VM の Vulkan・CPU）と、abort callback が呼ばれる回数・止まるか（ADR 0074 §8、#486）。GPU では止まらず、CPU だけ止まる | 条件つき（スパイクのコード `spike/lm-cancel-measure-486` と VM が要る） |
| [webwords-sweep-2026-11-06.md](webwords-sweep-2026-11-06.md) | 2026-11-06 | 保留（ADR 0055 段 1。値はユーザーの確認待ち） | Wikipedia 日本語版の外来語（普通名詞）の掃引。df の下限 {5, 10, 20} × 基準コスト {9000, 11000〜17000} の 24 点で、全セット + AJIMEE の 1 位の悪化、leave-one-out と guard、ばーじょにんぐ の順位、辞書の大きさ。df5 の 14000〜16000 の LM あり、phr。値は決めていない | 再現できる（§7 の手順。`eval/scripts/webwords_*`。ダンプと一覧は scratch） |
| [shell-perf/](shell-perf/README.md)（[baseline.json](shell-perf/baseline.json)） | 2026-10-30 | 現行の基準 | Rust 移行の前（Swift 版の殻）の性能の基準値（ADR 0041 §6.3 の P1 キー 1 回、P3 殻の起動、P4 メモリ、P5 エンジンとコアの性能）。各指標は 5 回の中央値と最小・最大、計測した SHA・機械・OS・負荷つき。許す幅は未決 | 再現できる（`cargo xtask perf shell --impl swift`、`perf engine`。手順は README） |
| [profile/](profile/README.md) | 2026-10-31 | 現行の基準 | プロファイラの導入（#149）のスパイクの結果（samply、dhat、cargo flamegraph）と、殻のキー 1 回の CPU プロファイル・ヒープ確保の最初の記録（道具の動作確認。負荷平均 4〜6.6 の中で測った。基準値ではない） | 再現できる（`cargo xtask perf profile`、`cargo xtask perf alloc`。profile は samply が要る） |
| [lm-cancel-snapshot-486-2026-11-20.md](lm-cancel-snapshot-486-2026-11-20.md) | 2026-11-20 | 判断の根拠（凍結） | LM 推論の取り消し（ADR 0074、#441）の前後の snapshot（LM なし）。全 34 構成・シナリオ・CLI golden で差分 0、1 位の悪化 0。LM ありは未測定 | 再現できる（基準 `873865b` と先頭で `eval/scripts/snapshot.sh`、`--compare`） |
| [lm-cancel-eval-486-2026-11-21.md](lm-cancel-eval-486-2026-11-21.md) | 2026-11-21 | 判断の根拠（凍結） | LM 推論の取り消し（ADR 0074）の LM ありの snapshot（差分 0、1 位の悪化 0。LM の 5 構成と全シナリオ・CLI golden）と `check.sh --real --perf`（全部通る）。§9.3 の再生の評価は、ADR 0065 の 1a（遅延の包みと再生のモード）が未実装で未実施 | 再現できる（基準 `873865b` と先頭で `eval/scripts/snapshot.sh --lm`、`--compare`） |
| [issue185-set-2026-11-04.md](issue185-set-2026-11-04.md) | 2026-11-04 | 現行の基準 | issue185.tsv（17 件）の LM なし（full、学習なし）の順位。ADR 0048 の掃引の基準。LM ありは未測定 | 再現できる（レポート冒頭のコマンド） |
| [candidate-pool-sweep-2026-11-04.md](candidate-pool-sweep-2026-11-04.md) | 2026-11-04 | 保留（ADR 0048。既定は変えない） | `convert.word_reserve`{0,4,8} と `convert.pool_size`{30,45,60,90} の掃引。LM なしは基準と一致。`word_reserve=4` は悪化 0・改善 5 で #185 の例は直らない。`pool_size` を広げると実機の締め切りで時間切れが増える | 再現できる |
| [min-deadline-sweep-2026-11-04.md](min-deadline-sweep-2026-11-04.md) | 2026-11-04 | 保留（#185） | 短い読みの待ち時間の下限 {30,50,80}ms × `pool_size`。80ms・45 件で悪化 0〜1・改善 11〜13・時間切れ 0.14%（基準 0.57%）。ただし #185 の長い文は直らず、改善が小さいため見送り。下限を変える入口は使い捨ての変更（環境変数）で、コードにはない | 条件つき（使い捨ての変更が要る） |
| [kana-rescue-2026-11-06.md](kana-rescue-2026-11-06.md) | 2026-11-06 | 現行の基準 | 読みそのままの平仮名・片仮名の 30 位以内の救済（[ADR 0052](../../docs/adr/0052-reading-kana-rescue.md)、#207）。kana-rescue セット（74 行）で 30 位より後ろ: LM なし 40 → 0、LM あり 21 → 0。全セット 18739 行で 1 位の悪化 0、順位が変わったのは 2 行（下がる 1、上がる 1） | 再現できる（`ikari-eval --ranker full --set eval/sets/kana-rescue.tsv`。救済なしは `--ranker-config` に `convert.kana_rescue_rank=0`） |
| [ken-connection-210-2026-11-06.md](ken-connection-210-2026-11-06.md) | 2026-11-06 | 現行の基準 | 「〜の件」が「〜の県」になる（#210）を連接表で直す掃引（[ADR 0054](../../docs/adr/0054-matter-ken-connection.md)）。閾値 T = 8252、平坦な範囲は δ = 8253〜9000、既定 8500。全 9971 ケースの 1 位の悪化: LM なし 3（うち 2 は「〜の県」の代償、1 は AJIMEE の「の件九」）、LM あり 0。改善は 7〜8 | 再現できる（`eval/scripts/ken-sweep.sh`、`eval/scripts/ken_sweep_summary.py`） |
| [lm-alpha-135.md](lm-alpha-135.md) | 2026-10-31 | 判断の根拠（凍結） | LM の alpha（1.0〜3.0）× max_total（6000 / 12000 / 20000）の掃引（#135。じんめい が 人命 になる）。全セット 3389 件の LM あり（締め切り 3000ms）、top-1 / 3 / 5、基準からの 1 位の悪化の全件、人名・人命の対（issue135.tsv）、悪化の見張り（issue135-watch.tsv）。既定値は変えていない。締め切りが実機（30ms + 6ms × 文字数）と違う | 再現できる（`ikari-eval --ranker full --lm <zenz> --lm-deadline-ms 3000 --lm-budget-ms 3000 --ranker-config <zenz.alpha / zenz.max_total の行> --set eval/sets/*.tsv`。`--features lm-metal`） |
| [coverage-2026-10-31.md](coverage-2026-10-31.md)、[coverage-2026-10-31-real.md](coverage-2026-10-31-real.md) | 2026-10-31 | 現行の基準 | テストの行カバレッジ（`cargo xtask cov`。#158）。crate ごとの表、変換のロジックの小計（core、engine、input、lm、dict-format）、低いファイル。機能なし: 全体 95.0%、変換 97.1%。`--real`（機能つき + 実データ）: 全体 95.0%、変換 96.8%（lm は llama.rs が入って 86.8%）。目標値は決めていない | 再現できる（`cargo xtask cov`、`cargo xtask cov --real`。要 cargo-llvm-cov。`--real` は辞書とモデルが要る） |
| [variant-verb-119.md](variant-verb-119.md) | 2026-10-30 | 判断の根拠（凍結） | 活用する動詞・形容詞の難読字の別表記（舁ぐ/担ぐ）を後ろに回す述語 `rare_kanji_variant` の掃引（#119）。広い案（辞書形の表記が lemma と違うもの全部。1 位の悪化 1〜5）と、採った案（chiVe の語彙にない漢字を含むもの。悪化 0）。全セット・AJIMEE の LM なし・あり、snapshot の前後 | 再現できる（`scripts/build-dict.sh`。chive.tsv の `rare_kanji_variant` を消すと基準） |
| [honorific-go-91.md](honorific-go-91.md) | 2026-10-30 | 判断の根拠（凍結） | 接頭辞の 御（ご・お）を後ろに回す述語 `honorific_go_kanji` の掃引（#91。のごへんかん）。500〜3000 は全セット・AJIMEE の LM なし・あり 1 位の悪化 0。きがするから が直らない理由（`lemma_rank` の無料の桁数の試作）。snapshot の前後 | 再現できる（`scripts/build-dict.sh`。ポリシーの述語を消すと基準） |
| [short-katakana-90.md](short-katakana-90.md) | 2026-10-30 | 判断の根拠（凍結） | 短いカタカナの助数詞可能の名詞（ナノ など 26 行）を後ろに回す述語 `short_katakana_counter` の掃引（#90。いみなのに）。広い案（500 行。悪化 2）と、採った案（悪化 0）。へんかんせいど が直らない理由。snapshot の前後 | 再現できる（`scripts/build-dict.sh`。ポリシーの述語を消すと基準） |
| [person-name-89.md](person-name-89.md) | 2026-10-30 | 判断の根拠（凍結） | 人名の加算（#89。たどころこうじ）。すべての人名の加算を下げる掃引（悪化 0 の点なし）と、漢字を含む人名だけを軽くする述語 `person_name_kanji` の掃引（-500〜-1000 は 1 位の悪化 0、-1500 で悪化）。姓 + 名の二重加算（+4000）の確認。LM なし 29 → 19 位、LM 2000ms で 2 → 1 位。snapshot の前後 | 再現できる（`scripts/build-dict.sh`。ポリシーの述語を消すと基準） |
| [katakana-k1-sweep.md](katakana-k1-sweep.md) | 2026-10-29 | 判断の根拠（凍結） | K1（未知語のカタカナの上限 `base + per_char × 文字数`）の掃引（[ADR 0037](../../docs/adr/0037-unknown-katakana-cost.md) §7 の 3）。格子 404 点 + 外の 56 点を LM なしで、悪化 0 の上位 8 点を LM ありで測定。全セット・AJIMEE・疑似の守る側で 1 位の悪化 0 の点、狙う群の 1 位の増加、ばーじょにんぐ の順位、ノイズ（守る群 6864 読み）、test 1 回。既定値は決めていない | 再現できる（§10 の手順。`eval/scripts/katakana_k1_sweep_*`。S0 の絞った辞書が要る） |
| [katakana-s0.md](katakana-s0.md) | 2026-10-29 | 判断の根拠（凍結） | 辞書にないカタカナ語の候補のコスト（[ADR 0037](../../docs/adr/0037-unknown-katakana-cost.md) §6.1 S0）。leave-one-out の疑似の未知語 8698 件、本物の未知語、守る群 6858 読みの「辞書の最小コスト ÷ 文字数」の分布、K1 の格子の見込み、K6（並びの表）の分離（AUC、サイズ、判定の時間）、LM ありの並べ替えが 31〜32 位に掛かるか。値は決めていない | 再現できる（§10 の手順。`eval/scripts/katakana_s0_*`。除外表で絞った辞書を作る） |
| [path-loses-250.md](path-loses-250.md) | 2026-10-25 | 判断の根拠（凍結） | 経路が負ける型（看守役、異常気象、設計仕様変更、推し活）のコスト補正（[ADR 0035](../../docs/adr/0035-path-loses-cost-adjust.md) の規則 F・F2・H）の掃引。全 30 セットの 1 位（LM なし・あり 2000ms）、path-loses セット（39 件）、学習のシナリオ、当たった行数（#250） | 採用の点は再現できる（`scripts/build-dict.sh`）。ほかの点はスパイクのコード（コミットしていない）で、定数を書き換えて作る |
| [prefetch-s1.md](prefetch-s1.md) | 2026-10-29 | 判断の根拠（凍結） | 先行計算の左文脈の伸び（[ADR 0038](../../docs/adr/0038-prefetch-context-tolerance.md) S1）。文脈の末尾から確定の単位を取り除いたセットで、X（今）・Y（案 1）・Z（案 4 の上限）の 1 位を比較。切り方 A・B、セット別、単位の長さ別、`commit_chars` の重み付き。Y 対 X は基準を満たさない | 再現できる（`eval/scripts/prefetch_s1/`。実機の dict と zenz が要る。コマンドはレポートの付録） |
| [phase2-q.md](phase2-q.md) | 2026-10-12 | 現行の基準 | フェーズ2の変換の質と締め切り。§9 の表が今の回帰の数値（homophones、ext、hiragana、AJIMEE。LM なし／あり） | 再現できる。ただし §8 の `eos_weight` の実験は、削除前のコミット 6a58b73 で |
| [phase3-segments.md](phase3-segments.md) | 2026-10-13 | 現行の基準（雛形。数値は lane C のマージ後） | 文節の区切りの F1、打鍵数（今の UI と文節の UI）、再変換の読みの推定の一致率（[ADR 0006](../../docs/adr/0006-segment-editing.md) §7）。segments セット（145 件） | lane C のマージ後に再現できる（`ikari-eval segments` / `ops` / `reading`。コマンドはレポートの §2） |
| [phase3-compound.md](phase3-compound.md) | 2026-10-13 | 現行の基準 | 機能語の装飾表記（YO、〜）、読みに対応しない記号の固定の規則、漢数字のゼロ、複合語のコスト（具体例）の前後。5つのセット、区切りの F1、再変換の読みの推定 | 再現できる（`scripts/build-dict.sh`。基準の辞書は上の変更を戻して作る） |
| [phase3-context-compound.md](phase3-context-compound.md) | 2026-10-13 | 判断の根拠（凍結） | 左文脈の最後の語 + 候補 が辞書の1語になるときの加点（[ADR 0007](../../docs/adr/0007-left-context-compound.md) のスパイク）。規則の形と値の dev / test、全セットの snapshot、セットにない入力 135 件、速さ | 規則を実装したあと再現できる（スパイクのコードはコミットしていない） |
| [phase3-hyphen.md](phase3-hyphen.md) | 2026-10-13 | 現行の基準 | 和語・漢語の途中のハイフン（す‐ぐ）の固定の規則（`hyphen_inside_native_word`）。ハイフンとダッシュの類の調査（476 行）と snapshot の前後（全セット一致） | 再現できる（`scripts/build-dict.sh`。基準の辞書は main f9ebf3a の `dict-builder` で作る） |
| [phase3-suffix.md](phase3-suffix.md) | 2026-10-13 | 現行の基準 | 接尾の「化」、副詞「こう」の分割、文脈のあとの1文字の接尾（器/機、板/版、次/時）の原因の分解。`frequent_compound` の順位の上限（3万 → 4万）の調整と、採らなかった規則（`sahen_suffix`、`short_kana_adverb`）の実験。全セットの前後 | 再現できる（`scripts/build-dict.sh`。基準の辞書は `COMPOUND_MAX_RANK` を 30_000 に戻して作る） |
| [phase3-adverb-noun.md](phase3-adverb-noun.md) | 2026-10-13 | 判断の根拠（凍結） | 副詞の直後の名詞（そう時期、こう班、もう府）のスパイク。並びへの一律の加算と、1語で覆う名詞があるときだけの加算の比較。全セットと自然な入力 174 件の前後、速さ（[ADR 0008](../../docs/adr/0008-adverb-noun-connection.md) の根拠） | スパイクのコードはコミットしていない。案 C の本実装のあとに、本実装で取り直す |
| [phase3-verb-notation.md](phase3-verb-notation.md) | 2026-10-14 | 判断の根拠（凍結） | 同音の動詞の表記（異字同訓）の原因の測定と、辞書のコストを書き換えたスパイク（表外の表記、lemma の中の既定、読みの組の既定、機能語のカタカナ）。verbs.tsv と全セットの LM なし・あり（[ADR 0009](../../docs/adr/0009-verb-notation.md) の根拠） | スパイクのコードはコミットしていない（§1.2 の手順で再現できる）。本実装で取り直した値は §5 |
| [phase3-compound-split.md](phase3-compound-split.md) | 2026-10-14 | 判断の根拠（凍結） | 辞書に1語で入っている熟語（形態素）が、同音の語＋1文字の接辞（携帯＋素）に負ける問題のスパイク（[ADR 0011](../../docs/adr/0011-compound-over-affix-split.md) の根拠）。原因の分解、辞書から探した 3457 語、`frequent_compound` の条件とラティスの辺の案の比較、全セットと LM ありの前後、Full 版の確認 | スパイクのコードはコミットしていない。本実装のあとに取り直す |
| [phase3-learning-no-context.md](phase3-learning-no-context.md) | 2026-10-14 | 判断の根拠（凍結） | 文脈の記録がないときの学習（Unconditional の重み、back-off、短期の記憶など）の試作と、学習のシナリオ（LM あり・なし）、使いながら学習する流し方（homophones-ext ほか）の前後（[ADR 0013](../../docs/adr/0013-learning-without-context.md) の根拠） | 試作のコードはコミットしていない。本実装で取り直した値は [ADR 0013](../../docs/adr/0013-learning-without-context.md) §11（一部、辞書の変更で値が違う） |
| [phase3-full-dictionary.md](phase3-full-dictionary.md) | 2026-10-14 | 判断の根拠（凍結） | SudachiDict Full を system.dict にする案と、chiVe にない語のベクトルを Sudachi の分割から作る案（分解）の試作。全セット、new-words、文脈つきの複合語、性能、左文脈の解析の変化（全件）、頻度上位 3000 語と自然な入力 120 件の固有名詞の混じり方（LM なし・既定の締め切り・2000ms、全件の一覧）（[ADR 0012](../../docs/adr/0012-new-word-dictionary.md) §3.4、§12〜§14 の根拠） | 試作のコードはコミットしていない。本実装のあとに取り直す |
| [phase3-katakana.md](phase3-katakana.md) | 2026-10-12 | 現行の基準 | カタカナの普通名詞（メイ、ココ）が接尾の漢字（名）に勝つ問題の修正（`katakana_analysis`）。katakana-suffix セット（145 件）の前後と、回帰の数値（homophones、ext、hiragana、2000 文字の p99） | 再現できる（`scripts/build-dict.sh` で辞書を作り直す。基準の辞書はポリシーから `katakana_analysis` の行を除いて作る） |
| [funhen-138.md](funhen-138.md) | 2026-10-23 | 現行の基準 | 記事「ひどい誤変換シリーズ」の例（[funhen.tsv](../sets/funhen.tsv)、22 行 = 11 例 × 単独・文脈）の今の結果（LM なし 6 / 22、LM あり 11 / 22）と、B57〜B61 のどれに当たるかの見立て。期待はユーザーの確認待ち（#138） | 再現できる（`ikari-eval --ranker full --set eval/sets/funhen.tsv`。LM ありは §2） |
| [phase1-hiragana.md](phase1-hiragana.md) | 2026-10-11 | 現行の基準 | ひらがな／漢字の表記（公用文）。hiragana セットの基準 135 / 140（[ADR 0002](../../docs/adr/0002-phase1-architecture.md)） | 再現できる |
| [phase0-baseline-cases.tsv](phase0-baseline-cases.tsv) | 2026-10-11 | 現行の基準 | `--baseline` に使うケース別の順位（h-01 / a-01 の回帰の確認。[phase1-gates.md](phase1-gates.md) が使う） | そのまま使う |
| [phase0-baseline.md](phase0-baseline.md) | 2026-10-11 | 判断の根拠（凍結） | フェーズ0の基準（cost のみ。homophones 3 / 14）。[ADR 0002](../../docs/adr/0002-phase1-architecture.md) の前提 | 再現できる（`--ranker cost`） |
| [phase1-quality.md](phase1-quality.md) | 2026-10-11 | 判断の根拠（凍結） | 変換の質の調査と調整（ext の dev で値を決めた過程）。[ADR 0003](../../docs/adr/0003-topic-ranker-decision.md) の根拠 | 一部。`rare_lemma` は削除前のコミット 6a58b73 で |
| [phase1-topic.md](phase1-topic.md) | 2026-10-11 | 判断の根拠（凍結） | 話題スコアの比較実験（chiVe と zenz）。ADR 0003 の根拠 | 再現できる（LM は `--features lm-metal`） |
| [phase1-gates.md](phase1-gates.md) | 2026-10-11 | 判断の根拠（凍結） | フェーズ1の完了条件の確認（[ADR 0002](../../docs/adr/0002-phase1-architecture.md) §17.4） | 再現できる |
| [phase1-ajimee.md](phase1-ajimee.md) | 2026-10-11 | 判断の根拠（凍結） | AJIMEE-Bench（200 件）の結果。ADR 0003 の根拠 | 再現できる（`scripts/fetch-data.sh --only ajimee`） |
| [phase1-lm-compare.md](phase1-lm-compare.md) | 2026-10-11 | 判断の根拠（凍結） | kanakanji-edge-33m と zenz-v3.2 の比較。[ADR 0003 §7.1](../../docs/adr/0003-topic-ranker-decision.md)-1 の根拠 | `ikari-eval gen` と `--lm-kind` は削除済み。削除前のコミット 6a58b73 で。edge は `zenz.model_kind` で選べる |
| [archive/phase1-r1-policy.md](archive/phase1-r1-policy.md) | 2026-10-11 | archive | R1 の部分評価（`--bake-policy` と `dict-r1-baked`。暫定） | できない（つまみを削除した） |
| [archive/dict-builder-phase1-policy.md](archive/dict-builder-phase1-policy.md) | 2026-10-11 | archive | 辞書ポリシーのレポート（除外 21224 件の時点） | できない（ポリシーを変えた）。今のレポートは `data/build/dict-policy-report.md`（`scripts/build-dict.sh` が毎回出す） |
| [release-profile-2026-12-25.md](release-profile-2026-12-25.md) | 2026-12-25 | 測定（目安） | release のプロファイル（LTO・strip・codegen-units）の大きさ・ビルド時間・変換の速さ。macOS の CLI のみ。TIP の DLL は未測定（#774） | できる（`CARGO_PROFILE_RELEASE_*` で切り替え） |

評価セットの確認の記録（[REVIEW.md](../sets/REVIEW.md)）は、評価セットと一緒に `eval/sets/` に置いている。

## 区切りと Space の測定（`ikari-eval clause-ops`。ADR 0096 §6）

「〜て＋補助の語」の区切りを変える前後を、同じ指標（届く率、見る量、直す範囲のはみ出し、実用の別表記がない文節、→ の平均、切れ方の一貫性、打鍵）で比べる。評価セットは `eval/sets/te-aux.tsv`（公開の語だけ）。区切りの案を切り替える仕組みは持たない。測るのは、そのビルドの区切り。

```sh
# 変更の前のコミットで、結果の行を保存する
ikari-eval clause-ops --ranker full --rows-out /tmp/before.tsv
# 変更の後のコミットで、前との打鍵数の増減つきで流す（Mozc 版は --dict で辞書を替える）
ikari-eval clause-ops --ranker full --baseline /tmp/before.tsv
```

- 画面の規則は 3 通りを並べて出す: 今（main の Space）、新（ADR 0096。全体の一覧 ↓ も使う）、新(文節)（全体の一覧を使わない）。ADR 0096 の合否は「新」の列で見る。
- 「実用の目標」は、補助動詞と「ない」を漢字（居る、置く、無い など）に変える目標を除く。線引きは `eval/src/clause_ops.rs` の `PRACTICAL_AUX`（測定者の判断）。
- 「届く」は、各一覧 50 位までで区切り直し（Shift+←/→）なし。LM なし（既定）・学習なしで測る。LM ありは `--lm` などで足す（製品と同じモデル。ANE を使うので、susanoo と時間を調整する）。
- 読みの 1 位が `te-aux.tsv` の単位と合わないものは、標準エラーに SKIP と出して除く。

## LM ありの評価の測り方（ADR 0021 L3）

- `ikari-eval` は、`--lm` を付けると、最初の採点の前に LM を 1 回暖める（モデルの読み込みと Metal の初期化。`ZenzRanker::warm_up`）。暖機は呼び出し数・時間切れの統計に入らず、評価の数字に混ざらない。
- 締め切りは `--lm-budget-ms N --lm-deadline-ms N` で指定する（新しい欄は足していない）。省略すると、変換を始めた瞬間から `30ms + 6ms × 読みの文字数` で数える。これは実機のエンジンより短い（実機は打っている間の先行計算で LM を最大 300ms 待つ）。
  - 回帰の比較（`snapshot.sh`）: `2000`（時間切れ 0 を確かめる）。
  - エンジンを模す: 「Space を押すまでの間」の p10 = 100ms なら `--lm-budget-ms 100 --lm-deadline-ms 100`。
- 時間切れはマシンの混み具合で揺れる（ADR 0021 §2.4）。LM ありの数字には、`uptime` の load average を添える。

## 再生の評価（`ikari-eval replay`。ADR 0065 §3.4）

打鍵の間隔と Space までの間を実時間で再生し、製品と同じ `Engine`（先行計算、待ち行列、Space からの待ち）に Prefetch と Convert を送って、`LmReport.verdict` の内訳、LM が付いた率（LM_APPLIED）、1 位、Space から 1 ページ目までの p50 / p99 を出す。

```sh
# 遅くする指定（検証用。ikari-lm の dev-knobs。製品には入らない）: ranker.conf に
#   lm.debug_infer_scale = 3      # 実際の時間の k 倍にする（k−1 倍を足す）
#   lm.debug_infer_extra_ms = 0   # 固定の d ms を足す
cargo run --release -p ikari-eval --features lm-metal,replay-dev -- replay \
  --lm data/raw/zenz/<gguf> --ranker-config ranker.conf \
  --replay-seed 486 --replay-limit 150 --replay-settle-ms 1000
```

- 分位数の表は `eval/data/replay-quantiles.tsv`（ADR 0065 §1.3 の数字だけ。間は直線、端より外は端の値）。`--replay-quantiles` で替えられる。実機のログや学習は使わない。
- 行ごとの時刻の計画は「種 + 行 id」だけで決まる。同じ種・同じ `--replay-limit` なら、設定を替えても同じ行が同じ時刻で打たれる。種と設定は結果に出る。
- 実時間で流れる（1 行 約 2〜3 秒）。負荷で揺れるので、結果に出る負荷平均を記録し、2 回測る。
- 学習は一時ディレクトリ（利用者のデータは使わない）。確定は送らない。
