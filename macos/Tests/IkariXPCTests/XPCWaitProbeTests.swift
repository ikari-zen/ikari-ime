import Testing

@testable import IkariXPC

/// 待ち時間の記録の、純粋な部分（#752 の計測）
@Suite struct XPCWaitProbeTests {
    @Test func elapsedMillisConvertsDuration() {
        #expect(XPCWaitProbe.elapsedMillis(.milliseconds(7)) == 7)
        #expect(XPCWaitProbe.elapsedMillis(.seconds(3)) == 3000)
        #expect(XPCWaitProbe.elapsedMillis(.microseconds(900)) == 0)
    }

    @Test func shortWaitsAreNotRecordedButTimeoutsAre() {
        #expect(!XPCWaitProbe.shouldRecord(elapsedMillis: 4, outcome: .success))
        #expect(!XPCWaitProbe.shouldRecord(elapsedMillis: 4, outcome: .failure))
        #expect(XPCWaitProbe.shouldRecord(elapsedMillis: 5, outcome: .success))
        #expect(XPCWaitProbe.shouldRecord(elapsedMillis: 0, outcome: .timeout))
    }

    @Test func fetchClassification() {
        let limit = LMCageBroker.fetchTimeout
        #expect(XPCWaitProbe.classifyFetch(gotEndpoint: true, elapsedMillis: 3500, limit: limit) == .success)
        #expect(XPCWaitProbe.classifyFetch(gotEndpoint: false, elapsedMillis: 2, limit: limit) == .failure)
        #expect(XPCWaitProbe.classifyFetch(gotEndpoint: false, elapsedMillis: 3000, limit: limit) == .timeout)
    }

    @Test func attachClassification() {
        #expect(XPCWaitProbe.classifyAttach(replied: false, accepted: false) == .timeout)
        #expect(XPCWaitProbe.classifyAttach(replied: true, accepted: false) == .failure)
        #expect(XPCWaitProbe.classifyAttach(replied: true, accepted: true) == .success)
    }

    @Test func lockLineOmitsEndpoint() {
        let record = XPCWaitRecord(
            kind: .lockWait, elapsedMillis: 12, onMainThread: false, outcome: .success, hasEndpoint: nil)
        #expect(record.line == "xpc-wait kind=lock ms=12 main=0 outcome=ok")
    }

    @Test func lineFormat() {
        let record = XPCWaitRecord(
            kind: .cageFetch, elapsedMillis: 3004, onMainThread: true, outcome: .timeout, hasEndpoint: false)
        #expect(record.line == "xpc-wait kind=fetch ms=3004 main=1 outcome=timeout endpoint=0")
    }
}
