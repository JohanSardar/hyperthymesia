import Foundation
import SQLite3

enum JournalError: LocalizedError {
  case database(String)
  case invalid(String)
  var errorDescription: String? {
    switch self {
    case .database(let s), .invalid(let s): return s
    }
  }
}

struct Revision {
  let event: PhoneEvent
  let revision: String
  let observed: Date
  let sent: Bool
}

// One row per observation. The pending flag and revision are committed with the
// observation, so a crash cannot strand a new entry or acknowledge a newer edit.
final class Journal {
  private let db: OpaquePointer
  private let encoder = JSONEncoder()
  private let decoder = JSONDecoder()
  private let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

  init(url: URL) throws {
    var handle: OpaquePointer?
    guard sqlite3_open(url.path, &handle) == SQLITE_OK, let handle else {
      sqlite3_close(handle)
      throw JournalError.database("The phone journal could not be opened.")
    }
    db = handle
    encoder.outputFormatting = [.sortedKeys]
    try execute(
      """
      CREATE TABLE IF NOT EXISTS events(
        id TEXT PRIMARY KEY, revision TEXT NOT NULL, observed REAL NOT NULL,
        event TEXT NOT NULL, sent INTEGER NOT NULL, start REAL NOT NULL, end REAL, source TEXT);
      CREATE INDEX IF NOT EXISTS events_start ON events(start);
      CREATE INDEX IF NOT EXISTS pending ON events(source, sent);
      """)
    // Older builds kept movement and health unshareable. Give those rows their source now.
    var legacy = [(String, String)]()
    try run("SELECT id,event FROM events WHERE source IS NULL", []) { s in
      let data = Data(bytes: sqlite3_column_text(s, 1), count: Int(sqlite3_column_bytes(s, 1)))
      if let kind = try? decoder.decode(PhoneEvent.self, from: data).shareKind {
        legacy.append((String(cString: sqlite3_column_text(s, 0)), kind))
      }
    }
    try transaction {
      for (id, kind) in legacy { try run("UPDATE events SET source=? WHERE id=?", [kind, id]) }
    }
  }
  deinit { sqlite3_close(db) }
  private var failure: JournalError { .database(String(cString: sqlite3_errmsg(db))) }
  private func execute(_ sql: String) throws {
    guard sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else { throw failure }
  }
  private func run(_ sql: String, _ args: [String?], row: (OpaquePointer) throws -> Void = { _ in })
    throws
  {
    var statement: OpaquePointer?
    guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK, let statement else {
      throw failure
    }
    defer { sqlite3_finalize(statement) }
    for (i, arg) in args.enumerated() {
      guard sqlite3_bind_text(statement, Int32(i + 1), arg, -1, transient) == SQLITE_OK else {
        throw failure
      }
    }
    while true {
      switch sqlite3_step(statement) {
      case SQLITE_ROW: try row(statement)
      case SQLITE_DONE: return
      default: throw failure
      }
    }
  }
  func save(_ events: [PhoneEvent]) throws {
    try transaction {
      for event in events {
        guard event.end.map({ $0 >= event.start }) ?? true else {
          throw JournalError.invalid("End precedes start.")
        }
        let json = String(decoding: try encoder.encode(event), as: UTF8.self)
        try run(
          """
          INSERT INTO events VALUES(?,?,?,?,0,?,?,?)
          ON CONFLICT(id) DO UPDATE SET revision=excluded.revision, observed=max(excluded.observed,events.observed+0.001),
          event=excluded.event, sent=0, start=excluded.start, end=excluded.end, source=excluded.source
          WHERE events.event <> excluded.event
          """,
          [
            event.id, UUID().uuidString, String(Date.now.timeIntervalSince1970), json,
            String(event.start.timeIntervalSince1970),
            event.end.map { String($0.timeIntervalSince1970) }, event.shareKind,
          ])
      }
    }
  }
  private func transaction(_ body: () throws -> Void) throws {
    try execute("BEGIN IMMEDIATE")
    do {
      try body()
      try execute("COMMIT")
    } catch {
      try? execute("ROLLBACK")
      throw error
    }
  }
  private func rows(_ condition: String, _ args: [String], page: Int? = nil) throws -> [Revision] {
    var records = [Revision]()
    try run(
      "SELECT event,revision,observed,sent FROM events WHERE " + condition + " ORDER BY start,id"
        + (page.map { " LIMIT \($0)" } ?? ""),
      args
    ) { s in
      let data = Data(bytes: sqlite3_column_text(s, 0), count: Int(sqlite3_column_bytes(s, 0)))
      records.append(
        Revision(
          event: try decoder.decode(PhoneEvent.self, from: data),
          revision: String(cString: sqlite3_column_text(s, 1)),
          observed: Date(timeIntervalSince1970: sqlite3_column_double(s, 2)),
          sent: sqlite3_column_int(s, 3) == 1))
    }
    return records
  }
  func entries(_ range: DateInterval) throws -> [PhoneEvent] {
    let start = String(range.start.timeIntervalSince1970)
    return try rows(
      "start < ? AND (start >= ? OR end > ?)",
      [String(range.end.timeIntervalSince1970), start, start]
    )
    .compactMap { $0.event.deleted ? nil : $0.event }
  }
  func record(_ id: String) throws -> Revision? { try rows("id=?", [id]).first }
  func pendingCount(_ kinds: Set<String>) throws -> Int {
    guard !kinds.isEmpty else { return 0 }
    let slots = kinds.map { _ in "?" }.joined(separator: ",")
    var count = 0
    try run("SELECT count(*) FROM events WHERE sent=0 AND source IN (\(slots))", Array(kinds)) {
      count = Int(sqlite3_column_int64($0, 0))
    }
    return count
  }
  func pending(_ kinds: Set<String>, page: Int? = nil) throws -> [Revision] {
    if kinds.isEmpty { return [] }
    let slots = kinds.map { _ in "?" }.joined(separator: ",")
    return try rows("sent=0 AND source IN (\(slots))", Array(kinds), page: page)
  }
  func acknowledge(_ rows: [Revision]) throws {
    try transaction { for row in rows { try acknowledge(row) } }
  }
  func acknowledge(_ rev: Revision) throws {
    try run("UPDATE events SET sent=1 WHERE id=? AND revision=?", [rev.event.id, rev.revision])
  }
  func resetDelivery() throws { try execute("UPDATE events SET sent=0 WHERE source IS NOT NULL") }
}

extension PhoneEvent {
  var shareKind: String? {
    switch kind {
    case "location.visit", "location.change": "location"
    case "shortcut.open", "shortcut.close", "shortcut.event": "shortcut"
    case "manual": "manual"
    case "motion.activity": "motion"
    case "health.sleep", "health.workout", "health.sample", "health.hour": "health"
    case "screen_time.hour": "screen_time"
    default: nil
    }
  }
}
