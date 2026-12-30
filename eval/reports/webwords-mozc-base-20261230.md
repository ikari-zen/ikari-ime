# 外来語の一覧を Mozc 基準にする（ADR 0055「Mozc 基準」。2026-12-30）

状態: **作り直しまで完了（2026-12-31）。** jawiki-20261201 のダンプを外付け SSD に取り、Mozc 基準の一覧を 3 通り作って測った。
採用案は「F1 は Mozc、F4c（固有名詞の目印）には Sudachi も使う」（下の案 F。`--known mozc --sudachi-markers`）。ユーザーの確認待ち。
「推測」と書いたものは測っていない。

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

## Mozc 基準で作り直した結果（2026-12-31。jawiki-20261201、同じダンプ）

再現の確認: 記事数 1,457,784、pages-articles の sha256 の束、読んだ表記 431,560 が、配布中の一覧のレポートと同じ。収集の出力は同じダンプなので、F1 の照合元だけが違う。
置き場: ダンプ `/Volumes/satechi/ikari-webwords-20261201`（残してある）、出力 `/Volumes/satechi/ikari-webwords-20261201-out-mozc`（collected、案ごとの一覧とレポート）。

3 つの案（どれも F2・F3・F4b・カテゴリの規則表は同じ。classify は 15 秒、collect は約 35 分）:

| 案 | F1 の照合元 | F4c の照合元 | 一覧の行 | common | 既知（行 0） | 迷う: 記事なし・目印あり |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| S（配布中） | Sudachi + ABR | Sudachi | 196,097 | 178,393 | 184,382 | 20,352 |
| M（素直な Mozc 基準） | Mozc + ABR | Mozc | 240,457 | 214,113 | 141,717 | 11,176 |
| V2 | Mozc + ABR | Mozc + Sudachi の部品 | 219,554 | 192,xxx | 141,717 | 32,079 |
| **F（採用案）** | Mozc + ABR | Mozc + Sudachi の部品 + Sudachi で固有名詞だけの表記そのもの | **177,247** | **150,903** | 141,717 | 74,386 |

（V2 の common は 192,666 + カテゴリ 544 + ... の見積りではなく、一覧の行数 219,554 から固有名詞 3 区分 26,344 を引いた 193,210。）
固有名詞の区分（M 11,343 / 5,623 / 9,378）は 3 案で同じ。

- **案 M の問題（測った）**: S と比べた差は、両方 162,967、M だけ 77,490、S だけ 33,130。区分が変わった語は 0。M だけの common 63,129 語のうち
  **48,386（77%）は Sudachi が固有名詞だけの表記として持つ語**（Mozc は固有名詞の多くを `名詞,一般` に入れていて、F1 でも F4c でも止まらない）。
  Sudachi の固有名詞ではない既知語で Mozc にないものは 4,076、どちらにもないものは 10,667。無作為の 40 語を見ると、約 3/4 が外国の人名・地名・団体名に見えた（目視。名前は載せない）。
- **案 V2**: F4c に Sudachi の部品を足すだけでは足りなかった。新しい common の無作為 40 語を見ても、約 3/4 は名前に見える。語そのものが Sudachi の固有名詞である語（上の 48,386）は部品の判定に当たらない。
- **案 F**: 記事のない語で、表記そのものが Sudachi の固有名詞だけの語も目印にする（`classify.rs` の `has_proper_marker` の 1 行。`--proper-lex` を渡したときだけ効く。渡さなければ、その語は F1 で先に落ちるので今までと同じ）。
  S と比べて、両方 158,952、F だけ 18,295（うち common の新しい語 3,934）、S だけ 37,145（Mozc にある 32,124 と、Mozc 側の固有名詞の部品で迷うに回った約 5,000）。
  F だけの common 3,934 語の無作為 40 語は、普通の語（片仮名の一般語、外国語の一般名詞）が大半で、名前に見えるものは 1/4 ほど。
- 抜き取り 30 語（F の common、df 5〜6。`webwords-update.md` §4 の 2 の形）: 約 6 割（30 語中 17〜19）が、人名・地名・作品名・商品名・団体名に見えた。
  これは ADR 0055 §0.1 が許容した「普通名詞として入る固有名詞は約 6 割」と同じ水準。Mozc 基準にして悪くなった点は、案 F では見えない（案 M は悪い）。目視で、人が確認していない。

### 辞書と評価（LM なし・学習なし。Mozc 83e3c2bc、`--require-extra`）

辞書の行数: (c) `--no-webwords` 1,588,857、(a) 配布中の一覧 1,641,697、M 1,673,690、V2 1,663,921、**F 1,640,269**。

全 44 セット（3,469 件）と AJIMEE 200 件、`--ranker full`、1 位の増減（(c) に対して）:

| 案 | 全セット | AJIMEE |
| --- | --- | --- |
| (a) 配布中 | +0 / -0 | 105（(c) も 105） |
| M | +0 / -0 | 105 |
| V2 | +0 / -0 | 105 |
| F | +0 / -0 | 105 |

どの案も、1 位の悪化は 0。外来語のセット（34 件）は元から全部 1 位なので、差が出ない。そこで、**評価セットの外に作業用のセットを 3 つ作って**測った（scratchpad。eval/sets には足していない）:

- **効き（eff）**: 一覧の common（df 20 以上）から無作為の 1,500 語。読みは表記の平仮名、期待は片仮名の表記。(c) で 1 位のもの / 各案で 1 位のもの:
  - F の語（`eff-f`）: (c) 931、(a) 1,124（+193/-0）、F 1,138（+207/-0）。
  - M だけの語（`eff-mozc-only`。M の common で S にないもの。その 77% が名前）: (c) 466、M 882（+417/-1）、F 481（+21/-6）。F は名前を足さないので効きも小さい。
  - V2 の語（`eff-v2`）: (c) 403、M 818、V2 818、F 424（+34/-13）。
  - 数字の見方: M の効きが大きいのは、足した語の 77% が名前で、片仮名の名前を平仮名で打つと 1 位に出る、というだけのこと。それが利用者に要るかは別（ADR 0055 の方針は固有名詞を普通名詞として入れない）。
- **害（harm）**: Mozc の普通名詞（漢字つき、読み 4 文字以上）8 万 1,665 のうち無作為の 4,000 読み。期待は Mozc の最安の行。(c)(a)(M)(V2)(F) すべて 3,535 で、1 位の増減 0。同じ読みの既存語への影響は見えない。
- 足した語どうしが ID・コストでぶつかる影響は、この測定では見えない（LM あり、左文脈ありは測っていない）。

## 結論と、ユーザーに聞くこと

1. **案 F を採りたい（推奨）。** 理由: M は 77% が名前の語を common で足してしまう（測った）。F は規則を 1 つ足すだけで、それを避け、Sudachi 基準の配布中の一覧とほぼ同じ大きさ・同じ評価結果になる（辞書の行数は -1,428、1 位の増減 0）。
   Mozc にあって Sudachi にない語は一覧から落ち、Sudachi にあって Mozc にない一般語 3,934 語が足される。差は小さい。
   **案 F は判定規則の変更（F4c に「語そのものが固有名詞だけ」を足す）なので、ユーザーの確認が要る**（ADR 0055 §13）。
2. 配布の一覧を差し替えるなら、`cargo xtask webwords build --dump 20261201 --work <ダンプ> --out <出力> --known mozc --mozc-raw <Mozc の元データ> --sudachi-markers` を流し、Release に置いて固定を書き換える（docs/webwords-update.md の手順。公開は別途ユーザーの了解）。
   差し替えるまでは、今の配布中の一覧のまま Mozc 版のビルドで足す形でも、評価の結果は同じ。
3. 一覧のヘッダの `sudachi=` の欄は、Mozc 基準では `mozc-<元データのディレクトリ名>` になる。欄の名前を変えるかは未決。
4. 注意: `xtask webwords build` は最後に `xz` を呼ぶが、この環境では PATH に無く、一覧とレポートの書き出しのあとに失敗した（一覧は有効）。案 F の一覧を `build` だけで通して作ったことはない（収集のあと classify を直接流した。`--sudachi-markers` の引数の組み立ては単体テストの外）。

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

追記（2026-12-31）の再現: ダンプは `cargo xtask webwords fetch --dump 20261201 --work <空のディレクトリ>`、`build --known mozc --mozc-raw $M [--sudachi-markers]`（collect が約 35 分、classify は 15 秒）。
案 F は collect の出力に対して `ikari-dict-builder webwords classify ... --lex <mozc_known_lex.csv> --lex <town_lex.csv> --proper-lex <Sudachi の small・core・notcore>` を流したもの。辞書は一覧を `data/raw/webwords/webwords.tsv` に置いた作業用の data（`raw` の他の項目は元の data/raw へのリンク）で作る。
