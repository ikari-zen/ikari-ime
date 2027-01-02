# ikari-ime

ikari-ime は、文脈に応じて同音異義語を選び分ける日本語の入力メソッド（IME）です。macOS で動きます。
「ひんし」と打ったとき、前後の文から「瀕死」ではなく「品詞」を選ぶ、といった誤変換を減らすことが目的です。
短く確定しながら書くことを前提にしていて、確定した語が次の変換の手がかりになります。

このリポジトリはソースを公開しています。**ビルド済みのアプリは、まだ配っていません。** 使うには、Mac でソースからビルドしてください。

0.x の版から、未署名のビルド済み配布物を GitHub Releases で配る予定です（最初の公開は 0.1.0 の予定。[ロードマップ](docs/roadmap.md)）。[ADR 0080](docs/adr/0080-bundle-model-and-dictionary.md) と [ADR 0089](docs/adr/0089-ikari-reranker-product-model.md)（zenz の同梱は 0089 で改めた。zenz は開発用だけで、配る物には入りません）に基づき、辞書と、自作の並べ替えモデル `ikari-reranker` を同梱した**通常版**と、通信の部品を持たない**オフライン版**の 2 種を配ります。0.1.0 の通常版は Core ML だけで動く macOS 26 以降向けの 1 つで、macOS 27 向け（Core AI つき）の dmg は 0.1.0 にはありません。次の版で出す予定です（[ADR 0092](docs/adr/0092-macos-dmg-per-os.md) §7）。対象は Apple Silicon の Mac で、macOS 26.0 以上です。0.1.0 の配布物の名前は `ikari-0.1.0-macos-arm64-adhoc.dmg`（通常版、macOS 26 以降向け）、`ikari-0.1.0-macos-arm64-adhoc-offline.dmg`（オフライン版）、`SHA256SUMS`、`SHA256SUMS.minisig` の予定です。dmg のショートカットと案内の形、未署名の警告の越え方は、実機確認待ちのため**未定**です（公開のときに、実機で確認した手順を足します）。

**0.x の間は、設定の形式、学習データ、プロセス間の取り決め（パイプの命令）などを、予告なく壊すことがあります。** 互換を約束するのは 1.0.0 からです。

## 1. ikari とは

名前の**ikari** は「怒り」「錨」「碇」の 3 つの意味を持ちます。このIMEが解く問題そのものが名前になっています。

- **怒り**: 既存の IME の誤変換への怒りが、開発の動機です。「ひんし」と打って「瀕死」ではなく「品詞」を出す、といった問題を解きます。
- **錨**: 確定した語が錨になり、文脈をつなぎ止めて、次の変換を正しい方向へ導きます。
- **ケッジング**: 確定した語を足がかりに次の語へ進む書き方は、錨を前方に下ろして鎖を巻き上げる操船術と同じです。

## 2. 方針の 2 本柱

1. **ユーザーの思考を止めない。** 変換が外れて手戻りが起きると思考が止まります。こまめに確定しながら書けることを優先します。
2. **ユーザーの意図に忠実にする。** 入力していない文字は足しません（補完をしない）。予測変換やサジェストは入れません。読みから漢字や記号に変わる候補は、ユーザーが選ぶ「変換」として出します。入力の結果を変える機能は既定でオフです。

候補は辞書から作ります。言語モデル（LM）は、辞書の候補を並べ替えるためだけに使います。
入力された文字列が起点で、最終的な表記を選ぶのはユーザーです。

## 3. 何ができるか

- **文脈つきの変換**: 直前に確定した語などを手がかりに、同じ読みの候補を並べ替えます。
- **文節の変換**: 最初の Space で読み全体の候補を出します。←/→ と Shift+←/→ で文節を選び、区切りを直せます。
- **再変換**: 確定した文字を、もう一度候補に変え直せます。
- **入力方式**: ローマ字入力と JIS かな入力に対応します。字種の変換（ひらがな、カタカナなど）はキーで行います。
- **英語のモード**: 打鍵をそのままアプリに渡します。英字を入れるときに切り替えます。
- **ユーザー辞書と学習**: 単語を登録できます。学習は、ユーザーの選択を候補の順位づけに使うための支援で、候補を決めるものではありません。
- **設定アプリ「ikari 設定」**: 入力、変換、ユーザー辞書、学習とデータ（エクスポート、インポート、リセット）を管理します。
- **LM による並べ替え**: macOS の配布物では、自作の `ikari-reranker`（[ADR 0089](docs/adr/0089-ikari-reranker-product-model.md)）を使います。ソースから作る構成と Windows では、今は zenz（小型の日本語モデル）を使います（zenz は開発用で、macOS の配布物には入りません）。`--no-lm` で使わない構成にもできます。

機能の一覧（実装済み、一部、予定）は [docs/features.md](docs/features.md) にあります。

## 4. 状態とロードマップ

フェーズ 3a まで完了しています。変換エンジン、macOS 版の入力メソッド、設定アプリが動きます。
英語のモードも入っています。構成の詳細と、いま何が動くかは [docs/architecture.md](docs/architecture.md) の「状態」の行にあります。

文書の入口は [docs/README.md](docs/README.md) です（以下、「ADR」は設計の判断と理由を 1 件ずつ残した記録、`#番号` は GitHub の Issue 番号です）。

今後の計画は [docs/roadmap.md](docs/roadmap.md) に、これまでの検討の経緯（何を試し、何をやめたか）は [docs/history/](docs/history/README.md) にあります。

## 5. インストール（ソースからのビルド）

### 前提

| 必要なもの | 内容 |
| --- | --- |
| macOS | Apple Silicon の Mac（`aarch64-apple-darwin`） |
| Xcode 27 とそのコマンドライン | Swift 6.4（SwiftPM、codesign、xcodebuild を使います）。`xcodebuild` は Xcode 本体に入っているので、コマンドラインツールだけでは足りません |
| Rust | `rustup` で入れます。`aarch64-apple-darwin` 向けに作ります |
| cmake | **既定の構成（`make setup`。LM あり）では必要です**（`brew install cmake`。Homebrew が要ります。llama.cpp をビルドするため）。LM を使わないなら不要です。`make setup-lm-off` を使います |
| ディスク | 約 8〜9GB の空きを用意してください（下の「かかる時間と容量の目安」）。`setup.sh` は空きが 1 GB 未満だと止まりますが、これは最低限の目安で、実際はもっと要ります。辞書の生成物は `data/build/dict/` に作り、前の版を `dict.prev/` に 1 世代残します |
| 通信 | 初回の元データの取得、Cargo と Swift の依存パッケージの取得（SwiftProtobuf は GitHub から）、Homebrew と rustup の導入だけです（IME 本体は通信しません。[プライバシー](#7-プライバシー)） |

#### 確かめた環境と、確かめていないこと

次の環境で、新しいクローンから「ビルドと検証だけ」の手順（下の節）を通しました（2026-11-10）。

- Apple Silicon の Mac、Xcode 27.2、Swift 6.4.2、Rust 1.99.1、cmake 導入済み。通信は 1 回目で成功しました。

次のことは**確かめていません**（未確認）。

- Xcode が古い（27 より前）場合の動き。
- cmake がない状態で LM ありの構成を作ったときのエラーの出方（`scripts/setup.sh` は、cmake がなければ案内を出して止まる作りです）。
- Rust と Homebrew が入っていない Mac で、導入から始める手順。
- Intel の Mac。

#### かかる時間と容量の目安

上の環境（M 系の Mac）での実測です。通信の速さによって変わります。

| 段 | 時間 |
| --- | --- |
| クローン | 約 3 秒 |
| 元データの取得（SudachiDict、chiVe、zenz） | 1 分 13 秒 |
| 辞書のビルド | 36 秒 |
| アプリのビルド（`make build`。初回、`--release`） | 1 分 35 秒 |
| 検証（`scripts/check.sh`） | 1 分 32 秒 |

- **ディスク**: 合計で約 8〜9GB です。このうち `data/` が約 3.7GB（元データ 3.1GB と辞書）で、残りは Rust と Swift のビルドの生成物です。
- **通信量**: chiVe の圧縮ファイルが約 594MB、zenz のモデル（Q5_K_M）が約 74MB です（[ADR 0002](docs/adr/0002-phase1-architecture.md)）。SudachiDict も取ります。

### 署名

macOS の入力メソッドは、署名されたアプリとして入ります。このリポジトリは 2 つの方式を用意しています。

| 方式 | 指定 | 必要なもの |
| --- | --- | --- |
| adhoc | `SIGNING=adhoc`（既定） | 何もいりません。Apple の開発者アカウントは要りません |
| team | `SIGNING=team` | 自分の Apple Development 証明書（キーチェーン）。チーム ID は自分のものを指定します（[自分の名前で作る](#自分の名前で作る)） |

作者個人の証明書とチーム ID は、他の人の Mac では使えません。そのため、team 署名を使うには自分の証明書と ID を指定します。
証明書がなければ adhoc を使ってください。

### ビルドと検証だけ（入れ替えない）

まず動くかを確かめたい人向けです。**アプリを `~/Library/Input Methods` に入れず、`~/Library/Application Support/ikari-ime/`（学習やユーザー辞書の置き場）にも触れません。** ikari を使っている最中の Mac でも流せます。順番に流してください。

```sh
git clone <リポジトリの URL>
cd ikari-ime
scripts/fetch-data.sh --only sudachi --only chive --only reranker   # 1. 元データと ikari-reranker のモデルの取得（通信します）
scripts/build-dict.sh                                           # 2. 辞書のビルド（data/build/dict/）
macos/scripts/build.sh --signing adhoc --release                # 3. アプリのビルド（target/macos/release-adhoc/ikari.app）
scripts/check.sh                                                # 4. 検証（fmt、clippy、テスト、文書のリンク）
```

3 は `make build` でも同じです。4 のあと、`CHECK_EXIT=0` と出れば成功です。3 の LM の子の既定は ikari-reranker（Core ML）だけです。ビルドには SentencePiece の C++ のソースが要り、無ければ `reranker-spm/fetch.sh` が取ります。モデルをアプリの束に入れるには、3 に `--stage-models --data-dir <data のディレクトリ>` を付けます（元は `<data>/raw/models/<ID>/` で、1 の `--only reranker` が取ります）。開発用の zenz も試すときは、1 に `--only zenz` を足し、3 に `--lm-zenz` を付けます（llama.cpp をビルドするので cmake が要ります。zenz のモデルは束に入らず、データの置き場に置きます）。LM を使わないなら、1 から `--only reranker` を外し、3 に `--no-lm` を付けます。

注意: `make setup` や `scripts/setup.sh`（`--no-install` を付けたときも）は、データの配置の段で `~/Library/Application Support/ikari-ime/` に辞書とモデルを書き込みます。それを避けたいときは、上の手順を使ってください。

### 1 コマンドで通す（入れ替えまで行う）

自分の Mac に入れて使うときの手順です。`~/Library/Input Methods` にアプリを入れ替え、最後に smoke を流します。ikari を使っている最中だと smoke が止まるので、ABC などに切り替えてから流してください。

```sh
git clone <リポジトリの URL>
cd ikari-ime
make setup
```

`make setup` は `scripts/setup.sh --fetch --signing adhoc` を実行します。内部の段は次のとおりです。

```mermaid
flowchart LR
    A[0 前提の確認] --> B[1 元データの取得]
    B --> C[2 辞書のビルド]
    C --> D[3 データの配置]
    D --> E[4 アプリのビルドと入れ替え]
    E --> F[5 smoke]
```

0. 前提の確認（コマンド、ディスクの空き、証明書）
1. 元データの取得（SudachiDict、chiVe、zenz。`--fetch` のときだけ通信します）
2. 辞書のビルド（`data/build/dict/` に作ります）
3. データの配置（`~/Library/Application Support/ikari-ime/` へ）
4. アプリのビルドと `~/Library/Input Methods` への入れ替え
5. smoke（アプリの動作確認）

2 回目以降は、取得は正しいファイルがあれば何もしません。辞書は、入力（元データとポリシー）の sha256 が前回と同じなら作り直しません。データの配置は、内容が同じファイルを飛ばします。アプリは毎回ビルドします。

smoke は、インストールしたアプリに変換や学習の試験を流します。次の点に注意してください。

- ikari を入力ソースに選んだままでは実行できません（「実行できない」と出て、終了コード 2 で止まります）。ABC などに切り替えてから流してください。
- 本物のユーザーデータに、見張り用の語を一時的に追加して消します。学習のリセットやインポートは行いません。
- smoke を飛ばすには `scripts/setup.sh --skip-smoke` を使います。

`scripts/setup.sh` のオプションは次のとおりです（`scripts/setup.sh --help` が正です）。

| オプション | 意味 |
| --- | --- |
| `--signing team\|adhoc` | 署名の方式（setup.sh の既定は team。`make` の既定は adhoc） |
| `--no-lm` | LM を使わない構成にする（cmake とモデルが要りません） |
| `--fetch` | 足りない元データを取得する。付けないと、足りないときに案内を出して止まります |
| `--rebuild-dict` | 入力が前回と同じでも辞書を作り直す |
| `--skip-app` | アプリのビルドと入れ替え（と smoke）を飛ばす |
| `--skip-smoke` | smoke を飛ばす |
| `--no-install` | アプリを入れ替えない。ビルドまでを行い、install と smoke は実行するコマンドを表示するだけにする（データの配置の段は実行するので、`~/Library/Application Support/ikari-ime/` には書き込みます） |

### make の入口

`make help` で一覧を出せます。

| コマンド | 内容 |
| --- | --- |
| `make setup` | 取得から辞書、データ、アプリの入れ替え、smoke まで（LM あり。初回は通信と数 GB が要ります） |
| `make setup-lm-off` | 同上。LM を使わない構成（cmake とモデルが要りません） |
| `make build` | アプリのビルドと署名だけ（入れ替えはしません） |
| `make install` | ビルドして `~/Library/Input Methods` に入れ替えます |
| `make check` | fmt、clippy、テスト、文書のリンクを検査します（コミットの前に） |
| `make clean` | ビルドの生成物を消します（`data/` は消しません） |

署名は `make setup SIGNING=team` のように指定します。

入れ替えたあとは、開いているアプリ（メモ、ブラウザなど）を再起動してください。再起動しないと、そのアプリで変換できないことがあります。

### 入力ソースの追加（初回だけ、手動）

スクリプトは入力ソースの設定を変えません。次の手順は手で行います。

1. アプリを入れる（`make setup` か `make install`）。
2. システム設定 → キーボード → 入力ソース → 編集 → ＋ → 日本語 → 「ikari」を追加する。
3. 一覧に出ないときは、ログアウトしてログインし直す。または `macos/scripts/install.sh --signing adhoc --register` を実行する（ビルドした署名の方式に合わせる。`--register` を付けても、アプリは入れ替えられます）。
4. （任意）キャレットの位置が取れないアプリで使うなら、プライバシーとセキュリティ → アクセシビリティで ikari を許可する。

### アンインストール

スクリプトはありません。次の手順を手で行います。

1. 入力ソースから ikari を外す（システム設定 → キーボード → 入力ソース → 編集 → 「ikari」を選んで「−」）。メニューの名前は macOS の版で変わることがあります。
2. ikari を使っていたアプリを閉じ、ログアウトしてログインし直す。
3. アプリを消す: `rm -rf "$HOME/Library/Input Methods/ikari.app"`
4. 学習とユーザー辞書を残すかを決める。`~/Library/Application Support/ikari-ime/` には、学習（`learning.tsv`）、ユーザー辞書（`user_dict.tsv`）、辞書とモデル（`dict/`、`models/`）、ログ（`logs/`）、バックアップが入っています。消すときは、先に設定アプリ「ikari 設定」の「学習とデータ」からエクスポートしてください。消すなら `rm -rf "$HOME/Library/Application Support/ikari-ime"` を使います。
5. （任意。0.1.0 では Core AI の取得はありません。後の版で取得していたなら）先に設定画面の「Core AI を削除」で消すと、ディスクが空きます（消さずに次の手順へ進んでも、コンテナを消せば同じです）。モデルの写しと取得したモデルは、LM を動かす檻役のサンドボックス用のコンテナ（`~/Library/Containers/` の下の、檻役の bundle ID のフォルダ。モデルの写しとコンパイルの結果、取得した Core AI のファイルが入ります。利用者の入力は置きません）にあります。消してよく、次に使うときに写し直し（Core AI は取り直し）になります。
5b. （任意）エンジンのサンドボックス用のコンテナを消す: `~/Library/Containers/io.github.ikari-zen.inputmethod.ikari.engine`。Finder の「フォルダへ移動」から開いて消します（`IKARI_ID_PREFIX` を変えていたら、その頭に合わせます）。
6. （任意）アクセシビリティで許可していたなら、一覧から ikari を消す。
7. （任意）ビルドの生成物を消すなら、リポジトリで `make clean` を流す。`data/` は、要らなければ手で消します。

### 自分の名前で作る

アプリのバンドル ID の頭と、チーム ID は、既定では作者のものです。自分の名前で作るときは、環境変数で指定します。

- `IKARI_ID_PREFIX`: バンドル ID の頭（既定は `io.github.ikari-zen`）。`io.github.<自分の名前>` のように指定します。英数字、`.`、`-` だけが使えます。
- `TEAM_ID`: 自分の Apple Developer チーム ID（team 署名のとき。英大文字と数字の 10 文字）。

```sh
IKARI_ID_PREFIX=io.github.<名前> TEAM_ID=<自分のチームID> make setup SIGNING=team
```

この指定を付けると、ビルドで生成する `macos/Sources/IkariXPC/Identity.swift` の中身が変わります。このファイルは `.gitignore` の対象ではないので、そのままコミットしないでください。
`scripts/check.sh` は、このファイルが既定の値から作ったものと同じかを検査するため、上書きしたままの作業ツリーでは失敗します。既定の値に戻すには、環境変数を付けずに `macos/scripts/gen-identity.sh` を流します。

### 辞書とモデルは再配布していません

辞書の元データ（SudachiDict、chiVe）と言語モデル（製品の ikari-reranker と、開発用の zenz）は、このリポジトリに入っていません。
`scripts/fetch-data.sh` が配布元から取得し、sha256 を確かめます。配布元と取得の方法は、スクリプトの先頭に書いてあります。

```sh
scripts/fetch-data.sh --only sudachi --only chive --only reranker --check   # 通信せずに、足りないものを確かめる
scripts/fetch-data.sh --only sudachi --only chive --only reranker           # 足りないものを取得する
```

認証つきのプロキシの下では、`https_proxy` などの環境変数を設定して流します（取得は curl です）。手順と、確かめたこと・未確認のことは [docs/proxy-download.md](docs/proxy-download.md) にあります。

`--only` を付けないと、評価用の AJIMEE（使わなくてよいもの）も取ります。LM を使わない構成では `--only reranker` を外します。開発用の zenz は `--only zenz` で取ります。地名の町字マスターと郵便番号の表（任意）は `--only abr --only postal` で取れます。`scripts/setup.sh --fetch` は、この 3 つと、abr と postal をまとめて取ります。

各段は単独でも呼べます。引数の細かい仕様は各スクリプトの `--help` が正です。次の順に流します。

| 順 | 段 | コマンド |
| --- | --- | --- |
| 1 | 元データの取得 | `scripts/fetch-data.sh --only sudachi --only chive --only reranker`（`--check` で通信せずに確認） |
| 2 | 辞書のビルド（`data/build/dict/`） | `scripts/build-dict.sh` |
| 3 | アプリのビルドと署名 | `macos/scripts/build.sh --signing team\|adhoc`（`--release` で最適化したビルド） |
| 4 | 検証 | `scripts/check.sh` |
| 5 | 辞書とモデルを `~/Library/Application Support/ikari-ime/` へ（実機を使うとき） | `scripts/install-data.sh` |
| 6 | `~/Library/Input Methods` へ入れ替え（実機を使うとき） | `macos/scripts/install.sh --signing team\|adhoc` |
| 7 | 動作確認（XPC 経由。実機を使うとき） | `macos/scripts/smoke.sh --signing team\|adhoc --installed` |

1〜4 が「ビルドと検証だけ」の手順です。5〜7 は、自分の Mac に入れるときだけ流します。

出力は `target/macos/<release|debug>-<team|adhoc>/ikari.app` です。

### CLI で試す、テストする

アプリを入れなくても、コマンド `ikari` で変換を試せます。次の例は LM を使わない構成で、1 つ目の例では「ひんし」の 1 位が「品詞」になります（確認済み）。

```bash
cargo run --release -p ikari-cli -- --dict data/build/dict ひんし -n 10
cargo run --release -p ikari-cli -- --dict data/build/dict --context "ユーザー辞書に単語を登録するときは" ひんし -n 10
```

テストと検査は次のとおりです。

```bash
scripts/check.sh              # 文書のリンク、fmt、clippy、cargo test、swift test
scripts/check.sh --lm         # LM つき（cmake が要ります）
scripts/check.sh --real       # 実データを使うテスト（辞書とモデルが要ります）
```

`scripts/check.sh --real` は、`data/raw/kanakanji-edge/kanakanji-edge-33m-Q8_0.gguf` も要ります。このファイルは取得の道具がまだ取らないため、手で置いてください。

### 配布物の確かめ方（配り始めてから）

ビルド済みのアプリは、0.1.0 から macOS 版を GitHub の Releases だけで配る予定です（配り始めるまでは、ソースからビルドしてください）。配り始めたら、ファイルを開く前に、次の 3 つを確かめてください。同じ内容を、各版のリリースノートと [SECURITY.md](SECURITY.md) にも書きます。コマンドは「ターミナル」で、ダウンロードしたフォルダに移動してから実行します。

1. **SHA-256 の値**（Release の `SHA256SUMS` も取ります）: `shasum -a 256 --ignore-missing -c SHA256SUMS`。dmg の行が `OK` で、`FAILED` が無いことが合格の条件です。
2. **作られた経過の証明**（GitHub CLI の `gh` が必要です）: `gh attestation verify <dmg のファイル名> -R ikari-zen/ikari-ime --signer-workflow ikari-zen/ikari-ime/.github/workflows/release.yml --source-ref refs/tags/<その版のタグ。例: v0.1.0>`。成功して終了コードが 0 になることが合格の条件です。
3. **作者の署名**（`minisign` が必要です。Release の `SHA256SUMS.minisig` も取ります）: `minisign -Vm SHA256SUMS -P <作者の公開鍵の文字列>`。「Signature and comment signature verified」と出ることが合格の条件です。

作者の公開鍵: （未定。配布の開始までに、ここと [SECURITY.md](SECURITY.md) に書きます。この 2 か所が正です）
作者の鍵の ID: （未定）

1 つでも失敗したら、そのファイルは開かないでください。公開の Issue には書かず、[SECURITY.md](SECURITY.md) の方法で非公開で知らせてください。公開鍵も GitHub の中に置くので、GitHub のアカウントが乗っ取られた場合の限界があります（[SECURITY.md](SECURITY.md) の「約束しないこと」）。鍵 ID を控えておくと、鍵が替わったときに気づけます。

### macOS 版の入れ方（下書き。実機で通して確かめるまで、この節は確定しません）

**この手順は、最初から最後まで通して確かめたものではありません。** 「[要確認]」と書いた所は、まだ確かめていません。確かめたのは、macOS 26 の同じ Mac の別のアカウントで、未署名の dmg を Safari で取って試した 1 回分だけです。

- 対象は Apple Silicon の Mac で、macOS 26.0 以上です。0.1.0 は macOS 26 以降向けの 1 つだけで、macOS 27 向けの別の版はありません。macOS 27 で動くか: [要確認]
- このアプリには、Apple の開発者署名と公証がありません（未署名）。そのため、初めて開くときに macOS の警告が出ます。

1. 上の 3 つの確かめを済ませます。
2. `ikari.app` を `~/Library/Input Methods` に置きます（Finder で ⌘⇧G を押して、このパスを入力すると開けます）。`/Library/Input Methods` には置きません。
3. システム設定 → キーボード → 入力ソース から「ikari」を追加します。項目の名前は [要確認] です。追加がうまくいかないときは、ログアウトしてログインし直してください（確認のときは、これが要りました。最初から必要かどうかは [要確認]）。
4. 「"ikari" は開いていません」という警告が出たら、「完了」を押します（「ゴミ箱に入れる」は押しません）。次に、システム設定 → プライバシーとセキュリティ で「このまま開く」を押して許可します。警告の文言は、確認 1 回分で、macOS の版によって違うかもしれません [要確認]。
5. 許可したあとは、変換できるようになりました。同梱の部品ごとの追加の許可は出ませんでした。管理者でないアカウントで認証を求められるか、設定アプリが開くかは [要確認] です。

警告を避けるために、macOS やウイルス対策ソフトの守りを切る必要はありません。ikari の文書は、そのような操作を求めません。

## 6. AI にソースを読ませるとき

このリポジトリは、AI（Claude Code など）にソースを読ませて、自分でビルドして使う使い方を想定しています。
このリポジトリの方針と構成は、CLAUDE.md と docs/ にあります。次の順に読ませると、構成と判断の理由がつかめます。文書は日本語です。

1. [CLAUDE.md](CLAUDE.md): エージェント向けの指示です。「守る決定」（方針、変換の原則、表記の既定、英語のモード）と、よく使うコマンドが書いてあります。作者が AI エージェントのチームで開発を進めるための運用（Issue、PR、エージェントの役割、実機に触れるときの約束）も含みます。自分の環境で AI に使わせるときは、その部分が自分の運用と合うかを確かめてください。
2. [docs/architecture.md](docs/architecture.md): 今の構成の地図です。crate、プロセス、データの置き場所、スクリプトが書いてあります。
3. [docs/adr/README.md](docs/adr/README.md): 設計の判断の索引です。判断の理由は各 ADR にあります。
4. [docs/ikari-ime_spec.md](docs/ikari-ime_spec.md): 要件定義書です。「基本原則」から読むと、方針が分かります。
5. [docs/history/](docs/history/README.md): 検討の経緯です。やめた案とその理由が書いてあります。同じ案をやり直さないために読ませてください。

AI にビルドや入れ替えを任せるときは、次の点を確かめてください。

- `make install` と `make setup` は、`~/Library/Input Methods` のアプリを入れ替えます。開いている入力を止めることがあります。
- ユーザーデータ（`~/Library/Application Support/ikari-ime/`）は、消さないように指示してください。
- 署名の方式を変えたときは、[macos/README.md](macos/README.md) の注意を読んでください。

## 7. プライバシー

- **IME は、利用者の操作なしに外部と通信しません。** 変換の本体は App Sandbox の中で動き、ネットワークの権限を持ちません。ビルドのときに、この設定を検査しています。
- **macOS 版で通信するのは、ソースからビルドするときの取得の段階と、設定画面の「Core AI を取得」のボタンを押したときだけです（0.1.0 では、このボタンは出ません。後の版で足します）。** ビルドのときの取得は、元データの取得（`--fetch`）、Cargo と Swift の依存パッケージの取得、初回のビルドです。
- **「Core AI を取得」（通常版だけ。この Mac に合う版があるときだけ出ます。0.1.0 は Core ML だけで出すので、出ません。後の版の説明です）。** 押すと、通常版の `ikari.app` に入っている取得の部品 `ikari-data` が、この Mac の機種に合うモデルのファイル（機種ごとに 1 つ。約 265 MB の見込み）を GitHub の配信元から取ります。**配信元には、この Mac の IP アドレスと、取るファイルの URL（機種ごとに違うので、機種が分かります）が伝わります。入力した文字は送りません。** 通信するのは、ボタンを押した間だけです。自動では取りません。アプリの更新でモデルが替わると、取ったものは使えなくなり、もう一度ボタンを押すまで Core ML で動きます（自動の更新はしません）。取ったものは、設定画面の「Core AI を削除」で消せます。取らなくても、変換は今までどおり（Core ML）動きます。初回の同意の画面はありません。新しい版は、GitHub の Releases を見てください。
- **オフライン版は、通信しません。** 取得の部品も、通信ライブラリも、「Core AI を取得」のボタンも持たず、Core AI は使いません（Core ML で動きます）。（[ADR 0080](docs/adr/0080-bundle-model-and-dictionary.md)、[ADR 0091](docs/adr/0091-core-ai-loader.md)、[SECURITY.md](SECURITY.md)）。
- **学習の記録とユーザー辞書は、自分の Mac に置きます。** 場所は `~/Library/Application Support/ikari-ime/` です。設定アプリで、エクスポート、インポート、リセットができます。エクスポートのファイルには、学習、ユーザー辞書の語、取り込んだファイルの名前が入ります。Issue などに添付しないでください。
- **ログに入力の中身は書きません。** エンジンのログには、時刻と種類、処理にかかった時間などを書きます。読みや候補、文脈は書きません。
- **ログの保持は 180 日、合計 100MB までです。** どちらか先に来た方で、古い順に消します（回した古い分は gzip で残ります）。場所は `~/Library/Application Support/ikari-ime/logs/` です。いつでも手で消せます。
- **パスワード欄（secure 入力欄）では、文脈も学習も使いません。** 英語のモードでも、secure な入力欄では何も記録しません。

## 8. リポジトリ構成

```mermaid
flowchart LR
    S[ikari.app<br/>入力メソッドの殻<br/>Swift / InputMethodKit] -->|XPC| E[IkariEngine.xpc<br/>App Sandbox / 通信なし]
    E --> R[engine-ffi<br/>Rust の変換エンジン]
    E -->|匿名の口| C[IkariLMCage.xpc<br/>ikari-lm-host<br/>LM の推論だけ]
    R --> D[(辞書、学習、LM)]
```

```
ikari-ime/
  core/          変換の本体（辞書引き、順位づけ、学習、ユーザーデータ）
  input/         ローマ字、JIS かな、字種変換（辞書に依存しない）
  lm/            言語モデルの採点と、推論を別プロセスに頼む口（開発用の zenz は llama.cpp を feature で切り替える）
  reranker/      製品の並べ替えモデル ikari-reranker（Core ML）の読み込みと採点
  reranker-spm/  reranker が使う SentencePiece（C++）の口（macOS だけ）
  stack/         変換器、順位づけ、LM の組み立て
  engine/        常駐エンジン（殻からの要求を受ける）
  engine-ffi/    エンジンの C の口（XPC サービスから呼ぶ）
  shell-ffi/     入力処理の C の口（殻から呼ぶ）
  dict-format/   辞書の形式の定義
  dict-builder/  SudachiDict と chiVe から辞書を作る
  import/        取り込み（JSONL）と初期学習
  proto/         殻とエンジンの間のメッセージ（protobuf）
  resource/      辞書・表・モデルの束の契約と検証
  shell-core/    殻の OS に依存しない処理（入力の状態機械、キー割り当て、メニューなど）
  runmark/       起動中の印と、前回の終わり方の判定
  textfile/      テキストファイル形式の共通部分
  testtime/      時間に依存するテストの倍率
  fuzz/          版を出す前のパーサの fuzz（配らない）
  pipe/          Windows の TIP とエンジンをつなぐ枠つきの流れ
  fetch/         取得の部品 ikari-data（通信してよい唯一の crate）
  windows/       Windows 版（TIP、常駐のエンジン、候補窓、設定画面、インストーラ）
  xtask/         ビルド・検証の道具（cargo xtask）
  tools/         測定ツール（製品には入らない）
  cli/           コマンド ikari（CLI で変換を試す）
  eval/          評価ツール ikari-eval、評価セット、レポート
  macos/         macOS 版（Swift。殻、XPC サービス、設定アプリ、smoke、ビルドとインストールのスクリプト）
  scripts/       取得、辞書のビルド、データの配置、検査（OS に依らない入口）
  docs/          要件、ADR、構成の地図
  data/          元データとビルド済み辞書（Git では管理しない）
  testdata/      テスト用の小さな辞書
```

構成の詳細は [docs/architecture.md](docs/architecture.md) にあります。

## 9. ライセンス

ikari-ime のコードは [Apache License 2.0](LICENSE) です。著作者は「The ikari-ime authors」です（[NOTICE](NOTICE)）。

使っている外部のデータとソフトウェアのライセンスは、[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) にまとめてあります。
辞書、モデル、地名のデータはこのリポジトリには含めません。ビルド済み配布物（[ADR 0080](docs/adr/0080-bundle-model-and-dictionary.md)）では、ビルド済み辞書と `ikari-reranker` のモデルをアプリ内に同梱し、データのそばに `NOTICE.txt` と `licenses/`（元ファイルは [docs/dist-notices/](docs/dist-notices/NOTICE.txt)）を置く方針です。`system.dict` に適用される CC BY-SA 4.0 は各データファイル単体のものであり、ikari-ime 本体（Apache License 2.0）には及びません。主なものは次のとおりです。

- Mozc のオープンソース版の辞書: IPAdic（NAIST、ICOT Free Software）、Okinawa Dictionary（沖縄辞書）、Mozc 本体（BSD 3 条項）の 3 つの表示（`grammar.bin`、および `system.dict` 内の元データ表示）
- chiVe: Apache License 2.0（`vectors.bin`）
- SudachiDict: Apache License 2.0（UniDic の BSD 3 条項などの表示を含む）。テスト用の小さな辞書と、手元で Sudachi 版の辞書を作る場合に使い、0.1.0 の配布物の辞書には入れません
- 町字マスター、郵便番号の変換表（デジタル庁）: 公共データ利用規約（PDL1.0）。ikari が加工して `system.dict`・`postal.tsv` に使い、元データ自体は配りません
- Wikipedia 日本語版由来 外来語の一覧（`webwords`）およびそれを含む `system.dict`: CC BY-SA 4.0（`system.dict` ファイル単体としての表示。ikari 本体とは別ファイル）
- zenz: Hugging Face のモデルページで CC BY-SA 4.0（2026-11-22 に再確認）。開発用で、macOS の配布物には入れません（ソースから作る構成では取得できます）
- ikari-reranker（配布物に同梱するモデル）: ライセンスと帰属の表示は [ADR 0089 §13](docs/adr/0089-ikari-reranker-product-model.md) で確認中のため、ここにはまだ書きません。確定したら `NOTICE.txt` とあわせて足します
- Rust、Swift、.NET / Windows App SDK の依存パッケージ: 各パッケージのライセンス（[THIRD_PARTY_LICENSES_RUST.md](THIRD_PARTY_LICENSES_RUST.md)、[THIRD_PARTY_LICENSES_RUST_WINDOWS.md](THIRD_PARTY_LICENSES_RUST_WINDOWS.md)、[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）

## 10. 貢献の方針

- **Issue は歓迎します。** 行動規範は [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) です。 誤変換の報告、提案、不具合の報告を受け付けます。報告に個人的な文章を書かないでください。診断ログ（`engine.log`）は文字を含まないので、貼って構いません。
- **Pull Request は、先に Issue で相談した小さなものだけ受け付けます。** 方針（[2. 方針の 2 本柱](#2-方針の-2-本柱)）に合わないものは、お断りすることがあります。
- **fork は自由です。** ライセンスの範囲で、自分用に作り変えてください。

詳しくは [CONTRIBUTING.md](CONTRIBUTING.md) をご覧ください。
