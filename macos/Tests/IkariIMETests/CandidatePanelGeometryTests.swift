// 候補ウィンドウの座標（文字のすぐ下か、すぐ上）。座標は AppKit（左下が原点、y は上向き）。
import AppKit
import IkariProto
import Testing

@testable import IkariIME

private let gap = CandidatePanelGeometry.textGap
/// 主ディスプレイ（Retina）。メニューバー 25、Dock 70 を除く
private let main = PanelScreen(
    frame: CGRect(x: 0, y: 0, width: 1440, height: 900), visibleFrame: CGRect(x: 0, y: 70, width: 1440, height: 805),
    backingScale: 2)
/// 左に置いた 2 枚目（非 Retina。原点が負）
private let left = PanelScreen(
    frame: CGRect(x: -1920, y: 100, width: 1920, height: 1080),
    visibleFrame: CGRect(x: -1920, y: 100, width: 1920, height: 1055), backingScale: 1)

@Suite struct CandidatePanelGeometryTests {
    // MARK: 画面の選び方

    @Test func theScreenIsTheOneContainingTheText() {
        #expect(CandidatePanelGeometry.screen(for: CGRect(x: 300, y: 500, width: 0, height: 18), in: [main, left]) == main)
        #expect(CandidatePanelGeometry.screen(for: CGRect(x: -80, y: 500, width: 0, height: 18), in: [main, left]) == left)
    }

    /// 画面の外（右端ちょうどを含む）なら、いちばん近い画面。並び順では決まらない
    @Test func outsideEveryScreenPicksTheNearest() {
        let atRightEdge = CGRect(x: 1440, y: 500, width: 0, height: 18)
        #expect(CandidatePanelGeometry.screen(for: atRightEdge, in: [left, main]) == main)
        let farLeft = CGRect(x: -2000, y: 500, width: 0, height: 18)
        #expect(CandidatePanelGeometry.screen(for: farLeft, in: [main, left]) == left)
        #expect(CandidatePanelGeometry.screen(for: farLeft, in: []) == nil)
    }

    // MARK: 置いてよい範囲

    @Test func usableFrameIsTheVisibleFrameForOrdinaryText() {
        let text = CGRect(x: 300, y: 500, width: 0, height: 18)
        #expect(CandidatePanelGeometry.usableFrame(for: text, on: main) == main.visibleFrame)
    }

    /// Dock の範囲の文字（フルスクリーン）では、文字の下端までだけ広げる。画面の外へは広げない
    @Test func usableFrameReachesTextInTheDockAreaButNotBeyondTheScreen() {
        let inDock = CandidatePanelGeometry.usableFrame(for: CGRect(x: 300, y: 20, width: 0, height: 18), on: main)
        #expect(inDock == CGRect(x: 0, y: 20, width: 1440, height: 855))
        let offscreen = CandidatePanelGeometry.usableFrame(for: CGRect(x: -50, y: -40, width: 0, height: 18), on: main)
        #expect(offscreen.minX == 0 && offscreen.minY == 0)
        #expect(offscreen.maxX == main.visibleFrame.maxX && offscreen.maxY == main.visibleFrame.maxY)
    }

    // MARK: 隙間と画素

    @Test func thePaddingIsOnlyAboveAndBelow() {
        let text = CGRect(x: 300, y: 500, width: 10, height: 18)
        #expect(CandidatePanelGeometry.paddedAnchor(text) == text.insetBy(dx: 0, dy: -gap))
    }

    @Test func roundingToPixelsMovesAwayFromTheText() {
        let frame = CGRect(x: 10.3, y: 20.3, width: 160, height: 78)
        let below1x = CandidatePanelGeometry.pixelAligned(frame, side: .below, scale: 1)
        let above1x = CandidatePanelGeometry.pixelAligned(frame, side: .above, scale: 1)
        let above2x = CandidatePanelGeometry.pixelAligned(frame, side: .above, scale: 2)
        #expect(below1x.origin == CGPoint(x: 10, y: 20))
        #expect(above1x.origin == CGPoint(x: 10, y: 21))
        #expect(above2x.origin == CGPoint(x: 10, y: 20.5))
        #expect(above2x.size == frame.size)
    }

    #if IKARI_HAS_SHELL_FFI
    // MARK: shell-core の配置とつないだ結果（FFI があるときだけ）

    private static let width: CGFloat = 200

    @MainActor private func place(
        _ text: CGRect, rows: Int, reserved: Int, screens: [PanelScreen] = [main, left]
    ) -> (frame: CGRect, side: PanelSide) {
        CandidatePanelGeometry.place(
            size: CGSize(width: Self.width, height: CandidateView.height(rows: rows)),
            reservedHeight: CandidateView.height(rows: reserved), anchor: text, screens: screens, fallbackFrame: .zero)
    }

    /// 3 行でも、広げた 8 行でも、文字の側の端は動かない
    @MainActor @Test func belowKeepsTheTopEdgeNextToTheText() {
        let text = CGRect(x: 300, y: 500, width: 0, height: 18)
        for rows in [1, 3, 8] {
            let placed = place(text, rows: rows, reserved: 8)
            #expect(placed.side == .below)
            #expect(placed.frame.maxY == text.minY - gap)
            #expect(placed.frame.minX == text.minX)
        }
    }

    @MainActor @Test func aboveKeepsTheBottomEdgeNextToTheText() {
        let text = CGRect(x: 300, y: 150, width: 0, height: 18)
        for rows in [1, 3, 8] {
            let placed = place(text, rows: rows, reserved: 8)
            #expect(placed.side == .above)
            #expect(placed.frame.minY == text.maxY + gap)
        }
    }

    /// 下に入るかは、隙間も入れて決める（ちょうど入る高さと、1pt 足りない高さ）
    @MainActor @Test func theGapCountsWhenDecidingTheSide() {
        let height = CandidateView.height(rows: 3)
        let fits = CGRect(x: 300, y: main.visibleFrame.minY + height + gap, width: 0, height: 18)
        #expect(place(fits, rows: 3, reserved: 3).side == .below)
        #expect(place(fits.offsetBy(dx: 0, dy: -1), rows: 3, reserved: 3).side == .above)
    }

    @MainActor @Test func textInTheDockAreaStillHasThePanelRightAboveIt() {
        let text = CGRect(x: 300, y: 20, width: 0, height: 18)
        let placed = place(text, rows: 1, reserved: 1)
        #expect(placed.side == .above)
        #expect(placed.frame.minY == text.maxY + gap)
    }

    @MainActor @Test func textAtTheTopOfTheScreenHasThePanelBelowIt() {
        let text = CGRect(x: 300, y: 880, width: 0, height: 18)
        let placed = place(text, rows: 3, reserved: 8)
        #expect(placed.side == .below)
        #expect(placed.frame.maxY == text.minY - gap)
    }

    @MainActor @Test func theRightEdgeShiftsLeftAndStaysNextToTheText() {
        let text = CGRect(x: 1400, y: 500, width: 0, height: 18)
        let placed = place(text, rows: 3, reserved: 8)
        #expect(placed.frame.maxX == main.visibleFrame.maxX)
        #expect(placed.frame.maxY == text.minY - gap)
    }

    /// 2 枚目の画面の右端では、隣の画面にはみ出さず、その画面の下端で上下を決める
    @MainActor @Test func theSecondDisplayUsesItsOwnEdges() {
        let text = CGRect(x: -80, y: 150, width: 0, height: 18)
        let placed = place(text, rows: 3, reserved: 8)
        #expect(placed.frame.maxX == left.visibleFrame.maxX)
        #expect(placed.side == .above)
        #expect(placed.frame.minY == text.maxY + gap)
    }

    /// 行の高さが変則（端数、とても低い、高い）でも、文字の矩形に重ならず、離れるのも 1 画素まで
    @MainActor @Test func unusualLineHeightsNeverOverlap() {
        for (y, height) in [(500.3, 17.6), (500.0, 1.0), (400.7, 72.4), (150.3, 23.9)] {
            let text = CGRect(x: 300.4, y: y, width: 0, height: height)
            let placed = place(text, rows: 3, reserved: 8)
            let distance = placed.side == .above ? placed.frame.minY - text.maxY : text.minY - placed.frame.maxY
            #expect(distance >= gap - 0.001 && distance <= gap + 1 / main.backingScale)
        }
    }
    #endif
}

@MainActor
@Suite struct CandidatePanelReservedHeightTests {
    /// 開発者向けの 1 行があっても、広がったあとの実際の高さが、上下を決めるときの高さを超えない
    @Test func reservedHeightIncludesTheDeveloperNote() {
        let view = CandidateView()
        var model = CandidatePanelModel()
        model.reservedRows = 8
        model.candidates = Array(repeating: .init(), count: 8)
        view.model = model
        #expect(view.reservedHeight == view.preferredSize.height)
        model.developerNote = "note"
        view.model = model
        #expect(view.reservedHeight == view.preferredSize.height)
    }
}
