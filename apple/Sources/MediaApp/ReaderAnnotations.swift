import Foundation
import Observation
import SymmediaKit

/// Highlights, notes and bookmarks of the open book (D91). Shown at once from the device,
/// then merged with the server's; every change is stored on the device first and sent right
/// after, so nothing is lost without a connection and the other devices get it next time.
@MainActor
@Observable
final class ReaderAnnotations {
    private(set) var all: [BookAnnotation] = []
    /// The last removal, for „Undo“ (ACTION-4).
    private(set) var removed: BookAnnotation?

    let titleId: Int
    @ObservationIgnored private weak var model: AppModel?
    @ObservationIgnored private var pending: Set<String> = []

    init(titleId: Int, model: AppModel) {
        self.titleId = titleId
        self.model = model
    }

    var visible: [BookAnnotation] { all.filter { !$0.deleted } }
    var highlights: [BookAnnotation] { visible.filter { $0.kind == .highlight } }
    var bookmarks: [BookAnnotation] { visible.filter { $0.kind == .bookmark } }

    func annotation(_ id: String) -> BookAnnotation? { all.first { $0.id == id } }

    /// The device's copy first, then the server's merged in.
    func load() async {
        if let stored = model?.loadAnnotations(titleId: titleId) {
            all = AnnotationSync.sorted(stored.annotations)
            pending = stored.pending
        }
        await sync()
    }

    /// Merges with the server and sends what it lacks.
    func sync() async {
        guard let model, let server = try? await model.call({ [titleId] in try await $0.annotations(titleId: titleId) }) else { return }
        // Only changes the server has not confirmed go up; a confirmed entry the server no
        // longer has was taken away there (D85 "Remove Completely") and stays away.
        let known = Set(server.map(\.id))
        let local = all.filter { pending.contains($0.id) || known.contains($0.id) }
        let (merged, push) = AnnotationSync.merge(local: local, server: server)
        all = merged
        pending = Set(push.map(\.id))
        store()
        for entry in push { await send(entry) }
    }

    func save(_ entry: BookAnnotation) {
        if let index = all.firstIndex(where: { $0.id == entry.id }) { all[index] = entry } else { all.append(entry) }
        all = AnnotationSync.sorted(all)
        pending.insert(entry.id)
        store()
        Task { await send(entry) }
    }

    func remove(_ id: String) {
        guard let entry = annotation(id), !entry.deleted else { return }
        removed = entry
        save(entry.edited { $0.deleted = true })
    }

    func undoRemove() {
        guard let entry = removed, let current = annotation(entry.id) else { return }
        removed = nil
        save(current.edited { copy in
            copy = entry
            copy.deleted = false
        })
    }

    func forgetRemoved() { removed = nil }

    private func send(_ entry: BookAnnotation) async {
        guard let model else { return }
        guard let winner = try? await model.call({ [titleId] in try await $0.saveAnnotation(titleId: titleId, entry) }) else { return }
        // Another device may have changed it later; its version wins (as on the server).
        if let index = all.firstIndex(where: { $0.id == winner.id }), all[index].updatedAt <= winner.updatedAt { all[index] = winner }
        if annotation(winner.id)?.updatedAt == winner.updatedAt { pending.remove(winner.id) }
        store()
    }

    private func store() {
        model?.storeAnnotations(StoredAnnotations(annotations: all, pending: pending), titleId: titleId)
    }
}

extension AppModel {
    /// Where this device keeps annotations: per server and profile; none in the demo.
    private var annotationKey: (server: String, profile: Int?)? {
        guard !isDemo, let server = server?.serverId else { return nil }
        return (server, profiles?.activeProfileId)
    }

    func loadAnnotations(titleId: Int) -> StoredAnnotations? {
        guard let key = annotationKey else { return nil }
        return annotationStore.load(server: key.server, profile: key.profile, titleId: titleId)
    }

    func storeAnnotations(_ stored: StoredAnnotations, titleId: Int) {
        guard let key = annotationKey else { return }
        try? annotationStore.save(stored, server: key.server, profile: key.profile, titleId: titleId)
    }

    /// Annotations made without the server reach it now (after a reconnect or at the start).
    func syncPendingAnnotations() async {
        guard let key = annotationKey else { return }
        for titleId in annotationStore.pendingWorks(server: key.server, profile: key.profile) {
            await ReaderAnnotations(titleId: titleId, model: self).load()
        }
    }
}
