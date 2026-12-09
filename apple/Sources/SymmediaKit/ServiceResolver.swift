import Foundation
import dnssd

/// One SRV lookup via `DNSServiceResolve`: Bonjour instance name to target host and port.
enum ServiceResolver {
    static func resolve(name: String, type: String, domain: String, timeout: TimeInterval) async throws -> (String, UInt16) {
        let lookup = Lookup()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                lookup.start(name: name, type: type, domain: domain, timeout: timeout, continuation: continuation)
            }
        } onCancel: {
            lookup.cancel()
        }
    }

    /// Owns the service reference; every callback, the timeout and the release run on `queue`.
    private final class Lookup: @unchecked Sendable {
        private let queue = DispatchQueue(label: "dev.symaira.media.resolve")
        private var ref: DNSServiceRef?
        private var continuation: CheckedContinuation<(String, UInt16), Error>?

        func start(name: String, type: String, domain: String, timeout: TimeInterval,
                   continuation: CheckedContinuation<(String, UInt16), Error>) {
            queue.async { [self] in
                self.continuation = continuation
                let context = Unmanaged.passRetained(self).toOpaque()
                let reply: DNSServiceResolveReply = { _, _, _, error, _, host, port, _, _, context in
                    guard let context else { return }
                    let lookup = Unmanaged<Lookup>.fromOpaque(context).takeUnretainedValue()
                    if error == kDNSServiceErr_NoError, let host {
                        lookup.finish(.success((String(cString: host), UInt16(bigEndian: port))))
                    } else {
                        lookup.finish(.failure(APIError.transport("Bonjour lookup failed (\(error))")))
                    }
                }
                var ref: DNSServiceRef?
                let error = DNSServiceResolve(&ref, 0, 0, name, type, domain, reply, context)
                guard error == kDNSServiceErr_NoError, let ref else {
                    Unmanaged<Lookup>.fromOpaque(context).release()
                    finish(.failure(APIError.transport("Bonjour lookup could not start (\(error))")))
                    return
                }
                self.ref = ref
                DNSServiceSetDispatchQueue(ref, queue)
                queue.asyncAfter(deadline: .now() + timeout) { [self] in
                    finish(.failure(APIError.transport("\(name) did not answer")))
                }
            }
        }

        func cancel() {
            queue.async { [self] in finish(.failure(CancellationError())) }
        }

        /// Called on `queue` only.
        private func finish(_ result: Result<(String, UInt16), Error>) {
            guard let continuation else { return }
            self.continuation = nil
            if let ref {
                DNSServiceRefDeallocate(ref)
                self.ref = nil
                Unmanaged.passUnretained(self).release()
            }
            continuation.resume(with: result)
        }
    }
}
