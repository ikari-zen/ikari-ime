// 設定画面の「Core AI」の欄のモデル（ADR 0091 §5、§10.3 の L4）。
// 判断の置き場所: Rust（shell-core の `core_ai_panel`）。文言と、ボタンの出る・有効の条件は `SettingsCore.coreAiPanel` が返す。
// ここは、ボタンが押されたときの手順（取得 → エンジンに置いてもらう → 状態を見る）と、画面の状態（@Observable）だけを持つ。
// 取得は利用者がボタンを押したときだけ始める（自動では取らない。ADR 0091 §0）。
import Foundation
import IkariProto
import IkariShellABI
import Observation

@MainActor @Observable
final class CoreAiModel {
    typealias Panel = Ikari_Settings_V1_CoreAiPanel

    private struct Runtime {
        var coreAi: Ikari_Engine_V1_CoreAiState = .unspecified
        var form: Ikari_Engine_V1_LmForm = .unspecified
        var fallback: Ikari_Engine_V1_LmFormFallback = .unspecified
        var arch = ""
    }

    private let bridge: any SettingsBridge
    let capabilities: EditionCapabilities
    private let startFetch: CoreAiFetchStarter
    private var runtime: Runtime?
    private var fetch: (any CoreAiFetching)?

    private(set) var operation: Ikari_Settings_V1_CoreAiOperation = .idle
    private(set) var failureDetail = ""
    /// 取得中の様子の文（Rust が作る）
    private(set) var progressText = ""

    /// 取得のあと、エンジンの状態が替わるのを待つ間隔と回数（暫定。置く側が非同期のため）
    var statePollInterval: Duration = .milliseconds(500)
    var statePollAttempts = 240
    var fetchPollInterval: Duration = .milliseconds(300)

    init(
        bridge: any SettingsBridge,
        capabilities: EditionCapabilities = ShellSettings.editionCapabilities() ?? .unavailable,
        startFetch: @escaping CoreAiFetchStarter = ShellSettings.startCoreAiFetch
    ) {
        self.bridge = bridge
        self.capabilities = capabilities
        self.startFetch = startFetch
    }

    /// 欄の中身。出さないとき（オフライン版以外で、条件が揃わない）は nil
    func panel(lmEnabled: Bool) -> Panel? {
        var request = Ikari_Settings_V1_CoreAiPanelRequest()
        request.editionOffline = capabilities.edition == .offline
        request.coreAiFetch = capabilities.coreAiFetch
        request.lmEnabled = lmEnabled
        if let runtime {
            request.coreAi = runtime.coreAi
            request.form = runtime.form
            request.formFallback = runtime.fallback
            request.arch = runtime.arch
        }
        request.operation = operation
        request.failureDetail = failureDetail
        guard let panel = SettingsCore.coreAiPanel(request), panel.visible else { return nil }
        return panel
    }

    /// エンジンの `Hello` から、形と Core AI の様子を取る。取れなければ欄は出さない
    func reload() async {
        runtime = await readRuntime()
    }

    private func readRuntime() async -> Runtime? {
        do {
            var hello = Ikari_Engine_V1_Hello()
            hello.shellVersion = bridge.shellVersion
            guard case .helloReply(let reply) = try await bridge.engine(.hello(hello)) else { return nil }
            return Runtime(coreAi: reply.coreAi, form: reply.lmForm, fallback: reply.lmFormFallback, arch: reply.lmArch)
        } catch {
            return nil
        }
    }

    // MARK: ボタン

    /// 「Core AI を取得」。取得 → `install_core_ai` → 状態が「取得済み」になるのを待つ
    func fetchCoreAi(lmEnabled: Bool) async {
        guard operation != .fetching, operation != .installing, operation != .removing else { return }
        guard let panel = panel(lmEnabled: lmEnabled), panel.hasFetch, panel.fetch.enabled,
            let arch = runtime?.arch
        else { return }
        failureDetail = ""
        progressText = ""
        operation = .fetching
        switch startFetch(panel.modelID, arch) {
        case .failure(let error):
            fail(error.message)
            return
        case .success(let task):
            fetch = task
        }
        defer { fetch = nil }
        var finished: CoreAiFetchProgress?
        while let progress = fetch?.poll() {
            progressText = progress.text
            if progress.phase == .running {
                try? await Task.sleep(for: fetchPollInterval)
                continue
            }
            finished = progress
            break
        }
        guard let finished, finished.phase == .done else {
            fail(finished?.text ?? "")
            return
        }
        operation = .installing
        var install = Ikari_Engine_V1_CoreAiInstall()
        install.id = panel.modelID
        install.arch = arch
        do {
            _ = try await bridge.engine(.installCoreAi(install))
        } catch {
            fail(Messages.describe(error))
            return
        }
        if await waitForState({ $0 == .fetched }) {
            operation = .idle
        } else {
            fail("")
        }
    }

    /// 「Core AI を削除」
    func removeCoreAi(lmEnabled: Bool) async {
        guard operation != .fetching, operation != .installing, operation != .removing else { return }
        guard let panel = panel(lmEnabled: lmEnabled) else { return }
        guard let arch = runtime?.arch, !panel.modelID.isEmpty else { return }
        failureDetail = ""
        operation = .removing
        var request = Ikari_Engine_V1_CoreAiRemove()
        request.id = panel.modelID
        request.arch = arch
        do {
            _ = try await bridge.engine(.removeCoreAi(request))
        } catch {
            fail(Messages.describe(error))
            return
        }
        if await waitForState({ $0 == .notFetched }) {
            operation = .idle
        } else {
            fail("")
        }
    }

    private func waitForState(_ reached: (Ikari_Engine_V1_CoreAiState) -> Bool) async -> Bool {
        for _ in 0..<statePollAttempts {
            if let now = await readRuntime() {
                runtime = now
                if reached(now.coreAi) { return true }
            }
            try? await Task.sleep(for: statePollInterval)
        }
        return false
    }

    private func fail(_ detail: String) {
        failureDetail = detail
        operation = .failed
    }
}
