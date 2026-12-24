# 新しいモデルの測定（`cargo xtask model sweep`）

新しい LM モデル（ikari-reranker の次の版）が出るたびに、ADR 0089 §11 の M6（`lm.alpha` と `lm.max_total` の掃引）をやり直すための道具です（issue #757）。手書きのシェルで 4 時間ほどかけていたものを、再開できる 1 つのコマンドにしました。

## 使い方

```sh
cargo xtask model sweep --model-dir <モデルのディレクトリ> --out <結果を置く場所> --probe-file
```

- 辞書は `./data/build/dict`（`--dict` で変える）。モデルの名前は引数だけで、モデルごとの分岐はありません。
- 学習は使いません。ユーザーデータにも触れません（`ikari-eval` は一時の学習ストアを使います）。
- 最初に `ikari-eval` を `--features lm-reranker` でリリースビルドします。

主な指定:

| 指定 | 意味 |
| --- | --- |
| `--configs "a=2.0,t=6000;a=3.0,t=12000"` | 構成（a は `lm.alpha`、t は `lm.max_total`）。省略時は alpha 1.0/1.5/2.0/3.0/4.0 × 6000 と、alpha 2.0/3.0 × 12000/24000 |
| `--skip-carry` | `carry-*` のセット（1 セット約 7 分）を測らない |
| `--sets weekday,verbs` | 測るセットを絞る（既定は `segments` 以外の全部） |
| `--compute` | LM の計算の装置（既定 `neural-engine`） |
| `--probe-file [ファイル]` | 回帰の目印の語の順位も出す。ファイル省略時は `eval/probes/regression-words.tsv` |
| `--report-only` | 測らず、あるぶんの結果から表だけ作り直す |

## 何を測るか

LM なしの基準（`nolm`）と各構成で、全セットを `ikari-eval --ranker full --out-cases` で測ります（LM ありは `--lm-budget-ms 2000 --lm-deadline-ms 2000`）。セットごとの 1 位の数（全体、dev、test）を数えます。

## 出力（`--out`）

- `res/<構成>/<セット>.tsv`: ケース別の結果。同じ場所の `.done` があるセットは、次の実行で測り直しません（途中で止めても同じコマンドで再開できます）。
- `summary.tsv`: 構成、セット、n、1 位、dev の n と 1 位、test の n と 1 位。
- `report.md`: 比べの表（Markdown。標準出力にも出ます）。構成ごとの 1 位の合計、LM なしとの差、改善と悪化の合計、悪化の大きいセット上位 6 つ。**全構成で測り終えたセットだけ**で比べます（実行済みのセットが構成ごとに違うときは共通部分）。
- `probe/<構成>.tsv`: 目印の語の結果。

## 回帰の目印の語

`eval/probes/regression-words.tsv`（タブ区切り。列: 名前、左文脈、読み、期待。`#` で始まる行は注釈）。今は「再考する」（#736）、「始めて」（#637）、「一位」（#667）です。語を足すときは、左文脈を元の issue で確かめてから足します。順位は、probe を評価セットにして `ikari-eval` で測ります（セットの測定と同じ締め切りで、LM が実際に効きます）。`ikari` CLI の 1 回起動は変換 1 回の締め切りが 30〜300ms で、モデルを温める前に切れて LM が効かないため、使っていません。

## 注意

- 測定は CPU と Neural Engine を長く使います。ほかの重い作業と重ねないでください。実機の engine には触れません。
- 決めた値を既定に入れるのは別の作業です（ADR 0089 §11 の 5。PR でユーザーに確かめます）。
