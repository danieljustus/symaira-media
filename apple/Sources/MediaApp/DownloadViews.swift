#if !os(tvOS)
import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Download controls (R31)

/// Download, progress with cancel, done with remove, or retry after a failure, for one item.
struct DownloadControl: View {
    let id: String
    let start: @MainActor () async -> Void
    @Environment(AppModel.self) private var model
    @State private var confirmsRemoval = false

    var body: some View {
        let downloads = model.downloads
        Group {
            switch downloads.item(id)?.state {
            case nil:
                Button { Task { await start() } } label: {
                    Label { Text(L("Download")) } icon: { Image(symairaIcon: .download) }
                }
                .help(L("Keep it on this device to play it without a connection."))
            case .downloading?:
                HStack(spacing: SymairaSpacing.small) {
                    ProgressView(value: downloads.progress[id] ?? 0)
                        .tint(SymairaTokens.selected)
                        .frame(width: 72 * SymairaMetrics.platformScale)
                        .accessibilityLabel(String(format: L("%d percent downloaded"), Int((downloads.progress[id] ?? 0) * 100)))
                    Button { downloads.cancel(id) } label: {
                        Image(symairaIcon: .close).accessibilityLabel(L("Cancel Download"))
                    }
                }
            case .done?:
                Button { confirmsRemoval = true } label: {
                    Label { Text(L("Downloaded")) } icon: { Image(symairaIcon: .confirm) }
                }
                .accessibilityHint(L("Removes the download from this device."))
                .confirmationDialog(L("Remove the download from this device?"), isPresented: $confirmsRemoval) {
                    Button(L("Remove Download"), role: .destructive) { downloads.remove(id) }
                }
            case let .failed(message)?:
                Button {
                    downloads.remove(id)
                    Task { await start() }
                } label: {
                    Label { Text(L("Retry Download")) } icon: { Image(symairaIcon: .refresh) }
                }
                .help(message)
            }
        }
        .symairaButtonStyle(.secondary)
    }
}

/// The download control of a film or an episode.
struct VideoDownloadButton: View {
    let detail: TitleDetail
    let file: MediaFile
    @Environment(AppModel.self) private var model

    var body: some View {
        if !model.isDemo {
            DownloadControl(id: OfflineItem.videoId(fileId: file.id, profile: model.downloads.profileId)) {
                guard let service = model.service else { return }
                await model.downloads.download(file: file, detail: detail, service: service, languages: model.preferredLanguages)
            }
        }
    }
}

/// The download control of an e-book or an audiobook format.
struct BookDownloadButton: View {
    let detail: TitleDetail
    let format: WorkFormat
    @Environment(AppModel.self) private var model

    var body: some View {
        if !model.isDemo, !format.isProtected {
            DownloadControl(id: OfflineItem.bookId(format, profile: model.downloads.profileId)) {
                guard let service = model.service else { return }
                await model.downloads.download(format: format, detail: detail, service: service)
            }
        }
    }
}

/// Downloads every episode of a season that is not on the device yet: a season for the flight.
struct SeasonDownloadButton: View {
    let detail: TitleDetail
    let files: [MediaFile]
    @Environment(AppModel.self) private var model

    private var missing: [MediaFile] {
        files.filter { model.downloads.item(OfflineItem.videoId(fileId: $0.id, profile: model.downloads.profileId)) == nil }
    }

    var body: some View {
        if !model.isDemo, !files.isEmpty {
            if missing.isEmpty {
                Label { Text(L("Season Downloaded")) } icon: { Image(symairaIcon: .confirm) }
                    .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            } else {
                Button {
                    let files = missing
                    Task {
                        guard let service = model.service else { return }
                        for file in files {
                            await model.downloads.download(file: file, detail: detail, service: service, languages: model.preferredLanguages)
                        }
                    }
                } label: {
                    Label { Text(missing.count == files.count ? L("Download Season") : String(format: L("Download %d More"), missing.count)) }
                        icon: { Image(symairaIcon: .download) }
                }
                .buttonStyle(.plain)
                .symairaText(.caption)
                .foregroundStyle(SymairaTokens.selected)
            }
        }
    }
}

// MARK: - Downloads page

/// Everything on this device, grouped by title, playable without the server (R31).
struct DownloadsPage: View {
    @Environment(AppModel.self) private var model
    @State private var confirmsRemoveAll = false

    var body: some View {
        let items = model.downloads.items
        SymairaPage(title: L("Downloads"), subtitle: forDevice(mac: L("Titles on this Mac, ready without a connection."), other: L("Titles on this device, ready without a connection.")),
                    scrolls: PageWidth.scrolls, maxWidth: PageWidth.standard) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
                if !model.reachable {
                    SymairaNotice(message: L("The server cannot be reached. Downloaded titles still play; your progress is sent when the server is back."), tone: .informative)
                }
                if items.isEmpty {
                    SymairaPageEmpty(icon: .download, title: L("No Downloads"),
                                     message: L("Download films, episodes and books on their page to watch, read or listen without a connection, for example on a plane."))
                } else {
                    ForEach(groups(items), id: \.titleId) { group in
                        DownloadGroup(items: group.items)
                    }
                    HStack {
                        Text(String(format: L("%@ used on this device"), model.downloads.usedBytes.formatted(.byteCount(style: .file))))
                            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                        Spacer()
                        Button(L("Remove All Downloads")) { confirmsRemoveAll = true }
                            .symairaButtonStyle(.secondary)
                            .confirmationDialog(L("Remove all downloads from this device?"), isPresented: $confirmsRemoveAll) {
                                Button(L("Remove All Downloads"), role: .destructive) {
                                    for item in items { model.downloads.remove(item.id) }
                                }
                            }
                    }
                }
            }
        }
    }

    private struct Group: Identifiable {
        var titleId: Int
        var items: [OfflineItem]
        var id: Int { titleId }
    }

    /// One block per title in the order of the newest download; episodes in season order.
    private func groups(_ items: [OfflineItem]) -> [Group] {
        var order: [Int] = []
        var byTitle: [Int: [OfflineItem]] = [:]
        for item in items {
            if byTitle[item.titleId] == nil { order.append(item.titleId) }
            byTitle[item.titleId, default: []].append(item)
        }
        return order.map { id in
            Group(titleId: id, items: byTitle[id, default: []].sorted {
                ($0.episode?.season ?? 0, $0.episode?.number ?? 0, $0.kind.rawValue) < ($1.episode?.season ?? 0, $1.episode?.number ?? 0, $1.kind.rawValue)
            })
        }
    }
}

private struct DownloadGroup: View {
    let items: [OfflineItem]
    @Environment(AppModel.self) private var model

    var body: some View {
        let first = items[0]
        HStack(alignment: .top, spacing: SymairaSpacing.medium) {
            OfflineCover(item: first)
                .frame(width: 64 * SymairaMetrics.platformScale)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                Button { if model.reachable { model.open(titleId: first.titleId) } } label: {
                    Text(first.titleName).symairaText(.heading).multilineTextAlignment(.leading)
                }
                .buttonStyle(.plain)
                .disabled(!model.reachable)
                ForEach(items) { item in DownloadRow(item: item) }
            }
        }
        .padding(SymairaSpacing.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .symairaCard()
    }
}

private struct DownloadRow: View {
    let item: OfflineItem
    @Environment(AppModel.self) private var model
    @State private var confirmsRemoval = false

    var body: some View {
        HStack(spacing: SymairaSpacing.medium) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(label).symairaText(.body)
                switch item.state {
                case .downloading:
                    ProgressView(value: model.downloads.progress[item.id] ?? 0)
                        .tint(SymairaTokens.selected)
                        .frame(maxWidth: 200 * SymairaMetrics.platformScale)
                        .accessibilityLabel(String(format: L("%d percent downloaded"), Int((model.downloads.progress[item.id] ?? 0) * 100)))
                case .done:
                    Text(item.bytes.formatted(.byteCount(style: .file))).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
                case let .failed(message):
                    SymairaStatusLabel(message, tone: .critical)
                }
            }
            Spacer()
            if item.isDone {
                Button(action: open) { Text(actionLabel) }.symairaButtonStyle(.secondary)
            }
            Button { confirmsRemoval = true } label: {
                Image(symairaIcon: item.isDone ? .delete : .close)
                    .accessibilityLabel(item.isDone ? L("Remove Download") : L("Cancel Download"))
            }
            .symairaButtonStyle(.secondary)
            .confirmationDialog(L("Remove the download from this device?"), isPresented: $confirmsRemoval) {
                Button(L("Remove Download"), role: .destructive) { model.downloads.remove(item.id) }
            }
        }
        .contextMenu {
            if item.isDone { Button(actionLabel, action: open) }
            Button(L("Remove Download"), role: .destructive) { model.downloads.remove(item.id) }
        }
    }

    private var label: String {
        switch item.kind {
        case .video:
            if let episode = item.episode {
                return Format.episode(season: episode.season, number: episode.number, name: episode.name) ?? item.titleName
            }
            return item.titleKind == .series ? (item.file.map(Format.fileLabel) ?? L("Episode")) : L("Movie")
        case .ebook:
            return item.container.map { "\(L("E-Book")) · \($0.uppercased())" } ?? L("E-Book")
        case .audiobook:
            return item.format?.duration.map { "\(L("Audiobook")) · \(Format.duration($0))" } ?? L("Audiobook")
        }
    }

    private var actionLabel: String {
        switch item.kind {
        case .video: L("Play")
        case .ebook: L("Read")
        case .audiobook: L("Listen")
        }
    }

    private func open() {
        switch item.kind {
        case .video:
            guard let file = item.file else { return }
            model.playing = PlayRequest(titleId: item.titleId, fileId: file.id, profileIds: model.watchingProfileIds)
        case .ebook:
            guard let file = item.fileIds.first else { return }
            model.reading = ReadRequest(titleId: item.titleId, fileId: file)
        case .audiobook:
            guard let format = item.format, let service = model.service else { return }
            model.showsAudiobook = true
            Task {
                await model.audiobook.open(service: service, titleId: item.titleId, title: item.titleName, authors: item.authors,
                                           poster: nil, format: format, from: nil, play: true)
            }
        }
    }
}

/// The cover stored with a download, so the page looks right without the server.
private struct OfflineCover: View {
    let item: OfflineItem
    @Environment(AppModel.self) private var model
    @State private var image: CGImage?

    var body: some View {
        let square = item.kind == .audiobook
        RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
            .fill(SymairaTokens.raised)
            .aspectRatio(square ? 1 : 2 / 3, contentMode: .fit)
            .overlay {
                if let image {
                    Image(decorative: image, scale: 1).resizable().scaledToFill()
                } else {
                    Image(symairaIcon: item.kind == .video ? .video : item.kind == .ebook ? .bookmark : .audio)
                        .foregroundStyle(SymairaTokens.ink3)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous))
            .task(id: item.poster) {
                guard let url = model.downloads.cover(item) else { return }
                image = await Task.detached { (try? Data(contentsOf: url)).flatMap { ArtworkCache.decode($0, maxPixels: 300) } }.value
            }
    }
}
#endif
