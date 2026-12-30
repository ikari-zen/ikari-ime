# サードパーティーライセンス

このプロジェクトは、以下のサードパーティーソフトウェアを使用しています。

## 辞書データ

### Mozc 辞書（Google。オープンソース版）

- **ライセンス**: IPAdic（NAIST、ICOT Free Software）、Okinawa Dictionary（沖縄辞書。Public Domain Data）、Mozc 本体（BSD 3 条項）の 3 つの表示と、`boundary.def` の頭の BSD 3 条項の表示。全文は下のとおり
- **説明**: Google の日本語入力 Mozc のオープンソース版の辞書（`dictionary00.txt` 〜 `dictionary09.txt`）、連接表（`connection_single_column.txt`）、品詞の定義（`id.def`）、文節の境界の規則（`boundary.def`）。0.1.0 の配布物の `system.dict` と `grammar.bin` の元データです（ADR 0093）。配布元の `src/data/dictionary_oss/README.txt` によると、語彙は基本的に IPAdic と同じで、そのほか Google が手で足した形容詞・動詞、固有名詞を補う Okinawa Dictionary（沖縄辞書）、カタカナ語（Web のデータの処理で未知語として集めたもの）、複合語（MeCab と IPAdic で Web から集めたもの）を含みます。Google 日本語入力に使われる、Web のコーパスから作った大規模な語彙は含まれず、郵便番号辞書も含まれません。
- **著作権**: Copyright 2010-2018, Google Inc.（Mozc の LICENSE）。`boundary.def` の頭の表示は Copyright 2010-2021, Google Inc.
- **表示の範囲**: Mozc の LICENSE は、`Files: src/data/dictionary*` として、次の 2 つ（IPAdic/ICOT と Okinawa Dictionary の表示）を示しています。辞書の各ファイル（`dictionary*.txt`、`id.def`、`connection_single_column.txt`）のうち、どれがどの条件に当たるかは、LICENSE からは読み取れません。そのため、3 つの表示（IPAdic/ICOT、Okinawa Dictionary、Mozc 本体の BSD 3 条項）をすべて付けます。`boundary.def` は `src/data/rules/` にあってこの範囲の外で、ファイルの頭に BSD 3 条項の表示があります。
- **出典**: https://github.com/google/mozc のコミット `83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb`。使うファイルと sha256 は次のとおり（このコミットのファイルと 2026-12-30 に照合。`boundary.def` の取得日は 2026-12-27）

| ファイル | sha256 |
| --- | --- |
| [`src/data/dictionary_oss/dictionary00.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary00.txt) | `5b81c3daccdb4cd61606d61f136ed1f553df64ffde3f3ebcb586e389fb298f83` |
| [`src/data/dictionary_oss/dictionary01.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary01.txt) | `1cc98c17fb138adacfa380074519923b3509fa6b153eb2bb71ca0889e090c80a` |
| [`src/data/dictionary_oss/dictionary02.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary02.txt) | `5541d559213a80dfd63c81b1e6976f20d5321342103cdb1e3b8aeb727fb4f99f` |
| [`src/data/dictionary_oss/dictionary03.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary03.txt) | `2f40116c3fc09edea0989f2856f556a34d25f1cc239b56e7243e175c30290a8f` |
| [`src/data/dictionary_oss/dictionary04.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary04.txt) | `1b08889c527afc3dad403f89452d1fc60187fed8131eb1101ffadb0ecb82bc9a` |
| [`src/data/dictionary_oss/dictionary05.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary05.txt) | `614b4b8246173e68d80bfaae897dfb4990eac3ee9c8bb2eedc3c1f2a3d681d00` |
| [`src/data/dictionary_oss/dictionary06.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary06.txt) | `f22dd6184e46e49ec302b42746626af3d4e0ecd269b3b96316e57343af777c34` |
| [`src/data/dictionary_oss/dictionary07.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary07.txt) | `d05ecfb3d4e4ae721637dba56ff63057255ebb8e350b0e2996796df9323a5755` |
| [`src/data/dictionary_oss/dictionary08.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary08.txt) | `b5446c22b68efed2f8b070abd8b127d352a74c21398e59ab40dbf5b4f8ae8906` |
| [`src/data/dictionary_oss/dictionary09.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/dictionary09.txt) | `1258bf824c44186917a6501884f336b7c04aad1983e7d7e60573800ef39aa886` |
| [`src/data/dictionary_oss/id.def`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/id.def) | `07a05a268c3783b7e02b36e4aa591555a2dd19a1f3c93891576740761c154f2d` |
| [`src/data/dictionary_oss/connection_single_column.txt`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/connection_single_column.txt) | `07aa59453223ecbff74739b5219da7bfdc6a3691a6f8a13a56fc2d4d509432c5` |
| [`src/data/rules/boundary.def`](https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/rules/boundary.def) | `756608fa8359c9a8c0af5661522412db860939f32833a4cb75ff63219d8dbd14` |

- **加工**（`dict-builder` が行うこと）:
  - 辞書の行の除外: 読みに無い文字を足した・抜いた・替えた表記、読みに無い飾りの記号を含む表記、和語・漢語の途中にハイフンがある表記、読みに数字がある行、誤った読みを直すための行（`SPELLING_CORRECTION`）、辞書の索引に入れられない読みの行。表記の前後の空白は取り、読み・表記・左右の ID が同じ行は最もコストの低いものだけを残す
  - コスト: 月・日・個数（つ）で終わる語で、算用数字の表記が漢数字の表記より安いとき、2 つのコストを入れ替える。ほかの語のコストは Mozc の値のまま。ikari の表記の方針による調整値は、コストとは別の欄に付ける
  - 辞書形（見出し）を、`id.def` の語彙と活用の規則から導いて付ける
  - 連接表は行と列を入れ替え、係助詞以外の助詞と助動詞について、`boundary.def` の `PREFIX` の値の 70% を文頭の行に足す（`SUFFIX` と、ほかの品詞の値は使わない）
  - 品詞表を左右の ID の組ごとに作り、利用者の単語のための活用の規則と品詞の別名を足す
  - 下の町字マスターの町名・住所と、Wikipedia 日本語版由来の外来語を足す（町名と外来語は Mozc に無い語だけ）
  - ikari のバイナリ形式（`system.dict`、`grammar.bin`）に変換する
- **使用方法**: リポジトリには辞書の元データとビルド済み辞書を含めません（`boundary.def` だけは、`dict-builder` が原文のまま持ちます）。ビルド済み配布物では、ビルド済みの `system.dict` と `grammar.bin` をアプリ内に同梱し、そばに `NOTICE.txt` と `licenses/` を置きます（元ファイルは [docs/dist-notices/](docs/dist-notices/NOTICE.txt)）。`system.dict` は Wikipedia 日本語版由来の一覧（`webwords`、CC BY-SA 4.0）の語を含むため、`system.dict` ファイル単体は CC BY-SA 4.0（および Mozc・町字マスターの各表示）に従います。ikari-ime 本体（Apache License 2.0）とは別のファイルで、本体には及びません。

#### IPAdic（mecab-ipadic-2.7.0-20070801）の表示

Mozc の LICENSE から写した原文です（`licenses/IPADIC-NAIST-ICOT.txt` と同じ）。版は Mozc の `src/data/dictionary_oss/README.txt` の記載によります。

```text
Copyright 2000, 2001, 2002, 2003 Nara Institute of Science
and Technology.  All Rights Reserved.

Use, reproduction, and distribution of this software is permitted.
Any copy of this software, whether in its original form or modified,
must include both the above copyright notice and the following
paragraphs.

Nara Institute of Science and Technology (NAIST),
the copyright holders, disclaims all warranties with regard to this
software, including all implied warranties of merchantability and
fitness, in no event shall NAIST be liable for
any special, indirect or consequential damages or any damages
whatsoever resulting from loss of use, data or profits, whether in an
action of contract, negligence or other tortuous action, arising out
of or in connection with the use or performance of this software.

A large portion of the dictionary entries
originate from ICOT Free Software.  The following conditions for ICOT
Free Software applies to the current dictionary as well.

Each User may also freely distribute the Program, whether in its
original form or modified, to any third party or parties, PROVIDED
that the provisions of Section 3 ("NO WARRANTY") will ALWAYS appear
on, or be attached to, the Program, which is distributed substantially
in the same form as set out herein and that such intended
distribution, if actually made, will neither violate or otherwise
contravene any of the laws and regulations of the countries having
jurisdiction over the User or the intended distribution itself.

NO WARRANTY

The program was produced on an experimental basis in the course of the
research and development conducted during the project and is provided
to users as so produced on an experimental basis.  Accordingly, the
program is provided without any warranty whatsoever, whether express,
implied, statutory or otherwise.  The term "warranty" used herein
includes, but is not limited to, any warranty of the quality,
performance, merchantability and fitness for a particular purpose of
the program and the nonexistence of any infringement or violation of
any right of any third party.

Each user of the program will agree and understand, and be deemed to
have agreed and understood, that there is no warranty whatsoever for
the program and, accordingly, the entire risk arising from or
otherwise connected with the program is assumed by the user.

Therefore, neither ICOT, the copyright holder, or any other
organization that participated in or was otherwise related to the
development of the program and their respective officials, directors,
officers and other employees shall be held liable for any and all
damages, including, without limitation, general, special, incidental
and consequential damages, arising out of or otherwise in connection
with the use or inability to use the program or any product, material
or result produced or otherwise obtained by using the program,
regardless of whether they have been advised of, or otherwise had
knowledge of, the possibility of such damages at any time during the
project or thereafter.  Each user will be deemed to have agreed to the
foregoing by his or her commencement of use of the program.  The term
"use" as used herein includes, but is not limited to, the use,
modification, copying and distribution of the program and the
production of secondary products from the program.

In the case where the program, whether in its original form or
modified, was distributed or delivered to or received by a user from
any person, organization or entity other than ICOT, unless it makes or
grants independently of ICOT any specific warranty to the user in
writing, such person, organization or entity, will also be exempted
from and not be held liable to the user for any such damages as noted
above as far as the program is concerned.
```

#### Okinawa Dictionary（沖縄辞書）の表示

Mozc の LICENSE から写した原文です（`licenses/OKINAWA-DICT.txt` と同じ）。出典は http://sourceforge.jp/projects/o-dic/ （Mozc の `src/data/dictionary_oss/README.txt` の記載）。

```text
Public Domain Dataです。使用・変更・配布に関しては一切の制限をつけません。
商品などに組み込むことも自由に行なってください。すでにいくつかの辞書には沖縄辞書が採用されています。
勝手ながら、沖縄辞書に寄贈された辞書も in the Public Domain' 扱いとさせていただきます。
```

#### Mozc（BSD 3 条項）の表示

Mozc の LICENSE から写した原文です（`licenses/MOZC-BSD-3-CLAUSE.txt` と同じ）。

```text
Copyright 2010-2018, Google Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

  * Redistributions of source code must retain the above copyright
    notice, this list of conditions and the following disclaimer.
  * Redistributions in binary form must reproduce the above
    copyright notice, this list of conditions and the following disclaimer
    in the documentation and/or other materials provided with the
    distribution.
  * Neither the name of Google Inc. nor the names of its
    contributors may be used to endorse or promote products derived from
    this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

`boundary.def` の頭の表示（原文のまま。`licenses/MOZC-BOUNDARY-DEF-BSD-3-CLAUSE.txt` と同じ）:

```text
# Copyright 2010-2021, Google Inc.
# All rights reserved.
#
# Redistribution and use in source and binary forms, with or without
# modification, are permitted provided that the following conditions are
# met:
#
#     * Redistributions of source code must retain the above copyright
# notice, this list of conditions and the following disclaimer.
#     * Redistributions in binary form must reproduce the above
# copyright notice, this list of conditions and the following disclaimer
# in the documentation and/or other materials provided with the
# distribution.
#     * Neither the name of Google Inc. nor the names of its
# contributors may be used to endorse or promote products derived from
# this software without specific prior written permission.
#
# THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
# "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
# LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
# A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
# OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
# SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
# LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
# DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
# THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
# (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
# OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### SudachiDict Full

- **適用の範囲**: 0.1.0 の配布物の辞書は Mozc から作り、SudachiDict の行は入れません。この節は、リポジトリに含むテスト用の小さな辞書（`testdata/sudachi-mini/`）と、手元で Sudachi 版の辞書を作る場合のものです。Sudachi 版の辞書を配布物に入れるときは、`NOTICE.txt` と `licenses/` に SudachiDict の表示を足します
- **ライセンス**: Apache License 2.0
- **著作権**: Copyright (c) 2017-2023 Works Applications Co., Ltd.
- **説明**: 日本語形態素解析器Sudachi用の辞書。このプロジェクトでは、バージョン 20261015 のSmall Lex、Core Lex、NotCore Lex（Full。ADR 0012）を使用しています。
- **出典**: http://sudachi.s3-website-ap-northeast-1.amazonaws.com/sudachidict-raw/
- **使用方法**: リポジトリには元データ（`small_lex.csv`、`core_lex.csv`、`notcore_lex.csv`、`matrix.def`）およびビルド済み辞書を含めません。開発時は `scripts/fetch-data.sh` で `data/raw/sudachi-20261015/` に配置し、`dict-builder` で `grammar.bin` と `system.dict` を生成します。なお Sudachi 版の `system.dict` も Wikipedia 日本語版由来の一覧（`webwords`、CC BY-SA 4.0）を組み込むため、`system.dict` ファイル単体は CC BY-SA 4.0（および SudachiDict・chiVe・ABR の各表示）に従います。

詳細は [testdata/sudachi-mini/README.md](testdata/sudachi-mini/README.md) をご覧ください。

#### SudachiDict に含まれるデータの表示（UniDic、NEologd）

SudachiDict の LEGAL（https://github.com/WorksApplications/SudachiDict/blob/develop/LEGAL 。2026-11-10 に取得）によると、`small_lex.csv` と `matrix.def` は UniDic（BSD-3-Clause。The UniDic Consortium）の一部、`core_lex.csv` と `notcore_lex.csv` は NEologd（Toshinori Sato）の一部を含みます。ikari はこれらのファイルから辞書を作るので、LEGAL の表示を次に写します（原文のまま）。

```text
LEGAL NOTICE INFORMATION
========================

- All the files in this distribution are covered under the Apache License
version 2.0. (see the file LICENSE-2.0.txt)


- src/main/text/small_lex.csv contains a part
  of UniDic (https://unidic.ninjal.ac.jp/).
- src/main/text/matrix.def.zip is a part of UniDic.

Copyright (c) 2011-2013, The UniDic Consortium
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

 * Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.

 * Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the
   distribution.

 * Neither the name of the UniDic Consortium nor the names of its
   contributors may be used to endorse or promote products derived
   from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.


- src/main/text/core_lex.csv and src/main/text/notcore_lex.csv contain
a part of NEologd (https://github.com/neologd/mecab-unidic-neologd).

Copyright (C) 2015-2019 Toshinori Sato (@overlast)

      https://github.com/neologd/mecab-unidic-neologd

    i. 本データは、株式会社はてなが提供するはてなキーワード一覧ファイル
       中の表記、及び、読み仮名の大半を使用している。

       はてなキーワード一覧ファイルの著作権は、株式会社はてなにある。

       はてなキーワード一覧ファイルの使用条件に基づき、また、
       データ使用の許可を頂いたことに対する感謝の意を込めて、
       以下に株式会社はてなおよびはてなキーワードへの参照をURLで示す。

       株式会社はてな : http://hatenacorp.jp/information/outline

       はてなキーワード :
       http://developer.hatena.ne.jp/ja/documents/keyword/misc/catalog

   ii. 本データは、日本郵便株式会社が提供する郵便番号データ中の表記、
       及び、読み仮名を使用している。

       日本郵便株式会社は、郵便番号データに限っては著作権を主張しないと
       述べている。

       日本郵便株式会社の郵便番号データに対する感謝の意を込めて、
       以下に日本郵便株式会社および郵便番号データへの参照をURLで示す。

       日本郵便株式会社 :
         http://www.post.japanpost.jp/about/profile.html

       郵便番号データ :
         http://www.post.japanpost.jp/zipcode/dl/readme.html

  iii. 本データは、スナフキん氏が提供する日本全国駅名一覧中の表記、及び
       読み仮名を使用している。

       日本全国駅名一覧の著作権は、スナフキん氏にある。

       スナフキん氏は 「このデータを利用されるのは自由ですが、その際に
       不利益を被ったりした場合でも、スナフキんは一切責任は負えません
       ことをご承知おき下さい」と述べている。

       スナフキん氏に対する感謝の意を込めて、
       以下に日本全国駅名一覧のコーナーへの参照をURLで示す。

       日本全国駅名一覧のコーナー :
         http://www5a.biglobe.ne.jp/~harako/data/station.htm

   iv. 本データは、工藤拓氏が提供する人名(姓/名)エントリデータ中の、
       漢字表記の姓・名とそれに対応する読み仮名を使用している。

       人名(姓/名)エントリデータは被災者・安否不明者の人名の
       表記揺れ対策として、Mozcの人名辞書を活用できるという
       工藤氏の考えによって提供されている。

       工藤氏に対する感謝の意を込めて、
       以下にデータ本体と経緯が分かる情報への参照をURLで示す。

       人名(姓/名)エントリデータ :
         http://chasen.org/~taku/software/misc/personal_name.zip

       上記データが提供されることになった経緯
         http://togetter.com/li/111529

    v. 本データは、Web上からクロールした大量の文書データから抽出した
       表記とそれに対応する読み仮名のデータを含んでいる。

       抽出した表記とそれに対応する読み仮名の組は、上記の i. から iv.
       の言語資源の組み合わせによって得られる組のみを採録した。

       Web 上に文書データを公開して下さっている皆様に感謝いたします。

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```

### chiVe

- **ライセンス**: Apache License 2.0
- **著作権**: Copyright (c) 2024 Works Applications Co., Ltd. All rights reserved.
- **説明**: Sudachi の単語分割で学習した日本語の単語ベクトル（v1.3 mc90）。話題スコア用の `vectors.bin` の元になる。Sudachi 版の辞書を作るときは、語の頻度順位（ポリシーの `lemma_rank`）にも使う（0.1.0 の Mozc から作る `system.dict` には使わない）
- **出典**: https://sudachi.s3-ap-northeast-1.amazonaws.com/chive/chive-1.3-mc90.tar.gz（`scripts/fetch-data.sh` が取得）
- **使用方法**: リポジトリには `chiVe` 本体およびビルド済みファイルを含めません。`dict-builder` が、辞書にある語のベクトルを選んで `vectors.bin`（語ごとの 300 次元ベクトルを量子化したもの）を生成します。ビルド済み配布物（ADR 0080）では `vectors.bin` を同梱し（`chiVe` 本体は同梱しない）、ソースからビルドする場合は手元のユーザーデータディレクトリ（macOS: `~/Library/Application Support/ikari-ime/dict/`、Windows: `%LOCALAPPDATA%\ikari-ime\dict\`）に配置します

### アドレス・ベース・レジストリ 町字マスター（デジタル庁）

- **ライセンス**: 公共データ利用規約（第1.0版。PDL1.0）。出典の記載と、編集・加工したことおよびその主体の記載が要る
- **出典**: 「アドレス・ベース・レジストリ 町字マスター」（デジタル庁）（https://data.address-br.digital.go.jp/mt_town/mt_town_all.csv.zip ）。取得日 2026-10-25（zip の sha256 `3593307e88b1491cba8dc3b90c224d1c8d4ac54b02bb3532e15ea830ce84d10a`。同じ中身の写しを ikari-ime の Release `abr-mirror-20261025` に置き、ビルドはそこから取る）。利用規約: アドレス・ベース・レジストリの利用規約（デジタル庁。https://www.digital.go.jp/policies/base_registry_address_tos 、最終更新 2026-05-29。PDL1.0 原文: https://www.digital.go.jp/resources/open_data/public_data_license_v1.0 ）
- **加工**: 「アドレス・ベース・レジストリ 町字マスター」（デジタル庁）をもとに ikari-ime が加工して作成した。国が作成した未加工のデータではない。町字マスターの大字・町名（丁目の行の大字・町名を含む。小字と京都の通り名は使わない）の表記と読みから、「大字」「字」の接頭辞の除去、読みの小書きの修正（「チヨウ」→「チョウ」など）、数字・括弧・異体字などを含む表記と、読みが表記に対応しない行の除外、元の辞書（0.1.0 は Mozc）にある語の除外を行い、地名の語彙（読みと表記の組）にして変換辞書に加えている。あわせて、同じ町字マスターの都道府県・郡・市区町村・区の名と大字・町名をつないだ住所の表記と読み（「東京都千代田区千代田」など）も、変換辞書に加えている（ADR 0030）
- **使用方法**: `scripts/fetch-data.sh --only abr` で `data/raw/abr/` に置き、dict-builder の `town` が語彙にして辞書（`system.dict`）に加える。町字マスター本体および元データはリポジトリに含めない。ビルド済み配布物（ADR 0080）ではビルド済みの `system.dict`（CC BY-SA 4.0 等として表示）を同梱する

### アドレス・ベース・レジストリ 町字・郵便番号変換表（デジタル庁。元は日本郵便の郵便番号データ）

- **ライセンス**: 公共データ利用規約（第1.0版。PDL1.0）。出典の記載と、編集・加工したことおよびその主体の記載が要る。変換表のメタデータ（licenseInfo）はアドレス・ベース・レジストリの利用規約（https://www.digital.go.jp/policies/base_registry_address_tos 、PDL1.0）を指し、説明文は郵便番号について日本郵便株式会社の「郵便番号データの説明」（https://www.post.japanpost.jp/service/search/zipcode/download/readme.html ）を参照している。日本郵便の同説明ページには「郵便番号データに限っては日本郵便株式会社は著作権を主張しません。自由に配布していただいて結構です。」と記載されている（2026-11-22 確認。再配布可能と整理し、参考情報・無保証の前提で扱う）
- **出典**: 「アドレス・ベース・レジストリ 町字・郵便番号変換表」（デジタル庁）（カタログ https://dataset.address-br.digital.go.jp/ の項目 `1098a4f61dab4f52997839d04245132a`。取得は https://www.arcgis.com/sharing/rest/content/items/1098a4f61dab4f52997839d04245132a/data ）。取得日 2026-10-23（取得時点の郵便番号データの版 2609、更新日 2026-09-24。配信元のメタデータは随時上書き更新されるため、過去の版番号は後から配信元では追認できない。zip の sha256 `45e96e61840f070e2185ae5a4f01c7b8a169d82fb6e1c71dfd25cc8f0fe4b8f8`。写しの置き場は町字マスターと同じ）。利用規約: アドレス・ベース・レジストリの利用規約（デジタル庁。https://www.digital.go.jp/policies/base_registry_address_tos ）
- **加工**: 「アドレス・ベース・レジストリ 町字・郵便番号変換表」（デジタル庁。元は日本郵便の郵便番号データ）をもとに ikari-ime が加工して作成した。国や日本郵便が作成した未加工のデータではない。変換表の各行を町字マスターと (lg_code, machiaza_id) で結び、大字・町名に畳み（丁目と小字の違いは消える）、上の町字マスターと同じ方法で読みを付け、都道府県つき・郡つき、都道府県や郡を省いた形ごとに住所の表記と読み、郵便番号を並べた表（`postal.tsv`）にしている。廃止された町字の行は使わない。町名に畳めない行（表記に数字を含む町など）は表に入れない（ADR 0032）
- **使用方法**: `scripts/fetch-data.sh --only postal` で `data/raw/abr/` に置き、dict-builder の `town` が `postal.tsv` を作る。変換表本体はリポジトリにも配布物にも含めない。ビルド済み配布物（ADR 0080）ではビルド済みの `postal.tsv` をアプリ内に同梱する

### Wikipedia 日本語版（外来語の語と出現頻度の一覧）

- **ライセンス**: クリエイティブ・コモンズ 表示-継承 4.0 国際（CC BY-SA 4.0）。https://creativecommons.org/licenses/by-sa/4.0/deed.ja
- **出典**: ウィキペディア日本語版（https://ja.wikipedia.org/ ）の執筆者。データベースダンプ jawiki-20261201（pages-articles、page、redirect、page_props、categorylinks、linktarget。https://dumps.wikimedia.org/jawiki/20261201/ ）。各記事の執筆者は、各記事の履歴を参照
- **加工**: ikari-ime が、上のダンプの記事の本文から片仮名の連なりを取り出し、語ごとの出現回数と出現した記事の数を数え、記事の有無とカテゴリから普通名詞と固有名詞（人名・地名・一般）の別を付けた一覧（`webwords-<日付>.tsv`）を作成した。作成では、SudachiDict（20261015）にある片仮名だけの表記と、区分を決められない語を除き、固有名詞の判定の手がかりにも SudachiDict の固有名詞の表記を使った。SudachiDict の行は、一覧にも、Mozc から作る `system.dict` にも写していない。一覧が含むのは、語（表記）、出現回数、記事の数、区分だけである。記事の本文、文、記事の名前、カテゴリの名前は含まない
- **使用方法**: 一覧は ikari-ime の GitHub の Release（0.1.0 は `webwords-20261201`。`webwords-20261201.tsv.xz` の sha256 `76dadd48011aea1a79ff41a11ec256d0629ccb029480ad47de89e25b4f931061`）に、CC BY-SA 4.0 の表示つきで置く。`scripts/fetch-data.sh --only webwords` で `data/raw/webwords/` に置き、dict-builder の `webwords lex` が辞書（`system.dict`）に語を加える。ビルド済み配布物（ADR 0080）では、この一覧を組み込んだビルド済み `system.dict` を同梱し、`system.dict` ファイル単体を CC BY-SA 4.0 として表示する（ikari-ime 本体のコードは Apache-2.0 のまま独立）。Wikipedia の本文は含めない

### emoji-data（iamcal/emoji-data）

- **ライセンス**: MIT License
- **著作権**: Copyright (c) 2013 Cal Henderson
- **説明**: 絵文字の名前（short_names。Slack と同じ名前）と Unicode の対応表。ショートコード（`:eyes:` → 👀）の元になる（ADR 0027）
- **出典**: https://github.com/iamcal/emoji-data のコミット `13ee711e222ea17fe537bfea953c687866f16411` の `emoji.json`（`scripts/fetch-data.sh --only emoji` が取得。画像は取らない。取得日 2026-10-18、sha256 `8736d721991e48c41c57acc46b65e5d32258a45e4bcdebcc6012f420f81e775d`）
- **使用方法**: `data/raw/emoji-data/` に置き、dict-builder が名前と絵文字だけを取り出して `emoji.tsv` を作る。emoji-data 本体は同梱しない。ビルド済み配布物（ADR 0080）ではビルド済みの `emoji.tsv` をアプリ内に同梱する

```
The MIT License (MIT)

Copyright (c) 2013 Cal Henderson

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Rust依存クレート

配るバイナリが静的に含む Rust 依存クレートのライセンスと著作権表示は、macOS 向けを [THIRD_PARTY_LICENSES_RUST.md](THIRD_PARTY_LICENSES_RUST.md)、Windows 向けを [THIRD_PARTY_LICENSES_RUST_WINDOWS.md](THIRD_PARTY_LICENSES_RUST_WINDOWS.md) にまとめてあります。cargo-about で機械的に作った一覧で（`cargo xtask licenses`。設定は [about.toml](about.toml)）、許可しているライセンス（Apache-2.0、MIT、Unicode-3.0）以外が入ると作れません。設定アプリの「ライセンス」画面には、このファイルのあとに続けて出ます。

辞書を作る道具（dict-builder の `webwords` が使う bzip2、regex、sha2 など）、評価、CLI、xtask は、配るバイナリに含まれないので、一覧に入れていません。

## 言語モデルと推論エンジン

### ikari-reranker（macOS 版が同梱する言語モデル。候補の並べ替え専用）

- **適用対象**: `IkariLMCage.xpc/Contents/Resources/models/ikari-reranker-*/` の下のモデルのファイル。この節のライセンス条件はモデルのファイルにのみ適用され、ikari-ime 本体のソフトウェア（Apache License 2.0）には適用されません
- **配布元（公式の置き場）**: https://github.com/ikari-zen/ikari-reranker （Release のアーカイブに `manifest.json`、`README.md`（モデルカード）、`LICENSE.txt`、`NOTICE.txt` を入れ、同じ物を `IkariLMCage.xpc/Contents/Resources/models/` の下にも入れます。公開の状態と 4 ファイルの確定した中身は確認中です）
- **重みのライセンス**: CC BY-SA 4.0（https://creativecommons.org/licenses/by-sa/4.0/ / 日本語: https://creativecommons.org/licenses/by-sa/4.0/deed.ja ）
- **元のモデル（初期値）**: `sbintuitions/modernbert-ja-130m`（MIT License。Copyright (c) 2025 SB Intuitions。全文は同梱の `licenses/MIT-MODERNBERT-JA.txt`、元ファイルは [docs/dist-notices/licenses/MIT-MODERNBERT-JA.txt](docs/dist-notices/licenses/MIT-MODERNBERT-JA.txt)）
- **教師のモデル**: zenz-small（Miwa-Keita 作。zenz の出力で学習した）。重みの出どころとして記します。教師の出力で学んだ重みの扱い（zenz の CC BY-SA 4.0 との関係）は確認中です
- **学習データの出典とそのライセンス条件**: 確認中です（確認でき次第、この表示に反映します）
- **加工**: 学習済みの重みを Core ML の形式に変換したもの（学習の重みのファイルは含みません）
- **推論の C++ の部品**（`ikari-lm-host` に静的に含まれます。固定した版は [reranker-spm/cpp/sources.tsv](reranker-spm/cpp/sources.tsv)）: SentencePiece（Apache-2.0）、abseil-cpp（Apache-2.0）、protobuf の lite（BSD-3-Clause）、darts_clone（BSD）、utf8_range（MIT）、flatbuffers（Core ML の形式。Apache-2.0）（ADR 0089 §13。版を上げるたびに見直す）

## Windows 版（0.2.0）だけが同梱する言語モデルと推論エンジン

次の 2 項目（llama.cpp、zenz）は、現在の macOS の配る物（0.1.0）には**入りません**。zenz は開発用（`lm-zenz`）と Windows 版のものです。macOS 版の表示は上の ikari-reranker の節です。

### llama.cpp

- **ライセンス**: MIT（Copyright (c) 2023-2026 The ggml authors）
- **用途**: 言語モデルの推論。Rust クレート `llama-cpp-2` / `llama-cpp-sys-2`（版は `Cargo.lock` のとおり。MIT or Apache-2.0）経由で、LM 推論用の別プロセス `ikari-lm-host`（ADR 0060 Q4、ADR 0072 §5）にだけ含まれます。変換のエンジン（`IkariEngine.xpc`、`ikari-engine-host.exe`）には入れません（ADR 0072 §5）。macOS 版では開発用のビルド（`lm-zenz`）だけが `IkariLMCage.xpc` 配下で静的リンクします（配る物は入れません）。Windows 版は `ikari-lm-host.exe` が同じフォルダの `llama*.dll`・`ggml*.dll`・`backends\` を読み込みます。いずれもネットワークは使いません
- **リポジトリ**: https://github.com/ggml-org/llama.cpp
- **許諾文（全文。llama-cpp-sys-2 に入っている llama.cpp の `LICENSE`）**:

```text
MIT License

Copyright (c) 2023-2026 The ggml authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### zenz-v3.2 small（モデルファイル単体）

- **適用対象**: Windows 版が同梱するモデルファイル `zenz-v3.2-small-Q5_K_M.gguf`（この節のライセンス条件はこのモデルファイルにのみ適用され、ikari-ime 本体のソフトウェア（Apache License 2.0）には適用されません）
- **作者**: Miwa-Keita（Hugging Face アカウント名。`Keita Miwa` の表記は同一作者の `zenz-v2.5-small` のモデルカードに基づく）
- **ライセンス**: クリエイティブ・コモンズ 表示-継承 4.0 国際（CC BY-SA 4.0。https://creativecommons.org/licenses/by-sa/4.0/ / 日本語: https://creativecommons.org/licenses/by-sa/4.0/deed.ja ）
- **出典**: https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf （確認日: 2026-11-22、commit `ef3e66e3665fe6a19598e6578e9b88a994b647fd`、元ファイル名 `ggml-model-Q5_K_M.gguf`、sha256 `29c223d4c23327b80fd13ebb5ab2555057a46317997d5da391584ffbef0db673`）
- **変更の有無**: 変更なし（配布元のファイルを無改変のまま同梱）
- **無保証**: 本モデルはライセンスに基づき「現状のまま（AS-IS）」で提供され、作者および配布者による保証はありません（CC BY-SA 4.0 Section 5）。
- **用途・同梱方針**: 候補の再ランキング。リポジトリには含めません。Windows 版（0.2.0）では無改変のままアプリ内の同梱場所（そばに `NOTICE.txt` を配置）に同梱する方針です。macOS 版の配る物には入りません。
- **注記**: 配布元のモデルページには元になったモデルおよび学習データの記載がありません（参考として、同一作者の `zenz-v2.5-small` では元モデルに `ku-nlp/gpt2-small-japanese-char`（CC BY-SA 4.0）が明記されています）。

### kanakanji-edge

- **ライセンス**: 重みは Apache-2.0、語彙は ku-nlp の CC BY-SA 4.0（`eval/reports/phase1-lm-compare.md` の記載による）
- **用途**: 比較実験用の代替 LM（`model_kind = kanakanji-edge`）。既定では使わず、バンドルにも含めない

## 推論に静的に入る C++ の部品（ikari-reranker。macOS 版の `ikari-lm-host`）

ikari-reranker の推論（`reranker-spm`。ADR 0089）は、本家 SentencePiece と、その依存を静的にビルドして `ikari-lm-host` に入れます。取得元と版（tag）、コミット、archive の sha256 は [reranker-spm/cpp/sources.tsv](reranker-spm/cpp/sources.tsv) に固定しています。下の著作権表示と許諾文は、その固定版の `LICENSE` と、ソースの先頭の表示から写したものです（原文は `licenses/CPP-*.txt`。元ファイルは [docs/dist-notices/licenses/](docs/dist-notices/NOTICE.txt)）。版を上げるたびに見直します。

| 部品 | 版 | ライセンス | 著作権（ソースの表示） | 実行ファイルに入るか |
| --- | --- | --- | --- | --- |
| SentencePiece | v0.2.3 | Apache-2.0 | Copyright 2018 Google Inc. | 入る |
| abseil-cpp | 20260817.0 | Apache-2.0 | Copyright 2017 The Abseil Authors | 入る（SentencePiece と protobuf-lite が使う分） |
| protobuf（protobuf-lite） | v36.2 | BSD-3-Clause | Copyright 2008 Google Inc. | 入る（`protoc` と完全版は入れない） |
| utf8_range（protobuf の third_party） | protobuf v36.2 に同梱 | MIT | Copyright (c) 2019 Yibo Cai | 入る（protobuf-lite が使う） |
| darts_clone（SentencePiece の third_party） | SentencePiece v0.2.3 に同梱 | BSD-3-Clause | Copyright (c) 2008-2011, Susumu Yata | 入る（ヘッダだけの部品。正規化と unigram が使う） |
| libsais（SentencePiece の third_party） | SentencePiece v0.2.3 に同梱 | Apache-2.0 | （載せない） | 入らない見込み: 学習用ライブラリ（`sentencepiece_train`）にだけ入り、推論は `sentencepiece-static` だけをつなぐ |
| rapidhash（SentencePiece の third_party） | SentencePiece v0.2.3 に同梱 | BSD-2-Clause | （載せない） | 入らない見込み: v0.2.3 の `src/` からも CMake からも使われない |
| flatbuffers | v25.12.19-2026-02-06-03fffb2 | Apache-2.0 | （載せない） | 入らない見込み: ビルドの依存として取得するが、SentencePiece v0.2.3 の `src/` は参照しない |

「入らない見込み」の 3 件は、ソースと CMake の読みによる推測で、完成した `ikari-lm-host` のシンボルでの確認は済んでいません（確認までは載せない扱いとし、確認の結果で増減します）。

### SentencePiece（Apache License 2.0）

- **著作権**: Copyright 2018 Google Inc.
- **許諾文**: Apache License 2.0 の全文は `licenses/CPP-SENTENCEPIECE-APACHE-2.0.txt`（固定版の `LICENSE`。[LICENSE](LICENSE) と同じ条文）。固定版に `NOTICE` ファイルはありません
- **リポジトリ**: https://github.com/google/sentencepiece

### abseil-cpp（Apache License 2.0）

- **著作権**: Copyright 2017 The Abseil Authors
- **許諾文**: Apache License 2.0 の全文は `licenses/CPP-ABSEIL-APACHE-2.0.txt`（固定版の `LICENSE`）。固定版に `NOTICE` ファイルはありません
- **リポジトリ**: https://github.com/abseil/abseil-cpp

### protobuf（BSD-3-Clause）

- **リポジトリ**: https://github.com/protocolbuffers/protobuf
- **許諾文（固定版の `LICENSE`。全文は `licenses/CPP-PROTOBUF-BSD-3-CLAUSE.txt`）**:

```text
Copyright 2008 Google Inc.  All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
    * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Code generated by the Protocol Buffer compiler is owned by the owner
of the input file used when generating it.  This code is not
standalone and requires a support library to be linked with it.  This
support library is itself covered by the above license.
```

### utf8_range（MIT License）

- **入手元**: protobuf の `third_party/utf8_range`（固定版に同梱）
- **許諾文（固定版の `LICENSE`。全文は `licenses/CPP-UTF8-RANGE-MIT.txt`）**:

```text
MIT License

Copyright (c) 2019 Yibo Cai
Copyright 2022 Google LLC

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### darts_clone（BSD-3-Clause）

- **入手元**: SentencePiece の `third_party/darts_clone`（固定版に同梱）
- **許諾文（固定版の `LICENSE`。全文は `licenses/CPP-DARTS-CLONE-BSD-3-Clause.txt`）**: 次のとおり。条文の 3 つめの条件に `<ORGANIZATION>` の語が残っているが、原文のまま写す

```text
Copyright (c) 2008-2011, Susumu Yata
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

- Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer. 
- Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution. 
- Neither the name of the <ORGANIZATION> nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Swift 依存パッケージ（macOS の殻とエンジンのサービス）

### swift-protobuf

- **ライセンス**: Apache License 2.0
- **バージョン**: 1.39.0（`macos/Package.resolved`）
- **著作権**: Apple Inc. and the Swift Project authors
- **許諾文**: Apache License 2.0 の全文は [THIRD_PARTY_LICENSES_RUST.md](THIRD_PARTY_LICENSES_RUST.md) の Apache-2.0 の項（同じ条文）と [LICENSE](LICENSE) にある
- **用途**: 殻とエンジンの間のメッセージ（protobuf）の符号化
- **リポジトリ**: https://github.com/apple/swift-protobuf

## .NET の依存パッケージ（Windows の候補窓 `ikari-candidate.exe`）

候補窓の画面（`windows/candidate-ui`。ADR 0062）は、パッケージなし・自己完結で発行するので、.NET の実行時と Windows App SDK の実行時のファイルを exe と一緒に配ります。版は `windows/candidate-ui/IkariCandidate.csproj` と `windows/candidate-ui/packages.lock.json`（間接の依存を含む）で固定しています。ライセンスは各パッケージの nuspec の記載（2026-11-16 に確かめた）です。

| パッケージ | 版 | ライセンス | 著作権 | 配るか |
| --- | --- | --- | --- | --- |
| Microsoft.WindowsAppSDK（と、その下の Microsoft.WindowsAppSDK.*） | 2.6.5 | Microsoft Software License Terms（Microsoft Windows App SDK。パッケージの `license.txt`） | Microsoft Corporation | 配る（自己完結） |
| Microsoft.Web.WebView2（Windows App SDK の間接の依存） | 1.0.3719.77 | Microsoft のライセンス（パッケージの `LICENSE.txt`） | Microsoft Corporation | 配る物に入るかは、発行の結果で確かめる（候補窓は WebView2 を使わない） |
| .NET の実行時（Microsoft.NETCore.App、Microsoft.WindowsDesktop.App の runtime pack） | SDK の版に従う（`windows/candidate-ui/global.json`） | MIT | .NET Foundation and Contributors | 配る（自己完結） |
| System.Numerics.Tensors（間接の依存） | 9.0.0 | MIT | .NET Foundation and Contributors | 配る物に入るかは、発行の結果で確かめる |
| Google.Protobuf | 3.36.2 | BSD-3-Clause | Copyright 2015, Google Inc. | 配る |
| Grpc.Tools | 2.85.0 | Apache-2.0 | Copyright 2018 The gRPC Authors | 配らない（ビルドのときに `.proto` から C# の型を作るだけ） |
| Microsoft.Windows.SDK.BuildTools（間接の依存） | 10.0.26100.4654 | Windows SDK のライセンス | Microsoft Corporation | 配らない（ビルドの道具） |

- Microsoft のライセンスの条文は、配るときに exe と一緒に置きます（配布の形を決める W5 / #99 で、置き場所と、再配布の条件を確かめる）。
- 依存の更新は Dependabot（`.github/dependabot.yml` の `nuget`）が知らせます。版を上げたら、Windows で `dotnet restore` を流してロックのファイルを更新し、この表を直します。

## ライセンス表示義務

ikari-ime のコードは Apache License 2.0 です（[LICENSE](LICENSE)、[NOTICE](NOTICE)）。辞書、モデル、地名のデータはこのリポジトリに含めません。
ビルド済み配布物（ADR 0080）では、ビルド済み辞書とモデルをアプリ内に同梱し、データのそばに `NOTICE.txt` と `licenses/`（元ファイルは [docs/dist-notices/](docs/dist-notices/NOTICE.txt)）を置くほか、このファイルをアプリに含めます。macOS 版（0.1.0）が同梱する言語モデルは ikari-reranker だけです（zenz は同梱しません）。`system.dict` と ikari-reranker の重みにかかる CC BY-SA 4.0 は各データファイル単体への適用であり、ikari-ime 本体（Apache-2.0）には及びません。
自分で学習したアダプタなどを他人に配るときは、元のモデルと学習データの条件を確かめて、その条件に従ってください（zenz のモデルページには、元になったモデルと学習データのライセンスの記載がありません）。

## ライセンス確認

Rust 依存の一覧は、[Cargo.lock](Cargo.lock) が変わったあとに `cargo xtask licenses` で作り直します（cargo-about が要る: `cargo install cargo-about --locked --features cli`）。最新かどうかは `cargo xtask licenses --check` で確かめられ、`scripts/check.sh` も流します（cargo-about がなければ飛ばして警告します）。
