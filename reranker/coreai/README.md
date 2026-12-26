# Core AI の薄い Swift の層

`IkariCoreAI.swift` は、C の口 5 つ（`ikari_coreai.h`）の実装。呼ぶのは `reranker/src/coreai.rs` だけ（ADR 0091 §4）。
Swift を置く理由は、Core AI の公開の口が Swift にしか無いこと（OS の API でしか取れない）。判断は Rust に置く。

## ビルド

```sh
MACOSX_DEPLOYMENT_TARGET=26.0 cargo test -p ikari-reranker --features coreai
MACOSX_DEPLOYMENT_TARGET=26.0 cargo build --release -p ikari-lm --bin ikari-lm-host --features coreai
reranker/coreai/check-link.sh target/release/ikari-lm-host
```

- `reranker/build.rs` が `swiftc` で静的ライブラリを作る。feature `coreai` が無いビルドでは何もしない。
- macOS 27 以降の SDK と `MACOSX_DEPLOYMENT_TARGET=26.0` が要る。違えばビルドを止める。変数が無いと、rustc は 11.0 向けに
  リンクし、`libswift_Concurrency` を見つけられずに起動で落ちる実行ファイルになる（2026-12-26 に確認）。
- `check-link.sh` は、`minos` が 26.0、Core AI が弱リンク、強いリンクが一覧にあるものだけ、を見る。
  macOS 26 での起動の代わりにはならない。

## 実機で確かめる手順（Neural Engine を使う）

**始める前に、susanoo の作業と重ならないことを確かめる。XL は流さない**（ADR 0091 §8）。確かめる機種は M4（`h16g`）。

用意するもの: 表が外の形の M と L の `.aimodelc`（関数は `main`）と、その見本のディレクトリ（`index.json` と
`<id>/<入力名>.bin`。susanoo の `spikes/coreai/convert.py --embed-outside` が `feeds-noemb`・`feeds-L-noemb` に書く形）。

入力は、M が `emb [1,576,512]`、L が `pemb [1,128,512]` と `cemb [32,32,512]`（fp16）。出力は `scores [32]`（fp16）。
見本には表引きを済ませた値が入っているので、`embedding.fp16.bin`（ヘッダなし、fp16 little endian、行が先、
102,400 行 × 512 列）はここでは使わない。表引きを通した確認は、読み手（`reranker/src/`）の側で行う。

### 1. キャッシュが無い状態から読む

**温かいキャッシュがあると、壊れた `.aimodelc` でも見本が通る**（キャッシュの名前は変換元のハッシュで、コンパイル後の中身を
変えても変わらない。ikari-zen/susanoo #536）。ファイルの中身を確かめるときは、必ずこの節の形で読む。

キャッシュは 2 か所にある（ADR 0091 §2.2）。`deleteEntries` だけでは aned 側が残ることがあるので、**新しい署名の識別子**と
**新しいホーム**で外す。

```sh
export MACOSX_DEPLOYMENT_TARGET=26.0
bin="$(cargo test --release -p ikari-reranker --features coreai --lib --no-run --message-format=json \
  | jq -r 'select(.executable != null) | .executable' | tail -1)"
work="$(mktemp -d)"
cp "$bin" "$work/coreai-check"
codesign --force --sign - --identifier "io.github.ikari-zen.coreai-check.$(date +%s)" "$work/coreai-check"
run() {
  env CFFIXED_USER_HOME="$work/home" IKARI_COREAI_MODEL="$1" IKARI_COREAI_FEEDS="$2" \
    "$work/coreai-check" --ignored --exact coreai::tests::real_model_scores_the_golden_feeds --nocapture
}
mkdir -p "$work/home"
run /path/to/M.aimodelc /path/to/feeds-noemb
```

期待する結果（#812 の M4 の値。時間は混み具合で変わる）:

| | M | L |
| --- | --- | --- |
| `arch` | `h16g` | `h16g` |
| `load`（冷えた読み込み） | 約 1〜1.5 秒 | 約 1.7 秒 |
| `top1` | 16/16 | 6/7（fp16。W8A16 は未測定） |
| `max_diff` | fp16 0.022、W8A16 0.161 | fp16 0.024 |
| `median` | 約 15〜16 ms | 約 38 ms |

続けて L を読むと、端末のコンパイルの間隔（10 秒に 1 回）で最大約 10 秒が乗ることがある。時間を見るなら 11 秒空ける。

### 2. 同じパスを読み直して、キャッシュが効く

`$work` をそのままにして、同じ `run` をもう一度流す。`load` が数 ms〜約 0.1 秒になり、`top1` と `max_diff` は 1 と同じ。

### 3. 消してから読み直す

製品の子は、毎回は消さず、`LoadFailed` のときだけ消して 1 回読み直す（ADR 0091 §7）。ここは口を単体で確かめる節。読めても golden が合わない・温めで失敗したときも、消して失敗を返す（読み直さない。`TooSlow` では消さない）。

`IKARI_COREAI_DELETE=1` を付けて、同じ `run` を流す。`delete=Ok(())` が出て、採点は 1 と同じ。
`load` が 1 より短ければ、aned 側の項目が残っている。

### 4. 壊した物を断る

`.aimodelc` を写し、中のコンパイル後のファイルを 4 KB 書き換える。**1 の識別子とホームを作り直してから** `run` すると、
`load` が `LoadFailed` で止まる。作り直さずに流すと通ってしまうことも見ておく（L2 の「置いた直後に消す」が効くかの判断に使う）。

### 5. 檻の中

L2 と L3 を統合したあと、子（`ikari-lm-host`）で 1〜4 と同じことを見る（ADR 0091 §10.3 の L6）。

終わったら `$work` を消す。
