import Foundation
import ScaleCore

/// Each call is synchronous. Use a background queue for database work.
public struct ScaleDatabase {
    public let directory: URL

    public init(directory: URL) throws {
        guard directory.isFileURL, !directory.path.utf8.contains(0) else {
            throw CocoaError(.fileWriteInvalidFileName)
        }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        self.directory = directory
    }

    public func execute(_ sql: String) throws -> [String: Any] {
        try call(sql) { scale_sql($0, $1) }
    }

    public func request(_ sql: String, params: [Any] = [], offset: UInt64 = 0,
                        limit: UInt32? = nil, rowBytes: UInt32? = nil,
                        generation: String? = nil, cursor: String? = nil,
                        compact: Bool = false) throws -> [String: Any] {
        var payload: [String: Any] = ["sql": sql, "params": params, "offset": offset]
        if let limit = limit { payload["limit"] = limit }
        if let rowBytes = rowBytes { payload["row_bytes"] = rowBytes }
        if let generation = generation { payload["generation"] = generation }
        if let cursor = cursor { payload["cursor"] = cursor }
        payload["compact"] = compact
        let data = try JSONSerialization.data(withJSONObject: payload)
        return try call(String(decoding: data, as: UTF8.self)) { scale_request($0, $1) }
    }

    public func capabilities(probe: Bool = false) throws -> [String: Any] {
        try call("") { path, _ in scale_capabilities(path, probe ? 1 : 0) }
    }

    /// Consume one page on a background queue. A process interruption before
    /// checkpoint publication may replay that page, so consume idempotently.
    /// Use a distinct checkpoint URL per job, outside the database directory.
    @discardableResult
    public func consumePage(_ sql: String, params: [Any] = [], checkpoint: URL,
                            limit: UInt32 = 64, rowBytes: UInt32 = 262144,
                            consume: ([[Any]]) throws -> Void) throws -> Bool {
        struct Progress: Codable {
            let finished: Bool
            let cursor: String?
        }
        guard checkpoint.isFileURL else { throw CocoaError(.fileWriteInvalidFileName) }
        var cursor: String?
        if FileManager.default.fileExists(atPath: checkpoint.path) {
            let state = try JSONDecoder().decode(Progress.self, from: Data(contentsOf: checkpoint))
            if state.finished { return false }
            guard let saved = state.cursor else { throw CocoaError(.fileReadCorruptFile) }
            cursor = saved
        }
        let page = try request(sql, params: params, limit: limit, rowBytes: rowBytes,
                               cursor: cursor, compact: true)
        guard let rows = page["rows"] as? [[Any]], let next = page["cursor"],
              next is NSNull || next is String else { throw CocoaError(.fileReadCorruptFile) }
        try consume(rows)
        let progress = Progress(finished: next is NSNull, cursor: next as? String)
        let data = try JSONEncoder().encode(progress)
        #if os(iOS)
        try data.write(to: checkpoint, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        #else
        try data.write(to: checkpoint, options: .atomic)
        #endif
        return !progress.finished
    }

    public func batch(_ sql: String) throws -> [String: Any] {
        try call(sql) { scale_batch($0, $1) }
    }

    public func page(_ sql: String, offset: UInt64, limit: UInt32 = 500) throws -> [String: Any] {
        try call(sql) { scale_page($0, $1, offset, limit) }
    }

    private func call(_ sql: String, _ invoke: (UnsafePointer<CChar>, UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?) throws -> [String: Any] {
        guard !sql.utf8.contains(0) else { throw CocoaError(.fileReadCorruptFile) }
        return try directory.path.withCString { path in
            try sql.withCString { statement in
                guard let raw = invoke(path, statement) else {
                    throw CocoaError(.fileReadUnknown)
                }
                defer { scale_free(raw) }
                let data = Data(bytes: raw, count: strlen(raw))
                guard let reply = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                    throw CocoaError(.fileReadCorruptFile)
                }
                guard reply["ok"] as? Bool == true, let result = reply["result"] as? [String: Any] else {
                    throw NSError(domain: "DataSystem.Scale", code: 1,
                                  userInfo: [NSLocalizedDescriptionKey: reply["error"] as? String ?? "SQL error"])
                }
                return result
            }
        }
    }
}
