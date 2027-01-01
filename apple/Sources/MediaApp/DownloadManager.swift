#if !os(tvOS)
import AVFoundation
import Foundation
import Observation
import SymmediaKit
import VideoPlayback

/// Downloads to this iPhone, iPad or Mac (R31), so films, episodes, books and audiobooks work
/// on a plane. Videos take the server's own playback decision for this device: a direct file
/// arrives as it is, everything else as the HLS stream through `AVAssetDownloadURLSession`,
/// which stores a package AVPlayer plays offline. Book files arrive whole; EPUBs are unpacked
/// for the reader. Both sessions run in the background, so downloads go on while the app is
/// away. The server needs no change: downloading is playing, with the same rights checked on
/// every request (R53).
@MainActor
@Observable
public final class DownloadManager {
    public private(set) var catalog = OfflineCatalog()
    /// 0...1 per running download.
    public private(set) var progress: [String: Double] = [:]
    /// Profile whose downloads are shown; kept for starts without the server.
    public var profileId: Int? {
        get { catalog.profileId }
        set {
            guard catalog.profileId != newValue else { return }
            catalog.profileId = newValue
            save()
        }
    }

    @ObservationIgnored private let folder: URL
    @ObservationIgnored private let sessionPrefix: String
    @ObservationIgnored private var active = false
    @ObservationIgnored private var tasks: [String: [URLSessionTask]] = [:]
    @ObservationIgnored private var watcher: Task<Void, Never>?
    /// The last exchange of places with the server, and how many changes of profile keep the next
    /// ones back.
    @ObservationIgnored private var underway: Task<Void, Never>?
    @ObservationIgnored private var holds = 0
    @ObservationIgnored private lazy var relay = DownloadRelay(owner: self, folder: folder)
    @ObservationIgnored private lazy var fileSession = URLSession(
        configuration: Self.background("\(sessionPrefix).files"), delegate: relay, delegateQueue: nil
    )
    @ObservationIgnored private lazy var streamSession = AVAssetDownloadURLSession(
        configuration: Self.background("\(sessionPrefix).streams"), assetDownloadDelegate: relay, delegateQueue: nil
    )

    /// `folder`: where the catalog, files and covers live; Application Support by default.
    /// `sessionPrefix`: names the background sessions; one process may hold each name only once.
    public init(folder: URL? = nil, sessionPrefix: String = "com.symaira.media.downloads") {
        self.sessionPrefix = sessionPrefix
        self.folder = folder ?? URL.applicationSupportDirectory
            .appending(path: Bundle.main.bundleIdentifier ?? "com.symaira.media", directoryHint: .isDirectory)
            .appending(path: "Offline", directoryHint: .isDirectory)
    }

    // ponytail: no `handleEventsForBackgroundURLSession` in an app delegate; the system finishes
    // the downloads and the app hears of them when it opens next. Add the delegate hook if the
    // end should be noticed while the app stays in the background.
    private static func background(_ identifier: String) -> URLSessionConfiguration {
        let configuration = URLSessionConfiguration.background(withIdentifier: identifier)
        configuration.sessionSendsLaunchEvents = true
        // Large files: the system picks a good moment on cellular too, never a metered hotspot.
        configuration.allowsExpensiveNetworkAccess = true
        configuration.allowsConstrainedNetworkAccess = false
        return configuration
    }

    // MARK: Lifecycle

    /// Reads the catalog and reattaches downloads that ran while the app was gone. Called once
    /// the window is up; tests and previews never touch the disk or the sessions.
    public func activate() async {
        guard !active else { return }
        active = true
        if let data = try? Data(contentsOf: catalogFile), let stored = try? JSONDecoder().decode(OfflineCatalog.self, from: data) {
            catalog = stored
        }
        // The sessions only come up when there is something to reattach or to start.
        let unfinished = catalog.items.contains { $0.state == .downloading }
        let running = unfinished ? await fileSession.allTasks + streamSession.allTasks : []
        for task in running {
            guard let tag = DownloadTag(task.taskDescription) else { continue }
            if catalog.item(tag.item)?.state == .downloading { tasks[tag.item, default: []].append(task) } else { task.cancel() }
        }
        for item in catalog.items where item.state == .downloading && tasks[item.id] == nil {
            update(item.id) { $0.state = .failed(L("The download was interrupted.")) }
        }
        watch()
    }

    /// Belongs to `serverId`; downloads of another server are removed (the ids mean nothing there).
    public func use(server serverId: String?) {
        guard active, let serverId, catalog.serverId != serverId else { return }
        if catalog.serverId != nil { removeAll() }
        catalog.serverId = serverId
        save()
    }

    // MARK: Queries

    public var items: [OfflineItem] { catalog.items(for: profileId) }

    public func item(_ id: String) -> OfflineItem? { catalog.items(for: profileId).first { $0.id == id } }

    /// The local file of a finished download of `fileId`, for the active profile.
    public func localURL(fileId: Int) -> URL? {
        guard let item = catalog.done(fileId: fileId, profile: profileId), let path = item.paths[fileId] else { return nil }
        return Self.url(path)
    }

    public func localItem(fileId: Int) -> OfflineItem? { catalog.done(fileId: fileId, profile: profileId) }

    /// The downloaded episode after `fileId` of the same series, for "Next Episode" without
    /// the server (D96); specials only follow specials, as on the server.
    public func nextEpisode(after fileId: Int) -> MediaFile? {
        guard let current = localItem(fileId: fileId), let now = current.episode else { return nil }
        return items
            .filter { $0.isDone && $0.titleId == current.titleId }
            .compactMap { item -> (Episode, MediaFile)? in
                guard let episode = item.episode, let file = item.file else { return nil }
                return (episode, file)
            }
            .filter { ($0.0.season, $0.0.number) > (now.season, now.number) && ($0.0.season > 0 || now.season == 0) }
            .min { ($0.0.season, $0.0.number) < ($1.0.season, $1.0.number) }?
            .1
    }

    public func cover(_ item: OfflineItem) -> URL? { item.poster.map(Self.url) }

    /// Bytes all finished downloads take on this device.
    public var usedBytes: Int64 { catalog.items.reduce(0) { $0 + $1.bytes } }

    // MARK: Starting

    /// Downloads a film or an episode in the form the server would stream it to this device.
    public func download(file: MediaFile, detail: TitleDetail, service: MediaService, languages: [String]) async {
        let id = OfflineItem.videoId(fileId: file.id, profile: profileId)
        guard item(id)?.state != .downloading, item(id)?.state != .done else { return }
        var item = OfflineItem(id: id, kind: .video, profileId: profileId, titleId: detail.title.id,
                               titleName: detail.title.name, titleKind: detail.title.kind)
        item.file = file
        item.episode = file.episodeId.flatMap { episode in detail.episodes.first { $0.id == episode } }
        begin(item, detail: detail, service: service)
        await learnPlaces(of: item, service: service)
        do {
            let language = AudioLanguage.choose(preferred: languages, available: file.audioLanguages)
            var device = DeviceCapabilities.current
            device.subtitles = .own
            let decision = try await service.startPlayback(fileId: file.id, capabilities: device, audioLanguage: language)
            guard self.item(id)?.state == .downloading else {
                // Cancelled while the server was asked.
                try? await service.stopPlayback(decision.playback)
                return
            }
            update(id) { $0.playback = decision.playback }
            let url = try service.streamURL(for: decision)
            let ext = decision.mode == "direct" ? OfflineItem.fileExtension(container: file.container, kind: .video) : "movpkg"
            let tag = DownloadTag(item: id, file: file.id, ext: ext)
            let task: URLSessionTask
            if decision.mode == "direct" {
                task = fileSession.downloadTask(with: url)
            } else {
                let asset = AVURLAsset(url: url)
                let configuration = AVAssetDownloadConfiguration(asset: asset, title: label(of: item))
                let selections = await Self.subtitles(of: asset)
                if !selections.isEmpty { configuration.primaryContentConfiguration.mediaSelections = selections }
                task = streamSession.makeAssetDownloadTask(downloadConfiguration: configuration)
            }
            start(task, tag: tag)
        } catch {
            fail(id, error: error)
        }
    }

    /// Every subtitle track the stream lists, each with its sound: the player may pick any of
    /// them, and one that is missing here stops the film (it would come from the server).
    private static func subtitles(of asset: AVURLAsset) async -> [AVMediaSelection] {
        guard let group = try? await asset.loadMediaSelectionGroup(for: .legible),
              let first = try? await asset.load(.preferredMediaSelection) else { return [] }
        return group.options.compactMap { option in
            let selection = first.mutableCopy() as? AVMutableMediaSelection
            selection?.select(option, in: group)
            return selection
        }
    }

    /// Downloads an e-book or every file of an audiobook format.
    public func download(format: WorkFormat, detail: TitleDetail, service: MediaService) async {
        let id = OfflineItem.bookId(format, profile: profileId)
        guard !format.isProtected, item(id)?.state != .downloading, item(id)?.state != .done else { return }
        var item = OfflineItem(id: id, kind: format.format == .ebook ? .ebook : .audiobook, profileId: profileId,
                               titleId: detail.title.id, titleName: detail.title.name, titleKind: detail.title.kind)
        item.authors = detail.title.authors ?? []
        item.format = format
        begin(item, detail: detail, service: service)
        await learnPlaces(of: item, service: service)
        do {
            for fileId in format.files {
                let opened = try await service.openBook(fileId: fileId)
                if format.format == .ebook {
                    update(id) {
                        $0.container = opened.container
                        $0.epub = opened.epub
                    }
                }
                let task = fileSession.downloadTask(with: try service.serverURL(path: opened.url))
                start(task, tag: DownloadTag(item: id, file: fileId, ext: OfflineItem.fileExtension(container: opened.container, kind: item.kind)))
            }
        } catch {
            fail(id, error: error)
        }
    }

    /// Downloads again after a failure.
    public func retry(_ item: OfflineItem, detail: TitleDetail, service: MediaService, languages: [String]) async {
        remove(item.id)
        if let file = item.file {
            await download(file: file, detail: detail, service: service, languages: languages)
        } else if let format = item.format {
            await download(format: format, detail: detail, service: service)
        }
    }

    private func begin(_ item: OfflineItem, detail: TitleDetail, service: MediaService) {
        catalog.upsert(item)
        progress[item.id] = 0
        save()
        guard let poster = detail.title.poster else { return }
        let target = folder(of: item.id).appending(path: "cover")
        Task {
            guard let data = try? await service.artwork(path: ArtworkCache.sized(poster, maxPixels: 640)) else { return }
            try? FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            guard (try? data.write(to: target)) != nil else { return }
            update(item.id) { $0.poster = Self.relative(target) }
        }
    }

    private func start(_ task: URLSessionTask, tag: DownloadTag) {
        // Before a cancel, so that the relay forgets the task and removes what it began.
        task.taskDescription = tag.description
        // Cancelled while the server was asked: nobody would see the bytes arrive.
        guard catalog.item(tag.item)?.state == .downloading else { return task.cancel() }
        tasks[tag.item, default: []].append(task)
        task.resume()
        watch()
    }

    // MARK: Removing

    public func cancel(_ id: String) { remove(id) }

    /// Cancels or deletes a download with its files; the device's progress stays.
    public func remove(_ id: String) {
        tasks.removeValue(forKey: id)?.forEach { $0.cancel() }
        if let item = catalog.item(id) {
            for path in item.paths.values { try? FileManager.default.removeItem(at: Self.url(path)) }
            endPlayback(item)
        }
        try? FileManager.default.removeItem(at: folder(of: id))
        catalog.remove(id)
        progress[id] = nil
        save()
    }

    /// Every download of every profile, with the device's progress (signing out, another server).
    public func removeAll() {
        for item in catalog.items { remove(item.id) }
        catalog.watch.removeAll()
        catalog.reading.removeAll()
        save()
    }

    // MARK: Progress made on the device

    /// A position of a film or episode, kept on the device when it is downloaded; `at` is when
    /// somebody was there, `synced` says whether the server took it. A player that never got to
    /// play closes at 0, and that is no place here either.
    public func record(watch fileId: Int, position: Double, duration: Double?, synced: Bool, profileIds: [Int]? = nil, at: Date = Date()) {
        guard position >= 1, catalog.done(fileId: fileId, profile: profileId) != nil else { return }
        let ids = profileIds.flatMap { $0.isEmpty ? nil : $0 }
        catalog.record(OfflineWatch(profileId: profileId, fileId: fileId, position: position, duration: duration, at: at, synced: synced, profileIds: ids))
        save()
    }

    /// The last place in a book or audiobook, downloaded or not: it replaces one that still waits
    /// for the server, and one the server did not take waits for the next sync.
    public func record(reading entry: OfflineReading) {
        catalog.record(entry)
        save()
    }

    public func resume(fileId: Int, server: WatchProgress?) -> Double? {
        catalog.resume(fileId: fileId, profile: profileId, server: server)
    }

    public func reading(titleId: Int, server: Reading?) -> Reading? {
        catalog.reading(titleId: titleId, profile: profileId, server: server)
    }

    /// Sends what was watched, read and heard offline, oldest first, then learns where the profile
    /// stopped elsewhere. Stops when the server is away.
    public func sync(service: MediaService) async {
        await exchange { [self] in
            defer { save() }
            for entry in catalog.pendingWatch(profile: profileId).sorted(by: { $0.at < $1.at }) {
                guard holds == 0, await delivered({ try await service.send(entry) }) else { return }
                catalog.markSynced(entry)
            }
            for entry in catalog.pendingReading(profile: profileId).sorted(by: { $0.at < $1.at }) {
                guard holds == 0, await delivered({ try await service.send(entry) }) else { return }
                catalog.markSynced(entry)
            }
            if holds == 0 { await learnPlaces(service: service) }
        }
    }

    /// The server files and answers for the profile in use, so one exchange follows the other and
    /// none is under way while the profile changes.
    private func exchange(_ work: @escaping @MainActor () async -> Void) async {
        let before = underway
        let task = Task {
            await before?.value
            if holds == 0 { await work() }
        }
        underway = task
        await task.value
    }

    /// Before the profile changes: waits for what is on its way and keeps back the rest until
    /// `release`.
    func hold() async {
        holds += 1
        await underway?.value
    }

    func release() { holds -= 1 }

    /// Whether an entry is off the list: taken, or refused for good because the server no longer
    /// has the title. One of those used to hold up all the others.
    private func delivered(_ send: () async throws -> Void) async -> Bool {
        do {
            try await send()
            return true
        } catch {
            if case let .server(status, _, _)? = error as? APIError { return status == 404 || status == 400 }
            return false
        }
    }

    /// A download goes on where the profile stopped on another device, also without the server:
    /// the last places, as "Continue" lists them.
    private func learnPlaces(service: MediaService) async {
        let asked = Date()
        guard !items.isEmpty, let found = try? await service.continuing() else { return }
        let files = Set(items.flatMap(\.fileIds))
        for place in found.watching where place.upNext != true && files.contains(place.fileId) {
            learn(OfflineWatch(profileId: profileId, fileId: place.fileId, position: place.position, duration: place.duration,
                               at: Date(timeIntervalSince1970: Double(place.updatedAt)), synced: true), asked: asked)
        }
        for place in found.books {
            guard let file = place.fileId, files.contains(file) else { continue }
            learn(OfflineReading(profileId: profileId, titleId: place.titleId, fileId: file, format: place.format, locator: place.locator,
                                 chapter: place.chapter, fraction: place.fraction, finished: place.finished,
                                 at: Date(timeIntervalSince1970: Double(place.updatedAt)), synced: true), asked: asked)
        }
    }

    /// The places of a title that is downloaded now, however long ago somebody was there.
    private func learnPlaces(of item: OfflineItem, service: MediaService) async {
        await exchange { [self] in
            let asked = Date()
            if item.kind == .video {
                guard let found = try? await service.title(id: item.titleId) else { return }
                for place in found.progress where item.fileIds.contains(place.fileId) {
                    learn(OfflineWatch(profileId: profileId, fileId: place.fileId, position: place.position, duration: place.duration,
                                       at: Date(timeIntervalSince1970: Double(place.updatedAt)), synced: true), asked: asked)
                }
            } else {
                guard let found = try? await service.reading(titleId: item.titleId) else { return }
                for place in found.progress {
                    guard let file = place.fileId, item.fileIds.contains(file) else { continue }
                    learn(OfflineReading(profileId: profileId, titleId: item.titleId, fileId: file, format: place.format, locator: place.locator,
                                         chapter: place.chapter, fraction: place.fraction, finished: place.finished,
                                         at: Date(timeIntervalSince1970: Double(place.updatedAt)), synced: true), asked: asked)
                }
            }
            save()
        }
    }

    /// What was reached here while the server was asked is newer than its answer.
    private func learn(_ place: OfflineWatch, asked: Date) {
        if let own = catalog.watch(fileId: place.fileId, profile: place.profileId), own.at >= (own.synced ? asked : place.at) { return }
        if place.position >= 1 { catalog.record(place) }
    }

    private func learn(_ place: OfflineReading, asked: Date) {
        let own = catalog.reading.first { $0.profileId == place.profileId && $0.titleId == place.titleId && $0.format == place.format }
        if let own, own.at >= (own.synced ? asked : place.at) { return }
        catalog.record(place)
    }

    // MARK: From the sessions

    fileprivate func arrived(_ tag: DownloadTag, at location: URL?, error: String?) {
        tasks[tag.item]?.removeAll { DownloadTag($0.taskDescription) == tag }
        guard let item = catalog.item(tag.item), item.state == .downloading else { return }
        if let error {
            fail(tag.item, message: error)
            return
        }
        guard let location else { return fail(tag.item, message: L("The download could not be saved.")) }
        if item.kind == .ebook, tag.ext == "epub" {
            // The reader serves the unpacked folder, as the server serves the archive.
            let folder = folder(of: tag.item).appending(path: "epub", directoryHint: .isDirectory)
            Task {
                let unpacked = await Task.detached { () -> Bool in
                    defer { try? FileManager.default.removeItem(at: location) }
                    return (try? ZipArchive.extract(location, to: folder)) != nil
                }.value
                if unpacked { self.stored(tag, at: folder) } else { self.fail(tag.item, message: L("The book could not be unpacked.")) }
            }
        } else {
            stored(tag, at: location)
        }
    }

    private func stored(_ tag: DownloadTag, at location: URL) {
        update(tag.item) { $0.paths[tag.file] = Self.relative(location) }
        guard let item = catalog.item(tag.item), Set(item.paths.keys).isSuperset(of: item.fileIds) else { return }
        let bytes = item.paths.values.reduce(Int64(0)) { $0 + Self.size(of: Self.url($1)) }
        update(tag.item) {
            $0.state = .done
            $0.bytes = bytes
            $0.playback = nil
        }
        progress[tag.item] = nil
        tasks[tag.item] = nil
        endPlayback(item)
    }

    private func fail(_ id: String, error: Error) {
        let message: String
        switch error as? APIError {
        case let .server(_, code, _)?: message = AppModel.text(forCode: code)
        case .transport?: message = L("The server cannot be reached.")
        case .loginWall?: message = AppModel.text(forCode: "login_wall")
        default: message = L("The download failed.")
        }
        fail(id, message: message)
    }

    private func fail(_ id: String, message: String) {
        tasks.removeValue(forKey: id)?.forEach { $0.cancel() }
        progress[id] = nil
        if let item = catalog.item(id) { endPlayback(item) }
        update(id) {
            $0.state = .failed(message)
            $0.playback = nil
        }
    }

    /// Frees the server's playback slot of a video download (best effort; it also expires).
    @ObservationIgnored public var endPlaybackSlot: (@MainActor (String) async -> Void)?

    private func endPlayback(_ item: OfflineItem) {
        guard let playback = item.playback, let end = endPlaybackSlot else { return }
        Task { await end(playback) }
    }

    /// Polls the running tasks' progress twice a second while any runs.
    private func watch() {
        guard watcher == nil, !tasks.isEmpty else { return }
        watcher = Task { [weak self] in
            while let self, !Task.isCancelled {
                let running = self.tasks.filter { !$0.value.isEmpty }
                if running.isEmpty { break }
                for (id, list) in running {
                    guard let item = self.catalog.item(id) else { continue }
                    let total = max(item.fileIds.count, 1)
                    let done = item.paths.count
                    let current = list.reduce(0.0) { $0 + $1.progress.fractionCompleted }
                    self.progress[id] = min((Double(done) + current) / Double(total), 1)
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
            self?.watcher = nil
        }
    }

    // MARK: Storage

    private var catalogFile: URL { folder.appending(path: "catalog.json") }

    private func folder(of id: String) -> URL {
        folder.appending(path: id.replacingOccurrences(of: ":", with: "-"), directoryHint: .isDirectory)
    }

    private func update(_ id: String, _ change: (inout OfflineItem) -> Void) {
        guard var item = catalog.item(id) else { return }
        change(&item)
        catalog.upsert(item)
        save()
    }

    private func save() {
        guard active else { return }
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            var excluded = folder
            try? excluded.setResourceValues(values)
            try JSONEncoder().encode(catalog).write(to: catalogFile, options: .atomic)
        } catch {
            // The next change writes again; the files themselves are already on disk.
        }
    }

    private func label(of item: OfflineItem) -> String {
        guard let episode = item.episode else { return item.titleName }
        return "\(item.titleName) · \(Format.episode(season: episode.season, number: episode.number, name: episode.name) ?? "")"
    }

    nonisolated static func relative(_ url: URL) -> String {
        let home = URL(fileURLWithPath: NSHomeDirectory()).standardizedFileURL.path
        let path = url.standardizedFileURL.path
        return path.hasPrefix(home + "/") ? String(path.dropFirst(home.count + 1)) : path
    }

    nonisolated static func url(_ path: String) -> URL {
        path.hasPrefix("/") ? URL(fileURLWithPath: path) : URL(fileURLWithPath: NSHomeDirectory()).appending(path: path)
    }

    /// Size of a file or of a folder (HLS packages and unpacked EPUBs are folders).
    nonisolated static func size(of url: URL) -> Int64 {
        let keys: Set<URLResourceKey> = [.totalFileAllocatedSizeKey, .fileAllocatedSizeKey, .isRegularFileKey]
        guard let enumerator = FileManager.default.enumerator(at: url, includingPropertiesForKeys: Array(keys)) else {
            return Int64((try? url.resourceValues(forKeys: keys).totalFileAllocatedSize) ?? 0)
        }
        var total: Int64 = Int64((try? url.resourceValues(forKeys: keys).totalFileAllocatedSize) ?? 0)
        for case let file as URL in enumerator {
            let values = try? file.resourceValues(forKeys: keys)
            total += Int64(values?.totalFileAllocatedSize ?? values?.fileAllocatedSize ?? 0)
        }
        return total
    }
}

/// Which item and file a session task belongs to, kept in `taskDescription` so it survives the
/// app being relaunched by the system.
struct DownloadTag: Equatable, CustomStringConvertible {
    var item: String
    var file: Int
    var ext: String

    init(item: String, file: Int, ext: String) {
        self.item = item
        self.file = file
        self.ext = ext
    }

    init?(_ text: String?) {
        let parts = (text ?? "").split(separator: "|", omittingEmptySubsequences: false)
        guard parts.count == 3, let file = Int(parts[1]) else { return nil }
        self.init(item: String(parts[0]), file: file, ext: String(parts[2]))
    }

    var description: String { "\(item)|\(file)|\(ext)" }
}

/// The sessions' delegate. A finished file must leave its temporary place before the callback
/// returns, so it moves here, on the session's queue, and the manager hears of it afterwards.
final class DownloadRelay: NSObject, URLSessionDownloadDelegate, AVAssetDownloadDelegate, @unchecked Sendable {
    private weak var owner: DownloadManager?
    private let folder: URL
    private let lock = NSLock()
    /// Where a finished file or stream lies until the task completes; `failures` for HTTP errors.
    private var locations: [String: URL] = [:]
    /// The same for stream packages, by the number of their task: the system names the place while
    /// the task is made, often before `taskDescription` says whose it is. It names it only once, so
    /// the places are kept on the device for a download that outlives the app (#93).
    private var packages: [Int: String] { didSet { keepPackages() } }
    private let packagesFile: URL
    private var failures: [String: String] = [:]

    @MainActor init(owner: DownloadManager, folder: URL) {
        self.owner = owner
        self.folder = folder
        packagesFile = folder.appending(path: "packages.json")
        packages = (try? JSONDecoder().decode([Int: String].self, from: Data(contentsOf: packagesFile))) ?? [:]
    }

    private func keepPackages() {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try? JSONEncoder().encode(packages).write(to: packagesFile, options: .atomic)
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        guard let tag = DownloadTag(downloadTask.taskDescription) else { return }
        let status = (downloadTask.response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else {
            remember(tag, failure: status == 403 || status == 401 ? "forbidden" : "http_\(status)")
            return
        }
        let target = folder.appending(path: tag.item.replacingOccurrences(of: ":", with: "-"), directoryHint: .isDirectory)
            .appending(path: "\(tag.file).\(tag.ext)")
        do {
            try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: target)
            try FileManager.default.moveItem(at: location, to: target)
            remember(tag, location: target)
        } catch {
            remember(tag, failure: "store")
        }
    }

    func urlSession(_ session: URLSession, assetDownloadTask: AVAssetDownloadTask, willDownloadTo location: URL) {
        lock.withLock { packages[assetDownloadTask.taskIdentifier] = DownloadManager.relative(location) }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let tag = DownloadTag(task.taskDescription) else { return }
        let (location, failure) = take(tag, of: task)
        let text: String? = if error != nil { "transport" } else { failure }
        // A partial stream package stays behind unless removed; a file download leaves none.
        if text != nil, let location, task is AVAssetDownloadTask {
            try? FileManager.default.removeItem(at: location)
        }
        // A cancelled task was removed on purpose; nothing to report.
        if let error = error as? URLError, error.code == .cancelled { return }
        Task { @MainActor [weak owner] in
            owner?.arrived(tag, at: text == nil ? location : nil, error: text.map(Self.message))
        }
    }

    @MainActor private static func message(_ code: String) -> String {
        switch code {
        case "transport": L("The download stopped. Check the connection and try again.")
        case "store": L("The download could not be saved.")
        default: AppModel.text(forCode: code)
        }
    }

    private func remember(_ tag: DownloadTag, location: URL? = nil, failure: String? = nil) {
        lock.withLock {
            if let location { locations[tag.description] = location }
            if let failure { failures[tag.description] = failure }
        }
    }

    func take(_ tag: DownloadTag, of task: URLSessionTask) -> (URL?, String?) {
        lock.withLock {
            // The two sessions count their tasks separately.
            let location = task is AVAssetDownloadTask
                ? packages.removeValue(forKey: task.taskIdentifier).map(DownloadManager.url) : locations.removeValue(forKey: tag.description)
            return (location, failures.removeValue(forKey: tag.description))
        }
    }
}
#endif
