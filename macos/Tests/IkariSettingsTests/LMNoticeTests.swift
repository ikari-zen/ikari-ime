// 設定の LM の案内（#425）。出すかどうかと文は shell-core が決めるので、ここは「Hello の返事を渡して出る・出ない」だけを確かめる
#if IKARI_HAS_SHELL_FFI
import Foundation
import IkariProto
import Testing

@testable import IkariSettings

@Suite @MainActor struct LMNoticeTests {
    private func notice(
        device: Ikari_Engine_V1_LmDevice, lm: String,
        requested: Ikari_Engine_V1_LmDevice = .unspecified
    ) async throws -> String? {
        let harness = try await Harness.make()
        defer { harness.close() }
        harness.shell.state.withLock {
            $0.lmDevice = device
            $0.lmRequestedDevice = requested
            $0.settings["engine.lm"] = lm
        }
        return await makeSettingsModel(harness).lmNotice
    }

    @Test func showsTheNoticeWhenTheLMRunsOnTheCPU() async throws {
        let text = try await notice(device: .cpu, lm: "on")
        #expect(text?.contains("CPU") == true)
    }

    /// Neural Engine を求めて CPU のときは、装置の名前が変わる（文は shell-core が決める。ADR 0089 §0 の 16）
    @Test func namesTheNeuralEngineWhenThatWasRequested() async throws {
        let text = try await notice(device: .cpu, lm: "on", requested: .neuralEngine)
        #expect(text?.contains("Neural Engine") == true)
        #expect(text?.contains("GPU") != true)
    }

    @Test func hidesItWhenTheCPUWasAskedFor() async throws {
        #expect(try await notice(device: .cpu, lm: "on", requested: .cpu) == nil)
    }

    @Test func hidesItOnTheGPU() async throws {
        #expect(try await notice(device: .gpu, lm: "on") == nil)
    }

    @Test func hidesItWhenTheLMIsOff() async throws {
        #expect(try await notice(device: .cpu, lm: "off") == nil)
    }

    @Test func hidesItWhenTheDeviceIsUnknown() async throws {
        #expect(try await notice(device: .unspecified, lm: "on") == nil)
    }
}

#endif
