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
                        generation: String? = nil) throws -> [String: Any] {
        var payload: [String: Any] = ["sql": sql, "params": params, "offset": offset]
        if let limit = limit { payload["limit"] = limit }
        if let rowBytes = rowBytes { payload["row_bytes"] = rowBytes }
        if let generation = generation { payload["generation"] = generation }
        let data = try JSONSerialization.data(withJSONObject: payload)
        return try call(String(decoding: data, as: UTF8.self)) { scale_request($0, $1) }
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
