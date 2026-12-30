# CI の `xcode-27` ランナーと Core AI の検査（ADR 0091 §10.1・§10.3 の L5）

`.github/workflows/` はリードが持つ。この文書は**差分の案**であって、workflow は変えていない。

2026-12-27 追記: 案 (a) と (b) は、どちらかを選ぶのではなく、別の dmg の job として両方を持つ（[ADR 0092](adr/0092-macos-dmg-per-os.md)。(b) の `build-macos` は、27 向けの新しい job と読み替える）。

2026-12-29 追記: 27 向けの job は `release.yml` の `build-macos27` に入れた（#845）。`build.sh` の引数は `--core-ai`、Xcode は 27.3（27C47）、CMake は Kitware の 4.5.1 に固定した。ランナーではまだ流していない。下の案は経緯として残す。値は `release.yml` を正とする。

## 分かっていること（Fable のレビューで確認済み）

- `macos-latest` は macOS 26.7.3 で、27 の SDK が無い。`xcode-27` のランナーは macOS 27.0.1（Xcode 27.0〜27.3 入り）。
- runner-images #15460（Homebrew の cmake が 27.2 以上を要求）が open。ランナーの cmake が使えないおそれがある。
- スパイクは SDK 27.3。

## 未確認（実行して確かめる）

- `xcode-27` のランナー名とラベルの正確な綴り、無料枠か有料か、`xcode-select` の既定の版。
- ランナーの cmake が #15460 の影響で動くか。動かなければ下の (3)。
- SDK 27.0 と 27.3 の差で、`--features coreai`（L1）のビルドが通るか（下の (4)）。

## 案 (a) 取得なしの束（Core ML だけ）で出す場合: `macos-latest` のまま

ADR 0091 §10.1 の (a)。`coreai` を付けないので、27 の SDK は要らない。変更は無い。
次の検査を足す（ビルドの後。`ikari.app` は `macos/scripts/build.sh` の出力）:

```yaml
      - name: リンクの検査（Core AI を強く引いていない。macOS 26 にあるライブラリだけ）
        run: cargo run --locked --quiet --package xtask -- scan-links "target/macos/release-adhoc-dist${SUFFIX}/ikari.app"
```

実際の `ikari.app` の場所は build.sh の出力に合わせる（dmg を直すマウント後の束でもよい。`scan-product` の直後）。

## 案 (b) Core AI つきで出す場合: `xcode-27` ランナー

### (1) ランナーと Xcode の選択（build-macos と、`coreai` を試す job だけ）

```yaml
  build-macos:
    runs-on: xcode-27            # 要確認: 実際のラベル名
    steps:
      - name: Xcode 27.3 を選ぶ
        run: |
          ls -d /Applications/Xcode_27*.app
          sudo xcode-select -s /Applications/Xcode_27.3.app   # 要確認: 実際のパス
          xcodebuild -version
          xcrun --sdk macosx --show-sdk-version   # 27.3 を期待
```

`ci.yml` の `check`（`macos-latest`）は変えない。常に 26 の SDK で通ることが、案 (a) の保証になる。

### (2) `coreai` の指定

`build.sh` の引数で明示する（ADR 0091 §6。SDK が 27 未満なら build.sh が止まる。黙って外さない）。引数名は L1 が決める。

### (3) cmake の回避（#15460 が直るまで）

ランナーの Homebrew の cmake に頼らず、版と sha256 を固定して入れる。値は、その時点の公式のリリース（cmake.org の `cmake-<版>-macos-universal.tar.gz`）から取り、**workflow に sha256 を直接書く**（取得元の検証を省かない）。

```yaml
      - name: cmake を固定の版で入れる
        env:
          CMAKE_VERSION: "<版>"          # 要確認
          CMAKE_SHA256: "<sha256>"       # 要確認: 公式の *-SHA-256.txt から
        run: |
          set -euo pipefail
          curl -fsSL -o "$RUNNER_TEMP/cmake.tgz" "https://github.com/Kitware/CMake/releases/download/v${CMAKE_VERSION}/cmake-${CMAKE_VERSION}-macos-universal.tar.gz"
          echo "${CMAKE_SHA256}  $RUNNER_TEMP/cmake.tgz" | shasum -a 256 -c -
          mkdir -p "$RUNNER_TEMP/cmake" && tar -xzf "$RUNNER_TEMP/cmake.tgz" -C "$RUNNER_TEMP/cmake" --strip-components=3
          echo "$RUNNER_TEMP/cmake/bin" >> "$GITHUB_PATH"
          cmake --version
```

（`--strip-components` の数と中の構成は、取ってから確かめる。）

### (4) SDK 27.0 と 27.3 の差で確かめること

配る束を 27.3 の SDK で作っても、利用者の OS は 27.0〜27.2 のことがある（ADR 0091 §3 は 27.3 未満を `core-ml` にする）。ランナーは Xcode 27.0〜27.3 を持つので、次を確かめる:

1. 27.3 の SDK でビルドした子が、27.0 の OS（ランナーそのもの）で、`core-ml` で起動して採点できる（弱いリンクが外れて、Core AI の記号を引かないこと）。
2. Xcode 27.0 の SDK でも `coreai` つきがビルドできるか（`.swiftinterface` の API の差）。通らなければ、27.3 に固定する理由を ADR に書く。
3. `--min-deployment-version 27.0` を明示した `.aimodelc` が、27.0 の OS で読めるか（ADR 0091 §2 の注意。ランナーの Neural Engine は使えない見込みなので、読み込みまでで見る）。

### (5) 検査の順（build-macos の最後と ci.yml の check の後）

```yaml
      - name: リンクの検査
        run: cargo run --locked --quiet --package xtask -- scan-links "$mnt/ikari.app"   # coreai つきなら --require-core-ai を付ける
      - name: モデルの書き出しの検査（susanoo の書き出し、tar）
        run: cargo run --locked --quiet --package xtask -- model audit-strings <書き出しか tar のパス> --deny-words "$RUNNER_TEMP/deny-words.txt"
```

非公開の語の一覧は、リポジトリの外（Actions のシークレットから実行時に書く。ログに出さない）。

## 検査の道具（このレーンで足した物）

| 道具 | 何を調べるか |
|---|---|
| `cargo xtask scan-links <パス>... [--require-core-ai]` | Mach-O のロードコマンドを直接読む。強いリンクは `/usr/lib/`・`/System/Library/`・`@rpath/` などだけ、名前に CoreAI を含むものは弱いリンクだけ、最低の OS が 26 以下。ディレクトリ（`.app`）は中の Mach-O をすべて調べる。`--require-core-ai` は弱い Core AI のリンクが 1 つ以上あることを求める（L1 が入ったあとの `coreai` つきのビルド用）。今は Core AI のリンクが無くても通る |
| `cargo xtask model audit-strings <パス>... [--deny-words 一覧]` | ファイルとディレクトリの中身とファイル名に、`/Users/` などの場所のパス、`susanoo`、一覧の語（人名など）が UTF-8・UTF-16 LE/BE のどれでも無いこと。出力は位置（バイト）。非公開の語は一覧の何語目かだけ出す。圧縮（gzip・zip・xz・zstd）は中を読めないので、それ自体を失敗にする（展開してから調べる）。失敗は終了コード 1 |

「`core-ai` の組が空の構成を常に通す」検査は、既存の試験が `cargo test --workspace`（`scripts/check.sh`）で常に流している:
`ikari-resource` の `the_table_has_no_core_ai_packages_yet`（`CORE_AI_OFFERED` が偽、どの機種の語でも組が無い）、
`shell-core` の `core_ai_fetch_needs_the_network_and_a_package_in_the_table`（取得のボタンが出ない）。
形の選び方が `core-ml` を返す試験は、規則の実装（L2）と一緒に足す。
