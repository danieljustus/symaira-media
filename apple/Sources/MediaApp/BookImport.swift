// Not canImport: the tvOS SDK ships a PDFKit stub, the Apple TV has no PDFKit (issue #80).
#if !os(tvOS)
import PDFKit
#endif
import SwiftUI
import SymairaTheme
import SymmediaKit
import UniformTypeIdentifiers

/// A book file on its way into the server's library (D91).
public struct BookImport: Equatable, Sendable {
    public var name: String
    public var progress: Double
}

extension UTType {
    /// EPUB as the system knows it (`org.idpf.epub-container`).
    static let epubBook = UTType("org.idpf.epub-container") ?? .data
    /// M4B as the system knows it (`com.apple.protected-mpeg-4-audio-b`); not an MPEG-4 audio
    /// subtype, so it needs its own entry.
    static let m4bAudiobook = UTType("com.apple.protected-mpeg-4-audio-b") ?? .audio
}

extension AppModel {
    /// Book files the app opens: EPUB and PDF to read, M4B, M4A and MP3 to listen to.
    static let bookTypes: [UTType] = [.epubBook, .pdf, .m4bAudiobook, .mpeg4Audio, .mp3]

    /// Endings of the audiobook files among them: they go to the audiobook library and open in
    /// the player (plan buch-zu-hoerbuch, phase 7).
    static let audiobookExtensions: Set<String> = ["m4b", "m4a", "mp3"]

    /// Every ending the app takes as a book.
    static let bookExtensions: Set<String> = audiobookExtensions.union(["epub", "pdf"])

    /// Whether this account may add books (the right that brings books into the library from
    /// the app, D83, D91).
    var canAddBooks: Bool { !isDemo && phase == .connected && canRequestBooks }

    /// A file picked, dropped or opened from Finder, Files or Mail: up to the server's book or
    /// audiobook library, then straight into the reader or the player, so position and notes
    /// follow to every device.
    func importBook(url: URL) {
        guard url.isFileURL else { return }
        let ext = url.pathExtension.lowercased()
        guard Self.bookExtensions.contains(ext) else {
            notice = L("Only EPUB and PDF books and M4B, M4A or MP3 audiobooks can be opened.")
            return
        }
        let audio = Self.audiobookExtensions.contains(ext)
        guard phase == .connected, !isDemo else {
            notice = L("Connect to your server to add books. The demo cannot keep them.")
            return
        }
        guard me != nil else {
            // Opened from Finder at launch: the file arrives before the account is loaded, so
            // the rights are not known yet. Wait for them instead of refusing.
            Task {
                await refreshAccount()
                if me != nil {
                    importBook(url: url)
                } else {
                    notice = L("The server cannot be reached.")
                }
            }
            return
        }
        guard canRequestBooks else {
            notice = L("Your account may not add books. Ask the server owner.")
            return
        }
        guard importing == nil else {
            notice = L("A book is already being added. Wait until it opens.")
            return
        }
        let name = url.lastPathComponent
        importing = BookImport(name: name, progress: 0)
        Task {
            // Files from the picker are only readable while their scope is open.
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            do {
                let added = try await call { service in
                    try await service.uploadBook(file: url, name: name) { share in
                        // The model lives as long as the app; the outer task holds it anyway.
                        Task { @MainActor in
                            guard self.importing?.name == name else { return }
                            self.importing?.progress = share
                        }
                    }
                }
                // A PDF names no cover: its first page becomes one, like Apple Books shows it
                // (TestFlight feedback ACK0jS2CnHCWhk10kPX4XhA). The server keeps any cover the
                // book already has; an older server without the route just shows none.
                if ext == "pdf", let jpeg = Self.pdfCover(url) {
                    try? await call { try await $0.uploadCover(fileId: added.fileId, jpeg: jpeg) }
                }
                importing = nil
                reload()
                if audio {
                    listen(titleId: added.titleId)
                } else {
                    reading = ReadRequest(titleId: added.titleId, fileId: added.fileId)
                }
                Self.removeInboxCopy(url)
            } catch {
                importing = nil
                notice = Self.importMessage(error, model: self, audio: audio)
            }
        }
    }

    /// The first page of a PDF as a JPEG cover, 800 points wide.
    static func pdfCover(_ url: URL) -> Data? {
        #if !os(tvOS)
        guard let page = PDFDocument(url: url)?.page(at: 0) else { return nil }
        let box = page.bounds(for: .cropBox)
        guard box.width > 0, box.height > 0 else { return nil }
        let image = page.thumbnail(of: CGSize(width: 800, height: 800 * box.height / box.width), for: .cropBox)
        #if os(macOS)
        guard let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .jpeg, properties: [.compressionFactor: 0.85])
        #else
        return image.jpegData(compressionQuality: 0.85)
        #endif
        #else
        return nil
        #endif
    }

    /// iOS copies files from "Open in …" into the app's Inbox; they are on the server now.
    private static func removeInboxCopy(_ url: URL) {
        #if os(iOS)
        if url.path.contains("/Documents/Inbox/") { try? FileManager.default.removeItem(at: url) }
        #endif
    }

    static func importMessage(_ error: Error, model: AppModel, audio: Bool = false) -> String {
        guard case let .server(_, code, _)? = error as? APIError else { return model.message(for: error) }
        switch code {
        case "no_book_library": return L("The server has no book library yet. Add one in the web interface.")
        case "no_audiobook_library": return L("The server has no audiobook library yet. Add one in the web interface.")
        case "drm_protected": return L("This book is copy protected and cannot be opened here.")
        // A server from before phase 7 takes only EPUB and PDF.
        case "unsupported_type" where audio: return L("Your server cannot take audiobooks from the app yet. Update the server.")
        case "unreadable" where audio: return L("This file is not a playable audiobook.")
        case "unreadable", "not_a_pdf", "unsupported_type": return L("This file is not a readable EPUB or PDF.")
        // A server from before D91 has no upload route.
        case "unknown_route": return L("Your server cannot take books from the app yet. Update the server.")
        default: return model.message(for: error)
        }
    }
}

/// The adding book with its progress, above the page content.
struct BookImportBanner: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        if let job = model.importing {
            VStack(alignment: .leading, spacing: SymairaSpacing.small) {
                Text(String(format: L("Adding “%@” to your library…"), job.name)).symairaText(.body).lineLimit(2)
                ProgressView(value: job.progress)
                    .tint(SymairaTokens.ink)
                    .accessibilityLabel(L("Upload"))
                    .accessibilityValue(String(format: L("%d percent"), Int((job.progress * 100).rounded())))
            }
            .padding(SymairaSpacing.medium)
            .symairaCard(padding: 0)
        }
    }
}

#if !os(tvOS)
/// File dialog and drag and drop for books on a window or page.
struct BookOpening: ViewModifier {
    @Environment(AppModel.self) private var model
    @State private var targeted = false

    func body(content: Content) -> some View {
        @Bindable var model = model
        content
            .fileImporter(isPresented: $model.showsBookImporter, allowedContentTypes: AppModel.bookTypes, allowsMultipleSelection: false) { result in
                if case let .success(urls) = result, let url = urls.first { model.importBook(url: url) }
            }
            .dropDestination(for: URL.self) { urls, _ in
                guard let url = urls.first(where: { AppModel.bookExtensions.contains($0.pathExtension.lowercased()) }) else { return false }
                model.importBook(url: url)
                return true
            } isTargeted: { targeted = $0 }
            .overlay {
                if targeted {
                    RoundedRectangle(cornerRadius: SymairaRadius.card, style: .continuous)
                        .stroke(SymairaTokens.selected, style: StrokeStyle(lineWidth: 3, dash: [8, 6]))
                        .padding(SymairaSpacing.small)
                        .overlay { SymairaBadge(L("Drop to Read"), tone: .neutral, icon: .documentAdd) }
                        .allowsHitTesting(false)
                }
            }
    }
}

extension View {
    func bookOpening() -> some View { modifier(BookOpening()) }
}

/// "Add Book" for Home's toolbar on iPhone and iPad; the Mac has it in the File menu.
struct AddBookButton: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Button { model.showsBookImporter = true } label: {
            Label { Text(L("Add Book")) } icon: { Image(symairaIcon: .documentAdd) }
        }
        .accessibilityLabel(L("Add Book"))
        .help(L("Add an EPUB, PDF or audiobook to your library and use it on all your devices"))
        .disabled(model.importing != nil)
    }
}
#endif
