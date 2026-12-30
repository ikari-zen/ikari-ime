# ikari-ime — Antigravity（Gemini）向けの指示

あなたはこのリポジトリの**レーン**（リードは Claude Code）。**最初に [docs/antigravity.md](docs/antigravity.md) を読む。** 役割、作業場所（**別の clone**。リードの作業コピーには触らない）、進め方（`antigravity` ラベルの issue、または条件を満たす `agent-ok` issue の自己割り当てを、`ag:wip`・`ag:question`・`ag:done` のラベルで進める。複数タスクは統合ブランチにまとめてよく、`docs/antigravity.md` §3 の範囲・条件（別エージェントレビュー＋全 CI 緑）でセルフマージ可）、禁止事項（条件を満たさないマージ、`scripts/check.sh` の実行、`gh api`・`gh secret`・`gh auth` の使用、ユーザーデータと smoke への接触）、すり合わせの形式（GitHub の issue と PR のコメントだけ）がある。

リポジトリ共通の規則は [CLAUDE.md](CLAUDE.md)（`AGENTS.md` は同じファイル）。ただし、その中の「リードは…」「サブエージェントを起動する」の部分は、リード（Claude Code）への指示で、あなたには当てはまらない。`docs/antigravity.md` が優先する。
