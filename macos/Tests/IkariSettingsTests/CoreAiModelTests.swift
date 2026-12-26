// 設定の Core AI の欄（ADR 0091 §5）。文言と出る条件は shell-core が決めるので、ここは「状態を渡して出る・出ない」と、
// 出ないときにボタンの手順が何も起こさないことだけを確かめる。
#if IKARI_HAS_SHELL_FFI
import Foundation
import IkariProto
import IkariShellABI
import Testing

@testable import IkariSettings

@Suite @MainActor struct CoreAiModelTests {
    private func model(
        _ harness: Harness, capabilities: EditionCapabilities, state: Ikari_Engine_V1_CoreAiState = .notFetched
    ) async -> CoreAiModel {
        harness.shell.state.withLock {
            $0.coreAi = state
            $0.lmArch = "h16g"
        }
        let model = CoreAiModel(
            bridge: harness.client, capabilities: capabilities,
            startFetch: { _, _ in
                Issue.record("取得は始めない")
                return .failure(CoreAiFetchStartError(message: ""))
            })
        await model.reload()
        return model
    }

    @Test func offlineEditionSaysCoreAiIsNotUsedAndHasNoButton() async throws {
        let harness = try await Harness.make()
        defer { harness.close() }
        let offline = EditionCapabilities(edition: .offline, versionCheck: false, fileImport: true)
        let panel = await model(harness, capabilities: offline).panel(lmEnabled: true)
        #expect(panel?.status.contains("オフライン版") == true)
        #expect(panel?.hasFetch == false)
        #expect(panel?.hasRemove == false)
    }

    /// モデルの表に Core AI の組が無い間は、通常版でも何も出ない（並びが空なら何も出ない）
    @Test func showsNothingWhileTheTableHasNoPackage() async throws {
        let harness = try await Harness.make()
        defer { harness.close() }
        let normal = EditionCapabilities(edition: .normal, versionCheck: true, fileImport: true, coreAiFetch: false)
        let coreAi = await model(harness, capabilities: normal)
        #expect(coreAi.panel(lmEnabled: true) == nil)
        // ボタンの手順も何も起こさない（startFetch が呼ばれると試験が落ちる）
        await coreAi.fetchCoreAi(lmEnabled: true)
        #expect(coreAi.operation == .idle)
    }

    @Test func showsNothingWhenTheEngineDoesNotSayAnything() async throws {
        let harness = try await Harness.make()
        defer { harness.close() }
        let normal = EditionCapabilities(edition: .normal, versionCheck: true, fileImport: true, coreAiFetch: true)
        #expect(await model(harness, capabilities: normal, state: .unspecified).panel(lmEnabled: true) == nil)
    }

    @Test func noPackageForThisMachineSaysSoWithoutButtons() async throws {
        let harness = try await Harness.make()
        defer { harness.close() }
        let normal = EditionCapabilities(edition: .normal, versionCheck: true, fileImport: true, coreAiFetch: true)
        let panel = await model(harness, capabilities: normal, state: .noPackage).panel(lmEnabled: true)
        #expect(panel?.visible == true)
        #expect(panel?.hasFetch == false)
    }
}
#endif
