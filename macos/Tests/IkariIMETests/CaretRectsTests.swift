// キャレットの矩形は遅延で返し、終わったあとは何度呼んでも nil（#796 LT-N3）。
import AppKit
import Testing

@testable import IkariIME

struct CaretRectsTests {
    @Test func stopsAfterTheFirstRectWhenThereIsNoMarkedRange() {
        let client = FakeTextClient(document: "")
        var iterator = ClientAccess(client: client).caretRects().makeIterator()
        #expect(iterator.next() != nil)
        for _ in 0..<5 { #expect(iterator.next() == nil) }
    }

    @Test func givesThreeRectsWithAMarkedRangeThenStaysFinished() {
        let client = FakeTextClient(document: "あい")
        client.marked = NSRange(location: 0, length: 2)
        var iterator = ClientAccess(client: client).caretRects().makeIterator()
        for _ in 0..<3 { #expect(iterator.next() != nil) }
        for _ in 0..<5 { #expect(iterator.next() == nil) }
    }
}
