import SwiftUI
import SymairaTheme
import SymmediaKit

// MARK: - Title page of a book (Stufe 2, D64, D65)

/// The formats of a work: progress, chapters to jump to, the offer from the other format.
struct BookFormatsSection: View {
    let detail: TitleDetail
    @Environment(AppModel.self) private var model
    @State private var reading: Reading?

    var body: some View {
        // A hidden area is gone on work pages too (D68).
        let formats = (detail.formats ?? []).filter { model.shows($0.format) }
        VStack(alignment: .leading, spacing: SymairaSpacing.medium) {
            ForEach(formats) { format in
                BookFormatCard(detail: detail, format: format, reading: reading)
            }
        }
        .task(id: model.reloadToken) { await load() }
        .onChange(of: model.reading) { _, open in if open == nil { Task { await load() } } }
        .onChange(of: model.audiobook.progressRevision) { _, _ in Task { await load() } }
    }

    private func load() async {
        reading = try? await model.call { [id = detail.title.id] in try await $0.reading(titleId: id) }
    }
}

struct BookFormatCard: View {
    let detail: TitleDetail
    let format: WorkFormat
    let reading: Reading?
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var showsChapters = false

    private var progress: BookProgress? {
        reading?.progress(for: format.format, fileId: format.format == .ebook ? format.files.first : nil)
    }

    private var started: Bool { progress.map { !$0.finished && $0.fraction > 0 } ?? false }

    /// Name and facts on top, the buttons in their own row below: beside the text they squeezed
    /// it into broken lines and cut the download button to "L…" on the iPhone (TestFlight
    /// feedback AAbw-386GYbnxD3rzScEylg).
    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            HStack(alignment: .firstTextBaseline, spacing: SymairaSpacing.small) {
                Text(BookFormatting.label(format, files: detail.files)).symairaText(.heading).lineLimit(1)
                Spacer(minLength: 0)
                if progress?.finished == true { SymairaStatusLabel(format.format == .ebook ? L("Read") : L("Heard"), tone: .positive) }
            }
            if let line = factLine {
                Text(line).symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            }
            if started, let fraction = progress?.fraction {
                ProgressView(value: fraction)
                    .tint(SymairaTokens.selected)
                    .frame(maxWidth: 240 * SymairaMetrics.platformScale)
                    .accessibilityLabel(String(format: L("%d percent done"), Int(fraction * 100)))
            }
            if format.isProtected {
                StateBadge(L("Copy Protected"), tone: .warning)
                    .help(L("This file is copy protected and cannot be opened here."))
            } else {
                // Buttons keep one line; at accessibility sizes one that is too wide wraps (#64).
                let large = dynamicTypeSize.isAccessibilitySize
                WrappingRow(spacing: SymairaSpacing.small) {
                    Button(primaryLabel) { open(chapter: nil) }.symairaButtonStyle(.primary).fixedSize(horizontal: !large, vertical: true)
                    #if !os(tvOS)
                    BookDownloadButton(detail: detail, format: format).fixedSize(horizontal: !large, vertical: true)
                    #endif
                }
                .padding(.top, SymairaSpacing.xSmall)
            }
            if !format.isProtected {
                ForEach(offers, id: \.self) { offer in
                    Button { open(chapter: offer.chapter) } label: {
                        Label { Text(String(format: L("Continue from “%@”"), offer.title)) } icon: { Image(symairaIcon: .forward) }
                    }
                    .quietButtonStyle()
                    .accessibilityHint(offer.from == .ebook ? L("Where you stopped reading") : L("Where you stopped listening"))
                }
                if !format.chapters.isEmpty {
                    #if os(tvOS)
                    // No DisclosureGroup on tvOS: a focusable toggle and the list below it.
                    Button { showsChapters.toggle() } label: {
                        Text(L("Chapters")).symairaText(.bodyEmphasized)
                    }
                    if showsChapters { chapterList }
                    #else
                    DisclosureGroup(isExpanded: $showsChapters) {
                        chapterList
                    } label: {
                        Text(L("Chapters")).symairaText(.bodyEmphasized)
                    }
                    #endif
                }
            }
        }
        .padding(SymairaSpacing.medium)
        .symairaCard()
    }

    private var chapterList: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(topChapters, id: \.offset) { index, chapter in
                Button { open(chapter: index) } label: {
                    HStack {
                        Text(chapter.title).lineLimit(2).multilineTextAlignment(.leading)
                        Spacer()
                        if let offset = chapter.offset { Text(Format.time(offset)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).monospacedDigit() }
                    }
                    .padding(.vertical, SymairaSpacing.xSmall)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.top, SymairaSpacing.xSmall)
    }

    /// "27 chapters · 37 % read": how long it is and how far along, nothing when neither is known.
    private var factLine: String? {
        var parts: [String] = []
        if !topChapters.isEmpty { parts.append(String(format: L("%d chapters"), topChapters.count)) }
        if started, let fraction = progress?.fraction { parts.append(String(format: L("%d percent done"), Int(fraction * 100))) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// The book page lists the top of the contents, as Apple Books does: parts and chapters,
    /// not every section of a textbook or every entry of a lexicon. Indices stay the positions
    /// in the whole contents, which the reader opens.
    private var topChapters: [(offset: Int, element: FormatChapter)] {
        Array(format.chapters.enumerated()).filter { ($0.element.level ?? 0) == 0 }
    }

    private var offers: [ReadingOffer] {
        (reading?.offers ?? []).filter { $0.format == format.format && format.files.contains($0.fileId) }
    }

    private var primaryLabel: String {
        switch (format.format, started) {
        case (.ebook, false): L("Read")
        case (.ebook, true): L("Continue Reading")
        case (.audiobook, false): L("Listen")
        case (.audiobook, true): L("Continue Listening")
        }
    }

    private func open(chapter: Int?) {
        switch format.format {
        case .ebook:
            guard let file = format.files.first else { return }
            model.reading = ReadRequest(titleId: detail.title.id, fileId: file, chapter: chapter)
        case .audiobook:
            model.listen(detail: detail, format: format, chapter: chapter)
        }
    }
}

enum BookFormatting {
    static func label(_ format: WorkFormat, files: [MediaFile]) -> String {
        switch format.format {
        case .ebook:
            let container = files.first { $0.id == format.files.first }?.container.uppercased() ?? ""
            return container.isEmpty ? L("E-Book") : "\(L("E-Book")) · \(container)"
        case .audiobook:
            return format.duration.map { "\(L("Audiobook")) · \(Format.duration($0))" } ?? L("Audiobook")
        }
    }
}

extension AppModel {
    /// Starts the audiobook of a work and shows the player.
    func listen(detail: TitleDetail, format: WorkFormat, chapter: Int?) {
        guard let service else { return }
        let from = chapter.flatMap { format.chapters[safe: $0]?.offset }
        showsAudiobook = true
        Task {
            await audiobook.open(service: service, titleId: detail.title.id, title: detail.title.name,
                                 authors: detail.title.authors ?? [], poster: detail.title.poster,
                                 format: format, from: from, play: true)
        }
    }

    /// From a "continue listening" card: loads the work first.
    func listen(titleId: Int) {
        Task {
            guard let detail = try? await call({ try await $0.title(id: titleId) }),
                  let format = detail.formats?.first(where: { $0.format == .audiobook }) else { return }
            listen(detail: detail, format: format, chapter: nil)
        }
    }
}

// MARK: - Audiobook player

/// The full player: chapter, position, ±30 s, speed, sleep timer and the chapter list.
struct AudiobookPlayerView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var scrub: Double?

    var body: some View {
        let player = model.audiobook
        // At accessibility sizes the two control rows are wider than an iPhone: the seconds shrink
        // to their arrow's column, speed and sleep timer stand below each other (#64).
        let large = dynamicTypeSize.isAccessibilitySize
        let options = large
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: SymairaSpacing.small))
            : AnyLayout(HStackLayout(spacing: SymairaSpacing.medium))
        ScrollView {
            VStack(alignment: .leading, spacing: SymairaSpacing.large) {
                if let item = player.item {
                    // The cover large and square on top (Apple Books, Podcasts).
                    if let poster = item.poster {
                        CoverArt(path: poster, aspect: 1, icon: .audio, radius: SymairaRadius.control, slot: nil)
                            .frame(maxWidth: 320 * SymairaMetrics.platformScale)
                            .frame(maxWidth: .infinity)
                            .accessibilityHidden(true)
                    }
                    VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                        Text(item.title).symairaText(.title)
                        if !item.authors.isEmpty { Text(item.authors.joined(separator: ", ")).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2) }
                        if let chapter = player.chapterTitle { Text(chapter).symairaText(.bodyEmphasized) }
                    }
                    if let failure = player.failure { SymairaNotice(message: failure, tone: .critical) }
                    VStack(spacing: SymairaSpacing.xSmall) {
                        #if os(tvOS)
                        // No Slider on tvOS: the bar shows the position, the buttons and the remote move it.
                        ProgressView(value: min(player.position, max(player.duration, 1)), total: max(player.duration, 1))
                            .accessibilityLabel(L("Position"))
                            .accessibilityValue(Format.time(player.position))
                        #else
                        Slider(value: Binding(get: { scrub ?? player.position }, set: { scrub = $0 }),
                               in: 0...max(player.duration, 1)) { editing in
                            if !editing, let target = scrub { Task { await player.seek(to: target); scrub = nil } }
                        }
                        .accessibilityLabel(L("Position"))
                        .accessibilityValue(Format.time(player.position))
                        #endif
                        HStack {
                            Text(Format.time(scrub ?? player.position))
                            Spacer()
                            Text("−" + Format.time(max(player.duration - (scrub ?? player.position), 0)))
                        }
                        .symairaText(.caption).foregroundStyle(SymairaTokens.ink3).monospacedDigit()
                    }
                    HStack(spacing: large ? SymairaSpacing.small : SymairaSpacing.xLarge) {
                        Spacer(minLength: 0)
                        Button { Task { await player.skip(by: -AudiobookPlayer.step) } } label: {
                            VStack(spacing: 2) {
                                SymairaIconView(.back, size: 28 * SymairaMetrics.platformScale)
                                Text(String(format: L("%d s"), 30)).symairaText(.caption).lineLimit(1).minimumScaleFactor(0.4).fixedSize(horizontal: !large, vertical: true)
                            }
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel(L("Back 30 Seconds"))
                        }
                        Button { player.togglePlay() } label: {
                            SymairaIconView(player.isPlaying ? .pause : .play, size: 52 * SymairaMetrics.platformScale)
                                .padding(SymairaSpacing.medium)
                                .background(SymairaTokens.selection, in: Circle())
                        }
                        // On the button: inside the label the Canvas icon swallowed it (no VoiceOver name).
                        .accessibilityLabel(player.isPlaying ? L("Pause") : L("Play"))
                        .shortcut(.playPause)
                        Button { Task { await player.skip(by: AudiobookPlayer.step) } } label: {
                            VStack(spacing: 2) {
                                SymairaIconView(.forward, size: 28 * SymairaMetrics.platformScale)
                                Text(String(format: L("%d s"), 30)).symairaText(.caption).lineLimit(1).minimumScaleFactor(0.4).fixedSize(horizontal: !large, vertical: true)
                            }
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel(L("Forward 30 Seconds"))
                        }
                        Spacer(minLength: 0)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(SymairaTokens.ink)
                    .disabled(player.isLoading)
                    options {
                        Picker(L("Speed"), selection: Binding(get: { player.rate }, set: { player.rate = $0 })) {
                            ForEach(AudiobookPlayer.rates, id: \.self) { Text(Self.rateLabel($0)).tag($0) }
                        }
                        .pickerStyle(.menu)
                        .fixedSize()
                        .accessibilityLabel(L("Speed"))
                        if !large { Spacer() }
                        sleepMenu(player)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L("CHAPTERS")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3).padding(.bottom, SymairaSpacing.xSmall)
                        ForEach(Array(item.format.chapters.enumerated()), id: \.offset) { index, chapter in
                            Button { Task { await player.play(chapter: index) } } label: {
                                HStack {
                                    Text(chapter.title).fontWeight(player.chapter == index ? .bold : .regular).lineLimit(2)
                                    Spacer()
                                    Text(Format.time(chapter.offset ?? 0)).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).monospacedDigit()
                                }
                                .padding(.vertical, SymairaSpacing.xSmall)
                                .padding(.horizontal, SymairaSpacing.small)
                                .background(player.chapter == index ? SymairaTokens.selection : .clear, in: RoundedRectangle(cornerRadius: 6))
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(player.chapter == index ? .isSelected : [])
                        }
                    }
                } else {
                    SymairaPageEmpty(icon: .audio, title: L("Nothing Playing"), message: L("Start an audiobook from its title page."))
                }
            }
            .padding(SymairaSpacing.xLarge)
            .frame(maxWidth: 640 * SymairaMetrics.platformScale, alignment: .leading)
        }
        .background(SymairaTokens.canvas)
        #if os(tvOS)
        // The play/pause key of the remote while the player is open (the system routes it here,
        // not to the remote commands, as long as the app is in front).
        .onPlayPauseCommand { player.togglePlay() }
        #endif
    }

    @ViewBuilder private func sleepMenu(_ player: AudiobookPlayer) -> some View {
        Menu {
            ForEach([15, 30, 45, 60], id: \.self) { minutes in
                Button(String(format: L("In %d Minutes"), minutes)) { player.setSleep(minutes: minutes) }
            }
            Button(L("At the End of the Chapter")) { player.setSleepAtChapterEnd() }
            if player.sleep != .off { Button(L("Turn Off"), role: .destructive) { player.cancelSleep() } }
        } label: {
            Label { Text(sleepLabel(player.sleep)) } icon: { Image(symairaIcon: .time) }
        }
        .accessibilityLabel(L("Sleep Timer"))
    }

    private func sleepLabel(_ sleep: AudiobookPlayer.SleepTimer) -> String {
        switch sleep {
        case .off: L("Sleep Timer")
        case let .at(date): String(format: L("Stops at %@"), date.formatted(date: .omitted, time: .shortened))
        case .endOfChapter: L("Stops After the Chapter")
        }
    }

    static func rateLabel(_ rate: Float) -> String {
        rate.formatted(.number.precision(.fractionLength(0...2))) + "×"
    }
}

/// The mini-player above the tabs (iOS) or under the content (Mac) while an audiobook is open.
struct AudiobookMiniPlayer: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        let player = model.audiobook
        if let item = player.item {
            HStack(spacing: SymairaSpacing.medium) {
                Button { model.showsAudiobook = true } label: {
                    VStack(alignment: .leading, spacing: 0) {
                        Text(item.title).symairaText(.bodyEmphasized).lineLimit(1)
                        Text(player.chapterTitle ?? item.authors.joined(separator: ", ")).symairaText(.caption).foregroundStyle(SymairaTokens.ink3).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint(L("Opens the player"))
                Button { Task { await player.skip(by: -AudiobookPlayer.step) } } label: {
                    Image(symairaIcon: .back).accessibilityLabel(L("Back 30 Seconds"))
                }
                Button { player.togglePlay() } label: {
                    Image(symairaIcon: player.isPlaying ? .pause : .play).accessibilityLabel(player.isPlaying ? L("Pause") : L("Play"))
                }
                Button { Task { await player.stop() } } label: {
                    Image(symairaIcon: .close).accessibilityLabel(L("Close Player"))
                }
            }
            .buttonStyle(.plain)
            .foregroundStyle(SymairaTokens.ink)
            .padding(.horizontal, SymairaSpacing.medium)
            .padding(.vertical, SymairaSpacing.small)
        }
    }
}
