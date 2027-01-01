import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Activity (TestFlight feedback build 15)

/// What waits for a decision or a look (D137), then what happens with the wishes: each request with its stage (waiting, accepted, downloading
/// with progress, in the library), what the wish quotas have left and the free space of the
/// libraries. No release names and no download controls: those stay in the web (D34).
/// Also the history: what was watched, read or heard when (TestFlight feedback build 17); the
/// page is there without a wish right too, on the Apple TV as well (D88).
struct ActivityPage: View {
    @Environment(AppModel.self) private var model
    @State private var requests: SymairaPageLoadState<[WishRequest]> = .idle
    @State private var activity: Activity?

    private var wishes: Bool { model.canRequest || model.canRequestBooks }

    var body: some View {
        SymairaPage(title: L("Activity"), subtitle: wishes ? L("Your requests, what you watched, read and heard.") : L("What you watched, read and heard."),
                    scrolls: PageWidth.scrolls, maxWidth: PageWidth.standard) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                AwayNotice()
                NoticesSection()
                #if os(iOS)
                if !model.isDemo { downloadsRow }
                #endif
                if wishes { requestList }
                if !model.isDemo { ForeignViewsSection() }
                HistoryView()
                if let activity, !activity.quotas.isEmpty { quotas(activity.quotas) }
                if let activity, !activity.storage.isEmpty { storage(activity.storage) }
            }
        }
        .task(id: model.reloadToken) { if wishes { await poll() } }
    }

    // MARK: Sections

    #if os(iOS)
    /// Downloads on iPhone and iPad live inside Activity so the tab bar stays at six tabs (D95).
    private var downloadsRow: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("ON THIS DEVICE")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
            Button { model.showingDownloads = true } label: {
                HStack(spacing: SymairaSpacing.medium) {
                    Image(symairaIcon: .download).foregroundStyle(SymairaTokens.ink2)
                    VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                        Text(L("Downloads")).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                        Text(model.downloads.items.isEmpty
                             ? L("No Downloads")
                             : String(format: L("%d titles · %@"), model.downloads.items.count, Format.bytes(model.downloads.usedBytes)))
                            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                    Spacer()
                    Image(symairaIcon: .forward).foregroundStyle(SymairaTokens.ink3).accessibilityHidden(true)
                }
                .padding(SymairaSpacing.medium)
                .contentShape(Rectangle())
            }
            .buttonStyle(CardButtonStyle())
            .accessibilityHint(L("Opens downloaded titles on this device"))
        }
    }
    #endif

    private var requestList: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("YOUR REQUESTS")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
            if model.isDemo {
                Text(forDevice(mac: L("In the demo, requests stay on this Mac and nobody receives them."), other: L("In the demo, requests stay on this device and nobody receives them."))).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
            }
            SymairaPageState(state: requests, loading: L("Loading requests…"), retry: { Task { await load() } }) { all in
                let list = all.filter { request in model.mediaShelves.contains { $0.contains(request) } }
                if list.isEmpty {
                    Text(L("Requests you make appear here with their state.")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                } else {
                    if list.contains(where: Format.inShadowMode) { ShadowModeNotice() }
                    ForEach(list.prefix(20)) { request in
                        RequestRow(request: request)
                    }
                }
            }
        }
    }

    private func quotas(_ quotas: [QuotaLeft]) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("REQUESTS LEFT")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
            ForEach(quotas, id: \.self) { quota in
                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                    Text(Format.quotaLine(quota)).symairaText(.body)
                    if let next = quota.nextAt {
                        Text(String(format: L("Next request possible on %@"), Date(timeIntervalSince1970: TimeInterval(next)).formatted(date: .abbreviated, time: .shortened)))
                            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(SymairaSpacing.medium)
                .symairaCard()
            }
        }
    }

    private func storage(_ spaces: [LibrarySpace]) -> some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Text(L("STORAGE")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
            ForEach(Format.volumes(spaces), id: \.names) { volume in
                let space = volume.space
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    TextActionRow(alignment: .firstTextBaseline, spacing: nil) {
                        Text(volume.names).symairaText(.bodyEmphasized)
                    } actions: {
                        Text(Format.spaceLine(space)).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                    }
                    if let free = space.freeBytes, let total = space.totalBytes, total > 0 {
                        let used = Double(total - free) / Double(total)
                        ProgressView(value: used)
                            .tint(SymairaTokens.selected)
                            .accessibilityLabel(String(format: L("%@ used"), used.formatted(.percent.precision(.fractionLength(0)))))
                    }
                }
                .padding(SymairaSpacing.medium)
                .symairaCard()
            }
        }
    }

    // MARK: Loading

    /// Loads now and again while the page is shown: every few seconds while a wish downloads.
    private func poll() async {
        await load()
        while !Task.isCancelled {
            let downloading = if case let .loaded(list) = requests { list.contains { $0.wantedState == "downloading" } } else { false }
            try? await Task.sleep(for: .seconds(downloading ? 5 : 30))
            guard !Task.isCancelled else { return }
            // Under a title or Downloads nobody sees it; going back loads it again.
            if model.openTitle == nil, !model.showingDownloads { await load() }
        }
    }

    private func load() async {
        if case .loaded = requests {} else { requests = .loading }
        do {
            let list = try await model.call { try await $0.requests() }
            requests = .loaded(list.sorted { $0.createdAt > $1.createdAt })
        } catch {
            guard !(error is CancellationError) else { return }
            requests = model.afterFailure(requests, error)
        }
        // Older servers have no activity route: the page then shows the requests only.
        activity = try? await model.call { try await $0.activity() }
    }
}

/// One request: name, kind, stage and download progress. A tap opens the title page once it
/// is in the library, before that the title on the Discover page.
struct RequestRow: View {
    let request: WishRequest
    @Environment(AppModel.self) private var model

    var body: some View {
        if let titleId = request.titleId {
            Button { model.open(titleId: titleId) } label: {
                card.contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(L("Opens the title"))
            .contextMenu { TitleMenuItems(titleId: titleId, kind: request.title.kind, name: request.title.name) }
        } else {
            Button { model.discover(request.title) } label: {
                card.contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(L("Shows the title in Discover"))
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            TextActionRow(spacing: nil) {
                VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                    Text(request.title.name).symairaText(.bodyEmphasized).foregroundStyle(SymairaTokens.ink)
                    Text(Format.wishMeta(request.title)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                    // Why it is not here yet; shadow mode is told once above the list.
                    if !Format.inShadowMode(request), let why = Format.requestExplanation(request) {
                        Text(why).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            } actions: {
                if model.isDemo { StateBadge(L("Demo"), tone: .neutral) }
                let stage = Format.requestStage(request)
                StateBadge(stage.text, tone: stage.tone)
                Image(symairaIcon: .forward).foregroundStyle(SymairaTokens.ink3).accessibilityHidden(true)
            }
            if request.wantedState == "downloading", let progress = request.progress {
                ProgressView(value: min(max(progress, 0), 1))
                    .tint(SymairaTokens.selected)
                    .accessibilityHidden(true)
                if let seconds = request.etaSeconds, seconds > 0 {
                    let remaining = Duration.seconds(seconds).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .abbreviated, maximumUnitCount: 2))
                    Text(String(format: L("About %@ remaining"), remaining)).symairaText(.caption).foregroundStyle(SymairaTokens.ink2)
                }
            }
        }
        .padding(SymairaSpacing.medium)
        .symairaCard()
    }
}

/// Guest watch visits recorded on this server (issue #79): shows titles watched at another
/// household's session and asks before transferring the position into the profile's own library.
struct ForeignViewsSection: View {
    @Environment(AppModel.self) private var model
    @State private var items: [ForeignView] = []
    @State private var pending: ForeignView?
    @State private var mismatch: ForeignViewResume?
    @State private var missing: (view: ForeignView, canRequest: Bool)?
    @State private var failure: String?

    var body: some View {
        Group {
            if !items.isEmpty {
                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                    Text(L("WATCHED AT OTHERS'")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                    if let failure {
                        SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil })
                    }
                    ForEach(items) { item in
                        Button { pending = item } label: {
                            row(item).contentShape(Rectangle())
                        }
                        .buttonStyle(CardButtonStyle())
                    }
                }
            }
        }
        .task(id: model.reloadToken) { await load() }
        .confirmationDialog(
            pending.map { String(format: L("Watched at %@ until %@, resume here?"), $0.hostLabel, Format.time($0.position)) } ?? "",
            isPresented: Binding(get: { pending != nil }, set: { if !$0 { pending = nil } }),
            titleVisibility: .visible,
            presenting: pending
        ) { item in
            Button(L("Resume Here")) { Task { await resume(item) } }
            if item.inLibrary {
                Button(L("Open Title")) { model.open(titleId: item.titleId, episode: item.episodeId) }
            }
            Button(L("Cancel"), role: .cancel) {}
        } message: { item in
            Text(item.inLibrary
                 ? L("Your own library progress for this title will be updated to this timestamp.")
                 : L("This title is not in your library. Files are never copied across servers."))
        }
        .alert(
            L("Different Version in Your Library"),
            isPresented: Binding(get: { mismatch != nil }, set: { if !$0 { mismatch = nil } }),
            presenting: mismatch
        ) { info in
            Button(L("Open Title")) { model.open(titleId: info.titleId) }
            Button(L("OK"), role: .cancel) {}
        } message: { info in
            Text(String(
                format: L("Your copy has a different length (%@ instead of %@), so the timestamp from %@ was not applied."),
                Format.time(info.localDuration ?? 0),
                Format.time(info.foreignDuration ?? 0),
                info.hostLabel
            ))
        }
        .alert(
            L("Not in Your Library"),
            isPresented: Binding(get: { missing != nil }, set: { if !$0 { missing = nil } }),
            presenting: missing
        ) { info in
            if info.canRequest {
                Button(L("Search & Request")) {
                    model.discover(WishTitle(kind: info.view.kind, name: info.view.name, year: info.view.year))
                }
            }
            Button(L("OK"), role: .cancel) {}
        } message: { _ in
            Text(L("This title is not in your library. Media files are never copied from another server."))
        }
    }

    private func row(_ item: ForeignView) -> some View {
        HStack(spacing: SymairaSpacing.medium) {
            CoverArt(path: item.poster, aspect: 2 / 3, icon: item.kind == .series ? .stack : .video, slot: nil)
                .frame(width: 48 * SymairaMetrics.platformScale)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(item.name).symairaText(.heading).foregroundStyle(SymairaTokens.ink).multilineTextAlignment(.leading)
                Text(caption(item)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                WrappingRow {
                    StateBadge(String(format: L("At %@"), item.hostLabel), tone: .informative)
                    if !item.inLibrary {
                        StateBadge(L("Not in the Library"), tone: .warning)
                    } else if item.versionMismatch {
                        StateBadge(L("Different Cut"), tone: .warning)
                    }
                }
            }
            Spacer(minLength: 0)
            Image(symairaIcon: .forward).foregroundStyle(SymairaTokens.ink3).accessibilityHidden(true)
        }
        .padding(SymairaSpacing.medium)
    }

    private func caption(_ item: ForeignView) -> String {
        var parts: [String] = []
        if let ep = Format.episode(season: item.season, number: item.episode, name: nil) {
            parts.append(ep)
        }
        parts.append(String(format: L("Until %@"), Format.time(item.position)))
        parts.append(Format.date(item.watchedAt))
        return parts.joined(separator: " · ")
    }

    private func load() async {
        items = (try? await model.call { try await $0.foreignViews() }) ?? []
    }

    private func resume(_ item: ForeignView) async {
        failure = nil
        do {
            let answer = try await model.call { try await $0.resumeForeignView(id: item.id) }
            switch answer.status {
            case "resumed":
                if let fileId = answer.fileId {
                    model.playing = PlayRequest(titleId: answer.titleId, fileId: fileId, profileIds: model.watchingProfileIds)
                }
            case "version_mismatch":
                mismatch = answer
            case "not_in_library":
                missing = (item, answer.canRequest ?? false)
            default:
                break
            }
        } catch {
            failure = model.message(for: error)
        }
    }
}

/// Shadow mode on (D23): requests are searched and decided, nothing downloads. Said once above
/// the requests, with the way to the switch for whoever may flip it (TestFlight feedback
/// AOkjUBttLV6l1Jr8KGlAmLI).
struct ShadowModeNotice: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            SymairaNotice(title: L("Shadow Mode Is On"),
                          message: L("The server searches for requests and decides, but downloads nothing until someone with the right turns shadow mode off in the web interface under Acquisition."),
                          tone: .warning)
            if let url = model.webURL(.acquisition) {
                WebPageButton(title: forDevice(tv: L("Show Address…"), other: L("Open Acquisition…")), url: url)
                    .quietButtonStyle()
            }
        }
    }
}

extension Format {
    static func bytes(_ value: Int64) -> String {
        value.formatted(.byteCount(style: .file))
    }

    /// Where a wish stands: waiting for approval, accepted (searching), downloading with its
    /// progress, in the library; declined or failed ones say so.
    static func requestStage(_ request: WishRequest) -> (text: String, tone: SymairaTone) {
        guard request.state == "executed", let wanted = request.wantedState else { return requestState(request.state) }
        if inShadowMode(request) { return (L("Searching, not Downloading"), .warning) }
        switch wanted {
        case "monitored": return (L("Searching"), .informative)
        case "downloading":
            switch request.downloadState {
            case "queued": return (L("Queued"), .neutral)
            case "paused": return (L("Paused"), .neutral)
            case "completed": return (L("Importing"), .informative)
            default: break
            }
            guard let progress = request.progress else { return (L("Downloading"), .informative) }
            return (String(format: L("Downloading %@"), min(max(progress, 0), 1).formatted(.percent.precision(.fractionLength(0)))), .informative)
        case "available": return (L("In the Library"), .positive)
        case "cancelled": return (L("Cancelled"), .neutral)
        default: return requestState(request.state)
        }
    }

    /// The server searches and decides but hands nothing to a download way (shadow mode, D23).
    static func inShadowMode(_ request: WishRequest) -> Bool {
        request.state == "executed" && request.downloadState == "shadow"
    }

    /// Why a wish is not in the library yet, in a sentence (TestFlight feedback
    /// AOkjUBttLV6l1Jr8KGlAmLI, AFu-K1WS6sPFXbid5jze3LI, ANf5IXZJo2SGtXLhXHL3gIU); nil where
    /// the badge says enough.
    static func requestExplanation(_ request: WishRequest) -> String? {
        if request.state == "proposed" { return L("Waits until someone with the right approves it.") }
        guard request.state == "executed" else { return nil }
        if inShadowMode(request) { return L("The server searches but downloads nothing: shadow mode is on.") }
        // Ends on its own (D108), so neither "searching" nor "downloading" says enough (#52).
        if request.watchNow == true { return L("Only to watch: the film is removed after a day unless you keep it.") }
        if request.wantedState == "downloading", request.downloadState == "queued" {
            return L("Found and handed to the download; it starts once the downloads ahead of it are done.")
        }
        if request.wantedState == "monitored", let why = otherLanguagesOnly(request.nothingFits, searching: true) { return why }
        return request.wantedState == "monitored"
            ? L("The server is looking for a fitting release; the download starts once it finds one.")
            : nil
    }

    /// The title is out there, only not in the languages its library needs (#94).
    static func otherLanguagesOnly(_ why: NothingFits?, searching: Bool) -> String? {
        guard let missing = why?.missing, !missing.isEmpty else { return nil }
        let languages = missing.compactMap(SettingsView.languageName).formatted(.list(type: .and))
        return String(format: searching
            ? L("Only found in other languages so far, missing: %@. The server keeps looking.")
            : L("Only found in other languages, missing: %@."), languages)
    }

    /// "Movies: 3 of 5 left in 30 days"
    static func quotaLine(_ quota: QuotaLeft) -> String {
        let kind = switch quota.kind {
        case .movie: L("Movies")
        case .series: L("Series")
        case .book: L("Books")
        }
        return String(format: L("%@: %d of %d left in %d days"), kind, max(quota.count - quota.used, 0), quota.count, quota.periodDays)
    }

    /// Libraries on the same volume as one row: "Filme, Serien". Older servers name no volume;
    /// then the same free and total space counts.
    static func volumes(_ spaces: [LibrarySpace]) -> [(names: String, space: LibrarySpace)] {
        var out: [(names: [String], space: LibrarySpace)] = []
        for space in spaces {
            let same: (LibrarySpace) -> Bool = { other in
                if let volume = space.volume { return other.volume == volume }
                return space.freeBytes != nil && other.freeBytes == space.freeBytes && other.totalBytes == space.totalBytes
            }
            if let i = out.firstIndex(where: { same($0.space) }) {
                out[i].names.append(space.library)
            } else {
                out.append(([space.library], space))
            }
        }
        return out.map { ($0.names.joined(separator: ", "), $0.space) }
    }

    /// "1.2 TB free of 4 TB"
    static func spaceLine(_ space: LibrarySpace) -> String {
        guard let free = space.freeBytes else { return L("Free space unknown") }
        guard let total = space.totalBytes, total > 0 else { return String(format: L("%@ free"), bytes(free)) }
        return String(format: L("%@ free of %@"), bytes(free), bytes(total))
    }
}
