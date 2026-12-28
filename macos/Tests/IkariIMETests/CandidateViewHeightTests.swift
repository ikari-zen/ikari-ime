// 候補ウィンドウの高さと、強調する行。
import IkariProto
import Testing

@testable import IkariIME

@MainActor
@Suite struct CandidateViewHeightTests {
    @Test func heightIsRowsOnly() {
        let three: Double = CandidateView.height(rows: 3)
        let zero: Double = CandidateView.height(rows: 0)
        #expect(three == Double(3 * CandidateView.rowHeight))
        #expect(zero == Double(CandidateView.rowHeight))
    }

    /// 選んでいる行なし（ADR 0096 §4）では、先頭の行も強調しない
    @Test func noSelectionHighlightsNoRow() {
        var model = CandidatePanelModel()
        #expect(!CandidateView.isSelected(row: 0, in: model))
        model.selected = 0
        #expect(CandidateView.isSelected(row: 0, in: model))
        #expect(!CandidateView.isSelected(row: 1, in: model))
    }
}
