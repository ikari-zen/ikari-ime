// Core AI の薄い口の実装（ADR 0091 §4、§10.2）。約束は ikari_coreai.h に書く。
//
// ここだけ Swift を置く理由: Core AI の公開の口が Swift にしか無い（OS の API でしか取れない）。
// 置くのは、非同期の呼び出しを待つこと、NDArray への写し、誤りの番号への変換だけ。判断は足さない（Rust に置く）。
//
// - macOS 26 向けに作り、Core AI の型は `@available(macOS 27.0, *)` の中だけで使う（フレームワークは弱リンクになる）。
// - Core AI の誤りの文はパスを含みうるので、出さずに捨てる（NFR-19）。
// - 呼ぶ側のポインタは、呼んだスレッドの中だけで触る（Task には渡さない）。

import CoreAI
import Dispatch
import Foundation

// MARK: - C の口

@c @implementation
public func ikari_coreai_device_arch(
    _ out: UnsafeMutablePointer<CChar>?, _ cap: Int, _ outLen: UnsafeMutablePointer<Int>?
) -> Int32 {
    guard #available(macOS 27.0, *) else { return IKARI_COREAI_UNAVAILABLE }
    guard let out, let outLen else { return IKARI_COREAI_BAD_ARGUMENT }
    return autoreleasepool {
        let word = Array(AIModel.deviceArchitectureName.utf8)
        guard word.count <= cap else { return IKARI_COREAI_BAD_ARGUMENT }
        UnsafeMutableRawPointer(out).copyMemory(from: word, byteCount: word.count)
        outLen.pointee = word.count
        return IKARI_COREAI_OK
    }
}

@c @implementation
public func ikari_coreai_load(
    _ path: UnsafePointer<CChar>?, _ pathLen: Int, _ function: UnsafePointer<CChar>?, _ functionLen: Int,
    _ out: UnsafeMutablePointer<OpaquePointer?>?
) -> Int32 {
    guard #available(macOS 27.0, *) else { return IKARI_COREAI_UNAVAILABLE }
    return autoreleasepool {
        guard let out, let path = text(path, pathLen), let name = text(function, functionLen) else {
            return IKARI_COREAI_BAD_ARGUMENT
        }
        let url = URL(filePath: path)
        let loaded: LoadedModel? = wait {
            // Neural Engine 向けの .aimodelc だけを読む（CPU だけの指定では読めない。ADR 0091 §2.1）
            let options = SpecializationOptions(preferredComputeUnitKind: .neuralEngine)
            guard let model = try? await AIModel.specialize(contentsOf: url, options: options),
                let function = try? model.loadFunction(named: name)
            else { return nil }
            return LoadedModel(model: model, function: function)
        }
        guard let loaded else { return IKARI_COREAI_LOAD_FAILED }
        out.pointee = OpaquePointer(Unmanaged.passRetained(loaded).toOpaque())
        return IKARI_COREAI_OK
    }
}

@c @implementation
public func ikari_coreai_score(
    _ model: OpaquePointer?, _ inputs: UnsafePointer<IkariCoreAiTensor>?, _ inputCount: Int,
    _ outputs: UnsafePointer<IkariCoreAiTensor>?, _ outputCount: Int
) -> Int32 {
    guard #available(macOS 27.0, *) else { return IKARI_COREAI_UNAVAILABLE }
    return autoreleasepool {
        guard let model, let inputs, let outputs, inputCount > 0, outputCount > 0 else {
            return IKARI_COREAI_BAD_ARGUMENT
        }
        let loaded = Unmanaged<LoadedModel>.fromOpaque(UnsafeRawPointer(model)).takeUnretainedValue()
        let descriptor = loaded.function.descriptor

        var feeds: [String: NDArray] = [:]
        for raw in UnsafeBufferPointer(start: inputs, count: inputCount) {
            guard let tensor = Tensor(raw), tensor.matches(descriptor.inputDescriptor(of: tensor.name)) else {
                return IKARI_COREAI_BAD_ARGUMENT
            }
            var array = NDArray(shape: tensor.shape, scalarType: tensor.type)
            guard tensor.fill(&array) else { return IKARI_COREAI_SCORE_FAILED }
            feeds[tensor.name] = array
        }
        guard feeds.count == inputCount, feeds.count == descriptor.inputCount else {
            return IKARI_COREAI_BAD_ARGUMENT
        }
        var wanted: [Tensor] = []
        for raw in UnsafeBufferPointer(start: outputs, count: outputCount) {
            guard let tensor = Tensor(raw), tensor.matches(descriptor.outputDescriptor(of: tensor.name)) else {
                return IKARI_COREAI_BAD_ARGUMENT
            }
            wanted.append(tensor)
        }

        let names = wanted.map(\.name)
        let function = loaded.function
        let inputArrays = feeds
        let results: [NDArray]? = wait {
            guard var got = try? await function.run(inputs: inputArrays) else { return nil }
            var arrays: [NDArray] = []
            for name in names {
                guard let array = got.remove(name)?.ndArray else { return nil }
                arrays.append(array)
            }
            return arrays
        }
        guard let results else { return IKARI_COREAI_SCORE_FAILED }
        for (tensor, array) in zip(wanted, results) {
            guard tensor.take(array) else { return IKARI_COREAI_SCORE_FAILED }
        }
        return IKARI_COREAI_OK
    }
}

@c @implementation
public func ikari_coreai_delete_cache_entries(_ path: UnsafePointer<CChar>?, _ pathLen: Int) -> Int32 {
    guard #available(macOS 27.0, *) else { return IKARI_COREAI_UNAVAILABLE }
    return autoreleasepool {
        guard let path = text(path, pathLen) else { return IKARI_COREAI_BAD_ARGUMENT }
        do {
            try AIModelCache.default.deleteEntries(for: URL(filePath: path))
            return IKARI_COREAI_OK
        } catch {
            return IKARI_COREAI_CACHE_FAILED
        }
    }
}

@c @implementation
public func ikari_coreai_free(_ model: OpaquePointer?) {
    guard #available(macOS 27.0, *), let model else { return }
    autoreleasepool {
        Unmanaged<LoadedModel>.fromOpaque(UnsafeRawPointer(model)).release()
    }
}

// MARK: - 中身

/// `IkariCoreAiModel` の実体
@available(macOS 27.0, *)
private final class LoadedModel: Sendable {
    /// 関数より先に捨てられないように持つ
    let model: AIModel
    let function: InferenceFunction

    init(model: AIModel, function: InferenceFunction) {
        self.model = model
        self.function = function
    }
}

/// 長さつきの UTF-8。空と、UTF-8 でないものは nil
private func text(_ start: UnsafePointer<CChar>?, _ count: Int) -> String? {
    guard let start, count > 0 else { return nil }
    return String(validating: UnsafeBufferPointer(start: start, count: count), as: UTF8.self)
}

/// `wait` の結果の受け渡し。書くのは signal の前、読むのは wait の後だけ
private final class Slot<T: Sendable>: @unchecked Sendable {
    var value: T?
}

/// 非同期の処理が終わるまで、呼んだスレッドで待つ。優先度は呼んだスレッドから引き継ぐ
private func wait<T: Sendable>(_ body: @escaping @Sendable () async -> T?) -> T? {
    let slot = Slot<T>()
    let done = DispatchSemaphore(value: 0)
    Task {
        slot.value = await body()
        done.signal()
    }
    done.wait()
    return slot.value
}

/// 検査した `IkariCoreAiTensor`（C の順で詰めた、呼ぶ側の領域）
@available(macOS 27.0, *)
private struct Tensor {
    let name: String
    let shape: [Int]
    let type: NDArray.ScalarType
    let elementSize: Int
    let data: UnsafeMutableRawPointer

    init?(_ raw: IkariCoreAiTensor) {
        guard let name = text(raw.name, raw.name_len), let dims = raw.shape, raw.rank > 0, let data = raw.data else {
            return nil
        }
        switch raw.dtype {
        case IKARI_COREAI_DTYPE_I32: (type, elementSize) = (.int32, 4)
        case IKARI_COREAI_DTYPE_F16: (type, elementSize) = (.float16, 2)
        default: return nil
        }
        self.name = name
        self.data = data
        shape = Array(UnsafeBufferPointer(start: dims, count: raw.rank))
        var bytes = elementSize
        for d in shape {
            let (product, overflow) = bytes.multipliedReportingOverflow(by: d)
            guard d > 0, !overflow else { return nil }
            bytes = product
        }
        guard bytes == raw.byte_len else { return nil }
    }

    /// モデルの記述と、形と型が同じか（記述が無ければ、その名前は無い）
    func matches(_ descriptor: InferenceValue.Descriptor?) -> Bool {
        guard case .ndArray(let want)? = descriptor else { return false }
        return want.shape == shape && want.scalarType == type
    }

    /// 呼ぶ側の領域から `array` へ写す
    func fill(_ array: inout NDArray) -> Bool {
        guard fits(array) else { return false }
        switch type {
        case .int32: fill(&array, as: Int32.self)
        default: fill(&array, as: Float16.self)
        }
        return true
    }

    /// `array` から呼ぶ側の領域へ写す
    func take(_ array: NDArray) -> Bool {
        guard fits(array) else { return false }
        switch type {
        case .int32: take(array, as: Int32.self)
        default: take(array, as: Float16.self)
        }
        return true
    }

    private func fits(_ array: NDArray) -> Bool {
        array.shape == shape && array.scalarType == type && array.interleaveLayout == nil
    }

    private func fill<T: BitwiseCopyable>(_ array: inout NDArray, as _: T.Type) {
        let strides = array.strides
        array.mutableView(as: T.self).withUnsafeMutablePointer { p, _, _ in
            let base = UnsafeMutableRawPointer(p)
            eachRun(strides) { packed, strided, count in
                (base + strided).copyMemory(from: data + packed, byteCount: count)
            }
        }
    }

    private func take<T: BitwiseCopyable>(_ array: NDArray, as _: T.Type) {
        let strides = array.strides
        array.view(as: T.self).withUnsafePointer { p, _, _ in
            let base = UnsafeRawPointer(p)
            eachRun(strides) { packed, strided, count in
                (data + packed).copyMemory(from: base + strided, byteCount: count)
            }
        }
    }

    /// 両方で続いている区間ごとに、詰めた側の位置、strides の側の位置、長さ（どれもバイト）を渡す
    private func eachRun(_ strides: [Int], _ body: (Int, Int, Int) -> Void) {
        var run = 1
        var outer = shape.count
        while outer > 0, shape[outer - 1] == 1 || strides[outer - 1] == run {
            run *= shape[outer - 1]
            outer -= 1
        }
        var index = [Int](repeating: 0, count: outer)
        var packed = 0
        while true {
            let strided = zip(index, strides).reduce(0) { $0 + $1.0 * $1.1 }
            body(packed * elementSize, strided * elementSize, run * elementSize)
            packed += run
            var d = outer - 1
            while d >= 0 {
                index[d] += 1
                if index[d] < shape[d] { break }
                index[d] = 0
                d -= 1
            }
            if d < 0 { return }
        }
    }
}
