// 殻の XPC 経路で、呼んだスレッドが同期で待った時間の記録（issue #752 の計測。挙動は変えない）。
//
// 判断の置き場所: 記録だけ。待ちの値・順序・分岐は持たない（いつ LM を使うかの判断は Rust のエンジン側）。
// Swift に足す理由: 待っているのは殻のスレッドで、その経過時間は OS の時計でしか取れないため。
// 出すのは、どの待ちか・経過 ms・主スレッドか・結果・口の有無だけ（入力・パスは出さない）。
// 見方: log stream --predicate 'category == "xpc-wait"' --level info（--level info が要る）。
// 流していなかった間の分は、notice で残るので後から log show --predicate 'category == "xpc-wait"' --last 1h でも拾える
import Foundation
import os

/// 同期で待つ場所
enum XPCWaitKind: String, Sendable {
    /// attachSerial の錠待ち（ほかの渡しが終わるのを待つ）
    case lockWait = "lock"
    /// LMCageBroker.current()（口の取得。上限 `LMCageBroker.fetchTimeout`）
    case cageFetch = "fetch"
    /// 口を渡す返事待ち（上限 `XPCTransport.attachTimeout`）
    case attachReply = "attach"
}

/// 待ちの結果
enum XPCWaitOutcome: String, Sendable {
    case success = "ok"
    case failure = "fail"
    case timeout = "timeout"
}

struct XPCWaitRecord: Sendable, Equatable {
    let kind: XPCWaitKind
    let elapsedMillis: Int
    let onMainThread: Bool
    let outcome: XPCWaitOutcome
    /// 待ったあと、口を持っているか。錠待ちでは意味がないので nil（ログに出さない）
    let hasEndpoint: Bool?

    /// ログの 1 行（例: `xpc-wait kind=fetch ms=3004 main=1 outcome=timeout endpoint=0`）
    var line: String {
        var text =
            "xpc-wait kind=\(kind.rawValue) ms=\(elapsedMillis) main=\(onMainThread ? 1 : 0)"
            + " outcome=\(outcome.rawValue)"
        if let hasEndpoint { text += " endpoint=\(hasEndpoint ? 1 : 0)" }
        return text
    }
}

enum XPCWaitProbe {
    /// これ未満の待ちは記録しない（暫定の値。打鍵のたびに出さないため。#752 の計測の結果で見直す）。
    /// ただし時間切れは、短くても必ず記録する
    static let minRecordedMillis = 5

    private static let log = Logger(subsystem: IkariIdentifiers.shell, category: "xpc-wait")

    static func elapsedMillis(_ duration: Duration) -> Int {
        let (seconds, attoseconds) = duration.components
        return Int(seconds) * 1000 + Int(attoseconds / 1_000_000_000_000_000)
    }

    /// 口の取得の結果の分類。取れなくて、待ちが上限に届いていれば時間切れ
    /// （取り直しの休止中などで、すぐ nil が返るものは失敗）
    static func classifyFetch(gotEndpoint: Bool, elapsedMillis: Int, limit: Duration) -> XPCWaitOutcome {
        if gotEndpoint { return .success }
        return elapsedMillis >= Self.elapsedMillis(limit) ? .timeout : .failure
    }

    /// 口を渡す返事待ちの分類。返事が無ければ時間切れ、返事が不受理なら失敗
    static func classifyAttach(replied: Bool, accepted: Bool) -> XPCWaitOutcome {
        guard replied else { return .timeout }
        return accepted ? .success : .failure
    }

    static func shouldRecord(elapsedMillis: Int, outcome: XPCWaitOutcome) -> Bool {
        outcome == .timeout || elapsedMillis >= minRecordedMillis
    }

    /// `body` の経過時間を測る。`body` が返す (値, 口の有無, 経過 ms から結果を決める関数) を記録に使う。返り値は body のものをそのまま返す
    static func measure<T>(
        _ kind: XPCWaitKind, _ body: () -> (value: T, hasEndpoint: Bool?, outcome: (_ elapsedMillis: Int) -> XPCWaitOutcome)
    ) -> T {
        // 待ち側（DispatchTime）と同じく、スリープ中は進まない時計で測る
        let clock = SuspendingClock()
        let start = clock.now
        let result = body()
        let ms = elapsedMillis(start.duration(to: clock.now))
        let outcome = result.outcome(ms)
        if shouldRecord(elapsedMillis: ms, outcome: outcome) {
            let record = XPCWaitRecord(
                kind: kind, elapsedMillis: ms, onMainThread: Thread.isMainThread,
                outcome: outcome, hasEndpoint: result.hasEndpoint)
            log.notice("\(record.line, privacy: .public)")
        }
        return result.value
    }
}
