import SwiftUI
import SymairaTheme
import SymmediaKit

/// "Watch Now" (D108) for a film or an episode that is not in the library: the server wishes it
/// only to watch it, fetches what is watched and removes it unless it is kept. Shows the button,
/// then where it stands, and opens the player once it plays.
struct WatchNowSection: View {
    let target: WatchNowTarget
    var title = L("Watch Now")
    /// It was pressed elsewhere: begins at once, without a button of its own.
    var pressed = false
    /// Closes the preview before the player opens; none on the page of the series itself.
    var close: (() -> Void)?
    /// It was cancelled.
    var ended: () -> Void = {}
    @Environment(AppModel.self) private var model
    @State private var status: WatchNowStatus?
    @State private var begun = false
    @State private var working = false
    @State private var failure: String?

    private var isEpisode: Bool { if case .episode = target { true } else { false } }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            if let status {
                card(status)
            } else if pressed, failure == nil {
                HStack(spacing: SymairaSpacing.small) {
                    ProgressView()
                    Text(L("Looking for a suitable release…")).symairaText(.bodyEmphasized)
                }
            } else {
                Button(working ? L("Opening…") : title) { Task { await start() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working)
            }
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        }
        .task(id: status?.wantedId) {
            if pressed, !begun {
                begun = true
                await start()
            }
            await follow()
        }
    }

    private func card(_ status: WatchNowStatus) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            HStack(spacing: SymairaSpacing.small) {
                if !status.settled { ProgressView() }
                Text(Self.line(status, episode: isEpisode)).symairaText(.bodyEmphasized)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Text(Self.hint(status, episode: isEpisode))
                .symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                .fixedSize(horizontal: false, vertical: true)
            if Self.offersActions(status) {
                WrappingRow(spacing: SymairaSpacing.small) {
                    Button(L("Request Instead")) { Task { await keep(status) } }
                        .symairaButtonStyle(.primary)
                        .disabled(working)
                    Button(L("Cancel")) { Task { await remove(status) } }
                        .quietButtonStyle()
                        .disabled(working)
                }
            }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
        .tvFocusStop()
    }

    /// What was requested before stays anyway (#51).
    static func hint(_ status: WatchNowStatus, episode: Bool = false) -> String {
        switch (status.kept, episode) {
        case (true, false): L("The film is requested and stays.")
        case (false, false): L("The film stays only if you keep it on its page afterwards.")
        case (true, true): L("The episode is requested and stays.")
        case (false, true): L("The episode stays only if you keep it on the page of the series afterwards.")
        }
    }

    /// Requesting or cancelling only makes sense for a wish made just to watch the film.
    static func offersActions(_ status: WatchNowStatus) -> Bool {
        !status.kept && (status.state == "failed" || status.state == "not_found")
    }

    static func line(_ status: WatchNowStatus, episode: Bool = false) -> String {
        if status.state == "not_found", let why = Format.otherLanguagesOnly(status.nothingFits, searching: status.kept) { return why }
        return switch status.state {
        case "not_found" where status.kept: L("No release found yet that plays right away. The server keeps looking.")
        case "loading", "ready": L("Starting shortly…")
        case "not_found": L("No release found that plays right away.")
        case "failed": L("This release can only be played later.")
        case "gone": episode ? L("The episode was removed.") : L("The film was removed.")
        default: L("Looking for a suitable release…")
        }
    }

    private func start() async {
        working = true
        defer { working = false }
        do {
            failure = nil
            status = try await model.call { [target] in try await $0.watchNow(target) }
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Asks until it plays or nothing more happens without the person: at first often, because
    /// it plays within seconds and every wait comes on top.
    private func follow() async {
        guard var current = status else { return }
        let began = ContinuousClock.now
        while !Task.isCancelled {
            if current.state == "ready" {
                open(current)
                return
            }
            if current.settled { return }
            try? await Task.sleep(for: began.duration(to: .now) < .seconds(30) ? .milliseconds(400) : .seconds(2))
            guard !Task.isCancelled,
                  let next = try? await model.call({ [id = current.wantedId] in try await $0.watchNowStatus(id: id) })
            else { continue }
            current = next
            status = next
        }
    }

    private func open(_ status: WatchNowStatus) {
        guard let titleId = status.titleId else { return }
        let profiles = model.watchingProfileIds
        guard let close else {
            if let fileId = status.fileId {
                model.playing = PlayRequest(titleId: titleId, fileId: fileId, profileIds: profiles)
            }
            // The page now lists the file.
            model.reload()
            return
        }
        close()
        model.openTitle = titleId
        guard let fileId = status.fileId else { return }
        // ponytail: the player waits for the preview sheet to go; a sheet still closing cannot
        // present it. Upgrade: present from the root once the sheet reports it is gone.
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(600))
            model.playing = PlayRequest(titleId: titleId, fileId: fileId, profileIds: profiles)
        }
    }

    private func keep(_ current: WatchNowStatus) async {
        working = true
        defer { working = false }
        do {
            _ = try await model.call { try await $0.keepWatchNow(id: current.wantedId) }
            if let close { close() } else { ended() }
        } catch {
            failure = model.message(for: error)
        }
    }

    private func remove(_ current: WatchNowStatus) async {
        working = true
        defer { working = false }
        do {
            try await model.call { try await $0.removeWatchNow(id: current.wantedId) }
            status = nil
            ended()
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// On the title page of a film fetched only to watch it (D108), or below such an episode: keep
/// it, or remove it now.
struct WatchNowKeepCard: View {
    let wantedId: Int
    var episode = false
    /// Reloads the page after keeping, or leaves it after removing.
    var changed: (_ removed: Bool) -> Void
    @Environment(AppModel.self) private var model
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(episode ? L("Fetched only to watch it. Unless you keep it, the episode is removed after a day nobody watches it.")
                : L("Fetched only to watch it. Unless you keep it, the film is removed after a day nobody watches it."))
                .symairaText(.body).foregroundStyle(SymairaTokens.ink2)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: SymairaSpacing.small) {
                Button(L("Keep")) { Task { await keep() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working)
                Button(L("Remove")) { Task { await remove() } }
                    .quietButtonStyle()
                    .disabled(working)
            }
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
    }

    private func keep() async {
        working = true
        defer { working = false }
        do {
            _ = try await model.call { [wantedId] in try await $0.keepWatchNow(id: wantedId) }
            changed(false)
        } catch {
            failure = model.message(for: error)
        }
    }

    private func remove() async {
        working = true
        defer { working = false }
        do {
            try await model.call { [wantedId] in try await $0.removeWatchNow(id: wantedId) }
            changed(true)
        } catch {
            failure = model.message(for: error)
        }
    }
}
