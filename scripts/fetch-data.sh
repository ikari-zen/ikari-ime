#!/bin/bash
# 辞書とモデルの元データを data/raw/ に取得する（開発の道具。製品は通信しない: NFR-17）。
#
#   scripts/fetch-data.sh [--data <data のディレクトリ>] [--only sudachi|chive|zenz|reranker|ajimee|emoji|abr|postal|webwords]... [--check]
#
#   --data   出力先（既定: このリポジトリの data/）。data/raw/ の下に置く
#   --only   指定したものだけ取得する（複数指定できる。既定はすべて）
#   --check  通信せず、あるべきファイルがあり sha256 が合っているかだけを確かめる（足りなければ終了コード 1）
#
# 取得物（URL、版、sha256 はこのファイルの表に固定している。ダウンロード後に sha256 を確かめ、合わなければ捨てる）:
#   sudachi  SudachiDict 20261015 の small_lex / core_lex / notcore_lex / matrix.def（zip）。
#            small + core が Core、notcore を足したものが Full（ADR 0012 §11.3。notcore は 234MB、125 万行）
#            配布元: http://sudachi.s3-website-ap-northeast-1.amazonaws.com/sudachidict-raw/（同じバケットの https の口から取る）
#            ライセンス: Apache License 2.0（WorksApplications）
#   chive    chiVe 1.3 mc90（tar.gz）
#            配布元: https://sudachi.s3.ap-northeast-1.amazonaws.com/chive/
#            ライセンス: Apache License 2.0（Works Applications。展開した LICENSE を見ること）
#   zenz     zenz-v3.2-small Q5_K_M（GGUF）
#            配布元: https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf
#            ライセンス: CC BY-SA 4.0（2026-11-22 確認）。表示の条件は THIRD_PARTY_NOTICES.md
#   reranker ikari-reranker（Core ML。GitHub Release の tar を表の sha256 で照合して data/raw/models/<ID>/ へ。ADR 0089 §5.2）。
#            表の値が暫定の間は、--only reranker と名指しした場合だけ試みる（既定の「すべて」では飛ばす）
#   emoji    iamcal/emoji-data の emoji.json（コミット固定。画像は取らない。ADR 0027 §5.2）
#            配布元: https://github.com/iamcal/emoji-data
#            ライセンス: MIT（Copyright (c) 2013 Cal Henderson。THIRD_PARTY_NOTICES.md）
#   abr      デジタル庁 アドレス・ベース・レジストリ（ABR）の町字マスター mt_town_all.csv（zip。ADR 0030）。大字・町名の語彙の元
#            取得先: このリポジトリの Release abr-mirror-20261230 の写し（元の配信元は GitHub のランナーに 403 を返す。ADR 0080 §9.3）。11.5MB、展開後 156MB
#            ライセンス: 公共データ利用規約（第1.0版。PDL1.0）。出典の記載と、加工したことの明記が要る（THIRD_PARTY_NOTICES.md）。
#            配布元は日付で更新される（版番号はない）。sha256 が合わなければ捨てるので、更新されたら ADR 0030 の手順で測り直して下の表を直す
#   postal   ABR「町字・郵便番号変換表」abr_post_code.csv（zip。ADR 0032 §7）。住所 <-> 郵便番号の表 postal.tsv の元（読みの列はない）
#            取得先: 同じ Release の写し。元は デジタル庁 ABR のカタログ（dataset.address-br.digital.go.jp）の項目 1098a4f61dab4f52997839d04245132a
#                    https://www.arcgis.com/sharing/rest/content/items/<項目 id>/data（認証なし。6.4MB、展開後 59MB、UTF-8、CRLF、14 列）
#            ライセンス: ABR の利用規約（PDL1.0）。元は日本郵便の郵便番号データ（版は展開した metadata.txt）。THIRD_PARTY_NOTICES.md
#            配布元は月 1 回ほど更新される（版番号はない）。sha256 が合わなければ捨てるので、更新されたら下の表を測り直して直す
#   webwords Wikipedia 日本語版から集めた外来語の一覧（xz。展開して data/raw/webwords/webwords.tsv に置く。ADR 0055）。辞書に外来語を足す元
#            配布元: ikari-ime の GitHub の Release（URL と sha256 は scripts/lib.sh の WEBWORDS_LIST_*。空の間は何も取得しない）
#            出典とライセンス: ウィキペディア日本語版（https://ja.wikipedia.org/）の執筆者。CC BY-SA 4.0。語・出現回数・記事の数・区分だけを含む（THIRD_PARTY_NOTICES.md）
#   ajimee   AJIMEE-Bench の評価データ（eval/scripts/fetch_ajimee.sh を呼ぶ）。CC BY-SA 3.0
# ライセンスの確認は人が行う（spec）。ここは確認済みの配布元だけを固定する。
#
# ダウンロードは一時ファイルに書き、sha256 を確かめてから置く。すでに正しいファイルがあれば何もしない。
#
# 中身は `cargo xtask data fetch`（xtask/src/data/fetch.rs。ADR 0043 段 X3）に移した。ここは呼ぶだけの包み。
set -euo pipefail

# 呼び出し元のディレクトリのまま実行する（相対パスの引数が変わらない）
exec cargo run --quiet --manifest-path "$(dirname "${BASH_SOURCE[0]}")/../Cargo.toml" --package xtask -- data fetch "$@"
