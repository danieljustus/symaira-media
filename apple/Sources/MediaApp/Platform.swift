import SwiftUI
import SymairaTheme

/// Keyboard shortcuts the app uses; tvOS has no keyboard shortcuts and no hover (spike S8).
enum Shortcut {
    case defaultAction, cancelAction, back, playPause
}

/// A value for the TV and one for every other device.
func forDevice<T>(tv: T, other: T) -> T {
    #if os(tvOS)
    tv
    #else
    other
    #endif
}

extension SymairaAppearance {
    /// Until a person picks one: dark on the TV, where films and backdrops are the light in the
    /// room (as in the TV app of Apple and the streaming apps); the system's choice elsewhere.
    static var mediaDefault: SymairaAppearance { forDevice(tv: .dark, other: .system) }
}

enum PageWidth {
    /// Pages scroll on their own, except on the TV: there the area row scrolls with the page in
    /// one scroll view, so Up at the top brings back the tab bar the system hid while scrolling.
    static var scrolls: Bool { forDevice(tv: false, other: true) }

    /// The TV uses the whole screen inside its safe area; elsewhere pages keep a readable column.
    static var standard: CGFloat {
        #if os(tvOS)
        .infinity
        #else
        SymairaMetrics.readableContentWidth
        #endif
    }
}

extension View {
    /// The Symaira text field; the TV keeps its native field, which the remote focuses and opens.
    /// The style owns `focus` itself: a second `.focused()` next to it makes two focus bindings
    /// compete (CoreKit FORM-2, #9).
    @ViewBuilder func mediaTextField(focus: FocusState<Bool>.Binding) -> some View {
        #if os(tvOS)
        focused(focus)
        #else
        textFieldStyle(.symaira(focus: focus))
        #endif
    }

    /// The keyboard shortcut where the device has one; nothing on tvOS.
    @ViewBuilder func shortcut(_ shortcut: Shortcut) -> some View {
        #if os(tvOS)
        self
        #else
        switch shortcut {
        case .defaultAction: keyboardShortcut(.defaultAction)
        case .cancelAction: keyboardShortcut(.cancelAction)
        case .back: keyboardShortcut("[", modifiers: .command)
        case .playPause: keyboardShortcut(.space, modifiers: [])
        }
        #endif
    }

    /// Hover where there is a pointer; the TV moves focus instead.
    @ViewBuilder func hovering(_ action: @escaping (Bool) -> Void) -> some View {
        #if os(tvOS)
        self
        #else
        onHover(perform: action)
        #endif
    }
}
