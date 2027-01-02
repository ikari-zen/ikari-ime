# ADR 0089: 製品の LM を自作の並べ替えモデル ikari-reranker にする。zenz は開発用のビルド時の feature にする。別プロセスでの動かし方、計算の装置、モデルの置き場、同梱、名前

- 状態: 提案（§0 は 2026-12-24 ユーザー決定。2026-12-24 に S1 のスパイクの結果（§1.5）、§19 の回答（Q1・Q3〜Q6 は確定、Q2 は M9 のあとに確定）、S1 の続き（静かなときの読み込みの測定）と susanoo 側の段の決定（§1.6）、§0 の 20〜23（モデルを檻役のコンテナへ写してコンパイルの結果を保つ、檻は A のまま）、学習側の回答による訂正（左文脈は 40 字、辞書とモデルの組の向き、`alpha` は未決）を反映。§8 と §11 の一部は実測（§16）が済むまで仮）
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
   - 注（2026-12-24。学習側の回答）: 学びの向きは逆だった。書き戻しの表は LM の候補では学習しておらず（辞書だけ）、**`130m-r1` が書き戻した辞書の候補で学習した**。上の文はユーザーの決定の記録なので書き換えず、§12 で訂正する。「組で入れ替える」の結論は変わらない。
   - 追記（2026-12-30 ユーザー決定）: 0.1.0 の辞書は**書き戻しなしの Mozc**（[ADR 0093](0093-mozc-dictionary-trial.md)）にする。町字マスター、郵便番号変換表、外来語の一覧、絵文字を足したもの（`--source mozc --require-extra`）。上の「書き戻し版」はこの決定で置き換わる。
5. 公開リポジトリは **`ikari-zen/ikari-reranker`**（新規。非公開の学習のリポジトリはそのまま）。配布は **GitHub Release を正**（「変更できない」設定）、Hugging Face は同じ中身の写し（URL はコミット固定）。ikari-ime の xtask は **Release だけから取る**。いずれ学習側の本体も公開してよい場所。
6. 名前: モデル名は ikari の名を継承する（`ikari-reranker-130m-r1` など）。susanoo は内部名称で、**製品の中から消す**（ファイル名、形式の識別子、feature 名、crate 名、ログの語、設定の ID）。`xtask/src/scan.rs` の `DEV_LM_CRATE_WORD` は検査として残す。
7. 製品が読むのは **int8 の compiled だけ**。fp16 は dmg に入れず、同じ Release の別アーカイブとして置くだけ（ファイル名に精度を入れる）。ikari-ime のビルドは fp16 を参照しない。
8. モデルの版は `<大きさ>-r<N>` のタグで、上書き禁止。差し替えは「新しいタグ → ikari-ime の表を直す PR → snapshot の全セットで 1 位が悪化しないこと」。製品に入れる版は、学習側の判定の結果で別の学習（`r1` とは別の重み）に替わりうる（そのときも同じ手順でタグを作り直す。手順は §20）。国会会議録を学習に含むかは**調査中で未決**なので、名前・タグ・manifest の形は、含む・含まないのどちらでも変わらない設計にする。
9. **0.1.0 は 130m だけ**。70m は後の版。
10. モデルの JSON の `training.code.commit`（非公開の学習のリポジトリのコミット番号）は**残す**（出どころの証明）。
11. **別プロセスで動かすことを続ける**（ikari 本体の安定性のため）。LM の子（`ikari-lm-host`）と檻役（`IkariLMCage.xpc`）の仕組みは残し、子の中身を llama.cpp から Core ML の ikari-reranker に替える。製品から外すのは llama.cpp（と `lm-zenz` の分）だけ。エンジンは推論を持たない（ADR 0072 §5）。
12. クラス・型・ranker の名前（`ZenzRanker`・`ZenzConfig`・`ZenzHandle`、ranker の並びの名前 `"zenz"` など）は**中立にする**。名前の案と、ranker の並びの名前・`zenz.*` のキーの移行の手順はこの ADR で書く（§10）。
13. 設定の既定値（先行計算の締め切り 300ms、予算 30〜300ms、`alpha`、`idle_unload`）は **ikari-reranker の実測で決め直す**（掃引は LM あり・なし）。測る前の値は**暫定**（§11）。
14. 0.1.0 では、自由指定（`lm.model`、`user-*.gguf`）、取得の画面と機能の印（`urlModelFetch`）、`shell-core`・`shell-ffi` の `zenz-small` のプリセットと `--format zenz` を**外す**。
15. CLI と eval の `--lm <GGUF>` は、**ikari-reranker を入口にする形に変える**（gguf の zenz は `lm-zenz` の中だけ）。
16. 案内「GPU が使えないため、言語モデルは CPU で動いています」と、開発者向けの `developer.lm_status` の GPU/CPU の表示を**変える**。案内は、Neural Engine が使えず CPU で動いているときだけ「Neural Engine が使えないため、CPU で動いています」にする。`developer.lm_status` には**要求した装置と実際の装置**（CPU、GPU、Neural Engine）を出す（実機のログで、要求と実際が食い違うことがあったため）。
17. **ikari-reranker を GPU で動かすモードを足す**（Core ML の計算の装置を CPU と GPU にする）。**人手で切り替えるスイッチだけ**にする。位置づけは「Neural Engine の使用率が高いときの保険」で、既定は Neural Engine、GPU は逃げ道。**自動の切り替え（Neural Engine で遅いときに次の変換から GPU）は採らない**（切り替えに読み込みの時間がかかるため。将来やるなら別の ADR）。
18. **設定のキーは `engine.lm_compute` に一本化し、Windows にも及ぼす**（§19 の Q4。推奨と逆の決定）。`engine.lm_gpu` は置き換え、古いキーの読み替えは持たない（作者以外の利用者がまだいないため。CLAUDE.md）。値は `neural-engine`（macOS の reranker だけ）・`gpu`・`cpu`。zenz の経路は `gpu` → GPU を使う、`cpu` → 使わない、に対応づけ、動作は変えない。§0 の 2（Windows の zenz の前提は触らない）の例外は、**この設定のキーの一本化だけ**。
19. §19 の回答（確定）: Q1 = 書き戻した辞書はリリースのランナーで公開した上書き表から作り、表の置き場は **ikari-reranker の表だけの別のタグ**（辞書を変えたら表のタグを作り直す。変更できない `130m-r1` には入れない）。Q3 = 公開する JSON に `run_id`・`training.teacher`・`training.lambda`・`training.config_sha256`・`training.data_meta_sha256` も**残す**。Q5 = 0085（未マージ）は「0089 で置き換え」として記録だけを main に入れる。Q6 = 推奨どおり（コンパイルの結果は決まったときだけ消す。冷えた最初の読み込みをリリースノートと設定画面で案内する。§0 の 22 に合わせて、消す主体と時期・案内の文は §7.3 で改めた）。Q2 = 推奨どおり（確定は M9 のあと）。
20. **fp16 は製品にしない**（2026-12-24 ユーザー決定）。冷えた読み込みは約 25% 短いが（§1.6）、製品が読むのは int8 だけのまま。fp16 は 7 のとおり dmg に入れず、同じ Release の別アーカイブとして置くだけ。
21. **冷えている間の CPU の橋渡しは採らない**（2026-12-24 ユーザー決定）。冷えている間（M の Ready まで、L の読み終わりまで）は辞書の順だけで返す。CPU の時間は測った事実として §16 に残す（作らない。間に合うかの記録）。
22. **モデルを檻役のコンテナの決まった場所へ写し、そこから読んで、コンパイルの結果を保つ**（2026-12-24 ユーザー決定。§18 の「採らない」から外した）。写すのと照らすのは檻役（§7）。冷えた読み込みは、初回・モデルが替わったとき・macOS を更新したときだけになり、アプリの更新では冷えない。
23. **檻は A のまま**（2026-12-24 ユーザー決定。Fable の推奨）。reranker は専用の檻役 `IkariLMCage.xpc` の Sandbox の中の子で動かす。Sandbox を外す案（B エンジンの Sandbox を引き継ぐ、C Sandbox の外）は採らない（§18）。
24. **続けて失敗しても、CPU の子で試し直さない**（2026-12-24 ユーザー決定。廃案にした案をこの ADR の §8.2・§8.3 が再び書いていたので直した）。失敗したら、エラーを利用者に表示して、辞書の順で続ける。表示の文と出し方は、実装で今の `lm_notice`・`developer_note` を確かめ、ユーザーに聞く。zenz（開発用）の GPU → CPU の切り替えは今のまま。

## 1. 分かったこと（コードと書き出しを読んで確かめたこと）

### 1.1 main の今

- `resource/src/models.rs`: 表は `MODEL_PRESETS` の 1 つで、行は zenz-v3.2 small だけ。形は「1 ファイル + 取得元 + profile」。同じ URL と sha256 が `xtask/src/data/fetch.rs` にもあり、`models.rs` の試験がソースの文字列で一致を見ている。xtask はすでに `ikari-resource` に依存している。
- LM の子との取り決め（`lm/src/host/proto.rs`、版 2）: 標準入出力の枠（上限 1MiB）。親 → 子は `Score { id, prompt, candidates }` と `Cancel { id }`。子 → 親は最初に `Ready { version, device, gpu, devices }` か `Failed { kind: Load }`、以後は要求ごとに `Scores { id, nll }` か `Failed`。装置の語は `Unknown・Cpu・Gpu`。
- 檻役との取り決め（`lm/src/host/cage.rs`）: モデルは**エンジンが開いた 1 つのファイルを fd 3** で子に渡す。子の引数は檻役が固定の語から組む（`--model /dev/fd/3`、GPU の扱いは `CageGpu`）。
- 監督（`lm/src/host/scorer.rs`）: 準備の締め切り 60 秒（既定。製品の reranker は表で 180 秒に上書き。§8.3）、要求の締め切り 30 秒、連続 3 回の失敗で諦める。zenz の GPU の子が続けて落ちたら CPU だけの子で試し直す（開発用のまま）。**reranker では CPU の子に切り替えない**（§0 の 24）。
- `proto/ikari/engine/v1/engine.proto`: `LmState`（無効・読み込み中・準備済み・失敗）、`LmDevice`（未指定・CPU・GPU）。
- `scan`: 同梱のデータの `models/` には表の zenz だけを許す。LM の子だけは llama.cpp の印を許す。`DEV_LM_MARKS`（`raw input is not supported` と `susanoo`）は実行ファイルにだけ当てる。
- feature: `stack`・`engine`・`engine-ffi`・`eval`・`cli` の `lm` が zenz（llama.cpp）、`lm-metal`・`lm-vulkan` がその上。`ikari-lm` は `llama`・`metal`・`vulkan`。
- `release.yml`: 0.1.x のタグでは Windows を流さない。macOS の job は `raw/zenz` を束に入れる。
- zenz を前提にした所の洗い出し（リードが作った表。機械的な仕分けで約 2,000 行、主な行だけ人が読んだ）: モデルの表・ID・キー、画面の語、llama.cpp と gguf、Windows と NPU の測定、語だけの要確認、残す側。§14 は、そのうち macOS の製品の経路に関わるものを方針でまとめた。

### 1.2 実験用のブランチ（`exp/susanoo-b`。手元だけ）

- ikari-reranker を**エンジンのプロセスの中で**読む（`stack/src/lm.rs` の分岐。別プロセスの指定では誤り）。モデルはエンジンの XPC の `Resources/susanoo/<run_id>/`。
- 採点の crate は隣の非公開の場所を指す `path` 依存（ADR 0088 §4 で main には置けない）。
- 実機の観察（基準機）: 読み込みは 3 つの形（M・L・XL）を順に温め、合わせて**数十秒**（当時の準備の締め切り 60 秒に近い。今は 180 秒）。要求した装置は CPU と Neural Engine、ログの装置の語は CPU（要求と実際の表示が食い違う）。具体の値は公開の文書に書かない（ADR 0088 §3 の C）。
- 名前に susanoo が残る所: feature `lm-susanoo`・`susanoo`、`resource/src/susanoo.rs`、`engine/src/susanoo_model.rs`、設定の ID `susanoo-70m`・`susanoo-130m`、`Resources/susanoo/`、印 `.loading-susanoo`、ログの語、書き出しのファイル名と JSON の形式の識別子。

### 1.3 書き出しの中身

- 1 モデルは 7 ファイル: 入出力の記述の JSON、モデルの記述の JSON、`tokenizer.model`、`compiled/<名前>-int8.mlmodelc/` の 4 ファイル（`model.mil`、`coremldata.bin`、`analytics/coremldata.bin`、`weights/weight.bin`）。fp16 は別の `.mlmodelc`。
- 入出力の記述: 1 回の候補の上限（k）32、`window` 64、3 つの形（M・L・XL）、点の向き（小さいほど良い。zenz の NLL と同じ向き）。
  - **訂正（2026-12-24。学習側の回答）**: `window` 64 は**局所注意のトークンの幅**で、左文脈の長さではない（前の版は「左文脈の窓 64 字」と読み違えた）。**学習の左文脈は、整えたあとの末尾 40 字**（§8.2）。
  - 形（P, C）: M (64, 16)、L (128, 32)、XL (128, 96)。共有の部分が 128 トークンを超えるときだけ、左文脈の古い方を削る。XL になるのは候補が長いとき。
- 学習側の走査（130m の int8・fp16）: 手元のパス、ユーザー名、メール、非公開の組織名は 0 件。名前の文字列は 2 つの JSON の 9 か所だけ。こちらでも 130m の int8 の 4 ファイルに susanoo の語とホームのパスが無いことを確かめた。
- 学習側の改名の方法（回答。実装は学習側の了解のあと）: **再変換なしの詰め替え**。ディレクトリ名と 2 つの JSON の名前を書き換え、モデルの記述の新しい sha256 を入出力の記述に入れ直す。`run_id` と `code.commit` は残し、元の 2 つの JSON の sha256 を `source` の欄に足す。`weight.bin` と mlmodelc の中は変わらない。2 つの JSON の sha256 は変わる。

### 1.4 ADR 0085（未マージ）との関係

- 0085 は main に無く、ブランチ `feat/ikari-susanoo` にだけある提案（§17 の Q4〜Q7 は未回答）。この ADR は、0085 の中で使う決定を**この ADR に写して**持ち、0085 を参照するときは「0085（未マージ）」と書く。**扱いは確定（§0 の 19）: 0085 は「0089 で置き換え」として、状態を改めた記録だけを main に入れる**（本文は書き換えない）。
- 写した決定: 檻の子で動かす（0085 §3）、檻役の束の中のプリセットを ID で指す（§3.2）、子との取り決めの版 3（§3.3）、採点のコードをこのリポジトリで書き起こす（§4。crate は §3 の名前）、M を先に Ready にする（§6.3）、アイドルの解放をしない（§6.4）、装置の語（§7）、組の照合と辞書の配り方（§13。この ADR の §12）。
- この ADR は 0085 のうち、名前、zenz の扱い、取得元（K2）、同梱のモデルの数を改め、子の形と計算の装置を §8 で具体にする。

### 1.5 S1 のスパイクの結果（2026-12-24。捨てるコード。時間はすべて参考値）

- 条件: 本物の XPC の経路（launchd が檻役の XPC を起こし、檻役が `posix_spawn` で子を起こす）、檻役は本物の `lm-cage.entitlements`（`app-sandbox` だけ）、子は entitlement なし・Hardened Runtime、子の環境は空、ad-hoc の署名、モデルは檻役の束の `Resources/models/ikari-reranker-130m-r1/`。時間は、ほかのビルドと Neural Engine の試験が重なった中で測った参考値。
- **今の条件のままでは、CPU だけでも読めない。** Core ML がコンパイルの結果の置き場を CF のホームから決める。空の環境では `CFFIXED_USER_HOME` が無く、本物のホームの `~/Library/Caches/<檻役の ID>/` に書こうとして Sandbox に止められる（ログに `deny file-write-create`）。そのあと Core ML は原因の見えない別の誤りの文を返す。`HOME`・`TMPDIR` を渡しても直らない。Sandbox の外で環境だけ空にした場合は動く（原因は Sandbox と CF のホームの組）。
- **`CFFIXED_USER_HOME` を檻役のコンテナの `Data` にするだけで、CPU・GPU・Neural Engine の 3 つとも檻の中で動いた。Sandbox の例外は要らない**（そのあとの拒否は 0 件）。檻役が渡しても、子が起動の直後に自分で置いても（`confstr` の一時の場所 `…/Data/tmp/` から求める）動く。束の中のモデルは読めた（§7 の推測 (2) を確認）。
- Neural Engine はカーネルのログで子が Neural Engine の使い手として出た。GPU（MPSGraph）も動いた。**同じ装置どうしでは、檻の子と直の呼び出しで点がビットまで一致**。装置が違うと点は違う（1 例では順位は同じ。全セットは M9）。
- コンパイルの結果の置き場: `<檻役のコンテナ>/Data/Library/Caches/<檻役の ID>/com.apple.e5rt.e5bundlecache/<macOS のビルド番号>/`。数回の試しで **3.0 GB** に増えた（CPU だけの 1 回で約 760 MB。古い物が消えるかは未確認）。子の起こし直しと、子の実行ファイルの差し替えでは残る。**モデルのファイルを写し直すと（mtime を保っても）毎回コンパイルし直し**。鍵はファイルの実体と推測し、ikari.app を入れ替える（install・更新）たびと macOS の更新のたびに、最初の 1 回は冷えた読み込みになる見込み（推測）。
- 時間（参考値）: 冷えた Neural Engine は M 14〜24 秒、L 33〜47 秒、XL 27〜38 秒、全部で 80〜100 秒（当時の準備の締め切り 60 秒を超える。今は 180 秒）。温まった Neural Engine は全部で 1 秒未満。GPU は毎回、形ごとの温めに約 3 秒かかり、全部で約 10 秒（コンパイルの結果が残る形にならない）。CPU は温まっていれば約 1.1 秒。1 回の採点（M）は Neural Engine 15ms、CPU 45〜60ms、GPU 約 50ms。
- 試した例では、読みが約 240 字までは L で足り、それより長いと読みが長すぎる扱いで、**XL の形は一度も選ばれなかった**（XL が要る入力があるかは未確認）。
- 実験のブランチの読み込み（`Reranker::load`）は「全部を読む → 全部を温める」の順で、同じスレッドでは L・XL の読み込みの間（30〜47 秒）採点を返せない（§8.2 の指摘を実測で裏づけた）。
- 未確認（S1 の時点）: team の署名、OS の再起動のあと、Instruments での確認、静かなときの時間（静かなときの時間は §1.6 で測った）。

### 1.6 S1 の続き: 静かなときの読み込み（2026-12-24。int8、Neural Engine、冷えた状態。参考値）

- 条件: ほかのビルド・評価・Neural Engine の試験が無いことを、試しの前ごとに `ps` で確かめた（静か）。**Sandbox なしの直の呼び出し**で測った（コンパイルの結果の置き場の仕組みが檻の中と同じで、場所だけが違うことは §1.5 で確かめた）。測ったのは読み込みだけ（温めと採点は §1.5）。
- **コンパイルの結果の鍵は「パス」と「ファイルの inode」**。mtime と内容は鍵に入らない（その上に macOS のビルド番号のフォルダがあり、これは変えられない）。同じパス・同じ inode なら当たる（M で 0.2 秒）。パスが変わる（`mv`、別のパスへのハードリンク）と冷える（11.5 秒）。inode が変わる（`cp`、clonefile の `cp -c -p`、`ditto`）と冷える（11.7〜11.9 秒）。`touch` は当たる。
  - 帰結: モデルを束の中に置くと、**アプリを入れ替える（install・更新）たびに inode が変わり、必ず冷える**（clonefile でも防げない）。アプリを別の場所へ動かしても冷える。どのファイルの inode を見ているかは分けていない。→ §0 の 22 で、束の外（檻役のコンテナ）の決まった場所へ写して読む形にした（§7）。
- **順に読む（M → L → XL）**: M 11.8 秒、L 24.3 秒、XL 26.6 秒、全体 62.7 秒。**M + L は約 36 秒**。
- **1 つのプロセスでスレッドを 3 つ**（形ごとに並列）: 全体 61.5 秒で短くならず、**M が最後まで待たされる**（コンパイルが直列になる。Core ML の中のログの「global lock」によると推測）。**プロセスを 3 つ**: M 12.5 秒、L 27.8 秒、XL 45.1 秒、全体 45.1 秒（約 3 割短いが、M は遅れるだけ）。
- **fp16**: 全体 47.1 秒（int8 より約 25% 短い）。大きさは約 255 MB（int8 の約 2 倍）。
- Core ML の公開の設定: `reshapeFrequency = Infrequent` は変わらない。`specializationStrategy = FastPrediction` は長くなる（M 17.1 秒）。**コンパイルを短くする公開の設定は見つからなかった**（ドキュメントの範囲。非同期の読み込みは待ち方が変わるだけでコンパイルの量は同じと推測）。
- CPU: 冷えた M は 2.7 秒（採点は約 50 ミリ秒）。**CPU の全部と Neural Engine の全部を同時に読むと、Neural Engine の全体が 77.9 秒に延びる**（単独より 15 秒長い）。CPU の橋渡しは採らない（§0 の 21）。
- **susanoo 側の段の決定**（rerank の crate の実装が始まった。API は固まっていない）: 起動では M だけを読み、L は裏で読む（読み終わるまで L が要る入力は失敗を返す）。XL は指定したときだけ読む。点は段の分け方で変わらない見込み（susanoo 側のテストで確かめる）。**ikari 側の呼び方は、API が届くまで決め打ちしない**。
- 3 つの形を 1 つの可変の形にする案は、susanoo 側が採点のあとに回答する（§18）。

## 2. 問題

1. llama.cpp を製品から外し、同じ子と檻で Core ML のモデルを動かすとき、**今の取り決め（プロンプトの文字列、1 ファイルの fd、GPU か CPU か）に乗るか**。
2. 檻役の Sandbox の下で Core ML・Neural Engine・GPU が使えるか（S1 で、`CFFIXED_USER_HOME` があれば使えると分かった。§1.5）。読み込みが数十秒かかることと、子の起動・再起動・装置の切り替え・アイドルの解放の関係。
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
- **タグ = モデルの版**（`130m-r1`）。資産: `ikari-reranker-130m-r1-int8.tar`（製品が使う）、`ikari-reranker-130m-r1-fp16.tar`（置くだけ）、`SHA256SUMS` と、その**作者の鍵の署名**（ADR 0069 のリリースの鍵と同じ形。minisign）。
- **変更できない設定は、最初の Release を出す前に有効にする**。直すときは `130m-r2`。
- ADR 0069 §1・§2 は「配布元は ikari-ime の Releases だけ、証拠は 3 つ」。ikari-ime の利用者が受け取るのは今までどおり ikari-ime の dmg（中にモデルが入る）だけで、配布元は変わらない。モデルだけを取る人のために、`ikari-zen/ikari-reranker` を**モデルの公式の置き場**、Hugging Face を**写し**として、ikari-ime の README と ikari-reranker の README の両方に書く（ADR 0069 に追記）。
- Hugging Face は同じ tar を**同じバイト列で**置く写し（モデルカードは同じ README）。ikari-ime は参照しない。
- アーカイブの中身（最上位のディレクトリ `ikari-reranker-130m-r1/` の下）:

```
manifest.json      名前、版、精度、形式の識別子、ファイルの一覧（パス・sha256・大きさ）、ライセンスの名前、元のモデル、教師のモデル、学習データの出典の一覧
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
  - モデルの記述の JSON の `weights.file`（学習の重みのファイル名）は**配らないファイル**を指す。読み手（子）はこの欄のファイルを求めない（試験で確かめる）。モデルカードに「学習の重みは含まない。含むのは Core ML に変換したものだけ」と書く。
  - 公開の JSON に残る学習の記録（`run_id`、`training.code.commit`、`training.teacher`、`training.lambda`、`training.config_sha256`、`training.data_meta_sha256`）: **すべて残す**（§0 の 10 と 19）。

## 5. 決定 3: アーカイブの作り方と取り方（xtask）

### 5.1 作る: `cargo xtask model pack`（`xtask/src/model/` は新規）

- 入力は学習側の書き出しのディレクトリ。出力は §4 の tar と、表に貼る行（ファイルごとの sha256・大きさ、tar の sha256・大きさ）。
- **xtask の Rust の、自前の小さな ustar の書き手で作る**（crate を足さない）。並びはパスの昇順、mtime 0、uid・gid 0、名前は空、モード 0644、ディレクトリの項目は入れない、圧縮しない。
- 止めるもの: 並びが §4 と違う、manifest の一覧と実物が合わない、リンクや通常のファイル以外、全ファイルの走査で次が見つかる: `susanoo` の語（`find_dev_lm` と同じ探し方）、ホームと作業の場所のパス（`/Users/`、`/home/`、`/root/`、`/mnt/`）、**非公開の語の一覧**（組織名・リポジトリ名など。一覧はリポジトリの外のファイルで `--deny-words <file>` に渡す。リポジトリに語を書かない。ADR 0088 §4 の 3）。
- `pack` は書き換えない。作った tar を Release に上げるのは作者で、公開の操作はユーザーの了解のあと。

### 5.2 取る: `cargo xtask data fetch --only reranker`

- 表の URL（GitHub Release だけ）から取る。curl に `--proto =https --proto-redir =https --max-filesize <表の大きさ>` を足す（今の `xtask/src/data/fetch.rs` の `curl` は `--location` などだけ）。取ったら**先に tar の sha256 と大きさ**を照らす。合わなければ捨てる。これで tar の読み手に届くのは、表で承認したバイト列だけになる。
- 展開は Rust の ustar の読み手で: 種別が通常のファイル（`0`）の項目だけを受け、ヘッダのチェックサムを確かめ、名前は表のパスと完全に一致するものだけ。表に無い名前、`..`・絶対パス、リンク、重複、足りないファイルは止める。書く先は一時の場所で、全ファイルの**ファイルごとの sha256 と大きさ**を照らしてから `<data>/raw/models/<ID>/` へ rename する（途中まで書いた物を残さない）。
- 両方を表に持つ理由: tar の値は「取った物が Release と同じ」、ファイルごとの値は「束に入れる物・子が読む物が同じ」を示す。`build.sh` と子は tar を見ない。
- `model stage`（束へ写す）と `scan` は、`models/<ID>/` に**表に無いファイルがあれば止める**（Core ML はディレクトリごと読むので、余分なファイルも読み込みに関わりうる）。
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

## 7. 決定 5: モデルの置き場（束が元、檻役のコンテナの写しから読む。§0 の 22）

### 7.1 元: 檻役の束

- **元は檻役の束の `IkariLMCage.xpc/Contents/Resources/models/ikari-reranker-130m-r1/`**（0085（未マージ）§3.2）。中身は int8 の tar の中身（fp16 は入らない。§0 の 20）。エンジンの XPC の `Resources/data/models/` は製品では空。
- 理由: (1) Core ML はディレクトリのパスで読むので、「1 ファイルを fd 3 で渡す」に乗らない。(2) 檻役と子は自分の束の中を読める（S1 で確認）。(3) エンジンはモデルのファイルを開かず、推論の部品にも触れない（§0 の 11）。
- 束の中身は、ビルドのときに署名が封印する（`build.sh` が `CodeResources` を確かめる）。`build.sh` は 1 回だけ写して署名し、install と更新は束ごと置き換えるだけ。**束の中のモデルは、どの部品も書かない**（§9 で見る）。

### 7.2 読む物: 檻役のコンテナの写し

- **置き場（案。採る）**: `<檻役のコンテナ>/Data/Library/Caches/ikari-models/<モデルの ID>/`（例 `…/ikari-models/ikari-reranker-130m-r1/`）。
  - `Library/Caches` に置く理由: 束から作り直せる物で、Apple の置き場の考え（作り直せる物は Caches）に合う。コンパイルの結果（同じ `Library/Caches` の下）と同じ扱いになる。
  - 推測（未確認）: Time Machine の対象から外れる。OS が容量の足りないときに消すことがある（消されても次の起動で写し直すだけ。冷えた読み込みが 1 回増える）。
  - 採らない案: `Data/models/<ID>/`（Caches の外。バックアップに 130 MB が入ると推測）、`Library/Application Support`（同じ）。
- **キャッシュの鍵はパスと inode**（§1.6）なので、**写しのパスと inode を変えない**のが要: 写すのは「無いとき」と「照合に落ちたとき」だけ。子は読み取りだけで開く。`touch`・書き直し・mtime の更新をしない（mtime は鍵に入らないが、書く処理そのものを置かない）。
- **誰が写すか: 檻役**（`ikari-lm-cage`。Rust。自分の束の `Resources/models/` を読め、自分のコンテナの `Data` に書ける）。子を起こす前に、`Preset(ID)` の起動の要求ごとに次を行う（エンジンから受けるのは ID と装置の語だけで、パスは受けない。ADR 0077 §3.1 のまま）:
  1. 写しの場所を、**子と同じ関数**（`confstr(_CS_DARWIN_USER_TEMP_DIR)` から `…/Data` を求める §8.5 の関数と、ID から場所を組む関数）で決める。
  2. 写しがあれば、**表の 7 ファイルの sha256 と大きさを照らす**（読むだけ。inode を変えない）。合えば、そのまま子を起こす。
  3. 無い・合わない・余分なファイルがある（ディレクトリの中身が表の並びと違う）なら、写しを消し、**一時の名前（`ikari-models/.<ID>.tmp-<pid>/`）に束から写し**、写しながら元の sha256 も照らし（束の取り違えの検知）、全部合ったら `rename` で `ikari-models/<ID>/` にする（最終のパスで 1 回だけ新しい inode ができる。途中で落ちても半端な写しを最終のパスに置かない）。写し直したときは、コンパイルの結果（§7.3）も消す（古い inode の結果は二度と当たらない）。
  4. `ikari-models/` の下の、今の ID でない物（前のモデルの写し、残った一時の名前）を消す。消したら、コンパイルの結果も消す。
  5. どれかで失敗（ディスクが足りない、束の元が表と合わない、書けない）したら、子を起こさず、起動の返事を新しい語 `model-unavailable` にする。エンジンは起動の失敗に数え（`HostHealth`）、LM なし（辞書の順）で動く（入力は止まらない）。
- **子は**、`--preset <ID>` から同じ関数で写しの場所を決め、そこから読む（引数は今の `--preset <ID> --compute <装置>` のまま。パスを受けない）。子は sha256 を照らし直さない（檻役が起こす直前に照らした。時間を 2 回払わない）。写しが無ければ `Failed { kind: Load }`。Sandbox の外（開発の直の起動。§8.5 の「形が違う」とき）では、今までどおり自分の束の `../Resources/models/<ID>/` を読む。
- **照合の頻度**: 子を起こすたび（130m の int8 で約 130 MB。時間は S5 で測る。推測では 1 秒未満）。重ければ、「写したあと最初の 1 回 + 子が落ちたあと」に減らす案を S5 の結果で決める。
- **檻役が持つことになる処理（ADR 0077 の改め）**: 0077 は檻役を「決まった実行ファイルを決まった引数で起動し、止めて回収するだけで、判断を持たない」とした。写しと照合は、**表で決まったファイルを、決まった場所へ写して照らすだけ**で、エンジンから受ける値（ID）は表で検査済み。いつ起動し・止め・諦めるかの判断は増えない（エンジンのまま）。§15 で 0077 に追記する。

### 7.3 コンパイルの結果

- **場所（S1 で分かった）**: `<檻役のコンテナ>/Data/Library/Caches/<檻役の ID>/com.apple.e5rt.e5bundlecache/<macOS のビルド番号>/`。
- **大きさ**: 試しで 3.0 GB に増えた（装置を替えて何度も読んだため）。装置 1 つ・モデル 1 つなら 1 組と推測（S5 で測る）。
- **消し方（§0 の 19 の Q6 (a) を改める）**: 写しがあればアプリの更新では冷えないので、**「アプリの版が変わったら消す」はやめる**。消すのは**檻役**で、次のときだけ（子を起こす前、子がいない間）:
  1. 写しを写し直したとき・前のモデルの写しを消したとき（§7.2 の 3・4）: `com.apple.e5rt.e5bundlecache` の下を全部消す（どの項目がどのモデルの物かは分からない。モデルは 1 つなので全部でよい）。
  2. macOS のビルド番号が変わったとき: `com.apple.e5rt.e5bundlecache` の下の、今のビルド番号（`sysctl kern.osversion`）でないフォルダを消す（**案**。フォルダの名前の形は Apple の内部で、変わりうる。名前が今のビルド番号の形に合わない物は触らない。S5 で、OS の更新のあとの形を確かめてから入れる）。
  - 子はコンパイルの結果を消さない（前の版の「子が印を比べて消す」は檻役の 1 か所に寄せた）。
  - 上限の大きさで消す形は採らない（消すと次が冷える）。
- **冷えた読み込みの案内（§0 の 19 の Q6 (b) を改める。数値は暫定）**: 冷えるのは**初回、モデルが替わったとき、macOS を更新したとき**だけ（アプリの更新では冷えない）。M の読み込みに約 12 秒、L に約 24 秒（静かなときの参考値）で、その間は辞書の順で変換する。リリースノートと設定画面の「読み込み中」の説明に、次の趣旨で書く: 「初めて使うときと、言語モデルが替わったとき、macOS を更新したときは、最初の 15 秒ほど言語モデルの並べ替えが効きません。長い読みでは、さらに 30 秒ほど効きません。」（秒数は S1 の残りと S5 のあとに確定。文言は実装の PR でユーザーに確かめる）

### 7.4 真正性と残る害

> 2026-12-24 追記（レビュー反映）: 写しの用意（照合、消す、写す、コンパイルの結果を消す）は、**ほかの子が生きている間は行わず、`Busy` を返す**。檻役は用意と起動を 1 つずつに直列にする（一時名には連番を付ける）。副作用: smoke の別のエンジンが、ユーザーの子が動いている間に表のモデルを起動すると `Busy` になる（失敗には数えない扱いかどうかは実機で確かめる）。

- **守りの考えが変わる**: 子が読むのは束（署名で封印）ではなく、書ける場所の写し。真正性は**檻役が子を起こす前に、表の sha256 で写しを照らす**ことで保つ（照らすのは子ではなく檻役。子が乗っ取られて写しを書き換えても、次に子を起こす前に檻役が見つけ、写しとコンパイルの結果を消して束から写し直す）。表は檻役の実行ファイルの中にあり、束の署名で封印されている。
- **残る害（1）照合と読み込みの間の窓**: 写しも、コンパイルの結果も、子と同じ Sandbox（檻役のコンテナ）の中にある。走っている子が乗っ取られると、写しを書き換えられる。子は読み込みのあと写しを読み直さないので、その子の中では効かないが、次の子が読むまでの間に書き換えられた物は、次の起動の照合で見つかる。**照合は子がいない間に行う**（檻役は 1 本の接続に子 1 つ。エンジンは前の子を止めてから次を起こす。§8.6）。生きている子があるときは、檻役は写しの用意をせず `Busy` を返す（上の追記。窓は閉じる。製品はエンジン 1 つ）。
- **残る害（2）コンパイルの結果は照合の外**: 前の子が書いた物を次の子が読み、実行する。乗っ取られた子は、次の子が使うコンパイルの結果を書き換えられる（ADR 0077 §5 の「前のモデルが置いたファイルを、次の子が読める」と同じ種類。写しの照合では見つからない）。0077 §5 の勧め（モデルを替えたらコンテナを消す）は §7.3 の 1 で当てる。毎回の起動で消すと毎回冷える。
- Core AI の形では、`coreai-cache` が正常終了のあとも消えず、照合の外のまま残る。檻の外の `aned` には檻が効かない（ADR 0091 §14.2）。
- どちらも、檻の子が乗っ取られたあとの話で、子に届くのは表で照らしたモデルと採点の要求だけ（ADR 0072 段 2）。`SECURITY.md` の限界に書く。

### 7.5 ディスクと、利用者への説明

- 檻役のコンテナに、写し（約 130 MB）とコンパイルの結果（大きさは S5）が残る。場所は `~/Library/Containers/<檻役の bundle ID>/`（既定は `io.github.ikari-zen…` の檻役の ID）。
- **アプリを消しても、コンテナは消えない**（macOS はアプリを消してもコンテナを残す。README のアンインストールの手順は今、エンジンのコンテナだけを「任意で消す」に挙げていて、**檻役のコンテナが無い**）。README のアンインストールの手順と、プライバシーとディスクの使い方の説明（`docs/privacy.md` 相当。置き場はレーン E が決める）に、檻役のコンテナの場所・中身（モデルの写しとコンパイルの結果。利用者の入力は置かない）・消してよいこと（次に使うとき写し直し、冷えた読み込みになる）を書く。
- **Core AI を取得した利用者のとき（ADR 0091 §5、§6）**: 同じコンテナに、取得した機種ごとの組（`ikari-models/<ID>/core-ai-<機種>/`。約 265 MB の見込み）が加わる。設定画面の「Core AI を削除」で消せ、コンテナごと消してもよい（取り直しになる）。README のアンインストールの手順は、この場所と中身を書いた（L4）。取得で通信することは、README の「プライバシー」と `SECURITY.md` に書いた（配信元に IP アドレスと機種ごとの URL が伝わる。入力は送らない。オフライン版は Core AI なし、自動の更新なし）。

## 8. 決定 6: 子のプロセスで Core ML を動かす形

### 8.1 起動（檻役との取り決め）

- 起動の要求のモデルを **`Gguf(fd)`（`lm-zenz` だけ）と `Preset(ID)`** に分ける。`Preset` では、エンジンは表の ID（列挙の語）と**計算の装置の語**だけを送り、fd を付けない。檻役は ID を表で検査し、子の引数を固定の語から組む。パスは受けない・組まない（ADR 0077 §3.1）。
- **子の引数**: 製品は `--preset <ID> --compute <neural-engine|gpu|cpu>`。`--model <GGUF>`・`--gpu` は `lm-zenz` のビルドの子だけが持つ。
- 子は `--preset <ID>` から、檻役のコンテナの写しの場所（§7.2）を決めて読む（Sandbox の外の開発の起動だけ、自分の束の `../Resources/models/<ID>/`）。sha256 の照合は檻役が子を起こす前に行う（§7.2。子は照らし直さない）。
- **`CageGpu` を `ComputeUnits { NeuralEngine, Gpu, Cpu }` に広げる**（Core ML の計算の装置の指定「CPU と Neural Engine」「CPU と GPU」「CPU だけ」に対応。zenz は `Gpu`・`Cpu` だけを使う）。檻役の取り決めの版を上げる。
- **檻役は、`Preset` の起動の要求のたびに、子を起こす前に写しを用意して照らす**（§7.2）。失敗したら子を起こさず、返事の新しい語 `model-unavailable` を返す。檻役の取り決めの版は、契約のコミットの版 2 に含める（まだ main に無いので、版を分けない）。最初の写し（約 130 MB）と照合で起動の返事が遅れるので、起動の返事の締め切り（今は 5 秒）を `Preset` で足りるか S5 で測る（足りなければ `Preset` だけ別の締め切り）。
  - **契約（PR #738）で決めた**: `Preset` の起動の返事の締め切りは別の定数 `PRESET_LAUNCH_REPLY_DEADLINE`（**暫定 30 秒**。S5 で決める。使うのはレーン A）。親が締め切りで諦めたあとも檻役が写しを続けたときの一時の名前は、§7.2 の 4（次の起動で消す）で片づける。
  - 写しの場所の関数（檻役と子で共有。`host::container`）: `container_data_dir() -> io::Result<Option<PathBuf>>`。`Ok(None)` は Sandbox の外（束を直に読む。開発の起動）、`Err` は檻の中なのに場所を求められない（束に落とさず、子は `Failed { kind: Load }`）。形の判定は `data_dir_from_temp_dir()`（試験つきの純粋な関数）、場所は `preset_copy_dir()`（`<Data>/Library/Caches/ikari-models/<ID>/`）。confstr の呼び出しと檻の中かの見分けはレーン A。
  - **檻役の断りは型で届く**: `CageClient::launch` は、檻役が `ok` でない返事をしたとき、`io::Error` の中身を `CageRefused { reply: Option<CageReply> }` にする（`CageRefused::of` で取り出す）。**`ModelUnavailable` を受けたら、装置を替えて試し直さず諦める**（`HostHealth` の `gave_up`。§8.3 の作り直しの時まで）。写しや照合の失敗は装置を替えても直らないため。
- **子の環境は空のまま**（`lm/src/host/cage/spawn.rs` の「子の環境変数は固定の空」。ADR 0077 Q1 の条件 2）。Core ML に要る `CFFIXED_USER_HOME` は、子が起動の直後に自分で置く（§8.5。S1 で、無いと CPU だけでも読めないと分かった）。

### 8.2 採点（子との取り決め。版 3）

- **既存の枠・`Cancel`・返事の形に乗る**。変えるのは 3 つ:
  1. `Score` の入力を `Prompt(String)`（zenz）と `Raw { left, reading }`（reranker）に分ける。
     - **左文脈の整えは子が行う**（学習側の score は整えない。呼ぶ側の仕事）。`normalize_left`: 改行をそろえ、改行以外の制御文字と行頭の全角の空白（U+3000）を消し、改行を除いてつなぎ、**末尾の 40 コードポイント**を取る。読みは `normalize_reading`（カタカナ → ひらがな、ヽ → ゝ、ヾ → ゞ）。エンジンに reranker のコードを入れないため、どちらも子の中の reranker のコードに置く。
     - **親は、整えたあとに 40 字以上残る量だけを送る**（檻の中へ送る文字を減らす狙いは残す。ADR 0077 §5 の残る害を広げない）。**案（採る）: 親は左文脈の末尾 128 コードポイントで切って送る**（整えで減るのは改行と制御文字と行頭の空白だけなので、ふつうの文では 40 字以上残る。改行や空白が多い文で 40 字に満たなくても、学習で短い左文脈も見ているので点は出る、と推測）。128 は表の reranker の行の値（`left_send_chars`）に持ち、M6 の掃引のときに、整えたあとの長さが 40 に満たない割合を数える。前の版の「64 字」は読み違いに基づくので捨てる。
     - 先行計算の鍵は、送る 128 字（切ったあとの左文脈）と読み。
     - 採らない案: 親が 40 字に整えて送る（整えは reranker のコードで、エンジンに入れない）。親が切らずに送る（檻に入る文字が増える。§18）。
  2. `Ready` の装置を「**要求した装置**（`ComputeUnits`）と**実際の装置**（`LmDevice`: `Unknown・Cpu・Gpu・NeuralEngine`）」の 2 つにする（§0 の 16）。実際の装置は子が Core ML の計算の計画（`MLComputePlan`）の主な演算の割り当てで決め、判定できなければ `Unknown`。`gpu`（`GpuState`）は zenz の語として残す。
  - **`Reply::Loaded`（契約 PR #738 で足した）**: 全部の形（L まで）の読み込みが済んだ知らせ。`Ready` のあとに 1 回だけ、入力を待たずに来る。`Ready` のあとには **`Loaded` か `Failed { id: 0, kind: Load }` のどちらか 1 枚**が来る。入力に結び付かないので `id` の欄を持たない（**要求の `id` は 1 から。0 は入力に結び付かない知らせに使う**）。zenz の子は送らない（`Ready` の時点で全部済んでいる）。全部の読み込みの締め切り（§8.3 の (2)）は、親が `Loaded` を待って計る。
  3. **`Ready` は「M の形の読み込みと温めが済んだ」時点で返す**（冷えた Neural Engine で約 12 秒（静かなとき。§1.6）。当時の準備の締め切り 60 秒に収まる。今は 180 秒）。L は同じ子の中で M のあとに裏で読む。L が読み終わるまで、L が要る長さの入力は**失敗に数えない返事**（新しい種類 `NotReady`）で返し、エンジンはその変換を LM なし（辞書の順）で返す。M で代わりに採点はしない（M の入力の長さを超える入力は M に入らない）。susanoo 側の段の決定（§1.6）と同じ形。
  4. **XL は 0.1.0 では読まない**（susanoo 側では「指定したときだけ読む」。S1 の例では一度も選ばれなかった。§1.5）。XL が要る長さの入力は、今の「読みが長すぎる」と同じ扱い（辞書の順）。指定して読む口は製品に出さない（開発の検証で使う）。
  5. **読み手の誤りと返事の対応（契約 PR #738 で確定）**。学習側の読み手の誤りは `Fallback(ReadingTooLong)`・`Input`（候補が 33 個以上、空の読み・表記）・`CoreMl`・`NonFinite`、まだ読んでいない形は `NotReady { Loading | NotRequested | Failed }`。子はこれを次の返事にする。`NotReady` には理由 `NotReadyReason { Loading, TooLong, LoadFailed }` を付け、**どの理由も失敗に数えない**（辞書の順で返す）:

     | 読み手 | 子の返事 | 親（監督） |
     | --- | --- | --- |
     | `NotReady(Loading)` | `NotReady(Loading)` | 数えない |
     | `Fallback(ReadingTooLong)`、`NotReady(NotRequested)`（XL） | `NotReady(TooLong)` | 数えない |
     | `NotReady(Failed)`（L の読み込みに失敗したあとの、L が要る入力） | `NotReady(LoadFailed)` | 数えない（入力ごとには数えない） |
     | L の読み込みの失敗そのもの | `Ready` のあと、入力を待たず **`Failed { id: 0, kind: Load }` を 1 回** | 下の「L の読み込みの失敗」 |
     | `CoreMl`、`NonFinite` | `Failed { kind: Inference }` | 数える（今の `record_failure`） |
     | `Input` | `NotReady { TooLong }`（数えない。子を殺さない。2026-12-24 のレビューで改めた） | 空の読み・表記は親が送る前に弾き（数えない）、符号化すると 0 トークンになる表記などが届いても、その候補だけ辞書の順で返す。候補は親が k = 32 で切る |

     - **L の読み込みの失敗**: 子は `Failed { id: 0, kind: Load }` を 1 回送る。監督（`HostScorer`）は**子を捨てて起こし直し**、**M の採点の成功では戻らない数**（`HostHealth.load_failures`）に数える。全部の読み込みの締め切り（§8.3 の (2)）を `Loaded` が来ないまま越えたときも同じに扱う。数え方は `record_failure` と同じ。**reranker では CPU の子への切り替えをせず**（§0 の 24）、上限に達したら `gave_up`（辞書の順で続け、失敗を表示する）。
       - 理由: L の失敗を入力ごとに数える（前の版の「`NotReady(Failed)` → `Failed { Inference }`（数える）」）と、M が生きている子を、長い読みを 3 回打つだけで諦める。逆に 1 回数えて使い続けると、次の M の成功で数が 0 に戻り、L の無い子を使い続ける。入力に結び付けない知らせにしたので、長い読みを打たなくても親が気づける。
     - score は `!Send` で、途中で止める口も締め切りも無い（§8.3 の「Core ML の採点は途中で止まらない」と同じ）。
- **子の中のスレッド（基本の形）**: **読み込み専用のスレッド 1 つ + 採点のスレッド 1 つ**。読み込みのスレッドは M → L の順に読み、M を温めたら `Ready` を出し、L を読み終えたら採点のスレッドに渡す。採点のスレッドは標準入力からの要求を受け、入力の長さで形を選ぶ（L がまだなら `NotReady`）。
  - 理由: 1 つのプロセスの中で形ごとにスレッドを分けても、コンパイルが直列になり全体は短くならず、**M が最後まで待たされる**（§1.6。61.5 秒）。順に読めば M は約 12 秒で済む。
  - 前提: Core ML の物を、読んだスレッドから採点のスレッドへ渡せること（実験のブランチの口は `!Send`）。渡せなければ、「形ごとに 1 つのスレッドを持ち、読み込みは M → L の順に 1 つずつ始める（前の形の読み込みが終わってから次を始める）」形にする。どちらでも取り決め（`Ready`・`NotReady`・`Score`）は同じ。
  - **susanoo 側の rerank の crate の API が届くまで、呼び方（どの関数で M を読み、どう L を裏で読ませるか、スレッドを crate が持つか子が持つか）は決めない**（§1.6）。API が届いたら、この節に追記して決める。
  - 「読み込みと採点を 1 つのスレッド」にしない理由: L を読んでいる間は M の採点も返らない。親は `Ready` の直後に暖機の採点（`lm/src/ranker.rs` の `warm_up`）を送り、要求の締め切り（30 秒。`lm/src/host/scorer.rs`）で返事が無ければ失敗に数えて子を kill する。L の読み込みは冷えて約 24 秒（重なった中では 33〜47 秒）なので、ここで落ちうる。
  - 採らない案: 「読み込みの間は要求の締め切りを止める」を取り決めに書く。監督が子の中の段を知ることになり、固まった子を見つける締め切りの意味が弱まる。
  - S1 で、実験のブランチの「全部を読む → 全部を温める」の 1 つの流れでは、L・XL の読み込みの間（30〜47 秒）採点を返せないことを確かめた。L の読み込み中に M の採点が遅くならないか（Neural Engine の取り合い）は S2 で最初に測る。
- 候補の上限（k = 32）: ranker が 1 回に送る候補を、表の reranker の行の上限で切る（超えた分は LM の点なしで辞書の順）。枠の上限（1MiB）には十分に収まる。
- 点の向きは zenz の NLL と同じ（小さいほど良い）なので、`Scores { nll }` のまま運び、混ぜ方（`alpha`）は親の ranker が表の値で行う。
- `engine.proto`: `LmDevice` に `LM_DEVICE_NEURAL_ENGINE` を足し（足すだけ）、状態の返事に**要求した装置の欄を新しく足す**。`developer.lm_status` は両方を出す（§0 の 16）。`LmDevice` に語を足すと、`LmDevice` を網羅して `match` する Rust のコード（どの OS でもコンパイルされる）が落ちるので、契約のコミットで全部を直す（`windows/` の C# には `LmDevice` の参照が見当たらない。`git grep` で確かめた）。

### 8.3 締め切り、取り消し、落ちたとき

- 要求の締め切り（30 秒）、取り消し（ADR 0074）は**今のまま**。
- **Core ML の採点は途中で止まらない**（実験のブランチの採点は、始める前にだけ取り消しを見る）。取り消しは「次の要求を待たせない」ことにしかならず、取り消したあとの次の要求は前の採点が終わるまで待つ。その待ちを M10 で測る。
- **準備の締め切りは 180 秒に改めた（2026-12-31 ユーザー決定）**: 310m の冷えた初回読み込みと全体の読み込みが 158〜273 秒かかる実測による（最初の `Ready` は 13 秒）。次の「暫定は 60 秒のまま」は古い。表は `resource/src/models.rs`（`ready_deadline_ms: 180_000`）。
- **締め切りを 2 つに分ける**（どちらも表の reranker の行に持つ）: (1) **準備の締め切り**（起動から M の `Ready` まで）。冷えた M は約 12 秒（静かなとき。§1.6。重なった中では 14〜24 秒）で、**暫定は今の 60 秒のまま**。(2) **全部の読み込みの締め切り**（L の読み込みが固まっていないかを見る。XL は読まない）。基準は M + L の約 36 秒（静かなとき）。**暫定（仮置き）は 300 秒のまま**とし、S2 と S1 の残り（檻の中、team の署名、OS の再起動のあと）の最悪の値の数倍に改める（重なった中では 2 倍ほどに延びた。§1.5）。越えたらその子を失敗に数えて起こし直す。親は `Loaded`（§8.2）が来るまでを計り、越えたら L の読み込みの失敗と同じに扱う（`load_failures`。§8.2 の 5。計時はレーン A。契約では `HostLimits::full_load_deadline`）。
- 諦め: 今は連続 3 回の失敗でエンジンの再起動まで LM なし（`HostHealth::gave_up`）で、XPC のエンジンは長く生きるので、実質ずっと LM なしになる。reranker では**次のときに失敗の数え（`HostHealth`）を作り直す**: `engine.lm_compute` を切り替えたとき（実装済み）、諦めてから一定の時間がたったとき（**未実装。別の issue。0.1.0 を配る前に要る**。時間は暫定、§11 の実測で決める）。
- 途中で kill した子のコンパイルが無駄になり、次の子がまた最初からになるかは未確認（S2 で見る。なるなら、締め切りを越えるたびに読み込みが繰り返される）。
- 装置の試し直し: **しない**（§0 の 24。2026-12-24 ユーザー決定。この ADR の前の版にあった「続けて失敗したら `cpu` の子で試し直す」は廃案）。続けて失敗したら `gave_up` にして LM なし（`lm=failed`）、辞書の順で続ける。**zenz には落とさない**（製品に無い）。
- 読み込み中は `lm=loading` で、辞書の順で変換する（入力は止まらない）。
- 案内（`lm_notice`）: reranker では、**要求が Neural Engine で、実際が CPU のときだけ**「Neural Engine が使えないため、CPU で動いています」を出す。要求が GPU で実際が CPU のときの文は、実装の PR でユーザーに確かめる。実際が `Unknown` なら出さない（**子が実際の装置を `Unknown` で知らせる間は、製品では出ない**。出るのは S3 の `MLComputePlan` の判定のあと）。zenz の今の文は `lm-zenz` の中に残る。

### 8.4 読み込みの長さと、起動・再起動・アイドルの解放（S1 の参考値）

- 冷えた Neural Engine（初回・モデルが替わったとき・macOS の更新のあとの最初の 1 回。§7.3。アプリの更新では冷えない）: 静かなときで M 約 12 秒、L 約 24 秒、M + L 約 36 秒（XL は読まない。読めば全体 約 63 秒）。重なった中では M 14〜24 秒、全部で 80〜100 秒（§1.5）。CPU で同時に読むと Neural Engine の読み込みが延びる（§1.6）。温まった Neural Engine: 全部で 1 秒未満（子の起こし直しでもコンパイルの結果は残る）。GPU: 毎回約 10 秒。CPU: 温まっていれば約 1 秒。
- 子を起こし直すこと自体は、温まっていれば軽い（1 秒未満）。重いのは冷えた最初の 1 回と、GPU のとき。
- アイドルの解放（`idle_unload`）の既定は §11 の実測で決め直す（§0 の 13）。温まった Neural Engine なら読み直しは 1 秒未満なので、**解放してよい側に寄る見込み**（推測。GPU では約 10 秒）。測るまでの暫定は「reranker では解放しない」のまま。
- 子の再起動を減らすため、子の側の失敗（形が足りない、候補が多すぎる）は子を落とさずに返事で返す。

### 8.5 檻（App Sandbox）の下で Core ML を動かす — `CFFIXED_USER_HOME` を子が自分で置く（S1 で確かめた）

- **Sandbox の例外は足さない**（S1: CPU・GPU・Neural Engine の 3 つとも、例外なしで動いた）。
- 要るのは `CFFIXED_USER_HOME` だけ（§1.5）。**案 (イ)「子が起動の直後に、自分で置く」を採る。** 檻役の取り決め（ADR 0077 Q1 の条件 2: 子の環境は空）は**変えない**ので、ユーザーへの確認は要らない。
- **子の契約**（`ikari-lm-host` の `main` の最初。reranker でも zenz でも同じに行ってよい）:
  1. **ほかのスレッドを作る前、Core ML と CF の関数を一度も呼ぶ前**に行う（`setenv` はスレッドに対して安全でなく、CF はホームを最初の呼び出しで決めて覚えると推測するため）。
  2. `confstr(_CS_DARWIN_USER_TEMP_DIR)` で一時の場所を取り、それが `<…>/Library/Containers/<檻役の ID>/Data/tmp/` の形であることを確かめ、末尾の `tmp/` を除いた `…/Data` を `CFFIXED_USER_HOME` に置く。
  3. 形が違う（Sandbox の外で起こされた、など）ときは置かずに進む（開発の直の起動では本物のホームを使ってよい）。檻の中なのに取れないときは、読み込みの失敗（`Failed { kind: Load }`、固定の語）にする。
  4. 置いた値はログに書かない（ホームのパスを含む。NFR-19）。
- 理由: 檻役は判断を持たない部品（ADR 0077）で、環境を渡す口を足すと、渡せる変数の検査が檻役に要る。子が自分のコンテナの場所を OS から求めれば、外から何も受け取らずに済む。
- `HOME`・`TMPDIR` を渡す案は効かなかった（S1）。

### 8.6 GPU のモード（人手のスイッチだけ。§0 の 17）

- **設定のキー `engine.lm_compute`**（値は `neural-engine`・`gpu`・`cpu`）。Windows を含めて `engine.lm_gpu` を置き換える（§0 の 18）。位置づけは、Neural Engine の使用率が高いときの保険。画面のどこに置くかは §19 の Q2。
- **既定**: macOS の製品（reranker）は `neural-engine`。Windows と `lm-zenz` のビルド（zenz）は、今の `engine.lm_gpu` の既定（`on`）に当たる `gpu`。既定は OS とビルドで Rust（`shell-core` の既定、`engine` の設定）が決める。
- **zenz の経路への対応づけ**: `gpu` → GPU を使う（今の `use_gpu = true`。Metal のビルドの今の動きも同じ）、`cpu` → 使わない（`use_gpu = false`）。zenz の動作は変えない。
- **使えない値の扱い（案。採る）**: その実行物で使えない値（Windows や zenz の `neural-engine`、ほかの知らない語）は、**誤りにせず、そのビルドの既定として扱い、ログに 1 行書く**（設定ファイルは書き換えない）。設定画面は Rust が返す「選べる値」だけを出す（Windows は `gpu`・`cpu`、macOS の製品は `neural-engine`・`gpu`（`cpu` は開発者向け））ので、画面からは使えない値を選べない。手で書いた設定ファイルや、macOS から写した設定でも、変換は止まらない。
  - 採らない案: 誤りとして LM を止める（手で写した設定で LM が黙って効かなくなる）。`neural-engine` を Windows で `gpu` と読む（Windows に NPU の道を作るときに意味がずれる。今は既定に倒せば足りる）。
- **古いキー `engine.lm_gpu` は読まない**（読み替えの互換は持たない。§0 の 18）。作者の設定ファイルに残っていれば無視され、既定になる。リリースノートと `docs/phase2-contract.md` の設定の表に書く。
- 開発用の環境変数 `IKARI_LM_GPU`（`dev-knobs`）は、この ADR では変えない（製品に入らない。名前を揃えるのは別の機会）。
- **切り替えたときの動き**: その場で、今の子を止めて新しい装置で子を起こし直す（次の起動を待たない）。失敗の数えを作り直す（§8.3）。読み込みの間は `lm=loading` で辞書の順に変換する（入力は止まらない）。読み込み直しの長さ（S1 の参考値: GPU へは毎回約 10 秒。形ごとの温めに約 3 秒ずつかかり、コンパイルの結果が残らない。Neural Engine へ戻すのは温まっていれば 1 秒未満）は、人手の切り替えでまれなので受け入れる。画面の説明に「切り替えてからしばらく、言語モデルの並べ替えが効かない」と書く。
- **子 1 つに装置 1 つ**。装置は子の起動の引数で決め、子の中では切り替えない。2 つの装置のモデルを同時に持たない。
- 判断はエンジン（Rust。ADR 0060 §7 のモデルの切り替えと同じ流れ）。
- 決めるための実測: 装置で点と 1 位が同じか（M9。違えば `alpha` などを装置ごとに表に持つかを決める）、負荷をかけた状態での装置ごとの時間と描画との取り合い（M10）。

### 8.7 同じプロセスの読み込み（評価・CLI）

- 実験のブランチの `stack/src/lm.rs` の分岐（`build_susanoo`）は**そのまま持ち込まない**。読み込みと採点を `ikari-lm` の `reranker` の 1 か所に書き起こし、子の `load` と `stack` の `lm-reranker`（開発用）の両方から呼ぶ（二重に持たない）。ADR 0072 §5 は「評価と CLI は同じプロセスで読めてよい」。
- **CLI と eval の入口**（§0 の 15）: `--lm <path>` は ikari-reranker のモデルのディレクトリ（入出力の記述の JSON があるディレクトリ）を受ける。`--compute neural-engine|gpu|cpu` を足す。gguf の zenz は `lm-zenz` のビルドのときだけ受け、そうでなければ「このビルドは zenz を持たない」で止める。
- エンジン（製品）は `lm-reranker` を付けない。§9 の検査で、エンジンに推論が無いことを見る。

## 9. 決定 7: 検査

- `build.sh` の「エンジンに llama.cpp が無い」を**「エンジンに推論が無い」**に広げる: (1) 今の llama.cpp の印、(2) エンジンが `CoreML.framework` をリンクしていない（`otool -L`）、(3) エンジンに reranker の形式の識別子（`ikari-reranker-coreml/`）の文字列が無い（識別子の文字列は `ikari-reranker` の crate の読み手にだけ置く）。
- `build.sh` と `scan` の「子に llama.cpp が入っていてよい」を読み替え: 配る束（`--distribution`）では、**子を含めてどこにも llama.cpp の印が無い**こと。開発のビルドの検査は今のまま。
- `DEV_LM_CRATE_WORD`（`susanoo`）は**残し、当てる範囲を広げる**: 実行ファイルに加えて同梱のモデルのファイル全部。名前から消したので、檻役の束の中の例外（0085（未マージ）§8.4 の案）は要らない。
- `scan/macos.rs` の同梱の検査は表から「どこに・どのファイルを・どの sha256 で」を読む。エンジンの `Resources/data/models/` に物があれば止める。版の機能の印（`Capabilities`）の検査は、§0 の 14 で取得の機能が無くなるのに合わせる。
- **束のモデルは不変、写しは束の外**: `build.sh` と `scan` で、檻役の束の `Resources/models/<ID>/` の 7 ファイルが表の sha256 と合い、ほかの物が無いこと（今の同梱の検査を当てる）。束の中に写しの一時の名前や `ikari-models` の物が無いこと。写しの場所（コンテナ）は配る物でないので `scan` の対象外。檻役の試験（Rust）で、写しの場所に「表の 7 ファイルだけ」があること、一時の名前が残らないこと、照合に落ちたら消して写し直すこと、写し直さないときに inode が変わらないことを見る。
- `raw input is not supported` の印は、生の入力の口が製品に入るとき（§8.2）に外す。
- **ADR 0088 の改訂が要る**（追記）: §3 の表（生の入力の口の一部が製品に入る）、§4 の 3（公開のモデルの名前 ikari-reranker は製品の crate に書いてよい。非公開の識別子の規則はそのまま）、§5 の 3（印の範囲にモデルのファイルを足す、誤りの文の印を外す）、§6.1 の 2 と §12 Q3（生の入力を檻の中へ通すのはこの ADR で決めた）。`Cargo.lock` の `susanoo` の検査は変えない。

## 10. 決定 8: 中立な名前と、ranker の名前・キーの移行（§0 の 12）

| 今 | 改め |
| --- | --- |
| `ZenzRanker` | `LmRanker` |
| `ZenzConfig` | `LmRankerConfig`（zenz だけの欄（`PromptFormat` など）は profile の側へ） |
| `ZenzHandle` | `LmWorkerHandle` |
| ranker の並びの名前 `"zenz"`（実体は `lm/src/ranker.rs` の `RANKER_NAME` と `stack/src/assemble.rs` の `names.push("zenz")`。`core/src/ranker/composite.rs` は試験だけ）、ワーカーのスレッドの名前 `ikari-zenz`、ログ、評価の出力の列 | `"lm"`、`ikari-lm` |
| `PromptFormat`、`ZENZ_V3_2_SMALL` の profile、`prompt.rs` | 名前は zenz のまま `lm-zenz` の中へ（zenz だけの物なので中立にしない） |

ranker の設定のキー（`--ranker-config` と stack の kv。`git grep '"zenz\.'` で全部を拾った）:

| 今 | 改め | 備考 |
| --- | --- | --- |
| `zenz.alpha`、`zenz.max_candidates`、`zenz.max_total`、`zenz.budget_ms` | `lm.alpha`、`lm.max_candidates`、`lm.max_total`、`lm.budget_ms` | `weight` は main に読む所がない（空のキーだった）ので、契約の `lm_keys` から外した |
| `zenz.idle_unload_secs`、`zenz.idle_unload_gpu_secs` | `lm.idle_unload_secs`、`lm.idle_unload_gpu_secs` | 後者は zenz の GPU だけの値。reranker では使わない |
| `zenz.gpu` | **`lm.compute`**（`neural-engine`・`gpu`・`cpu`。zenz は `gpu`・`cpu`） | `lm.gpu` にすると `lm.compute` と二重になるので 1 つにまとめる。エンジンの設定 `engine.lm_compute`（Windows を含めて 1 本。§0 の 18）から組む |
| `zenz.model_kind` | `lm.model_kind` | 値は `zenz` と `reranker` |
| `zenz.host_ready_ms`、`zenz.host_request_ms`、`zenz.host_max_failures` | `lm.host_ready_ms`、`lm.host_request_ms`、`lm.host_max_failures` | 準備の締め切り（§8.3） |
| `zenz.debug_infer_scale`、`zenz.debug_infer_extra_ms`（`dev-knobs`。`eval/src/replay.rs`） | `lm.debug_infer_scale`、`lm.debug_infer_extra_ms` | 開発用のまま |
| 前置き `zenz.`（`stack/src/lib.rs` の `LM_KEY_PREFIX`） | `lm.` | エンジンの設定ファイルの `lm.model`・`engine.lm_compute` とは別の入れ物。同じ名前を作らないことを試験で見る |

- **移行の手順**（ranker の名前とキーは評価の入力と出力の契約）:
  1. 型の改名だけの PR（振る舞いを変えない。機械的）。
  2. ranker の名前とキーの改名の PR: リポジトリの中の評価の設定・スクリプト（`eval/`、`eval/scripts/`、`scripts/`）を同じ PR で全部書き換える。**古いキー（`zenz.*`）と古い名前は別名で受けず、「`lm.*` に改めた」と言って止める**（長い併存を持たない。CLAUDE.md）。
  3. 同じ PR で、改名の前と後に `eval/scripts/snapshot.sh` を流し、全セットで 1 位が同じであることを確かめてから、基準の中の名前を書き換える。
  4. 学習側の評価の道具が `zenz.*` を使っていれば、リードが学習側に知らせる（ikari-ime は合わせない）。
- エンジンは今も `zenz.*` を読まない（`engine/src/settings.rs`）。エンジンの設定ファイルでは `engine.lm_gpu` が `engine.lm_compute` に置き換わる（Windows を含む。§8.6）。

## 11. 決定 9: 既定の値を実測で決め直す（§0 の 13）

- 対象: 先行計算の締め切り（今 300ms）、予算（今 30〜300ms）、`alpha`、`idle_unload`、準備の締め切り（§8.3）、諦めたあと失敗の数えを作り直すまでの時間（§8.3）。
- **測る前の値は暫定**: 先行計算と予算は zenz の今の値、**`alpha` は暫定 3.0**（学習側の回答。6 セットの比べで多かった値で、valid では 10.0。`130m-r1` の製品の `alpha` は学習側でも未決。M6 の掃引で決め、ユーザーの好みが絡む点は後で聞く）、`idle_unload` は「reranker では解放しない」、準備の締め切りは今の 60 秒・全部の読み込みの締め切りは 300 秒（§8.3。S2 で改める）、数えの作り直しの時間は仮置き（S1・S2 のあとで決める）。表とコードの注記に「暫定（ADR 0089 §11）」と書く。
- 測り方（「値は計測で決める」の流儀。基準機、学習なし）:
  1. 書き戻した組の辞書で、`eval/sets` の全セットを **LM なし**と **ikari-reranker（`neural-engine`）**で流す（`ikari-eval`）。
  2. `alpha` を掃引し、全セットの 1 位の数と、悪化した例の全件を出す。
  3. 予算と先行計算の締め切りを掃引し、製品の締め切りでの時間切れの割合と 1 位の数を見る（LM の時間は、子の中の時間と往復を分けて記録する）。
  4. `idle_unload`: 子のメモリ（S2）と、解放したあとの読み直しの時間（S1・M8）を見て、解放するか・何分かを決める。
  5. 決めた値は表（§6 の reranker の行）とエンジンの既定に入れ、PR でユーザーに確かめる。
  6. 手順は `cargo xtask model sweep`（[docs/model-sweep.md](../model-sweep.md)。issue #757）。モデルの版が変わるたびに、これで 1〜2 を再現する。
- **注意（変換の質の数値）**: 学習側には、実機（ikari の変換）での変換の質の件数が無い。学習側の数値を公開の文書やモデルカードに書くときは、「実機の変換ではない（学習側の評価のセット）」と明記する。実機の数値は M6 で `ikari-eval` を流して作る。メモリの実測も学習側に無い（`weight.bin` は int8 で約 133 MB、fp16 で約 265 MB。子のメモリは S2 で測る）。
- **確信ありの誤り率の列（#787。追記）**: `ikari-eval` の出力（「確信」の節と、`--out-cases` の `confident` 列）と `cargo xtask model sweep` の表に「確信ありの割合」「確信ありのうち誤りの割合」を足した。確信あり = 1 位と 2 位の score の差がエンジンの `CONFIDENT_GAP_WITHOUT_LM`（5000）・`CONFIDENT_GAP_WITH_LM`（10000）以上、または候補が 1 件だけ。`--confident-gap` で上書きできる。M6 の掃引は、この列つきで測り直す。LM なし・学習なしの homophones-ext では、1266 件のうち確信あり 215、正解 195、誤り 20（9.3%）。値（しきい値）は決めていない。
- 数値の置き場: ikari-reranker は公開のモデルになるので、測った値を公開の `eval/reports/` に置けるかを確かめる（0085（未マージ）§4.2 と ADR 0088 §3 の C は「非公開のモデルの数値は公開しない」だった。**未決**。リードがユーザーに確かめる）。

## 12. 辞書とモデルの組、書き戻した辞書の配り方（§0 の 4。照合を足すかは別に決める）

- 今（2026-12-24 に向きを訂正。§0 の 4 の注）: **書き戻しの表（辞書のコスト）は LM の候補では学習していない（辞書だけで作った）。逆に、`130m-r1` が、書き戻した辞書の候補で学習した**。`alpha` も、書き戻した辞書の総額に対して選ぶ値。辞書を替えると（推測）、`130m-r1` が学習で見た候補の分布と点の前提が崩れ、どちらの評価にも当たらない。照合は無い。
- 書き戻しの表（学習側の回答による。こちらでは未確認）: 36,663 行、sha256 `4ffd2a0e1434f49f092fa37caf110e7408ce8cfccddef95e22b15ded63015a83`（§12.1 で公開する表）。
- 0.1.0 で守る形: どちらもアプリの版に乗せて替える（ADR 0080 §8）ので、**リリースの手順で組を守る**。表の行の注記と `docs/release-notes/0.1.0.md` に組の辞書（ベースの `system_dict_id`、上書き表の sha256）を書き、差し替えの手順（§0 の 8）に「辞書を変えたら組を作り直す」を足す。

### 12.1 書き戻した辞書をランナーで作る（0085（未マージ）§13.2〜13.4 の要点を写す。確定（§0 の 19））

- リリースの辞書の job（`release.yml` の `build-dict`）が、上書き表を固定の URL と sha256 で取り、`cargo xtask dict --total-overrides <表>` で辞書を作る。今の `build-dict` の job（ubuntu、元データの取得から辞書まで。ADR 0080 §9）に、表の取得と `--total-overrides` の 1 段が足されるだけ。
- **ADR 0087 §3.1 の口（`dev-knobs`）を、リリースの辞書の job だけが使う**: `xtask dict --total-overrides` は指定したときだけ dict-builder を `--features dev-knobs` で作る（`xtask/src/dict.rs`）。dict-builder は製品のバイナリに入らないので、製品の形は変わらない。保証は「上書きを使っていない」から「**記録した 1 つの表だけを使った**」に変わり、`system.dict` のメタの `total_overrides=<表の sha256 の先頭>:<行数>:<ベースの印>`（ADR 0087 §3.5）で確かめる。
- `vectors.bin` は同じ `xtask dict` の 1 回で作り直される（ADR 0087 §7。`dict_id` が変わるため）。
- 表示: `system.dict` の出どころに「コストの一部を学習で調整した」ことと、上書き表の出どころ（置き場、sha256、学習元。§13）を足す。
- **表の置き場（確定）**: **ikari-reranker の表だけの別のタグ**（例 `130m-r1-overrides-1`）。表はベースの辞書の印（ADR 0087 §3.2）に結び付くので、**辞書を変えたら表を作り直し、新しい表のタグ（数字を進める）を出す**。変更できない `130m-r1` の Release には入れない。モデルの重みを替えずに辞書だけ作り直せる。表のタグも変更できない設定にし、`SHA256SUMS` と作者の鍵の署名を付ける（§4 と同じ）。ikari-ime は表のタグの URL と sha256 を固定で持つ（置き場は `xtask/src/dict.rs` か `resource` の表。レーン 0 で決める）。
- 採らなかった案: 辞書を変えたらモデルの版 `-rN` を進める（重みが同じなのに版が進む）。
- **前提（残る）**: 表の学習元（§13）が再配布できることを確かめてから公開する。
- 辞書の job の重さ（ユーザーの問いへの答え）: 今の `build-dict` は元データの取得と辞書の作成で約 3 分（ADR 0080 §15 の実測）。書き戻しで増えるのは表の取得と、ベースの `dict_id` を求める 2 回目の書き出し（数秒と推測。ADR 0087 §2）。GitHub のランナーの 1 つの job の上限は 6 時間（GitHub の文書）で、十分に収まる見込み。

### 12.2 組の照合の案（記録。決めるのは別）

| 案 | 中身 | 得るもの | 失うもの |
| --- | --- | --- | --- |
| (a) 照合しない（今） | 手順と注記だけ | 何も足さない | 取り違えに気づくのは評価のとき |
| (b) ビルドのときに照らす（推奨） | 表の reranker の行に組の辞書の `system_dict_id`・`grammar_id` と上書き表の sha256 を持ち、`release.yml` の辞書の job と `build.sh` が照らして、違えば止める（0085（未マージ）§13.3 の段 0〜2）。書き戻した辞書なら、`system.dict` のメタの `total_overrides=` と表の sha256 の照合でもできる | 配る物の取り違えを機械で止める。実行の動きは変えない | 辞書を変える PR のたびに、組の作り直しか表の更新 |
| (c) 実行のときにも照らす | エンジンが読んだ辞書と組を比べ、違えば LM なし | 利用者の入れ替えにも気づく | 利用者が取り込んだ辞書（ADR 0080 §3.2）で LM が黙って止まる |

## 13. 確認中: ライセンスと帰属

**法的な確認はしていない。** 表示に書く項目の一覧だけで、中身は確かめている途中。

- 重み: CC BY-SA 4.0（https://creativecommons.org/licenses/by-sa/4.0/ ）。本体（Apache-2.0）とは別のファイルとして配る（ADR 0080 §1.2 の zenz と同じ読み方）。
- 元のモデル（初期値）とトークナイザ: モデルの記述の JSON にある元のリポジトリとリビジョン、MIT の本文。
- **教師のモデル**: モデルの記述の JSON の `training.teacher` は zenz-small（zenz の出力で学習した）。重みの出どころとして表示に書く。教師の出力で学んだ重みの扱い（zenz の CC BY-SA 4.0 との関係）は**確認が要る点**として挙げるだけで、結論は書かない。
- 学習データの出典は混在（CC BY-SA が約 72%）。**国会会議録を含むかは調査中**。
- 辞書の上書き表（書き戻し。36,663 行、sha256 は §12）の学習元: zenz、wikitalk（CC BY-SA 4.0 と GFDL）、JWTD、青空文庫、会議録、RealPersonaChat。RealPersonaChat は**切り直した（分け直した）**ものを使った旨を書く。**表そのものの再配布の条件を確かめた記録は無い（未確認）**。§12.1 の公開の前提。
- 配る物の材料（LICENSE、NOTICE、README、モデルカード、manifest の草案）は、学習側が下書きし、学習側の確認のあとに受け取る（時期は未定）。それまで、この節と §14 は確認中のまま。項目の骨子は、重み CC BY-SA 4.0、元のモデル（`sbintuitions/modernbert-ja-130m`。MIT。Copyright (c) 2025 SB Intuitions）、教師（zenz-v3.2-small）、学習データ。
- 各出典のライセンスの URL を、`THIRD_PARTY_NOTICES.md`、同梱の `NOTICE.txt`、アーカイブの `NOTICE.txt`、モデルカードに書く（URL と版は確かめてから）。
- 推論の C++（SentencePiece ほか）と Core ML の形式の表示は 0085（未マージ）§4.3・§5 の一覧を写して使う（SentencePiece・abseil-cpp は Apache-2.0、protobuf の lite は BSD-3-Clause、darts_clone は BSD、utf8_range は MIT、Core ML の形式の flatbuffers は Apache-2.0。版を上げるたびに見直す）。
- zenz と llama.cpp は macOS の配る物に入らないので、macOS の表示から外す（Windows の表示は 0.2.0 で扱う）。

## 14. zenz を前提にした所の改め（macOS の製品の経路）

方針: **製品の経路の zenz の語と前提は、消すか中立の語にする。zenz だけの物は `lm-zenz` の中に入れる。** Windows の経路（0.2.0）は変えない（feature の名前の置き換えだけ）。

| 場所 | 改め | レーン |
| --- | --- | --- |
| 設定画面（`macos/Sources/IkariSettings/View/` の `InputAndConversionTabs.swift`・`LearningAndAboutTabs.swift` の「言語モデル（zenz）」）、メニュー（`shell-core/src/menu.rs` の「LM（zenz）で並べ替える」） | 表の `display_name` を Rust が返し、Swift はそれを出す | B |
| 自由指定（`lm.model`、`user-*.gguf`）、取り込み（`engine/src/model_import.rs` の形式 `zenz-v3`）、取得の画面と機能の印（`urlModelFetch`）、`shell-core/src/settings/fetch.rs`・`shell-ffi/src/settings_fetch/` の `zenz-small` と `--format zenz` | 0.1.0 では外す（§0 の 14）。`lm.model` は製品では読まない（モデルは 1 つ）。Windows が使う物は残し、macOS の製品の経路から外す | B |
| `ikari-data`（`fetch/`） | macOS の製品では版の確認だけ。モデルの取得の口は Windows のために残す | B |
| 装置の表示と案内（`LmDevice`、`GpuState`、`lm_notice`、`developer.lm_status`） | §8.2・§8.3 | A・B |
| 設定のキー `engine.lm_gpu` → `engine.lm_compute`（Windows を含む。§0 の 18）: `engine/src/settings.rs`・`lib.rs`、`shell-core/src/settings/defaults.rs`・`parse.rs`、`stack/src/lib.rs`（`zenz.gpu` → `lm.compute`）、`lm/src/config.rs`・`placement.rs`・`host/`（`use_gpu` への対応づけ）、`lm/src/bin/ikari-lm-host.rs` の説明、文書（`docs/phase2-contract.md`、`docs/architecture.md`、`docs/windows-real-device-check.md`、`windows/dev/build.ps1` の説明、`.github/workflows/ci.yml` のコメント） | §8.6 | 0・B・E |
| 自己診断（ADR 0065、`engine/src/diag.rs`） | reranker で測り直す形に（何を測るか、線は §11 の実測で）。読み込みを測定に含めない | B |
| アイドルの解放（`idle_unload_secs`） | §8.4・§11 | B |
| 子の起動と照合（`engine/src/lm_cage.rs`・`model_check.rs`・`model_select.rs`、`lm/src/host/cage.rs`、`ikari-lm-host` の `--model <GGUF>`・`--gpu`） | §8.1。照合は表の ID とファイルごとの値で | A・B |
| ranker の型と名前（`lm`、`core`、`stack`） | §10 | N |
| `engine/src/lib.rs` の `MODEL_FILE_NAME`、`engine/src/tests.rs` の `IKARI_ZENZ_MODEL` | 定数は `lm-zenz` の中へ。試験の環境変数は開発用のまま | B |
| `scripts/setup.sh`・`install-data.sh`・`fetch-data.sh`・`lib.sh`、`macos/scripts/lib-data.sh`・`test-package.sh` | reranker を `raw/models/<ID>/` から置く。zenz の gguf は束に入れない（`--lm-zenz` のときも。§7.1。2026-12-28 に、build.sh の変更の項の「`--lm-zenz` のビルドは zenz を束に入れない」に合わせて整理。決定の変更ではない。#864） | C |
| `xtask/src/data/`、`xtask/src/check.rs`・`check/installer.rs`・`cov`、`xtask/src/scan/` | 表から読む。feature の名前を `lm-zenz` に | C |
| `eval`・`cli` の `--lm` | §8.7。snapshot の基準に reranker の構成を足す（§0 の 8 の「全セットで 1 位が悪化しない」に要る） | A・B |
| `.github/workflows/ci.yml`・`release.yml` | macOS の製品は `reranker` だけ。`lm-zenz` のビルドと試験は CI に残す。Windows の job は名前の置き換えだけ | D |
| 文書（README、`THIRD_PARTY_NOTICES.md`、`NOTICE.txt`、`docs/architecture.md`、`docs/ikari-ime_spec.md`、release-notes、CLAUDE.md の「LM は今は zenz-v3.2 small のみ」） | 製品（macOS）は ikari-reranker、zenz は開発用（`lm-zenz`）、Windows は zenz | E |

| 文書: `docs/proxy-download.md`（取得の説明）、`docs/phase2-contract.md`（設定の表の `engine.lm`「LM（zenz）」、`engine.lm_gpu`、`lm.model`）、`docs/publish-checklist.md`（モデルの取得と同梱の確認）、README の通常版とオフライン版の説明（macOS では取得が無くなり、2 つの版の違いが版の確認だけになる） | 実装に合わせて直す | E |
| `shell-core/scenarios/shell.json`（共通のシナリオ。LM のメニューの語）、`fetch/src/job.rs`（`zenz-small` の取得の試験） | 語は `display_name` から。取得の試験は Windows のために残す | B |

- 洗い出しの表の「語だけの要確認」の行は、レーンが自分の持つファイルの分を読み、上の方針で直すか、残す理由を PR に書く。

## 15. ほかの ADR と文書との関係（実装の PR で追記する。本文は書き換えない）

| 対象 | 改め |
| --- | --- |
| ADR 0085（未マージ） | §0 の「ikari-susanoo の名前」「zenz も選べる」「70m と 130m、既定は 70m」と K2 を、この ADR の §0 で改めた。子の形は §8、印の改めは §9、組と辞書の配り方は §12 に写した。§15.3 の退路 2（zenz を既定）は、製品に zenz が無いので「ユーザーに聞く」に。扱いは確定: 「0089 で置き換え」として記録だけを main に入れる（§0 の 19） |
| ADR 0087 | §4 の「0.1.0 は書き戻しなし」と §5 の「配るかは別の ADR」に、この ADR の §0 の 4 と §12.1 で答える（リリースの辞書の job が `dev-knobs` の口を使う、表の置き場、表示、`vectors.bin`） |
| ADR 0088 | §9 の点 |
| ADR 0069 | §1・§2 の配布元に、モデルの公式の置き場（`ikari-zen/ikari-reranker`）と写し（Hugging Face）を足す。モデルの `SHA256SUMS` にも作者の鍵の署名（§4） |
| ADR 0080 | zenz の同梱、モデルの置き場（檻役の束）、表示、通常版の通信（macOS は版の確認だけ）、書き戻した辞書（§12.1） |
| ADR 0082 と CLAUDE.md の「独自モデルを組み込めたら 1.0.0」 | 0.1.0 は ikari-reranker を製品の LM にするが、**0082 §3.2 の組み込みの判定を経たことを意味しない**。1.0.0 は今までどおり 0082 §3.2 の判定で決める。0082 §4（不合格なら zenz の 0.x）は、製品に zenz が無くなるので「不合格なら LM なしか、作り直しか、zenz を製品に戻すかをユーザーが決める」に |
| ADR 0060、0071、0072、0076、0077 | 製品の macOS では自由指定と取得を出さない。0072 §6・0077 §3.2 の「モデルは fd で 1 つ」に、束の中のプリセットを ID で指す例外。装置の語。0077 Q1 の条件 2（子の環境は空）は変えない（子が自分で `CFFIXED_USER_HOME` を置く。§8.5）。0077 §5（コンテナを消す）の当て方は §7。Windows は変えない |
| ADR 0065 | 自己診断の対象を reranker に |
| ADR 0077 | §3.1 の檻役の役割に「`Preset` の起動の前に、表のモデルを自分のコンテナの決まった場所へ写して照らし、要らない写しとコンパイルの結果を消す」を足す（§7.2・§7.3）。判断（起動の時期、止める、諦める）は増えない。§5 の残る害に、写しの照合の窓とコンパイルの結果（§7.4）を足す。返事の語 `model-unavailable` |
| `engine.proto`（ADR に無かった追加。契約 PR #738） | 失敗の理由の欄が無かったので、`HelloReply.lm_failure = 10` と `enum LmFailure { UNSPECIFIED, LM_FAILURE_MODEL_UNAVAILABLE }` を足した（追加だけ）。`ModelUnavailable`（§8.1）で諦めたときにエンジンが入れる（レーン B。`CageRefused` から取る）。`developer.lm_status` と案内の文は実装の PR で決める |
| README（アンインストール）、プライバシーの説明 | 檻役のコンテナの場所と中身、消してよいこと（§7.5） |

- **§0 の 1 の帰結（記録）**: 製品から zenz を外すので、ikari-reranker が使えないときに zenz へ戻る道が製品に無い。決定の材料になった比べ（`130m-r1` になる学習と zenz、書き戻した辞書、`eval/sets` の 6 セット、学習なし。2026-12-23）は、非公開の記録にある。全体の 1 位の数は zenz をわずかに下回り、セットによって上下した。数値を公開の文書に置けるかは §11 の未決と同じ。

## 16. 実測してから決めること（順も決める）

**済み（参考値。§1.5・§1.6）**: S1(a) CPU、S1(b) Neural Engine とコンパイルの結果の場所・起こし直し・写し直し、S1(c) GPU、M の Ready までと全部の読み込みの時間（ほかの負荷と重なった中で）。**静かなときの読み込みの時間（Sandbox なしの直の呼び出し）、コンパイルの結果の鍵（パスと inode）、並列の読み込み、fp16、Core ML の設定、CPU と同時の読み込み**（§1.6）。

**次の順**: S2（susanoo 側の API が届き、§8.2 の読み込みを実装した上で）→ S5（檻役の写しを実装した上で）→ M8 → M9 → S1 の残り → S3 → S4。M9 は §19 の Q2 を確定する前。

| # | 測ること | 決めること |
| --- | --- | --- |
| S1 の残り | 静かなときに、**檻の中で**測り直す（§1.6 は直の呼び出し）。team の署名。OS の再起動のあと。Instruments（ユーザー）。コンパイルの結果の大きさの増え方（写しの形での測りは S5） | 準備の締め切りの値、案内の文の秒数 |
| S2 | susanoo 側の API が届いたあと、§8.2 の形（M を読んで Ready、L を裏で）の上で、冷えた・温まった読み込みの時間（最悪の値も）、L の読み込み中の M の採点の時間（Neural Engine の取り合い）、途中で kill した子のコンパイルが無駄になるか、子のメモリ。XL が要る入力があるか（試した例では選ばれなかった） | 準備の締め切りと全部の読み込みの締め切り（§8.3）。XL を後の版で読むか |
| M8 | `engine.lm_compute` の切り替えの時間（参考値は GPU へ毎回約 10 秒、Neural Engine へ戻すのは温まっていれば約 1 秒）を、静かなときに | 画面の説明の文 |
| M9 | 同じ入力の点と全セットの 1 位を、装置ごと（Neural Engine・GPU・CPU）に比べる（`ikari-eval`）。S1 では 1 例で点が違い、順位は同じだった | `alpha` などを装置ごとに表に持つか。Q2 の確定 |
| S3 | 実際の装置の判定（`MLComputePlan`）が Instruments と一致するか | `developer.lm_status` と案内に使えるか（使えなければ `Unknown`） |
| S4 | 子の sha256 の照合の時間（7 ファイル） | 照合を読み込みのたびか 1 回か |
| S5 | 写し（§7.2）: (1) 檻の中で、写しから読み、**束を `ditto` で差し替えた（アプリの入れ替え）あと**、2 回目の読み込みが当たる（約 1 秒）こと。(2) 7 ファイルの sha256 の照合の時間（冷えたページキャッシュも）。(3) 最初の写しと照合で、起動の返事が 5 秒に収まるか。(4) 写しを壊した・消したときに、照合で見つけて写し直し、読み込めること。(5) 装置 1 つ・モデル 1 つのときのコンパイルの結果の大きさ。(6) macOS の更新のあと、`e5bundlecache` の下のフォルダの名前の形（§7.3 の 2） | 照合の頻度、`Preset` の起動の締め切り、§7.3 の 2 を入れるか、案内の文 |
| M1 | `pack` で同じ入力から 2 回作り、tar の sha256 が一致するか（macOS と Linux） | 再現性を要件にできるか |
| M2 | dmg の大きさ（zenz と llama.cpp を外し、130m の int8 を足した束） | Release のノートの値 |
| M3 | 改名後の書き出しの全ファイルの走査（`pack` の検査で） | `pack` の検査で足りるか |
| M4 | GitHub Actions（macOS）から Release の tar を取れるか（転送先のホストを含む） | `ModelSource::Tar` の host の照らし方 |
| M5 | Hugging Face の写しが同じ sha256 で取れるか | モデルカードに書く写しの URL |
| M6 | §11 の掃引（LM あり・なし） | 既定の値 |
| 記録（作らない。§0 の 21） | 冷えている間の CPU の橋渡しが間に合うかの参考。§1.6 の時点で、CPU の M は冷えて 2.7 秒で読め、採点は約 50 ミリ秒（先行計算の締め切り 300 ミリ秒の中。負荷のある状態は未測）。CPU の全部と Neural Engine の全部を同時に読むと、Neural Engine の全体が 15 秒延びる（77.9 秒）。CPU で M だけを読む場合の遅れは未測（S2 のついでに測るだけ測る） | 何も決めない。将来に案が戻ったときの材料 |
| M10 | 負荷をかけた状態（GPU を使う描画、Neural Engine を使うほかのアプリ、CPU の負荷）での、装置ごと・形ごとの 1 回の LM の時間の分布と、候補窓の表示の遅れ。取り消したあとの次の要求の待ち（§8.3） | GPU を逃げ道として案内してよいか、画面の説明の文 |

## 17. 実装の分け方

| 順 | レーン | 中身 | 持つファイル |
| --- | --- | --- | --- |
| S | スパイク（捨てるコード。Opus） | S1(a)〜(c) と静かなときの読み込みの測定は済んだ（§1.5・§1.6）。残りは S2（§8.2 の読み込みの試作の上で。susanoo 側の API のあと）、S5（写し）、M8、S1 の残り（檻の中、team の署名、OS の再起動のあと）、S3、S4 | 捨てるブランチ |
| E1 | ユーザー（リードが手順を用意） | `ikari-zen/ikari-reranker` を作り、最初の Release の前に変更できない設定にする | 外 |
| E2 | 学習側（依頼中） | §3 の名前で書き出す（§1.3） | 外 |
| R | feature の改名（リード。workflow を含むため。**単独の PR**） | `lm` → `lm-zenz`、`lm-reranker`・`reranker` の宣言（中身なし）と、今の名前を使う呼び出し側を**同じ PR で**直す: `xtask/src/check.rs`（clippy と試験の feature の表）、`macos/scripts/build.sh`、`scripts/`、`.github/workflows/ci.yml`・`release.yml`（Windows の job は名前だけ）。main の check と CI が途中で落ちないように | 各 `Cargo.toml`、上の呼び出し側 |
| 0 | 契約（リード、Opus。1 コミット。R のあと） | **契約が動くものを全部先に**: `models.rs` の型（§6。`MODEL_PRESETS`・`KNOWN_MODELS` の置き換え、`ModelProfile`・`PromptFormat` の置き場所）、`host::proto` の版 3（`Score` の入力、`Ready` の要求と実際の装置、`NotReady`）、`host::cage` の起動の要求（`Preset(ID)`、`ComputeUnits`）と返事の語 `model-unavailable`、写しの場所を決める関数（檻役と子で共有。§7.2）と `ikari-lm-host` の引数、**監督の型 `HostSpec`・`HostLimits`**（`use_gpu` → 装置、モデル、準備の締め切り）、**stack の公開の設定**（`stack/src/lib.rs` の kv の前置きとキーの定数、§10）、`engine.proto` の `LmDevice` と要求の装置の欄（生成される `macos/Sources/IkariProto` も作り直す）、エンジンの設定のキー（`engine.lm_gpu` を `engine.lm_compute` に置き換え、Windows を含む。`lm.model` の扱い。OS とビルドごとの既定と「選べる値」を返す関数）、`Capabilities` から取得の印を外す、同梱のファイルの並びの型。`LmDevice` を網羅する `match` を全 OS で直す。中身はスタブ | `resource/src/models.rs`、`lm/src/host/proto.rs`・`cage.rs`・`scorer.rs` の型、`stack/src/lib.rs` の公開の設定、`proto/`、`macos/Sources/IkariProto`、`engine/src/settings.rs`・`shell-core` の設定と `Capabilities` の型、`xtask/src/model/`（新規。シグネチャ） |
| N | 名前（Sonnet。0 のあと最初に、単独で） | §10 の 1〜3（型の改名、ranker の名前とキー、snapshot の確認） | `lm/src/ranker.rs`、`stack/src/assemble.rs`・`lib.rs` のキーの行、`core/src/ranker/composite.rs`、`core/src/converter/options.rs`、`eval/`（`src/replay.rs` を含む）、`scripts/`・`eval/scripts/` の該当の行 |
| A | LM の子と `lm`（Opus。Core ML と並行処理） | `ikari-reranker`・`ikari-reranker-spm` の書き起こし（0085（未マージ）§4 の切り方）、子の `load`（`--preset`、`--compute`、照合、読み込み 1 つ + 採点 1 つのスレッド（§8.2。呼び方は susanoo 側の API のあと）、M を先に Ready・L を裏で・XL は読まない、`NotReady`、装置の判定）、版 3 の実装と試験、檻役の引数の組み立て、**檻役の写しと照合とコンパイルの結果の消し方（§7.2・§7.3）と、子と共有する写しの場所の関数**、監督（準備の締め切りを表から、失敗の数えの作り直し）、ranker の候補の上限と窓で切る処理、`stack` の `lm-reranker` の同じプロセスの読み込み（§8.7） | `lm/`、新しい crate、`stack/src/lm.rs` |
| B | エンジンと画面と入口と表（Sonnet） | 使えるモデルと照合（`model_check.rs`・`model_select.rs`）、起動の要求、`engine.lm_compute` と子の起こし直し、アイドルの解放、自己診断、案内と `developer.lm_status`、表示の語、自由指定と取得の画面を外す、`engine/src/ctx_trace.rs` の窓の既定、`resource` の表のまわり、`eval`・`cli` の `--lm` と `--compute` | `engine/`（`settings.rs` の `engine.lm_compute` の読み、使えない値を既定に倒す処理）、`shell-core/`（`scenarios/shell.json`、`settings/defaults.rs`・`parse.rs` を含む）、`shell-ffi/`、`fetch/`（`src/job.rs` を含む）、`macos/Sources/IkariSettings/View/`、`resource/src/{profile,model_list,stage,lib}.rs`・`resource/tests/verify.rs`、`eval/src`（N の持ち分を除く）、`cli/` |
| C | xtask と束とスクリプト（Sonnet） | ustar、`pack`・`fetch`・`stage`、curl の引数、`fetch.rs` の zenz の定数の削除、`scan`（§9）、`build.sh`（下）、データのスクリプト、`xtask/src/dict.rs` の上書き表の取得（§12.1）、`IkariSmoke` の LM の確かめ | `xtask/`、`macos/scripts/`、`scripts/`、`macos/Sources/IkariSmoke` |
| D | workflow（リード） | `release.yml` の macOS の job（モデルの取得と照合）、`build-dict` の job（上書き表の取得と `--total-overrides`、§12.2 の (b) を採るならその段）、`ci.yml` の `lm-zenz` の試験 | `.github/workflows/` |
| M | 測定（リードと Sonnet） | §11 の掃引（M6）、M9・M10。値の PR | `eval/reports/`（置き場は §11） |
| E | 文書（Haiku か Sonnet） | §13・§14・§15 の文書、README のアンインストールと檻役のコンテナの説明（§7.5）、`SECURITY.md` の限界（§7.4） | 文書だけ |

- **`build.sh` の変更**（レーン C）: 製品の子を `ikari-lm` の `--features reranker` で作る（llama.cpp なし）。`--lm-zenz` のときだけ `reranker,metal` で作る。檻役と子の束の組み立て・署名・`verify_cage` は今のまま（子の名前も同じ）。モデルは `cargo xtask model stage --data <data> --dest <檻役の束の Resources/models>` で表と照らして写す（シェルは判断しない）。`--susanoo-model` を消す。**`--lm-zenz` と `--distribution` は一緒に使えない**。`--lm-zenz` のビルドは zenz を束に入れない（開発者が利用者のデータの場所に置く）。「エンジンに llama.cpp が無い」の検査を §9 の「推論が無い」に広げ、配る束では子にも llama.cpp が無いことを見る。
- **reranker の書き起こしの要点**（レーン A の入力。学習側の回答）:
  - SentencePiece 0.2.3。BOS/EOS を付けず、左文脈・読み・表記を**別々に**符号化する。
  - 並び: 共有の部分 = `<s>` 左文脈 `<sep>` 読み `<sep></s>`、候補 = 表記 `</s>`。
  - 形（P, C）: M (64, 16)、L (128, 32)、XL (128, 96)。K = 32。共有の部分が 128 を超えるときだけ左文脈の古い方を削る。XL になるのは候補が長いとき。
  - 入力の組み立て（学習側の feeds の相当。マスク、pool、RoPE の計算まで含む）は**丸ごと写し**、学習側の組み立てとの一致の試験（固定の入力で、点をビットまで比べる）を持つ。
  - 整え（`normalize_left`・`normalize_reading`）は子が行う（§8.2）。score は整えない。
  - `build.rs` と試験に、学習側の手元の絶対パスを写さない。
  - 学習側の crate をそのまま使うか書き起こすかは、学習側に希望が無い（どちらでも固定の入力の点のビットの比べを持つ）。名前と製品の検査（§9。`susanoo` の語）から、**書き起こす**のを基本にする。
  - 誤りの対応は §8.2 の 5。score は `!Send`、途中で止める口も締め切りも無い。
- **`stack`・`lm` の変更**（レーン A と N）: 実験のブランチの `build_susanoo` と `lm-susanoo` は持ち込まず、読み込みと採点を `ikari-lm` の `reranker` に書き起こし、子と `stack` の `lm-reranker` の両方から呼ぶ。エンジンの製品の経路は檻役の経路だけ。型と ranker の名前は N が先に改める（A は改めたあとの名前で書く）。
- 共有する型（契約。PR #738。レーンは変えない）: `ModelSpec` ほか（§6。`RerankerProfile` の `inputs_version`（入力の仕様の版。数だけ）と `left_send_chars`（暫定 128。§8.2））、`host::proto` の `Score` の入力・`Ready` の装置・`NotReady` と理由 `NotReadyReason`・`Loaded`、`host::cage` の起動の要求・`ComputeUnits`・返事の `ModelUnavailable`・`CageRefused`・`PRESET_LAUNCH_REPLY_DEADLINE`、`host::container` の写しの場所の関数（`container_data_dir`・`data_dir_from_temp_dir`・`preset_copy_dir`）、`HostSpec`・`HostLimits`（`full_load_deadline`）、stack の公開の設定とキー、`engine.proto` の `LmDevice`・要求の装置・`lm_failure`、エンジンの設定のキー、`Capabilities`。
- **契約のあとの、各レーンへの残り**（PR #738 の「後続のレーンへの注意」と同じ）:
  - **N**: `lm_keys` の名前を使って `zenz.*` を切り替える。`LmOverrides.compute` は今 `zenz.gpu` に写している（`stack/src/lib.rs` の `apply`）。`lm.model`、`ModelProfile`・`PromptFormat` の置き場所は触っていない。
  - **A**: 子の `serve` は `ScoreInput::Raw` を断り、`ikari-lm-host` は `--preset` で読み込みの失敗を返す。`HostScorer::start` は `HostModel::Preset` を起動せず、`XpcCageClient::launch` は `CageModel::Preset` を断り、檻役は版 2 でも gguf の形しか受けない。まだ使っていないもの: `HostLimits.full_load_deadline`（`Loaded` が来ないまま越えたら L の読み込みの失敗として数え、子を起こし直す）、`PRESET_LAUNCH_REPLY_DEADLINE`、`CageReply::ModelUnavailable`（檻役が返すときは `CageRefused` で包まれて届く）。`container_data_dir()` は `Ok(None)` を返すスタブ（confstr、檻の中かの見分け、`Err` のときの `Failed { Load }` は A）。子が送るもの: M が済んだら `Ready`、そのあと `Loaded` か `Failed { id: 0, Load }` を 1 枚、要求には `NotReady { Loading, TooLong, LoadFailed }`。親の受け方は `Failed { 0, Load }` で起こし直し、`Loaded` は今は読み捨て（締め切りの計時を A が足す）。
  - **B**: `engine.lm_compute` は読まれて `LmOverrides.compute` に入る（zenz の意味のまま）。proto の `requested_device`・`lm_requested_device`・`lm_failure` は今 `UNSPECIFIED`（B が入れる。`lm_failure = MODEL_UNAVAILABLE` は `HostHealth::model_unavailable()` で見分けて入れる。数えの作り直しは `HostHealth::reset()` を B が呼ぶ（§8.3 の作り直しと `lm_compute` の切り替えのとき。CPU への切り替えは戻さず、装置を替えるときは新しい `HostSpec` で作り直す）。CPU への切り替えの判定は「求めた装置」と「実際の装置」の一致で見る（`accel_unused`。Neural Engine の子も上限で CPU に切り替わる）。`container_data_dir` が `Err` のとき檻役は子を起こさず `model-unavailable` を返す。偽の子で `Failed{0,Load}` を受ける監督の試験は A の宿題）。値が誤りのときは既定に戻して 1 行記録する（殻は警告を出さない）。`MODEL_PRESETS`・`KNOWN_MODELS` は `MODELS` から作る写しなので、読み手を `MODELS` に移したら消す。`lm.model` の製品での扱い（0.1.0 で外す）も B。
  - **C**: `cargo xtask model pack`・`stage` と `fetch` は今、誤りを返す（中身は C）。`build.sh` からはまだ呼ばれていない。`models_for` は `CoreMlReranker` の行だけを受け、`stage --id` も reranker の行の ID だけを受ける。
- 順: S を最初に（§16 の順）。R → 0 → N → A・B・C は並べられる（`stack/src/lm.rs` と `lm/` は A だけ、`engine/` は B だけ、`xtask/` は C だけ）→ D → M（値の PR）。表の reranker の値は E2 と `pack` のあと。
- Windows の経路は触らない（R の名前の置き換えと、`engine.lm_compute` への一本化だけ。§0 の 18）。Windows の設定画面（`windows/settings`）は Rust の「選べる値」を出すだけにし、C# に値の判断を足さない。Windows の VM で、`gpu`・`cpu` の切り替えで今と同じ動き（Vulkan と CPU）になることを確かめる（B のレーンの確認）。

## 18. 検討した案（採らないもの）

| 案 | 採らない理由 |
| --- | --- |
| エンジンのプロセスの中で読む（実験のブランチの形） | §0 の 11 |
| Core ML 専用の XPC サービスを新しく作る | 束と口と監督をもう 1 組持つ（0085（未マージ）§3.4）。今の檻役と子で足りる |
| モデルを 1 つのファイルにまとめて fd で渡し、子が展開する | 檻役のコンテナへの書き込みと時間が増える |
| 子の中で形ごとにスレッドを分けて並列に読む | 1 つのプロセスではコンパイルが直列になり、全体は短くならず M が最後まで待たされる（§1.6。61.5 秒）。§8.2 は「読み込み 1 つ + 採点 1 つ」で M → L の順 |
| 形ごとに子のプロセスを分けて並列に読む | 全体は約 3 割短いが、M は遅れるだけ（12.5 秒）。子と監督が増え、§0 の 11 の 1 組の形から外れる |
| 束の中のモデルを直に読む（写さない） | **§0 の 22 で改めた**。アプリを入れ替えるたびに inode が変わり、毎回冷える（§1.6）。写しの代わりに失うもの（守りが束の封印から照合に変わる、ディスクが約 130 MB 増える、写す処理と消す処理が檻役に増える）は §7.2・§7.4・§7.5 で受ける |
| 写しを子が作る・照らす | 乗っ取られた子が照合を飛ばせる。子を起こす側（檻役）が照らせば、次の子の前に見つかる（§7.4） |
| 写しを `Data/models/` や `Library/Application Support` に置く | 作り直せる物なのに、バックアップの対象になると推測（§7.2） |
| Sandbox を外す: B 子がエンジンの Sandbox を引き継ぐ（エンジンが子を起こす）、C Sandbox の外の子（殻が起こす、または LaunchAgent） | §0 の 23（ユーザー決定。Fable の推奨）。C は殻が子を起こす形か LaunchAgent でしか作れず、ADR 0077 §4 で採らなかった（Sandbox の外への橋になる、常駐と手順が増える）。B は学習・辞書・設定を子が読み書きできる（エンジンのコンテナと例外を引き継ぐ）。外しても 3 GB のコンパイルの結果と冷えた読み込みは直らない（どちらも Core ML の置き場と鍵の話）。未署名で配る（ADR 0069）ときの「推論は檻の中」の説明が弱くなる。モデルの自由指定を後で戻すなら、檻の段 2（ADR 0072）が必須で、外すと作り直しになる |
| 冷えている間、CPU で M を使って橋渡しする | **ユーザーが不要と決めた**（§0 の 21。冷えている間は辞書の順だけでよい）。ほかにも、点が装置ごとに違う（§1.5。M9 で見る）、子 1 つに装置 1 つの決まり（§8.6）に触れる、CPU と同時に読むと Neural Engine の読み込みが延びる（§1.6）。測った値は §16 の記録 |
| 並列の読み込み（スレッドでもプロセスでも）で全体を短くする | 1 つのプロセスのスレッドは短くならず、プロセス 3 つは M が遅れるだけ（§1.6）。上の 2 行 |
| fp16 を製品のモデルにする | **採らない（ユーザー決定。§0 の 20）**。冷えた読み込みは約 25% 短いが、大きさが約 130 MB 増える（§1.6）。fp16 は Release の別アーカイブとして置くだけ（§0 の 7） |
| 0.1.0 で XL も読む | S1 の例で一度も選ばれず、冷えて約 27 秒かかる（§1.6）。susanoo 側も「指定したときだけ」（§8.2） |
| Core ML の設定（`reshapeFrequency`、`specializationStrategy`）でコンパイルを短くする | 変わらないか、長くなった（§1.6） |
| 3 つの形を 1 つの可変の形にする | ここでは決めない。susanoo 側が採点のあとに回答する（§1.6）。回答が来たら、§8.2 の読み込みの段と §8.3 の締め切りを見直す |
| 子の中で読み込みと採点を 1 つのスレッドで行う | L・XL を読む間は M の採点も返らず、暖機の採点が要求の締め切りに当たって子が kill される（§8.2） |
| 「読み込みの間は要求の締め切りを止める」を取り決めに書く | 監督が子の中の段を知ることになり、固まった子を見つける締め切りの意味が弱まる（§8.2） |
| 生の左文脈を切らずに檻へ送り、子が整えて 40 字にする | 檻の中へ送る文字が増え（ADR 0077 §5 の残る害）、先行計算の鍵も長くなる（§8.2） |
| (ア) 檻役が `CFFIXED_USER_HOME` を固定の 1 変数で子に渡す | S1 では動いたが、ADR 0077 Q1 の条件 2（子の環境は空）を変え、判断を持たない檻役に環境を渡す口と検査が増える。子が自分で置けば足りる（§8.5） |
| `HOME`・`TMPDIR` を子に渡す | S1 で効かなかった |
| Sandbox の例外（`mach-lookup` など）を足す | S1 で要らないと分かった |
| 子の起動のたびにコンパイルの結果を消す（0077 §5 をそのまま当てる） | 毎回冷えた読み込み（M 約 12 秒、M + L 約 36 秒）になる（§7） |
| 自動の切り替え（Neural Engine で遅いとき、次の変換から GPU） | §0 の 17。切り替えのたびに読み込みの時間がかかり、遅さを避けるための切り替えでかえって LM が効かない時間が増えうる。将来やるなら別の ADR |
| 子の中で装置を切り替える（2 つの装置のモデルを同時に持つ） | メモリが倍近く、読み込みも 2 回分。取り決めに「装置を替える」要求が増える。自動の切り替えを採らないので要らない |
| `engine.lm_compute` を変えたら次の起動から効かせる | 利用者が効き目を確かめられない。その場で起こし直しても、読み込みの間は辞書の順で動くので害が無い |
| ファイルごとに Release の資産にする | 資産は平らでディレクトリを表せない。取得と照合が 7 回 |
| tar を圧縮する、`tar` の crate を足す、システムの `tar` で作る | 重みはほとんど縮まないと推測し、圧縮の道具で出力が揺れる。crate は利点が小さい。BSD と GNU で出力が揃わない |
| Hugging Face を取得元にする（0085 K2） | §0 の 5 |
| 利用者のデータの場所に同じ形の束を置く道 | 子は檻の中で利用者のデータの場所を読めない（ADR 0072 段 2） |
| `ikari-data` が実行のときに tar を展開する | 細工された tar を読む処理を通信する部品に足す（攻撃面） |
| 製品の読み手に旧い識別子の別名を持たせる、`zenz.*` のキーを別名で受ける | 製品に `susanoo` の語が入る。長い併存を持たない（CLAUDE.md） |
| zenz の行を feature で表から消す | xtask は開発のために zenz を取る。使えるかの判断は engine に置けば足りる |

## 19. ユーザーに聞くこと（推奨つき）

### 19.1 確定（2026-12-24）

- **Q1**: 書き戻した辞書は、リリースのランナーで公開した上書き表から作る。表の置き場は **(i) ikari-reranker の表だけの別のタグ**（§12.1）。前提として、表の学習元（§13）が再配布できることを確かめる。
- **Q3**: 公開する JSON に `run_id`・`training.teacher`・`training.lambda`・`training.config_sha256`・`training.data_meta_sha256` も**残す**（§4）。
- **Q4**: `engine.lm_compute` を **Windows にも及ぼす**（推奨は「及ぼさない」だったが、逆に決まった）。`engine.lm_gpu` は置き換え、読み替えの互換は持たない（§0 の 18、§8.6）。
- **Q5**: 0085（未マージ）は「0089 で置き換え」として記録だけを main に入れる（§1.4、§15）。
- **Q6**: 推奨どおり。(a) コンパイルの結果は決まったときだけ消す（上限の大きさでは消さない）。(b) 冷えた最初の読み込みを、リリースノートと設定画面の「読み込み中」の説明に書く。**§0 の 22（写しを採る）で改めた**: 消すのは檻役で、写しを写し直したとき・モデルが替わったとき・macOS のビルド番号が変わったとき（案）だけ。アプリの版では消さない。冷えるのは初回・モデルが替わったとき・macOS の更新のあとだけ（§7.3）。

### 19.2 残り（確定は実測のあと）

- **Q2. GPU のスイッチ（`engine.lm_compute`）を、一般の設定に「計算の装置: Neural Engine（既定）／GPU」の 2 つで出し、CPU は開発者向け（`developer`）だけに置く、でよいか。**
  - 記録（2026-12-24）: ユーザーは推奨どおりと回答。ただし**確定は M9 のあと**にする（S1(c) で GPU が檻の中で動くことは確かめた。装置で点が違うことも分かったので、GPU で 1 位が変わるなら、一般の設定に出しにくい）。変わったら改めて聞く。

## 20. 今後

1. S1(a)〜(c) と静かなときの読み込みの測定は済んだ（参考値。§1.5・§1.6）。次は susanoo 側の rerank の crate の API を待ち、§8.2 の読み込みを実装したうえで S2、M8、M9、S1 の残り、S3、S4（§16 の順。smoke と Instruments は了解・確認のうえ）。結果で §8 の仮の所を直す。並べて、ユーザーが §19 に答え、この ADR を決定にする。
2. E1・E2。E2 のあとで `pack` の走査（M3）。
3. feature の改名（§17 の R）→ 契約（0）→ N → A・B・C → `pack`（M1）→ Release に上げる（ユーザーの了解のあと）→ 表の値 → D → M2・M4。
4. 測定（M6・M9・M10）→ 既定の値の PR（§11）。
5. 0085（未マージ）を「0089 で置き換え」として記録だけ main に入れ（§0 の 19）、0087、0088、0069 などを追記で改める（§15）。
6. 70m は後の版で `70m-r1` として同じ手順で足す（§0 の 9）。
7. 冷えを減らす改善の候補（後の版。それぞれ ADR の追記で決める）: susanoo 側の回答による 1 つの可変の形（§18）、XL を読むか（S2）。
8. 檻役の写し（§7.2）を実装したら S5 を測り、照合の頻度・`Preset` の起動の締め切り・§7.3 の 2（古いビルド番号のフォルダを消す）を決める。0077 と README とプライバシーの説明を直す（§15）。
9. **重みの差し替えの手順**（学習側から。`-rN` を進めるとき、または別の学習に替えるとき）: 学習 → valid で `alpha` → 判定用ほかのセット → 関門 → Core ML への変換 → int8 の確認 → 速さ → `export --names ikari-reranker` → 新しいタグ（§0 の 8）と ikari の表の PR（snapshot の全セットで 1 位が悪化しないこと。§11 の `alpha` も見直す）。
