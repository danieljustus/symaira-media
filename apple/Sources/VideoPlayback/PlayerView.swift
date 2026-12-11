import AVKit
import SwiftUI
import SymairaTheme
import SymmediaKit

/// An extra button in the player's own controls, so nothing covers the picture while the controls
/// are hidden: on the Apple TV in AVKit's transport bar (TestFlight feedback
/// AHeW_FMZJ1FaSwl5PUNMP9U), on the Mac in the action menu of AVKit's controls (TestFlight
/// feedback ACVQ7O-v4t2Gn5nYrGVRdjU). iPhone and iPad ignore it and keep their own header.
public struct PlayerAction {
    public let title: String
    public let icon: SymairaIcon
    /// The one opaque button of a prompt (NN-4); the others are glass.
    public let prominent: Bool
    /// A switch (a companion profile); `nil` for a plain action. Mac menu only.
    public let checked: Bool?
    /// Heading of the group the action belongs to in the Mac menu; `nil` for the first group.
    public let section: String?
    public let handler: @MainActor () -> Void

    public init(
        title: String, icon: SymairaIcon, prominent: Bool = false, checked: Bool? = nil, section: String? = nil,
        handler: @escaping @MainActor () -> Void
    ) {
        self.title = title
        self.icon = icon
        self.prominent = prominent
        self.checked = checked
        self.section = section
        self.handler = handler
    }
}

/// The player: AVKit's native controls (keyboard, full screen, Picture in Picture, audio track
/// menu) over a session; loading and failure states from AppKit (STATE-1, STATE-3).
public struct PlayerView: View {
    @Bindable var session: PlaybackSession
    private let failureText: (String) -> String
    private let onStopped: () -> Void
    private let actions: [PlayerAction]
    private let prompts: [PlayerAction]
    private let onPictureTap: ((_ onControl: Bool) -> Void)?
    @Environment(\.dismiss) private var dismiss

    /// `failureText` turns a server error code into a sentence for the person (localized by the app).
    /// `onStopped` runs once the last position is on the server, so pages can show where to resume.
    /// `prompts` are "Skip Intro" and "Next Episode" (D96): buttons over the bottom right of the
    /// picture, on the Apple TV AVKit's contextual actions, which take the remote's focus.
    /// `onPictureTap` (iPhone and iPad) hears every tap on the player, `true` when it hit one of
    /// AVKit's controls: AVKit does not say when its controls show, the app follows the taps.
    public init(
        session: PlaybackSession, failureText: @escaping (String) -> String, actions: [PlayerAction] = [],
        prompts: [PlayerAction] = [], onPictureTap: ((_ onControl: Bool) -> Void)? = nil,
        onStopped: @escaping () -> Void = {}
    ) {
        self.session = session
        self.failureText = failureText
        self.actions = actions
        self.prompts = prompts
        self.onPictureTap = onPictureTap
        self.onStopped = onStopped
    }

    public var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            if let player = session.player {
                NativePlayer(player: player, actions: actions, prompts: prompts, onClose: { dismiss() }, onTap: onPictureTap)
                    .ignoresSafeArea()
            }
            #if !os(tvOS)
            if !prompts.isEmpty {
                PromptButtons(prompts: prompts)
            }
            #endif
            switch session.state {
            case .idle, .loading:
                // AVKit shows its own spinner once it has the player; a second one on top of it
                // looked broken on the Apple TV and on the Mac (seen on macOS 27, TestFlight
                // feedback AIfyMBstxSF2Of7HBUnYjyk). Older Macs keep the app's own.
                if session.player == nil || !Self.playerShowsSpinner {
                    ProgressView(String(localized: "Starting playback…", bundle: .module))
                        .environment(\.colorScheme, .dark)
                }
            case let .failed(code, _):
                SymairaNotice(message: failureText(code), tone: .critical)
                    .frame(maxWidth: 480 * SymairaMetrics.platformScale)
                    .padding(SymairaSpacing.large)
            default:
                EmptyView()
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("symaira.player")
        .task {
            await session.prepare()
            // Watch sessions let WatchSessionSync apply the host's position and play/pause state
            // once ready instead of auto-playing from 0:00 (issues #78, #79).
            if session.watchSessionId == nil {
                session.play()
            }
        }
        .onDisappear {
            Task {
                await session.stop()
                onStopped()
            }
        }
    }

    /// Whether AVKit draws a loading spinner of its own while the item loads.
    private static var playerShowsSpinner: Bool {
        #if os(macOS)
        if #available(macOS 26, *) { return true }
        return false
        #else
        return true
        #endif
    }
}

#if !os(tvOS)
/// "Skip Intro", "Watch Credits" and "Next Episode" at the bottom right, above AVKit's controls.
/// Return presses the opaque one (or the only one).
private struct PromptButtons: View {
    let prompts: [PlayerAction]

    /// Room for AVKit's controls below the buttons.
    private var controlsClearance: CGFloat {
        #if os(macOS)
        SymairaSpacing.spacious + SymairaSpacing.xLarge
        #else
        SymairaSpacing.spacious * 2
        #endif
    }

    var body: some View {
        HStack(spacing: SymairaSpacing.small) {
            ForEach(prompts.indices, id: \.self) { index in
                let prompt = prompts[index]
                let isDefault = prompt.prominent || prompts.count == 1
                Button { prompt.handler() } label: {
                    Label { Text(prompt.title).monospacedDigit() } icon: { Image(symairaIcon: prompt.icon) }
                }
                .symairaButtonStyle(prompt.prominent ? .primary : .secondary)
                .fixedSize()
                .keyboardShortcut(isDefault ? .defaultAction : nil)
                .accessibilityIdentifier("symaira.player.prompt.\(index)")
            }
        }
        .environment(\.colorScheme, .dark)
        .padding(.trailing, SymairaSpacing.xLarge)
        .padding(.bottom, controlsClearance)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
    }
}
#endif

/// AVKit's platform player view. SwiftUI's `VideoPlayer` aborts on macOS 27 while its generic
/// metadata initializes (`getSuperclassMetadata` in `_AVKit_SwiftUI`), so the app wraps the
/// AppKit and UIKit players directly; they also bring the full native control set.
#if os(macOS)
struct NativePlayer: NSViewRepresentable {
    let player: AVPlayer
    var actions: [PlayerAction] = []
    var prompts: [PlayerAction] = []
    /// Only the tvOS player closes itself (Menu on the remote); on the Mac the window does.
    var onClose: () -> Void = {}
    /// iPhone and iPad only; the Mac's controls carry the actions themselves.
    var onTap: ((Bool) -> Void)?

    func makeNSView(context: Context) -> AVPlayerView {
        let view = AVPlayerView()
        view.controlsStyle = .floating
        view.allowsPictureInPicturePlayback = true
        view.showsFullScreenToggleButton = true
        view.player = player
        return view
    }

    func updateNSView(_ view: AVPlayerView, context: Context) {
        if view.player !== player { view.player = player }
        context.coordinator.actions = actions
        view.actionPopUpButtonMenu = actions.isEmpty ? nil : context.coordinator.menu()
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    /// Builds the action menu: plain actions first, then each section under its heading.
    @MainActor final class Coordinator: NSObject {
        var actions: [PlayerAction] = []

        func menu() -> NSMenu {
            // Names the entry in the controls' overflow menu, which AVKit otherwise calls "Other".
            let menu = NSMenu(title: actions.first.map { $0.section ?? $0.title } ?? "")
            var section: String?
            for (index, action) in actions.enumerated() {
                if action.section != section {
                    section = action.section
                    if menu.numberOfItems > 0 { menu.addItem(.separator()) }
                    if let section { menu.addItem(.sectionHeader(title: section)) }
                }
                let item = NSMenuItem(title: action.title, action: #selector(run(_:)), keyEquivalent: "")
                item.target = self
                item.tag = index
                item.image = Self.image(action.icon)
                if let checked = action.checked { item.state = checked ? .on : .off }
                menu.addItem(item)
            }
            return menu
        }

        /// AppKit wants an `NSImage`; the Symaira icon drawn once as a template, tinted by the menu.
        private static func image(_ icon: SymairaIcon) -> NSImage? {
            let renderer = ImageRenderer(content: Image(symairaIcon: icon, size: 16))
            renderer.scale = 2
            let image = renderer.nsImage
            image?.isTemplate = true
            return image
        }

        @objc func run(_ item: NSMenuItem) {
            guard actions.indices.contains(item.tag) else { return }
            actions[item.tag].handler()
        }
    }
}
#else
struct NativePlayer: UIViewControllerRepresentable {
    let player: AVPlayer
    var actions: [PlayerAction] = []
    var prompts: [PlayerAction] = []
    var onClose: () -> Void = {}
    var onTap: ((Bool) -> Void)?

    func makeUIViewController(context: Context) -> AVPlayerViewController {
        let controller = AVPlayerViewController()
        controller.player = player
        controller.delegate = context.coordinator
        #if os(iOS)
        // Listens beside AVKit's own gestures without taking a touch from them.
        let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.tapped))
        tap.cancelsTouchesInView = false
        tap.delegate = context.coordinator
        controller.view.addGestureRecognizer(tap)
        #endif
        return controller
    }

    func updateUIViewController(_ controller: AVPlayerViewController, context: Context) {
        if controller.player !== player { controller.player = player }
        context.coordinator.onClose = onClose
        context.coordinator.onTap = onTap
        #if os(tvOS)
        // Rebuilt only when a label changes, so a focused transport bar button keeps its focus.
        let labels = actions.map { "\($0.title)|\($0.icon.rawValue)" }
        context.coordinator.actions = actions
        if context.coordinator.labels != labels {
            context.coordinator.labels = labels
            let coordinator = context.coordinator
            controller.transportBarCustomMenuItems = actions.indices.map { index in
                UIAction(title: actions[index].title, image: Self.image(actions[index].icon)) { _ in
                    coordinator.actions[safe: index]?.handler()
                }
            }
        }
        // "Skip Intro" and "Next Episode" (D96) as contextual actions: AVKit shows them over the
        // picture even while the transport bar is hidden and moves the focus to them.
        let promptLabels = prompts.map { "\($0.title)|\($0.icon.rawValue)" }
        context.coordinator.prompts = prompts
        if context.coordinator.promptLabels != promptLabels {
            context.coordinator.promptLabels = promptLabels
            let coordinator = context.coordinator
            controller.contextualActions = prompts.indices.map { index in
                UIAction(title: prompts[index].title, image: Self.image(prompts[index].icon)) { _ in
                    coordinator.prompts[safe: index]?.handler()
                }
            }
        }
        #endif
    }

    func makeCoordinator() -> Coordinator { Coordinator(onClose: onClose) }

    #if os(tvOS)
    /// UIKit wants a `UIImage`; the Symaira icon drawn once as a template, tinted by AVKit.
    @MainActor private static func image(_ icon: SymairaIcon) -> UIImage? {
        let renderer = ImageRenderer(content: Image(symairaIcon: icon, size: 32))
        renderer.scale = 3
        return renderer.uiImage?.withRenderingMode(.alwaysTemplate)
    }
    #endif

    final class Coordinator: NSObject, AVPlayerViewControllerDelegate {
        var onClose: () -> Void
        var onTap: ((Bool) -> Void)?
        var actions: [PlayerAction] = []
        var labels: [String] = []
        var prompts: [PlayerAction] = []
        var promptLabels: [String] = []

        init(onClose: @escaping () -> Void) { self.onClose = onClose }

        #if os(iOS)
        @objc func tapped() { onTap?(false) }
        #endif

        #if os(tvOS)
        /// Menu on the remote: the embedded controller would dismiss the SwiftUI presentation
        /// behind SwiftUI's back (no `onDisappear`, no last position, page not reloaded), so
        /// SwiftUI closes it instead.
        func playerViewControllerShouldDismiss(_ playerViewController: AVPlayerViewController) -> Bool {
            onClose()
            return false
        }
        #endif
    }
}
#endif

#if os(iOS)
extension NativePlayer.Coordinator: UIGestureRecognizerDelegate {
    func gestureRecognizer(_ g: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        true
    }

    /// A touch on one of AVKit's controls keeps them up instead of hiding them: report it and let
    /// the control have it.
    func gestureRecognizer(_ g: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var view = touch.view
        while let current = view, current !== g.view {
            if current is UIControl {
                onTap?(true)
                return false
            }
            view = current.superview
        }
        return true
    }
}
#endif

#if os(tvOS)
private extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}
#endif
