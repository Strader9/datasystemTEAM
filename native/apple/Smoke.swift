import Foundation

@main
struct AppleSmoke {
    static func main() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let path = root.appendingPathComponent("测试")
        let mark = root.appendingPathComponent("resume.json")
        let db = try ScaleDatabase(directory: path)
        defer { try? FileManager.default.removeItem(at: root) }
        _ = try db.execute("CREATE TABLE t(id INT PRIMARY KEY, label TEXT)")
        for n in 1...3 {
            _ = try db.request("INSERT INTO t VALUES(?,?)", params: [n,"苹果🍏"])
        }
        let sql = "SELECT id,label FROM t ORDER BY id"
        var ids = [Int]()
        enum Interrupted: Error { case stopped }
        do {
            try db.consumePage(sql, checkpoint: mark, limit: 1) { _ in throw Interrupted.stopped }
            fatalError("consumer error lost")
        } catch Interrupted.stopped {
            precondition(!FileManager.default.fileExists(atPath: mark.path))
        }
        let first = try db.consumePage(sql, checkpoint: mark, limit: 1) { rows in
            ids.append(rows[0][0] as! Int)
        }
        precondition(first)
        let reopened = try ScaleDatabase(directory: path)
        let last = try reopened.consumePage(sql, checkpoint: mark) { rows in
            ids += rows.map { $0[0] as! Int }
        }
        precondition(!last && ids == [1,2,3])
        try reopened.consumePage(sql, checkpoint: mark) { _ in fatalError("replayed completed job") }
        print("Swift native resume passed")
    }
}
