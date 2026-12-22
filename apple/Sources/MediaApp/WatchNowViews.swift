import SwiftUI
import SymairaTheme
import SymmediaKit

/// "Watch Now" (D108) on the preview of a film that is not in the library: the server wishes it
/// only to watch it, fetches what is watched and removes it unless it is kept. Shows the button,
/// then where the film stands, and opens the player once it plays.
struct WatchNowSection: View {
    let wikidataId: String
    /// Closes the preview before the player opens.
    var close: () -> Void = {}
    @Environment(AppModel.self) private var model
    @State private var status: WatchNowStatus?
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            if let status {
                card(status)
            } else {
                Button(working ? L("Opening…") : L("Watch Now")) { Task { await start() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working)
            }
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
        }
        .task(id: status?.wantedId) { await follow() }
    }

    private func card(_ status: WatchNowStatus) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            HStack(spacing: SymairaSpacing.small) {
                if !status.settled { ProgressView() }
                Text(Self.line(status)).symairaText(.bodyEmphasized)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Text(Self.hint(status))
                .symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                .fixedSize(horizontal: false, vertical: true)
            if Self.offersActions(status) {
                HStack(spacing: SymairaSpacing.small) {
                    Button(L("Request Instead")) { Task { await keep(status) } }
                        .symairaButtonStyle(.primary)
                        .disabled(working)
                    Button(L("Cancel")) { Task { await remove(status) } }
                        .symairaButtonStyle(.secondary)
                        .disabled(working)
                }
            }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
        .tvFocusStop()
    }

    /// A film that was requested before stays anyway (#51).
    static func hint(_ status: WatchNowStatus) -> String {
        status.kept ? L("The film is requested and stays.") : L("The film stays only if you keep it on its page afterwards.")
    }

    /// Requesting or cancelling only makes sense for a wish made just to watch the film.
    static func offersActions(_ status: WatchNowStatus) -> Bool {
        !status.kept && (status.state == "failed" || status.state == "not_found")
    }

    static func line(_ status: WatchNowStatus) -> String {
        switch status.state {
        case "not_found" where status.kept: L("No release found yet that plays right away. The server keeps looking.")
        case "loading", "ready": L("Starting shortly…")
        case "not_found": L("No release found that plays right away.")
        case "failed": L("This release can only be played later.")
        case "gone": L("The film was removed.")
        default: L("Looking for a suitable release…")
        }
    }

    private func start() async {
        working = true
        defer { working = false }
        do {
            status = try await model.call { [wikidataId] in try await $0.watchNow(wikidataId: wikidataId) }
        } catch {
            failure = model.message(for: error)
        }
    }

    /// Asks every two seconds until the film plays or nothing more happens without the person.
    private func follow() async {
        guard var current = status else { return }
        while !Task.isCancelled {
            if current.state == "ready" {
                open(current)
                return
            }
            if current.settled { return }
            try? await Task.sleep(for: .seconds(2))
            guard !Task.isCancelled,
                  let next = try? await model.call({ [id = current.wantedId] in try await $0.watchNowStatus(id: id) })
            else { continue }
            current = next
            status = next
        }
    }

    private func open(_ status: WatchNowStatus) {
        guard let titleId = status.titleId else { return }
        close()
        model.openTitle = titleId
        guard let fileId = status.fileId else { return }
        let profiles = model.watchingProfileIds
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
            close()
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
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// On the title page of a film fetched only to watch it (D108): keep it, or remove it now.
struct WatchNowKeepCard: View {
    let wantedId: Int
    /// Reloads the page after keeping, or leaves it after removing.
    var changed: (_ removed: Bool) -> Void
    @Environment(AppModel.self) private var model
    @State private var working = false
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("Fetched only to watch it. Unless you keep it, the film is removed after a day nobody watches it."))
                .symairaText(.body).foregroundStyle(SymairaTokens.ink2)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: SymairaSpacing.small) {
                Button(L("Keep")) { Task { await keep() } }
                    .symairaButtonStyle(.primary)
                    .disabled(working)
                Button(L("Remove")) { Task { await remove() } }
                    .symairaButtonStyle(.secondary)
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
