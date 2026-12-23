import SwiftUI
import SymairaTheme

extension View {
    /// The secondary button on pages with long-press menus, primary while `primary`. On iPhone and
    /// iPad its glass is drawn still: with interactive glass under it, the tapped entry of an open
    /// menu never ran (#28, #66). The shared cause is danieljustus/Symaira#152; once it is fixed
    /// there, this is `symairaButtonStyle` again.
    @ViewBuilder func quietButtonStyle(primary: Bool = false) -> some View {
        #if os(iOS)
        if primary { symairaButtonStyle(.primary) } else { buttonStyle(StillGlassButtonStyle()) }
        #else
        symairaButtonStyle(primary ? .primary : .secondary)
        #endif
    }
}

#if os(iOS)
/// The Symaira secondary button without the glass reacting to touches.
private struct StillGlassButtonStyle: ButtonStyle {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    func makeBody(configuration: Configuration) -> some View {
        surface(
            configuration.label
                .font(SymairaTypography.bodyEmphasized)
                .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                .multilineTextAlignment(.center)
                .foregroundStyle(SymairaTheme.foregroundPrimary(for: colorScheme))
                .padding(.horizontal, SymairaMetrics.contentActionHorizontalPadding)
                .frame(minHeight: SymairaMetrics.contentActionHeight)
        )
        .contentShape(Capsule())
        .opacity(!isEnabled ? 0.5 : configuration.isPressed ? 0.7 : 1)
    }

    @ViewBuilder private func surface(_ label: some View) -> some View {
        if #available(iOS 26, *), !reduceTransparency {
            label.glassEffect(.regular, in: Capsule())
        } else {
            label.background(SymairaTheme.surfaceRaised(for: colorScheme), in: Capsule())
                .overlay(Capsule().stroke(SymairaTheme.raisedOutline(for: colorScheme), lineWidth: 1))
        }
    }
}
#endif
