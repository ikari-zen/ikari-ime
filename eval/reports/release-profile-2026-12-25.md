# release のプロファイルの測定（#774。macOS の CLI での目安）

結論: **今は `Cargo.toml` を変えない。** TIP の DLL と `ikari-lm-host`（実物）では測れていない。大きさは変わるが、変換の速さは負荷の揺れより小さく、判断に足りない。測れた範囲の数字を残す。

## 測ったもの

- 対象: `ikari`（`ikari-cli`。変換の核の `ikari-core` を含む）。TIP の DLL（`ikari-tip`）は Windows だけで作れる。Windows の VM につながらず（ssh が No route to host）、Mac からのクロスビルドは MSVC のリンカーが無くて作れなかった。**TIP の DLL と LM の子は未測定**。`ikari-lm-host` は C++（llama.cpp）が大半で、Rust の LTO の効きが違うので、同じ結論は使えない。
- 方法: `CARGO_PROFILE_RELEASE_*` の環境変数で切り替え、毎回きれいな target で `cargo build --release --locked -p ikari-cli`（Apple Silicon の Mac、負荷のある状態）。現在の `Cargo.toml` に `[profile.release]` は無い（既定: LTO なし、`codegen-units=16`、strip なし）。

## 大きさとビルドの時間（1 回ずつ）

| 記号 | 設定 | 大きさ | 既定との比 | ビルド |
| --- | --- | --- | --- | --- |
| A | 既定 | 3,388,080 B | 1.00 | 42 秒 |
| B | `strip=symbols` | 2,686,528 B | 0.79 | 28 秒 |
| C | `lto=thin`、`codegen-units=1`、`strip=symbols` | 2,423,648 B | 0.72 | 82 秒 |
| D | `lto=fat`、`codegen-units=1`、`strip=symbols` | 2,258,256 B | 0.67 | 146 秒 |

- B の 28 秒は、A と B の間のキャッシュの違いがあるかもしれない（1 回だけ）。strip が時間を増やさないことしか言えない。
- 大きさの差の大半は strip（約 21%）。LTO と `codegen-units=1` で、さらに 8〜12 ポイント。

## 変換の速さ（`cargo test --release -p ikari-core -- --ignored --nocapture perf`、実辞書）

| 設定 | 全体の変換の中央値 | `perf_smoke` の p50 / p99 |
| --- | --- | --- |
| A（1 回目） | 320 µs | 724 µs / 14.5 ms |
| A（2 回目） | 503 µs | 775 µs / 36.5 ms |
| D（1 回目） | 384 µs | 696 µs / 17.6 ms |
| D（2 回目） | 781 µs | 358 µs / 14.5 ms |

- 同じ設定の中の揺れ（A の p99 は 14.5 ms と 36.5 ms）が、設定の差より大きい。**速さの差があるともないとも言えない。** 辞書の引きの平均は D の方が小さい（A 約 10 µs、D 約 4〜6 µs）が、これも 2 回の目安。
- 変換の p99 は、この測り方では判断に使えない。判断に使うなら、負荷の無い機械で回数を増やして（`--runs`）測り直す。

## 測っていないもの（#774 の完了の条件に残る）

- 各アプリの起動に足す時間（DLL の読み込み。Windows の実機）
- TIP の DLL の大きさ（Windows）、`ikari-lm-host` の大きさ
- `panic=abort` は、パニックを捕まえている所があるかを調べてからでないと測れない（今回は触っていない）

## 判断のための材料

- `strip` は、時間も速さも悪くしない見込みで、大きさが約 2 割減る。値の決め方は「測って決める」なので、**Windows の DLL で測ってから**入れる（`macos/scripts/build.sh` に strip の指定は無い）。
- LTO は大きさをさらに約 1 割減らすが、ビルドが 2〜3.5 倍になる。CI の時間（macOS・Windows）への影響をユーザーが許せるかが論点。
