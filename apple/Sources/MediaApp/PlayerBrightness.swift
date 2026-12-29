import Observation
import SwiftUI
import SymairaTheme

/// The screen's brightness while a video plays (D138). iOS keeps what an app sets until the device
/// is locked, so the brightness from before comes back when the player closes or the app goes to
/// the background.
@MainActor @Observable final class ScreenBrightness {
    private(set) var value: Double
    @ObservationIgnored private let read: () -> Double
    @ObservationIgnored private let write: (Double) -> Void
    /// The screen before the first change here, and what was chosen; `nil` while untouched.
    @ObservationIgnored private var before: Double?
    @ObservationIgnored private var chosen: Double?

    init(read: @escaping () -> Double, write: @escaping (Double) -> Void) {
        self.read = read
        self.write = write
        value = read()
    }

    func set(_ new: Double) {
        let new = min(max(new, 0), 1)
        if before == nil { before = read() }
        chosen = new
        value = new
        write(new)
    }

    /// The screen changed: the Control Center, or iOS following the light in the room.
    func follow() { value = read() }

    /// Gives the screen back. Far from what was chosen here somebody set it in the Control Center
    /// since; that stays. Small differences are iOS following the light in the room.
    func leave() {
        guard let before, let chosen else { return }
        if abs(read() - chosen) < 0.1 { write(before) } else { self.chosen = nil }
        self.before = nil
        value = read()
    }

    /// Back in the player after `leave`: what was chosen for this video applies again.
    func comeBack() {
        if before == nil, let chosen { set(chosen) } else { follow() }
    }
}

#if os(iOS)
extension ScreenBrightness {
    /// The screen the app is on.
    static func device() -> ScreenBrightness {
        let screen = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.screen }.first
        return ScreenBrightness(read: { Double(screen?.brightness ?? 0.5) }, write: { screen?.brightness = $0 })
    }
}

/// The brightness at the left edge of the picture, shown with AVKit's controls and drawn like their
/// volume slider (TestFlight feedback ADnoIn669pIl3vpBaLtU6lo). A drag moves it from where it
/// is, so touching it never jumps to another brightness. Needs the dark color scheme, as the header.
struct BrightnessSlider: View {
    let brightness: ScreenBrightness
    /// Every change, so the controls stay up while a finger is on it.
    let onChange: () -> Void
    @State private var start: Double?
    private static let length: CGFloat = 120

    var body: some View {
        VStack(spacing: SymairaSpacing.small) {
            ZStack(alignment: .bottom) {
                Rectangle().fill(SymairaTokens.ink.opacity(0.35))
                Rectangle().fill(SymairaTokens.ink).frame(height: Self.length * brightness.value)
            }
            .frame(width: 8, height: Self.length)
            .clipShape(Capsule())
            Image(symairaIcon: .lightMode).foregroundStyle(SymairaTokens.ink)
        }
        .padding(.vertical, SymairaSpacing.medium)
        .frame(width: 44)
        .modifier(PlayerGlass())
        .contentShape(Capsule())
        .gesture(
            DragGesture(minimumDistance: 0)
                .onChanged { drag in
                    let from = start ?? brightness.value
                    start = from
                    brightness.set(from - drag.translation.height / Self.length)
                    onChange()
                }
                .onEnded { _ in start = nil }
        )
        .accessibilityElement()
        .accessibilityLabel(L("Brightness"))
        .accessibilityValue(brightness.value.formatted(.percent.precision(.fractionLength(0))))
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: brightness.set(brightness.value + 0.1)
            case .decrement: brightness.set(brightness.value - 0.1)
            @unknown default: break
            }
            onChange()
        }
        .accessibilityIdentifier("symaira.player.brightness")
        .onReceive(NotificationCenter.default.publisher(for: UIScreen.brightnessDidChangeNotification)) { _ in
            if start == nil { brightness.follow() }
        }
    }
}

/// The surface of AVKit's own controls.
private struct PlayerGlass: ViewModifier {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    func body(content: Content) -> some View {
        if reduceTransparency {
            content.background(SymairaTokens.canvas, in: Capsule())
        } else if #available(iOS 26, *) {
            content.glassEffect(.regular, in: Capsule())
        } else {
            content.background(.ultraThinMaterial, in: Capsule())
        }
    }
}
#endif
