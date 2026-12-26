# IT 文脈の評価セットを作る調査（英語まじり・周辺テキストなし・長い文脈）（2026-12）

- 状態: 調査メモ・ドラフト評価セット設計（issue #13 の回答。**実辞書・実 LM での測定は未実施**。期待表記はユーザー確認待ち）
- 確認日: 2026-12-04
- 関連: #13、[ADR 0015](../adr/0015-context-sources.md)（文脈の読み取り。Q8 長い文脈・Q9 英語の入力）、[ADR 0020](../adr/0020-english-spelling-first-candidate.md)（カタカナ 1 位・英字 2 位）、[ADR 0026](../adr/0026-english-mode-and-key-stats.md)（英語モード）、[ADR 0028](../adr/0028-lm-prior-subtraction.md)（LM の事前好みの差し引き・再開条件）、[ADR 0046](../adr/0046-context-carryover.md)（左文脈の持ち越し・`field`/`history` 列）、[ADR 0049](../adr/0049-carry-fill-and-topic-mult.md)（`fill=40`・前文の話題倍率）、[eval/sets/it-context.tsv](../../eval/sets/it-context.tsv)（ドラフト 60 件）

---

## 0. 目的と完了条件

[ADR 0015](../adr/0015-context-sources.md)（2026-10-16 承認。その後 [ADR 0026](../adr/0026-english-mode-and-key-stats.md)・[ADR 0046](../adr/0046-context-carryover.md)・[ADR 0049](../adr/0049-carry-fill-and-topic-mult.md) で一部改訂）で未決・先送りとなった次の 2 点を、推測ではなく数値で決められる評価セットの設計（材料・件数・作り方・評価プロトコル）を定める。

1. **周辺テキストを返さないアプリ（ターミナル、一部エディタ・ブラウザ等）での IT 入力の扱い**: 確定履歴のみが左文脈になるとき、日本語だけの確定履歴と英語まじりの確定履歴（ADR 0026 の英語モード相当）でどれだけ精度差が出るか。また、英語まじりの左文脈自体が今の製品の LM（ikari-reranker。ADR 0089）と `TopicRanker`（chiVe）でどの程度効くか。
2. **関係のある長い左文脈の扱い（ADR 0015 §4.9・Q8）**: 1 つの話題が続く 16〜80 字程度の左文脈で、`zenz.context_chars`（現在 40 字）を 80 字へ伸ばす得失、および `topic.recent_tokens`（現在 50 語）を 10〜20 語へ縮めたときの損を測れること。

あわせて、[ADR 0028](../adr/0028-lm-prior-subtraction.md) §11 の停止決定にある再開条件（「長い文脈の評価セット（B39）ができたとき。そのときは AJIMEE の崩れの原因の切り分けから始める」）を満たすための土台としても機能する形にする。

---

## 1. 既存評価セット（`eval/sets/*.tsv`）の現状分析

2026-12-04 時点で `eval/sets/` にある全 47 ファイル（9,991 ケース）を Python スクリプトで集計した。`homophones-ext.tsv` から機械派生した `carry-*` 5 ファイル（各 1,266 件。ただし手書きの `carry-chat.tsv` はオリジナルに含める）を除いた **オリジナル 42 セット（3,661 ケース）** の内訳は次のとおり。

### 1.1 全体集計（オリジナル 42 セット vs 全 47 セット）

| 指標 | オリジナル 42 セット（3,661 件） | 全 47 セット（9,991 件） |
| --- | ---: | ---: |
| 左文脈あり（`len(context) > 0`） | 1,946 件（53.2%） | 5,744 件（57.5%） |
| 左文脈長の中央値（全件 / 文脈ありのみ） | 2.0 字 / 4.0 字 | 2.0 字 / ― |
| 左文脈長の p90（文脈ありのみ） | 11 字 | ― |
| 左文脈長の最大値 | 98 字 | 98 字 |
| 左文脈 16 字以上 | 89 件（2.4%） | 302 件（3.0%） |
| 左文脈 40 字以上 | **5 件（0.14%）** | 8 件（0.08%） |
| 左文脈 60 字以上 | **3 件（0.08%）** | 3 件（0.03%） |
| 左文脈に ASCII 語（`[A-Za-z]{2,}`）を含む | **26 件（0.71%）** | 47 件（0.47%） |
| 左文脈に IT 関連語を含む（簡易正規表現） | 106 件（2.90%） | ― |
| `field=none`（周辺テキストなし） | **4 件（0.11%）** | 4 件（0.04%） |

### 1.2 主な個別セットの内訳

| ファイル | 件数 | 文脈あり | 中央値 | p90 | 最大 | 16 字以上 | 40 字以上 | ASCII 語あり | `field` 列 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `homophones-ext.tsv` | 1,266 | 1,266 | 5.0 | 12 | 41 | 71 | 1 | 7 | 0 |
| `carry-chat.tsv` | 74 | 35 | 0.0 | 4 | 6 | 0 | 0 | 0 | 74（うち `none` 4） |
| `english-first.tsv` | 48 | 5 | 0.0 | 0 | 16 | 1 | 0 | 3 | 0 |
| `hiragana.tsv` | 140 | 117 | 3.0 | 7 | 11 | 0 | 0 | 0 | 0 |
| `verbs.tsv` | 121 | 111 | 3.0 | 7 | 13 | 0 | 0 | 1 | 0 |
| `context-compound.tsv` | 54 | 54 | 2.0 | 2 | 3 | 0 | 0 | 0 | 0 |
| `issue90.tsv` / `issue91.tsv` / `issue185.tsv` | 28 | 12 | ― | ― | 98 | 7 | 4 | 3 | 0 |

### 1.3 現状分析から分かった不足点

1. **40 字超の関係のある左文脈が事実上存在しない**: オリジナル 3,661 件のうち 40 字以上はわずか **5 件**（`homophones-ext.tsv` の `ext-hinshi-1-09` 41 字、`issue90.tsv` 1 件 87 字、`issue91.tsv` 2 件 83・98 字、`issue185.tsv` 1 件 53 字）。`homophones-ext.tsv` は中央値 5 字・p90 12 字であり、ADR 0015 §4.2 の指摘どおり `zenz.context_chars=40` を超える距離の有効性を測れない。
2. **英語まじり左文脈が極端に少ない**: 左文脈に ASCII 語を含むケースはオリジナル全体で **26 件（0.71%）** にとどまり、しかも大半が単発の回帰ケースや 1 語混入のみ。ADR 0015 §0.6 の 32 件の英語テストは使い捨て試作でリポジトリに残っていない。
3. **周辺テキストなし（`field=none`）の IT 入力ケースが 0 件**: 全 47 セット中で `field=none` は `carry-chat.tsv` の **4 件**（`chat-01-n` 品詞、`chat-04-n` 気候、`chat-07-n` 成果、`chat-13-n` 症状。`history` は 5〜24 字の一般日本語）のみであり、IT 語彙や英語まじり確定履歴を含むケースはない。

---

## 2. 評価セットの設計方針（3 カテゴリ・材料・バイアス回避）

### 2.1 対象 3 カテゴリと狙い

| カテゴリ | ID 接頭辞 | 推奨件数（ドラフト / 拡張目標） | `field` / `history` | 主な検証対象 |
| --- | --- | --- | --- | --- |
| 1. 英語まじりの左文脈 | `it-en-*` | 20 件（拡張時 40〜50 件） | 空 / 空 | ASCII 技術語（Rust / Docker / GitHub / PR / API / CLI / HTTP / JSON 等）が左文脈に入る同音語識別、英語のみ左文脈での `zenz` 挙動、ADR 0020（カタカナ 1 位）との両立 |
| 2. 周辺テキストなし・確定履歴のみ | `it-nf-*` | 20 件（拡張時 40〜50 件） | `none` / 確定履歴 | ターミナル・一部エディタ等で `FieldLeft::Unavailable` となり確定履歴のみが左文脈になるときの精度。日本語のみ履歴（`ja-history`）と英語まじり履歴（`en-history`、ADR 0026 想定）の比較 |
| 3. 関係のある長い左文脈（16〜80 字） | `it-lg-*` | 20 件（拡張時 60〜80 件） | 空 / 空 | 1 つの IT 話題が続く 16〜39 字（`dist-16-40`）と 41〜80 字（`dist-41-80`、錨となる確定語を末尾 40 字より手前に配置）。ADR 0015 Q8（LM 窓 40 vs 80、話題語数 10/20/50）および ADR 0028 再開条件の検証 |
| **合計** | ― | **60 件（拡張時 140〜180 件）** | ― | `dev` / `test` は `FNV-1a64(id) % 5 == 0` で自動決定（ドラフトは dev 45 / test 15） |

### 2.2 材料の選び方

- **対象とする同音異義語・表記ゆれ**: IT 実務（コードレビュー、設計書、障害調査、CLI 作業、技術文書）で頻出し、文脈なしだと別の一般語や別の同音語が 1 位になりやすい組を中心に選ぶ（例: `しよう` 仕様/使用/しよう、`かいほう` 解放/開放、`かいとう` 解凍/回答、`こうせい` 構成/校正、`しょうかい` 照会/紹介、`はかる` 測る/図る、`たいしょう` 対象/対称、`きこう` 機構/気候、`へんかん` 変換/返還、`いこう` 移行/意向、`ひんし` 品詞/瀕死）。
- **長い文脈（`dist-41-80`）の作り方**: ADR 0015 の `ext-far` は「元の文脈＋無関係な中立フィラー 43 字」という人工的な構成だった。本セットでは、**段落前半（末尾から 44〜54 字手前）に IT の主題語（錨）を置き、後半 40 字はその主題の自然な続き文（ただし錨語を繰り返さない）とする**ことで、実務の技術文書やチャットに近い「関係のある長い文脈」を再現する。
- **ガードケースの同梱**: IT 文脈や長い文脈、あるいは将来の LM 調整（ADR 0028 再開等）で文法優先が壊れないことを確かめるため、各領域に `kind=否定`（`〜と`＋`しよう`→`しよう`）および `kind=文法`（`〜速く`＋`なった`→`なった`）を少量含める。
- **プライバシー・権利配慮**: 実ログや社内文書をそのまま転載せず、一般的なオープンソース技術用語（Rust / Docker / GitHub / HTTP / JSON 等）を用いた自作・書き下ろし文とする。個人情報・固有名（実在の人物や社内プロジェクト名）・ローカルのファイルパス（ホームディレクトリ以下など）・トークン類は一切含めない。

### 2.3 ikari-ime の基本原則・既存規則との整合とバイアス回避

1. **基本原則「入力を正とする・補完しない」**: すべてのケースで `reading` はひらがな（長音含む）のみで、`expected` と 1 対 1 に対応する表記とする。読みにない文字を補うケースは入れない。
2. **公用文の書き表し方（`docs/user-feedback.md` §1.4）**: 補助動詞・形式名詞・接続詞・一部副詞はひらがな、実質名詞・本動詞は漢字とする。
3. **ADR 0020（カタカナ 1 位・英字 2 位）**: 読みをかなで打った外来語・IT 語はカタカナを `expected` とする（例: `GitHub Actionsで`＋`どっかー`→`ドッカー`）。ASCII 技術語は**左文脈（すでに確定済みの英語入力）**にのみ置き、`expected` 側で英字を 1 位に要求しない。
4. **`profile` 列は空にする**: `it` プロファイルを固定すると「文脈の効き」と「プロファイル加点」が混線するため、ドラフトでは `profile` を空にし、純粋に左文脈（`context` または `history`）の効果を測る。
5. **LLM 生成バイアスへの対策**:
   - ADR 0003 §4・ADR 0028 §6 の注意にあるとおり、LLM が書いた短い定型文は LM に有利に偏りやすい。
   - 対策として、(a) `expected` の表記そのものを左文脈に重複出現させない（文書内キャッシュだけのチートを避ける）、(b) `dist-41-80` では末尾 40 字に決定的キーワードを置かない、(c) ドラフト確定前に `ikari-eval reach` で辞書到達性を確認し、ユーザーによる期待表記レビュー（§6）を通したうえで正式セットとする。

---

## 3. 必須メタデータと TSV 形式

`eval/src/set.rs`（`load_cases`）および `eval/src/carry.rs`（`parse_field` / `compose_left`）と完全互換な 12 列のタブ区切り形式を用いる。

```text
id	kind	tags	profile	context	reading	expected	note	split	source	field	history
```

| 列 | 役割・規則 |
| --- | --- |
| `id` | 一意 ID（`it-en-01`..`20`、`it-nf-01`..`20`、`it-lg-01`..`20`）。変更しない |
| `kind` | `話題`（同音語・文脈識別）、`カタカナ`（ADR 0020 確認）、`否定` / `文法`（ガード、`GUARD_KINDS`） |
| `tags` | カンマ区切り。`it`＋カテゴリ（`en-mixed` / `no-field` / `long-ctx`）＋細分（`en-ja` / `en-only` / `katakana-rule` / `ja-history` / `en-history` / `dist-16-40` / `dist-41-80` / `guard`） |
| `profile` | 空（文脈自体の効きを測るため） |
| `context` | 左文脈テキスト。`field=none` のときは空 |
| `reading` | ひらがなの読み |
| `expected` | 期待表記（公用文表記・ADR 0020 準拠。別解は `\|` 区切り） |
| `note` | カテゴリ・左文脈/履歴の文字数・長い文脈の錨語・誤変換例を明記 |
| `split` | `FNV-1a64(id) % 5 == 0` なら `test`、それ以外は `dev`（`eval/src/set.rs` の `split_of_id` と一致） |
| `source` | `issue13-draft`（レビュー完了後は版番号を更新） |
| `field` | Cat 1・Cat 3 は空（`context` をそのまま左文脈に使う）。Cat 2 は `none`（`FieldLeft::Unavailable` として `history` を使う） |
| `history` | Cat 2 の確定履歴（末尾 2000 字まで使用される）。Cat 1・Cat 3 は空 |

---

## 4. ドラフト評価セット `eval/sets/it-context.tsv` の構成

本調査とあわせて作成したドラフト [eval/sets/it-context.tsv](../../eval/sets/it-context.tsv) の内訳は次のとおり（全 60 件: `dev` 45 件、`test` 15 件）。

| カテゴリ | 件数 | `dev` / `test` | 文字数（最小 / 中央値 / 最大） | 内訳 |
| --- | ---: | ---: | --- | --- |
| 1. 英語まじり（`it-en-*`） | 20 | 17 / 3 | 6 / 16 / 28 字 | `en-ja` 16 件、`en-only` 2 件、`katakana-rule` 1 件、`guard` 1 件 |
| 2. 周辺テキストなし（`it-nf-*`） | 20 | 14 / 6 | 11 / 18 / 24 字（`history`） | `ja-history` 12 件、`en-history` 6 件、`guard` 2 件 |
| 3. 長い左文脈（`it-lg-*`） | 20 | 14 / 6 | `dist-16-40`: 29 / 33 / 35 字<br>`dist-41-80`: 54 / 57 / 62 字 | `dist-16-40` 10 件、`dist-41-80` 10 件（全 10 件で錨語が末尾 40 字より手前 44〜54 字に配置） |

---

## 5. 評価プロトコル（ADR 0015 の未決 2 点・ADR 0028 再開条件の判断手順）

以下の測定はリード（Mac 実機＋実辞書・実 LM 環境）が実施する。`--split dev` で傾向とパラメータを確認し、最終確認のみ `--split test` を使う（dev/test の分離は ADR 0002 §15.2 に従う）。

### 5.1 事前チェック（辞書到達性）

```sh
cargo run --release -p ikari-eval -- reach --set eval/sets/it-context.tsv
```

- `unreachable` が出るケースがあれば、読み・表記または辞書登録の要否を確認し、ドラフトを修正する。

### 5.2 ベースライン測定（現行既定: LM 窓 40 字・話題 50 語・`fill=40`）

```sh
# LM なし（Topic / LeftContext / DocCache 等の効きを確認）
cargo run --release -p ikari-eval -- \
  --ranker full --set eval/sets/it-context.tsv --split dev \
  --out-cases /tmp/it-ctx-nolm-dev.tsv

# LM あり（製品の LM は ikari-reranker。ADR 0089。時間切れ 0 で精度のみを比較。
# zenz（開発用。feature lm-zenz、--lm は GGUF）は参考の比較にだけ使う）
cargo run --release -p ikari-eval --features lm-reranker -- \
  --ranker full --lm <ikari-reranker のモデルのディレクトリ> \
  --lm-budget-ms 3000 --lm-deadline-ms 3000 \
  --set eval/sets/it-context.tsv --split dev \
  --out-cases /tmp/it-ctx-lm40-dev.tsv
```

- 基準比較として、左文脈を空にした版（`--no-analyzer` や一時的な空コンテキスト版）と `ikari-eval compare` で比較し、タグ別（`en-ja` / `en-only` / `ja-history` / `en-history` / `dist-16-40` / `dist-41-80`）の 1 位正解率を集計する。

### 5.3 ADR 0015 未決点 (1)「周辺テキストなし＋英語まじり IT 入力」の判断基準

- **見る指標**:
  1. `en-mixed`（特に `en-only` と `en-ja`）における「LM あり vs LM なし」および「文脈あり vs 文脈なし」の 1 位正解率。
  2. `no-field` における `ja-history` と `en-history` の 1 位正解率。
- **判断の目安**:
  - `en-only` や `en-history` で ikari-reranker の加点効果がほぼ 0（ADR 0015 §0.6 と同様）であれば、**現行 LM のまま英語入力の文脈収集をさらに複雑化しても見返りが小さい**という判断が裏付けられる。将来の多言語・英語対応 LM 検討（`docs/user-feedback.md` §1.3 追記）のベンチマーク基準値として固定する。
  - 逆に `en-ja` / `en-history` で有意な改善が見られれば、周辺テキストなしアプリでの英語モード履歴保持（ADR 0026）の価値を定量的に裏付けられる。
  - `katakana-rule`（`it-en-19`）が ASCII 文脈下でも 1 位「ドッカー」を維持すること、`guard`（`it-en-20`, `it-nf-19`, `it-nf-20`）が 100% 維持されることを確認する。

### 5.4 ADR 0015 未決点 (2)「関係のある長い左文脈（LM 窓・話題語数）」の判断基準

`--ranker-config` に一時ファイルを渡して以下を掃引し、`it-context.tsv`（`dist-41-80`）の得と、既存の無関係前文セット（`carry-unrelated.tsv` / `carry-empty-unrelated.tsv`）および応答時間の損を同時に比べる。

```sh
# 例: LM 窓 80 字（zenz.context_chars=80。キー名は ranker 設定のもの。ikari-reranker は左文脈 40 字で学習しているため、80 字の効きは学習側に確認してから読む）
printf 'zenz.context_chars=80\n' > /tmp/rc-lm80.cfg
cargo run --release -p ikari-eval --features lm-reranker -- \
  --ranker full --lm <ikari-reranker のモデルのディレクトリ> \
  --lm-budget-ms 3000 --lm-deadline-ms 3000 \
  --ranker-config /tmp/rc-lm80.cfg \
  --set eval/sets/it-context.tsv --split dev \
  --out-cases /tmp/it-ctx-lm80-dev.tsv

# 例: 話題語数 10 / 20（topic.recent_tokens=10, 20）
printf 'topic.recent_tokens=20\n' > /tmp/rc-topic20.cfg
cargo run --release -p ikari-eval --features lm-reranker -- \
  --ranker full --lm <ikari-reranker のモデルのディレクトリ> \
  --lm-budget-ms 3000 --lm-deadline-ms 3000 \
  --ranker-config /tmp/rc-topic20.cfg \
  --set eval/sets/it-context.tsv --split dev \
  --out-cases /tmp/it-ctx-topic20-dev.tsv

# ケースごとの差分確認
cargo run --release -p ikari-eval -- compare /tmp/it-ctx-lm40-dev.tsv /tmp/it-ctx-lm80-dev.tsv
```

- **判断の目安**:
  - `zenz.context_chars=40 → 80`: `dist-41-80` の改善が小さく（かつ `carry-unrelated.tsv` での悪化やレイテンシ増が上回る）なら、現行 40 字を維持する根拠が確定する。逆に `dist-41-80` で大きな改善があり悪化が許容範囲なら、ADR を立てて見直す。
  - `topic.recent_tokens=50 → 20 / 10`: `dist-41-80`（および `dist-16-40`）で 1 位が下がらず、かつ `carry-unrelated.tsv` の害が減るなら、ADR 0015 §4.6 で有望とされた 10〜20 語への短縮を採用する根拠になる。

### 5.5 ADR 0028（LM の事前好み差し引き）の再開条件との接続

- [ADR 0028](../adr/0028-lm-prior-subtraction.md) §11 は「長い文脈の評価セット（B39）ができたとき。そのときは AJIMEE の崩れの原因の切り分けから始める」としている。
- 本セットのユーザー確認とベースライン測定が完了した時点で、ADR 0028 の再開前提（長い文脈での挙動を測るセットの存在）が満たされる。再開時は AJIMEE の崩れ分析と並行して `it-context.tsv`（特に `dist-16-40` / `dist-41-80` と `guard`）での正味増減を確認する。

---

## 6. ユーザー確認（期待表記レビュー）のチェックポイント

[eval/sets/REVIEW.md](../../eval/sets/REVIEW.md) の方針にならい、ドラフト `eval/sets/it-context.tsv`（60 件）を正式セットへ昇格する前に、以下の観点でユーザー確認を依頼する。

1. **期待表記の自然さと一意性**: 左文脈（または `history`）のあとに `reading` を続けたとき、`expected` が唯一自然に正しい表記か（別表記でも自然なら、手がかりを強めるか `|` で別解にする）。
2. **公用文表記と ADR 0020 の整合**:
   - `it-en-19`（`GitHub Actionsで`＋`どっかー`→`ドッカー`）は ADR 0020 の「カタカナ 1 位・英字 2 位」に沿っているが、IT 文脈評価セットにこの種の確認ケースを含める方針でよいか。
   - 動詞・名詞の表記（例: `測る`/`図る`、`解放`/`開放`、`構成`/`校正`）に違和感がないか。
3. **カテゴリ配分と件数**: ドラフトは 3 カテゴリ各 20 件（計 60 件。`dev` 45 / `test` 15）。まずはこの 60 件でベースラインを測り、必要に応じて `dist-41-80` や `en-mixed` を 140〜180 件規模へ拡張する段階的アプローチでよいか。
4. **`it-en-17`・`it-en-18`（英語のみ左文脈）の位置づけ**: 実務で英文の直後に日本語を打つ頻度と照らし、2 件のまま（参考枠）にするか増やすか。

---

## 7. 分かったこと（事実）と推測（未確認）の区別

### 分かったこと（コード・TSV・ADR から確認した事実）

- 既存のオリジナル 42 評価セット（3,661 件）では、左文脈ありの中央値が 4.0 字・p90 が 11 字であり、40 字以上は 5 件（0.14%）、ASCII 語を含む左文脈は 26 件（0.71%）、`field=none` は `carry-chat.tsv` の 4 件（0.11%、いずれも一般日本語）のみである。
- `eval/src/set.rs` と `eval/src/carry.rs` はすでに `field=none` と `history` 列、および `FNV-1a64(id) % 5 == 0` による `split` 分割をサポートしており、ハーネス改修なしで `it-context.tsv` を読み込める。
- [ADR 0015](../adr/0015-context-sources.md) 以降、[ADR 0026](../adr/0026-english-mode-and-key-stats.md) で英語モード、[ADR 0046](../adr/0046-context-carryover.md) と [ADR 0049](../adr/0049-carry-fill-and-topic-mult.md) で同一アプリの確定履歴持ち越し（`fill=40`、前文の話題倍率 0.5 / 1.0）と他アプリ借用廃止が採用されている。
- ドラフト `eval/sets/it-context.tsv`（60 件）は、`eval/src/set.rs` の必須列・型・`split` ハッシュ・重複なし・個人情報なしの形式検証を通過し、`dist-41-80` の 10 件すべてで錨語が末尾 40 字より手前（44〜54 字前）に配置されている。

### 推測・未確認のこと（今後の実測・確認が必要）

- `eval/sets/it-context.tsv` の全 60 件が実辞書で候補到達可能（`unreachable` 0 件）かどうかは未確認（`ikari-eval reach` はリード環境で実行予定）。
- 製品の LM（ikari-reranker）および `TopicRanker`（chiVe）で、`it-en-*`・`it-nf-*`・`it-lg-*` の各カテゴリが実際に何割 1 位になるか、また `zenz.context_chars=80` や `topic.recent_tokens=10/20` でどれだけ動くかは未測定。
- ドラフト 60 件はエージェントによる書き下ろしであり、期待表記の一意性・自然さはユーザーレビュー前（未確認）。また、60 件（特に `test` 15 件・カテゴリ別 3〜6 件）は初期判断の土台としては十分だが、統計的に細かなパラメータ差を検定するには `dist-41-80` 等を拡張する余地がある。
