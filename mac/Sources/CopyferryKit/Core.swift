import CCopyferry
import Foundation

/// What the core answered instead of doing what it was asked.
public struct CoreError: LocalizedError, Equatable {
    public let message: String
    public var errorDescription: String? { message }

    public init(message: String) {
        self.message = message
    }

    /// Another program uses the same history.
    public var isAlreadyRunning: Bool { message == "copyferry 已在运行" }
}

/// The Rust core. It exists once per process.
public final class Core: Sendable {
    public static let shared = Core()

    /// Requests may wait for the disk or the clipboard, so never on the main thread.
    private let queue = DispatchQueue(
        label: "copyferry.core", qos: .userInitiated, attributes: .concurrent)
    private let listeners = Listeners()

    private init() {
        let listeners = Unmanaged.passUnretained(self.listeners).toOpaque()
        cf_on_event(
            { context, _ in
                Unmanaged<Listeners>.fromOpaque(context!).takeUnretainedValue().announce()
            }, listeners)
    }

    /// Uses the normal data directory when `dir` is nil.
    public func start(dir: URL? = nil) throws {
        try start(options: ["dir": dir?.path as Any? ?? NSNull()])
    }

    #if FAKE
        /// Starts with prepared entries, oldest first: strings, or images as PNG.
        public func startFake(dir: URL, items: [Any]) throws {
            let items = items.map { item in
                (item as? Data).map { ["png_base64": $0.base64EncodedString()] } ?? item
            }
            try start(options: ["dir": dir.path, "fake": items])
        }

        /// Pretends that another program copied something.
        public func fakeCopy(_ text: String) throws {
            let json = try JSONSerialization.data(withJSONObject: ["op": "fake_copy", "text": text])
            try Self.check(Self.call(cf_request, json))
        }
    #endif

    private func start(options: [String: Any]) throws {
        let json = try JSONSerialization.data(withJSONObject: options)
        try Self.check(Self.call(cf_start, json))
    }

    public func stop() {
        cf_stop()
    }

    /// Fails with `CoreError` when the core refuses.
    @discardableResult
    public func send(_ request: Request) async throws -> Reply {
        try await withCheckedThrowingContinuation { done in
            queue.async {
                done.resume(
                    with: Result {
                        try Self.check(Self.call(cf_request, JSONEncoder().encode(request)))
                    })
            }
        }
    }

    /// Yields after every change. Several quick changes may arrive as one.
    public func changes() -> AsyncStream<Void> {
        listeners.add()
    }

    private typealias Function = (
        UnsafePointer<CChar>?, cf_text?, UnsafeMutableRawPointer?
    ) -> Void

    private static func call(_ function: Function, _ json: Data) throws -> Reply {
        var reply = Data()
        withUnsafeMutablePointer(to: &reply) { out in
            function(
                String(decoding: json, as: UTF8.self),
                { context, json in
                    context!.assumingMemoryBound(to: Data.self).pointee =
                        Data(bytes: json!, count: strlen(json!))
                }, out)
        }
        return try JSONDecoder().decode(Reply.self, from: reply)
    }

    @discardableResult
    private static func check(_ reply: Reply) throws -> Reply {
        if case .error(let message) = reply {
            throw CoreError(message: message)
        }
        return reply
    }
}

private final class Listeners: @unchecked Sendable {
    private let lock = NSLock()
    private var streams: [UUID: AsyncStream<Void>.Continuation] = [:]

    func add() -> AsyncStream<Void> {
        let id = UUID()
        let (stream, continuation) = AsyncStream.makeStream(
            of: Void.self, bufferingPolicy: .bufferingNewest(1))
        continuation.onTermination = { [weak self] _ in
            self?.remove(id)
        }
        lock.withLock { streams[id] = continuation }
        return stream
    }

    private func remove(_ id: UUID) {
        _ = lock.withLock { streams.removeValue(forKey: id) }
    }

    func announce() {
        for stream in lock.withLock({ Array(streams.values) }) {
            stream.yield()
        }
    }
}
