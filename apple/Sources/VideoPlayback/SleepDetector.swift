import Foundation

/// Guesses from the head movement of AirPods that the person watching fell asleep (D111): the
/// head stays nearly still for ten minutes, or tilts far forward or sideways and then stays still
/// for two. It only decides when to ask "Still watching?"; the person's answer is what counts.
///
/// ponytail: thresholds from reasoning, not from measured nights; a person lying motionless
/// while awake gets the question too. Tune `stillLimit`, `afterTiltLimit` and the angles once
/// real nights are logged.
public struct SleepDetector: Sendable {
    /// Head orientation in radians. Yaw is left out: it drifts on AirPods and would read as
    /// movement, and turning the head says little about sleep.
    public struct Pose: Sendable, Equatable {
        public var pitch: Double
        public var roll: Double

        public init(pitch: Double, roll: Double) {
            self.pitch = pitch
            self.roll = roll
        }
    }

    /// Seconds without movement before asking.
    public static let stillLimit: Double = 600
    /// Seconds without movement after a large tilt (nodding off, sinking into the pillow).
    public static let afterTiltLimit: Double = 120
    /// Smaller changes are breathing and sensor noise.
    public static let moveAngle = 5 * Double.pi / 180
    /// A change at least this large counts as a tilt.
    public static let tiltAngle = 20 * Double.pi / 180

    private var reference: Pose?
    private var stillSince: Double = 0
    private var tilted = false

    public init() {}

    /// Starts over, for example after the person answered or playback resumed.
    public mutating func reset() {
        reference = nil
        tilted = false
    }

    /// Takes one sample at `time` seconds (any steady clock); `true` once the person seems asleep.
    public mutating func update(_ pose: Pose, at time: Double) -> Bool {
        guard let reference else {
            self.reference = pose
            stillSince = time
            return false
        }
        let change = max(abs(pose.pitch - reference.pitch), abs(pose.roll - reference.roll))
        if change > Self.moveAngle {
            tilted = change >= Self.tiltAngle
            self.reference = pose
            stillSince = time
            return false
        }
        return time - stillSince >= (tilted ? Self.afterTiltLimit : Self.stillLimit)
    }
}
