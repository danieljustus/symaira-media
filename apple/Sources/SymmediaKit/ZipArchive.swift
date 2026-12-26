import Compression
import Foundation

/// Unpacks an EPUB (a ZIP file) into a folder, so the reader serves a downloaded book from disk
/// the way the server serves it from the archive (`reading::epub_entry`). Stored and deflated
/// entries only, no ZIP64 and no encryption: what EPUBs use. Entry names that would leave the
/// folder are refused.
public enum ZipArchive {
    public enum Failure: Error, Equatable {
        case notAZip
        case unsupported(String)
        case unsafePath(String)
        case corrupt(String)
        case tooLarge
    }

    /// Largest total of unpacked bytes; an EPUB is a few MB, picture books a few hundred.
    public static let maxTotal = 2 << 30

    public static func extract(_ archive: URL, to folder: URL) throws {
        let data = try Data(contentsOf: archive, options: .alwaysMapped)
        let manager = FileManager.default
        try manager.createDirectory(at: folder, withIntermediateDirectories: true)
        var total = 0
        for entry in try entries(data) {
            guard let path = safePath(entry.name) else { throw Failure.unsafePath(entry.name) }
            if entry.name.hasSuffix("/") { continue }
            total += entry.size
            guard total <= maxTotal else { throw Failure.tooLarge }
            let target = folder.appending(path: path)
            try manager.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try content(of: entry, in: data).write(to: target)
        }
    }

    struct Entry {
        var name: String
        var method: UInt16
        var compressed: Int
        var size: Int
        var offset: Int
        var flags: UInt16
    }

    /// Relative path without `..`, empty or absolute parts; `nil` when the name is unsafe.
    public static func safePath(_ name: String) -> String? {
        guard !name.isEmpty, !name.hasPrefix("/"), !name.contains("\\") else { return nil }
        let parts = name.split(separator: "/", omittingEmptySubsequences: false)
        let inner = name.hasSuffix("/") ? parts.dropLast() : parts[...]
        guard !inner.isEmpty, inner.allSatisfy({ !$0.isEmpty && $0 != ".." && $0 != "." }) else { return nil }
        return inner.joined(separator: "/")
    }

    /// Entries from the central directory, whose sizes are right even when the local headers
    /// defer them to a data descriptor.
    static func entries(_ data: Data) throws -> [Entry] {
        let end = try endOfCentralDirectory(data)
        let count = Int(data.u16(at: end + 10))
        var at = Int(data.u32(at: end + 16))
        var entries: [Entry] = []
        for _ in 0..<count {
            guard at + 46 <= data.count, data.u32(at: at) == 0x0201_4b50 else { throw Failure.corrupt("central directory") }
            let nameLength = Int(data.u16(at: at + 28))
            let extra = Int(data.u16(at: at + 30))
            let comment = Int(data.u16(at: at + 32))
            guard at + 46 + nameLength <= data.count else { throw Failure.corrupt("name") }
            let name = String(decoding: data[data.startIndex + at + 46 ..< data.startIndex + at + 46 + nameLength], as: UTF8.self)
            let entry = Entry(
                name: name, method: data.u16(at: at + 10), compressed: Int(data.u32(at: at + 20)),
                size: Int(data.u32(at: at + 24)), offset: Int(data.u32(at: at + 42)), flags: data.u16(at: at + 8)
            )
            if entry.compressed == 0xFFFF_FFFF || entry.size == 0xFFFF_FFFF || entry.offset == 0xFFFF_FFFF {
                throw Failure.unsupported("zip64")
            }
            entries.append(entry)
            at += 46 + nameLength + extra + comment
        }
        return entries
    }

    private static func endOfCentralDirectory(_ data: Data) throws -> Int {
        guard data.count >= 22 else { throw Failure.notAZip }
        // The record is 22 bytes plus a comment of at most 65535.
        let lowest = max(0, data.count - 22 - 65_535)
        var at = data.count - 22
        while at >= lowest {
            if data.u32(at: at) == 0x0605_4b50 { return at }
            at -= 1
        }
        throw Failure.notAZip
    }

    static func content(of entry: Entry, in data: Data) throws -> Data {
        if entry.flags & 1 != 0 { throw Failure.unsupported("encrypted entry") }
        let header = entry.offset
        guard header + 30 <= data.count, data.u32(at: header) == 0x0403_4b50 else { throw Failure.corrupt("local header") }
        let start = header + 30 + Int(data.u16(at: header + 26)) + Int(data.u16(at: header + 28))
        guard start + entry.compressed <= data.count else { throw Failure.corrupt("entry data") }
        let raw = data[data.startIndex + start ..< data.startIndex + start + entry.compressed]
        switch entry.method {
        case 0:
            return Data(raw)
        case 8:
            if entry.size == 0 { return Data() }
            var out = Data(count: entry.size)
            let written = out.withUnsafeMutableBytes { dst in
                raw.withUnsafeBytes { src in
                    // COMPRESSION_ZLIB is raw DEFLATE (RFC 1951), what ZIP stores.
                    compression_decode_buffer(
                        dst.bindMemory(to: UInt8.self).baseAddress!, entry.size,
                        src.bindMemory(to: UInt8.self).baseAddress!, entry.compressed, nil, COMPRESSION_ZLIB
                    )
                }
            }
            guard written == entry.size else { throw Failure.corrupt(entry.name) }
            return out
        default:
            throw Failure.unsupported("method \(entry.method)")
        }
    }
}

private extension Data {
    func u16(at offset: Int) -> UInt16 {
        let i = startIndex + offset
        return UInt16(self[i]) | UInt16(self[i + 1]) << 8
    }

    func u32(at offset: Int) -> UInt32 {
        let i = startIndex + offset
        return UInt32(self[i]) | UInt32(self[i + 1]) << 8 | UInt32(self[i + 2]) << 16 | UInt32(self[i + 3]) << 24
    }
}
