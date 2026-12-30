// 入力メニューの `NSMenu` への写し（#769: コマンドの無い項目は、押せない案内の 1 行になる）。
import AppKit
import IkariProto
import Testing

@testable import IkariIME

@Suite struct MenuBuilderTests {
    private func item(
        kind: Ikari_Shell_V1_MenuItemKind, title: String = "", enabled: Bool = true, command: Bool = false
    ) -> Ikari_Shell_V1_MenuItem {
        var item = Ikari_Shell_V1_MenuItem()
        item.kind = kind
        item.title = title
        item.enabled = enabled
        if command {
            var menuCommand = Ikari_Shell_V1_MenuCommand()
            menuCommand.openSettings = Ikari_Shell_V1_OpenSettings()
            item.command = menuCommand
        }
        return item
    }

    @Test @MainActor func aNoteWithoutACommandIsADisabledLineAndSeparatorsStaySeparators() {
        var model = Ikari_Shell_V1_MenuModel()
        model.items = [
            item(kind: .action, title: "案内", enabled: false),
            item(kind: .separator, enabled: false),
            item(kind: .action, title: "環境設定…", command: true),
        ]
        let menu = MenuCache.makeMenu(
            model, selectors: MenuSelectors(command: #selector(NSObject.description), preferences: #selector(NSObject.description)))
        #expect(menu.items.count == 3)
        #expect(menu.items[0].title == "案内")
        #expect(!menu.items[0].isEnabled)
        #expect(!menu.items[0].isSeparatorItem)
        #expect(menu.items[1].isSeparatorItem)
        #expect(menu.items[2].title == "環境設定…")
        #expect(menu.items[2].isEnabled)
    }
}
