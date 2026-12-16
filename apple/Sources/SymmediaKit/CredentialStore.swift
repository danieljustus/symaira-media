import Foundation
import SymairaKeychain

/// Where the paired server and its device token live.
public protocol CredentialStore: Sendable {
    func load() throws -> StoredServer?
    func save(_ server: StoredServer) throws
    func clear() throws
    /// Further accounts signed in on this device besides the active one; the household's Apple TV
    /// keeps everyone's own account (D109).
    func loadOthers() throws -> [StoredServer]
    func saveOthers(_ servers: [StoredServer]) throws
}

public extension CredentialStore {
    func loadOthers() throws -> [StoredServer] { [] }
    func saveOthers(_ servers: [StoredServer]) throws {}
}

/// The Keychain via AppKit's `SymairaKeychain` (ADR 0012, D71): one JSON item, device-only,
/// never synced. Needs the `keychain-access-groups` entitlement (signed app).
public struct KeychainCredentialStore: CredentialStore {
    private let keychain: SymairaKeychain
    private let key = "paired-server"

    public init(keychain: SymairaKeychain = SymairaKeychain(app: "media")) {
        self.keychain = keychain
    }

    public func load() throws -> StoredServer? {
        guard let json = try keychain.read(key: key), let data = json.data(using: .utf8) else { return nil }
        return try JSONDecoder().decode(StoredServer.self, from: data)
    }

    public func save(_ server: StoredServer) throws {
        let data = try JSONEncoder().encode(server)
        _ = try keychain.save(String(decoding: data, as: UTF8.self), key: key)
    }

    public func clear() throws {
        _ = keychain.delete(key: key)
    }

    private let othersKey = "other-accounts"

    public func loadOthers() throws -> [StoredServer] {
        guard let json = try keychain.read(key: othersKey), let data = json.data(using: .utf8) else { return [] }
        return try JSONDecoder().decode([StoredServer].self, from: data)
    }

    public func saveOthers(_ servers: [StoredServer]) throws {
        guard !servers.isEmpty else {
            _ = keychain.delete(key: othersKey)
            return
        }
        let data = try JSONEncoder().encode(servers)
        _ = try keychain.save(String(decoding: data, as: UTF8.self), key: othersKey)
    }
}

/// For tests and previews.
public final class MemoryCredentialStore: CredentialStore, @unchecked Sendable {
    private let lock = NSLock()
    private var server: StoredServer?
    private var others: [StoredServer] = []

    public init(_ server: StoredServer? = nil, others: [StoredServer] = []) {
        self.server = server
        self.others = others
    }

    public func loadOthers() throws -> [StoredServer] {
        lock.withLock { others }
    }

    public func saveOthers(_ servers: [StoredServer]) throws {
        lock.withLock { others = servers }
    }

    public func load() throws -> StoredServer? {
        lock.withLock { server }
    }

    public func save(_ server: StoredServer) throws {
        lock.withLock { self.server = server }
    }

    public func clear() throws {
        lock.withLock { server = nil }
    }
}
