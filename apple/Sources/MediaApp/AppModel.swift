import Foundation
import Observation
import StoreKit
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif
import SymmediaKit
import TopShelfKit

/// Localized text of the app (English source, German in `Localizable.xcstrings`).
func L(_ key: String) -> String {
    Bundle.module.localizedString(forKey: key, value: key, table: nil)
}

/// "Mac" wording on the Mac, "device" wording on iPhone and iPad. Both texts stay literal `L` calls,
/// so the catalog check sees them.
func forDevice(mac: @autoclosure () -> String, other: @autoclosure () -> String) -> String {
    #if os(macOS)
    mac()
    #else
    other()
    #endif
}

/// Name and platform this device reports when it pairs (`devices::PLATFORMS` on the server).
enum ThisDevice {
    #if os(macOS)
    static var platform: String { "macos" }
    static var name: String { Host.current().localizedName ?? "Mac" }
    #elseif os(tvOS)
    static var platform: String { "tvos" }
    @MainActor static var name: String { UIDevice.current.name }
    #else
    @MainActor static var platform: String { UIDevice.current.userInterfaceIdiom == .pad ? "ipados" : "ios" }
    @MainActor static var name: String { UIDevice.current.name }
    #endif
}

/// State of the client app: which server it is paired with, who is signed in, where the person
/// is in the window. Views read it from the environment; every server call goes through
/// `call(_:)`, which notices a revoked device and an unreachable server in one place.
@MainActor
@Observable
public final class AppModel {
    public enum Destination: String, CaseIterable, Hashable, Sendable {
        case home, movies, series, books, activity, downloads

        public var shelf: HomeShelf? {
            switch self {
            case .movies: .movies
            case .series: .series
            case .books: .books
            case .home, .activity, .downloads: nil
            }
        }

        public static func forShelf(_ shelf: HomeShelf) -> Destination {
            switch shelf {
            case .movies: .movies
            case .series: .series
            case .books: .books
            }
        }

        var label: String {
            switch self {
            case .home: L("Home")
            case .activity: L("Activity")
            case .downloads: L("Downloads")
            case .movies, .series, .books: shelf?.label ?? ""
            }
        }
    }

    public enum Phase: Equatable, Sendable {
        /// Reading the Keychain and checking the stored server.
        case starting
        /// Not paired: the connect screen.
        case disconnected
        case connected
    }

    public private(set) var phase: Phase = .starting
    public private(set) var server: StoredServer?
    public private(set) var me: Me?
    /// Outside services of the server that need the owner's look (D103), read with the account.
    public private(set) var serviceProblems: [ServiceStatus] = []
    /// Requests that wait for this account's decision (D120), read with the account.
    public private(set) var openRequests = 0
    /// What Activity asks this account to look at or decide (D137), the number on its tab.
    var noticeCount: Int { serviceProblems.count + openRequests }
    public private(set) var profiles: ProfileList?
    /// False after a call failed to reach the server; the sidebar says so (STATE-4).
    public private(set) var reachable = true
    /// The demo mode (D39, R45): content from the app, no server, nothing stored.
    public private(set) var isDemo = false
    /// Changing it (sidebar, tabs, ⌘1 to ⌘7) closes overlays on the previous destination.
    public var destination: Destination = .home {
        didSet {
            if destination != oldValue {
                openTitle = nil
                searching = false
                showingWatchlist = false
                showingDownloads = false
            }
        }
    }
    /// Title page shown over the current destination.
    public var openTitle: Int? {
        didSet {
            guard openTitle != oldValue else { return }
            openEpisode = nil
            if openTitle == nil { uncovered() }
        }
    }
    /// Episode the open series page scrolls to ("Go to Episode").
    public var openEpisode: Int?
    /// Search page shown over Home or the active media area (D95).
    public var searching = false {
        didSet { if oldValue, !searching { uncovered() } }
    }
    /// Watchlist page opened from the Watchlist heading on Home (D95).
    public var showingWatchlist = false {
        didSet { if oldValue, !showingWatchlist { uncovered() } }
    }
    /// iPhone and iPad: Downloads page opened from the "On This Device" row in Activity (D95).
    public var showingDownloads = false {
        didSet { if oldValue, !showingDownloads { uncovered() } }
    }

    /// Join Watch Session sheet state (issues #78, #79).
    public var showingJoinWatch = false
    public var joinWatchCode = ""
    public var joinWatchSessionId: Int?
    public var joinWatchAsGuest = false

    /// Extra profile ids of the same account watching along on this device (issue #77); never
    /// persisted to settings and always empty for child profiles.
    public var watchingWith: Set<Int> = []

    /// Active profile plus selected companions when watching together; empty when watching alone.
    public var watchingProfileIds: [Int] {
        guard let list = profiles, let active = list.active, !active.isChild else { return [] }
        let valid = Set(list.profiles.map(\.id))
        let extras = watchingWith.filter { $0 != active.id && valid.contains($0) }.sorted()
        guard !extras.isEmpty else { return [] }
        return [active.id] + extras
    }

    /// Names of the extra profiles currently selected to watch along, also from other accounts.
    public var watchingCompanionNames: [String] {
        guard let list = profiles, let active = list.active, !active.isChild else { return [] }
        let own = list.profiles.filter { $0.id != active.id && watchingWith.contains($0.id) }.map(\.name)
        return own + otherCompanionCandidates.filter { watchingWithOthers.contains($0.companion) }.map(\.profile.name)
    }

    // MARK: Several accounts on one Apple TV (D109)

    /// Another account signed in on this device, with its profiles as last read.
    public struct OtherAccount: Identifiable, Sendable, Hashable {
        public var stored: StoredServer
        public var profiles: [Profile]
        public var id: String { "\(stored.serverId)/\(stored.deviceId)" }

        public init(stored: StoredServer, profiles: [Profile] = []) {
            self.stored = stored
            self.profiles = profiles
        }
    }

    /// An adult profile of another account on this device that watches along.
    public struct Companion: Codable, Hashable, Sendable {
        public var account: String
        public var profileId: Int
    }

    /// Accounts signed in on this device besides the active one. Only the Apple TV adds them:
    /// the household shares it, and everyone keeps their own account and password (D109).
    public private(set) var otherAccounts: [OtherAccount] = []
    /// Profiles of other accounts watching along; their progress goes to their own account.
    public var watchingWithOthers: Set<Companion> = []
    /// Apple TV: the screen to sign in one more account is open.
    public var addingAccount = false

    /// A profile with the account it belongs to on this device.
    public struct CompanionCandidate: Identifiable, Hashable, Sendable {
        public var account: OtherAccount
        public var profile: Profile
        public var companion: Companion { Companion(account: account.id, profileId: profile.id) }
        public var id: Companion { companion }
    }

    /// Adult profiles of the other accounts on the same server that may watch along with the
    /// active adult profile. Child profiles stay with their own account (age limits, R14).
    public var otherCompanionCandidates: [CompanionCandidate] {
        guard let server, profiles?.active?.isChild != true else { return [] }
        return otherAccounts.filter { $0.stored.serverId == server.serverId }.flatMap { other in
            other.profiles.filter { !$0.isChild }.map { CompanionCandidate(account: other, profile: $0) }
        }
    }

    /// The other accounts' services and profiles that receive the progress of what plays now.
    public var alongside: [(service: MediaService, profileIds: [Int])] {
        let chosen = otherCompanionCandidates.filter { watchingWithOthers.contains($0.companion) }
        return Dictionary(grouping: chosen, by: \.account.id).values.compactMap { entries in
            guard let other = entries.first?.account else { return nil }
            return (makeService(address(other.stored)), entries.map(\.profile.id))
        }
    }

    /// Every profile on this device: the active account's, then the other accounts'.
    public var allProfileCount: Int {
        (profiles?.profiles.count ?? 0) + otherAccounts.reduce(0) { $0 + $1.profiles.count }
    }

    /// The stored pairing of another account at the address this device uses right now.
    private func address(_ stored: StoredServer) -> StoredServer {
        guard outside, let remote = stored.remoteURL else { return stored }
        return stored.reached(at: remote)
    }

    /// Reads the profiles of the other accounts; drops an account whose device was signed out.
    public func refreshOtherAccounts() async {
        guard !isDemo, !otherAccounts.isEmpty else { return }
        var kept: [OtherAccount] = []
        for var other in otherAccounts {
            do {
                other.profiles = try await makeService(address(other.stored)).profiles().profiles
                kept.append(other)
            } catch let error as APIError where error.isSignedOut {
                continue
            } catch {
                kept.append(other)
            }
        }
        if kept.count != otherAccounts.count { try? store.saveOthers(kept.map(\.stored)) }
        otherAccounts = kept
    }

    /// Apple TV: one more person's account joins this device and becomes the active one; the
    /// one before stays signed in (D109). The same account again only renews its pairing.
    public func addAccount(_ new: StoredServer) async {
        addingAccount = false
        if isDemo { forget() } else { await leavingProfile {} }
        if let current = server, !isDemo, !current.isSameAccount(as: new) {
            var others = otherAccounts.filter { !$0.stored.isSameAccount(as: new) }
            others.insert(OtherAccount(stored: current, profiles: profiles?.profiles ?? []), at: 0)
            otherAccounts = others
        } else {
            otherAccounts.removeAll { $0.stored.isSameAccount(as: new) }
        }
        try? store.saveOthers(otherAccounts.map(\.stored))
        await didPair(new)
    }

    /// "Who's watching?" picked a profile of another account on this device: that account
    /// becomes the active one; the profile switch follows like within one account.
    public func activate(_ other: OtherAccount) async {
        guard server != nil, !isDemo else { return }
        await leavingProfile {}
        guard let current = server else { return }
        var others = otherAccounts.filter { $0.id != other.id }
        others.insert(OtherAccount(stored: current, profiles: profiles?.profiles ?? []), at: 0)
        otherAccounts = others
        try? store.saveOthers(others.map(\.stored))
        try? store.save(other.stored)
        connect(other.stored)
        await checkAddress()
        await refreshAccount()
    }

    /// The chosen profiles of other accounts become the active profile of their own device token,
    /// so their progress lands there. Returns the names that could not (a child profile is active
    /// there and wants its PIN); those no longer watch along.
    public func prepareCompanions() async -> [String] {
        var failed: [String] = []
        let chosen = otherCompanionCandidates.filter { watchingWithOthers.contains($0.companion) }
        for entries in Dictionary(grouping: chosen, by: \.account.id).values {
            guard let first = entries.first else { continue }
            do {
                try await makeService(address(first.account.stored)).switchProfile(id: first.profile.id, pin: nil, password: nil)
            } catch {
                for entry in entries {
                    watchingWithOthers.remove(entry.companion)
                    failed.append(entry.profile.name)
                }
            }
        }
        return failed
    }

    // MARK: "Who's watching?" (D139)

    /// Everyone on this device, in an order that stays: the accounts as they joined, whoever is
    /// active right now, then the profiles as the server lists them.
    public var everyone: [CompanionCandidate] {
        guard let ownAccount else { return [] }
        return ([ownAccount] + otherAccounts)
            .sorted { ($0.stored.serverId, $0.stored.deviceId) < ($1.stored.serverId, $1.stored.deviceId) }
            .flatMap { account in account.profiles.map { CompanionCandidate(account: account, profile: $0) } }
    }

    /// The active account in the same shape as the others; the demo has no server, so it gets a stand-in.
    private var ownAccount: OtherAccount? {
        let demo = StoredServer(url: URL(filePath: "/"), serverId: "demo", name: "", token: "", deviceId: 0, accountName: "")
        return (server ?? (isDemo ? demo : nil)).map { OtherAccount(stored: $0, profiles: profiles?.profiles ?? []) }
    }

    /// Whose Home, rights and suggestions a group watches with: its first adult; with a child, an
    /// adult of the child's account, because only that account may count for the child (R14).
    /// `nil` when these cannot watch together.
    public func leader(of group: [CompanionCandidate]) -> CompanionCandidate? {
        guard group.count > 1, Set(group.map(\.account.stored.serverId)).count == 1 else { return nil }
        let withChild = Set(group.filter(\.profile.isChild).map(\.account.id))
        guard withChild.count <= 1 else { return nil }
        return group.first { !$0.profile.isChild && (withChild.isEmpty || withChild.contains($0.account.id)) }
    }

    /// Groups with a tile of their own: the only possible pair, and those used last.
    public var groups: [[CompanionCandidate]] {
        let everyone = everyone
        let adults = everyone.filter { !$0.profile.isChild }
        let pair = adults.count == 2 ? adults : everyone.count == 2 ? everyone : []
        var found = [pair]
        for recent in recentWatchers where recent.count > 1 {
            let group = everyone.filter { recent.contains($0.companion) }
            if group.count == recent.count, !found.contains(group) { found.append(group) }
        }
        return Array(found.filter { leader(of: $0) != nil }.prefix(3))
    }

    /// More groups are possible than have a tile: the TV offers to put one together.
    public var offersOtherGroups: Bool { everyone.count > 2 && everyone.contains { !$0.profile.isChild } }

    /// Who watched on this device, the latest choice first. The demo stores nothing.
    var recentWatchers: [[Companion]] {
        get {
            if isDemo { return demoWatchers }
            return defaults.data(forKey: "recentWatchers").flatMap { try? JSONDecoder().decode([[Companion]].self, from: $0) } ?? []
        }
        set {
            if isDemo { demoWatchers = newValue } else { defaults.set(try? JSONEncoder().encode(newValue), forKey: "recentWatchers") }
        }
    }

    private var demoWatchers: [[Companion]] = []

    /// Somebody was chosen since the account is connected, so "Who's watching?" can be left again.
    public private(set) var watchersChosen = false

    /// One person or a group watches from now on; the leader is the active profile already.
    /// Returns the names of those who cannot watch along right now.
    public func watch(with watchers: [CompanionCandidate]) async -> [String] {
        let chosen = watchers.map(\.companion)
        recentWatchers = Array(([chosen] + recentWatchers.filter { Set($0) != Set(chosen) }).prefix(8))
        let own = ownAccount?.id
        watchingWith = Set(watchers.filter { $0.account.id == own }.map(\.profile.id)).subtracting([profiles?.activeProfileId].compactMap { $0 })
        watchingWithOthers = Set(watchers.filter { $0.account.id != own }.map(\.companion))
        let failed = await prepareCompanions()
        watchersChosen = true
        choosesProfile = false
        return failed
    }

    /// Who watches, for the button that changes it: "Alex", "Alex and Mia".
    public var watcherNames: String {
        ([profiles?.active?.name].compactMap { $0 } + watchingCompanionNames).formatted(.list(type: .and))
    }

    /// Whether the active profile may add profiles here: the account's `profiles.manage`, never
    /// from a child profile, not in the demo (D110).
    public var canCreateProfiles: Bool {
        !isDemo && me?.permissions.has(.profilesManage) == true && profiles?.active?.isChild != true
    }

    /// Adds a profile to the own account (D110) and returns it once the list is read again.
    @discardableResult
    public func createProfile(name: String, isChild: Bool, maxAge: Int?) async throws -> Profile? {
        let id = try await call { try await $0.createProfile(name: name, isChild: isChild, maxAge: maxAge) }
        profiles = try? await call { try await $0.profiles() }
        return profiles?.profiles.first { $0.id == id }
    }

    /// Toggles another profile of the account for shared watching (adult profiles only).
    public func toggleWatchingWith(_ profileId: Int) {
        guard let active = profiles?.active, !active.isChild, profileId != active.id else { return }
        if watchingWith.contains(profileId) {
            watchingWith.remove(profileId)
        } else {
            watchingWith.insert(profileId)
        }
    }

    /// Opens a title page; for an episode the series page scrolls to it.
    public func open(titleId: Int, episode: Int? = nil) {
        openTitle = titleId
        openEpisode = episode
    }

    /// A requested title that is not here yet, for MediaSearchPage to search (TestFlight feedback
    /// build 18: a request opens its title even before the download).
    public var discoverSeed: WishTitle?

    /// Opens the matching media area's search with `title` prefilled so its status or request
    /// action shows right away (D95).
    public func discover(_ title: WishTitle) {
        let target = Destination.forShelf(HomeShelf.forWish(title))
        let next = destinations.contains(target) ? target : .home
        discoverSeed = title
        destination = next
        openTitle = nil
        showingWatchlist = false
        showingDownloads = false
        searching = true
    }

    /// Stars to ask for after a film was watched to the end, where this device has the question
    /// switched on in Settings (TestFlight feedback ABuvXg2LO2gxm1MbIdKkQBM).
    public var ratingPrompt: RatingPrompt?

    public struct RatingPrompt: Identifiable, Hashable, Sendable {
        public var titleId: Int
        public var name: String
        public var rating: Double?
        /// 0.5, or 1 for servers before half stars.
        public var step: Double
        public var review: Review?
        public var id: Int { titleId }
    }

    /// The switch in Settings, per device; on until the person turns it off.
    public static let askForRatingKey = "askForRatingAfterWatching"
    static var asksForRating: Bool { UserDefaults.standard.object(forKey: askForRatingKey) as? Bool ?? true }

    /// After the player closed: pages reload, and a film this session watched to the end asks
    /// for stars. A film watched before (seen again) does not ask once more.
    public func finishedPlaying(_ request: PlayRequest, watchedBefore: Bool) async {
        reload()
        guard !watchedBefore, Self.asksForRating else { return }
        guard let detail = try? await call({ [request] in try await $0.title(id: request.titleId) }),
              detail.title.kind == .movie,
              let file = detail.files.first(where: { $0.id == request.fileId }),
              detail.progress(for: file)?.watched == true else { return }
        ratingPrompt = RatingPrompt(titleId: detail.title.id, name: detail.title.name, rating: detail.myRating,
                                    step: detail.starStep == 0.5 ? 0.5 : 1, review: detail.review)
    }

    /// A removal picked from a long press, waiting for the confirmation (D85).
    public var pendingRemoval: Removal?

    public struct Removal: Identifiable, Hashable, Sendable {
        public var titleId: Int
        public var name: String?
        public var episodeId: Int?
        public var scope: RemoveScope
        public var id: String { "\(titleId):\(episodeId ?? 0):\(scope.rawValue)" }
    }

    /// Delete from the app: accounts with the delete right, not in the demo (D85).
    public var canDelete: Bool { !isDemo && (me?.permissions.canDelete ?? false) }

    /// Runs a confirmed removal: files to the server's trash, with `.forget` also the active
    /// profile's history, rating, progress and watchlist entry; then every page reloads.
    public func remove(_ removal: Removal) async {
        do {
            try await call { try await $0.removeTitle(id: removal.titleId, scope: removal.scope, episodeId: removal.episodeId) }
            // The server forgot this profile's annotations of the title; so does this device.
            if removal.scope == .forget, removal.episodeId == nil { storeAnnotations(StoredAnnotations(), titleId: removal.titleId, of: annotationOwner) }
            if removal.episodeId == nil, openTitle == removal.titleId { openTitle = nil }
            reload()
        } catch {
            notice = message(for: error)
        }
    }
    /// Playback to start: the Mac opens a player window, iPhone and iPad show it full screen.
    public var playing: PlayRequest?
    /// Book to open in the reader (Stufe 2): a window on the Mac, full screen on iPhone and iPad.
    public var reading: ReadRequest?
    /// The audiobook player; it outlives pages and tabs (mini-player, D62).
    public let audiobook = AudiobookPlayer()
    #if !os(tvOS)
    /// Films, episodes and books on this device for use without the server (R31).
    public let downloads: DownloadManager
    #endif
    /// Highlights, notes and bookmarks kept on this device between syncs (D91).
    let annotationStore: AnnotationStore
    /// Opened books on this device for a fast reopen; the system may clear it any time.
    let bookCache: URL
    /// A book file being added to the server (D91), shown with its progress.
    public var importing: BookImport?
    /// Mac: Ablage > „Buch öffnen …“ asks the window for the file dialog.
    public var showsBookImporter = false
    /// Full audiobook player shown over the window.
    public var showsAudiobook = false
    /// Per-profile media area settings live here, per device (D68, D95).
    @ObservationIgnored var defaults: UserDefaults = .standard
    private var areaPrefs = AreaPreferences()
    /// A message for the whole window (signed out, link not usable).
    public var notice: String?
    /// Link from the web the connect screen or the invitation sheet should use.
    public var pendingLink: AppLink?
    /// Apple TV: "Who's watching?" before the workspace, once per start with several profiles.
    /// iPhone, iPad and Mac: "Who uses this device?" once after pairing (D110).
    public var choosesProfile = false {
        didSet { openShelfLink() }
    }
    /// Set by `didPair` until the first account load decides about "Who uses this device?".
    private var pairedJustNow = false
    /// A Top Shelf item the person picked; it opens once the app is connected and the profile is
    /// chosen, so "Who's watching?" still comes first (R14).
    public private(set) var shelfLink: TopShelfLink?
    /// Bumped by ⌘R; pages reload when it changes.
    public private(set) var reloadToken = 0
    /// Another profile or account uses the app. Part of the identity of every page, so nothing
    /// the last one found, marked or was in the middle of stays on screen for the next.
    public private(set) var profileRevision = 0

    public private(set) var service: MediaService?
    /// Extra settings section of the self-build app (ADR 0007); the App Store app sets nothing.
    public var settingsExtension: (@MainActor () -> AnyView)?
    /// Runs when the app becomes active while connected to a server (not in the demo).
    public var onActive: (@MainActor () async -> Void)?
    private let store: CredentialStore
    private let makeService: @Sendable (StoredServer) -> MediaService
    private let makeDemo: @Sendable () -> MediaService
    /// Whether the paired server answers at an address (a quick look, a few seconds).
    /// Throws `APIError.loginWall` when a login portal answers there.
    private let answers: @Sendable (URL, String) async throws -> Bool
    /// The service talks to the server's address from outside instead of the home address.
    public private(set) var outside = false
    /// Counts address switches, so calls that failed together switch only once.
    private var addressRevision = 0

    public init(
        store: CredentialStore,
        makeService: @escaping @Sendable (StoredServer) -> MediaService = { LiveMediaService(server: $0) },
        makeDemo: @escaping @Sendable () -> MediaService = { DemoService() },
        answers: @escaping @Sendable (URL, String) async throws -> Bool = { try await Pairing.answers(at: $0, serverId: $1) },
        offlineFolder: URL? = nil
    ) {
        #if !os(tvOS)
        downloads = DownloadManager(folder: offlineFolder)
        #endif
        annotationStore = AnnotationStore(folder: (offlineFolder ?? URL.applicationSupportDirectory).appending(path: "symmedia-annotations", directoryHint: .isDirectory))
        bookCache = offlineFolder?.appending(path: "symmedia-books", directoryHint: .isDirectory)
            ?? URL.cachesDirectory.appending(path: "symmedia-books", directoryHint: .isDirectory)
        self.store = store
        self.makeService = makeService
        self.makeDemo = makeDemo
        self.answers = answers
        #if !os(tvOS)
        downloads.endPlaybackSlot = { [weak self] playback in
            _ = try? await self?.service?.stopPlayback(playback)
        }
        audiobook.localFile = { [weak self] fileId in self?.downloads.localURL(fileId: fileId) }
        #endif
        Task { [weak self] in
            let store = await Self.isAppStoreBuild()
            self?.appStoreBuild = store
        }
        audiobook.loadReading = { [weak self] titleId in try await self?.readingState(titleId: titleId) }
        audiobook.storeReading = { [weak self] titleId, fileId, locator, chapter, fraction, finished in
            await self?.saveReading(titleId: titleId, fileId: fileId, format: .audiobook, locator: locator,
                                    chapter: chapter, fraction: fraction, finished: finished) ?? false
        }
    }

    /// Destinations in sidebar/tab order (D95): Home, the profile's visible media areas in their
    /// chosen order, Activity, and on macOS Downloads (iPhone and iPad open Downloads from Activity
    /// so the tab bar stays within six tabs).
    public var destinations: [Destination] {
        var list: [Destination] = [.home]
        list.append(contentsOf: mediaShelves.map(Destination.forShelf))
        list.append(.activity)
        #if os(macOS)
        if !isDemo { list.append(.downloads) }
        #endif
        return list
    }

    /// Visible media areas of the active profile on this device in their saved order (D61, D68, D95).
    public var mediaShelves: [HomeShelf] {
        HomeShelf.shown(mediaKinds: me?.mediaKinds, order: areaPrefs.order, hidden: areaPrefs.hidden)
    }

    /// Whether the active profile may request new titles in `shelf` (D63, D66: never in a child profile).
    public func canRequest(shelf: HomeShelf?) -> Bool {
        guard profiles?.active?.isChild != true else { return false }
        guard let shelf else { return canRequest || canRequestBooks }
        switch shelf {
        case .movies: return me?.permissions.has(.requestMovie) == true
        case .series: return me?.permissions.has(.requestSeries) == true
        case .books: return canRequestBooks
        }
    }

    /// Whether pages show this book format: the books area is visible and this device can open
    /// it (no e-books on the Apple TV, D107).
    func shows(_ format: BookFormat) -> Bool {
        mediaShelves.contains(.books) && HomeShelf.books.contains(format)
    }

    /// Format filter of the books area, remembered per profile on this device (D107). The Apple
    /// TV has no reader and always asks for audiobooks.
    var bookFormat: BookFormat? {
        get { HomeShelf.deviceReads ? areaPrefs.bookFormat : .audiobook }
        set {
            var prefs = areaPrefs
            prefs.bookFormat = newValue
            setAreaPreferences(prefs, profile: profiles?.activeProfileId)
        }
    }

    func areaPreferences(profile: Int?) -> AreaPreferences {
        AreaPreferences.load(defaults, key: AreaPreferences.key(server: server?.serverId ?? "demo", profile: profile))
    }

    func setAreaPreferences(_ prefs: AreaPreferences, profile: Int?) {
        prefs.save(defaults, key: AreaPreferences.key(server: server?.serverId ?? "demo", profile: profile))
        if profile == profiles?.activeProfileId { applyAreas() }
    }

    /// Reloads the active profile's media area preferences; falls back to Home if the current
    /// destination was hidden.
    private func applyAreas() {
        areaPrefs = areaPreferences(profile: profiles?.activeProfileId)
        if !destinations.contains(destination) { destination = .home }
    }

    public var canRequest: Bool { me?.permissions.canRequest ?? false }

    /// "Watch Now" (D108) stays out of the App Store build (D34, Guideline 5.2.3) and of builds for
    /// external testers, which Apple reviews (D142): internal TestFlight, Xcode and self-built apps
    /// offer it. Hidden until the check has run.
    public private(set) var appStoreBuild = true
    public var canWatchNow: Bool { !isDemo && !appStoreBuild && me?.watchNow == true }
    /// The same for a single episode.
    public var canWatchEpisodesNow: Bool { !isDemo && !appStoreBuild && me?.watchNowEpisodes == true }

    /// The server sorts and filters searches (#58, #60); older ones ignore the parameters.
    public var hasSearchFilters: Bool { me?.searchFilters == true }

    /// The server marks episodes and films as watched and takes entries out of Continue.
    public var canMarkWatched: Bool { me?.watchedMarks == true }

    /// Marks for the active profile from a long press; the pages load again to show them.
    public func setWatched(fileId: Int, _ watched: Bool) async {
        await change { try await $0.setWatched(fileId: fileId, watched) }
    }

    public func hideContinue(fileId: Int) async {
        await change { try await $0.hideContinue(fileId: fileId) }
    }

    private func change(_ operation: @Sendable (MediaService) async throws -> Void) async {
        do {
            try await call(operation)
            reload()
        } catch {
            notice = message(for: error)
        }
    }

    /// Built with STORE_RULES=YES (`testflight.sh extern`): behaves like the App Store build anywhere.
    static func hasStoreRules(_ info: [String: Any]?) -> Bool {
        info?["SymmediaStoreRules"] as? String == "YES"
    }

    /// Installed from the App Store itself, not TestFlight, Xcode or a self-built copy, or built with
    /// its rules.
    static func isAppStoreBuild() async -> Bool {
        if hasStoreRules(Bundle.main.infoDictionary) { return true }
        #if DEBUG
        return false
        #else
        guard let result = try? await AppTransaction.shared else { return false }
        switch result {
        case let .verified(transaction), let .unverified(transaction, _):
            return transaction.environment == .production
        }
        #endif
    }
    public var canRequestBooks: Bool { me?.permissions.canRequestBooks ?? false }

    /// Pages of the server's web interface the app links to.
    public enum WebPage: Sendable {
        /// Accounts with the right to manage them, else the server settings.
        case manage
        case libraries
        /// Outside services and the TMDB key (D103).
        case services
        /// Download ways and shadow mode (TestFlight feedback AOkjUBttLV6l1Jr8KGlAmLI).
        case acquisition
        /// Requests to approve or decline (D120).
        case requests
    }

    /// Address of a web page for accounts with its management right; `nil` in the demo and for
    /// everyone else. The app links to management, it never manages (D34, D92).
    public func webURL(_ page: WebPage) -> URL? {
        guard !isDemo, let server, let permissions = me?.permissions else { return nil }
        let path: String? = switch page {
        case .manage:
            permissions.has(.usersManage) ? "manage/accounts" : permissions.has(.serverManage) ? "manage/server" : nil
        case .libraries:
            permissions.has(.libraryEdit) ? "manage/libraries" : nil
        case .services:
            permissions.has(.serverManage) ? "manage/services" : nil
        case .acquisition:
            permissions.has(.acquisitionManage) ? "manage/acquisition" : nil
        case .requests:
            permissions.has(.approve) ? "requests" : nil
        }
        return path.map { server.url.appending(path: $0) }
    }

    /// Audio languages of the active profile, first wins (R12).
    public var preferredLanguages: [String] { profiles?.active?.languages ?? [] }

    /// Scene became active or the app just connected: lets the self-build app fetch (M4 phase 6).
    public func becameActive() async {
        guard phase == .connected, !isDemo else { return }
        await checkAddress()
        // The server may have solved or found a problem in the meantime (#65).
        if me?.permissions.has(.serverManage) == true { await loadServiceProblems() }
        await loadOpenRequests()
        guard let onActive else { return }
        await onActive()
    }

    /// Outside services that need a look (D103). Without an answer the last known state stays.
    private func loadServiceProblems() async {
        guard let states = try? await call({ try await $0.services() }) else { return }
        serviceProblems = states.filter(\.attention)
    }

    /// Requests that wait for a decision, for those who may decide. Without an answer the last
    /// known number stays.
    private func loadOpenRequests() async {
        guard !isDemo, me?.permissions.has(.approve) == true else {
            openRequests = 0
            return
        }
        if let open = try? await call({ try await $0.openRequests() }) { openRequests = open.count }
    }

    /// A wish was sent: the moment to ask whether to tell when it comes (D122).
    func wished() {
        #if os(iOS)
        guard !isDemo else { return }
        Task { await ArrivalNotices.shared.ask() }
        #endif
    }

    /// Home listed the wishes that came.
    func sawArrivals(_ arrivals: [Arrival]) {
        #if os(iOS)
        guard !isDemo, let server else { return }
        ArrivalNotices.shared.seen(arrivals, on: server)
        #endif
    }

    // MARK: Home and outside

    /// The address in use does not answer (left home, or came back): the other one, if this
    /// server answers there (TestFlight feedback ACbb8gJiwCMy25csOhk49QA).
    private func checkAddress() async {
        guard let server, server.remoteURL != nil else { return }
        let revision = addressRevision
        let current = outside ? server.remoteURL ?? server.url : server.url
        if (try? await answers(current, server.serverId)) == true { return }
        _ = try? await switchAddress(after: revision)
    }

    /// Moves the service to the other address when the server answers there. True when calls
    /// should try again: switched now, or already switched by a call that failed alongside.
    /// Throws when a login portal answers at the other address, so the person learns why.
    private func switchAddress(after revision: Int) async throws -> Bool {
        if revision != addressRevision { return true }
        guard !isDemo, let server, let remote = server.remoteURL else { return false }
        let target = outside ? server.url : remote
        guard try await answers(target, server.serverId) else { return false }
        if revision != addressRevision { return true }
        outside.toggle()
        addressRevision += 1
        service = makeService(outside ? server.reached(at: remote) : server)
        return true
    }

    /// Keeps the address from outside that the server names now (none while remote access is off).
    private func learnAddress(from me: Me) {
        guard !isDemo, var server, server.remoteURL != me.remoteUrl else { return }
        server.remoteURL = me.remoteUrl
        self.server = server
        try? store.save(server)
        // Learned from outside: follow a changed address, or go home when there is none now.
        if outside {
            outside = me.remoteUrl != nil
            addressRevision += 1
            service = makeService(me.remoteUrl.map(server.reached(at:)) ?? server)
        }
    }

    public func start() async {
        guard phase == .starting else { return }
        #if DEBUG
        // UI tests use the offline demo without reading or deleting an existing pairing.
        if ProcessInfo.processInfo.arguments.contains("--ui-test-demo") {
            phase = .disconnected
            return
        }
        #endif
        #if !os(tvOS)
        await downloads.activate()
        #endif
        guard let stored = try? store.load() else {
            phase = .disconnected
            return
        }
        otherAccounts = ((try? store.loadOthers()) ?? []).map { OtherAccount(stored: $0) }
        connect(stored)
        // Away from home the first call would wait for the home address to time out.
        await checkAddress()
        await refreshAccount()
        consumePendingWatchLink()
    }

    /// Opens a cold-launched `symmedia://watch` link once the saved server connection is ready.
    private func consumePendingWatchLink() {
        guard phase == .connected, case let .watch(targetServer, sid, code, guest) = pendingLink else { return }
        pendingLink = nil
        if server?.url.host()?.lowercased() == targetServer.host()?.lowercased() {
            joinWatchSessionId = sid
            joinWatchCode = code
            joinWatchAsGuest = guest
            showingJoinWatch = true
        } else {
            notice = L("This watch session belongs to another server. Connect to that server to join.")
        }
    }

    /// After pairing or accepting an invitation.
    public func didPair(_ stored: StoredServer) async {
        notice = nil
        pairedJustNow = true
        do {
            try store.save(stored)
        } catch {
            notice = L("The device token could not be stored in the Keychain. You will have to connect again next time.")
        }
        connect(stored)
        pendingLink = nil
        // Not tied to the caller: the connect screen that called goes away right now, and with
        // it a view task; the first load (profiles, "Who's watching?") must finish anyway.
        await Task { await self.refreshAccount() }.value
    }

    private func connect(_ stored: StoredServer) {
        server = stored
        outside = false
        addressRevision += 1
        service = makeService(stored)
        // Another account on the same device starts from its own state (D109).
        profileRevision += 1
        me = nil
        profiles = nil
        serviceProblems = []
        openRequests = 0
        watchingWith = []
        watchingWithOthers = []
        watchersChosen = false
        destination = .home
        openTitle = nil
        phase = .connected
    }

    /// "Try Without a Server": the workspace with the demo content; a pairing stays untouched.
    public func startDemo() async {
        guard phase == .disconnected else { return }
        notice = nil
        pendingLink = nil
        server = nil
        service = makeDemo()
        isDemo = true
        demoWatchers = []
        watchersChosen = false
        destination = .home
        openTitle = nil
        phase = .connected
        await refreshAccount()
    }

    /// Back to the connect screen; the demo leaves nothing behind.
    public func endDemo() {
        guard isDemo else { return }
        forget()
    }

    public func refreshAccount() async {
        // What was asked before the profile changed says nothing any more; the change loads it all.
        let revision = profileRevision
        let me: Me
        do {
            me = try await call { try await $0.me() }
        } catch {
            // Says why nothing loads; every other error shows where it happens (#35).
            if case APIError.loginWall = error { notice = message(for: error) }
            #if os(macOS)
            // No server, e.g. on a plane: the downloads still work, so they come first.
            if !reachable, !isDemo, destination == .home, openTitle == nil, !downloads.items.isEmpty {
                destination = .downloads
            }
            #elseif os(iOS)
            if !reachable, !isDemo, destination == .home, openTitle == nil, !downloads.items.isEmpty {
                destination = .activity
                showingDownloads = true
            }
            #endif
            return
        }
        guard revision == profileRevision else { return }
        if notice == Self.text(forCode: "login_wall") { notice = nil }
        let firstLoad = self.me == nil
        self.me = me
        learnAddress(from: me)
        let found = try? await call { try await $0.profiles() }
        guard revision == profileRevision else { return }
        profiles = found
        // Only the owner can fix a key, and only in the web; older servers answer 404.
        serviceProblems = !isDemo && me.permissions.has(.serverManage)
            ? ((try? await call { try await $0.services() }) ?? []).filter(\.attention)
            : []
        await loadOpenRequests()
        if firstLoad {
            areaPrefs = areaPreferences(profile: profiles?.activeProfileId)
            #if os(tvOS)
            // The TV is shared by the household: who watches is asked each start (M5, R14), with
            // the profiles of every account signed in here (D109).
            await refreshOtherAccounts()
            choosesProfile = allProfileCount > 1
            #else
            // A new device of an account with several profiles asks once who uses it (D110).
            if pairedJustNow, (profiles?.profiles.count ?? 0) > 1 { choosesProfile = true }
            #endif
            pairedJustNow = false
        }
        applyAreas()
        openShelfLink()
        guard revision == profileRevision else { return }
        #if !os(tvOS)
        if !isDemo, let service {
            downloads.use(server: server?.serverId)
            if let profiles { downloads.profileId = profiles.activeProfileId }
            // What was watched, read and heard offline reaches the server now.
            await downloads.sync(service: service)
        }
        #endif
        await syncPendingAnnotations()
    }

    /// Progress of a film or episode played from a download: to the server, and kept on the
    /// device so it survives without one.
    public func reportWatch(fileId: Int, position: Double, duration: Double?, profileIds: [Int] = []) async {
        let ids = profileIds.isEmpty ? nil : profileIds
        let at = Date()
        await sending { [self] in
            let synced = (try? await call { try await $0.saveProgress(fileId: fileId, position: position, duration: duration, profileIds: ids) }) != nil
            #if !os(tvOS)
            downloads.record(watch: fileId, position: position, duration: duration, synced: synced, profileIds: ids, at: at)
            #endif
            return synced
        }
    }

    /// Reading or listening position: to the server, and on the device, so nothing is lost while
    /// the server is away. True when it is stored somewhere.
    @discardableResult
    public func saveReading(titleId: Int, fileId: Int, format: BookFormat, locator: ReadingLocator, chapter: Int?,
                            fraction: Double, finished: Bool) async -> Bool {
        let at = Date()
        return await sending { [self] in
            let synced = (try? await call {
                try await $0.saveReading(titleId: titleId, fileId: fileId, locator: locator, chapter: chapter, fraction: fraction, finished: finished)
            }) != nil
            #if !os(tvOS)
            downloads.record(reading: OfflineReading(profileId: downloads.profileId, titleId: titleId, fileId: fileId, format: format, locator: locator,
                                                     chapter: chapter, fraction: fraction, finished: finished, at: at, synced: synced))
            return true
            #else
            return synced
            #endif
        }
    }

    /// Places on their way to the server. It files them under the profile in use when they arrive,
    /// so `leavingProfile` waits for them.
    @ObservationIgnored private var places: [UUID: Task<Bool, Never>] = [:]

    @discardableResult
    private func sending(_ place: @escaping @MainActor () async -> Bool) async -> Bool {
        let (id, task) = (UUID(), Task { await place() })
        places[id] = task
        defer { places[id] = nil }
        return await task.value
    }

    /// Where reading and listening stand: the server's state with newer positions from this
    /// device, or the device's alone without the server. Throws when nobody knows: starting over
    /// would soon be the place everywhere.
    public func readingState(titleId: Int) async throws -> Reading? {
        #if !os(tvOS)
        do {
            return downloads.reading(titleId: titleId, server: try await call { try await $0.reading(titleId: titleId) })
        } catch {
            guard let own = downloads.reading(titleId: titleId, server: nil) else { throw error }
            return own
        }
        #else
        return try await call { try await $0.reading(titleId: titleId) }
        #endif
    }

    public func reload() {
        reloadToken += 1
        Task { await refreshAccount() }
    }

    /// The page below is back as it was left; what was marked, wished or removed above it shows
    /// there once it has loaded again.
    private func uncovered() { reloadToken += 1 }

    /// Pull to refresh on iPhone and iPad: the pages load again (their tasks follow
    /// `reloadToken`), the spinner stays until account, profiles and service notices are back.
    public func refresh() async {
        reloadToken += 1
        await refreshAccount()
    }

    /// Runs a server call. A revoked device ends the pairing; a transport error marks the server
    /// unreachable until the next call succeeds.
    public func call<T: Sendable>(_ operation: @Sendable (MediaService) async throws -> T) async throws -> T {
        guard let service else { throw APIError.transport("not connected") }
        let revision = addressRevision
        do {
            return try await attempt(operation, on: service)
        } catch let error as APIError {
            // Left home or came back: once more at the server's other address.
            guard error.isUnreachable, try await switchAddress(after: revision), let moved = self.service else { throw error }
            return try await attempt(operation, on: moved)
        }
    }

    private func attempt<T: Sendable>(_ operation: @Sendable (MediaService) async throws -> T,
                                      on service: MediaService) async throws -> T {
        do {
            let value = try await operation(service)
            reachable = true
            return value
        } catch let error as APIError {
            if error.isSignedOut {
                forget()
                notice = L("This device was signed out on the server. Connect again to keep watching.")
            } else if error.isUnreachable {
                reachable = false
                waitForServer()
            } else {
                reachable = true
            }
            throw error
        }
    }

    /// The first pause before the app asks whether the server is back; tests shorten it.
    @ObservationIgnored var retryPause: Duration = .seconds(5)
    @ObservationIgnored private var waiting: Task<Void, Never>?
    @ObservationIgnored private var lastReturn: ContinuousClock.Instant?

    /// Asks now and then until the server answers again, then loads the pages: whoever looks at
    /// them has to do nothing. One request that fails time and again while the others get through
    /// reloads them once a minute at most.
    private func waitForServer() {
        guard waiting == nil, !isDemo else { return }
        let longest = Duration.seconds(60)
        var pause = lastReturn.map { $0.duration(to: .now) < longest } == true ? longest : retryPause
        waiting = Task { [weak self] in
            while (try? await Task.sleep(for: pause)) != nil, let self, phase == .connected {
                if !reachable { _ = try? await call { try await $0.me() } }
                if reachable {
                    lastReturn = .now
                    reload()
                    break
                }
                pause = min(pause * 2, longest)
            }
            self?.waiting = nil
        }
    }

    public func switchProfile(_ profile: Profile, pin: String?, password: String?) async throws {
        try await leavingProfile {
            try await call { try await $0.switchProfile(id: profile.id, pin: pin, password: password) }
            profileRevision += 1
            #if !os(tvOS)
            if !isDemo { downloads.profileId = profile.id }
            #endif
        }
        watchingWith = []
        watchingWithOthers = []
        reloadToken += 1
        await refreshAccount()
    }

    /// A player or reader window of the Mac. It stays open next to the settings, where the
    /// profile changes.
    struct OpenWindow {
        var save: @MainActor () async -> Void
        var setSaving: @MainActor (Bool) -> Void
        var close: @MainActor () -> Void
    }

    @ObservationIgnored var openWindows: [UUID: OpenWindow] = [:]

    /// The server files a position under the profile in use when it arrives. What is open saves
    /// before `change` therefore, never during or after it, and closes once it is done; what is
    /// under way arrives first.
    private func leavingProfile(_ change: @MainActor () async throws -> Void) async rethrows {
        await audiobook.save()
        for window in openWindows.values { await window.save() }
        setSaving(false)
        for place in places.values { _ = await place.value }
        #if !os(tvOS)
        await downloads.hold()
        defer { downloads.release() }
        #endif
        do {
            try await change()
        } catch {
            setSaving(true)
            throw error
        }
        audiobook.close()
        for window in openWindows.values { window.close() }
    }

    private func setSaving(_ on: Bool) {
        audiobook.savesPosition = on
        for window in openWindows.values { window.setSaving(on) }
    }

    /// Signs the device out on the server (best effort) and forgets the pairing.
    public func signOut() async {
        if !isDemo { await leavingProfile { _ = try? await call { try await $0.signOut() } } }
        forget()
    }

    /// Deletes the own account (R54); the device goes with it. In the demo this ends the demo.
    public func deleteAccount() async throws {
        if !isDemo { try await call { try await $0.deleteAccount() } }
        forget()
    }

    /// Callers that explain the sign-out set `notice` after this.
    private func forget() {
        audiobook.close()
        reading = nil
        showsAudiobook = false
        notice = nil
        // The demo never touched the Keychain.
        if !isDemo { try? store.clear() }
        #if !os(tvOS)
        // Downloads belong to this pairing; a signed-out or revoked device keeps none.
        if !isDemo { downloads.removeAll() }
        #endif
        // So do annotations kept for the sync and the cache of opened books (D91).
        if !isDemo {
            annotationStore.removeAll()
            try? FileManager.default.removeItem(at: bookCache)
        }
        importing = nil
        #if os(tvOS)
        TopShelfPublisher.clear()
        #endif
        shelfLink = nil
        let wasDemo = isDemo
        isDemo = false
        server = nil
        service = nil
        me = nil
        profiles = nil
        watchingWith = []
        watchingWithOthers = []
        choosesProfile = false
        openTitle = nil
        reachable = true
        phase = .disconnected
        // Another account on this Apple TV takes over; who watches is asked again (D109).
        if !wasDemo, !otherAccounts.isEmpty {
            let next = otherAccounts.removeFirst()
            try? store.saveOthers(otherAccounts.map(\.stored))
            try? store.save(next.stored)
            connect(next.stored)
            Task { await refreshAccount() }
        }
    }

    /// `symmedia://pair` and `symmedia://invite` from the web (D74), `symmedia://play` and
    /// `symmedia://title` from the Top Shelf.
    public func handle(url: URL) {
        // An EPUB or PDF opened from Finder, Files or Mail (D91).
        if url.isFileURL {
            importBook(url: url)
            return
        }
        if let link = TopShelfLink(url: url) {
            shelfLink = link
            openShelfLink()
            return
        }
        guard let link = AppLink(url: url) else {
            notice = L("This link cannot be opened. Ask for a new one in the web interface.")
            return
        }
        // A link means a real server: the demo gives way.
        if isDemo { forget() }
        if phase == .connected {
            switch link {
            case .pair:
                notice = forDevice(mac: L("This Mac is already connected. Sign out in Settings to connect to another server."), other: L("This device is already connected. Sign out in Settings to connect to another server."))
                return
            case .invite:
                // The invitation sheet lives on the connect screen; it opens after the sign-out.
                notice = forDevice(mac: L("This Mac is connected with another account. Sign out in Settings to accept the invitation."), other: L("This device is connected with another account. Sign out in Settings to accept the invitation."))
            case let .watch(targetServer, sid, code, guest):
                if server?.url.host()?.lowercased() == targetServer.host()?.lowercased() {
                    joinWatchSessionId = sid
                    joinWatchCode = code
                    joinWatchAsGuest = guest
                    showingJoinWatch = true
                    return
                }
                notice = L("This watch session belongs to another server. Connect to that server to join.")
                return
            }
        }
        pendingLink = link
    }

    /// Opens the picked Top Shelf item once there is a signed-in profile to play it with.
    private func openShelfLink() {
        guard let link = shelfLink, phase == .connected, !isDemo, me != nil, !choosesProfile else { return }
        shelfLink = nil
        switch link {
        case let .play(titleId, fileId):
            playing = PlayRequest(titleId: titleId, fileId: fileId, profileIds: watchingProfileIds)
        case let .title(id):
            // iPhone and iPad open it over the area in use (D122): SwiftUI ends the load of a page
            // that comes together with a change of the tab, and never starts it again.
            #if os(tvOS)
            destination = .home
            #endif
            openTitle = id
        }
    }

    /// A sentence for the person for an error from a server call (COPY-5).
    public func message(for error: Error) -> String {
        guard let api = error as? APIError else { return L("Something went wrong. Try again.") }
        switch api {
        case .transport:
            return forDevice(mac: L("The server cannot be reached. Check that it is running and that this Mac is in the same network."), other: L("The server cannot be reached. Check that it is running and that this device is in the same network."))
        case let .server(_, code, _):
            return Self.text(forCode: code)
        case .loginWall:
            return Self.text(forCode: "login_wall")
        case .decoding, .invalidURL:
            return L("The server sent an answer this app does not understand. Update the app or the server.")
        }
    }

    public static func text(forCode code: String) -> String {
        switch code {
        case "unauthenticated": L("This device is no longer signed in.")
        case "login_wall": L("A login portal answers in front of the server. The app needs a way without the portal, for example your own HTTPS proxy or Tailscale.")
        case "forbidden": L("Your account is not allowed to do this. Ask the server owner.")
        case "device_not_allowed": L("This is managed in the web interface, not in the app.")
        case "remote_not_allowed": L("Your account may only use this server at home. Ask the server owner.")
        case "not_found": L("This title is no longer on the server, or this profile may not see it.")
        case "stream_limit_reached": L("Your account is already playing as many streams as it may. Stop one first.")
        case "transcode_capacity": L("The server is converting as many streams as it can. Try again in a moment.")
        case "unsupported_media", "file_unreadable", "segment_failed": forDevice(mac: L("This file cannot be played on this Mac."), other: L("This file cannot be played on this device."))
        case "request_quota_reached": L("You have used all your requests for now.")
        case "already_requested", "already_wanted": L("This title was already requested.")
        case "already_present": L("This title is already in the library.")
        case "no_space": L("The server has no space left. Ask the server owner to make room.")
        case "too_many_attempts": L("Too many wrong codes. Wait five minutes and create a new code in the web interface.")
        case "pairing_code_invalid": L("The code is wrong, used or expired. Create a new one in the web interface.")
        case "second_factor_required": L("Enter the code from your authenticator app.")
        case "playback_failed": L("The video could not be played. Try again; if it keeps failing, tell the server owner.")
        default: L("The server refused this. Try again later.")
        }
    }
}
