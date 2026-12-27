# ADR 0094: エンジンの宿主の判断を Rust の 1 か所にし、手で合わせる定数をなくす

- 状態: 承認（2026-12-28 ユーザー決定。§9。実装は 0.1.0 のあと）
- 日付: 2026-12-28
- 対象: `engine`（新しいモジュール `host`）、`engine-ffi`（C の口）、`shell-core/src/engine/gate.rs`、`windows/engine-host/src/slot.rs`、`macos/Sources/IkariEngineService/`、`macos/Package.swift`、`proto/src/lib.rs`、`shell-ffi`、`macos/Sources/IkariXPC`・`IkariIME/ClientAccess.swift`、`windows/tip/src/com/edit.rs`。この ADR ではコードを変えない
- 前提: [ADR 0042](0042-technology-policy.md)（判断は Rust、境界は少なく細く）、[ADR 0041](0041-shell-state-machine-in-rust.md)（殻の処理は `shell-core`）、[ADR 0062](0062-windows-candidate-window.md) §5.4（開けなくても常駐する）、[ADR 0064](0064-session-key-and-version-skew.md)（接続と版の違い）、[ADR 0077](0077-macos-lm-cage.md)（檻役）
- 改める: ADR 0041 §2.2（`EngineGate` の置き場所）、[ADR 0004](0004-phase2-macos.md) §4.2（エンジンの C の口の契約）、ADR 0077 §3.5（檻役の口を渡す関数の名前）。効くのは実装の PR から
- **判断の置き場所: Rust。エンジンをいつ開く・開き直す・閉じるか、開けない間に何を返すかは `ikari-engine` の `host` が決め、Swift と Windows の宿主は OS の口（XPC、パイプ、プロセスの終了）だけを持つ**
- 関連: #772（B2・D3）、#773（`shell-core` の分割。§6.2）、#51、#414、#99

この ADR は、#772 の本文とコードを読んで書いた。非公開レビューの本文は見ていない。実装の PR で、レビューの修正案と照らす。

## 1. 分かったこと（2026-12-28。main = 3da16eb2）

### 1.1 宿主の判断（B2）

「宿主」は、エンジンを持って要求を渡すプロセスの側（macOS は `IkariEngineService`、Windows は `engine-host`）。

| 判断 | macOS（Swift） | Windows（Rust） | 状態 |
| --- | --- | --- | --- |
| 寿命の門（処理中の数、閉じたら断る、上限まで待つ） | `EngineGate.swift` | `shell-core` の `EngineGate` | 同じものが 2 つ。同じ内容のテスト 4 件も両方にある |
| 開き直し（前の試みから 2 秒） | `openIfDue`、`reopenInterval` | `slot.rs` の `Opener`、`REOPEN_INTERVAL` | 同じものが 2 つ |
| 開けない間の返事 `ENGINE_NOT_READY` | `notReady`（スキーマの版 `1` を手書き） | `ikari_engine::not_ready_reply` | 同じものが 2 つ |
| 使わないモデルを降ろす既定の秒数（300） | `defaultIdleUnloadSeconds` | `run.rs` の `IDLE_UNLOAD_SECS` | 同じ値が 2 つ |
| LM の既定 | 入 | 切 | **わざと違う**。揃えない |
| `Shutdown` を受けたら閉じて終わる | する | しない（`Ack` を返すだけ） | **わざと違う**（ADR 0064 D4）。揃えない |
| 閉じるときの待ち | 門で 5 秒まで | 接続のスレッドを待つ（`run_host`） | OS の形が違う |

- ADR 0041 は `EngineGate` を `shell-core` に移すと決め、Rust 版はできたが、**macOS はまだ Swift 版を使っている**。Rust 版を使っているのは `slot.rs` だけ。
- `IkariEngineService` が protobuf を読むのは、設定（`EngineConfig`）、`notReady`、`isShutdown` の 3 か所だけ。`isShutdown` は、`Shutdown` を探すために**すべての要求をもう一度復号している**（エンジンの復号とは別）。

### 1.2 手で合わせる定数（D3）

| 値 | ある場所 | ずれたときに気づけるか |
| --- | --- | --- |
| 檻役の取り決めの版（3） | `lm` の `cage.rs`、`LMCageBroker.swift` | **気づける**。`cage.rs` のテストが Swift の行を照らす |
| 檻役の名前の口の語（`op`・`v`・`endpoint`） | 同上 | 気づけない（LM が使えなくなるだけで、表に出にくい） |
| 文脈の上限 2000 | `engine`、`shell-core` に 2 つ（`codec`・`machine`）、`IkariXPC` | 気づけない |
| 確定した表記の上限 2000（英語の文脈のたまり） | `engine` の `MAX_SURFACE_CHARS`、`shell-core` の `EnglishContextPool::MAX_SCALARS` | 気づけない |
| 読みの上限 256、再変換の上限 64 | `engine` と `shell-core`（`shell-core` の中にも 2 つずつ）。256 は `IkariXPC` にも | 気づけない |
| OS から読む文脈の長さ（左 2000、右 200） | `ClientAccess.swift`、TIP の `edit.rs` | 気づけない |
| スキーマの版（1） | `proto` と、Swift に 4 つ: `IkariXPC/EnvelopeCodec.swift`、`IkariEngineService/main.swift`、`IkariSettings/Bridge/BridgeClient.swift`、`IkariSmoke/AdminE2E.swift` | 気づけない |
| 要求 1 つの大きさの上限（256 KiB） | `engine` の `MAX_REQUEST_BYTES`、`BridgeClient.swift` | 気づけない |
| 変換と管理の待ちの上限 | `shell-core` の `timeouts.rs`、`IkariXPC/EngineClientTypes.swift`（変換は smoke、管理は smoke と設定アプリが使う） | 気づけない |
| LM の待ちの式（30ms・6ms・300ms） | `core` の `LmBudget`、`shell-core` の `timeouts.rs`、`IkariXPC/EngineClientTypes.swift` | 気づけない |

`LMCageBroker` の 3 秒（口を待つ上限）と 5 秒（取り直しの間隔）は、**対になる Rust の値がない**。二重ではなく、Swift だけにある未計測の値。

## 2. 問題

1. 寿命の門は、解放後の使用（#51）を防ぐ所。2 つあると、片方だけ直して気づかないおそれがある。
2. 定数のずれは、コンパイルでもテストでも見つからず、「LM が付かない」「文脈が短い」のような形で出る。
3. OS で**わざと違う**所（LM の既定、`Shutdown`）が、たまたま違う所と見分けにくい。

## 3. 決定 1: 宿主の判断を `ikari-engine` の `host` に集める（案 A）

- `EngineGate`、`EngineSlot`、`ConnectionSlot`、開き直しの間隔、降ろすまでの既定の秒数を `engine/src/host/` に移す。`shell-core` の `gate.rs` と、`engine-host` の `slot.rs` は消す。
- **`shell-core` ではなく `engine` に置く**（ADR 0041 §2.2 を改める）。使うのはエンジンを持つプロセスだけで、`shell-core` は殻と TIP（各アプリに入る DLL）の部品。`shell-core` に残すと、`engine-ffi` が門のためだけに殻の状態機械の crate に依存する。
- `EngineSlot` に 2 つ足す。
  - `close(上限)`: 新しい要求を断り、処理中を待ってからエンジンを落とす。上限を超えたら落とさずに残す（今の Swift と同じ）。**待つのは `EngineSlot` を通した要求だけ**で、`ConnectionSlot` が取った接続の要求は待たない（門の外で呼ばれる）。macOS は接続を取らないので全部を待てる。Windows は `close` を使わない。この約束をコードの説明にも書く。
    - `ConnectionSlot` の要求も門に通す案は採らない。Windows は接続のスレッドを待ってから落とすので、もう足りている。通すと、要求のたびに全アプリ共通の錠を 2 回取ることになり、得るものがない。
  - 開いていなければ開き直しを試み、開いているエンジンで処理を呼ぶ口（檻役の口を渡すのに使う）。
- **わざと違う 2 つは、宿主が選ぶ値として残す。** LM の既定は、宿主が渡す設定。`Shutdown` で終わるかは、`engine-ffi`（macOS 専用の口）だけが見る。`host` は OS を見て分岐しない。
- Windows の終わり方（受け口を閉じ、接続のスレッドを待つ）は変えない。

### 3.1 C の口（契約）

今の `ikari_engine_open`・`handle`・`close`・`attach_lm_cage`・`schema_version` を、次の 4 つに置き換える。古い口は残さない（呼び手は `IkariEngineService` だけ。`schema_version` は Swift から呼ばれていない）。`ikari_buf_free` はそのまま。

| 口 | 約束 |
| --- | --- |
| `ikari_engine_host_new(データの場所)` | 宿主を作り、最初の 1 回を開く。**開けなくても宿主を返す。開く途中の panic も「開けなかった」に数え**、次の要求で開き直す。NULL は、引数が使えないときだけ。設定（LM は入、300 秒）は Rust が組む |
| `ikari_engine_host_handle(宿主, 要求, 長さ, &after)` | 必ず返事を返す（開けなければ `ENGINE_NOT_READY`。宿主が NULL でも同じ）。`after` は「続ける」か「返事を届けたら閉じて終わる」。**要求が `Shutdown` なら必ず後者**（下の約束） |
| `ikari_engine_host_attach_lm_cage(宿主, 口, 署名要件)` | 今と同じ。開いていなければ偽を返し、殻が渡し直す |
| `ikari_engine_host_close(宿主)` | 閉じた、上限を超えて残した、閉じる物がない、のどれかを返す。待ちの上限（5 秒）は Rust が持つ |

- **宿主を解放する口は作らない。** `close` が落とすのは中のエンジンだけで、宿主の入れ物はプロセスの終わりまで残す。別の接続の要求が `close` のあとに届いても、解放済みの場所を触らない。プロセスに 1 つなので、残る量は問題にならない。
- `after` を決めるのは Rust、返事を送って 0.1 秒後に `exit` するのは Swift。返事を確実に届けるのは輸送の仕事だから（今の理由と同じ）。
- **`Shutdown` なら、次のどの場合も終わる（今と同じ）。** スキーマの版が違う、エンジンが開いていない、宿主が NULL。版の違いを先に見て断ると、入れ替えたあとに古いエンジンが残り続ける。
- **開く途中の panic は、エンジンを開く手段の中で捕まえる**（最初の 1 回も、開き直しも）。今は、FFI が捕まえて NULL を返し、Swift が 2 秒後の要求で開き直している。宿主ごと NULL にすると、この戻り道がなくなる。
- `ikari_engine_open` が呼んでいる `install_crash_handlers` は、`ikari_engine_host_new` の最初に移す（最初の 1 回を開く前。落とすと、落ちた記録が残らない）。
- `Shutdown` を探すための復号は、小さな要求の上限（`MAX_REQUEST_BYTES`）までに限る。取り込みの大きな要求は `Shutdown` になりえない。
- これで `IkariEngineService` は protobuf を読まなくなるので、`IkariProto` への依存を外す。

### 3.2 Swift に残るもの

XPC の受け付け、相手の署名要件、データの場所（Sandbox の中で本当のホームを得る `getpwuid`）、檻役の口の受け渡し、`exit`。どれも OS の API か輸送。`EngineGate.swift` と `EngineGateTests.swift` は消す（同じ 4 件が Rust にある）。`IkariEngineServiceTests` のテストはこれだけなので、`Package.swift` の testTarget も消す。

### 3.3 踏みやすい所

- **`Package.swift` は、ヘッダに `ikari_engine_attach_lm_cage` という文字列があるかで檻役の口を有効にしている。** 名前を変えると、エラーも出ずに LM が付かなくなる。この判定は同じ PR で消す（古い XCFramework は `check` が落とすので、もう要らない。#154）。
- `engine-ffi/src/lib.rs` のテスト `header_declares_every_exported_function` は、口の名前の一覧を手で持つ。新しい 4 つに直す。
- XCFramework なしの `swift build` では、`IkariEngineService` は空の返事を返す形にする（組み立てが通ることだけを保つ）。

## 4. 決定 2: 定数は「1 つにする」を先に、できない所は「照らす」

上から順に当てはめる。

1. **Rust どうし → 定義を 1 つにする。** 読み 256、文脈 2000、確定した表記 2000、再変換 64、要求 1 つの大きさ 256 KiB は、口の約束なので `ikari-proto`（`SCHEMA_VERSION` と同じ所）の `limits` に置き、`engine` と `shell-core` が使う。返事を検証するための緩い上限（512 など）は `shell-core` だけのものなので移さない。
2. **Rust の静的ライブラリをリンクしている Swift → 動くときに Rust から受け取る。** OS から読む文脈の長さ（左 2000、右 200）は `shell-core` に置く。TIP はそのまま使い、macOS は `shell-ffi` の口 1 つで受け取る。
3. **リンクしていない Swift（`IkariXPC`、smoke）→ Swift の中で 1 つにしてから、文字のまま持ち、Rust のテストで照らす。** 檻役の版で今やっている形を、名前の口の語、スキーマの版、要求の大きさ、変換と管理の待ちの上限、LM の待ちの式、読み・文脈・文節の上限に広げる。置き場所は `IkariXPC` とし、同じ値を使う設定アプリと smoke もそこを見る（設定アプリは Rust をリンクしているが、smoke と共有するため）。`IkariEngineService` の写しは決定 1 で消える。以後、テストなしの写しは足さない。
4. **同じ crate を共有できない Rust どうし → 両方に依存する所のテストで照らす。** LM の待ちの式の Rust の 2 つは、`core` と `shell-core` の両方に依存する `engine-host` のテストで比べる。`shell-core` を `core`（辞書と変換）に依存させない。
5. **片方にしかない値 → 動かさない。** `LMCageBroker` の 3 秒と 5 秒は Swift に残す。理由: 口（`xpc_endpoint_t`）を取れるのは殻だけで、Windows に同じ仕組みがなく、Rust に移すと境界が 1 つ増える。未計測なので、`docs/unmeasured-values.md` に載せる。

**値はどれも変えない。** 数え方の違い（OS は UTF-16、`shell-core` は見た目の文字、エンジンはコードポイント）もそのまま。

## 5. 却下した案

| 案 | 却下の理由 |
| --- | --- |
| B: Swift の門を残し、値だけ照らす | いちばん安いが、寿命の門が 2 つのまま。値が合っていても、手順の違いは見つからない |
| C: Rust の門の `enter`・`leave` を C の口に出す | 口が増え、順番を守る責任が Swift に残る（ADR 0042 の「境界は細く」に反する） |
| D: 宿主のための新しい crate を作る | 使うのは `engine` に依存する 2 つだけ。crate を分ける利点がない |
| E: `EngineSlot` を `shell-core` に置く | `shell-core` が `engine` に依存し、TIP の DLL に辞書と変換が入る |
| F: Rust から Swift の定数のファイルを生成する | 残る写しは十数個で、めったに変わらない。生成の道具と鮮度の検査を持つより、照らすテストのほうが安い。写しが増え続けたら見直す |
| G: 檻役の名前の口から版をなくす（あとの `hello` でも版を見るため） | 入れ替えの直後に古い檻役が残っていると、殻が古い口をつかんだまま離さず、LM が戻らないおそれがある。今は断られて接続を閉じ、5 秒後に取り直す |

## 6. 実装の進め方

PR を 3 つに分ける。どれも 0.1.0 のあとに始める（§9 の Q1）。

| PR | 中身 | 動きの変化 | 確かめ方 |
| --- | --- | --- | --- |
| 1 | `engine::host` を作り、門と置き場所を移す。`engine-host` を付け替える | なし | 今の `slot`・`gate`・`run` のテストがそのまま通る。`close` のテストを足す |
| 2 | C の口を置き換え、`IkariEngineService` を薄くする。`Package.swift` の判定を消す | なし（下の 2 点を除く） | `engine-ffi` のテスト、実機（§6.1） |
| 3 | 定数（§4）。未計測の値の一覧に足す | なし | 照らすテスト。片方の値を変えると落ちることも 1 度確かめる |

- 2 は 1 のあと。3 は独立。
- 開いている PR と重なる（2026-12-28）: #861（`engine-host` の `run.rs`・`main.rs`・`settings_pipe.rs`）、#684（`engine/src/lib.rs`）。先に入ったほうに合わせる。
- 2 の小さな変化は 2 点。開き直しの 2 秒に、Mac が眠っていた時間を数えなくなる（目覚めた直後に最大 2 秒遅れる）。閉じるときの 5 秒は、時計を直しても伸び縮みしなくなる。

### 6.1 実機で確かめること（PR 2）

1. インストールして、変換できる。LM が `ready` になる（§3.3 の罠）。
2. エンジンのロックを別のプロセスが持つ間は、かなの候補が出る。放したら、エンジンを起動し直さなくても変換が戻る。
3. `engine.*` の設定を変えると、エンジンが終わって起こし直され、直前の学習が残っている。

2 と smoke は、ユーザーの ikari が一時的に変換できなくなるので、流す前に了解を取る。

### 6.2 `shell-core` の分割（#773）との関係

- 門は、分割の前なら PR 1 で `shell-core` から抜ける。分割が先になっても、門はどちらの核にも入れず `engine` に移す。
- OS から読む文脈の長さ（§4 の 2）は、TIP が使うので**入力の核**に置く。`timeouts.rs` をどう分けるかは #773 の ADR で決め、照らすテストは移った先を見る。

## 7. 得るものと失うもの

- 得る: 寿命と開き直しの直しが 1 か所で両 OS に効く。Mac のテストで macOS の宿主の判断まで確かめられる。Swift の復号が消え、大きな要求では `Shutdown` を探さなくなる（小さな要求では、Rust がもう一度読む）。定数のずれが `check` で落ちる。
- 失う: `engine` の役割に「宿主の寿命」が加わる。写しを照らすテストは Swift の行の書き方に依存するので、書式を変えただけでも落ちる（直すのは 1 行で、黙ってずれるよりよい）。

## 8. 残る懸念

- macOS の終わり方は学習の保存に関わる。Rust の門のテストはあるが、XPC と `exit` を通した流れは実機でしか確かめられない。
- 閉じるときの 5 秒は暫定の値。**これは処理中の要求が終わるのを待つ上限で、学習の保存は 5 秒で切れない**（`Shutdown` の保存は返事の前、エンジンを落とすときの保存は待ちのあと）。処理中の要求が 5 秒を超えたら、今と同じく、エンジンを落とさずにプロセスが終わる。`Shutdown` の保存のあとに記録された学習は、そのとき失われる。
- 設定アプリの中継の許可リスト（`RelayPolicy.swift`）も `shell-core` の写しだが、種類が増えるとコンパイルが止まる作りで、本物の関所は Rust にある。この ADR では触らない。

## 9. 決定済み（ユーザー、2026-12-28）

- **Q1: いつ実装するか → 3 つの PR とも 0.1.0 のあと。** 今、利用者に見える不具合はなく、PR 2 は学習の保存とエンジンの終了に触るので、配布の直前に入れる利点が小さい。
- **Q2: 閉じるときの待ち 5 秒（未計測）→ そのまま Rust に移す。** 置き場所の変更と値の変更を同じ PR に混ぜない。見直すなら、処理中の要求が終わるまでの時間を測ってから別の PR で決める。
