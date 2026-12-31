# reranker の公開の Release と表の差し替え（ADR 0089 §4・§5・§17、ADR 0091 §0 の 6）

製品の reranker は、公開の `ikari-zen/ikari-reranker` の Release の tar から、リリースのビルド（`.github/workflows/release.yml`）が取る。取得元が無い、または表の sha256 が暫定（`PROVISIONAL_SHA256`）のあいだは、取得が失敗してリリースが止まる（何も無かったことにして先へ進まない）。公開の操作はユーザーが行う。

## 版の名前

- `ikari-reranker-<大きさ>-r<N>`（r1、r2。変えない）か、12-31 の書き出しからの `ikari-reranker-<大きさ>-YYYYMMDD-HHMM`（JST。書き出しを始めた時刻。例 `ikari-reranker-130m-20261231-0930`）。
- 形は `resource::models::check_reranker_id` が検査する（表の行、`cargo xtask model pack` の最上位のディレクトリ）。表の `id`、Release のタグ（`130m-20261231-0930`）、tar の名前（`ikari-reranker-130m-20261231-0930-int8.tar`）は同じ版で揃える。

## 差し替えの手順

表の行のうち、束から決まる値（ID、表示名、URL、tar とファイルごとの sha256・大きさ、入力の版）は `resource/src/models/product_reranker.rs`（生成物）にある。手で書き写さず、`cargo xtask model row` で束から作る。

1. （学習側）公開用の束（`ikari-reranker-<大きさ>-YYYYMMDD-HHMM/`。中に `bundle.json`、`files.tsv`、`<版>-int8.tar`）を作る。
2. （ユーザー）公開の `ikari-zen/ikari-reranker` に、タグ `<大きさ>-YYYYMMDD-HHMM` の Release を作り、束の tar を**そのまま**添える（公開の操作。詰め直すと sha256 が変わる）。
3. （リード）表の行を直す PR を作る。
   - `cargo xtask model row --bundle <束のディレクトリ> --write`（tar の実物を `bundle.json`・`files.tsv` と照らし、合ったときだけ書く。`--write` なしは標準出力に出すだけ）。
   - `resource/src/models.rs` の `PRODUCT_RERANKER_ALPHA`（束に入っていない値）を確かめ、`PRODUCT_RERANKER_ALPHA_CHOSEN_FOR` を新しい版の名前へ。直すまで `alpha_was_chosen_for_the_product_reranker` が落ちる。
   - 土台のモデルの大きさが変わるときは、`docs/dist-notices/NOTICE.txt` と `THIRD_PARTY_NOTICES.md` の「元のモデル」も直す。
4. （リード）`cargo xtask data fetch --only reranker` で取れて、`macos/scripts/build.sh --stage-models ...` で束に写せること、`cargo test -p ikari-resource -p xtask` を確かめる。変換の質は ADR 0089 §8 の手順（snapshot の全セットで 1 位が悪化しない）。
5. リリースの workflow が通ること（`release.yml` の取得と `--stage-models` は、2 のあと初めて通る）。

**順番の注意**: 表に暫定の値が無くなると、`cargo xtask data fetch` の既定（全部）も reranker を取りに行く。2 の Release が無い間は、そこで失敗する。
