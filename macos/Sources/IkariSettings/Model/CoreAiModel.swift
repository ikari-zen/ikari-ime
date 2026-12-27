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
        var failure: Ikari_Engine_V1_CoreAiFailure = .unspecified
        var cacheKept = false
        var lm: Ikari_Engine_V1_LmState = .unspecified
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

    /// 状態が変わりつつある間（Rust の `should_watch_engine`。パネルの `watchEngine`）に、`Hello` で状態を見る間隔と、上限の回数
    var statePollInterval: Duration = .milliseconds(500)
    var statePollAttempts = 1200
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
            request.coreAiFailure = runtime.failure
            request.coreAiCacheKept = runtime.cacheKept
            request.lm = runtime.lm
        }
        request.operation = operation
        request.failureDetail = failureDetail
        guard let panel = SettingsCore.coreAiPanel(request), panel.visible else { return nil }
        return panel
    }

    /// エンジンの `Hello` から、形と Core AI の様子を取る。取れなければ欄は出さない
    func reload() async {
        runtime = await readRuntime()
        // 設定画面を開いたときにエンジンが置き中・削除中なら、読み込みを待たせずに裏で見続ける
        if shouldWatch { watchTask = Task { await watchWhileEngineIsBusy() } }
    }

    private var watchTask: Task<Void, Never>?
    /// 見続けるかは Rust が決める（置く・消すの最中、と、置いたあと形が決まるまで）
    private var shouldWatch: Bool { panelWatchesEngine() }

    private func panelWatchesEngine() -> Bool {
        guard runtime != nil else { return false }
        var request = Ikari_Settings_V1_CoreAiPanelRequest()
        request.editionOffline = capabilities.edition == .offline
        request.coreAiFetch = capabilities.coreAiFetch
        request.lmEnabled = true
        if let runtime {
            request.coreAi = runtime.coreAi
            request.form = runtime.form
            request.lm = runtime.lm
            request.arch = runtime.arch
        }
        return SettingsCore.coreAiPanel(request)?.watchEngine ?? false
    }

    /// 頼みを送ったあと、状態を読み直し、置き中・削除中の間は終わるまで見る
    private func refreshAfterRequest() async {
        runtime = await readRuntime()
        await watchWhileEngineIsBusy()
    }

    /// 置く・消すの最中、と、置いたあと LM の形が決まるまでは、終わるまで状態を見続ける（条件は Rust の `should_watch_engine`）。
    /// 置く・消すの頼みの返事は受け付けの `Ack` だけで、終わりと失敗の理由は `Hello` に出る（ADR 0091）
    private func watchWhileEngineIsBusy() async {
        var attempts = 0
        while shouldWatch, attempts < statePollAttempts {
            attempts += 1
            try? await Task.sleep(for: statePollInterval)
            if let now = await readRuntime() { runtime = now }
        }
    }

    private func readRuntime() async -> Runtime? {
        do {
            var hello = Ikari_Engine_V1_Hello()
            hello.shellVersion = bridge.shellVersion
            guard case .helloReply(let reply) = try await bridge.engine(.hello(hello)) else { return nil }
            return Runtime(coreAi: reply.coreAi, form: reply.lmForm, fallback: reply.lmFormFallback, arch: reply.lmArch,
                failure: reply.coreAiFailure, cacheKept: reply.coreAiCacheKept, lm: reply.lm)
        } catch {
            return nil
        }
    }

    // MARK: ボタン

    /// 「Core AI を取得」。取得 → `install_core_ai` → 状態が「取得済み」になるのを待つ
    func fetchCoreAi(lmEnabled: Bool) async {
        guard operation != .fetching else { return }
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
        var install = Ikari_Engine_V1_CoreAiInstall()
        install.id = panel.modelID
        install.arch = arch
        do {
            _ = try await bridge.engine(.installCoreAi(install))
        } catch {
            fail(Messages.describe(error))
            return
        }
        // 返事は受け付けだけ。置き中・結果は Hello の状態で見る
        operation = .idle
        await refreshAfterRequest()
    }

    /// 「Core AI を削除」
    func removeCoreAi(lmEnabled: Bool) async {
        guard operation != .fetching else { return }
        guard let panel = panel(lmEnabled: lmEnabled) else { return }
        guard let arch = runtime?.arch, !panel.modelID.isEmpty else { return }
        failureDetail = ""
        operation = .idle
        var request = Ikari_Engine_V1_CoreAiRemove()
        request.id = panel.modelID
        request.arch = arch
        do {
            _ = try await bridge.engine(.removeCoreAi(request))
        } catch {
            fail(Messages.describe(error))
            return
        }
        await refreshAfterRequest()
    }

    private func fail(_ detail: String) {
        failureDetail = detail
        operation = .failed
    }
}
