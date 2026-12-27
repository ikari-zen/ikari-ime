# Mozc 版の辞書を採用する場合のライセンス表示（下書き）

Mozc 版の辞書の採用は 2026-12-31 の判定のあとで決まる。決まるまで、配布に使う文書（`docs/dist-notices/NOTICE.txt`、`THIRD_PARTY_NOTICES.md`、`docs/dist-notices/licenses/`）は Sudachi 版のままにし、Mozc 版の表示はこのディレクトリに置く。ここにあるファイルは配布物に入らない（`lib-data.sh`、`build.sh`、`release.yml`、`ikari.iss` が見るのは `docs/dist-notices/` だけ）。

元の表示は Mozc の `README.txt` と `LICENSE`（取得した版の原文）に基づく。

## ファイルと差し替え先

| 下書き | 採用の PR で置く場所 |
|---|---|
| `NOTICE-mozc.txt` | `docs/dist-notices/NOTICE.txt`（1-A / 1-B、2-A / 2-B は、採用した側だけを残して番号を整える） |
| `THIRD_PARTY_NOTICES-mozc.md` | `THIRD_PARTY_NOTICES.md`（Mozc 版の節。Sudachi 版にしない部分は採用に合わせて削る） |
| `licenses/IPADIC-NAIST-ICOT.txt` | `docs/dist-notices/licenses/` |
| `licenses/OKINAWA-DICT.txt` | 同上 |
| `licenses/MOZC-BSD-3-CLAUSE.txt` | 同上 |

採用時の差し替えでは、L8 入りか素の Mozc かで 1-B の表示が変わる。L8 入りなら Sudachi 版の 1-A の 3)・4)（町字マスター、Wikipedia）の表示を 1-B に残し、素の Mozc なら削る。

下書きを書いた時点の `THIRD_PARTY_NOTICES.md` と `NOTICE.txt` は origin/main のものが元。採用の PR の時点で main が進んでいたら、差分を見て取り込む。

## 採用のときに直す、ほかの場所

- `README.md` の「9. ライセンス」の主なものの一覧（361〜363 行あたり。SudachiDict、chiVe、データの記述）
- `docs/release-notes/0.1.0.md` の表
- `docs/adr/0080-bundle-model-and-dictionary.md` §4 の `licenses/` の一覧

## 要記入の一覧（採用時。捏造しない）

- 取得元の URL、完全なコミット ID、取得日
- 同梱のファイル名と、各ファイルの sha256
  - 記入済み: `boundary.def`（文頭のペナルティ。ADR 0093 §4.6）。取得元 `https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/rules/boundary.def`、完全なコミット ID `83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb`、取得日 2026-12-27、sha256 `756608fa8359c9a8c0af5661522412db860939f32833a4cb75ff63219d8dbd14`。`dict-builder/third_party/mozc/` に原文のまま置き、値の一部を加工して `grammar.bin` の連接表に足す
- 加工の内容（dict-builder での加工の有無と内容）
- 配るビルドが L8 入り（`--require-extra`）か素の Mozc（`--no-extra`）か。L8 入りなら、`system.dict` 単体を CC BY-SA 4.0 として表示し、町字マスター（PDL1.0。出典と加工の表示）と Wikipedia（CC BY-SA 4.0）の表示を残す（`NOTICE-mozc.txt` の「L8 を足す場合」、`THIRD_PARTY_NOTICES-mozc.md` の Mozc 辞書の節）。`postal.tsv` を足すなら、郵便番号変換表の表示も残す。素の Mozc なら 3 つとも不要
- L8 入りの場合の町字マスターと Wikipedia ダンプの版・取得日（ADR 0093 §10、§11 Q5 の固定と合わせる）
- Mozc 版で Sudachi・UniDic・NEologd の表示（`SUDACHIDICT-LEGAL.txt`）が要らなくなるか

## 表示の方針（独立レビューの指摘を反映）

- Mozc の LICENSE は `Files: src/data/dictionary*` として IPAdic/ICOT と Okinawa Dictionary の 2 つを示す。`id.def` と `connection_single_column.txt` がどちらに当たるかは読み取れないので、BSD 3 条項（Mozc 本体）を足した 3 つの表示をすべて付ける。
- `boundary.def` は `src/data/rules/` にあり、上の `Files:` の範囲に入らない。当たるのは Mozc 本体の BSD 3 条項だけで、3 つの表示に含まれる。ただし、ファイルの頭の著作権の年は 2010-2021 で、LICENSE（2010-2018）と違う。採用時は両方の年を載せる。
- macOS の「このソフトについて」は `THIRD_PARTY_NOTICES.md` だけを出すので、IPAdic/ICOT・Okinawa・BSD の全文もこのファイルに載せる（SudachiDict の LEGAL と同じ扱い）。
- 原文の名前は「Okinawa Dictionary」「沖縄辞書」。
- Web 由来の語彙: 大規模な語彙は含まれないが、カタカナ語と複合語は Web のデータから集めたものを含む。
