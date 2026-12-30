// 殻の 1 本の口（ADR 0041 §4.4。`ikari_shell_*`）を Swift から呼ぶ薄い層。
// イベントを protobuf にして `ikari_shell_dispatch` を呼び、動作の列を読むことと、ホストの口の表を
// Swift のクロージャから作ることだけをする。動作の実行と、IMK・XPC の実装は IkariIME が持つ。
// 約束（所有権、スレッド、誤り）は shell-ffi/include/ikari_shell.h のコメントを正とする。
//
// XCFramework がないビルド（`IKARI_HAS_SHELL_FFI` なし）でも型は同じにする。そのときは `ShellABI.init` が
// 投げ、配置の口は nil を返す（IkariIME はキーをすべてアプリに渡す）。
import Foundation
import IkariProto
import SwiftProtobuf

#if IKARI_HAS_SHELL_FFI
import IkariShellFFI
#endif

/// `IkariShellStatus`（ヘッダ）
public enum ShellABIStatus: Equatable, Sendable {
    case ok, null, invalidHandle, decode, busy, panic, unimplemented
    /// ヘッダにない値（版のずれ）
    case unknown(Int32)
}

/// `IkariShellTransportResult`（ヘッダ）
public enum ShellTransportResult: Sendable {
    case ok(Data)
    case unavailable
    case timeout
}

/// `IkariShellDownKind`（ヘッダ）
public enum ShellDownKind: Sendable {
    case interrupted, invalidated
}

/// ホストの口（`IkariShellHost`）。
/// - `surrounding` / `selection` は `dispatch` を呼んだスレッドで、その中からだけ呼ばれる。
/// - `engine*` はどのスレッドからでも並行に呼ばれる（`@Sendable`）。
public struct ShellHost {
    public var surrounding: () -> Ikari_Shell_V1_SurroundingText?
    public var selection: () -> Ikari_Shell_V1_SelectedText?
    /// 新しい接続の番号（0 以外。接続ごとに替える）。つながらなければ 0
    public var engineConnect: @Sendable () -> UInt64
    public var engineRequest: @Sendable (_ handle: UInt64, _ bytes: Data, _ timeoutMs: UInt32) -> ShellTransportResult
    public var enginePost: @Sendable (_ handle: UInt64, _ bytes: Data) -> Void
    public var engineClose: @Sendable (_ handle: UInt64) -> Void
    /// 分からなければ 0 以下
    public var enginePid: @Sendable (_ handle: UInt64) -> Int32

    public init(
        surrounding: @escaping () -> Ikari_Shell_V1_SurroundingText?,
        selection: @escaping () -> Ikari_Shell_V1_SelectedText?,
        engineConnect: @escaping @Sendable () -> UInt64,
        engineRequest: @escaping @Sendable (UInt64, Data, UInt32) -> ShellTransportResult,
        enginePost: @escaping @Sendable (UInt64, Data) -> Void,
        engineClose: @escaping @Sendable (UInt64) -> Void,
        enginePid: @escaping @Sendable (UInt64) -> Int32
    ) {
        self.surrounding = surrounding
        self.selection = selection
        self.engineConnect = engineConnect
        self.engineRequest = engineRequest
        self.enginePost = enginePost
        self.engineClose = engineClose
        self.enginePid = enginePid
    }
}

/// 版（通常版・オフライン版）と、画面に出してよい機能（`ikari_settings_edition_capabilities`。ADR 0080 §7.2）。
/// 判断は Rust（shell-core の edition）。Swift は値でボタンを出す・出さないを決めるだけ
public struct EditionCapabilities: Sendable, Equatable {
    public enum Edition: Sendable, Equatable {
        case normal
        case offline
    }

    /// 「URL から取る」の印は 0.1.0 で外した（ADR 0089 §0 の 14）
    public let edition: Edition
    /// 「新しい版を確認」
    public let versionCheck: Bool
    /// 「ファイルから取り込む」
    public let fileImport: Bool

    /// 「Core AI を取得」（ADR 0091 §5.1。オフライン版と、表に組が無いときは false）
    public let coreAiFetch: Bool

    public init(edition: Edition, versionCheck: Bool, fileImport: Bool, coreAiFetch: Bool = false) {
        self.edition = edition
        self.versionCheck = versionCheck
        self.fileImport = fileImport
        self.coreAiFetch = coreAiFetch
    }

    /// 値を取れないとき（FFI のないビルド、呼び出しの失敗）の値。通信する機能を出さない側に倒す
    public static let unavailable = EditionCapabilities(edition: .normal, versionCheck: false, fileImport: true)
}

/// Core AI の取得（`ikari-data model fetch --core-ai`。ADR 0091 §5）の様子。文は Rust が作る（`text`）
public struct CoreAiFetchProgress: Sendable, Equatable {
    public enum Phase: Sendable, Equatable { case running, done, failed, cancelled }
    public let phase: Phase
    public let received: UInt64
    public let total: UInt64?
    public let text: String

    public init(phase: Phase, received: UInt64, total: UInt64?, text: String) {
        self.phase = phase
        self.received = received
        self.total = total
        self.text = text
    }
}

/// 走っている Core AI の取得。画面の模型と試験は、この形の偽物を差し替える
public protocol CoreAiFetching: AnyObject, Sendable {
    func poll() -> CoreAiFetchProgress?
    func cancel()
}

/// Core AI の取得を始める口（失敗は利用者に見せる文）
public typealias CoreAiFetchStarter = @Sendable (_ modelID: String, _ arch: String) -> Result<any CoreAiFetching, CoreAiFetchStartError>

public struct CoreAiFetchStartError: Error, Sendable, Equatable {
    public let message: String
    public init(message: String) { self.message = message }
}

#if IKARI_HAS_SHELL_FFI

extension ShellABIStatus {
    init(_ raw: Int32) {
        switch raw {
        case Int32(IKARI_SHELL_OK.rawValue): self = .ok
        case Int32(IKARI_SHELL_ERR_NULL.rawValue): self = .null
        case Int32(IKARI_SHELL_ERR_INVALID_HANDLE.rawValue): self = .invalidHandle
        case Int32(IKARI_SHELL_ERR_DECODE.rawValue): self = .decode
        case Int32(IKARI_SHELL_ERR_BUSY.rawValue): self = .busy
        case Int32(IKARI_SHELL_ERR_PANIC.rawValue): self = .panic
        case Int32(IKARI_SHELL_ERR_UNIMPLEMENTED.rawValue): self = .unimplemented
        default: self = .unknown(raw)
        }
    }
}

extension ShellDownKind {
    var raw: UInt8 {
        switch self {
        case .interrupted: UInt8(IKARI_SHELL_DOWN_INTERRUPTED.rawValue)
        case .invalidated: UInt8(IKARI_SHELL_DOWN_INVALIDATED.rawValue)
        }
    }
}

/// `ctx` として Rust に渡す箱。Rust が `release` を呼ぶまで生かす（`Unmanaged.passRetained`）。
/// 文字列のコールバックは dispatch のスレッドからだけ呼ばれ、engine_* は `@Sendable` なので、`@unchecked` でよい。
private final class HostBox: @unchecked Sendable {
    let host: ShellHost
    init(_ host: ShellHost) { self.host = host }

    static func from(_ ctx: UnsafeMutableRawPointer?) -> HostBox? {
        ctx.map { Unmanaged<HostBox>.fromOpaque($0).takeUnretainedValue() }
    }
}

/// Swift のバイト列を Rust が確保した複製にする（コールバックの *out に入れる。解放は Rust）。
private func rustCopy(_ data: Data) -> IkariShellBuf {
    data.withUnsafeBytes { raw in
        ikari_shell_buf_copy(IkariStr(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count))
    }
}

/// Rust が返したバイト列を `Data` に写して解放する（1 回だけ）。
private func takeRustBuf(_ buf: IkariShellBuf) -> Data {
    defer { ikari_shell_buf_free(buf) }
    guard let ptr = buf.ptr, buf.len > 0 else { return Data() }
    return Data(bytes: ptr, count: buf.len)
}

private func borrowed(_ str: IkariStr) -> Data {
    guard let ptr = str.ptr, str.len > 0 else { return Data() }
    return Data(bytes: ptr, count: str.len)
}

private func withIkariStr<R>(_ data: Data, _ body: (IkariStr) -> R) -> R {
    data.withUnsafeBytes { raw in body(IkariStr(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count)) }
}

private func withIkariStr<R>(_ string: String, _ body: (IkariStr) -> R) -> R {
    withIkariStr(Data(string.utf8), body)
}

private func writeMessage(_ message: (some SwiftProtobuf.Message)?, to out: UnsafeMutablePointer<IkariShellBuf>?) -> Int32 {
    guard let message, let out, let data = try? message.serializedData() else { return 1 }
    out.pointee = rustCopy(data)
    return 0
}

/// `IkariShellHost` の表。関数ポインタは捕捉のないクロージャ（`@convention(c)`）で、`ctx` から箱を引く。
private func makeHostTable(_ host: ShellHost) -> IkariShellHost {
    let ctx = Unmanaged.passRetained(HostBox(host)).toOpaque()
    return IkariShellHost(
        ctx: ctx,
        surrounding: { ctx, out in writeMessage(HostBox.from(ctx)?.host.surrounding(), to: out) },
        selection: { ctx, out in writeMessage(HostBox.from(ctx)?.host.selection(), to: out) },
        engine_connect: { ctx in HostBox.from(ctx)?.host.engineConnect() ?? 0 },
        engine_request: { ctx, handle, bytes, timeoutMs, reply in
            guard let box = HostBox.from(ctx) else { return Int32(IKARI_SHELL_TRANSPORT_UNAVAILABLE.rawValue) }
            switch box.host.engineRequest(handle, borrowed(bytes), timeoutMs) {
            case .ok(let data):
                reply?.pointee = rustCopy(data)
                return Int32(IKARI_SHELL_TRANSPORT_OK.rawValue)
            case .unavailable: return Int32(IKARI_SHELL_TRANSPORT_UNAVAILABLE.rawValue)
            case .timeout: return Int32(IKARI_SHELL_TRANSPORT_TIMEOUT.rawValue)
            }
        },
        engine_post: { ctx, handle, bytes in HostBox.from(ctx)?.host.enginePost(handle, borrowed(bytes)) },
        engine_close: { ctx, handle in HostBox.from(ctx)?.host.engineClose(handle) },
        engine_pid: { ctx, handle in HostBox.from(ctx)?.host.enginePid(handle) ?? -1 },
        release: { ctx in
            guard let ctx else { return }
            Unmanaged<HostBox>.fromOpaque(ctx).release()
        }
    )
}

/// 落ちた通知の口。**どのスレッドからでも呼べる**（解放ずみの shell には何もしない）。
public struct ShellDownNotifier: Sendable {
    let bits: UInt

    public func engineDown(generation: UInt64, kind: ShellDownKind) {
        ikari_shell_engine_down(OpaquePointer(bitPattern: bits), generation, kind.raw)
    }
}

/// `IkariShell` の持ち主。`new`・`dispatch`・解放（deinit）は 1 つのスレッド（主スレッド）から使う。
public final class ShellABI {
    public struct CreateError: Error, Equatable {
        public let message: String
    }

    private let handle: OpaquePointer

    /// `diagDir` は診断ログのディレクトリ（ADR 0051）。空なら起動中の印を持たない（既定。配線は R3）
    public init(shellVersion: String, settingsPath: String, resourcesDir: String, diagDir: String = "", host: ShellHost) throws {
        var error = IkariShellBuf(ptr: nil, len: 0)
        let table = makeHostTable(host)
        let created = withIkariStr(shellVersion) { version in
            withIkariStr(settingsPath) { settings in
                withIkariStr(resourcesDir) { resources in
                    withIkariStr(diagDir) { diag in
                        var config = IkariShellConfig(shell_version: version, settings_path: settings, resources_dir: resources, diag_dir: diag)
                        return ikari_shell_new(&config, table, &error)
                    }
                }
            }
        }
        let message = String(decoding: takeRustBuf(error), as: UTF8.self)
        guard let created else { throw CreateError(message: message) }
        handle = created
    }

    /// 殻の正常な終わりを印に残す（`applicationWillTerminate` から 1 回。ADR 0051。呼び出しの配線は R3）
    public func noteExit() { ikari_shell_note_exit(handle) }

    deinit { ikari_shell_free(handle) }

    public var downNotifier: ShellDownNotifier { ShellDownNotifier(bits: UInt(bitPattern: handle)) }

    /// イベントを 1 つ渡し、動作の列を返す。誤りの回も列は有効（pass_through の 1 つ）。
    public func dispatch(_ event: Ikari_Shell_V1_ShellEvent) -> (status: ShellABIStatus, actions: [Ikari_Shell_V1_ShellAction]) {
        // serializedData は、必須の欄のない proto3 では失敗しない。失敗したら空のバイト列（Rust が decode の誤りにする）
        let bytes = (try? event.serializedData()) ?? Data()
        return dispatch(bytes: bytes)
    }

    /// バイト列のままの版（テストと計測）。
    public func dispatch(bytes: Data) -> (status: ShellABIStatus, actions: [Ikari_Shell_V1_ShellAction]) {
        var out = IkariShellBuf(ptr: nil, len: 0)
        let raw = withIkariStr(bytes) { ikari_shell_dispatch(handle, $0, &out) }
        let actions = (try? Ikari_Shell_V1_ShellActions(serializedBytes: takeRustBuf(out)))?.actions ?? []
        return (ShellABIStatus(raw), actions)
    }
}

/// 候補ウィンドウの配置（`ikari_panel_*`。状態を持たない。どのスレッドからでも呼べる）。
public enum ShellPanelGeometry {
    public static func resolveAnchor(_ request: Ikari_Shell_V1_PanelAnchorRequest) -> Ikari_Shell_V1_PanelAnchor? {
        call(request, ikari_panel_resolve_anchor)
    }

    public static func layout(_ request: Ikari_Shell_V1_PanelLayoutRequest) -> Ikari_Shell_V1_PanelPlacement? {
        call(request, ikari_panel_layout)
    }

    private static func call<Request: SwiftProtobuf.Message, Reply: SwiftProtobuf.Message>(
        _ request: Request, _ function: (IkariStr, UnsafeMutablePointer<IkariShellBuf>?) -> Int32
    ) -> Reply? {
        guard let bytes = try? request.serializedData() else { return nil }
        var out = IkariShellBuf(ptr: nil, len: 0)
        let status = withIkariStr(bytes) { function($0, &out) }
        let data = takeRustBuf(out)
        guard status == Int32(IKARI_SHELL_OK.rawValue) else { return nil }
        return try? Reply(serializedBytes: data)
    }
}

/// 設定アプリの口（`ikari_settings_*`。状態を持たない。どのスレッドからでも呼べる）。ADR 0041 §2.3
public enum ShellSettings {
    /// `ikari_settings_app`。Model の検証・整形・変更の組み立て。失敗（版のずれ、panic）は nil
    public static func app(_ body: Ikari_Settings_V1_AppRequest.OneOf_Body) -> Ikari_Settings_V1_AppReply.OneOf_Body? {
        var request = Ikari_Settings_V1_AppRequest()
        request.body = body
        guard let bytes = try? request.serializedData() else { return nil }
        var out = IkariShellBuf(ptr: nil, len: 0)
        let status = withIkariStr(bytes) { ikari_settings_app($0, &out) }
        let data = takeRustBuf(out)
        guard status == Int32(IKARI_SHELL_OK.rawValue) else { return nil }
        return (try? Ikari_Settings_V1_AppReply(serializedBytes: data))?.body
    }

    /// `ikari_settings_validate`。`settings.tsv` の文字列を読み、設定の一式と警告を返す
    public static func validate(_ text: String) -> Ikari_Shell_V1_SettingsValidation? {
        var out = IkariShellBuf(ptr: nil, len: 0)
        let status = withIkariStr(text) { ikari_settings_validate($0, &out) }
        let data = takeRustBuf(out)
        guard status == Int32(IKARI_SHELL_OK.rawValue) else { return nil }
        return try? Ikari_Shell_V1_SettingsValidation(serializedBytes: data)
    }

    /// `ikari_settings_edition_capabilities`。版と、画面に出してよい機能。失敗（panic）は nil
    public static func editionCapabilities() -> EditionCapabilities? {
        var out = IkariEditionCapabilities()
        let status = ikari_settings_edition_capabilities(&out)
        guard status == Int32(IKARI_SHELL_OK.rawValue) else { return nil }
        let edition: EditionCapabilities.Edition = out.edition == Int32(IKARI_EDITION_OFFLINE.rawValue) ? .offline : .normal
        return EditionCapabilities(
            edition: edition,
            versionCheck: out.version_check != 0,
            fileImport: out.file_import != 0,
            coreAiFetch: out.core_ai_fetch != 0)
    }

    /// `ikari_settings_core_ai_fetch_start`。利用者がボタンを押したときだけ呼ぶ
    public static let startCoreAiFetch: CoreAiFetchStarter = { modelID, arch in
        var handle: OpaquePointer?
        var msg = IkariShellBuf(ptr: nil, len: 0)
        let status = withIkariStr(modelID) { id in
            withIkariStr(arch) { arch in
                ikari_settings_core_ai_fetch_start(id.ptr, id.len, arch.ptr, arch.len, &handle, &msg)
            }
        }
        let text = String(decoding: takeRustBuf(msg), as: UTF8.self)
        guard status == Int32(IKARI_SHELL_OK.rawValue), let handle else {
            return .failure(CoreAiFetchStartError(message: text))
        }
        return .success(FFICoreAiFetch(handle: handle))
    }
}

/// `IkariSettingsFetch` のハンドル（解放は deinit で 1 回）
private final class FFICoreAiFetch: CoreAiFetching, @unchecked Sendable {
    private let handle: OpaquePointer
    init(handle: OpaquePointer) { self.handle = handle }
    deinit { ikari_settings_fetch_free(handle) }

    func poll() -> CoreAiFetchProgress? {
        var status = IkariSettingsFetchStatus()
        var text = IkariShellBuf(ptr: nil, len: 0)
        let result = ikari_settings_fetch_poll(handle, &status, &text)
        let message = String(decoding: takeRustBuf(text), as: UTF8.self)
        guard result == Int32(IKARI_SHELL_OK.rawValue) else { return nil }
        let phase: CoreAiFetchProgress.Phase =
            switch status.phase {
            case 0: .running
            case 1: .done
            case 3: .cancelled
            default: .failed
            }
        return CoreAiFetchProgress(
            phase: phase, received: status.received, total: status.has_total != 0 ? status.total : nil, text: message)
    }

    func cancel() { _ = ikari_settings_fetch_cancel(handle) }
}

#else

/// FFI のないビルド。何もしない。
public struct ShellDownNotifier: Sendable {
    public func engineDown(generation: UInt64, kind: ShellDownKind) {}
}

/// FFI のないビルド。作れない（IkariIME はキーをすべてアプリに渡す）。
public final class ShellABI {
    public struct CreateError: Error, Equatable {
        public let message: String
    }

    public init(shellVersion: String, settingsPath: String, resourcesDir: String, diagDir: String = "", host: ShellHost) throws {
        throw CreateError(message: "shell-ffi is not linked")
    }

    public func noteExit() {}

    public var downNotifier: ShellDownNotifier { ShellDownNotifier() }

    public func dispatch(_ event: Ikari_Shell_V1_ShellEvent) -> (status: ShellABIStatus, actions: [Ikari_Shell_V1_ShellAction]) {
        (.unimplemented, [])
    }
}

/// FFI のないビルド。設定アプリの Model は値を作れない（呼び手は既定の空の値で画面を出す）。
public enum ShellSettings {
    public static func app(_ body: Ikari_Settings_V1_AppRequest.OneOf_Body) -> Ikari_Settings_V1_AppReply.OneOf_Body? { nil }
    public static func validate(_ text: String) -> Ikari_Shell_V1_SettingsValidation? { nil }
    public static func editionCapabilities() -> EditionCapabilities? { nil }
    public static let startCoreAiFetch: CoreAiFetchStarter = { _, _ in
        .failure(CoreAiFetchStartError(message: ""))
    }
}

/// FFI のないビルド。配置は決められない（呼び手が代わりの値を使う）。
public enum ShellPanelGeometry {
    public static func resolveAnchor(_ request: Ikari_Shell_V1_PanelAnchorRequest) -> Ikari_Shell_V1_PanelAnchor? { nil }
    public static func layout(_ request: Ikari_Shell_V1_PanelLayoutRequest) -> Ikari_Shell_V1_PanelPlacement? { nil }
}

#endif
