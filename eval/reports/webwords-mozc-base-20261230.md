# 外来語の一覧を Mozc 基準にする（ADR 0055「Mozc 基準」。2026-12-30）

状態: **途中。コードと「今の一覧のまま Mozc 版に足したときの測定」までできた。Mozc 基準で一覧を作り直す（collect と classify）ことは、
jawiki のダンプが手元になく、取得が要るので止めている**（下の「止めた所」）。数字のうち「推測」と書いたものは測っていない。

## 決めたこと（ユーザー、2026-12-30）

外来語は「Mozc にないものを足す」形にする。0.1.0 の辞書は Mozc 版（`cargo xtask dict --source mozc --require-extra`）。

## 分かったこと

1. **Mozc 版のビルドは、もう「Mozc にあるか」で足し引きしている。** `mozc-extra`（`dict-builder/src/mozc/extra.rs`）が Mozc の行を Sudachi の lex の形に
   書き出し、`webwords lex` に渡す。F1（辞書にある）、F5（既知の普通名詞の連なり）、左右 ID の数え方は、すべて Mozc 基準で動いている。
2. **ずれるのは分類（`webwords classify`）の側だけ。** 配っている一覧（`data/raw/webwords/webwords.tsv`、jawiki-20261201、196,097 行）は、classify が
   Sudachi・ABR を基準に F1 を当てて「既知」を捨てたあとのもの。Sudachi にあって Mozc にない語は、捨てられたまま一覧に無い。
   一覧の中にある Mozc と重なる語は、lex の F1 で落ちる（下の表）。
3. 配っている一覧には、F1 で捨てた語（184,382 表記）も、収集の一覧（collect の出力）も残っていない。作り直すには jawiki のダンプ
   （pages-articles と SQL 5 つ。数十 GB）を取り直す必要がある（`cargo xtask webwords fetch`）。手元には無い（`data/raw/` は webwords.tsv だけ。
   ほかの場所も探したが無い）。

## 直した所（コード）

- `ikari-dict-builder mozc-known-lex --mozc-raw DIR --out FILE` を足した。Mozc の全行を Sudachi の lex.csv の形で書き出す（`mozc/extra.rs` の `write_mozc_known_lex`。
  `mozc-extra` が内部で作っているものと同じ中身）。classify の `--lex` に渡すと、F1 と F4c の照合元が Mozc になる。classify と lex 本体は変えていない。
- `cargo xtask webwords build --known sudachi|mozc [--mozc-raw DIR]` を足した。既定は sudachi（今までと同じ）。mozc のときは上の書き出しを出力先に作り、
  Sudachi の lex の代わりに渡す（ABR の町名の lex があれば足す）。一覧のヘッダの `sudachi=` の欄には `mozc-<元データのディレクトリ名>` を書く
  （欄の名前は契約なので変えていない。値の形が違うだけ）。`measure` は今までどおり sudachi 基準で呼ぶ（引数は変えていない）。
- テスト: `dict-builder/tests/mozc_extra.rs` に書き出しの形、`xtask` に引数の解釈を足した。

## Mozc の品詞 ID と、規則が Sudachi の品詞に頼る所

| 項目 | 結果 |
| --- | --- |
| 左右 ID の数え方（ADR 0055 §4） | **そのまま使える。** 品詞の名前で組を数えるので、Mozc でも common は 1851/1851（id.def の `名詞,一般`）、proper.general 1920、proper.person 1921、proper.place 1924（id.def の `固有名詞,一般` / `人名,一般` / `地域,一般`）。何も直していない。固有名詞の区分は、今は既定で出さない（段 1）ので、使うのは common だけ |
| F1 | 使える。Mozc の語を表記でそろえる。カタカナだけの表記は、Sudachi 490,180 に対して Mozc 210,697（共通 106,675。Mozc だけ 104,022、Sudachi だけ 383,505）。Sudachi だけの 383,505 のうち、固有名詞だけの表記が 358,950、そうでないものが 24,555 |
| F4c（固有名詞だけの表記に分けられる = 目印） | **弱くなる。** 「固有名詞の行だけがある表記」が、Sudachi 433,923 に対して Mozc 16,737 しかない。Mozc の辞書は固有名詞の多くを `名詞,一般` に入れるため。目印に当たる語が減り、記事のない固有名詞の連なり（ジョンスミス など）が、目印を通り抜けて common になる恐れがある。規則は変えていない。影響の大きさは、ダンプを取り直して classify を流さないと測れない |
| F5（既知の普通名詞の連なり。lex 側） | 部品の集合が Sudachi 52,778 に対して Mozc 190,392 と大きい（Mozc の `名詞,一般` に固有名詞が混ざるため）。部品が多いほど「連なり」として落とす語が増える。**今の Mozc 版のビルドで既に動いている**（下の表の F5 の件数）。害は「足さない」側に倒れる |
| F4b | Sudachi に依存しない（本文の手がかり）ので変わらない |

## 数字（今の一覧のまま、Mozc 83e3c2bc に足す。測った）

一覧 196,097 行（common 178,393、proper.general 10,312、proper.place 4,574、proper.person 2,818）。`webwords lex`（df の下限 5、F5 あり）:

| 基準 | 辞書にある（F1） | 形（F2） | 連なり（F5） | 出力 common |
| --- | ---: | ---: | ---: | ---: |
| Sudachi + ABR（Sudachi 版が今足している） | 0 | 39 | 100,731 | 77,623 |
| **Mozc（今の Mozc 版）** | **32,124** | 31 | 105,165 | **52,861** |

- 行 0 の件数（一覧の語のうち、Mozc に同じ表記がある）は 32,124（common 26,403、proper.general 4,210、proper.place 795、proper.person 716）。
  この分は今でも lex で落ちるので、重複して入ってはいない（`add_rows` の同じ読み・表記の重複落としも別にある）。
- Mozc 版の辞書に実際に入った外来語の行は 52,840（辞書の行数 1,588,857 → 1,641,697。fidelity の規則で 21 行落ちる）。
- **Mozc 基準にすると増える側（Sudachi にあって Mozc にない語）の上限**（推測の上限。測ったのは仮の一覧での通り方まで）:
  Sudachi の固有名詞だけではない表記で Mozc にないものは 24,555 語。これに df=10 の common の行を仮に付けて lex を流すと、形（F2）で 546、
  F5 で 11,838 が落ち、**最大 12,171 行**が残る。実際に足されるのは、このうち jawiki の df が 5 以上で、記事なしか普通名詞のカテゴリの語だけなので、これより少ない。
  Sudachi の固有名詞だけの 358,950 語は、固有名詞の区分が既定で無効なので足さない（段 2 は未着手）。
  **「Sudachi 基準にだけある語」「Mozc 基準にだけある語」の実数と、区分ごとの件数は、classify を流さないと出ない（未測定）。**

## 評価（LM なし・学習なし。`eval/scripts/snapshot.sh`、`--ranker full`・cost、`IKARI_DICT_DIR` に各辞書）

条件: Mozc 83e3c2bc、ABR・絵文字・郵便番号つき（`--require-extra`）。辞書 3 つ: (a) 今の一覧で足す（Mozc 版の通常）、(b) `--no-extra`、(c) `--no-webwords`（町名・連なりは足す）。
44 の `*-full` セットの全ケース（約 2,800 件。`snapshot.sh` が流すもの）で、1 位の増減:

| 比べ方 | 1 位の増 | 1 位の減 |
| --- | ---: | ---: |
| (c) → (a): 外来語を足すと | 0 | **0** |
| (b) → (c): 町名・連なりを足すと（参考） | +20（address-chain） | 0 |

- AJIMEE 200 件（LM なし）: (c) 105、(a) 105。同じ。
- 外来語のセット（`eval/sets/webwords.tsv`、34 件）: (a)(b)(c) のどれでも 34/34。**ばーじょにんぐ は Mozc の辞書に元からあり、このセットでは外来語を足す効果が見えない**
  （Sudachi 版では 32 位 → 1 位だった。ADR 0055 §0.1）。つまり、評価で見える範囲では、外来語の一覧は Mozc 版で「害なし、効きも測れない」。
  足した語が効くかどうかは、ばーじょにんぐ のような Mozc にない語を集めた新しいセットが要る（`eval/sets` は触っていない）。
- 比べる相手のうち「Mozc 基準で作り直した一覧」は、ダンプがないので**未測定**。

## 止めた所（ユーザーに聞くこと）

Mozc 基準の一覧を作るには、jawiki-20261201 のダンプを取り直す。pages-articles（分割、数 GB〜数十 GB）と SQL 5 つ。`cargo xtask webwords fetch --dump 20261201 --work <空のディレクトリ>`
のあと `build --known mozc --mozc-raw <Mozc の元データ>`。取得が終われば、数時間見込み（collect が長い）。**ネットワーク取得なので、やってよいか確認が要る。**
作業用のディレクトリは `data/` と `~/Library/Application Support/ikari-ime/` の外に置く（空きは今 57GB）。

作り直したときの測り方（同じ条件で）: 行 0 の件数と区分ごとの件数、Sudachi 基準の一覧との差（Sudachi だけ・Mozc だけ・共通）、`--require-extra` の辞書の snapshot（1 位の悪化 0）、
抜き取り 30 語（`webwords-update.md` §4 の 2。Mozc では F4c が弱いので、固有名詞が混ざっていないかを特に見る）。

## 配布の通知文の書き換え案（`docs/dist-notices/NOTICE.txt`。別ブランチ docs/0.1.0-mozc-notices で直す）

4) の「加工」の行を、基準の言い方まで書く形にする案:

> 加工: ikari-ime がダンプの記事本文から片仮名の連なりと出現回数・記事数・品詞区分のみを抽出し、Mozc の辞書に同じ表記があるものを除いた
> （記事本文・文・記事名・カテゴリ名は含みません）

今の一覧（Sudachi 基準）のまま配るなら「Sudachi の辞書」と書く。Mozc 基準の一覧に差し替えるまでは、書く文面と一覧の基準をそろえること。
冒頭の `system.dict` の説明で Sudachi を組み込み元の 1) に挙げているのは、Mozc 版では Mozc（BSD 3 条項と Mozc の辞書の表示）に直す必要がある。これは別ブランチの範囲。

## 再現

```sh
cargo build --release -p ikari-dict-builder
M=<Mozc 83e3c2bc の元データ>   # 例: susanoo の .cache/mozc-dict/raw-83e3c2bc（読むだけ）
mkdir -p $W/dataA/build && ln -s <リポジトリの data>/raw $W/dataA/raw   # raw は読むだけ。build は作業用
cargo xtask dict --source mozc --mozc-raw $M --data $W/dataA --require-extra     # (a)
cargo xtask dict --source mozc --mozc-raw $M --data $W/dataB --no-extra          # (b)
cargo xtask dict --source mozc --mozc-raw $M --data $W/dataC --no-webwords       # (c)
IKARI_DICT_DIR=$W/dataA/build/dict-mozc eval/scripts/snapshot.sh $W/snapA --no-ref   # AJIMEE は --ajimee（リポジトリの data/raw/ajimee が要る）
ikari-dict-builder mozc-known-lex --mozc-raw $M --out $W/mozc_known_lex.csv
ikari-dict-builder webwords lex --list data/raw/webwords/webwords.tsv --lex $W/mozc_known_lex.csv --out $W/o.csv --report $W/r.md
```
