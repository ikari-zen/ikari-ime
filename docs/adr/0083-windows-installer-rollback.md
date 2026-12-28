# ADR 0083: Windows のインストーラの失敗時の巻き戻し（ロールバック）を作るか

- 状態: 承認（案 B。2026-12-26 ユーザー決定）
- 日付: 2026-11-29
- 対象: [`windows/installer/ikari.iss`](../../windows/installer/ikari.iss)、[`xtask/src/check/installer.rs`](../../xtask/src/check/installer.rs)、[`windows/installer/README.md`](../../windows/installer/README.md)、[`docs/windows-user-guide.md`](../windows-user-guide.md)、[`docs/windows-real-device-check.md`](../windows-real-device-check.md)
- 前提: [ADR 0063](0063-windows-tip-dll-update.md)（版ごとの `tip\<版>\` フォルダと登録の向け直し）、[ADR 0066](0066-security-premises.md)（P1・R1・R2）、[ADR 0067](0067-windows-install-layout-and-launch-chain.md) §3・§4（固定パス配置と削除手順）、[ADR 0070](0070-update-and-vulnerability-response.md)（自動更新を持たない運用）、[ADR 0073](0073-secret-input-and-user-data.md) §4（エラー報告の除外）、[ADR 0080](0080-bundle-model-and-dictionary.md) §6・§7.3（同梱データ `data\` 約 750MB、通常版・オフライン版）
- 判断の置き場所: インストール手順の順序と退避・復元の制御は Inno Setup（[`windows/installer/ikari.iss`](../../windows/installer/ikari.iss)）、ACL 検査・プロセス停止・WER 除外は Rust（[`ikari-setup-helper`](../../windows/installer/helper/src/lib.rs)）、スクリプト規約の静的検査は Rust（[`xtask/src/check/installer.rs`](../../xtask/src/check/installer.rs)）。本 ADR 案ではコードや設定は変えない
- 関連: #646、#609、#636、#572、#99、[`docs/publish-checklist.md`](../publish-checklist.md) §4.9、#814（更新中の `AddFirewallRules` 失敗の件）

---

## 1. コンテキスト

Windows 版を他の利用者に配布する 0.2.0（#99）の前に、[`windows/installer/ikari.iss`](../../windows/installer/ikari.iss) で**ファイルを置いたあとの手順**（TIP 登録・ファイアウォール規則・自動起動・OS エラー報告の除外）が失敗したとき、自動で前の状態へ巻き戻す（ロールバックする）仕組みを作るかどうかを ADR で決める必要がある（#646、2026-11-23 ユーザー決定）。

なお、macOS 版の 0.1.x は dmg から `ikari.app` を配置する方式でありインストーラのスクリプトを持たないため、本件は Windows 版（0.2.0）の公開前の判断事項とされている（macOS 版の公開前は不要）。

---

## 2. 現状（コードと VM 確認で分かっている事実）

### 2.1 `ikari.iss` の失敗時の振る舞い

[`windows/installer/ikari.iss`](../../windows/installer/ikari.iss) の流れは、大きく「配置前の検査・準備」と「配置後の登録（`FinishInstall`）」の 2 段階に分かれる。

| 段階 | 主な処理（`ikari.iss`） | 失敗時の終了コード | 残る状態（コードおよび VM 確認結果） |
| --- | --- | --- | --- |
| **起動前〜準備** | `InitializeSetup`（管理者・SAC・ダウングレード確認）、`PrepareToInstall`（`{app}` 固定確認、`WorkDir` 作成） | `1` 等（Inno 標準） | `{app}` への変更なし |
| **配置前検査** | `WorkHelperPlaced` 後、最初の `{app}` 項目の `Check: AppDirReady` で `CheckAppDir`（`ikari-setup-helper.exe check-dir`） | `10`（`ExitUntrusted`） | **新しいファイルも削除の入口も残らない**（[項目 75](../windows-real-device-check.md) で VM 確認済み）。更新時は前の版がそのまま残る |
| **配置前掃除** | `StopEngines`（止まらなくても通知のみ続行）→ `RemoveStaleLmLibraries`（`backends\`、`llama*.dll`、`ggml*.dll` 削除）→ オフライン版のみ `RemoveDataChild`（`ikari-data.exe` 削除） | `11`（`ExitStepFailed`） | 掃除に失敗すると以降の `[Files]` は置かれないが、先に一部だけ消えたファイルがある場合がある（[項目 82(f)](../windows-real-device-check.md) で `ikari-data.exe` ロック時に終了コード `11` となり、0.0.1 の登録と `ikari-data.exe` が残ることを確認済み） |
| **配置後 ACL 検査** | `[Files]` 配置完了後、削除入口作成直前に `UninstallEntryAllowed`（→ `VerifyAppDir`）を評価し、`FinishInstall` 冒頭で再確認 | `10`（`ExitUntrusted`） | `VerifyAppDir` が `False` のときは削除の入口（`UninstallKey`）を作らず、`RemoveNewUninstaller` を呼ぶ（ただし `IsUpdate` 時は前の版の入口が指すため `unins000.*` を消さない）。**未確認**: 配置後の ACL 検査だけが落ちる経路は VM で作れず未確認（[項目 75](../windows-real-device-check.md)） |
| **配置後の登録 (`FinishInstall`)** | (1) `RegisterTip` → (2) `AddFirewallRules` → (3) `AddAutostart` → (4) `ExcludeFromErrorReporting` → (5) `RemoveOldTipVersions` | `11`（`ExitStepFailed`） | **最初の失敗で即打ち切り（巻き戻しなし）**。`VerifyAppDir` を通過しているため、**新しい版のファイル・`tip\<新版>\`・`unins000.*`・削除の入口（`DisplayVersion` = 新版）は残る**（[項目 76](../windows-real-device-check.md)、[項目 79・80](../windows-real-device-check.md) で VM 確認済み） |

### 2.2 各登録手順・データ保護の詳細（コードで確認した事実）

1. **`RegisterTip` と前の版の登録の扱い**:
   - [`windows/tip/src/com/register.rs`](../../windows/tip/src/com/register.rs)（`prior_registration`）および [`windows/tip/src/deploy.rs`](../../windows/tip/src/deploy.rs)（`cleanup_after_failed_register`）により、`DllRegisterServer` は事前に `InprocServer32` の有無（`PriorRegistration`）を確認する。
   - 新規（`Absent`）で `RegisterTip` 内部が失敗した場合は途中まで書いた COM / TSF 登録を `unregister()` で消す。更新（`Present` / `Unknown`）で失敗した場合は `Keep` となり、**前の版の `InprocServer32`・入力プロファイル・カテゴリがそのまま保持される**（VM [項目 76・80](../windows-real-device-check.md) で `RegisterTip` 失敗時に前の版 `tip\0.0.1` を指したまま残ることを確認済み）。
   - ただし、**`RegisterTip` が成功したあとの手順**（`AddFirewallRules`、`AddAutostart`、`ExcludeFromErrorReporting`）で失敗した場合は、`InprocServer32` はすでに新しい版 `tip\<新版>\ikari_tip.dll` を向いている。
2. **`AddFirewallRules` の挙動**:
   - [`windows/installer/ikari.iss`](../../windows/installer/ikari.iss)の `AddFirewallRules` は、最初に `RemoveFirewallRules` で既存 4 件（`ikari-engine-host.exe`、`ikari-lm-host.exe`、`candidate\ikari-candidate.exe`、`settings\ikari-settings.exe`）を削除してから、先頭から順に追加する。
   - **未確認（コード上の挙動）**: もし `netsh` が途中で失敗すると、前の版で入っていた規則が `RemoveFirewallRules` で消されたあと、失敗した exe 以降が入らない半端な状態で止まる（`netsh` の失敗自体は VM で未再現）。
3. **`RemoveNewUninstaller` の挙動**:
   - [`windows/installer/ikari.iss`](../../windows/installer/ikari.iss)の `RemoveNewUninstaller` は `VerifyAppDir` 失敗時にのみ呼ばれ、`if IsUpdate then exit;` で更新時は何もしない（前の版の削除入口が `unins000.*` を指しているため）。配置後の登録失敗（終了コード `11`）では呼ばれない。
4. **更新時に混在しうる状態と `schema_version`**:
   - 更新の途中（`RegisterTip` 失敗）で止まった場合、`tip\<旧版>\` とその登録は残る一方、`{app}` 直下の固定パス実行ファイル（`ikari-engine-host.exe` 等）および `data\`（約 750MB、ADR 0080）は**新しい版で上書き済み**となる（削除の入口の `DisplayVersion` も新しい版になる）。
   - [ADR 0063](0063-windows-tip-dll-update.md) §3.6 の契約上、`schema_version` が同じ間は古い TIP と新しいエンジンの組み合わせでも変換は動き続ける見込み（実機での失敗状態での実入力は**未確認**）。`schema_version` が上がった更新で途中停止した場合は、古い TIP は「エンジンなし（かな候補のみ）」で動作し、落ちたり固まったりはしない設計。
5. **利用者データの保護と手動の復旧手順**:
   - インストーラは各利用者の `%LOCALAPPDATA%\ikari-ime`（学習・ユーザー辞書・設定・取り込みデータ）に一切触れない（[ADR 0067](0067-windows-install-layout-and-launch-chain.md) §3.3）。
   - 終了コード `10`・`11` からの手動復旧手順は [`docs/windows-user-guide.md`](../windows-user-guide.md) §5.3 に記載済みであり、再実行による上書き復旧、および新規失敗時の `unins000.exe` による削除→再導入が VM [項目 79〜81](../windows-real-device-check.md) で確認済み（画面文言および GUI「設定 → アプリ」からの操作、更新失敗からの旧版インストーラ上書きは未確認）。
6. **静的検査 [`xtask/src/check/installer.rs`](../../xtask/src/check/installer.rs) の制約**:
   - `ikari.iss` に対して、許可された配置先（`{app}` と `{code:SetupWorkDir}` のみ）、`{tmp}` や `powershell` / `cmd.exe` の禁止、`Exec(` は `RunTrusted` 内の 1 か所のみ、`PREPARE_ORDER` / `INSTALL_ORDER` / `UNINSTALL_ORDER` の厳格な順序一致、`FinishInstall` の各手順が失敗時に後を打ち切ること等を検査している。

---

## 3. 検討した案

### 案 A: 配置後の失敗時に自動で元の状態へ巻き戻す（ロールバックを作る）

配置前の段階または `FinishInstall` 内で失敗したとき、その回のインストーラが行ったファイル配置・上書き・レジストリ／規則変更を自動で元に戻す。

#### A.1 置いたファイルの退避と復元

- **新規導入のとき**:
  - 退避は不要。失敗時に `tip\<新版>\`、`{app}` 配下に置いたファイル、`unins000.*`、および空になった `{app}` フォルダを削除する。
- **更新のとき**:
  - `[Files]` による上書き、および配置前掃除（`RemoveStaleLmLibraries`、`RemoveDataChild`）が走る**前**（`CheckAppDir`・`StopEngines` のあと）に、既存の `{app}` のうち**上書き・削除されうる固定パス資産と `unins000.*`**（`tip\` 以外のすべてのファイル・フォルダ：`ikari-engine-host.exe`、`ikari-lm-host.exe`、`llama*.dll`、`ggml*.dll`、`backends\`、`candidate\`、`settings\`、`ikari-data.exe`、`data\`、`LICENSE`、`NOTICE`、`THIRD_PARTY_*`、`unins000.exe`/`.dat`/`.msg`）を安全な場所へ退避する。
  - **退避先の制約（[ADR 0066](0066-security-premises.md) P1・R1）**: 利用者が書ける `%TEMP%` 等には置けない。Program Files 直下の `{commonpf64}\ikari-ime.backup` または作業用フォルダ `{code:SetupWorkDir}\backup`（親から ACL 継承、管理者のみ書き込み可）を使う必要がある。
  - **容量・時間・ロックの課題**:
    - [ADR 0080](0080-bundle-model-and-dictionary.md) §6 で `data\`（辞書とモデル約 750MB）を `{app}\data\` に同梱するため、退避・復元の方式によっては Program Files 側に追加で約 750MB〜1GB の空き容量が要る。同一ボリューム上の移動（`MoveFile` / `Rename`）を使えば I/O 負荷は抑えられるが、`StopEngines` が `EnginesRemain`（終了コード `3`）で返った場合など、`ikari-engine-host.exe` や mmap 中の辞書・使用中 DLL がロックされて**退避自体が失敗する**（またはコピー退避後に書き戻せない）ケースが生じる。
    - 配置が途中で失敗したときは、新しく置いた固定パスファイルと `tip\<新版>\` を削除し、退避先から元のファイルを書き戻す。成功時は `DeinitializeSetup` 等で退避先を削除する。

#### A.2 レジストリ・規則の復元

`FinishInstall` で失敗した段に応じて、そこまでに変更した機械全体（`HKLM`・ファイアウォール）の登録を元に戻す必要がある（`HKCU` には触れない）。

| 対象 | 配置前の事前保存（更新時） | 新規失敗時の巻き戻し | 更新失敗時の巻き戻し |
| --- | --- | --- | --- |
| **COM / TSF 登録**（`InprocServer32` 等） | 既存の `InprocServer32` 既定値（`{app}\tip\<旧版>\ikari_tip.dll` のパス）を取得し、信頼できるパスか検証して記憶 | `RegisterTip` 成功後の段で落ちたら `UnregisterTip`（`regsvr32 /u /s`） | `RegisterTip` 失敗時は `Keep` で既に残る。`RegisterTip` **成功後**の段で落ちたら、記憶した旧版の `tip\<旧版>\ikari_tip.dll` に対して `regsvr32 /s` を再実行して向け直す（**解除はしない**） |
| **ファイアウォール規則** | 既存の 4 規則の有無（将来版で対象が変わる場合に備え規則設定）を確認 | `RemoveFirewallRules` で入った分を削除 | `AddFirewallRules` の冒頭で一度消しているため、元の規則を再投入する（ただし失敗原因がセキュリティ製品等による `netsh` ブロックなら再投入も失敗しうる） |
| **自動起動（`HKLM64\...\Run`）** | 既存の `ikari-ime` 値の有無と文字列を取得 | `RemoveAutostart` で値を削除 | 元の値があれば書き戻し、元は無ければ削除 |
| **OS エラー報告の除外（`ExcludedApplications`）** | 既存の除外対象 exe の登録状況を確認 | 4 exe に対して `wer-include` | 元々未登録だった分だけ `wer-include`、元々登録済みだった分は残す |
| **削除の入口（`UninstallKey`）** | `UninstallKey` 配下の値（`DisplayVersion` 等）をすべて読み取って保持 | `UninstallKey` を丸ごと削除 | 新しい版で上書きされた `UninstallKey` の値を、保持した旧版の値で書き戻す（併せて `unins000.*` も退避から復元） |

#### A.3 `RemoveNewUninstaller` との関係

- 現在の `RemoveNewUninstaller`（`ikari.iss`）は、`VerifyAppDir`（ACL 検査）失敗時のみ呼ばれ、かつ `if IsUpdate then exit;` で更新時を除外している。これは「更新時は前の版の削除入口が `unins000.*` を指したままだから消せない」という前提に立つ。
- 自動巻き戻しを作る場合、`ssPostInstall` 開始前に Inno Setup がすでに `UninstallKey` と `unins000.*` を更新済みであるため、以下の変更が要る:
  - **新規時**: `VerifyAppDir` 失敗時だけでなく `FinishInstall` 失敗時にも、`UninstallKey` 削除と合わせて `unins000.*` を削除する（`RemoveNewUninstaller` を巻き戻し共通処理へ統合）。
  - **更新時**: 「`IsUpdate` なら何もしない」では `DisplayVersion` や `unins000.dat` が新版のまま残ってしまうため、配置前に退避した旧版の `unins000.*` と `UninstallKey` の復元で置き換える必要がある。

#### A.4 前の版の登録の保持

- [ADR 0063](0063-windows-tip-dll-update.md) §3 の 2 のとおり、更新時は `UnregisterTip`（`DllUnregisterServer`）を呼ぶと利用者の入力方式一覧から `ikari` が外れるおそれがある。
- したがって巻き戻しにおいても、**更新時は決して `UnregisterTip` を呼ばず**、`RegisterTip` より後ろの段で失敗した場合は、必ず旧版 `tip\<旧版>\ikari_tip.dll` に `regsvr32 /s` を実行して `InprocServer32` とプロファイルのアイコンパスを前の版へ向け直したあとで、`tip\<新版>\` を削除する順序を守らなければならない。

#### A.5 巻き戻し自体が失敗したときの扱い

- 配置後の失敗原因の多く（推測: ウイルス対策ソフトやセキュリティポリシーによるブロック、プロセスによるファイルロック）では、**巻き戻しの操作（`regsvr32`、`netsh`、ファイル書き戻し）自体も同じ原因で失敗する可能性が高い**。
- 巻き戻し自体が途中で失敗した場合の扱い:
  1. 1 つの復元手順が失敗してもそこで止めず、ベストエフォートで残りの復元手順を最後まで試みる。
  2. 消せなかった新規ファイルを `RestartReplace`（`MOVEFILE_DELAY_UNTIL_REBOOT`）に回す案もあるが、旧版ファイルの書き戻しが未完了の状態で再起動時削除を予約すると、再起動後にファイル欠損状態を作る危険があるため、安易な予約削除は避け、残った状態をそのままにする方が安全。
  3. 終了コードは `ExitRollbackFailed`（例: `12`）等で区別するか、`FailureText` に「巻き戻しにも一部失敗した」旨を明記して `11` を返す。
  4. **いずれにせよ、巻き戻し失敗時には利用者向けの手動復旧手順（[`docs/windows-user-guide.md`](../windows-user-guide.md) §5.3）への案内が必須となる**（手動手順を無くすことはできない）。
- また、退避・復元・レジストリ操作を `ikari.iss`（32 ビットで動作し、64 ビットレジストリは `HKLM64` を明示する必要がある）と `ikari-setup-helper.exe`（64 ビット Rust バイナリ）のどちらへ寄せるか、および [`xtask/src/check/installer.rs`](../../xtask/src/check/installer.rs) の許可規則・順序検査の拡張も別途設計と実装が要る。

#### A.6 作る場合の VM 確認項目案（決定後に [`docs/windows-real-device-check.md`](../windows-real-device-check.md) へ追加）

> [!NOTE]
> 以下は「案 A（作る）」を採用した場合に [`docs/windows-real-device-check.md`](../windows-real-device-check.md) §5.9 へ追記する確認項目の**案**である。本 ADR はまだ提案（未決定）であるため、本表へはユーザー決定で「作る」となったあとに追加する。

- **項目案 R1（新規導入で配置後失敗 → 自動巻き戻し）**:
  - 対象段: (a) `RegisterTip` 失敗、(b) `AddFirewallRules` 失敗（1 本目および 2 本目以降）、(c) `AddAutostart` 失敗、(d) `ExcludeFromErrorReporting` 失敗。
  - 確認内容: 終了コード（`11`）、`{app}` および `ikari-ime.backup` / `ikari-ime.setup` が残らないこと、`UninstallKey`・`unins000.*`・`InprocServer32`・`Run`・ファイアウォール規則（0 件）・WER 除外がいずれも残らないこと。
- **項目案 R2（更新で配置後失敗 → 前の版へ自動復元）**:
  - 対象段: 正常な旧版（例: `0.2.0`、入力方式追加済みで開いているアプリがある状態）の上から、項目案 R1 と同じく (a)〜(d) 各段で失敗する新版（例: `0.2.1`）を実行。
  - 確認内容: 終了コード（`11`）、`DisplayVersion` と `unins000.*` が旧版に戻ること、`tip\` に旧版だけが残り新版が消えること、`InprocServer32` が旧版を指し入力方式一覧から `ikari` が消えないこと、`Run`・ファイアウォール規則 4 件・WER 除外が旧版のまま保たれ、**実際に日本語入力・変換が継続でき、その後のアンインストールも正常に完了すること**。
- **項目案 R3（通常版 ⇔ オフライン版乗り換え途中での失敗）**:
  - 通常版 → オフライン版で `RemoveDataChild` 後・登録段で失敗したときに `ikari-data.exe` が復元されること（および `RemoveDataChild` 自体がロックで失敗したときに前の版が壊れないこと）。
- **項目案 R4（巻き戻し自体が失敗する異常系と空き容量不足）**:
  - 退避・復元対象ファイルが使用中ロックされた状態や、復元時の `regsvr32` / `netsh` 失敗時にクラッシュせず案内が出ること、および退避フォルダに残骸や不安全な ACL（Program Files 継承外れ）が出ないこと。

---

### 案 B: 自動巻き戻しは作らず、現行の打ち切り＋手動復旧手順で運用する（採用）

[`windows/installer/ikari.iss`](../../windows/installer/ikari.iss) の現行仕様（最初の失敗手順で打ち切り、終了コード `10` / `11` を返して失敗箇所を画面に表示する）を維持し、失敗時は [`docs/windows-user-guide.md`](../windows-user-guide.md) §5.3 の手動復旧手順で対処する。

#### B.1 手動の復旧手順で足りる条件

以下の 5 条件が現在の設計と検証で成り立っている（または 0.2.0 の範囲で成り立つ）ため、手動の復旧手順で運用可能と判断できる:

1. **配置前失敗（終了コード `10`）の無害性**: インストール先の検査（`CheckAppDir`）に落ちた場合、新しいファイルも削除の入口も一切残らず、更新時も前の版がそのまま保たれる（VM [項目 75](../windows-real-device-check.md) で確認済み）。
2. **更新時の最重要失敗箇所（`RegisterTip`）での保護**: 配置後失敗のうち、DLL の不備や COM 登録阻害で起きうると推測される（件数などの根拠は無い）`RegisterTip` 失敗時は、[`deploy::cleanup_after_failed_register`](../../windows/tip/src/deploy.rs) の `Keep` により前の版の `tip\<旧版>\` と登録・規則・`Run`・WER 除外がそのまま残り、前の版で入力し続けられる見込み（§2.2 の 4 のとおり、失敗状態での実入力は未確認。VM [項目 76・80](../windows-real-device-check.md) で状態を確認済み。ただし `schema_version` が上がった更新を除く）。
3. **自動更新を行わないこと（NFR-17、[ADR 0070](0070-update-and-vulnerability-response.md)）**: インストーラは常に利用者が明示的に実行するため、失敗画面（`FinishedFailed`: 止まった手順名が表示される）を利用者がその場で確認でき、原因解消後に同じインストーラを上書き再実行するか、「設定 → アプリ」から削除してやり直す判断がつく。サイレントなバックグラウンド更新で気づかないまま壊れる状況が起きない。
4. **利用者データの完全非接触（[ADR 0067](0067-windows-install-layout-and-launch-chain.md) §3.3）**: どの状態で止まっても `%LOCALAPPDATA%\ikari-ime`（学習・ユーザー辞書・設定）は一切消えない。
5. **手順の整備と実機確認**: [`docs/windows-user-guide.md`](../windows-user-guide.md) §5.3 に終了コード別の確認コマンドと復旧手順（同版再実行・削除後やり直し）が記載され、VM [項目 79〜81](../windows-real-device-check.md) で手順どおり復旧できることを確認済みである。

#### B.2 失敗の報告が増えたときの見直しの基準

案 B を採る。Windows 版（0.2.0〜）の公開後に以下のいずれかに該当したら、本 ADR を見直して案 A（または部分的な保護）の実装を再検討する。

- **基準 1（別々の人からの報告件数。2026-12-26 ユーザー決定）**: 公開後の Issue 等で、終了コード `11`（配置後失敗）および手動復旧の手順に詰まる報告が別々の人から 3 件の報告が上がった場合。3 件は目安であり、計測した値ではない。
- **基準 2（入力できない・削除できない実害 1 件）**: 現在は VM でも未再現の `AddFirewallRules`（`netsh`）・`AddAutostart`・`ExcludeFromErrorReporting` での失敗が実際の利用環境（特定のウイルス対策ソフト等）で顕在化し、新旧の版が中途半端に混ざった結果「更新前に戻せず入力できなくなる」「アンインストールもできない」等の実害が確認された場合は、1 件でも見直す。
- 更新中に `AddFirewallRules` が失敗すると、旧規則が消え、TIP は新版を向き、前の版の `Run` が残る件は #814 で扱う。対応（2026-12-28 ユーザー決定）: `FinishInstall` は、登録（`RegisterTip`）→ 前の版の `Run` を消す（`RemoveAutostart`）→ 規則を作り直す（`AddFirewallRules`）→ `Run` を書く（`AddAutostart`）の順に進める。順は静的検査で固定し、次の状態は VM の[項目 83](../windows-real-device-check.md)で確認した。
  - 規則で失敗: TIP は新版を向き、規則は 0 件か途中まで、`Run` は無い。
  - 登録で失敗: 規則 4 件と `Run` は前の版のまま残る。TIP は前の版を向く。ただし `DllRegisterServer` がクラスを書いたあとで失敗すると、新版を向く。
  - `RemoveAutostart` を登録より前に置く形は採らない。登録だけの失敗で、前の版と規則が無事なのに `Run` だけが消える（VM で再現）。
  - 残る点: 登録で失敗したとき、`Run` が起動する exe は新しい版に置き換わっている。規則は exe のパスごとなので効くが、規則の対象の exe を増やす版では、増えた分の規則がまだ無い。そのときは順を見直す。
- **基準 3（インストーラ仕様の拡大）**: 将来、`vc_redist.x64.exe` 同梱以外の外部インストーラ実行や、サイレント更新・自動アップデート等の導入経路を追加して、利用者が画面を見ないまま配置後失敗が起きうる構成へ変える場合。

---

## 4. 両案の比較と推奨

| 比較項目 | 案 A: 自動巻き戻しを作る | 案 B: 作らない（現行＋手動復旧）（採用） |
| --- | --- | --- |
| **配置後失敗時の状態** | 新規は綺麗に消え、更新は前の版へ戻る（ただし巻き戻し成功時のみ） | 置いたファイルと削除入口（`DisplayVersion` = 新版）が残る。更新時の `RegisterTip` 失敗時は旧 TIP 登録が残る |
| **必要な一時容量（更新時）** | `data\`（約 750MB、ADR 0080）等の退避のため、Program Files 下に追加容量・移動時間が必要 | 追加容量なし |
| **ファイルロックとの競合** | エンジン等が止まらず使用中だと、退避も書き戻しも失敗し半端状態になりうる | 失敗箇所で止まり、原因解消後に同版再実行で上書き復旧できる |
| **巻き戻し失敗リスク** | 失敗原因（セキュリティ製品・権限）と同じ理由で復元も失敗しうる。結局手動手順は不可欠 | 新たな失敗経路を増やさない |
| **セキュリティ・検査への影響** | Program Files 配下の退避フォルダ管理・`UninstallKey` や `unins000.*` の直接操作が増え、`ikari-setup-helper` と `xtask/src/check/installer.rs` の検査を大幅に拡張する必要がある | 現行の単純な順方向実行と厳格な静的検査をそのまま維持できる |
| **実装・VM 確認の工数** | 大（`ikari.iss`・helper・`xtask` 改修＋項目案 R1〜R4 の VM 検証。0.2.0 公開前の他タスクと競合） | なし（既存の [項目 79〜81](../windows-real-device-check.md) で復旧を確認済み） |

### 決定: 案 B（0.2.0 では作らず、現行＋手動復旧で運用し、基準に達したら見直す）

1. **費用対効果とリスクの釣り合い**: `data\`（約 750MB）を含む更新の完全なトランザクション化は Inno Setup の標準機能だけでは成り立たず（`UninstallKey`・`unins000.dat` の退避復元、`regsvr32` の向け直し、使用中ロックの回避が必要）、巻き戻し処理自体が新たな不具合や半端状態の温床になりやすい。
2. **0.2.0 は最初の Windows 公開版**なので、一般の利用者に更新の失敗が起きるのは次の版から（配布方針からの推論）。
3. **現行でも破壊的でないこと**: 配置前検査（終了コード `10`）は何も残さず、更新時の `RegisterTip` 失敗では前の版の登録が残り、学習データ（`%LOCALAPPDATA%\ikari-ime`）にも触れず、手動復旧手順も VM で検証済みである。
4. **優先順位との整合**: 0.2.0 公開前はオフライン版対応（#585）、`vc_redist` 同梱（[ADR 0081](0081-windows-vc-redist.md) / #572）、未実施の実機確認項目（[項目 47〜55 等](../windows-real-device-check.md)）を優先し、失敗報告の事実（基準）が出てから案 A を実装する方が堅実である。

> [!NOTE]
> 補足（案 B を採る場合の小改善候補・別タスク）:
> 現行の [`ikari.iss`](../../windows/installer/ikari.iss) では、`AddFirewallRules` が冒頭で `RemoveFirewallRules` を呼んで既存 4 規則を消してから追加するため、途中で失敗すると旧規則も消えた状態になる。また `FinishedFailed` の文言（「インストールは完了していません。%1」）に再実行や案内への誘導が無い。前者は #814 に書いた。後者（再実行・手順書への誘導）は別 issue で扱う。

---

## 5. ユーザー決定（2026-12-26。決定済み）

1. **Q1（採否）→ 案 B に決定**: Windows 版（0.2.0）の公開に向けて、**案 B（自動巻き戻しを作らず、現行の打ち切り＋手動復旧手順 [`docs/windows-user-guide.md`](../windows-user-guide.md) §5.3 で運用する）** と **案 A（自動巻き戻しを作る）** のどちらを採るか（決定: 案 B）。
2. **Q2（見直し基準）→ 決定**: 別々の人から 3 件の報告、または入力できない・削除できない実害 1 件（§3 B.2。3 件は目安）。文言の件:
   - 失敗の報告が増えたときに案 A を再検討する基準（§3 B.2 の例: 累計/同一版で 3 件以上の報告、または `RegisterTip` より後の段での実害確認など）をどう定めるか。
   - あわせて、`FinishedFailed` のメッセージに「再実行または手順書の確認」を促す一文を足すか（別 issue にするか）。
3. **Q3（案 A を採る場合の設計範囲）→ 案 B のため対象外**:
   - 更新時の退避対象に同梱 `data\`（約 750MB）も含めるか（空き容量要件を受け入れるか）。
   - 巻き戻し自体が失敗したときは、再起動予約を行わずエラー表示＋手動復旧手順への案内にとどめてよいか。

---

## 参考

- Issue: #646（経緯・ユーザー決定 2026-11-23）、#609、#636、#572、#99
- [`windows/installer/ikari.iss`](../../windows/installer/ikari.iss)、[`windows/installer/README.md`](../../windows/installer/README.md)、[`windows/installer/helper/src/lib.rs`](../../windows/installer/helper/src/lib.rs)
- [`windows/tip/src/com/register.rs`](../../windows/tip/src/com/register.rs)、[`windows/tip/src/deploy.rs`](../../windows/tip/src/deploy.rs)、[`xtask/src/check/installer.rs`](../../xtask/src/check/installer.rs)
- [`docs/windows-user-guide.md`](../windows-user-guide.md)（§5.3「インストールに失敗したとき」）
- [`docs/windows-real-device-check.md`](../windows-real-device-check.md)（§5.9 項目 47〜55、75〜82）
- [`docs/publish-checklist.md`](../publish-checklist.md)（§4.9）
- [ADR 0063](0063-windows-tip-dll-update.md)、[ADR 0066](0066-security-premises.md)、[ADR 0067](0067-windows-install-layout-and-launch-chain.md)、[ADR 0070](0070-update-and-vulnerability-response.md)、[ADR 0073](0073-secret-input-and-user-data.md)、[ADR 0080](0080-bundle-model-and-dictionary.md)、[ADR 0081](0081-windows-vc-redist.md)
