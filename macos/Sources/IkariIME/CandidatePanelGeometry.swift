// 候補ウィンドウの配置のうち、OS の画面からしか決まらない部分（純関数。ADR 0014 §2.2、spec の「候補ウィンドウの配置」）。
// 上下と左右のずらし方は shell-core の `layout_panel` が決める。ここは、渡す画面の範囲と文字との隙間を用意し、
// 返ってきた枠を画素に揃えるだけ。
import AppKit
import IkariProto
import IkariShellABI

/// 画面 1 枚（`NSScreen` から取った値。テストで画面を差し替えられるように分ける）
struct PanelScreen: Equatable {
    var frame: CGRect
    /// Dock とメニューバーを除いた範囲
    var visibleFrame: CGRect
    var backingScale: CGFloat

    @MainActor static var all: [PanelScreen] {
        NSScreen.screens.map {
            PanelScreen(frame: $0.frame, visibleFrame: $0.visibleFrame, backingScale: $0.backingScaleFactor)
        }
    }
}

enum CandidatePanelGeometry {
    /// 文字の行の矩形とパネルの間の隙間。欧文のフォントでは、太い下線の下端が行の矩形の下端まで 1pt しかなく
    /// （AppKit で描いて測った）、隙間なしだとパネルの枠と下線がくっついて見える
    static let textGap: CGFloat = 2

    /// アンカーのある画面。どの画面にも入っていなければ、いちばん近い画面（マウスのある画面に飛ばさない）
    static func screen(for anchor: CGRect, in screens: [PanelScreen]) -> PanelScreen? {
        let point = CGPoint(x: anchor.minX, y: anchor.midY)
        return screens.first { $0.frame.contains(point) }
            ?? screens.min { squaredDistance(from: point, to: $0.frame) < squaredDistance(from: point, to: $1.frame) }
    }

    private static func squaredDistance(from point: CGPoint, to rect: CGRect) -> CGFloat {
        let dx = max(rect.minX - point.x, 0, point.x - rect.maxX)
        let dy = max(rect.minY - point.y, 0, point.y - rect.maxY)
        return dx * dx + dy * dy
    }

    /// パネルを置いてよい範囲。ふつうは `visibleFrame`。
    /// 文字が Dock の範囲にあるとき（フルスクリーンのアプリなど）は、文字の所まで広げる。広げないと、パネルが
    /// `visibleFrame` の端まで押し戻されて文字から離れる。広げるのは文字の位置までなので、文字より外側には出ない。
    /// 広げるのは左と下だけで、右と上は広げない（右は左へずらすだけで、上は文字の下に置くので、どちらも文字から離れない）
    static func usableFrame(for anchor: CGRect, on screen: PanelScreen) -> CGRect {
        let visible = screen.visibleFrame
        let minX = min(visible.minX, max(anchor.minX, screen.frame.minX))
        let minY = min(visible.minY, max(anchor.minY, screen.frame.minY))
        return CGRect(x: minX, y: minY, width: visible.maxX - minX, height: visible.maxY - minY)
    }

    /// 計算に使えるアンカー。有限でない値は 0 にし（shell-core の `sanitize_coordinate` と同じ）、画面の外の部分は
    /// 画面の端に寄せる。寄せないと、画面の上にはみ出した矩形で、パネルも画面の外に出る
    static func clampedAnchor(_ anchor: CGRect, to frame: CGRect) -> CGRect {
        func finite(_ value: CGFloat) -> CGFloat { value.isFinite ? value : 0 }
        func clamp(_ value: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat { min(max(value, low), high) }
        let x = finite(anchor.origin.x)
        let y = finite(anchor.origin.y)
        let minX = clamp(x, frame.minX, frame.maxX)
        let maxX = clamp(x + finite(anchor.size.width), minX, frame.maxX)
        let minY = clamp(y, frame.minY, frame.maxY)
        let maxY = clamp(y + finite(anchor.size.height), minY, frame.maxY)
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }

    /// 上下に隙間を足したアンカー。上下を決める計算にも隙間が入るよう、置いたあとではなく渡す前に足す
    static func paddedAnchor(_ anchor: CGRect) -> CGRect {
        CGRect(
            x: anchor.minX, y: anchor.minY - textGap, width: anchor.width, height: anchor.height + textGap * 2)
    }

    /// 枠の位置を画素の境目に揃える（端数の位置だと文字がにじむ）。文字に重ならないよう、文字から遠い向きに丸める
    static func pixelAligned(_ frame: CGRect, side: PanelSide, scale: CGFloat) -> CGRect {
        guard scale > 0 else { return frame }
        let y = side == .above ? (frame.minY * scale).rounded(.up) : (frame.minY * scale).rounded(.down)
        return CGRect(
            x: (frame.minX * scale).rounded(.down) / scale, y: y / scale, width: frame.width, height: frame.height)
    }

    /// パネルの枠と、文字の上下どちらに置いたか。画面が 1 つもなければ nil
    static func place(
        size: CGSize, reservedHeight: CGFloat, anchor: CGRect, screens: [PanelScreen]
    ) -> (frame: CGRect, side: PanelSide)? {
        guard let screen = screen(for: anchor, in: screens) else { return nil }
        let anchor = clampedAnchor(anchor, to: screen.frame)
        let padded = paddedAnchor(anchor)
        var request = Ikari_Shell_V1_PanelLayoutRequest()
        request.anchor = .init(padded)
        request.width = Double(size.width)
        request.height = Double(size.height)
        request.reservedHeight = Double(reservedHeight)
        request.visibleFrame = .init(usableFrame(for: anchor, on: screen))
        // 上下は shell-core が決める。決められないとき（FFI なし）はアンカーの下に置く
        let placement = ShellPanelGeometry.layout(request)
        let side: PanelSide = placement?.side ?? .below
        let frame =
            placement.map { CGRect($0.frame) }
            ?? CGRect(x: padded.minX, y: padded.minY - size.height, width: size.width, height: size.height)
        return (pixelAligned(frame, side: side, scale: screen.backingScale), side)
    }
}
