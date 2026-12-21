#if os(iOS) || os(macOS)
import AVFoundation
import CoreMotion
#if os(macOS)
import CoreAudio
#endif

/// Reads the head movement of AirPods while a video plays and feeds `SleepDetector` (D111).
/// iPhone, iPad and Mac only: tvOS has no headphone motion. Starts only with Bluetooth
/// headphones as the output, so nobody without them is asked for motion access.
@MainActor
final class SleepWatch {
    private let manager = CMHeadphoneMotionManager()
    private var detector = SleepDetector()
    private var running = false
    /// Runs once when the detector thinks the person fell asleep; the watch then stops.
    var onAsleep: (@MainActor () -> Void)?

    func start() {
        guard !running, manager.isDeviceMotionAvailable, Self.headphonesPlay else { return }
        switch CMHeadphoneMotionManager.authorizationStatus() {
        case .denied, .restricted: return
        default: break
        }
        running = true
        detector.reset()
        manager.startDeviceMotionUpdates(to: .main) { [weak self] motion, _ in
            guard let motion else { return }
            let pose = SleepDetector.Pose(pitch: motion.attitude.pitch, roll: motion.attitude.roll)
            let time = motion.timestamp
            MainActor.assumeIsolated { self?.take(pose, at: time) }
        }
    }

    func stop() {
        guard running else { return }
        running = false
        manager.stopDeviceMotionUpdates()
        detector.reset()
    }

    private func take(_ pose: SleepDetector.Pose, at time: TimeInterval) {
        guard running, detector.update(pose, at: time) else { return }
        stop()
        onAsleep?()
    }

    /// Whether the sound goes to Bluetooth headphones right now.
    private static var headphonesPlay: Bool {
        #if os(iOS)
        let bluetooth: [AVAudioSession.Port] = [.bluetoothA2DP, .bluetoothLE, .bluetoothHFP]
        return AVAudioSession.sharedInstance().currentRoute.outputs.contains { bluetooth.contains($0.portType) }
        #else
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice, mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var device = AudioDeviceID(0)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size, &device) == noErr
        else { return false }
        address.mSelector = kAudioDevicePropertyTransportType
        var transport: UInt32 = 0
        size = UInt32(MemoryLayout<UInt32>.size)
        guard AudioObjectGetPropertyData(device, &address, 0, nil, &size, &transport) == noErr else { return false }
        return transport == kAudioDeviceTransportTypeBluetooth || transport == kAudioDeviceTransportTypeBluetoothLE
        #endif
    }
}
#endif
