// 起動の引数（ADR 0005 §6.2「引数で開くタブ」）。殻が `NSWorkspace.openApplication` の configuration.arguments で渡す。
import Foundation

struct LaunchOptions: Equatable {
    /// 開くタブ（`SettingsTab.rawValue`）。指定がなければ先頭
    var tab: SettingsTab?
    #if DEBUG
    /// 本物の殻の代わりに、メモリ上の偽の殻とエンジンにつなぐ（画面の確認用。リリースのビルドには入れない）
    var fakeBridge = false
    #endif

    static let tabFlag = "--tab"
    #if DEBUG
    static let fakeBridgeFlag = "--fake-bridge"
    #endif

    /// `--tab dictionary` と `--tab=dictionary` の両方を読む。知らないタブ名と引数は無視する
    static func parse(_ arguments: [String]) -> LaunchOptions {
        var options = LaunchOptions()
        var remaining = arguments[...]
        while let argument = remaining.popFirst() {
            #if DEBUG
            if argument == fakeBridgeFlag {
                options.fakeBridge = true
                continue
            }
            #endif
            if argument == tabFlag {
                if let name = remaining.first, let tab = SettingsTab(rawValue: name) {
                    options.tab = tab
                    remaining.removeFirst()
                }
            } else if argument.hasPrefix(tabFlag + "="), let tab = SettingsTab(rawValue: String(argument.dropFirst(tabFlag.count + 1))) {
                options.tab = tab
            }
        }
        return options
    }
}
