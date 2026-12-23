# ADR 0089: 製品の LM を自作の並べ替えモデル ikari-reranker にする。zenz は開発用のビルド時の feature にする。別プロセスでの動かし方、計算の装置、モデルの置き場、同梱、名前

- 状態: 提案（§0 は 2026-12-24 ユーザー決定。§19 の Q1・Q2 は未回答。§8 と §11 の一部は実測（§16）が済むまで仮）
- 日付: 2026-12-24
- 対象: `ikari-lm`（LM の子 `ikari-lm-host`、子との取り決め、檻役との取り決め、ranker）、`ikari-resource`（`resource/src/models.rs`）、`engine`（使えるモデル、起動の要求、照合、設定、自己診断）、`stack`、`core`（ranker の並びの名前）、`proto/`（`LmDevice` ほか）、`shell-core`・`shell-ffi`・`macos/Sources/IkariSettings`（表示と設定）、`eval`・`cli`、`xtask`（アーカイブ、`data fetch`、`scan-product`）、`macos/scripts/`・`scripts/`、`.github/workflows/`（macOS）、文書。新しい公開リポジトリ `ikari-zen/ikari-reranker`。この ADR ではコードを変えない
- 前提: [ADR 0060](0060-user-selectable-lm-model.md)、[ADR 0065](0065-lm-self-diagnosis.md)、[ADR 0069](0069-distribution-authenticity.md)、[ADR 0072](0072-lm-cage-levels.md)（§5 エンジンに推論を入れない、§6 モデルのパスはエンジンが決める）、[ADR 0074](0074-lm-inference-cancel.md)、[ADR 0076](0076-ikari-data-contract.md)、[ADR 0077](0077-macos-lm-cage.md)、[ADR 0080](0080-bundle-model-and-dictionary.md)、[ADR 0082](0082-own-reranker-model.md)、[ADR 0087](0087-total-cost-writeback.md)、[ADR 0088](0088-dev-hooks-in-main.md)、ADR 0085（ブランチ `feat/ikari-susanoo`。未マージの提案。檻の子で動かす形、採点の crate、取り決めの版 3）
- 判断の置き場所: すべて Rust（モデルの表は `ikari-resource`、使えるモデルと起動の要求と計算の装置の判断は `engine`、読み込み・採点・装置の判定は `ikari-lm-host`、アーカイブ・取得・照合・束への配置は `xtask`、表示の語と設定の項目は `shell-core`）。`build.sh` と `release.yml` は `xtask` を呼ぶだけ。Swift は Rust が返す語と項目を出すだけ（今の「言語モデル（zenz）」などの固定の語を消す）
- 関連: #99（0.1.0）

## 0. ユーザーの決定（2026-12-24。覆さない）

1. **製品の LM は ikari-reranker（内部名 susanoo）に確定**。zenz は開発用だけで、ビルド時の feature `lm-zenz` で選べる。**製品のビルドには llama.cpp が入らない**（理由: モデルを入れると重くなる）。
2. 0.1.0 は macOS だけ（Windows は 0.2.0）。**Windows の zenz の前提は今回触らない**。
3. 0.1.0 は ikari-reranker を dmg に**同梱するだけ**。アプリからの取得（`ikari-data model fetch` のプリセット）は ikari-reranker に対応させない。
4. 0.1.0 の辞書は**書き戻し版**（ADR 0087）。書き戻した辞書は特定のモデル（種 A）の候補で学習したもので、組の照合は実装に無い。**組で入れ替える必要がある**（照合を足すかは別に決めてよい。§12）。
5. 公開リポジトリは **`ikari-zen/ikari-reranker`**（新規。非公開の学習のリポジトリはそのまま）。配布は **GitHub Release を正**（「変更できない」設定）、Hugging Face は同じ中身の写し（URL はコミット固定）。ikari-ime の xtask は **Release だけから取る**。いずれ学習側の本体も公開してよい場所。
6. 名前: モデル名は ikari の名を継承する（`ikari-reranker-130m-r1` など）。susanoo は内部名称で、**製品の中から消す**（ファイル名、形式の識別子、feature 名、crate 名、ログの語、設定の ID）。`xtask/src/scan.rs` の `DEV_LM_CRATE_WORD` は検査として残す。
7. 製品が読むのは **int8 の compiled だけ**。fp16 は dmg に入れず、同じ Release の別アーカイブとして置くだけ（ファイル名に精度を入れる）。ikari-ime のビルドは fp16 を参照しない。
8. モデルの版は `<大きさ>-r<N>` のタグで、上書き禁止。差し替えは「新しいタグ → ikari-ime の表を直す PR → snapshot の全セットで 1 位が悪化しないこと」。国会会議録を学習に含むかは**調査中で未決**なので、名前・タグ・manifest の形は、含む・含まないのどちらでも変わらない設計にする。
9. **0.1.0 は 130m だけ**。70m は後の版。
10. モデルの JSON の `training.code.commit`（非公開の学習のリポジトリのコミット番号）は**残す**（出どころの証明）。
11. **別プロセスで動かすことを続ける**（ikari 本体の安定性のため）。LM の子（`ikari-lm-host`）と檻役（`IkariLMCage.xpc`）の仕組みは残し、子の中身を llama.cpp から Core ML の ikari-reranker に替える。製品から外すのは llama.cpp（と `lm-zenz` の分）だけ。エンジンは推論を持たない（ADR 0072 §5）。
12. クラス・型・ranker の名前（`ZenzRanker`・`ZenzConfig`・`ZenzHandle`、ranker の並びの名前 `"zenz"` など）は**中立にする**。名前の案と、ranker の並びの名前・`zenz.*` のキーの移行の手順はこの ADR で書く（§10）。
13. 設定の既定値（先行計算の締め切り 300ms、予算 30〜300ms、`alpha`、`idle_unload`）は **ikari-reranker の実測で決め直す**（掃引は LM あり・なし）。測る前の値は**暫定**（§11）。
14. 0.1.0 では、自由指定（`lm.model`、`user-*.gguf`）、取得の画面と機能の印（`urlModelFetch`）、`shell-core`・`shell-ffi` の `zenz-small` のプリセットと `--format zenz` を**外す**。
15. CLI と eval の `--lm <GGUF>` は、**ikari-reranker を入口にする形に変える**（gguf の zenz は `lm-zenz` の中だけ）。
16. 案内「GPU が使えないため、言語モデルは CPU で動いています」と、開発者向けの `developer.lm_status` の GPU/CPU の表示を**変える**。案内は、Neural Engine が使えず CPU で動いているときだけ「Neural Engine が使えないため、CPU で動いています」にする。`developer.lm_status` には**要求した装置と実際の装置**（CPU、GPU、Neural Engine）を出す（実機のログで、要求と実際が食い違うことがあったため）。
17. **ikari-reranker を GPU で動かすモードを足す**（Core ML の計算の装置を CPU と GPU にする）。**人手で切り替えるスイッチだけ**にする。位置づけは「Neural Engine の使用率が高いときの保険」で、既定は Neural Engine、GPU は逃げ道。**自動の切り替え（Neural Engine で遅いときに次の変換から GPU）は採らない**（切り替えに読み込みの時間がかかるため。将来やるなら別の ADR）。

## 1. 分かったこと（コードと書き出しを読んで確かめたこと）

### 1.1 main の今

- `resource/src/models.rs`: 表は `MODEL_PRESETS` の 1 つで、行は zenz-v3.2 small だけ。形は「1 ファイル + 取得元 + profile」。同じ URL と sha256 が `xtask/src/data/fetch.rs` にもあり、`models.rs` の試験がソースの文字列で一致を見ている。xtask はすでに `ikari-resource` に依存している。
- LM の子との取り決め（`lm/src/host/proto.rs`、版 2）: 標準入出力の枠（上限 1MiB）。親 → 子は `Score { id, prompt, candidates }` と `Cancel { id }`。子 → 親は最初に `Ready { version, device, gpu, devices }` か `Failed { kind: Load }`、以後は要求ごとに `Scores { id, nll }` か `Failed`。装置の語は `Unknown・Cpu・Gpu`。
- 檻役との取り決め（`lm/src/host/cage.rs`）: モデルは**エンジンが開いた 1 つのファイルを fd 3** で子に渡す。子の引数は檻役が固定の語から組む（`--model /dev/fd/3`、GPU の扱いは `CageGpu`）。
- 監督（`lm/src/host/scorer.rs`）: 準備の締め切り 60 秒、要求の締め切り 30 秒、連続 3 回の失敗で諦める。GPU の子が続けて落ちたら CPU だけの子で試し直す。
- `proto/ikari/engine/v1/engine.proto`: `LmState`（無効・読み込み中・準備済み・失敗）、`LmDevice`（未指定・CPU・GPU）。
- `scan`: 同梱のデータの `models/` には表の zenz だけを許す。LM の子だけは llama.cpp の印を許す。`DEV_LM_MARKS`（`raw input is not supported` と `susanoo`）は実行ファイルにだけ当てる。
- feature: `stack`・`engine`・`engine-ffi`・`eval`・`cli` の `lm` が zenz（llama.cpp）、`lm-metal`・`lm-vulkan` がその上。`ikari-lm` は `llama`・`metal`・`vulkan`。
- `release.yml`: 0.1.x のタグでは Windows を流さない。macOS の job は `raw/zenz` を束に入れる。
- zenz を前提にした所の洗い出し（リードが作った表。機械的な仕分けで約 2,000 行、主な行だけ人が読んだ）: モデルの表・ID・キー、画面の語、llama.cpp と gguf、Windows と NPU の測定、語だけの要確認、残す側。§14 は、そのうち macOS の製品の経路に関わるものを方針でまとめた。

### 1.2 実験用のブランチ（`exp/susanoo-b`。手元だけ）

- ikari-reranker を**エンジンのプロセスの中で**読む（`stack/src/lm.rs` の分岐。別プロセスの指定では誤り）。モデルはエンジンの XPC の `Resources/susanoo/<run_id>/`。
- 採点の crate は隣の非公開の場所を指す `path` 依存（ADR 0088 §4 で main には置けない）。
- 実機の観察（基準機）: 読み込みは 3 つの形（M・L・XL）を順に温め、合わせて**数十秒**（準備の締め切り 60 秒に近い）。要求した装置は CPU と Neural Engine、ログの装置の語は CPU（要求と実際の表示が食い違う）。具体の値は公開の文書に書かない（ADR 0088 §3 の C）。
- 名前に susanoo が残る所: feature `lm-susanoo`・`susanoo`、`resource/src/susanoo.rs`、`engine/src/susanoo_model.rs`、設定の ID `susanoo-70m`・`susanoo-130m`、`Resources/susanoo/`、印 `.loading-susanoo`、ログの語、書き出しのファイル名と JSON の形式の識別子。

### 1.3 書き出しの中身

- 1 モデルは 7 ファイル: 入出力の記述の JSON、モデルの記述の JSON、`tokenizer.model`、`compiled/<名前>-int8.mlmodelc/` の 4 ファイル（`model.mil`、`coremldata.bin`、`analytics/coremldata.bin`、`weights/weight.bin`）。fp16 は別の `.mlmodelc`。
- 入出力の記述: 1 回の候補の上限（k）32、左文脈の窓 64、3 つの形（M・L・XL）、点の向き（小さいほど良い。zenz の NLL と同じ向き）。
- 学習側の走査（130m の int8・fp16）: 手元のパス、ユーザー名、メール、非公開の組織名は 0 件。名前の文字列は 2 つの JSON の 9 か所だけ。こちらでも 130m の int8 の 4 ファイルに susanoo の語とホームのパスが無いことを確かめた。
- 学習側の改名の方法（回答。実装は学習側の了解のあと）: **再変換なしの詰め替え**。ディレクトリ名と 2 つの JSON の名前を書き換え、モデルの記述の新しい sha256 を入出力の記述に入れ直す。`run_id` と `code.commit` は残し、元の 2 つの JSON の sha256 を `source` の欄に足す。`weight.bin` と mlmodelc の中は変わらない。2 つの JSON の sha256 は変わる。

### 1.4 ADR 0085 との関係

- 0085 は、檻の子で動かす（§3）、檻役の束の中のプリセットを ID で指す（§3.2）、取り決めの版 3（§3.3）、採点のコードをこのリポジトリで書き起こす（§4）、M を先に Ready にする（§6.3）、アイドルの解放をしない（§6.4）、装置の語 `Npu`（§7）、組の照合（§13）を書いている。§0 の 11 はこの線と同じ。
- この ADR は 0085 のうち、名前、zenz の扱い、取得元（K2）、同梱のモデルの数を改め、子の形と計算の装置を §8 で具体にする。

## 2. 問題

1. llama.cpp を製品から外し、同じ子と檻で Core ML のモデルを動かすとき、**今の取り決め（プロンプトの文字列、1 ファイルの fd、GPU か CPU か）に乗るか**。
2. 檻役の Sandbox の下で Core ML・Neural Engine・GPU が使えるか（分かっていない）。読み込みが数十秒かかることと、子の起動・再起動・装置の切り替え・アイドルの解放の関係。
3. モデルを**どこに公開し、どの形で取って、どう照らし、束のどこに置くか**。mlmodelc はディレクトリで、今の表（1 モデル = 1 ファイル）に乗らない。
4. 内部名を製品から消し、消えていることを**検査で**保証する。zenz の名前の型と ranker の名前を中立にし、移行する。
5. zenz を前提にした既定値、表示、設定、入口が広く残っている。
6. 書き戻した辞書とモデルの組が崩れても、今は何も止まらない。

## 3. 決定 1: モデルとファイルの名前

| 今（内部） | 製品・公開 |
| --- | --- |
| モデル | `ikari-reranker-130m-r1`（`<大きさ>-r<N>`） |
| 設定の ID `susanoo-130m` | 表の ID = モデル名 |
| `susanoo-coreml.json`、`susanoo-model.json` | `ikari-reranker-coreml.json`、`ikari-reranker-model.json` |
| `compiled/susanoo-int8.mlmodelc`（fp16 も） | `compiled/ikari-reranker-int8.mlmodelc`、`compiled/ikari-reranker-fp16.mlmodelc` |
| 形式の識別子 `susanoo-coreml/1`、`susanoo-model/1`、`susanoo-inputs/2` | `ikari-reranker-coreml/1`、`ikari-reranker-model/1`、`ikari-reranker-inputs/2`（数字は据え置く） |
| feature `lm-susanoo`・`susanoo` | `lm-reranker`（`stack`・`eval`・`cli`。同じプロセスの読み込み、開発用）・`reranker`（`ikari-lm`。子の採点）。zenz は `lm` を **`lm-zenz`** に改名（`lm-metal`・`lm-vulkan` は名前を変えず `lm-zenz` に乗る） |
| crate `ikari-susanoo`・`ikari-susanoo-spm`（0085 の案） | `ikari-reranker`・`ikari-reranker-spm` |
| 子の実行ファイル | `ikari-lm-host` のまま（中身の語を含まない。署名要件と検査をそのまま使える） |
| `Resources/susanoo/`、`.loading-susanoo`、ログ `susanoo_model` | `Resources/models/<ID>/`、`.loading-reranker`、`reranker_model` |

- **製品の読み手は新しい識別子だけを受ける。** 学習側の案の「移行中は旧い識別子も受ける別名」は製品に入れない（製品に `susanoo` の語が入り §9 の検査に当たる）。要るなら手元の実験のブランチの中だけで持つ。
- 改名は学習側の書き出しで行い、ikari-ime の xtask は**書き換えない**（照らすだけ）。
- `run_id` と `training.code.commit` は配る JSON の中に残る（§0 の 10）。ikari-ime のコード・表・文書には写さない（ADR 0088 §4 の 3）。
- 製品に入れる学習の版が替わっても（別の種など）、名前は `130m-r2` のように数字だけが進み、同じ手順で入れ替える。内部の run_id とタグの対応は学習側が持つ。

## 4. 決定 2: 公開リポジトリと Release の形

- `ikari-zen/ikari-reranker`: モデルカード（README）、LICENSE（CC BY-SA 4.0）、NOTICE（元のモデルの MIT の表示と帰属）。コードは今は置かない。
- **タグ = モデルの版**（`130m-r1`）。資産: `ikari-reranker-130m-r1-int8.tar`（製品が使う）、`ikari-reranker-130m-r1-fp16.tar`（置くだけ）、`SHA256SUMS`。Release は変更できない設定にし、直すときは `130m-r2`。
- Hugging Face は同じ tar を**同じバイト列で**置く写し（モデルカードは同じ README）。ikari-ime は参照しない。
- アーカイブの中身（最上位のディレクトリ `ikari-reranker-130m-r1/` の下）:

```
manifest.json      名前、版、精度、形式の識別子、ファイルの一覧（パス・sha256・大きさ）、ライセンスの名前、元のモデル、学習データの出典の一覧
README.md          モデルカード
LICENSE.txt, NOTICE.txt
ikari-reranker-coreml.json
ikari-reranker-model.json
tokenizer.model
compiled/ikari-reranker-int8.mlmodelc/{model.mil, coremldata.bin, analytics/coremldata.bin, weights/weight.bin}
```

  - fp16 の tar は `compiled/` の下が `ikari-reranker-fp16.mlmodelc` になるだけ。
  - 会議録を含むかは manifest の「出典の一覧」の中身だけで表す（形を変えない。§0 の 8）。
  - manifest、モデルカード、表示のファイルも表に載せ、束にも入れる（ADR 0080 §4 の 3）。

## 5. 決定 3: アーカイブの作り方と取り方（xtask）

### 5.1 作る: `cargo xtask model pack`

- 入力は学習側の書き出しのディレクトリ。出力は §4 の tar と、表に貼る行（ファイルごとの sha256・大きさ、tar の sha256・大きさ）。
- **xtask の Rust の、自前の小さな ustar の書き手で作る**（crate を足さない）。並びはパスの昇順、mtime 0、uid・gid 0、名前は空、モード 0644、ディレクトリの項目は入れない、圧縮しない。
- 止めるもの: 並びが §4 と違う、manifest の一覧と実物が合わない、全ファイルに `susanoo` の語（`find_dev_lm` と同じ探し方）かホームのパス（`/Users/`）がある、リンクや通常のファイル以外。
- `pack` は書き換えない。作った tar を Release に上げるのは作者で、公開の操作はユーザーの了解のあと。

### 5.2 取る: `cargo xtask data fetch --only reranker`

- 表の URL（GitHub Release だけ）から取り、**tar の sha256 と大きさ**を照らす。展開は Rust で、表に載った名前の通常のファイルだけを書き、表に無い名前、`..`・絶対パス、リンク、重複、足りないファイルは止めて何も残さない。書いたあと**ファイルごとの sha256 と大きさ**を照らす。置き場は `<data>/raw/models/<ID>/`。
- 両方を表に持つ理由: tar の値は「取った物が Release と同じ」、ファイルごとの値は「束に入れる物・子が読む物が同じ」を示す。`build.sh` と子は tar を見ない。
- zenz の取得も表から読むように改め、`fetch.rs` の `ZENZ_URL`・`SHA_ZENZ_SMALL` と文字列の照合の試験を消す（表は 1 か所）。

## 6. 決定 4: モデルの表（`resource/src/models.rs`）

- **モデル = 形式 + ファイルの列 + 任意の取得元**に改める（契約の区切り。名前は実装で決めてよい）:

```rust
pub enum ModelFormat { Gguf, CoreMlReranker }
pub struct ModelFile { pub path: &'static str, pub sha256: &'static str, pub size: u64 } // モデルのディレクトリからの相対
pub enum ModelSource {
    File { url: &'static str, host: &'static str },                               // gguf を 1 ファイルで（zenz）
    Tar  { url: &'static str, host: &'static str, sha256: &'static str, size: u64 }, // §5.2
}
pub struct ModelSpec {
    pub id: &'static str,
    pub display_name: &'static str,   // 設定画面とメニューの語
    pub format: ModelFormat,
    pub files: &'static [ModelFile],
    pub source: Option<ModelSource>,  // xtask の取得元
    pub profile: ModelProfileKind,    // zenz の profile（PromptFormat など）か、reranker の値（候補の上限、入力の約束の版、準備の締め切り、§11 の値）
}
```

- 行は zenz と `ikari-reranker-130m-r1` の 2 つ。**表はデータで、feature で行を消さない**（xtask は両方を読む）。実行のときに使えるかは `engine` が決める: 製品（`lm-zenz` なし）は `CoreMlReranker` だけ、`lm-zenz` のビルドは両方。
- 今の `MODEL_PRESETS` と `KNOWN_MODELS` はこの表に置き換える。`KNOWN_MODELS` の役（子に渡してよいモデルの照合）は、`engine/src/model_check.rs`・`model_select.rs` が表の ID とファイルごとの値で引く形に読み替える。アプリからの取得の欄（今の `url`・`host` によるプリセットの取得）は持たない（§0 の 3・14）。
- 試験: ID とパスの重なり、sha256 の形、`Tar` の host は `github.com`、`CoreMlReranker` に 7 ファイルがそろう、`..` と絶対パスが無い、reranker の候補の上限が k（32）以下。

## 7. 決定 5: 束の中の置き場

- **檻役の束の `IkariLMCage.xpc/Contents/Resources/models/ikari-reranker-130m-r1/`** に置く（0085 §3.2）。中身は int8 の tar の中身（fp16 は入らない）。エンジンの XPC の `Resources/data/models/` は製品では空。
- 理由: (1) Core ML はディレクトリのパスで読むので、「1 ファイルを fd 3 で渡す」に乗らない。(2) 子は檻役の Sandbox を引き継ぎ、Sandbox の中のプロセスは自分の束を読める（エンジンの XPC で確かめた ADR 0080 §3.4 の C1 と同じと推測し、S1 で確かめる）。実験のブランチの置き場（エンジンの XPC の束）は、檻役から見て自分の束の外で、読めるかが分からない。(3) エンジンはモデルのファイルを開かず、推論の部品にも触れない（§0 の 11）。
- 子の権限は**読み取りだけ**: 束の署名が中身を封印し（`CodeResources` の検査）、子は書かない。Core ML のコンパイルの結果の書き先は束ではない（檻役のコンテナか OS の場所。S1）。

## 8. 決定 6: 子のプロセスで Core ML を動かす形

### 8.1 起動（檻役との取り決め）

- 起動の要求のモデルを **`Gguf(fd)`（`lm-zenz` だけ）と `Preset(ID)`** に分ける。`Preset` では、エンジンは表の ID（列挙の語）と**計算の装置の語**だけを送り、fd を付けない。檻役は ID を表で検査し、子の引数を固定の語から組む。パスは受けない・組まない（ADR 0077 §3.1）。
- **子の引数**: 製品は `--preset <ID> --compute <neural-engine|gpu|cpu>`。`--model <GGUF>`・`--gpu` は `lm-zenz` のビルドの子だけが持つ（zenz は `--compute gpu|cpu` に寄せる）。
- 子は自分の実行ファイルの位置から `../Resources/models/<ID>/` を決め、表のファイルごとの sha256 と大きさを照らしてから読む（取り違えの検知。改ざんの守りは真正性と檻。0085 §3.2）。
- **`CageGpu` を `ComputeUnits { NeuralEngine, Gpu, Cpu }` に広げる**（Core ML の計算の装置の指定「CPU と Neural Engine」「CPU と GPU」「CPU だけ」に対応。zenz は `Gpu`・`Cpu` だけを使う）。檻役の取り決めの版を上げる。

### 8.2 採点（子との取り決め。版 3）

- **既存の枠・`Cancel`・返事の形に乗る**。変えるのは 3 つ:
  1. `Score` の入力を `Prompt(String)`（zenz）と `Raw { left, reading }`（reranker）に分ける。左文脈を窓（64）に切る、かなを整えるなどは**子の中の reranker のコード**が行う（エンジンに reranker のコードを入れない）。
  2. `Ready` の装置を「**要求した装置**（`ComputeUnits`）と**実際の装置**（`LmDevice`: `Unknown・Cpu・Gpu・NeuralEngine`）」の 2 つにする（§0 の 16）。実際の装置は子が Core ML の計算の計画（`MLComputePlan`）の主な演算の割り当てで決め、判定できなければ `Unknown`（0085 §7）。`gpu`（`GpuState`）は zenz の語として残す。
  3. `Ready` を「M の形が読めた」時点で返してよい（§8.4）。L・XL を読み終わる前の長い入力は、**失敗に数えない返事**で返し、エンジンは辞書の順で返す。
- 候補の上限（k = 32）: ranker が 1 回に送る候補を、表の reranker の行の上限で切る（超えた分は LM の点なしで辞書の順）。枠の上限（1MiB）には十分に収まる。
- 形（M・L・XL）は入力の長さで子の中で決まり、取り決めには出さない。
- 点の向きは zenz の NLL と同じ（小さいほど良い）なので、`Scores { nll }` のまま運び、混ぜ方（`alpha`）は親の ranker が表の値で行う。
- 子の中: Core ML の口は `!Send`（0085 §1）なので、読み込みと採点は 1 つのスレッドで行い、標準入力の読み取り（`Cancel` を含む）は別のスレッドから渡す（今の `serve` で足りるかは実装で確かめる。足りなければ `serve` の中だけを直し、取り決めは変えない）。
- `engine.proto`: `LmDevice` に `LM_DEVICE_NEURAL_ENGINE` を足し（足すだけ）、状態の返事に**要求した装置**の欄を足す（今の `lm_gpu` の置き換え）。`developer.lm_status` は両方を出す（§0 の 16）。

### 8.3 締め切り、取り消し、落ちたとき

- 要求の締め切り（30 秒）、取り消し（ADR 0074）、連続 3 回の失敗で諦める規則は**今のまま**。数える物も同じ。
- 装置の試し直し: 今の「GPU の子が続けて失敗したら CPU だけの子」と同じ形で、「`neural-engine`（または `gpu`）の子が続けて失敗したら `cpu` の子」。それでも失敗したら、エンジンの再起動まで LM なし（`lm=failed`）。**zenz には落とさない**（製品に無い）。
- 読み込み中は `lm=loading` で、辞書の順で変換する（入力は止まらない）。
- 案内（`lm_notice`）: reranker では、**要求が Neural Engine で、実際が CPU のときだけ**「Neural Engine が使えないため、CPU で動いています」を出す。要求が GPU で実際が CPU のときの文は、実装の PR でユーザーに確かめる。実際が `Unknown` なら出さない。zenz の今の文は `lm-zenz` の中に残る。

### 8.4 読み込みの長さ（数十秒）と、起動・再起動・アイドルの解放

- **準備の締め切りは表の reranker の行に持つ**（zenz は 60 秒のまま）。値は S2 で決める。M を先に Ready にして 60 秒の内に収まるなら 60 秒のまま。
- 子を起こし直すたびに読み込みが走る。**コンパイルの結果が次の起動に残るか**で、再起動と装置の切り替えの重さが大きく変わる。S1 で確かめ、毎回最初の長さになるならこの節を改める（例外を足さずに場所を固定する方法を探す。無ければユーザーに聞く）。
- アイドルの解放（`idle_unload`）の既定は §11 の実測で決め直す（§0 の 13）。測るまでの暫定は **reranker では解放しない**（0085 §6.4。戻るたびに数十秒 LM が効かないため）。
- 子の再起動を減らすため、子の側の失敗（形が足りない、候補が多すぎる）は子を落とさずに返事で返す。

### 8.5 檻（App Sandbox）の下で Core ML・Neural Engine・GPU が使えるか — 実測が要る

- **分かっていない。推測で決めない。** 檻役の entitlement は `app-sandbox` だけ（ADR 0077）。Neural Engine と GPU を使うのに Sandbox の既定で足りるか、`mach-lookup` などの例外が要るかは S1 で確かめる（zenz の Metal は檻の子で動いている。ADR 0072 §13.4。Core ML の GPU で同じかは別に確かめる）。
- 例外が要ると分かったら、**勝手に足さず**、何の例外か・何が開くかを書いてユーザーに聞く。CPU だけでなら既定で動くかも同じ S1 で測る（例外を足さない退路）。
- S1 が通らない（どの装置も檻の中で動かない）ときは、0.1.0 の形をユーザーに聞く（§0 の 11 により、エンジンの中で動かす案は採らない）。

### 8.6 GPU のモード（人手のスイッチだけ。§0 の 17）

- **設定の項目 `lm.compute`**（値は `neural-engine`・`gpu`・`cpu`。既定は `neural-engine`）。位置づけは、Neural Engine の使用率が高いときの保険。画面のどこに置くかは §19 の Q2。
- **切り替えたときの動き**: その場で、今の子を止めて新しい装置で子を起こし直す（次の起動を待たない）。読み込みの間は `lm=loading` で辞書の順に変換する（入力は止まらない）。読み込み直しの長さ（数十秒。コンパイルの結果が残るかで変わる。S1・M8）は、人手の切り替えでまれなので受け入れる。画面の説明に「切り替えてからしばらく、言語モデルの並べ替えが効かない」と書く。
- **子 1 つに装置 1 つ**。装置は子の起動の引数で決め、子の中では切り替えない。2 つの装置のモデルを同時に持たない（メモリが倍近くになり、取り決めに「装置を替える」要求が増える。自動の切り替えを採らないので要らない）。
- 判断はエンジン（Rust。ADR 0060 §7 のモデルの切り替えと同じ流れ）。
- 今の `engine.lm_gpu`（zenz の GPU を使うか）は `lm.compute` に置き換える（zenz では `neural-engine` を `gpu` と読む）。古いキーは読まない（長い併存を持たない。リリースノートに書く）。
- 決めるための実測: 装置で点と 1 位が同じか（M9。違えば `alpha` などを装置ごとに表に持つかを決める）、負荷をかけた状態での装置ごとの時間と描画との取り合い（M10）。

### 8.7 同じプロセスの読み込み（評価・CLI）

- 実験のブランチの `stack/src/lm.rs` の分岐（`build_susanoo`）は**そのまま持ち込まない**。読み込みと採点を `ikari-lm` の `reranker` の 1 か所に書き起こし、子の `load` と `stack` の `lm-reranker`（開発用）の両方から呼ぶ（二重に持たない）。ADR 0072 §5 は「評価と CLI は同じプロセスで読めてよい」。
- **CLI と eval の入口**（§0 の 15）: `--lm <path>` は ikari-reranker のモデルのディレクトリ（入出力の記述の JSON があるディレクトリ）を受ける。`--compute neural-engine|gpu|cpu` を足す。gguf の zenz は `lm-zenz` のビルドのときだけ受け、そうでなければ「このビルドは zenz を持たない」で止める。
- エンジン（製品）は `lm-reranker` を付けない。§9 の検査で、エンジンに推論が無いことを見る。

## 9. 決定 7: 検査

- `build.sh` の「エンジンに llama.cpp が無い」を**「エンジンに推論が無い」**に広げる: (1) 今の llama.cpp の印、(2) エンジンが `CoreML.framework` をリンクしていない（`otool -L`）、(3) エンジンに reranker の形式の識別子（`ikari-reranker-coreml/`）の文字列が無い（識別子の文字列は `ikari-reranker` の crate の読み手にだけ置く）。
- `build.sh` と `scan` の「子に llama.cpp が入っていてよい」を読み替え: 配る束（`--distribution`）では、**子を含めてどこにも llama.cpp の印が無い**こと。開発のビルドの検査は今のまま。
- `DEV_LM_CRATE_WORD`（`susanoo`）は**残し、当てる範囲を広げる**: 実行ファイルに加えて同梱のモデルのファイル全部。名前から消したので、檻役の束の中の例外（0085 §8.4 の案）は要らない。
- `scan/macos.rs` の同梱の検査は表から「どこに・どのファイルを・どの sha256 で」を読む。エンジンの `Resources/data/models/` に物があれば止める。版の機能の印（`Capabilities`）の検査は、§0 の 14 で取得の機能が無くなるのに合わせる。
- `raw input is not supported` の印は、生の入力の口が製品に入るとき（§8.2）に外す。
- **ADR 0088 の改訂が要る**（追記）: §3 の表（生の入力の口の一部が製品に入る）、§4 の 3（公開のモデルの名前 ikari-reranker は製品の crate に書いてよい。非公開の識別子の規則はそのまま）、§5 の 3（印の範囲にモデルのファイルを足す、誤りの文の印を外す）、§6.1 の 2 と §12 Q3（生の入力を檻の中へ通すのはこの ADR で決めた）。`Cargo.lock` の `susanoo` の検査は変えない。

## 10. 決定 8: 中立な名前と、ranker の名前・キーの移行（§0 の 12）

| 今 | 改め |
| --- | --- |
| `ZenzRanker` | `LmRanker` |
| `ZenzConfig` | `LmRankerConfig`（zenz だけの欄（`PromptFormat` など）は profile の側へ） |
| `ZenzHandle` | `LmWorkerHandle` |
| ranker の並びの名前 `"zenz"`（`core/src/ranker/composite.rs` の既定の並び、ログ、評価の出力の列） | `"lm"` |
| ranker の設定のキー `zenz.*`（`zenz.alpha`、`zenz.weight`、`zenz.max_candidates`、`zenz.context_chars` など） | `lm.*`（後半は同じ。設定ファイルの `lm.model`・`lm.compute` とは別のファイルだが、同じ名前を作らないことを試験で見る） |
| `PromptFormat`、`ZENZ_V3_2_SMALL` の profile、`prompt.rs` | 名前は zenz のまま `lm-zenz` の中へ（zenz だけの物なので中立にしない） |

- **移行の手順**（ranker の名前とキーは評価の入力と出力の契約）:
  1. 型の改名だけの PR（振る舞いを変えない。機械的）。
  2. ranker の名前とキーの改名の PR: リポジトリの中の評価の設定・スクリプト（`eval/`、`eval/scripts/`、`scripts/`）を同じ PR で全部書き換える。**古いキー（`zenz.*`）と古い名前は別名で受けず、「`lm.*` に改めた」と言って止める**（長い併存を持たない。CLAUDE.md）。
  3. 同じ PR で、改名の前と後に `eval/scripts/snapshot.sh` を流し、全セットで 1 位が同じであることを確かめてから、基準の中の名前を書き換える。
  4. 学習側の評価の道具が `zenz.*` を使っていれば、リードが学習側に知らせる（ikari-ime は合わせない）。
- エンジンは今も `zenz.*` を読まない（`engine/src/settings.rs`）。製品の設定ファイルの移行は `engine.lm_gpu` → `lm.compute` だけ（§8.6）。

## 11. 決定 9: 既定の値を実測で決め直す（§0 の 13）

- 対象: 先行計算の締め切り（今 300ms）、予算（今 30〜300ms）、`alpha`、`idle_unload`、準備の締め切り（§8.4）。
- **測る前の値は暫定**: 先行計算と予算は zenz の今の値、`alpha` は実験のブランチで使っている値、`idle_unload` は「reranker では解放しない」。表とコードの注記に「暫定（ADR 0089 §11）」と書く。
- 測り方（「値は計測で決める」の流儀。基準機、学習なし）:
  1. 書き戻した組の辞書で、`eval/sets` の全セットを **LM なし**と **ikari-reranker（`neural-engine`）**で流す（`ikari-eval`）。
  2. `alpha` を掃引し、全セットの 1 位の数と、悪化した例の全件を出す。
  3. 予算と先行計算の締め切りを掃引し、製品の締め切りでの時間切れの割合と 1 位の数を見る（LM の時間は、子の中の時間と往復を分けて記録する）。
  4. `idle_unload`: 子のメモリ（S2）と、解放したあとの読み直しの時間（S1・M8）を見て、解放するか・何分かを決める。
  5. 決めた値は表（§6 の reranker の行）とエンジンの既定に入れ、PR でユーザーに確かめる。
- 数値の置き場: ikari-reranker は公開のモデルになるので、測った値を公開の `eval/reports/` に置けるかを確かめる（0085 §4.2 と ADR 0088 §3 の C は「非公開のモデルの数値は公開しない」だった。**未決**。リードがユーザーに確かめる）。

## 12. 辞書とモデルの組（§0 の 4。照合を足すかは別に決める）

- 今: 書き戻した辞書は種 A（`130m-r1` になる学習）の候補で学習した値で、`alpha` も辞書の総額に対して選んだ値。片方だけ替えると、どちらの評価にも当たらない。照合は無い。
- 0.1.0 で守る形: どちらもアプリの版に乗せて替える（ADR 0080 §8）ので、**リリースの手順で組を守る**。表の行の注記と `docs/release-notes/0.1.0.md` に組の辞書（ベースの `system_dict_id`、上書き表の sha256）を書き、差し替えの手順（§0 の 8）に「辞書を変えたら組を作り直す」を足す。

| 案 | 中身 | 得るもの | 失うもの |
| --- | --- | --- | --- |
| (a) 照合しない（今） | 手順と注記だけ | 何も足さない | 取り違えに気づくのは評価のとき |
| (b) ビルドのときに照らす（推奨） | 表の reranker の行に組の辞書の `system_dict_id`・`grammar_id` を持ち、`release.yml` の辞書の job と `build.sh` が照らして、違えば止める（0085 §13.3 の段 0〜2） | 配る物の取り違えを機械で止める。実行の動きは変えない | 辞書を変える PR のたびに、組の作り直しか表の更新 |
| (c) 実行のときにも照らす | エンジンが読んだ辞書と組を比べ、違えば LM なし | 利用者の入れ替えにも気づく | 利用者が取り込んだ辞書（ADR 0080 §3.2）で LM が黙って止まる |

- 書き戻した辞書をランナーで作る（ADR 0080 §9）には、上書き表をランナーが取れる場所が要る（§19 の Q1）。

## 13. 確認中: ライセンスと帰属

**法的な確認はしていない。** 表示に書く項目の一覧だけで、中身は確かめている途中。

- 重み: CC BY-SA 4.0（https://creativecommons.org/licenses/by-sa/4.0/ ）。本体（Apache-2.0）とは別のファイルとして配る（ADR 0080 §1.2 の zenz と同じ読み方）。
- 元のモデル（初期値）とトークナイザ: モデルの記述の JSON にある元のリポジトリとリビジョン、MIT の本文。
- 学習データの出典は混在（CC BY-SA が約 72%）。**国会会議録を含むかは調査中**。
- 辞書の上書き表（書き戻し）の学習元: zenz、wikitalk（CC BY-SA 4.0 と GFDL）、JWTD、青空文庫、会議録、RealPersonaChat。RealPersonaChat は**切り直した（分け直した）**ものを使った旨を書く。
- 各出典のライセンスの URL を、`THIRD_PARTY_NOTICES.md`、同梱の `NOTICE.txt`、アーカイブの `NOTICE.txt`、モデルカードに書く（URL と版は確かめてから）。
- 推論の C++（SentencePiece ほか）と Core ML の形式の表示は 0085 §4.3・§5 のとおり。
- zenz と llama.cpp は macOS の配る物に入らないので、macOS の表示から外す（Windows の表示は 0.2.0 で扱う）。

## 14. zenz を前提にした所の改め（macOS の製品の経路）

方針: **製品の経路の zenz の語と前提は、消すか中立の語にする。zenz だけの物は `lm-zenz` の中に入れる。** Windows の経路（0.2.0）は変えない（feature の名前の置き換えだけ）。

| 場所 | 改め | レーン |
| --- | --- | --- |
| 設定画面（`InputAndConversionTabs.swift`・`LearningAndAboutTabs.swift` の「言語モデル（zenz）」）、メニュー（`shell-core/src/menu.rs` の「LM（zenz）で並べ替える」） | 表の `display_name` を Rust が返し、Swift はそれを出す | B |
| 自由指定（`lm.model`、`user-*.gguf`）、取り込み（`engine/src/model_import.rs` の形式 `zenz-v3`）、取得の画面と機能の印（`urlModelFetch`）、`shell-core/src/settings/fetch.rs`・`shell-ffi/src/settings_fetch/` の `zenz-small` と `--format zenz` | 0.1.0 では外す（§0 の 14）。`lm.model` は製品では読まない（モデルは 1 つ）。Windows が使う物は残し、macOS の製品の経路から外す | B |
| `ikari-data`（`fetch/`） | macOS の製品では版の確認だけ。モデルの取得の口は Windows のために残す | B |
| 装置の表示と案内（`LmDevice`、`GpuState`、`lm_notice`、`developer.lm_status`）、`engine.lm_gpu` | §8.2・§8.3・§8.6 | A・B |
| 自己診断（ADR 0065、`engine/src/diag.rs`） | reranker で測り直す形に（何を測るか、線は §11 の実測で）。読み込みを測定に含めない | B |
| アイドルの解放（`idle_unload_secs`） | §8.4・§11 | B |
| 子の起動と照合（`engine/src/lm_cage.rs`・`model_check.rs`・`model_select.rs`、`lm/src/host/cage.rs`、`ikari-lm-host` の `--model <GGUF>`・`--gpu`） | §8.1。照合は表の ID とファイルごとの値で | A・B |
| ranker の型と名前（`lm`、`core`、`stack`） | §10 | N |
| `engine/src/lib.rs` の `MODEL_FILE_NAME`、`engine/src/tests.rs` の `IKARI_ZENZ_MODEL` | 定数は `lm-zenz` の中へ。試験の環境変数は開発用のまま | B |
| `scripts/setup.sh`・`install-data.sh`・`fetch-data.sh`・`lib.sh`、`macos/scripts/lib-data.sh`・`test-package.sh` | reranker を `raw/models/<ID>/` から置く。zenz は `--lm-zenz` のときだけ | C |
| `xtask/src/data/`、`xtask/src/check.rs`・`check/installer.rs`・`cov`、`xtask/src/scan/` | 表から読む。feature の名前を `lm-zenz` に | C |
| `eval`・`cli` の `--lm` | §8.7。snapshot の基準に reranker の構成を足す（§0 の 8 の「全セットで 1 位が悪化しない」に要る） | A・B |
| `.github/workflows/ci.yml`・`release.yml` | macOS の製品は `reranker` だけ。`lm-zenz` のビルドと試験は CI に残す。Windows の job は名前の置き換えだけ | D |
| 文書（README、`THIRD_PARTY_NOTICES.md`、`NOTICE.txt`、`docs/architecture.md`、`docs/ikari-ime_spec.md`、release-notes、CLAUDE.md の「LM は今は zenz-v3.2 small のみ」） | 製品（macOS）は ikari-reranker、zenz は開発用（`lm-zenz`）、Windows は zenz | E |

- 洗い出しの表の「語だけの要確認」の行は、レーンが自分の持つファイルの分を読み、上の方針で直すか、残す理由を PR に書く。

## 15. ほかの ADR との関係（実装の PR で追記する。本文は書き換えない）

| 対象 | 改め |
| --- | --- |
| ADR 0085 | §0 の「ikari-susanoo の名前」「zenz も選べる」「70m と 130m、既定は 70m」と K2 を、この ADR の §0 で改めた旨。子の形は §8 で具体にした。§8.4 の印の改めは §9 に置き換え。§15.3 の退路 2（zenz を既定）は、製品に zenz が無いので「ユーザーに聞く」に |
| ADR 0088 | §9 の点 |
| ADR 0080 | zenz の同梱、モデルの置き場（檻役の束）、表示、通常版の通信（macOS は版の確認だけ） |
| ADR 0082 | §4（不合格なら zenz の 0.x）: 0.1.0 は zenz を同梱しない。1.0.0 の判定は §3.2 のまま |
| ADR 0060、0071、0072、0076、0077 | 製品の macOS では自由指定と取得を出さない。0072 §6・0077 §3.2 の「モデルは fd で 1 つ」に、束の中のプリセットを ID で指す例外。装置の語。Windows は変えない |
| ADR 0065 | 自己診断の対象を reranker に |

## 16. 実測してから決めること

| # | 測ること | 決めること |
| --- | --- | --- |
| S1 | 檻役が起こした子（空の環境変数、檻役の Sandbox）で、束の中のモデルを Core ML が読めるか。Neural Engine・GPU・CPU のそれぞれで動くか（Instruments はユーザー）。点が同じプロセスの直呼びとビットで一致するか。コンパイルの結果が残る場所と、子を起こし直したときの読み込みの長さ | §7・§8 の形のまま行けるか。例外が要るか（要るならユーザーに聞く） |
| S2 | 形ごとの読み込みの時間、M を先に Ready にしたときの採点の時間、子のメモリ。値は §11 の置き場の決定に従う | 準備の締め切り、M を先に Ready にする形 |
| S3 | 実際の装置の判定（`MLComputePlan`）が Instruments と一致するか | `developer.lm_status` と案内に使えるか（使えなければ `Unknown`） |
| S4 | 子の sha256 の照合の時間（7 ファイル） | 照合を読み込みのたびか 1 回か |
| M1 | `pack` で同じ入力から 2 回作り、tar の sha256 が一致するか（macOS と Linux） | 再現性を要件にできるか |
| M2 | dmg の大きさ（zenz と llama.cpp を外し、130m の int8 を足した束） | Release のノートの値 |
| M3 | 改名後の書き出しの全ファイルの名前の走査（`pack` の検査で） | `pack` の検査で足りるか |
| M4 | GitHub Actions（macOS）から Release の tar を取れるか（転送先のホストを含む） | `ModelSource::Tar` の host の照らし方 |
| M5 | Hugging Face の写しが同じ sha256 で取れるか | モデルカードに書く写しの URL |
| M6 | §11 の掃引（LM あり・なし） | 既定の値 |
| M8 | `lm.compute` を切り替えて子を起こし直したときの読み込みの長さ（コンパイルの結果がある・ない） | 画面の説明の文、§8.4 の改め |
| M9 | 同じ入力の点と全セットの 1 位を、装置ごと（Neural Engine・GPU・CPU）に比べる（`ikari-eval`） | `alpha` などを装置ごとに表に持つか |
| M10 | 負荷をかけた状態（GPU を使う描画、Neural Engine を使うほかのアプリ、CPU の負荷）での、装置ごとの 1 回の LM の時間の分布（形ごと）と、候補窓の表示の遅れ | GPU を逃げ道として案内してよいか、画面の説明の文 |

## 17. 実装の分け方

| 順 | レーン | 中身 | 持つファイル |
| --- | --- | --- | --- |
| E1 | ユーザー（リードが手順を用意） | `ikari-zen/ikari-reranker` を作り、Release を変更できない設定にする | 外 |
| E2 | 学習側（依頼中） | §3 の名前で書き出す（§1.3） | 外 |
| S | スパイク（捨てるコード。Opus） | S1〜S4、M8。今の子に reranker を載せた検証用のビルド（`--compute` の 3 つ） | 捨てるブランチ |
| 0 | 契約（リード、Opus。1 コミット） | **契約が動くものを全部先に**: `models.rs` の型（§6。`MODEL_PRESETS`・`KNOWN_MODELS` の置き換え、`ModelProfile`・`PromptFormat` の置き場所）、`host::proto` の版 3（`Score` の入力、`Ready` の要求と実際の装置）、`host::cage` の起動の要求（`Preset(ID)`、`ComputeUnits`）と `ikari-lm-host` の引数、`engine.proto` の `LmDevice` と要求の装置の欄（`lm_gpu` の置き換え）、設定のキー（`lm.compute`、`engine.lm_gpu` と `lm.model` の扱い）、`Capabilities` から取得の印を外す、同梱のファイルの並びの型、feature の改名 `lm` → `lm-zenz` と `lm-reranker`・`reranker` の宣言。中身はスタブ | `resource/src/models.rs`、`lm/src/host/proto.rs`・`cage.rs` の型、`proto/`、`shell-core` の設定と `Capabilities` の型、`xtask/src/model/`（シグネチャ）、各 `Cargo.toml` |
| N | 名前（Sonnet。0 のあと最初に、単独で） | §10 の 1〜3（型の改名、ranker の名前とキー、snapshot の確認） | `lm/`、`core/src/ranker/`、`stack/`、`eval/`、`scripts/` の該当の行 |
| A | LM の子と `lm`（Opus。Core ML と並行処理） | `ikari-reranker`・`ikari-reranker-spm` の書き起こし（0085 §4）、子の `load`（`--preset`、`--compute`、照合、M を先に Ready、装置の判定）、版 3 の実装と試験、檻役の引数の組み立て、ranker の候補の上限、`stack` の `lm-reranker` の同じプロセスの読み込み（§8.7） | `lm/`、新しい crate、`stack/src/lm.rs` |
| B | エンジンと画面と入口（Sonnet） | 使えるモデルと照合（`model_check.rs`・`model_select.rs`）、起動の要求、準備の締め切りを表から、`lm.compute` と子の起こし直し、アイドルの解放、自己診断、案内と `developer.lm_status`、表示の語、自由指定と取得の画面を外す、`eval`・`cli` の `--lm` と `--compute` | `engine/`、`shell-core/`、`shell-ffi/`、`fetch/`、`macos/Sources/IkariSettings`、`eval/src`、`cli/` |
| C | xtask と束とスクリプト（Sonnet） | ustar、`pack`・`fetch`・`stage`、`fetch.rs` の zenz の定数の削除、`scan`（§9）、`build.sh`（下）、データのスクリプト | `xtask/`、`macos/scripts/`、`scripts/` |
| D | workflow（リード） | `release.yml` の macOS の job（モデルの取得と照合、上書き表、§12 の (b) を採るならその段）、`ci.yml` の `lm-zenz` の試験 | `.github/workflows/` |
| M | 測定（リードと Sonnet） | §11 の掃引（M6）、M9・M10。値の PR | `eval/reports/`（置き場は §11） |
| E | 文書（Haiku か Sonnet） | §13・§14・§15 の文書 | 文書だけ |

- **`build.sh` の変更**（レーン C）: 製品の子を `ikari-lm` の `--features reranker` で作る（llama.cpp なし）。`--lm-zenz` のときだけ `reranker,metal` で作る。檻役と子の束の組み立て・署名・`verify_cage` は今のまま（子の名前も同じ）。モデルは `cargo xtask model stage --data <data> --dest <檻役の束の Resources/models>` で表と照らして写す（シェルは判断しない）。`--susanoo-model` を消す。**`--lm-zenz` と `--distribution` は一緒に使えない**。`--lm-zenz` のビルドは zenz を束に入れない（開発者が利用者のデータの場所に置く）。「エンジンに llama.cpp が無い」の検査を §9 の「推論が無い」に広げ、配る束では子にも llama.cpp が無いことを見る。
- **`stack`・`lm` の変更**（レーン A と N）: 実験のブランチの `build_susanoo` と `lm-susanoo` は持ち込まず、読み込みと採点を `ikari-lm` の `reranker` に書き起こし、子と `stack` の `lm-reranker` の両方から呼ぶ。エンジンの製品の経路は檻役の経路だけ。型と ranker の名前は N が先に改める（A は改めたあとの名前で書く）。
- 共有する型（契約。レーンは変えない）: `ModelSpec` ほか（§6）、`host::proto` の `Score` の入力・`Ready` の装置、`host::cage` の起動の要求・`ComputeUnits`、`engine.proto` の `LmDevice`・要求の装置、設定のキー、`Capabilities`。
- 順: S を先に流す。0 → N → A・B・C は並べられる（`stack/src/lm.rs` と `lm/src/host/` は A だけ、`engine/` は B だけ）→ D → M（値の PR）。表の reranker の値は E2 と `pack` のあと。
- Windows の経路は触らない（feature の名前の置き換えだけ）。

## 18. 検討した案（採らないもの）

| 案 | 採らない理由 |
| --- | --- |
| エンジンのプロセスの中で読む（実験のブランチの形） | §0 の 11 |
| Core ML 専用の XPC サービスを新しく作る | 束と口と監督をもう 1 組持つ（0085 §3.4）。今の檻役と子で足りる |
| モデルを 1 つのファイルにまとめて fd で渡し、子が展開する | 檻役のコンテナへの書き込みと時間が増える |
| 自動の切り替え（Neural Engine で遅いとき、次の変換から GPU） | §0 の 17。切り替えのたびに読み込みの時間がかかり、遅さを避けるための切り替えでかえって LM が効かない時間が増えうる。将来やるなら別の ADR |
| 子の中で装置を切り替える（2 つの装置のモデルを同時に持つ） | メモリが倍近く、読み込みも 2 回分。取り決めに「装置を替える」要求が増える。自動の切り替えを採らないので要らない |
| `lm.compute` を変えたら次の起動から効かせる | 利用者が効き目を確かめられない。その場で起こし直しても、読み込みの間は辞書の順で動くので害が無い |
| ファイルごとに Release の資産にする | 資産は平らでディレクトリを表せない。取得と照合が 7 回 |
| tar を圧縮する、`tar` の crate を足す、システムの `tar` で作る | 重みはほとんど縮まないと推測し、圧縮の道具で出力が揺れる。crate は利点が小さい。BSD と GNU で出力が揃わない |
| Hugging Face を取得元にする（0085 K2） | §0 の 5 |
| 利用者のデータの場所に同じ形の束を置く道 | 子は檻の中で利用者のデータの場所を読めない（ADR 0072 段 2） |
| `ikari-data` が実行のときに tar を展開する | 細工された tar を読む処理を通信する部品に足す（攻撃面） |
| 製品の読み手に旧い識別子の別名を持たせる、`zenz.*` のキーを別名で受ける | 製品に `susanoo` の語が入る。長い併存を持たない（CLAUDE.md） |
| zenz の行を feature で表から消す | xtask は開発のために zenz を取る。使えるかの判断は engine に置けば足りる |

## 19. ユーザーに聞くこと（推奨つき）

- **Q1. 上書き表（書き戻しの値）を `ikari-zen/ikari-reranker` の `130m-r1` の Release に置いて公開し、リリースのランナーがそれを sha256 で取って辞書を作る（ADR 0080 §9）、でよいか。** 推奨: **はい**。配る `system.dict` から表の値は取り出せるので、出さないことで守れるものが無い。ランナーで作れば ADR 0080 §9 を守り、組（§12）も Release の単位で表せる。前提として、表の学習元（§13）が再配布できることを確かめる。採らないなら、作った辞書を固定して配ることになり、ADR 0080 §9 を改める決定が要る。
- **Q2. GPU のスイッチ（`lm.compute`）を、一般の設定に出すか、開発者向けに置くか。** 推奨: **一般の設定（変換の設定のタブ）に「計算の装置: Neural Engine（既定）／GPU」の 2 つで出し、CPU は開発者向け（`developer`）だけに置く**。理由: GPU は Neural Engine の使用率が高いときの保険で（§0 の 17）、困った利用者が自分で選べてこそ役に立つ。CPU は遅く、一般の利用者が選ぶ理由がほとんど無い。切り替えると数十秒 LM が効かないことを、画面の説明に書く。開発者向けだけに置く案は、画面が増えない代わりに、保険を必要な人が見つけられない。

## 20. 今後

1. ユーザーが §19 に答え、この ADR を決定にする。並べて S1〜S4・M8 を流す（smoke と Instruments は了解・確認のうえ）。S1 の結果で §8 の仮の所を直す。
2. E1・E2。E2 のあとで `pack` の走査（M3）。
3. 契約（§17 の 0）→ N → A・B・C → `pack`（M1）→ Release に上げる（ユーザーの了解のあと）→ 表の値 → D → M2・M4。
4. 測定（M6・M9・M10）→ 既定の値の PR（§11）。
5. 0085 と 0088 を追記で改める（§15）。
6. 70m は後の版で `70m-r1` として同じ手順で足す（§0 の 9）。
