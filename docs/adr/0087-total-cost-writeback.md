# ADR 0087: 辞書コストの書き戻し — dict-builder に「総額を指定して書き戻す口」を足す（項目 2）

- 状態: 承認（2026-12-19 ユーザー。§9 の Q1・Q2 は推奨どおり）
- 日付: 2026-12-19
- 対象: 辞書の作成（`dict-builder`、`xtask dict`）、辞書の形式の小さな純関数の置き場所（`dict-format`、`core::dict::overrides`）、評価（`ikari-eval align` との突き合わせ）。この ADR ではコードを変えない
- 前提: [ADR 0002](0002-phase1-architecture.md) §2 ①（変換は `cost + penalty`、文脈解析は `cost` だけ）、[ADR 0012](0012-new-word-dictionary.md)（notcore の扱い）、[ADR 0054](0054-matter-ken-connection.md)（件の連接の補正）、[ADR 0067](0067-windows-install-layout-and-launch-chain.md) §6（`dev-knobs`）、[ADR 0082](0082-own-reranker-model.md) §3（同じコード・同じ辞書で比べる）、ADR 0086（SudachiDict 20261015 への差し替え。別ブランチ `feat/sudachi-20261015`）
- 判断の置き場所: すべて Rust（`dict-builder`、`dict-format`、`xtask`）。Swift には何も足さない
- 関連: #717（項目 1: align の対抗）、#719（項目 3: 書き戻しのキー、項目 4: 再ビルドなしの上書き）、#720（align の `--timing`）

## 0. 決まっていること（覆さない。susanoo 側のユーザー決定と、2026-12-19 のユーザーの確認）

1. 書き戻しは **cost 据え置き、penalty = 目標の総額 − cost**。総額は辞書の `cost + penalty` で、複合語の加点と辺の規則は含まない（ADR 0002 §2 ①。文脈解析と BOS の選び方は cost だけを使うので、cost を動かさない）。
2. penalty は**負を許す**（形式は i16。ポリシーも負を出している）。
3. 総額が動きすぎないようにするのは学習側の正則化。ikari 側に総額の下限などの安全網は入れない。i16 の端（下 −32768、上は `IME_EXCLUDED − 1` = 32766。32767 は除外の印）は箱の制約として止める。
4. 辞書の版の更新（ADR 0086）とは**別のビルド・別の PR**。
5. 学習の道具は susanoo 側の `dictcost/` に置く。ikari-ime に置くのは口だけ。**学習した値と学習データはリポジトリにコミットしない**。
6. コードは Apache-2.0、辞書は CC BY-SA 4.0 のとおりに扱う。

## 1. 分かったこと（コードを読んで確かめたこと）

### 1.1 dict-builder の流れ（`dict-builder/src/lib.rs` の `build_with`）

1. `lex::LexAccumulator` が Core（`cfg.lex`）→ notcore（`opts.notcore_lex`。ABR の町名 `town_lex.csv`、外来語 `webwords_lex.csv` もここ）→ 住所の連なり（`opts.chain_lex`）の順に読み、`finish` で畳む（§1.3）。
2. ポリシーの前処理: 同じ読みの行どうしの値を先に配る。`kanji_peer_ranks` などの順位（chiVe の頻度だけ。penalty を見ない）、`kun::kun_infos`（`lemma_default_excess` は**ほかの表記の cost** の最小との差。penalty を見ない）、`compound_parts_ranks`（順位だけ）。
3. **penalty に依存する前処理は 2 つ**:
   - `place_peer_totals`（#223、`katakana_place_peer`）: 同じ読みの漢字の名詞の行の `cost + evaluate().penalty + BOS/EOS の連接` の最小を配る。
   - `default_cost_peer_totals`（ADR 0035 規則 H、`default_cost_homophone`）: 同じ読みの同音語の `cost + evaluate().penalty` を集めて、W の行に V の総額の最小を配る。
   どちらも、ほかの行の penalty を **その場で `policy.evaluate` して**求める（`penalties` の配列は見ない）。
4. 本体のループ（757〜776 行）: 行ごとに `evaluate` → `policy_stats.record` → `penalties.push(verdict.penalty)`。品詞の統計（`user_cost`）は `row.cost` だけを使う（penalty を見ない）。
5. `connection::apply`（ADR 0054）: `penalties` を**閾値の確認にだけ**使い（件と、読みケンの名詞の経路の差）、連接表に列を足し、**件の行の `left_id` を新しい ID に付け替える**。
6. 活用規則、`grammar.bin` の作成（連接表、品詞の記録）。penalty は入らない。
7. `entries`（`lexicon.rows` と `penalties` の組）→ `make_meta` → `encode_dict` → `system.dict`。

### 1.2 総額の定義とラティス

- ポリシーの penalty は `sum.clamp(i16::MIN, IME_EXCLUDED − 1)`（`policy.rs` 771 行）。ラティスは `cost.saturating_add(penalty)` で i16 に飽和する。
- 項目 4 の `penalty_for_target_total(cost, target)`（`core/src/dict/overrides.rs`。`dev-knobs`）は、目標が i16 の範囲、`target − cost` が i16 の範囲、かつ 32767 でないときだけ通す。このとき `cost + penalty = target` は i16 に収まり、**飽和しない**。だから「指定した総額 = ラティスのノードの総額（加点・辺の規則の前）」が厳密に成り立つ。書き戻しも同じ関数を使えば、項目 4 と一致する。

### 1.3 キーの一意性

- `finish` は (読み, 表記, left_id, right_id, pos_tmp) で並べて `dedup_by` し、優先の行 → Core → 安いコストの順で 1 行だけ残す。町名・外来語・連なりも `add_notcore_file` / `add_priority_notcore_file` で同じ `rows` に入るので、**同じ畳みを通る**。system.dict に入る行で、この畳みを通らない経路は見当たらない（絵文字・郵便番号は別のファイル）。
- `pos_tmp` は品詞の 6 列を連結した名前で intern した番号で、`finish` の `final_id` は品詞名の昇順の置換（1 対 1）。よって `(読み, 表記, left_id, right_id, pos_id)` は `lexicon.rows` の中で一意。
- 例外は `connection::apply` 後の件の行だけで、`left_id` が新しい列の ID になる（他の行と同じ値にはならない）。align の出力は最終の ID を持つので、**キーは apply 後の行で引く必要がある**。
- 畳みで落ちた行（重複のうち高い方、規則 1〜6 で捨てた行）はキーで指せない（NotFound になる）。

### 1.4 そのほか

- `make_meta` は日時を入れず、並びは入力と全キーの整列で決まる。`dict_id` は index・entries・strings・lemma から計算し、meta は含まない（`dict-format/src/dict.rs` の `compute_dict_id`）。
- dict-builder は製品のバイナリに入らない（`core`、`engine`、`engine-ffi`、`cli` からは dev-dependency。`eval` は依存）。リリースの workflow は `cargo build --release --locked -p ikari-dict-builder`（feature なし）と `cargo xtask dict` で辞書を作る。
- 上書き表の形式は、`ikari-eval align --overrides` と `resolve-keys` がすでに決めている（`eval/src/resolve_keys.rs`）: ヘッダ行あり、列 `reading`・`surface`・`left_id`・`right_id`・`pos_id`・`target_total`、列の順は自由、`#` 始まりと空行は飛ばす、行番号は 1 始まり（コメントを数える）。
- `vectors.bin` は `dict_id` と組でしか使えない（ADR 0058 §1.3）。penalty を変えると entries が変わるので `dict_id` も変わる。

## 2. 推測（確かめていないこと）

- 実辞書で、ベースの `dict_id` を求めるための 2 回目の `encode_dict` は 1〜2 秒程度（`scripts/build-dict.sh` 全体が 4.4 秒という ADR 0086 の値から）。測っていない。
- 学習の値を入れた辞書でも、件の補正の閾値（ADR 0054 §6.1）が実際に効かなくなる組み合わせは少ない。§3.4 のとおりレポートで見えるようにする。

## 3. 決定

### 3.1 入口: `--total-overrides <tsv>`。`dev-knobs` の中だけ

- dict-builder に feature **`dev-knobs`（既定オフ）** を足し、その中だけに、表の読み込みと適用、ライブラリの入口 `build_with_total_overrides(cfg, opts, table)`、CLI の `--total-overrides <tsv>` を置く。`BuildOptions` には足さない（構造体の形を feature で変えない。既存のテストの構造体の書き方に手を入れずにすむ）。
- 理由: 製品の辞書（リリースの workflow、`scripts/build-dict.sh`、`cargo xtask dict` の既定）を作るバイナリは feature なしでビルドされるので、**そもそも口が無い**。「上書き表を使っていないこと」を運用の約束ではなく構造で保証できる。core の項目 4 と同じ置き場所の考え（ADR 0067 §6）にもそろう。
- `xtask dict` に `--total-overrides <tsv>` を足す。指定したときだけ dict-builder を `--features dev-knobs` でビルドして渡す。指定がなければ今と同じ（feature なし）。
- `penalty_for_target_total` と `TargetError` は `ikari-dict-format` に移す（feature なし。`IME_EXCLUDED` と同じ場所に、除外の印の規則を置く）。core は今の名前で再公開する（`dev-knobs` のまま。eval からの見え方は変えない）。dict-builder は core に依存しないので、こうしないと同じ計算が 2 か所になる。純関数で、使わなければリンクされないので、製品への影響は無い。
- 表の読み込み（TSV の解析）は dict-builder に持つ（eval の `load_key_rows` は core の `WordKey` に依存するため共有しない）。規則は `resolve_keys.rs` と同じにし、§3.6 の突き合わせのテストで**同じファイルを両方に読ませて**形式のずれを止める。

### 3.2 上書き表の形式

- 列: `reading`、`surface`、`left_id`、`right_id`、`pos_id`、`target_total`（`ikari-eval align --overrides` と同じファイルをそのまま渡せる）。キーは項目 3 の `WordKey` と同じで、index は使わない。
- **ベースの辞書の印を必須にする**: 表の先頭（ヘッダより前）に `#! base_system_dict_id=0x…`（16 進 16 桁）の行を置く。eval の解析器は `#` 始まりを飛ばすので、同じファイルを `align --overrides` にも使える。dict-builder は、上書きなしで作った場合の `dict_id`（ベース）を計算し、一致しなければ止める。
  - 理由: 版を上げた辞書（ADR 0086）では、20260723 で学習した表のキーの大半がそのまま当たる（実質の差は数百〜千数百行。ADR 0086 §1.1）。キーの照合だけでは、**古い辞書で学習した値が黙って新しい辞書に入る**。総額は同じ読みのほかの行の総額との相対で学習した値なので、辞書が違えば意味が無い。ユーザーの確認が要る（§9 Q1）。
  - ベースの印は、align のメタ行の `system_dict_id` から取れる。項目 4（再ビルドなしの上書き）で align するときも、報告される `system_dict_id` はベースの辞書のもの。学習を何回まわしても、**表は常にベースの辞書に対する全量の総額**とする（差分を積み重ねない）。

### 3.3 適用の位置と順序（受け入れ条件 2・3・5）

- 適用は **`connection::apply` のあと、`entries` を作る前**（今の 785 行と 838 行の間）に 1 段だけ置き、`penalties[i]` を差し替える。
  - キーは件の付け替え後の `lexicon.rows` で引く（§1.3）。
  - `place_peer_totals`、`default_cost_peer_totals`、本体のループ、`connection::apply` の閾値は、**すべてポリシーが導いた値**のまま計算する。上書きはそれらのあとなので、指定のない行の penalty は構造上変わらない（受け入れ条件 3）。
  - 理由: (1) 指定した行の値が、同じ読みの別の行の penalty を動かすと、学習側が見ていない非局所の効果が出て、学習した総額と出来上がりの総額がずれる。(2) align（項目 4 の層を被せたもの）も、ほかの行は元の penalty のまま。同じにしないと §3.6 の突き合わせが成り立たない。学習側が、規則 H の W と V の関係や、カタカナの地名と漢字の地名の関係を保ちたいときは、両方の行を表に書く。
- `kun_lemma_default` は、ほかの表記の **cost** にだけ依存する（§1.1 の 2）。cost は変えないので、順序にかかわらず影響しない。`cheap_rare_homophone` は行自身の cost、順位の述語は chiVe の頻度だけで、影響しない。
- 変えないもの: cost、`grammar.bin`（連接表、品詞の記録の `user_cost`、BOS の選び方）、件の補正の δ と付け替え。**上書きの有無で `grammar.bin` はバイト単位で同じ**になる（テストで確かめる）。
- `policy_stats`（`dict-policy-report.md` の既存の節）はポリシーの値で数える（上書き前）。上書きは別の節に出す（§3.5）。

### 3.4 止めるもの（受け入れ条件 4。すべて行番号つき。1 件でも失敗したら何も書かない）

| 誤り | 扱い |
| --- | --- |
| 表が空（データ行が 0） | 止める（指定したのに何もしない、を黙って通さない） |
| `base_system_dict_id` の行が無い・形が違う・ベースと合わない | 止める（期待した値と実際の値を出す） |
| ヘッダに必須の列が無い、数値でない、空の値 | 止める |
| キーが見つからない | 止める（畳みで落ちた行、件の付け替え前の ID もここ） |
| キーが複数の行に当たる | 止める（§1.3 で起きないはずだが、黙って 1 つを選ばない） |
| 除外済み（ポリシーの値が `IME_EXCLUDED`）の行 | 止める |
| 目標が i16 の範囲外、`target − cost` が i16 に収まらない | 止める（`TargetError::OutOfRange`） |
| penalty が 32767 になる | 止める（`TargetError::ExcludedMarker`） |
| 同じキーが 2 回 | 止める（前の行番号も出す） |

- 件の補正の閾値（ADR 0054 §6.1）はポリシーの値で確かめる（今と同じ）。上書き後の値で補正が効かなくなった場合は、止めずにレポートに出す（学習側の結果であって、ikari の誤りではないため。§0 の 3）。

### 3.5 記録（受け入れ条件 7）

- 上書きがあるときだけ:
  - `system.dict` のメタに `total_overrides=<sha256 の先頭 16 桁>:<行数>:<base_system_dict_id>` を 1 行足す。
  - `xtask dict` の `BUILD_INFO` に、表のファイル名（basename だけ）、sha256、行数、ベースの印を書く。辞書が最新かどうかの判定（作り直しを飛ばす条件）に、表の sha256 を含める（含めないと、表を替えても古い辞書が残る）。
  - `dict-policy-report.md` に「総額の上書き」の節: 行数、penalty の正・負・0 の件数（`ikari-eval align` のメタと同じ数え方）、ポリシーの値との差（上書き − ポリシー）の最小・中央値・最大、差の絶対値が大きい上位 20 行、件の補正の閾値を上書き後の値で計算し直した値（§3.4）。レポートは `data/build/` に出るもので、コミットしない。
- 上書きがないときは、`system.dict`、`grammar.bin`、`BUILD_INFO`、レポートとも**今とバイト単位で同じ**。feature を付けてビルドしたバイナリでも、オプションを渡さなければ同じ（テストで確かめる）。
- 決定性: 同じ入力・同じ表なら同じバイト（日時を入れない。表は辞書の行への写像としてだけ使い、表の行の順は出力に影響しない）。

### 3.6 確かめ方（受け入れ条件 3・6・7）

1. **dict-builder の結合テスト**（小さな lex の固定データ）: 上書きなしとありで 2 回ビルドし、system.dict の全エントリを読んで比べる。cost は全行同じ、指定のない行の penalty は同じ、指定した行は `target − cost`、`grammar.bin` は同じバイト。固定データに次を入れる: カタカナの地名の行（`katakana_place_peer`）の基準になる漢字の地名の行を上書きする、規則 H の V の行を上書きする（W の行が変わらないこと）、件の行を付け替え後の `left_id` で上書きする（付け替え前の ID は NotFound）、notcore の行と連なりの行、負の目標、i16 の両端。§3.4 の表の誤りを 1 つずつ。
2. **上書きなしのバイト一致**: `build_with` と、feature つきのバイナリでオプションなしの出力が同じ。同じ表で 2 回ビルドして同じバイト。
3. **突き合わせ（eval のテスト。項目 4 の TODO を閉じる）**: 小さな辞書 A に表を項目 4 の層で被せて align した結果と、同じ表で作り直した辞書 B を層なしで align した結果で、`top1`・`gold`・`competitor` の `total` と、語ごとの `cost`・`penalty`・`node_cost` が一致する。同じ TSV ファイルを両方に読ませる（形式のずれもここで止める）。`core/src/dict/overrides.rs` と `eval/src/align.rs` の TODO を消す。
4. **実辞書での 1 回の確認**（自動化はしない。手順を PR に書く）: 別の `--data`（ユーザーの `data/` を上書きしない）で `cargo xtask dict` を上書きなしとありで流す。表は人工の 20 行ほど（§3.6 の 1 と同じ種類の行を実辞書から選ぶ。学習した値は使わない）。2 つの system.dict の全エントリを比べる小さな確認（`--real` の ignored テストで、2 つの辞書のディレクトリを環境変数で受ける）で、指定のない行の penalty が全行同じで、指定した行だけが変わったことを数で出す。`grammar.bin` の sha256 が同じことも見る。

## 4. ADR 0082 §3（同じコード・同じ辞書）と ADR 0086 との関係

- 書き戻した辞書は、ADR 0082 §3 の意味で**別の辞書**として扱う。辞書を変えたら（版の更新でも、書き戻しでも）、zenz のベースラインをその辞書で測り直して固定し、susanoo の評価をやり直す。**新旧の辞書の数値を混ぜない**。どの辞書をベースラインの基準にするかは §9 Q2。
- 順番: ADR 0086（20261015）の辞書をベースにして、susanoo 側が測り直す → その辞書の `system_dict_id` を印にして学習する → この口で書き戻す。20260723 の辞書で学習した表は、§3.2 の印で止まる。
- 学習データと評価の入力を分ける: susanoo の評価セット、3,488 文の固定セット、AJIMEE、ikari-ime の `eval/sets/` は、辞書のコストの学習に使わない。susanoo 側のデータや評価セットの文は、ikari-ime の辞書にも学習にも入れない。ikari 側では中身を見られないので、表の sha256 とベースの印を記録して、どの表でどの辞書を作ったかを後から追えるようにするところまでを持つ。
- 0.1.0 は書き戻しなしの 20261015 の辞書で出す（ADR 0086 §0 の 5）。この口は 0.1.0 に影響しない（製品のビルドには口が無い）。

## 5. 配布（この ADR では決めない）

- この ADR が決めるのは**口だけ**。学習した値を入れた辞書を配るかは、別の ADR で決める。そのとき決めること: 配る辞書の出どころの説明と CC BY-SA 4.0 の表示（`THIRD_PARTY_NOTICES.md`、`docs/dist-notices/NOTICE.txt` の見直し）、学習した値の集合そのもの（学習データから導かれた値）の扱いとライセンス、リリースの workflow がその表をどこから取り、どう照らすか（ADR 0080 §9 の固定の sha256 と同じ形か）、`vectors.bin` と話題のクラスタの指紋（ADR 0086 §0 の 7）の作り直し。
- それまでは、学習した値と学習データはリポジトリにコミットしない（§0 の 5）。テストの固定データの表は人工の値だけにする。

## 6. 検討した案

| 案 | 採らない理由 |
| --- | --- |
| cost を動かす（総額 = cost のまま書く） | 文脈解析と BOS の選び方が変わり、`grammar.bin` の `user_cost` も動く。§0 の 1 と合わない |
| 上書きを本体のループで `verdict.penalty` に差し替える（peer の計算にも上書きの値を使う） | 指定のない行の penalty が動き、受け入れ条件 3 と、項目 4 との一致（§3.6 の 3）が崩れる。件の行は apply 前で、キーが align の出力と合わない |
| 上書きを通常のオプション（feature なし）にする | 製品の辞書のビルドで使っていないことを、運用の約束でしか守れない。使う人は susanoo の開発だけ |
| 上書きを `BuildOptions` のフィールドにする（feature で形を変える） | feature の有無で構造体の形が変わり、既存のテストの書き方に手が入る。入口の関数を分ければ足りる |
| `penalty_for_target_total` を dict-builder に写す | 同じ規則が 2 か所になり、除外の印や範囲の扱いがずれうる |
| TSV の解析を `dict-format` に移して共有する | `WordKey`（core）ごと動かすことになり、形式の crate に開発用の入力を持ち込む。同じファイルを両方に読ませるテストで足りる |
| ベースの印を求めない（キーの照合だけ） | 版の違う辞書で学習した表の大半が黙って当たる（§3.2） |
| ikari 側に総額の下限・変化量の上限を置く | §0 の 3（学習側の正則化） |

## 7. 結果

- susanoo 側は、`ikari-eval align`（ベースの辞書 + 項目 4 の層）で学習し、同じ表で `cargo xtask dict --total-overrides` を流せば、同じ総額の辞書が得られる。
- 製品の辞書のビルドは何も変わらない（口が無い）。
- dict-builder に feature が 1 つ増える。CI で feature なしのビルドと clippy が通ることを保つ必要がある（§8 の 4）。
- 書き戻した辞書は `dict_id` が変わるので、`vectors.bin` は同じビルドで作り直す（`xtask dict` は今もそうしている）。

## 8. 実装の計画（実装は、この ADR をユーザーが確認してから別に依頼する）

1. **契約コミット**（リード、または code-editor 1 本）: `penalty_for_target_total` と `TargetError` を `dict-format` に移し、core から再公開（既存のテストはそのまま通る）。dict-builder の `Cargo.toml` に `dev-knobs = []`、`eval` の dev-dependency で `ikari-dict-builder` に `dev-knobs` を付ける。`build_with_total_overrides` のシグネチャと、表の型（`TotalOverrideTable`、行番号つきの誤りの型）をスタブで入れる。
2. **レーン A（Sonnet。dict-builder）**: 持つファイルは `dict-builder/src/total_overrides.rs`（新規。解析、ベースの印の照合、解決、適用、レポートの節）、`dict-builder/src/lib.rs`（適用の 1 段、ベースの `dict_id` の計算、メタの 1 行）、`dict-builder/src/main.rs`（CLI）、`dict-builder/tests/total_overrides.rs`（§3.6 の 1・2）。`policy.rs`、`connection.rs`、`lex.rs` は変えない。
3. **レーン B（Sonnet。xtask と eval）**: `xtask/src/dict.rs`（オプション、feature つきのビルド、`BUILD_INFO`、最新の判定に表の sha256）、`eval/tests/`（§3.6 の 3。レーン A のマージ後に統合ブランチで）、`core/src/dict/overrides.rs` と `eval/src/align.rs` の TODO の削除、§3.6 の 4 の ignored テスト。
4. CI: `scripts/check.sh` が dict-builder を feature なしでもビルド・clippy しているかを確かめ、無ければ足す（`cargo test --workspace` では eval の dev-dependency で feature が有効になるため、feature なしの形が検査から漏れうる）。リリースの workflow の `BUILD_INFO` に上書きの行が無いことを確かめる 1 行（任意。`.github/workflows/` なのでリードが行う）。
5. 統合: 1 本の PR（衝突しないので統合ブランチ 1 本）。フルの `scripts/check.sh` と、§3.6 の 4 の実辞書の確認 1 回。辞書の版の更新（ADR 0086）の PR とは混ぜない。
6. **Opus のレビューの観点**: (a) 上書きが peer の計算・件の閾値・品詞の統計に漏れていないか（適用の位置）、(b) キーを件の付け替え後で引いているか、(c) 上書きなしでバイト単位で同じか（feature あり・なしの両方）、(d) §3.4 の誤りが全部、行番号つきで止まり、途中まで書いた出力を残さないか、(e) feature なしで口が本当に無いか（CLI の help にも出ない）、(f) `xtask` の最新の判定が表の変更を拾うか、(g) テストの固定データに学習した値が入っていないか。

## 9. ユーザーの確認が要る点

**決定済み（2026-12-19）**: Q1 = ベースの辞書の印を必須にする（推奨どおり）。Q2 = 判定と中間の関門には配る候補の辞書を使い、zenz のベースラインをその辞書で測り直して固定する。学習の途中の辞書での比較は susanoo 側の内部の測定とし、ADR 0082 の数値に混ぜない。書き戻しなしの辞書の zenz の値は参考として残す（推奨どおり）。以下は、決めたときの記録。

- **Q1. 上書き表にベースの辞書の印（`#! base_system_dict_id=0x…`）を必須にするか。** 推奨: **必須にする**。版を上げた辞書では古い表のキーの大半がそのまま当たり、キーだけでは間違いを止められない（§3.2）。susanoo 側には、align のメタ行の `system_dict_id` を表に書き写す手間が 1 つ増える。
- **Q2. ADR 0082 §3 の「同じ辞書」の基準を、書き戻しのどの段階の辞書にするか。** 推奨: **組み込みの判定（§3.2）と中間の関門で使う辞書は「配る候補の辞書」（書き戻しを入れるなら入れた辞書）とし、zenz のベースラインをその辞書で測り直して固定する。学習を回す途中の辞書の比較は susanoo 側の内部の測定とし、ADR 0082 の数値に混ぜない。** あわせて、zenz を書き戻しなしの辞書で測った値も参考として残す（書き戻しそのものの効き目を見るため）。
