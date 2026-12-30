# ADR 0088: 開発用の道具を main に置く線引き — 公開してよい「口」だけを、既定オフの feature の中に書き起こす

- 状態: 決定（§0 と §12 の Q1〜Q3 は 2026-12-22 ユーザー決定。Q1〜Q3 は推奨どおり）
- 日付: 2026-12-22
- 対象: `ikari-lm`（scorer の口、ranker の生の入力の中継、計測の枠組み）、`ikari-stack`（LM の部品の組み立て）、`xtask`（`check` と `scan-product` の検査）。この ADR ではコードを変えない
- 前提: [ADR 0065](0065-lm-self-diagnosis.md) §3.4（検証用の遅延）、[ADR 0067](0067-windows-install-layout-and-launch-chain.md) §6（`dev-knobs`。開発用の口は feature で分けて製品に入れない）、[ADR 0072](0072-lm-cage-levels.md)（LM の檻）、[ADR 0077](0077-macos-lm-cage.md)（macOS の檻）、[ADR 0082](0082-own-reranker-model.md)（独自モデルは並べ替えだけ）、[ADR 0087](0087-total-cost-writeback.md) §3.1（口だけを `dev-knobs` に置く前例）、ADR 0085（ブランチ `feat/ikari-susanoo`。未マージ。採点のコードの置き場所）
- 判断の置き場所: すべて Rust（`lm`、`stack`、`xtask`）。Swift には何も足さない
- 関連: 元になった差分は実験用のブランチ `exp/susanoo-eval` の `lm`・`eval`・`stack`（読むだけ。マージも cherry-pick もしない）

## 0. 決まっていること（覆さない。2026-12-22 ユーザー決定）

1. 開発用の道具は main に置いてよい。ビルドのときに feature で有効・無効を切り替える（**既定オフ**）。
2. 「main には口だけを置き、susanoo 専用のものは susanoo 側から ikari に依存させる」案（案 A）は**廃案**。
3. 採点（推論）のコードの置き場所は ADR 0085 のまま（公開で書き起こし、依存の向きは `lm` → 採点の crate）。0085 の改訂・保留はこの ADR の対象外。
4. まず main に出すのは §3 の表の A（公開してよい口）だけで、**書き起こす**。実験用のブランチのマージ・cherry-pick はしない。
5. main に出さないもの: 実験用のブランチの `lm/src/susanoo.rs`（読み込みの記録がモデルの構造に触れうる）、`tools/susanoo-probe` の変換スクリプトと測定（構造と数値）、`fixtures/cases.json`。`stack/src/lm.rs` の manifest 名と組み立ての関数、`deny.toml` の非公開 crate の名前は、この ADR では持ち込まない（0085 の改訂で扱う）。
6. `fixtures/cases.json` と ADR 0085 の評価の文章の公開の可否は、0085 の改訂のときに決める。

## 1. 分かったこと（コードを読んで確かめたこと）

### 1.1 実験用のブランチの差分（`git diff main...exp/susanoo-eval -- lm eval stack`）

- **入力の約束**: `lm/src/config.rs` に `LmInput { Prompt, Raw }` を足し、`ZenzConfig` に `input` のフィールドを足している（構造体の形が変わる）。
- **scorer の 3 つの口**: `LmScorer` に既定の実装つきで `normalize_raw`（生の左文脈と読みを整える）、`nll_raw`（整えた入力で各候補の NLL）、`call_note`（最後の 1 回の記録の欄）を足している。既定は「この scorer は生の入力を受けない」誤り。feature で囲んでいない。
- **ranker の中継**: `lm/src/ranker.rs` で要求の中身を `Query::{Prompt, Raw}` にし、`Raw` のときはプロンプトを作らず、`Context::left_text` と読みをそのままワーカーへ送る。整える処理と記録は LM 1 回の時計の外。結果の数が候補の数と違えば捨てる既存の確認（`nlls.len() == req.candidates.len()`）はそのまま通る。偽の scorer の試験が `lm/src/ranker/tests.rs` にある。
- **計測**: `lm/src/delay.rs`（`dev-knobs` だけ）の `DelayedScorer` が 3 つの口を中継する（中継しないと、`dev-knobs` のビルドで生の入力が全部誤りになる）。`lm/src/timing_log.rs` は環境変数 `IKARI_LM_TIMING_LOG` があるときだけ、1 回ごとの時間と数を TSV に足す（文字数・件数・時間だけで、本文は書かない）。**feature で囲まずに常にコンパイルされている**。`llama.rs` にも計測の行が入っている。
- **持ち込めない形**: `lm/Cargo.toml` に、隣の非公開のリポジトリを指す `path` の optional 依存がある。optional でも `cargo metadata` と `Cargo.lock` の解決はその場所を読みにいくので、**公開の clone では解決に失敗する**。コメントに非公開側の ADR・issue の番号が書かれている。`eval/src/run.rs` には変換の前に空ける時間の環境変数がある（§3 の表で扱う）。

### 1.2 main の既存の継ぎ目

- `stack/src/lib.rs`: `LmParts = (Arc<dyn Ranker>, Arc<dyn LmHandle>)`。`Reuse.lm: Option<LmParts>` を `build_stack_with` に渡すと、モデルを読み直さずにその部品を使う。`LmHandle` は公開の trait で、実装 `ZenzHandle` は `stack/src/lm.rs` の中にあり外から作れない。
- `lm/src/ranker.rs`: `ZenzRanker::new(loader: LmLoader, cfg)` は公開。`LmLoader` は `LmScorer` を返す関数。
- `lm/src/host/serve.rs`: `serve(input, output, load, on_input_end)` は公開。`load` が返す `LmScorer` で、檻の子の側の採点を回す。往復の形式（`host/proto.rs`）はプロンプトの文字列と候補だけを運び、檻の親の側の scorer（`host/scorer.rs`）は `nll` だけを持つ。
- `core/src/ranker/mod.rs`: `Ranker::rank(&self, input, cands: &mut [Candidate])`。約束は「score に差分を足すだけ」だが、型の上では候補の中身を書き換えられる。
- `xtask/src/check.rs`: `PRODUCT_CRATES`（`ikari-core`、`ikari-lm`、`ikari-pipe`、`ikari-tip`）を `-p` で単独に `dev-knobs` なしで試験する（`--workspace` では feature が統合されるため）。
- `xtask/src/scan.rs`: `DEV_STRINGS`（開発用の環境変数などの文字列。`check/product.rs` のソースの検査も同じ語を使う）、`PROBE_MARKS` と試験 `probe_marks_are_found`（ASCII と UTF-16LE で探す）。Windows の配置（`scan/stage.rs`）と macOS の束（`scan/macos.rs`）の検査も同じ関数を使う。

## 2. 問題（この ADR で決めること）

- 実験用のブランチの道具を、公開の main に置ける形にする。線は「公開してよいか」で引く。口（関数の形と中継）は公開してよいが、モデルの構造に触れるもの、測った数値は置かない。
- 置いたものが**公開の clone を壊さない**こと（非公開のリポジトリがなくても解決・ビルド・試験が通る）。
- 置いたものが**配布物に入らない**ことを、運用の約束ではなく構造と検査で保証する。
- 外から渡せるものが ranker の内側（候補の並べ替え）に留まり、基本原則（入力を正とする、LM は並べ替えだけ、補完しない）を崩さないこと。

## 3. 決定 1: 線引き

| 区分 | 中身 | main に置くか | 置き方 |
| --- | --- | --- | --- |
| A 公開してよい口 | `LmInput`（Prompt / Raw）、scorer の 3 つの口（`normalize_raw`、`nll_raw`、`call_note`）、ranker の生の入力の中継と偽の scorer の試験、`delay` の 3 つの口の中継、`timing_log` の TSV の枠組み（時間・件数・文字数だけ）、LM の部品を `LmScorer` から組み立てる関数 1 つ（§6.2） | 置く | 書き起こす。すべて `dev-knobs` の中 |
| B 構造に触れるもの | 採点の実装、読み込みの記録、変換スクリプト、manifest 名と組み立ての分岐、非公開 crate の名前 | 置かない | 非公開側。採点の公開の書き起こしは ADR 0085 の改訂で |
| C 数値 | 測定の結果、試験の固定データ（`fixtures/cases.json`）、評価の文章 | 置かない | 非公開側。公開の可否は 0085 の改訂で |
| 対象外 | 変換の前に空ける時間の環境変数（`eval/src/run.rs`） | この ADR では置かない | 要るときは同じ規則（`dev-knobs`、§5 の印）で別に足す |

- feature の名前は新しく作らず、**既存の `dev-knobs` を使う**（`lm/Cargo.toml` の「名前はこの 1 つに統一する」と ADR 0067 §6）。`lm` と `stack` の `dev-knobs` の中に置く。
- 実験用のブランチで feature の外にあったもの（3 つの口、`timing_log`、`llama.rs` の計測の行）も、main では `dev-knobs` の中に入れる。
- **`ZenzConfig` の形は変えない**（ADR 0087 §3.1 と同じ考え。feature で構造体の形を変えると既存の試験の書き方に手が入る。kv の鍵も足さない）。入力の渡し方は、`dev-knobs` の中だけにある ranker の作り方（`ZenzRanker` の入口を 1 つ足し、`LmInput` を受ける）で決める。ranker の中の値は常に持つが、製品のビルドでは `Prompt` にしかならない。

## 4. 決定 2: 公開の clone を壊さない規則

1. main の `Cargo.toml` に、**非公開の crate を指す依存を置かない**。`path`、`git`、`[patch]`、`[replace]`、optional でも同じ（optional でも解決は場所を読む）。
2. **`Cargo.lock` に `susanoo` の文字を入れない**（大文字小文字を区別しない）。
3. 非公開の識別子（非公開側の ADR・issue の番号、リポジトリの名前と URL、ホームのパス）を、**コード・コメント・文書に書かない**。製品の crate（`lm`、`stack`）のコードとコメントには、非公開のモデルの名前も書かず、「生の入力を受ける scorer」と一般の言葉で書く。名前が出てよいのは、`xtask` の検査の印（§5）と ADR の文章だけ。
4. 1 と 2 は機械で止める: `cargo xtask check` に、(a) ワークスペースのすべての `Cargo.toml` の `path` 依存がリポジトリの根の下を指すこと、`[patch]`・`[replace]` が無いこと、(b) `Cargo.lock` に `susanoo` の文字が無いこと、を調べる段を足す（§12 Q2）。3 はレビューで見る（§8 の観点）。

## 5. 決定 3: 配布物に入らない保証

1. **既定オフ**: 口はすべて `dev-knobs` の中。製品のビルドは `dev-knobs` を付けないので、そもそも口が無い。
2. **`cargo xtask check` の `PRODUCT_CRATES`**: `ikari-lm` は今も `-p` で `dev-knobs` なしで試験している。足す口が `dev-knobs` の外に漏れると、ここで（または feature なしの clippy で）ずれが出る。`ikari-stack` に足す関数（§6.2）も `dev-knobs` の中なので、`PRODUCT_CRATES` は変えない。
3. **`cargo xtask scan-product` の印**（`xtask/src/scan.rs`。ADR 0067 §6）:
   - `DEV_STRINGS` に `IKARI_LM_TIMING_LOG` を足す（`check/product.rs` のソースの検査にも同じ語が効く）。
   - 新しい印の組 `DEV_LM_MARKS` を足す: 生の入力の口の誤りの文（`raw input is not supported`）と、`susanoo` の語（**ASCII の大文字小文字を区別せず**。crate の名前の `-`・`_` の形と型の名前を、非公開 crate の名前を書かずにまとめて捕まえる）。ASCII と UTF-16LE で探す。Windows の配置、macOS の束の検査にも、`find_probe` と同じ場所で流す。
   - 印に入れるのは **crate の名前・型の名前・識別子の文字列だけ**。数値、層や次元を推測できる語、ファイルの形式の語は入れない（印の一覧そのものが公開されるため）。
   - 試験は `probe_marks_are_found` と同じ形の `dev_lm_marks_are_found`: 製品の名前だけのバイト列では空、大文字小文字の混じった形と UTF-16LE の形で見つかる、`check_bytes` で 1 件の問題になる。`DEV_STRINGS` の試験に `IKARI_LM_TIMING_LOG` の 1 件を足す。

## 6. 決定 4: ranker の内側に限る

### 6.1 外から渡せる型

- 外（非公開側の道具）から ikari に渡せるのは **`LmScorer`（`LmLoader` 経由）と `LmParts`（`Reuse.lm` 経由）の 2 つだけ**。新しい登録の仕組み（名前で引く表、プラグインの読み込み、設定の鍵での切り替え）は足さない（YAGNI。使うのは非公開側の道具 1 つで、既存の 2 つの継ぎ目で足りる）。
- 渡す道筋は 2 つ:
  1. 同じプロセス（評価）: 非公開側の道具が `LmScorer` を作り、§6.2 の関数で `LmParts` を受け取り、`Reuse { lm: Some(parts), .. }` で `build_stack_with` に渡す。
  2. 檻の子（ADR 0077）: 非公開側の子の実行ファイルが `ikari_lm::host::serve(.., load, ..)` の `load` で自分の scorer を返す。**往復の形式はプロンプトだけを運ぶので、この ADR では生の入力を檻の中へ通さない**（往復の形式を変えない。§12 Q3）。

### 6.2 `LmParts` を組み立てる関数を 1 つ足す

- `stack` の `dev-knobs` の中に、`LmLoader` と `ZenzConfig` と `LmInput` から `LmParts` を返す関数を 1 つ足す（中で `ZenzRanker` と `ZenzHandle` を作り、`delay` の包みも今の組み立てと同じに掛ける）。
- 理由: `ZenzHandle` は外から作れないので、無いと非公開側が `Ranker` と `LmHandle` を自分で実装することになる。`Ranker` は型の上では候補の中身を書き換えられる（§1.2）。この関数を通せば、`LmParts` の中の `Ranker` は常に ikari の `ZenzRanker` になり、外のコードが触れるのは「候補ごとの NLL を返す」ところだけになる。
- 残る穴: `Reuse.lm` の型は任意の `Ranker` を受ける。型で閉じると既存の評価と試験に手が入るので閉じず、「`LmParts` は §6.2 の関数か既存の組み立てで作る」をこの ADR の規則とし、非公開側の道具のレビューで見る（§11 の推測）。

### 6.3 基本原則との整合

- **LM は並べ替えだけ**: 生の入力でも、返すのは候補ごとの NLL で、数が合わなければ捨てる（既存の確認）。候補は辞書から作ったものだけで、scorer は候補を足せない・消せない・書き換えられない。
- **入力を正とする、補完しない**: 読みと左文脈は scorer に渡すだけで、`normalize_raw` が整えた値は採点にだけ使い、変換の読み・候補・確定する文字には戻さない。
- **記録に本文を書かない**: `timing_log` と `call_note` の欄は、時間・件数・文字数・固定の語だけ。読みや左文脈の文字列は書かない（`call_note` の文書の約束にし、偽の scorer の試験で、ranker が本文を足さないことを確かめる）。

## 7. 確かめ方

1. **非公開のリポジトリのない新しい clone**: 一時の場所（隣に非公開のリポジトリが無い場所）に main を clone し、`cargo metadata --locked --format-version 1` が成功すること、`Cargo.lock` に差が出ないこと。そこで `macos/scripts/build.sh --signing team --release` のあと、**フルの `scripts/check.sh`** が `CHECK_EXIT=0` になること。統合の PR で 1 回行い、手順を PR に書く。
2. **製品の形**: `PRODUCT_CRATES` の `dev-knobs` なしの試験と clippy が通ること（既存の段）。`dev-knobs` なしの `ikari-lm` の公開の項目に、§3 の A が 1 つも出ないこと（`cargo doc` か、`cfg` の外に置いていないことのレビュー）。
3. **口の試験**（`dev-knobs` のとき）: 偽の scorer で、Raw のときプロンプトを作らず `normalize_raw` → `nll_raw` → `call_note` の順に呼ぶこと、整える処理が LM 1 回の時間に入らないこと、数の違う結果を捨てること、`normalize_raw` の誤りで辞書だけの順位に戻ること、`DelayedScorer` が 3 つを中継すること、生の入力を受けない scorer で Raw を使うと誤り（辞書だけの順位）になること。§6.2 の関数で作った `LmParts` を `Reuse.lm` に渡して変換できること。
4. **印の試験**: §5 の 3。
5. **既存の動き**: 既定（Prompt）の経路が変わらないこと（既存の ranker の試験と評価の `snapshot.sh` で 1 位が同じ）。

## 8. 実装の段取り（実装は、この ADR をユーザーが確認してから別に依頼する）

1. **契約コミット（リード、または code-editor 1 本）。印とその試験を先に入れる**: `xtask/src/scan.rs` の `DEV_STRINGS` への 1 語と `DEV_LM_MARKS` と試験、§4 の 4 の `check` の段と試験。次に `lm` の `dev-knobs` の中に `LmInput`、`LmScorer` の 3 つの口（既定の実装つき）、`ZenzRanker` の入口、`stack` の §6.2 の関数のシグネチャをスタブで入れる。印を先に入れるのは、後のレーンで漏れたものをその場で止めるため。
2. **レーン A（Sonnet。`lm` の ranker）**: `lm/src/ranker.rs`（`Query` と生の入力の中継、時計の外の整え）、`lm/src/ranker/tests.rs`（§7 の 3）。`host/` には触れない。
3. **レーン B（Sonnet。計測）**: `lm/src/timing_log.rs`（`dev-knobs` の中）、`lm/src/delay.rs` の中継と試験、`lm/src/llama.rs` の計測の行（`dev-knobs` の中）。
4. **レーン C（Sonnet。`stack`）**: §6.2 の関数の本体と、`Reuse.lm` に渡す試験。
5. **統合**: 衝突しないので統合ブランチ 1 本・1 回の CI。§7 の 1 の新しい clone での確認。
6. **Opus のレビューの観点**: (a) `dev-knobs` の外に口が漏れていないか、(b) 非公開の識別子・番号・パス・モデルの名前がコード・コメント・試験の固定データに無いか、(c) 印に数値や構造を推測できる語が無いか、(d) Raw の経路で本文が記録に出ないか、(e) 既定の経路のふるまいが変わっていないか、(f) `Cargo.toml` と `Cargo.lock` に外を指すものが無いか。

## 9. 結果

- 非公開側は、ikari の main を依存にして、`LmScorer` を 1 つ実装するだけで、同じプロセスの評価に生の入力の採点を差し込める。ikari 側に非公開のものへの依存は無い。
- 製品のビルドは何も変わらない（口が無い）。配布物に入っていないことは `scan-product` が文字列で確かめる。
- `dev-knobs` の中の口が増えるので、`PRODUCT_CRATES` の単独の試験の重みが少し増す。
- 失うもの: 生の入力を檻の中へ通す道は無い（§6.1 の 2）。非公開側の道具は当面、同じプロセスの評価で使う。

## 10. 検討した案

| 案 | 採らない理由 |
| --- | --- |
| 案 A（main には口だけ、専用のものは非公開側から依存） | §0 の 2。2026-12-22 に廃案 |
| 実験用のブランチをマージ・cherry-pick する | 非公開の場所を指す依存、非公開の番号のコメント、feature の外の計測が入る。§0 の 4 |
| 新しい feature（例: 生の入力専用）を作る | 開発用の口の名前を `dev-knobs` 1 つにそろえる既存の規則（ADR 0067 §6）と合わない。分けて得るものが無い |
| `ZenzConfig` に `input` を足し、kv の鍵で切り替える | 構造体の形が変わる。製品のビルドにも鍵の解析が入り、設定から Raw を選べる道が残る |
| 名前で scorer を引く登録の仕組みを足す | 使う道具は 1 つで、既存の継ぎ目で足りる（YAGNI） |
| 非公開側に `Ranker` と `LmHandle` を実装させる | 型の上で候補を書き換えられる `Ranker` を外に渡すことになる（§6.2） |
| 往復の形式に生の入力を足して檻の中でも使う | 檻の中で採点が動くかが未確認（§11）。往復の形式の変更は契約の変更で、今は使う人がいない |

## 11. 推測（確かめていないこと）

- 非公開側の採点が、ADR 0077 の檻の子（macOS）の中で動くか（特定の装置での推論が檻の制限の下で使えるか）は確かめていない。**この ADR の範囲外**。
- `ikari-eval` の lib に、外から `Reuse` を渡して既存の評価を回す入口が今あるかは確かめていない。無ければ、契約コミットで 1 つ足すか、非公開側の道具が `build_stack_with` を直接呼ぶ。どちらにするかは契約コミットで決める（登録の仕組みは足さない）。
- `Reuse.lm` に任意の `Ranker` を渡せる穴（§6.2）は、非公開側の道具が 1 つのうちは規則とレビューで足りると見ている。道具が増えたら型で閉じ直す。

## 12. ユーザーに聞くこと（推奨つき）

- **Q1. `scan-product` の印に `susanoo` の語（大文字小文字を区別しない）を入れてよいか。** 推奨: **入れる**。→ **決定（2026-12-22 ユーザー）: 推奨どおり。**語はすでに公開の ADR（0087 など）に出ている。非公開 crate の正確な名前を main に書かずに、crate の名前と型の名前の形をまとめて捕まえられる。入れない場合は、生の入力の口の誤りの文と環境変数の名前だけで見ることになり、採点の crate を誤って製品に入れたときに気づけない。
- **Q2. §4 の 1・2（外を指す依存、`Cargo.lock` の文字）を `cargo xtask check` の段で機械的に止めるか。** 推奨: **止める**。→ **決定（2026-12-22 ユーザー）: 推奨どおり。**実験用のブランチは実際に隣の場所を指す `path` 依存を持っていた。新しい clone での確認（§7 の 1）は統合のときの 1 回だけなので、毎回の check で止める。費用はファイルを読むだけの段 1 つ。
- **Q3. 生の入力を檻の中（往復の形式）へ通すのは、この ADR では行わず、ADR 0085 の改訂と、檻の中で採点が動くことの確認（ADR 0077）のあとに別に決める、でよいか。** 推奨: **別に決める**。→ **決定（2026-12-22 ユーザー）: 推奨どおり。**往復の形式は契約で、今は使う人がいない。今の main では、生の入力は同じプロセスの評価でだけ使う。
