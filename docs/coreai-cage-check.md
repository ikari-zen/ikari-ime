# Core AI の組の取得と置き場の実機確認（ADR 0091 §10.3 の L6）

試験で代えられないことだけを書く。M4（`h16g`）で 2026-12-27 に一度流した。結果は [ADR 0091 §11.1](adr/0091-core-ai-loader.md)。ほかの機種は未確認。

- Neural Engine を使うので、始める前に、ほかの Neural Engine の作業と重ならないことを確かめる。XL は流さない。
- 日常で使っている ikari に触れる。§3 から先は、始める前にユーザーに確認する。システムのプロセス（`aned` など）は止めない。
- コンテナの中を見る・壊すのは §4 だけ。壊すのは、取得した組（取り直せる物）だけ。

コンテナの中の場所（`$C`）: `~/Library/Containers/io.github.ikari-zen.inputmethod.ikari.lm-cage/Data/Library/Caches`

| 物 | 場所 |
| --- | --- |
| 置いた組 | `$C/ikari-models/<ID>/core-ai-<機種>/` |
| Core ML の写し | `$C/ikari-models/<ID>/` のほかの物 |
| 実行用のキャッシュ | `$C/coreai-cache/` |

## 1. 表に入れる前の tar

```sh
cargo xtask model verify-coreai --tar /path/to/h16g.tar --id <ID> --arch h16g
```

出てくる manifest の sha256 と大きさを表に書く。同じ検査を檻役も行う。

## 2. 機種の語（`ArchProbe`）

ビルドは `MACOSX_DEPLOYMENT_TARGET=26.0` と feature `coreai`（[ADR 0091](adr/0091-core-ai-loader.md)）。

1. 檻の外: `target/release/ikari-lm-host --print-arch < /dev/null` が、すぐ終わる。
2. 檻の中: アプリを入れ、設定画面の開発者の欄（`developer.lm_status`）か `HelloReply.lm_arch` が、M4 で `h16g` になる。空なら、檻の中で機種の語を取れていない。
3. 5 秒（暫定）の待ちに収まる。冷えた状態（再起動の直後）でも見る。

## 3. 取得 → 置く → 使う

1. 設定画面で取得を押す。`inbox/` に `core-ai.<ID>.<機種>.tar` ができ、置き始めるとすぐ消える。
2. 様子が「取得」→「置いています」→「取得済み」と進み、`engine.log` に `core_ai … op=install` の行が `err` なしで出る。その行の時間を記録する（檻役の作業の上限 110 秒、返事の上限 120 秒、子を降ろす待ち 30 秒は暫定。この時間で決め直す）。
3. 置いたあと、`lm_form` が `core-ai` になり、変換が Core AI で採点される。
4. 置いている間に変換しても、辞書の順で返り、止まらない。
5. アプリを入れ直しても取り直しは要らない。2 回目の読み込みは、子が消さずに読むのでキャッシュで速い（M4 の実測で 0.3〜0.55 秒。消すと 13〜21 秒）。読めても golden が合わない・温めで失敗したときは、子が項目を消して失敗を返す（`TooSlow` では消さない）。
6. 起動の前の照合（全ファイルの sha256）にかかる時間を記録する。
7. 削除を押すと、`core-ai-*` と `coreai-cache` が消え、Core ML に戻る。Core ML の写しは残る。

## 4. 壊れた物

それぞれのあとで、取り直しを押すと元に戻ることも見る。

1. `core-ai-<機種>/` の中のファイルを 1 バイト変え、LM を読み直させる。組が消え、Core ML で動き、様子が「未取得」になる。
2. `<ID>/` に知らないファイルを足す。次の起動で消える。
3. 子（`ikari-lm-host`。**自分の ikari の子の pid だけ**）を `kill -SEGV` で落とす。**外からの 1 回目では落ちないことがある**（Rust 標準の SIGSEGV の処理が既定の動作に戻すだけ、と推測）ので、2 回要ることがある。落ちたあと、次の入力から約 1 秒で回復し（その間は辞書だけの順）、`coreai-cache` が消えて作り直される。
4. アイドルでモデルが降りたあとの読み込みでは、`coreai-cache` が消えない（頼んだ停止は異常に数えない）。
5. ディスクの空きが足りないとき: 小さいディスクイメージで試すか、省くなら省いたと書く。`core_ai_failure` が `NOT_STORED` で、一時の場所が残らない。

## 5. aned のキャッシュ

ikari が消せるのは `coreai-cache` と、子から呼ぶ Core AI の削除の口まで。`aned` の側が消えることは保証できない。守りは、起動の前の sha256 の照合。

## 6. ANE のタイムアウトの数え方（M・L で 0 回の確認）

測定が終わった直後に、`scripts/ane-timeouts.sh --last 30m`（または `--start`・`--end`）を流す。macOS の統合ログ（default/info）は日をまたいで残る保証がないので、あとからでは数えられないことがある。
- ログを読むだけ（ANE もモデルも動かさず、プロセスも起こさない）。`log` は zsh の組み込みと衝突するので、道具は `/usr/bin/log` を絶対パスで呼ぶ。
- 1 行目は `RESULT=zero`（終了コード 0）、`RESULT=nonzero count=N`（1）、`RESULT=unmeasured reason=…`（2。期間に ANE のカーネル行が 1 行もない、`log` の失敗、出力が空）。使い方の誤りは 3。`unmeasured` は 0 回とは違う（測れていない）。
- 数えるのは、`kernel` の `AppleH16ANEInterface` の行のうち `SyncRequest timed out` か `RequestTimedout` を含むもの。`ikari-lm-host` の行数は要求元の参考で、判定には使わない。
- 重い。`log show` は 24 時間で約 4 分かかる。期間の既定はない。数え方の検査は `scripts/test-ane-timeouts.sh`（固定のログ。`check.sh` から流れる）。
