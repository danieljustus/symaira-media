import SwiftUI
import SymairaTheme
import SymmediaKit

// More than stars (D129): a note and stars per aspect, both optional and only for the own profile.

/// The way to the impression, under the stars on the title page and after a film, and on the title
/// page what it says.
struct ReviewSection: View {
    let titleId: Int
    let name: String
    let step: Double
    /// What the server says, at first and whenever the page loads again.
    let loaded: Review
    /// The question after a film has no room for it on the TV and does not need it.
    var showsReview = true
    @Environment(AppModel.self) private var model
    @State private var review: Review?
    @State private var editing = false

    private var current: Review { review ?? loaded }

    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            if showsReview, !current.isEmpty { summary }
            Button { editing = true } label: {
                Label { Text(current.isEmpty ? L("Add Your Impression") : L("Edit Your Impression")) } icon: { Image(symairaIcon: .edit) }
            }
            .quietButtonStyle()
        }
        .onChange(of: loaded) { review = nil }
        #if os(tvOS)
        // Room for every aspect; a sheet is too low for them and the keyboard.
        .fullScreenCover(isPresented: $editing) { editor }
        #else
        .sheet(isPresented: $editing) { editor }
        #endif
    }

    private var editor: some View {
        ReviewEditor(titleId: titleId, name: name, step: step, before: current) { next in
            review = next
            // `loaded` follows, so another profile on this page never gets these words.
            model.reload()
        }
    }

    private var summary: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.small) {
            Grid(alignment: .leading, horizontalSpacing: SymairaSpacing.medium, verticalSpacing: SymairaSpacing.xSmall) {
                ForEach(current.offered.filter { current.aspects[$0] != nil }, id: \.self) { aspect in
                    if let label = Format.aspect(aspect), let stars = current.aspects[aspect] {
                        GridRow {
                            Text(label).symairaText(.secondary).foregroundStyle(SymairaTokens.ink2)
                            RatingStars(value: stars)
                        }
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("\(label), \(Format.stars(stars))")
                    }
                }
            }
            if !current.note.isEmpty {
                Text(current.note).symairaText(.body).foregroundStyle(SymairaTokens.ink)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .tvFactsCard()
    }
}

/// Stars per aspect and the note. Nothing is sent before "Save".
struct ReviewEditor: View {
    let titleId: Int
    let name: String
    let step: Double
    let before: Review
    let saved: (Review) -> Void
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var draft: Review
    @State private var saving = false
    @State private var failure: String?
    #if os(tvOS)
    @State private var leaving = false
    #endif

    init(titleId: Int, name: String, step: Double, before: Review, saved: @escaping (Review) -> Void) {
        self.titleId = titleId
        self.name = name
        self.step = step
        self.before = before
        self.saved = saved
        _draft = State(initialValue: before)
    }

    #if os(tvOS)
    var body: some View {
        VStack(alignment: .leading, spacing: SymairaSpacing.xLarge) {
            VStack(alignment: .leading, spacing: SymairaSpacing.xSmall) {
                Text(L("Your Impression")).symairaText(.sectionLabel).foregroundStyle(SymairaTokens.ink3)
                Text(name).symairaText(.title).lineLimit(2).accessibilityAddTraits(.isHeader)
            }
            Grid(alignment: .leading, horizontalSpacing: SymairaSpacing.section, verticalSpacing: SymairaSpacing.medium) {
                ForEach(draft.offered, id: \.self) { aspect in
                    if let label = Format.aspect(aspect) {
                        GridRow {
                            Text(label).symairaText(.body)
                            stars(aspect, label)
                        }
                    }
                }
            }
            .focusSection()
            // The system keyboard takes dictation and typing on the iPhone.
            TextField(L("What did you like, what not?"), text: $draft.note)
            privacy
            if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            HStack(spacing: SymairaSpacing.medium) {
                Button(L("Save")) { Task { await save() } }.quietButtonStyle(primary: true).disabled(saving)
                Button(L("Cancel")) { dismiss() }.quietButtonStyle()
            }
            .focusSection()
        }
        .frame(width: 1200, alignment: .leading)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SymairaTokens.canvas.ignoresSafeArea())
        // The back button of the remote does not throw a dictated note away.
        .onExitCommand { if draft == before { dismiss() } else { leaving = true } }
        .confirmationDialog(L("Save Your Impression?"), isPresented: $leaving, titleVisibility: .visible) {
            Button(L("Save")) { Task { await save() } }
            Button(L("Discard"), role: .destructive) { dismiss() }
        }
    }
    #else
    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(draft.offered, id: \.self) { aspect in
                        if let label = Format.aspect(aspect) {
                            // Below each other where the text is too large for one row.
                            ViewThatFits(in: .horizontal) {
                                HStack {
                                    Text(label)
                                    Spacer(minLength: SymairaSpacing.medium)
                                    stars(aspect, label)
                                }
                                VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                                    Text(label)
                                    stars(aspect, label)
                                }
                            }
                        }
                    }
                }
                Section {
                    TextEditor(text: $draft.note)
                        .frame(minHeight: 140)
                        .accessibilityLabel(L("What did you like, what not?"))
                } header: {
                    Text(L("What did you like, what not?"))
                } footer: {
                    privacy
                }
                if let failure { SymairaNotice(message: failure, tone: .critical, onDismiss: { self.failure = nil }) }
            }
            .formStyle(.grouped)
            .symairaControlTier(.workbench)
            .navigationTitle(L("Your Impression"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L("Cancel")) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L("Save")) { Task { await save() } }
                        .symairaButtonStyle(.primary)
                        .disabled(saving)
                }
            }
            .symairaControlTier(.page)
        }
        // A swipe down does not throw a written note away.
        .interactiveDismissDisabled(draft != before)
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 440)
        #endif
    }
    #endif

    private var privacy: some View {
        Text(L("Only you see this, even when you share what you watched."))
            .symairaText(.caption).foregroundStyle(SymairaTokens.ink3)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func stars(_ aspect: String, _ label: String) -> some View {
        StarRating(value: draft.aspects[aspect], step: step, label: label) { draft.aspects[aspect] = $0 }
    }

    private func save() async {
        saving = true
        defer { saving = false }
        var next = draft
        next.note = next.note.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            try await model.call { [titleId, next] in try await $0.setReview(titleId: titleId, review: next) }
            saved(next)
            dismiss()
        } catch {
            failure = model.message(for: error)
        }
    }
}

extension Format {
    /// An aspect of `Review`; none for one a newer server knows and this app does not.
    static func aspect(_ key: String) -> String? {
        switch key {
        case "story": L("Story")
        case "acting": L("Acting")
        case "picture": L("Picture")
        case "sound": L("Music and Sound")
        case "characters": L("Characters")
        case "style": L("Writing")
        case "narration": L("Narration")
        default: nil
        }
    }
}
