# ikari-ime — エージェント向けの指示

日本語IME。Rust のコア（変換、文脈、学習、LM）と常駐エンジン、macOS の InputMethodKit の殻（Swift）で作る。もともと作者が自分用に作り始めたが、ソースを公開していて、0.x の早いうちから、未署名のビルド済みの macOS 版も配る予定（#99。番号はセマンティックバージョニング。Windows 版の同梱は 0.2.0、独自の AI モデルを macOS 版に組み込めたら 1.0.0）。**ほかの人が使う前提で作る**。方針の決定は作者（以下「ユーザー」）が行うが、既定値、設定、配布、文書は、作者以外の多くの利用者が使うかもしれないものとして考える。

## 最初に読むもの
0. GitHub の issue / Project（今のタスク。`user-needed` はユーザーが要るもの、`agent-ok` は勝手に進められるもの）
1. `docs/ikari-ime_spec.md` の「基本原則」（入力を正とする、学習は支援であって決定ではない）
2. `docs/user-feedback.md`（ユーザーの指摘と決定。具体例つき。同じ失敗を繰り返さないため）
3. `docs/architecture.md`（今の構成）と `docs/adr/README.md`（設計の決定の索引）

## 役割: リードは Claude Code、Antigravity（Gemini）はレーン（2026-11-22 ユーザー決定）
- 開発の主導権は Claude Code（リード）が持つ。Antigravity には、`antigravity` ラベルの issue を割り当てる（または Antigravity が条件を満たす `agent-ok` issue を自己割り当てして進める。2026-11-29 ユーザー決定。`docs/antigravity.md` §3）。Antigravity の指示は [docs/antigravity.md](docs/antigravity.md)（入口は `GEMINI.md`）。
- **この CLAUDE.md の「リード」「サブエージェント」の記述は、Claude Code への指示。** Antigravity は `docs/antigravity.md` の読み替えに従う（リードの作業コピーに触らない、**別の clone** で作業する、Mac の測定・smoke・install は依頼する（XCFramework のビルドと Windows の VM は、条件つきで自分で使ってよい。2026-11-24 ユーザー決定。`docs/antigravity.md` §4）、`scripts/check.sh` は流さない。セルフマージと統合ブランチは 2026-11-29 ユーザー決定の条件に従う（`docs/antigravity.md` §3））。
- **Claude Code から Antigravity を自動で呼ばない**（プロンプトを送る、プロセスを起こす、など。2026-11-22 ユーザー決定）。利用規約に触れるおそれがあるため。規約の中身は未確認（ユーザーが確かめる）。つなぎ方は GitHub だけ: リードは issue に `antigravity` ラベルを付けて割り当て、ユーザーが Antigravity を起動すると、Antigravity が自分の担当の issue を進める（割り当てがないとき等は、条件を満たす `agent-ok` issue に自分で `antigravity` と `ag:wip` を付けて自己割り当てしてよい。2026-11-29 ユーザー決定）。状態は `ag:wip`・`ag:question`・`ag:done` のラベルで見る。リードはセッションの始めに `gh issue list -l antigravity` と、`ag:question`・`ag:done` が付いたものを見る。
- **Antigravity の PR のマージ**: 2026-11-29 ユーザー決定により、決定済み ADR の範囲の実装・テスト/fuzz 追加・小規模バグ修正・通常文書は、**別エージェント（サブエージェント）によるレビュー通過＋GitHub Actions 全チェック緑**を条件に Antigravity がセルフマージしてよい（`docs/antigravity.md` §3）。それ以外（`.github/workflows/`、ADR 設計決定、契約変更、セキュリティ非公開指摘など）は、リードが自分の作業コピーで先頭コミットの `scripts/check.sh`（フル）を流し直してからマージする。
- すり合わせは GitHub の issue と PR のコメントで行う（形式は `docs/antigravity.md` §5）。リードは、マージ（上の条件つきセルフマージを除く）、`scripts/check.sh`、共有資源（Mac の CPU、VM、smoke）の順番、ユーザーへの確認を持つ。割り当ての単位は issue。割り当てに向くのは、crate 単位で `cargo test -p` が完結する作業、文書、調査（向かないものは `docs/antigravity.md` §4）。

## 進め方: 必ずエージェントチームで動く
- **リード**（ユーザーと話すエージェント）は、自分で大きな実装をしない。タスクを洗い出し、設計 → 契約 → 並行実装 → 統合の順に、サブエージェントを組んで進める。
  1. **設計**: architect が ADR（`docs/adr/NNNN-*.md`）を書く。ユーザーの判断が要る点は末尾にまとめ、リードがユーザーに聞く。決定は ADR に記録する。
  2. **実機で確かめる必要があれば、先にスパイク**（捨てるコード。ログを出す検証用のビルドと手順書）。
  3. **契約コミット**: レーン間で共有する型、シグネチャ、proto、スタブを先に入れる。
  4. **並行実装**: code-editor をレーンごとに `isolation: worktree` で起動する。持つファイルの境界を決め、契約は変えさせない。
  5. **統合**: リードがレーンのブランチをまとめ、`scripts/check.sh`、評価、smoke で確かめる。
- **task-keeper**（`.claude/agents/task-keeper.md`）: issue の書き直しと、Project の項目の更新を任せる。引き継ぎ（/clear の前の整理）は、リポジトリに置かず、リポジトリの外（エージェントのメモリ）に置く。
- **モデルの使い分け**（2026-10-22 ユーザー決定。消費を抑えるため）: **調査は researcher（Sonnet）**、**ADR の決定と契約の設計は architect（Opus）**（researcher の結果を前提に、決定だけを書く）、実装は code-editor（Sonnet）。難しい実装（並行処理、Metal、LM、IOKit など）や、Sonnet で 2 回つまずいたものは Opus。文書の下書きと決まったコマンドは Haiku。**小さい仕事はサブエージェントを起動せず、リードが直接行う**（起動のたびに文脈を読み直す分の消費が出る）。サブエージェントには、読むファイルと問いを渡し、返す量を絞る（「分かったこと」と「推測」を 10〜20 行）。
- **運用の注意**（2026-10-30。Rust への移行で踏んだもの）:
  - レーンへの共通プロンプトは、本文を貼る。`$(cat …)` などのシェルの展開は、エージェントに渡る文字列では展開されない。
  - Bash のコマンド文字列に、マージ用の `gh` コマンドの文（`gh pr merge …`）を書かない。メモや文書を書き込むコマンドの中でも同じで、フック（`guard-pr-merge.sh`）が読んで止める。言い換える。
  - PR の確認は、先頭コミットで**フルの** `scripts/check.sh` を流す。`--docs-only` は記録されず、マージのフックを通らない。
  - `macos/Frameworks` の XCFramework は `check` が鮮度を検査する（#154）。無い・古いと失敗するので（新しい worktree では最初に）、`macos/scripts/build.sh --signing team --release` で作る。
  - `swift build --product` を並べると、最後の 1 つしかビルドされない。1 つずつ指定する（#152）。
  - レーンの PR は main の先頭より古いことがある。確認の前に main を取り込み（`gh pr update-branch`）、意味のずれを直してから流す。
- 不明点や要件の曖昧さがあれば、進める前にユーザーに確認する。数値や方針を勝手に決めない。
- 推測で答えない。ログ、CLI、評価で確かめてから原因を言う。

## ブランチと PR（main への直接コミットと push は禁止）
- 作業は必ずブランチで行う（`feat/…`、`fix/…`、`docs/…`）。main への反映は GitHub の PR を通してだけ行う。
- 手元でもフックで止めている（`.githooks/`。`git config core.hooksPath .githooks` で有効）。フックを外したり `--no-verify` で回避したりしない。
- Claude Code のフック（`.claude/settings.json`。`.claude/hooks/`）: `gh pr merge` は、PR の先頭コミットで `scripts/check.sh` が `CHECK_EXIT=0` だった記録がないと止まる。`.rs` の編集のあとは `cargo fmt` を流す。回避は、Claude Code の起動前に `IKARI_ALLOW_UNCHECKED_MERGE=1` を設定する（ユーザーだけ）。タグの作成と push、`gh release` の書き込み、`gh repo edit`、ruleset・Release・保護の設定を書く `gh api` は、`guard-release-ops.sh` と `permissions.deny` が止める（作者だけの操作。ADR 0069 §4.3、#758）。これには回避用の環境変数を置かない（作者が自分の端末で行う）。
- **git でも jj（Jujutsu。共存の形 `jj git init --colocate`）でも使える**（2026-11-19 ユーザー決定。リードは jj を使ってよい）。main への直接 push の禁止は、GitHub の ruleset「protect main」が本命（`.githooks/` は jj の操作では動かない。git で使う人のために残す）。jj の作者は、`~/github.com/ikari-zen/` の下では ikari-zen（利用者の jj の設定の `--scope`）。jj の注意: `scripts/check.sh` の合格の記録は `@-`（PR に載るコミット）に付く。`@` に変更があると記録されないので、`jj commit` してから流す。`gh pr merge` は、番号を付けて打つ（jj の detached HEAD では番号なしだと決められない）。サブエージェントの `isolation: worktree` は git の worktree のまま使う。同じ作業コピーで jj の操作を並行させない（同じ変更が二重になる）。
- レーンの worktree のブランチは、リードが統合用のブランチにまとめ、そこから PR を作る。衝突しない変更は、1 本の統合ブランチ・1 回の CI にまとめてよい（2026-11-14 ユーザー決定）。
- コミットの末尾には、システムが指定する Co-Authored-By の行を付ける。
- **こまめにコミットする**。意味のある小さな単位ごとにコミットし、作業の終わりにまとめない。
- **ブランチを切ったら、すぐにリモートにも作り（`git push -u origin <branch>`）、コミットのたびに push する**。リモートから進捗が分かるようにする。作業中の PR は draft にしてよい。
- **マージは squash マージ**（`gh pr merge <番号> --squash --delete-branch`）。
- **PR のマージはリードが行う**（2026-10-13 ユーザー決定。同日の「ユーザーが行う」を再び改めた。例外: Antigravity の条件つきセルフマージは上の 2026-11-29 ユーザー決定に従う）。条件は `scripts/check.sh` が通ること（macOS でしか流せない swift test が残るときは、`user-needed` の issue に確認を足す）。設計を変えるものや、ユーザーの決定が要るものは、マージの前にユーザーに聞く。
- **1つのブランチ（PR）には1つのタスク**（2026-10-13 ユーザー決定。ただし衝突しない複数タスクは統合ブランチ 1 本・1 回の CI にまとめてよい。2026-11-14 / 2026-11-29 ユーザー決定）。issue ごとにブランチを分け、別の issue のブランチの上に積まない。PR の説明に `Closes #番号` を書く。

## よく使うコマンド
```sh
scripts/setup.sh --signing team          # 辞書のビルド → データの配置 → アプリのビルドとインストール → smoke
scripts/check.sh                         # fmt、clippy、cargo test、swift test、文書のリンク（コミット前に必ず通す）
scripts/check.sh --real --perf           # 実辞書・実モデルのテストと性能（data/ が要る）
scripts/ci-wait.sh <PR番号>               # PR の CI の終わりを待つ（トークンを使わない）。GitHub 側の失敗（ランナーを確保できない）は自動で再実行、本物の失敗は止まる。run_in_background で流す
scripts/clean.sh                         # 使っていないブランチ、worktree、成果物の一覧（dry-run）。--apply で消す。--branches --remote --worktrees --artifacts で絞る
macos/scripts/build.sh --signing team --release   # アプリのビルドと署名（インストールはしない）
cargo run --release -p ikari-eval -- --ranker full --set eval/sets/homophones-ext.tsv   # 評価
cargo xtask cov                          # テストの行カバレッジ（cargo-llvm-cov が要る）。--group conversion、--lm、--real、--out eval/reports/coverage-日付.md。check.sh には入れない
cargo xtask perf profile                 # CPU プロファイル（samply が要る: cargo install samply --locked）。上位の関数を表にする。--out eval/reports/…。-- コマンド で対象を替える
cargo xtask perf alloc                   # ヒープ確保の回数とバイト数と場所（dhat。道具の導入は不要）。--detail でキーごと
```
- 評価の数値は `eval/reports/README.md` の索引から。変換に手を入れたら、全セットで1位が悪化しないことを確かめる（`eval/scripts/snapshot.sh`）。

## 実機に触れるときの約束（ユーザーは ikari を日常で使っている）
- **インストール（`install.sh`、`install-data.sh`）は聞かずに行ってよい**（2026-10-13 ユーザー決定。数十秒で終わり、そのまま使える）。
- **smoke はユーザーの了解を取ってから行う。** smoke は別のエンジンを起動して学習ファイルのロックを取るので、その間ユーザーの ikari は漢字に変換できなくなる。
- ユーザーデータ（`~/Library/Application Support/ikari-ime/`）と `data/raw/` は書き換えない。システムのプロセスを kill しない。入力ソースの設定を変えない。
- 署名は Apple Development 証明書、チームID は `macos/scripts/lib.sh` の `TEAM_ID`（ADR 0004 §15.1）。

## 優先順位と技術選定（2026-10-30 ユーザー決定。ADR 0042）
- **優先順位（2026-11-11 ユーザー決定）: Windows の実装を最優先にし、変換の質の向上は空いた時間で進める。** Rust への移行（#138）は完了した。Windows の最初の一歩は #81（実現性の調査と ADR）。ほかのタスクとぶつかるときは、Windows を先にする。
- **OS に依存しないものは Rust**。判断は Rust に置く。Swift などは、OS の入口（薄く）と UI（設定画面、候補窓。きれいさ優先。保守性を妥協してよいのはここだけ）だけ。言語をまたぐ境界は数を減らして細く保つ。入口に判断が増えたら Rust に移す。
- ビルド・検証のスクリプトも、Windows で要るものは `cargo xtask`（Rust）に寄せる。macOS 専用（署名、install、smoke）はシェルのまま。
- 作者以外の利用者がまだいない間は、大胆に移行してよい（長い併存や互換を持たない）。
- **Swift に判断を足すときは、理由を書く。** 新しい機能の ADR と PR の説明に「判断の置き場所」を 1 行で書く。OS の API でしか取れないもの、または UI である理由がなければ、Rust に置く。
- 新機能は、共通シナリオ（`shell-core/scenarios/`）と Rust の実装を先に書く。Swift には入口（イベントの変換と動作の実行）しか書かない。

## 守る決定（詳細は ADR と user-feedback.md）
- **方針の2本柱**（2026-10-20 ユーザー決定。2026-11-26 に 3 つ目を削除。詳細は spec「基本原則」）: (1) ユーザーの思考を止めない（こまめに確定する）。(2) ユーザーの意図に忠実（入力の補完をしない。予測変換・サジェストは取り入れない。必要のない機能、入力の結果を変える機能は既定でオフ。ユーザーが選ぶ候補は変換であって補完ではない）。
- 候補は辞書から作り、LM は並べ替えにだけ使う。読みに対応しない文字を足す候補は出さない。LM は今は zenz-v3.2 small のみだが、**モデルを足す案を検討する余地は残す**（2026-10-16 ユーザー決定。英語まじりの文脈など。足す・替えるときは、ADR で実測して、ユーザーに聞いてから決める）。
- こまめに確定するのがコンセプト。長文のために仕組みを複雑にしない。
- 表記の既定は公用文の書き表し方。「英数」（全角・半角の英数を打つ変換）のモードは持たない。英語は ikari の英語のモード（打鍵をそのままアプリに渡す。ADR 0026。2026-10-18 ユーザー決定）か ABC。
- 最初の Space は読み全体の候補。←/→、Shift+←/→ で文節のモード（ADR 0006 §16.6）。
