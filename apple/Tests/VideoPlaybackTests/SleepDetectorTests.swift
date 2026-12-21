import Testing
@testable import VideoPlayback

@Suite("Sleep detection from AirPods (D111)")
struct SleepDetectorTests {
    private static let degree = Double.pi / 180

    /// Feeds one pose per second from `from` to `to` seconds; the first `true`, if any.
    private static func run(_ detector: inout SleepDetector, pitch: Double, roll: Double = 0,
                            from: Int, to: Int) -> Int? {
        for second in from...to where detector.update(.init(pitch: pitch * degree, roll: roll * degree), at: Double(second)) {
            return second
        }
        return nil
    }

    @Test func stillHeadIsAskedAfterTenMinutesNotBefore() {
        var detector = SleepDetector()
        // Breathing and sensor noise of a few degrees is not movement.
        for second in 0..<600 {
            let pitch = Double(second % 3) * 1.5
            let asleep = detector.update(.init(pitch: pitch * Self.degree, roll: 0), at: Double(second))
            #expect(!asleep)
        }
        let asleep = detector.update(.init(pitch: 0, roll: 0), at: 600)
        #expect(asleep)
    }

    @Test func movingHeadIsNeverAsked() {
        var detector = SleepDetector()
        for minute in 0..<30 {
            let pitch = minute.isMultiple(of: 2) ? 0.0 : 8.0
            let first1 = Self.run(&detector, pitch: pitch, from: minute * 60, to: minute * 60 + 59)
            #expect(first1 == nil)
        }
    }

    @Test func headThatDropsAndStaysIsAskedAfterTwoMinutes() {
        var detector = SleepDetector()
        let first2 = Self.run(&detector, pitch: 0, from: 0, to: 300)
        #expect(first2 == nil)
        // Nods forward by 30 degrees and stays there.
        let first3 = Self.run(&detector, pitch: -30, from: 301, to: 1000)
        #expect(first3 == 301 + 120)
    }

    @Test func sidewaysTiltCountsLikeANod() {
        var detector = SleepDetector()
        let first4 = Self.run(&detector, pitch: 0, from: 0, to: 60)
        #expect(first4 == nil)
        let first5 = Self.run(&detector, pitch: 0, roll: 25, from: 61, to: 1000)
        #expect(first5 == 61 + 120)
    }

    @Test func resetStartsTheStillTimeAgain() {
        var detector = SleepDetector()
        let first6 = Self.run(&detector, pitch: 0, from: 0, to: 590)
        #expect(first6 == nil)
        detector.reset()
        let first7 = Self.run(&detector, pitch: 0, from: 591, to: 1190)
        #expect(first7 == nil)
        let asleep = detector.update(.init(pitch: 0, roll: 0), at: 1191)
        #expect(asleep)
    }
}
