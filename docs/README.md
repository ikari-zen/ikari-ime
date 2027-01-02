# ドキュメントの入口

ikari-ime（日本語入力メソッド）の文書の索引です。文書は日本語です。初めて読む人は、上から順に「利用者向け」「開発者向け」のどちらかを選んでください。

用語: 「ADR」は、設計の判断と理由を 1 件ずつ残した記録です。`#番号` は、このリポジトリの GitHub の Issue 番号です。「ユーザー」は、機能を使う人（方針の決定は作者が行うので、作者の決定を「ユーザー決定」と書いた文書もあります）。

## 利用者向け

| 文書 | 内容 |
| --- | --- |
| [../README.md](../README.md) | ikari-ime とは。ソースからのビルド、入力ソースの追加、アンインストール、プライバシー |
| [windows-user-guide.md](windows-user-guide.md) | Windows 版の導入・更新・アンインストール・困ったときの手順（下書き） |
| [antivirus-false-positive.md](antivirus-false-positive.md) | 未署名の配布物でウイルス対策ソフトの誤検出が起きたときの案内・本物の確かめ方・報告先（下書き） |
| [features.md](features.md) | 機能の一覧（実装済み、一部、予定） |
| [roadmap.md](roadmap.md) | 今後の計画と、公開の方針 |
| [proxy-download.md](proxy-download.md) | プロキシの下で元データを取得する手順 |
| [../SECURITY.md](../SECURITY.md) | 脆弱性の報告の方法 |

## 開発者向け

| 文書 | 内容 |
| --- | --- |
| [../CONTRIBUTING.md](../CONTRIBUTING.md) | 貢献の方針（Issue、Pull Request、fork） |
| [../CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md) | 行動規範 |
| [architecture.md](architecture.md) | 今の構成の地図（crate、プロセス、データの置き場所、スクリプト） |
| [security-design.md](security-design.md) | セキュリティ設計の地図（約束の線、信頼の根、領域ごとの決定への索引。ADR 0066〜0073。承認済み、実装はこれから） |
| [ikari-ime_spec.md](ikari-ime_spec.md) | 要件定義書。最初に「基本原則」を読むと方針が分かります |
| [adr/README.md](adr/README.md) | 設計の判断の索引（ADR） |
| [user-feedback.md](user-feedback.md) | ユーザーの指摘と、それを受けた決定（具体例つき） |
| [learning-retention-tools.md](learning-retention-tools.md) | 学習の保持（上限での刈り込み）の測定の道具の使い方（`ikari-eval retention`。#782。値は決めていない） |
| [unmeasured-values.md](unmeasured-values.md) | 計測なしの値が残っている場所の一覧（計測で決めたら消していく） |
| [mozc-trial-sweeps.md](mozc-trial-sweeps.md) | Mozc の辞書での、ラティスの辺の規則と、足す語彙のコストの掃引の表と、選んだ値の理由 |
| [history/README.md](history/README.md) | 検討の経緯（試したこと、やめた案とその理由） |
| [../CLAUDE.md](../CLAUDE.md) | AI エージェント向けの指示。作者の開発の運用も含みます |
| [../eval/reports/README.md](../eval/reports/README.md) | 評価の結果の索引 |
| [../macos/README.md](../macos/README.md) | macOS 版（Swift の殻、設定アプリ）の注意 |
| [coreai-cage-check.md](coreai-cage-check.md) | 取得した Core AI のモデルの置き場を実機で確かめる手順（ADR 0091） |
| [webwords-update.md](webwords-update.md) | 外来語の一覧の更新手順（保守者向け） |
| [publish-checklist.md](publish-checklist.md) | リポジトリを公開するときの手順書（保守者向け） |

## 調査と作業の記録（読まなくても構いません）

特定の時点の調査や作業の記録です。今の状態とは違うことがあります。

- [accuracy-breakdown-2026-10-16.md](accuracy-breakdown-2026-10-16.md)、[homophone-analysis-2026-10-17.md](homophone-analysis-2026-10-17.md)、[lm-regression-2026-10-16.md](lm-regression-2026-10-16.md): 変換の精度の調査
- [phase2-contract.md](phase2-contract.md)、[phase3a-checklist.md](phase3a-checklist.md)、[b28-lanes.md](b28-lanes.md)、[refactor-plan-2026-10.md](refactor-plan-2026-10.md): 開発の途中の契約、確認、計画
- [research/](research/steno-survey-2026-10.md): 入力方式の調査
- [research/license-redistribution-2026-11.md](research/license-redistribution-2026-11.md): 配布物同梱に向けた辞書・モデル・一覧のライセンスと再配布の調査（#242）
