import Foundation

// Answers of the server's API v1 (docs/04a-daten-und-vertraege.md section 2), decoded with
// snake_case keys. Fields the app does not use are left out; unknown fields are ignored so a
// newer server stays readable.

public struct Discovery: Codable, Sendable, Hashable {
    public var name: String
    public var version: String
    public var serverId: String
    /// True once the server has an owner and accepts pairing.
    public var pairing: Bool
    public var api: [String]
}

public struct Device: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var name: String
    public var platform: String
    public var createdAt: Int
    public var lastSeenAt: Int
}

public struct PairResult: Codable, Sendable {
    public var token: String
    public var device: Device
    public var serverId: String
    public var me: Me
}

public struct AccountInfo: Codable, Sendable, Hashable {
    public var id: Int
    public var name: String
    /// `owner`, `household` or `guest`.
    public var kind: String
}

public struct Quota: Codable, Sendable, Hashable {
    public var kind: String
    public var count: Int
    public var periodDays: Int
}

/// Rights the server grants this account and profile (ADR 0011); the app only hides what is not
/// allowed, the server decides.
public struct Permissions: Codable, Sendable, Hashable {
    public var rights: [String]
    public var maxAge: Int?
    public var streamsMax: Int?
    public var quotas: [Quota]

    public func has(_ right: Right) -> Bool { rights.contains(right.rawValue) }

    /// Wishes need the right for movies or series (D63).
    public var canRequest: Bool { has(.requestMovie) || has(.requestSeries) }
    /// Book wishes (E-Book or audiobook of a work, Stufe 2 phase 6).
    public var canRequestBooks: Bool { has(.requestBook) }
    /// Removing media from the disk needs the same right as the cleanup rules in the web;
    /// `false` when a server does not send it.
    public var canDelete: Bool { has(.libraryDelete) }
}

public enum Right: String, Sendable, CaseIterable {
    case play
    case playTranscode = "play.transcode"
    case discover
    case requestMovie = "request.movie"
    case requestSeries = "request.series"
    case requestBook = "request.book"
    case libraryDelete = "library.delete"
    case remote
    /// Own profiles, also child profiles; the app can add them (D110).
    case profilesManage = "profiles.manage"
    /// Management rights: the app only links to their pages in the web interface (D34, D92).
    case libraryEdit = "library.edit"
    case usersManage = "users.manage"
    case serverManage = "server.manage"
    case acquisitionManage = "acquisition.manage"
    /// Deciding about other people's requests; the app says that some wait (D120).
    case approve
}

public struct Me: Codable, Sendable, Hashable {
    public var account: AccountInfo
    public var profileId: Int?
    public var permissions: Permissions
    /// Kinds of the libraries this account may see (`movie`, `series`, `book`, `audiobook`);
    /// only `GET /api/v1/me` sends them, older servers never (then: films and series, D61).
    public var mediaKinds: [String]? = nil
    /// The server's address from outside the home network, while remote access is on; older
    /// servers never send it.
    public var remoteUrl: URL? = nil
    /// The server can play a film right away for this account ("Watch Now", D108); older
    /// servers never send it.
    public var watchNow: Bool? = nil
    /// The same for a single episode; older servers know only films.
    public var watchNowEpisodes: Bool? = nil
    /// The searches take sort orders and filters (#58, #60); older servers never send it and
    /// would ignore them.
    public var searchFilters: Bool? = nil
    /// Episodes and films can be marked as watched or unwatched and entries leave Continue;
    /// older servers never send it.
    public var watchedMarks: Bool? = nil

    /// The owner cannot delete the own account (R54).
    public var canDeleteAccount: Bool { account.kind != "owner" }
}

public struct Profile: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var name: String
    public var isChild: Bool
    public var maxAge: Int?
    public var hasPin: Bool
    /// Preferred audio languages, ISO 639-2 (`ger`, `eng`), first wins (R12).
    public var languages: [String]
    /// Whether the other profiles of this server see what this one watched and rated (#1, D101).
    /// Older servers send none; then the app shows no such setting.
    public var shareViews: Bool? = nil
}

public struct ProfileList: Codable, Sendable, Hashable {
    public var activeProfileId: Int?
    public var profiles: [Profile]

    public var active: Profile? { profiles.first { $0.id == activeProfileId } }

    /// What switching to `target` needs, by the server's rule (D22, R14): leaving a child
    /// profile takes the target's PIN, or the account password when it has none.
    public func unlock(for target: Profile) -> ProfileUnlock {
        guard active?.isChild == true, !target.isChild else { return .none }
        return target.hasPin ? .pin : .password
    }
}

public enum ProfileUnlock: Sendable, Equatable {
    case none, pin, password
}

public enum TitleKind: String, Codable, Sendable, CaseIterable {
    case movie
    case series
    /// A work with the formats e-book and audiobook (Stufe 2, D64).
    case book
}

public struct TitleSummary: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var kind: TitleKind
    public var name: String
    public var originalName: String?
    public var year: Int?
    public var fileCount: Int
    /// Books: authors and the formats present (`ebook`, `audiobook`); older servers send none.
    public var authors: [String]? = nil
    public var formats: [String]? = nil
    /// Cover art as server paths (`/api/v1/titles/{id}/artwork/poster?v=…`); none without images.
    public var poster: String? = nil
    public var backdrop: String? = nil
    /// The title's logo with a transparent background (Kodi `clearlogo.png`), shown instead of the name.
    public var logo: String? = nil
    /// Width / height of the poster where the server knows it (square audiobook covers: 1).
    public var posterAspect: Double? = nil
    /// When the title came into the catalog (Unix seconds); older servers send none.
    public var addedAt: Int? = nil
    /// Review scores for the cover in lists, once the server has fetched the title's facts.
    public var scores: [Score]? = nil

    public func has(_ format: BookFormat) -> Bool { formats?.contains(format.rawValue) ?? false }
}

public struct Title: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var kind: TitleKind
    public var name: String
    public var originalName: String?
    public var year: Int?
    public var wikidataId: String?
    public var imdbId: String?
    public var tvmazeId: Int?
    public var fileCount: Int
    public var authors: [String]? = nil
    public var poster: String? = nil
    public var backdrop: String? = nil
    public var logo: String? = nil
    public var posterAspect: Double? = nil
    /// Short description for the title page (display only, ADR 0006); older servers send none.
    public var overview: String? = nil
}

/// A library the account may see; its kind decides which areas the app shows (D61).
public struct LibraryInfo: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var name: String
    /// `movie`, `series`, `book` or `audiobook`.
    public var kind: String
}

public struct Episode: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var season: Int
    public var number: Int
    public var name: String?
    public var airdate: String?
    /// TVmaze score, 0 to 10; none from older servers or for episodes with too few votes.
    public var score: Double? = nil
    /// The episode was fetched only to watch it (D108): the wish to keep or remove it.
    public var watchNowId: Int? = nil

    /// Whether it was shown by `day` (`2026-12-27`); one without a date counts as shown.
    public func aired(by day: String) -> Bool { airdate.map { $0 <= day } ?? true }
}

public struct MediaStream: Codable, Sendable, Hashable {
    public var index: Int
    /// `video`, `audio` or `subtitle`.
    public var kind: String
    public var codec: String
    public var language: String?
    public var channels: Int?
    public var width: Int?
    public var height: Int?
    public var `default`: Bool?

    /// A subtitle the player can show: text. Subtitles made of pictures (Blu-ray, DVD) are in
    /// the file, but no player of the app draws them.
    public var isTextSubtitle: Bool {
        kind == "subtitle" && ["subrip", "ass", "ssa", "webvtt", "mov_text", "text"].contains(codec)
    }
}

public struct MediaFile: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var episodeId: Int?
    public var container: String
    /// Missing for e-books (Stufe 2).
    public var duration: Double?
    /// Only for accounts that manage libraries.
    public var relPath: String?
    public var streams: [MediaStream]
    /// Intro and credits the server found (D96); none until it analysed the file, and none
    /// from older servers.
    public var markers: [MediaMarker]? = nil

    public var audioLanguages: [String] {
        streams.filter { $0.kind == "audio" }.compactMap(\.language)
    }

    /// The opening, for "Skip Intro".
    public var intro: MediaMarker? { markers?.first { $0.kind == MediaMarker.intro } }
    /// The credits; "Next Episode" appears from their start.
    public var credits: MediaMarker? { markers?.first { $0.kind == MediaMarker.credits } }
}

/// A stretch of a file in seconds (D96): the opening or the credits.
public struct MediaMarker: Codable, Sendable, Hashable {
    public static let intro = "intro"
    public static let credits = "credits"

    /// `intro` or `credits`.
    public var kind: String
    public var start: Double
    public var end: Double

    public init(kind: String, start: Double, end: Double) {
        self.kind = kind
        self.start = start
        self.end = end
    }
}

/// The episode after the playing one, which "Next Episode" plays (D96).
public struct NextEpisode: Codable, Sendable, Hashable {
    public var fileId: Int
    public var season: Int
    public var episode: Int

    public init(fileId: Int, season: Int, episode: Int) {
        self.fileId = fileId
        self.season = season
        self.episode = episode
    }
}

public struct WatchProgress: Codable, Sendable, Hashable {
    public var fileId: Int
    public var position: Double
    public var duration: Double?
    public var watched: Bool
    public var updatedAt: Int
}

public struct TitleDetail: Codable, Sendable, Hashable {
    public var title: Title
    public var episodes: [Episode]
    public var files: [MediaFile]
    /// Books: the formats of the work with chapters (Stufe 2); empty for films and series.
    public var formats: [WorkFormat]? = nil
    public var progress: [WatchProgress]
    /// Age the title is rated for in the server's country (R14).
    public var age: Int?
    /// Whole stars 1 to 5 of the active profile (M4 phase 5, R16); older servers send none.
    public var stars: Int? = nil
    /// The exact rating, 0.5 to 5 in halves (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA);
    /// servers before half stars send none.
    public var rating: Double? = nil
    /// 0.5 where the server takes half stars; older servers send none and take whole ones only.
    public var starStep: Double? = nil
    /// The active profile's own words and stars per aspect (D129); older servers send none.
    public var review: Review? = nil
    public var onWatchlist: Bool? = nil
    /// The active profile marked it "seen elsewhere" (source `manual`).
    public var seenElsewhere: Bool? = nil
    /// When the active profile last saw it (Unix seconds) and from which sources (`local`,
    /// `manual`, a provider); unseen titles and older servers send none (TestFlight feedback
    /// AO_exM8RmSwZXl3K7kuTlt0).
    public var lastWatchedAt: Int? = nil
    public var watchedSources: [String]? = nil
    /// Books: formats still missing that this account may wish (D64).
    public var wishFormats: [FormatStatus]? = nil
    /// Genres, scores, cast, crew and trailer for the title page (open data from Wikidata);
    /// older servers and titles Wikidata knows nothing about send none.
    public var facts: TitleFacts? = nil
    /// What the other profiles of this server saw and rated, latest first (#1, D101). Absent
    /// when nobody shares, for guests and from older servers.
    public var household: [HouseholdView]? = nil
    /// The film was fetched only to watch it (D108): the wish to keep or remove it.
    public var watchNowId: Int? = nil
    /// Series: the file "Play" starts, where the active profile is in it. None when everything
    /// is watched and from older servers.
    public var upNext: Int? = nil

    public func progress(for file: MediaFile) -> WatchProgress? {
        progress.first { $0.fileId == file.id }
    }

    /// The profile's rating, exact where the server knows halves.
    public var myRating: Double? { rating ?? stars.map(Double.init) }

    /// A Discover hit as a detail without files, so its preview shows the facts like a title
    /// page (TestFlight feedback AFu-K1WS6sPFXbid5jze3LI).
    public static func preview(_ hit: DiscoverHit, facts: TitleFacts?) -> TitleDetail {
        let title = Title(id: 0, kind: hit.kind, name: hit.name, originalName: nil, year: hit.year, wikidataId: hit.wikidataId,
                          imdbId: nil, tvmazeId: hit.tvmazeId, fileCount: 0, authors: hit.authors, poster: hit.poster)
        return TitleDetail(title: title, episodes: [], files: [], progress: [], age: hit.age, facts: facts)
    }
}

/// What a profile thinks of a title beyond its stars (D129). Only the profile itself gets it.
public struct Review: Codable, Sendable, Hashable {
    public var note: String
    /// Stars from 0.5 to 5 in halves, by aspect (`story`).
    public var aspects: [String: Double]
    /// The aspects this title can get stars for, in the order to show them.
    public var offered: [String]

    public init(note: String = "", aspects: [String: Double] = [:], offered: [String]) {
        self.note = note
        self.aspects = aspects
        self.offered = offered
    }

    public var isEmpty: Bool { note.isEmpty && aspects.isEmpty }
}

/// Another profile of this server that saw or rated a title (#1, D101). The server sends only
/// profiles that share views, and guests see none of it at all.
public struct HouseholdView: Codable, Sendable, Hashable {
    public var profile: String
    /// The latest view, Unix seconds; none for a title that was only rated.
    public var watchedAt: Int?
    /// Stars from 0.5 to 5 in halves; none for a title that was only seen.
    public var rating: Double?
}

public struct ContinueItem: Codable, Sendable, Hashable, Identifiable {
    public var fileId: Int
    public var position: Double
    public var duration: Double?
    public var watched: Bool
    public var updatedAt: Int
    public var titleId: Int
    public var title: String
    public var kind: TitleKind
    public var season: Int?
    public var episode: Int?
    public var episodeName: String?
    public var poster: String? = nil
    public var backdrop: String? = nil
    /// The episode, so a long press can open the series at it; older servers send none.
    public var episodeId: Int? = nil
    /// The episode after a finished one: it starts from the beginning. Older servers send none.
    public var upNext: Bool? = nil

    public var id: Int { fileId }
    /// 0...1 when the duration is known; none for an episode not started yet.
    public var fraction: Double? {
        guard upNext != true, let duration, duration > 0 else { return nil }
        return min(max(position / duration, 0), 1)
    }
}

/// A title the account wished that is in the library now and that the active profile has not
/// started since (D120).
public struct Arrival: Codable, Sendable, Hashable {
    public var titleId: Int
    public var arrivedAt: Int

    public init(titleId: Int, arrivedAt: Int) {
        self.titleId = titleId
        self.arrivedAt = arrivedAt
    }
}

public struct AudioTrack: Codable, Sendable, Hashable {
    public var index: Int
    public var codec: String
    public var language: String?
    public var channels: Int?
    public var title: String?
}

/// The server's playback decision (ADR 0002): direct file or HLS, with reason and stream URL.
public struct PlaybackDecision: Codable, Sendable, Hashable {
    public var playback: String
    /// `direct`, `remux`, `audio_transcode` or `video_transcode`.
    public var mode: String
    public var reason: String
    /// Path on the server, already carrying the playback token.
    public var url: String
    public var duration: Double
    public var audioStream: Int?
    public var audioTracks: [AudioTrack]
    /// Saved progress of this profile for the file, when there is some.
    public var resume: WatchProgress?
    public var remote: Bool
    /// The following episode of the series the caller may play (D96); none for films, the
    /// last episode and older servers.
    public var next: NextEpisode? = nil
    /// The subtitle track that shows without being asked (R12); none in the usual case, when the
    /// profile understands the sound.
    public var subtitle: Int? = nil

    /// Where to start: the saved position, unless the file was watched to the end.
    public var resumePosition: Double? {
        guard let resume, !resume.watched, resume.position > 0 else { return nil }
        return resume.position
    }

    /// Language of the track the server put into the stream (ISO 639-2).
    public var audioLanguage: String? {
        audioTracks.first { $0.index == audioStream }?.language
    }
}

/// What a device can play (codec names as ffprobe reports them).
public struct DeviceCapabilities: Codable, Sendable, Hashable {
    public var containers: [String]
    public var video: [String]
    public var audio: [String]
    public var hls: Bool
    public var hdr: Bool
    /// Channels of decoded sound the output takes; none counts as stereo. With more than two the
    /// server sends surround sound without loss, otherwise as Dolby Digital Plus.
    public var pcmChannels: Int? = nil
    /// The subtitles the stream shall list (R12); none unless asked for, older servers ignore it.
    public var subtitles: SubtitleList? = nil

    public enum SubtitleList: String, Codable, Sendable, Hashable {
        /// Those in the profile's languages: a download stores every one of them.
        case own
        case all
    }

    public init(containers: [String], video: [String], audio: [String], hls: Bool, hdr: Bool) {
        self.containers = containers
        self.video = video
        self.audio = audio
        self.hls = hls
        self.hdr = hdr
    }
}

public struct DiscoverHit: Codable, Sendable, Hashable, Identifiable {
    public var kind: TitleKind
    public var name: String
    public var year: Int?
    public var wikidataId: String?
    public var tvmazeId: Int?
    /// What the server already knows: in the library, wished, requested.
    public var status: String?
    public var titleId: Int?
    /// Books: authors and the state per format; older servers send none.
    public var authors: [String]? = nil
    public var formats: [FormatStatus]? = nil
    /// Display only: the cover as a server path, review scores, the age rating in the server's
    /// country; older servers send none.
    public var poster: String? = nil
    public var scores: [Score]? = nil
    public var age: Int? = nil
    /// The active profile's own marks of a title the server knows, also one that is not in the
    /// library (#86): seen from any source, its stars, and the id to change them with. Sent only
    /// with a mark, and never by older servers.
    public var seen: Bool? = nil
    public var rating: Double? = nil
    public var knownTitleId: Int? = nil

    public var id: String { wikidataId ?? tvmazeId.map { "tvmaze:\($0)" } ?? "\(kind):\(name):\(year ?? 0)" }
}

/// What the title page shows besides the overview: the `facts` of `GET /api/v1/titles/{id}`.
/// Every list may be missing in the answer of an older or sparse server and then reads empty.
public struct TitleFacts: Codable, Sendable, Hashable {
    public var genres: [String]
    public var scores: [Score]
    public var cast: [CastMember]
    public var directors: [String]
    /// The directors with their Wikidata id; older servers send only `directors`.
    public var directedBy: [CastMember]
    /// Books: the authors with their Wikidata id (TestFlight feedback AAbw-386GYbnxD3rzScEylg);
    /// older servers send none.
    public var writtenBy: [CastMember]
    public var studios: [String]
    public var countries: [String]
    public var trailer: Trailer?
    /// How critics received the title, from its Wikipedia article; older servers send none.
    public var reception: Reception?

    public init(
        genres: [String] = [], scores: [Score] = [], cast: [CastMember] = [], directors: [String] = [],
        directedBy: [CastMember] = [], writtenBy: [CastMember] = [], studios: [String] = [], countries: [String] = [],
        trailer: Trailer? = nil, reception: Reception? = nil
    ) {
        self.reception = reception
        self.directedBy = directedBy
        self.writtenBy = writtenBy
        self.genres = genres
        self.scores = scores
        self.cast = cast
        self.directors = directors
        self.studios = studios
        self.countries = countries
        self.trailer = trailer
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        genres = try c.decodeIfPresent([String].self, forKey: .genres) ?? []
        scores = try c.decodeIfPresent([Score].self, forKey: .scores) ?? []
        cast = try c.decodeIfPresent([CastMember].self, forKey: .cast) ?? []
        directors = try c.decodeIfPresent([String].self, forKey: .directors) ?? []
        directedBy = try c.decodeIfPresent([CastMember].self, forKey: .directedBy) ?? []
        writtenBy = try c.decodeIfPresent([CastMember].self, forKey: .writtenBy) ?? []
        studios = try c.decodeIfPresent([String].self, forKey: .studios) ?? []
        countries = try c.decodeIfPresent([String].self, forKey: .countries) ?? []
        trailer = try c.decodeIfPresent(Trailer.self, forKey: .trailer)
        reception = try c.decodeIfPresent(Reception.self, forKey: .reception)
    }
}

/// A few sentences on how critics received a title (TestFlight feedback AAvoZyzW1eUtS8MLUigxqK0)
/// and the Wikipedia article they come from, which the page names and links (CC BY-SA).
public struct Reception: Codable, Sendable, Hashable {
    public var text: String
    public var url: URL
    /// The wiki's language code, `de` or `en`.
    public var language: String

    public init(text: String, url: URL, language: String) {
        self.text = text
        self.url = url
        self.language = language
    }
}

/// One person of the cast, in the order of the credits.
public struct CastMember: Codable, Sendable, Hashable {
    public var name: String
    /// The character, when the source says which one.
    public var role: String?
    /// The portrait as a server path (`/api/v1/people/Q123/photo`, fetch with `APIClient.data`);
    /// nil when there is no image.
    public var photo: String?
    /// The person's Wikidata id, for their titles; older servers and facts send none.
    public var qid: String?

    public init(name: String, role: String? = nil, photo: String? = nil, qid: String? = nil) {
        self.name = name
        self.role = role
        self.photo = photo
        self.qid = qid
    }
}

/// `GET /api/v1/people/{qid}/titles`: the person's name and their films and series, newest
/// first, marked like discover hits (in the library: `titleId`).
public struct PersonTitles: Codable, Sendable, Hashable {
    public var name: String
    public var results: [DiscoverHit]

    public init(name: String, results: [DiscoverHit]) {
        self.name = name
        self.results = results
    }
}

/// The trailer of a title: a YouTube video.
public struct Trailer: Codable, Sendable, Hashable {
    public var youtubeId: String
    public var url: URL

    public init(youtubeId: String, url: URL) {
        self.youtubeId = youtubeId
        self.url = url
    }

    /// A YouTube search for the trailer of a title whose open data names none (D102): name,
    /// year and "Trailer". `&`, `+`, `=` and `#` in a name are escaped, or the query would break.
    public static func searchURL(name: String, year: Int?) -> URL {
        let query = [name, year.map(String.init), "Trailer"].compactMap { $0 }.joined(separator: " ")
        var allowed = CharacterSet.urlQueryAllowed
        allowed.remove(charactersIn: "&+=#?")
        let encoded = query.addingPercentEncoding(withAllowedCharacters: allowed) ?? ""
        return URL(string: "https://www.youtube.com/results?search_query=\(encoded)")!
    }
}

/// A review score as the source writes it (`80%`, `73/100`, `8.7/10`).
public struct Score: Codable, Sendable, Hashable {
    /// `rotten_tomatoes`, `metacritic`, `imdb` or `tvmaze`.
    public var source: String
    public var value: String

    public init(source: String, value: String) {
        self.source = source
        self.value = value
    }
}

/// One outside service of the server with its last state (`GET /api/v1/services`, D103). The
/// app only shows the owner which ones need a look; keys are entered in the web.
public struct ServiceStatus: Codable, Sendable, Hashable, Identifiable {
    public var id: String
    public var name: String
    /// `ok`, `unknown`, `missing_key`, `rejected`, `unreachable`, `error` or `disabled`.
    public var state: String
    public var attention: Bool

    public init(id: String, name: String, state: String, attention: Bool) {
        self.id = id
        self.name = name
        self.state = state
        self.attention = attention
    }
}

/// The activity page: wish quotas with what is left, free space of the libraries.
public struct Activity: Codable, Sendable, Hashable {
    public var quotas: [QuotaLeft]
    public var storage: [LibrarySpace]

    public init(quotas: [QuotaLeft], storage: [LibrarySpace]) {
        self.quotas = quotas
        self.storage = storage
    }
}

public struct QuotaLeft: Codable, Sendable, Hashable {
    public var kind: TitleKind
    public var count: Int
    public var periodDays: Int
    public var used: Int
    /// When the next wish frees up, once the quota is used up.
    public var nextAt: Int?

    public init(kind: TitleKind, count: Int, periodDays: Int, used: Int, nextAt: Int?) {
        self.kind = kind
        self.count = count
        self.periodDays = periodDays
        self.used = used
        self.nextAt = nextAt
    }
}

public struct LibrarySpace: Codable, Sendable, Hashable {
    public var library: String
    public var kind: String
    public var freeBytes: Int64?
    public var totalBytes: Int64?
    /// File system the folder lives on; libraries on one volume share it.
    public var volume: UInt64?

    public init(library: String, kind: String, freeBytes: Int64?, totalBytes: Int64?, volume: UInt64? = nil) {
        self.library = library
        self.kind = kind
        self.freeBytes = freeBytes
        self.totalBytes = totalBytes
        self.volume = volume
    }
}

public struct SeriesEpisodeChoice: Codable, Sendable, Hashable, Identifiable {
    public var season: Int
    public var number: Int
    public var name: String?
    public var id: String { "\(season):\(number)" }

    public init(season: Int, number: Int, name: String?) {
        self.season = season
        self.number = number
        self.name = name
    }
}

public struct WishSeriesScope: Codable, Sendable, Hashable {
    public var season: Int
    public var episode: Int?
}

public struct WishTitle: Codable, Sendable, Hashable {
    public var kind: TitleKind
    public var name: String
    public var year: Int?
    public var wikidataId: String?
    public var tvmazeId: Int?
    public var imdbId: String?
    /// Books: the wished format and the authors.
    public var format: BookFormat? = nil
    public var authors: [String]? = nil
    public var scope: WishSeriesScope? = nil

    public init(
        kind: TitleKind, name: String, year: Int? = nil, wikidataId: String? = nil,
        tvmazeId: Int? = nil, imdbId: String? = nil, format: BookFormat? = nil,
        authors: [String]? = nil, scope: WishSeriesScope? = nil
    ) {
        self.kind = kind
        self.name = name
        self.year = year
        self.wikidataId = wikidataId
        self.tvmazeId = tvmazeId
        self.imdbId = imdbId
        self.format = format
        self.authors = authors
        self.scope = scope
    }
}

/// A format of a work and what blocks a wish for it (`present`, `wanted`, `requested`) or `nil`
/// when it can be wished (D64).
public struct FormatStatus: Codable, Sendable, Hashable {
    public var format: BookFormat
    public var status: String?

    public init(format: BookFormat, status: String?) {
        self.format = format
        self.status = status
    }
}

/// What "Watch Now" plays (D108).
public enum WatchNowTarget: Sendable, Hashable {
    case film(wikidataId: String)
    case episode(tvmazeId: Int, season: Int, number: Int)
}

/// Why the last search of a wish took nothing although it found the title (#94); `missing` names
/// the languages no release has (`ger`). Older servers send none.
public struct NothingFits: Codable, Sendable, Hashable {
    public var rule: String
    public var missing: [String]?

    public init(rule: String, missing: [String]? = nil) {
        self.rule = rule
        self.missing = missing
    }
}

/// Where a "Watch Now" film or episode stands (D108): `searching`, then `not_found` or
/// `loading`, then `ready` (with `fileId`) or `failed`; `gone` once removed. `kept` when it stays.
public struct WatchNowStatus: Codable, Sendable, Hashable {
    public var wantedId: Int
    public var state: String
    public var kept: Bool
    public var titleId: Int?
    public var fileId: Int?
    public var progress: Double?
    public var reason: String?
    public var nothingFits: NothingFits?

    public init(wantedId: Int, state: String, kept: Bool, titleId: Int? = nil, fileId: Int? = nil,
                progress: Double? = nil, reason: String? = nil, nothingFits: NothingFits? = nil) {
        self.wantedId = wantedId
        self.state = state
        self.kept = kept
        self.titleId = titleId
        self.fileId = fileId
        self.progress = progress
        self.reason = reason
        self.nothingFits = nothingFits
    }

    /// Nothing more will happen without the person.
    public var settled: Bool { ["ready", "failed", "not_found", "gone"].contains(state) }
}

/// A wish as a request (ADR 0003): proposed, executed (accepted), rejected or failed.
public struct WishRequest: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var state: String
    public var title: WishTitle
    public var note: String
    public var requestedBy: String?
    public var viaAgent: Bool
    public var createdAt: Int
    public var decidedBy: String?
    public var decidedAt: Int?
    /// After acceptance: `monitored`, `downloading`, `available`, `cancelled`; older servers
    /// send none.
    public var wantedState: String? = nil
    /// Download progress 0 to 1 while `downloading`.
    public var progress: Double? = nil
    public var downloadState: String? = nil
    public var etaSeconds: Int? = nil
    /// The catalog title once the wish is in the library; older servers send none.
    public var titleId: Int? = nil
    /// Made only to watch the film now (D108): it ends after a day unless kept; older servers
    /// send none.
    public var watchNow: Bool? = nil
    public var nothingFits: NothingFits? = nil
}

public struct AdminVisibility: Codable, Sendable, Hashable {
    public var activeSessions: Bool
    public var usageAmounts: Bool
    /// `only_with_your_consent` (R55).
    public var watchHistory: String
}

/// What an invitation grants, shown before accepting (R49, R55).
public struct InvitationInfo: Codable, Sendable, Hashable {
    public var kind: String
    public var expiresAt: Int
    public var permissions: Permissions
    public var adminVisibility: AdminVisibility
}

// MARK: - History, watchlist, tonight (M4 phase 5, R16, R17)

/// Where a title was seen: `local` (this library), `together` (guest session) or a provider such as `netflix`.
public enum HistorySource {
    public static let local = "local"
    /// Entered by hand: "seen elsewhere".
    public static let manual = "manual"
    /// Watched as a guest in another household's watch session (issue #79).
    public static let together = "together"
}

/// A title in the history of the active profile, once, with every source it was seen on.
public struct HistoryItem: Codable, Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var name: String
    public var kind: TitleKind
    public var year: Int?
    public var lastWatchedAt: Int
    public var views: Int
    public var sources: [String]
    public var stars: Int?
    /// Half stars where the server knows them (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA).
    public var rating: Double? = nil
    public var onWatchlist: Bool
    /// False for titles seen at a provider that are not in the own library.
    public var inLibrary: Bool
    /// Cover art as a server path; books name their formats. Older servers send neither.
    public var poster: String? = nil
    public var formats: [String]? = nil
    /// Host display label when watched as a guest (`together`, issue #79).
    public var hostLabel: String? = nil

    public var id: Int { titleId }
    public var myRating: Double? { rating ?? stars.map(Double.init) }
}

public struct WatchlistItem: Codable, Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var name: String
    public var kind: TitleKind
    public var year: Int?
    public var addedAt: Int
    public var stars: Int?
    /// Half stars where the server knows them (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA).
    public var rating: Double? = nil
    public var inLibrary: Bool
    /// Cover art as a server path; older servers send none.
    public var poster: String? = nil

    public var id: Int { titleId }
    public var myRating: Double? { rating ?? stars.map(Double.init) }
}

/// Why a title is suggested tonight or on a media page: `watchlist` (with profile names),
/// `stars` (average as `value`), `history` (with `genre` and `value`), `popular` (with `value`),
/// `new` or `unseen`.
public struct TonightReason: Codable, Sendable, Hashable {
    public var code: String
    public var profiles: [String]? = nil
    public var value: Double? = nil
    public var genre: String? = nil

    public init(code: String, profiles: [String]? = nil, value: Double? = nil, genre: String? = nil) {
        self.code = code
        self.profiles = profiles
        self.value = value
        self.genre = genre
    }
}

// MARK: - Media areas (D95, issue #76)

/// Audience filter of `GET /api/v1/areas/{key}`.
public enum AudienceFilter: String, Codable, Sendable, CaseIterable {
    case kids
    case family
}

/// Effective age limits the server applies for the audience chips.
public struct AreaAudience: Codable, Sendable, Hashable {
    public var kidsMaxAge: Int
    public var familyMaxAge: Int?

    public init(kidsMaxAge: Int = 6, familyMaxAge: Int? = nil) {
        self.kidsMaxAge = kidsMaxAge
        self.familyMaxAge = familyMaxAge
    }
}

/// One genre chip in a media area's filter bar.
public struct GenreCount: Codable, Sendable, Hashable, Identifiable {
    public var name: String
    public var count: Int
    public var id: String { name }

    public init(name: String, count: Int) {
        self.name = name
        self.count = count
    }
}

/// One entry in the "For You" or "Popular" row of a media area.
public struct AreaSuggestion: Codable, Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var name: String
    public var kind: TitleKind
    public var year: Int?
    public var poster: String? = nil
    public var posterAspect: Double? = nil
    public var reason: TonightReason

    public var id: Int { titleId }

    public init(
        titleId: Int, name: String, kind: TitleKind, year: Int? = nil,
        poster: String? = nil, posterAspect: Double? = nil, reason: TonightReason
    ) {
        self.titleId = titleId
        self.name = name
        self.kind = kind
        self.year = year
        self.poster = poster
        self.posterAspect = posterAspect
        self.reason = reason
    }
}

/// Answer of `GET /api/v1/areas/{key}`: genres, filtered titles, "For You" and "Popular".
public struct AreaPage: Codable, Sendable, Hashable {
    public var area: String
    public var audience: AreaAudience
    public var genres: [GenreCount]
    public var titles: [TitleSummary]
    public var forYou: [AreaSuggestion]
    public var popular: [AreaSuggestion]
    public var truncated: Bool

    public static func empty(_ area: String) -> AreaPage {
        AreaPage(area: area)
    }

    public init(
        area: String, audience: AreaAudience = AreaAudience(), genres: [GenreCount] = [],
        titles: [TitleSummary] = [], forYou: [AreaSuggestion] = [], popular: [AreaSuggestion] = [],
        truncated: Bool = false
    ) {
        self.area = area
        self.audience = audience
        self.genres = genres
        self.titles = titles
        self.forYou = forYou
        self.popular = popular
        self.truncated = truncated
    }
}

public struct TonightCandidate: Codable, Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var name: String
    public var kind: TitleKind
    public var year: Int?
    public var reasons: [TonightReason]
    /// Review scores for the corner of the cover; older servers send none.
    public var scores: [Score]? = nil
    public var poster: String? = nil
    public var backdrop: String? = nil

    public var id: Int { titleId }
}

public struct Tonight: Codable, Sendable, Hashable {
    /// Profiles the list is for (the active one when none was chosen).
    public var profiles: [Int]
    /// The strictest age limit of them.
    public var maxAge: Int?
    public var candidates: [TonightCandidate]
}

// MARK: - Watching together (issue #77)

public struct TogetherMember: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var name: String

    public init(id: Int, name: String) {
        self.id = id
        self.name = name
    }
}

public struct TogetherView: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var fileId: Int
    public var titleId: Int
    public var episodeId: Int?
    public var hostProfileId: Int?
    public var startedAt: Int
    public var endedAt: Int?
    public var source: String
    public var profiles: [TogetherMember]

    public init(
        id: Int, fileId: Int, titleId: Int, episodeId: Int? = nil, hostProfileId: Int? = nil,
        startedAt: Int, endedAt: Int? = nil, source: String = "device", profiles: [TogetherMember]
    ) {
        self.id = id
        self.fileId = fileId
        self.titleId = titleId
        self.episodeId = episodeId
        self.hostProfileId = hostProfileId
        self.startedAt = startedAt
        self.endedAt = endedAt
        self.source = source
        self.profiles = profiles
    }
}

// MARK: - Multi-device watch sessions (issues #78, #79)

public struct WatchSessionMember: Codable, Sendable, Hashable, Identifiable {
    public var profileId: Int
    public var name: String
    public var deviceId: Int
    public var deviceName: String?
    public var joinedAt: Int
    public var lastSeenAt: Int
    public var connected: Bool
    public var kind: String?
    public var anonymous: Bool?

    public var id: String { "\(profileId)-\(deviceId)" }

    public init(
        profileId: Int, name: String, deviceId: Int = 0, deviceName: String? = nil,
        joinedAt: Int = 0, lastSeenAt: Int = 0, connected: Bool = true,
        kind: String? = nil, anonymous: Bool? = nil
    ) {
        self.profileId = profileId
        self.name = name
        self.deviceId = deviceId
        self.deviceName = deviceName
        self.joinedAt = joinedAt
        self.lastSeenAt = lastSeenAt
        self.connected = connected
        self.kind = kind
        self.anonymous = anonymous
    }
}

public struct WatchSession: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var fileId: Int
    public var titleId: Int
    public var episodeId: Int?
    public var hostProfileId: Int
    public var state: String
    public var position: Double
    public var duration: Double?
    public var playing: Bool
    public var updatedAt: Int
    /// Server clock when the snapshot was built so clients extrapolate playing position without skew.
    public var serverNow: Int? = nil
    public var expiresAt: Int
    public var members: [WatchSessionMember]

    public init(
        id: Int, fileId: Int, titleId: Int, episodeId: Int? = nil, hostProfileId: Int,
        state: String, position: Double, duration: Double? = nil, playing: Bool,
        updatedAt: Int, serverNow: Int? = nil, expiresAt: Int, members: [WatchSessionMember] = []
    ) {
        self.id = id
        self.fileId = fileId
        self.titleId = titleId
        self.episodeId = episodeId
        self.hostProfileId = hostProfileId
        self.state = state
        self.position = position
        self.duration = duration
        self.playing = playing
        self.updatedAt = updatedAt
        self.serverNow = serverNow
        self.expiresAt = expiresAt
        self.members = members
    }
}

public struct WatchSessionResponse: Codable, Sendable, Hashable {
    public var session: WatchSession
    public var joinCode: String?

    public init(session: WatchSession, joinCode: String? = nil) {
        self.session = session
        self.joinCode = joinCode
    }
}

/// Single-use guest invitation QR and short code for an active watch session (issue #79).
public struct GuestInvite: Codable, Sendable, Hashable {
    public var sessionId: Int
    public var code: String
    public var expiresAt: Int
    public var hostLabel: String
    public var hostServerId: String
    public var qrContent: String
    public var notice: String

    public init(
        sessionId: Int, code: String, expiresAt: Int, hostLabel: String,
        hostServerId: String, qrContent: String, notice: String
    ) {
        self.sessionId = sessionId
        self.code = code
        self.expiresAt = expiresAt
        self.hostLabel = hostLabel
        self.hostServerId = hostServerId
        self.qrContent = qrContent
        self.notice = notice
    }
}

/// A title watched as a guest in another household's watch session on this server (issue #79).
public struct ForeignView: Codable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var profileId: Int
    public var titleId: Int
    public var name: String
    public var kind: TitleKind
    public var year: Int?
    public var episodeId: Int?
    public var season: Int?
    public var episode: Int?
    public var fileId: Int?
    public var fileSize: Int?
    public var hostServerId: String
    public var hostLabel: String
    public var position: Double
    public var duration: Double?
    public var watchedAt: Int
    public var poster: String? = nil
    public var inLibrary: Bool
    public var versionMismatch: Bool

    public init(
        id: Int, profileId: Int, titleId: Int, name: String, kind: TitleKind, year: Int? = nil,
        episodeId: Int? = nil, season: Int? = nil, episode: Int? = nil, fileId: Int? = nil,
        fileSize: Int? = nil, hostServerId: String, hostLabel: String, position: Double,
        duration: Double? = nil, watchedAt: Int, poster: String? = nil, inLibrary: Bool,
        versionMismatch: Bool
    ) {
        self.id = id
        self.profileId = profileId
        self.titleId = titleId
        self.name = name
        self.kind = kind
        self.year = year
        self.episodeId = episodeId
        self.season = season
        self.episode = episode
        self.fileId = fileId
        self.fileSize = fileSize
        self.hostServerId = hostServerId
        self.hostLabel = hostLabel
        self.position = position
        self.duration = duration
        self.watchedAt = watchedAt
        self.poster = poster
        self.inLibrary = inLibrary
        self.versionMismatch = versionMismatch
    }
}

/// Answer of `POST /api/v1/foreign-views/{id}/resume`: `resumed`, `version_mismatch` or `not_in_library`.
public struct ForeignViewResume: Codable, Sendable, Hashable {
    public var status: String
    public var titleId: Int
    public var fileId: Int?
    public var position: Double
    public var duration: Double?
    public var foreignDuration: Double?
    public var localDuration: Double?
    public var hostLabel: String
    public var canRequest: Bool?

    public init(
        status: String, titleId: Int, fileId: Int? = nil, position: Double, duration: Double? = nil,
        foreignDuration: Double? = nil, localDuration: Double? = nil, hostLabel: String,
        canRequest: Bool? = nil
    ) {
        self.status = status
        self.titleId = titleId
        self.fileId = fileId
        self.position = position
        self.duration = duration
        self.foreignDuration = foreignDuration
        self.localDuration = localDuration
        self.hostLabel = hostLabel
        self.canRequest = canRequest
    }
}

/// Provider entries no title was found for yet: a film or a show with all its episodes.
public struct OpenHistoryGroup: Codable, Sendable, Hashable, Identifiable {
    public var key: String
    public var label: String
    /// `movie`, `series` or `unknown`.
    public var kind: String
    public var sources: [String]
    public var entries: Int
    public var lastWatchedAt: Int
    /// `pending` while the server still looks it up, then `unmatched`.
    public var state: String

    public var id: String { key }
}

// MARK: - Books and audiobooks (Stufe 2, R27, R28, D64, D65)

public enum BookFormat: String, Codable, Sendable, CaseIterable {
    case ebook
    case audiobook
}

/// A chapter of a format: which file, and for audiobooks where inside it and the whole format.
public struct FormatChapter: Codable, Sendable, Hashable {
    public var title: String
    public var fileId: Int
    public var href: String? = nil
    public var start: Double? = nil
    public var offset: Double? = nil
    /// E-books: depth in the contents, missing at the top.
    public var level: Int? = nil
}

/// One format of a work. A multi-file audiobook is one format whose files play one after another.
public struct WorkFormat: Codable, Sendable, Hashable, Identifiable {
    public var format: BookFormat
    public var files: [Int]
    /// Audiobooks: the sum over the files.
    public var duration: Double? = nil
    public var chapters: [FormatChapter]
    /// Copy protected: never opened, shown as such.
    public var drm: Bool? = nil

    public var id: String { "\(format.rawValue):\(files.first ?? 0)" }
    public var isProtected: Bool { drm ?? false }

    /// Start of every file within the format, from the first chapter of each file.
    public var fileOffsets: [Double] {
        files.map { id in
            guard let c = chapters.first(where: { $0.fileId == id }) else { return 0 }
            return (c.offset ?? 0) - (c.start ?? 0)
        }
    }

    /// The chapter playing at `position` seconds of the whole format.
    public func chapter(at position: Double) -> Int? {
        guard !chapters.isEmpty else { return nil }
        return chapters.lastIndex { ($0.offset ?? 0) <= position + 0.5 } ?? 0
    }

    /// File index and the position inside that file for a position of the whole format.
    public func file(at position: Double) -> (index: Int, within: Double) {
        let offsets = fileOffsets
        let index = offsets.lastIndex { $0 <= position } ?? 0
        return (index, max(0, position - (offsets.isEmpty ? 0 : offsets[index])))
    }
}

/// Where reading or listening stands; the app writes `spine` and `fraction` (EPUB), `page`
/// (PDF) or `position` in seconds (audiobook).
public struct ReadingLocator: Codable, Sendable, Hashable {
    public var spine: Int? = nil
    public var fraction: Double? = nil
    public var page: Int? = nil
    public var position: Double? = nil
    /// E-book: characters of the document's text before the first one on screen. Unlike
    /// `fraction` it points at the same sentence on every screen size (D91); readers without it
    /// (the web) keep using `fraction`.
    public var offset: Int? = nil

    public init(spine: Int? = nil, fraction: Double? = nil, page: Int? = nil, position: Double? = nil, offset: Int? = nil) {
        self.spine = spine
        self.fraction = fraction
        self.page = page
        self.position = position
        self.offset = offset
    }
}

public struct BookProgress: Codable, Sendable, Hashable {
    public var format: BookFormat
    public var fileId: Int?
    public var locator: ReadingLocator
    public var chapter: Int?
    public var fraction: Double
    public var finished: Bool
    public var updatedAt: Int
}

/// "Continue from chapter n" in another format (D65).
public struct ReadingOffer: Codable, Sendable, Hashable {
    public var format: BookFormat
    public var fileId: Int
    public var chapter: Int
    public var title: String
    public var from: BookFormat
}

public struct Reading: Codable, Sendable, Hashable {
    public var progress: [BookProgress]
    public var offers: [ReadingOffer]

    public func progress(for format: BookFormat, fileId: Int? = nil) -> BookProgress? {
        progress.first { $0.format == format && (fileId == nil || $0.fileId == nil || $0.fileId == fileId) }
    }
}

/// "Weiterlesen" and "Weiterhören" on Home.
public struct ContinueBook: Codable, Sendable, Hashable, Identifiable {
    public var titleId: Int
    public var title: String
    public var authors: [String]
    public var format: BookFormat
    public var fileId: Int?
    public var locator: ReadingLocator
    public var chapter: Int?
    public var fraction: Double
    public var finished: Bool
    public var updatedAt: Int
    public var poster: String? = nil

    public var id: String { "\(titleId):\(format.rawValue)" }
}

public struct EpubSpineItem: Codable, Sendable, Hashable {
    public var path: String
    /// Path on the server, already carrying the book token.
    public var url: String
    /// Unpacked size in bytes, so progress follows the amount of text (D91); older servers
    /// send none.
    public var size: Int?

    public init(path: String, url: String, size: Int? = nil) {
        self.path = path
        self.url = url
        self.size = size
    }
}

public struct EpubTocItem: Codable, Sendable, Hashable {
    public var title: String
    public var spine: Int?
    public var fragment: String?
    /// Depth in the book's contents, missing at the top (and from older servers).
    public var level: Int?
}

public struct EpubInfo: Codable, Sendable, Hashable {
    public var spine: [EpubSpineItem]
    public var toc: [EpubTocItem]
    public var language: String?
}

/// A book file opened for this device: a token in every URL, checked by the server on each
/// request (R53), so readers and players need no headers.
public struct OpenedBook: Codable, Sendable, Hashable {
    public var token: String
    public var fileId: Int
    public var titleId: Int?
    public var format: BookFormat
    /// `epub`, `pdf`, `m4b`, `mp3`, …
    public var container: String
    /// Path of the whole file on the server.
    public var url: String
    public var epub: EpubInfo?

    public init(token: String, fileId: Int, titleId: Int?, format: BookFormat, container: String, url: String, epub: EpubInfo?) {
        self.token = token
        self.fileId = fileId
        self.titleId = titleId
        self.format = format
        self.container = container
        self.url = url
        self.epub = epub
    }
}

struct ErrorEnvelope: Decodable {
    struct Body: Decodable {
        var code: String
        var message: String
    }

    var error: Body
}
