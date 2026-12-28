# reranker の公開の Release と表の差し替え（ADR 0089 §4・§5・§17、ADR 0091 §0 の 6）

製品の reranker は、公開の `ikari-zen/ikari-reranker` の Release の tar から、リリースのビルド（`.github/workflows/release.yml`）が取る。取得元が無い、または表の sha256 が暫定（`PROVISIONAL_SHA256`）のあいだは、取得が失敗してリリースが止まる（何も無かったことにして先へ進まない）。公開の操作はユーザーが行う。

## 版の名前

- `ikari-reranker-<大きさ>-r<N>`（r1、r2。変えない）か、12-31 の書き出しからの `ikari-reranker-<大きさ>-YYYYMMDD-HHMM`（JST。書き出しを始めた時刻。例 `ikari-reranker-130m-20261231-0930`）。
- 形は `resource::models::check_reranker_id` が検査する（表の行、`cargo xtask model pack` の最上位のディレクトリ）。表の `id`、Release のタグ（`130m-20261231-0930`）、tar の名前（`ikari-reranker-130m-20261231-0930-int8.tar`）は同じ版で揃える。

## 差し替えの手順

1. （ユーザー）学習側の書き出し（`ikari-reranker-130m-YYYYMMDD-HHMM/`）を `cargo xtask model pack --from <親ディレクトリ> --out <出力>` で tar にし、標準出力の tar の sha256 と大きさを控える。
2. （ユーザー）公開の `ikari-zen/ikari-reranker` に、タグ `130m-YYYYMMDD-HHMM` の Release を作り、tar を添える（公開の操作）。
3. （リード）`resource/src/models.rs` の reranker の行を直す PR を作る。
   - `RERANKER_130M_R1_ID` と URL を新しい版の名前へ（r1 の行は、実機の束と試験が使うので、消さずに残してよい）。
   - `ModelSource::Tar` の `sha256` と `size` を、1 の値へ。
   - 表示と出どころの 4 ファイル（`LICENSE.txt`、`NOTICE.txt`、`README.md`、`manifest.json`）の `sha256` と `size` を、`pack` の出力の値へ。
   - `PROVISIONAL_SHA256` が表に残っていないこと（`the_reranker_row_is_well_formed_and_provisional_values_are_marked`）。
4. （リード）`cargo xtask data fetch --only reranker` で取れて、`macos/scripts/build.sh --stage-models ...` で束に写せること、`cargo test -p ikari-resource -p xtask` を確かめる。変換の質は ADR 0089 §8 の手順（snapshot の全セットで 1 位が悪化しない）。
5. リリースの workflow が通ること（`release.yml` の取得と `--stage-models` は、2 のあと初めて通る）。
