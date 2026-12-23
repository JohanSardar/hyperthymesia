import Foundation

// Exercise the shipping Swift transport against a fresh, isolated hx-server.
@main enum SyncReplay {
  static func main() async throws {
    let dir = URL(fileURLWithPath: CommandLine.arguments[1])
    let link = try PairLink(readLine() ?? "")
    var connection = try await Connection.pair(link)
    connection.reader = readLine() ?? ""
    let url = dir.appending(path: "replay.db")
    let start = try Date("2026-01-01T08:16:14Z", strategy: .iso8601)
    let keys: Set<String> = ["location", "shortcut", "manual"]
    let arrival = PhoneEvent(
      id: "visit.1", kind: "location.visit", start: start, title: "Arrived at the gym",
      summary: "Observed visit",
      details: [
        "Horizontal accuracy (m)": "18", "Place": "Gym", "Latitude": "41.88", "Longitude": "-87.62",
      ])
    var visit = arrival
    visit.end = start.addingTimeInterval(12 * 60)
    visit.title = "Gym visit"
    let events = [
      PhoneEvent(id: "sleep", kind: "health.sleep", start: start, title: "REM", summary: "private"),
      PhoneEvent(
        id: "walk", kind: "motion.activity", start: start, title: "Walk", summary: "private"),
      PhoneEvent(id: "usage", kind: "screen.usage", start: start, title: "App", summary: "private"),
      PhoneEvent(
        id: "x", kind: "shortcut.open", start: start.addingTimeInterval(8), title: "Opened X",
        summary: "Shortcut"),
      PhoneEvent(
        id: "manual", kind: "manual", start: start.addingTimeInterval(11), title: "Water break",
        summary: "Manual"),
    ]
    do {
      let journal = try Journal(url: url)
      try journal.save([arrival])
      let previous = try journal.pending(keys)[0]
      try journal.save([visit] + events)
      try journal.acknowledge(previous)
    }
    let journal = try Journal(url: url)
    let batch = try journal.pending(keys)
    precondition(batch.count == 3 && batch[0].event == visit)
    let payload = try JSONSerialization.data(withJSONObject: batch.map(Connection.compact))
    let text = String(decoding: payload, as: UTF8.self)
    precondition(text.contains("Latitude") && !text.contains("private"))
    let accepted = try await connection.upload(batch)
    let retry = try await connection.upload(batch)
    precondition(accepted == retry && accepted.count == batch.count)
    for row in batch { try journal.acknowledge(row) }
    try journal.save([visit])
    let remaining = try journal.pending(keys)
    precondition(remaining.isEmpty)
    print(
      "5 sources, 3 authorized summaries (\(payload.count) bytes), full location details. Restart, stale acknowledgment and repeated upload passed."
    )
    let moved = try connection.moved(
      to: connection.server.absoluteString.replacingOccurrences(of: "127.0.0.1", with: "localhost"))
    precondition(moved.device == connection.device && moved.token == connection.token)
    precondition(moved.reader == connection.reader && moved.server != connection.server)
    connection = moved
    let pending = try journal.pending(keys)
    precondition(pending.isEmpty)
    print("Moved home with unchanged device, both credentials and zero duplicate deliveries.")
    let range = DateInterval(start: start.addingTimeInterval(-1), duration: 3600)
    let day = try await connection.day(range)
    let entries = try day.project()
    print("Mac day decoded, \(entries.count) interpreted entries.")
    let binary = URL(fileURLWithPath: CommandLine.arguments[2])
    func cli(_ args: [String]) throws -> [String: Any] {
      let process = Process()
      process.executableURL = binary
      process.arguments = ["phone"] + args
      let pipe = Pipe()
      process.standardOutput = pipe
      try process.run()
      let output = pipe.fileHandleForReading.readDataToEndOfFile()
      process.waitUntilExit()
      precondition(process.terminationStatus == 0)
      print(String(decoding: output, as: UTF8.self))
      return try JSONSerialization.jsonObject(with: output) as! [String: Any]
    }
    let list = try cli(["--from", range.start.wireDate, "--to", range.end.wireDate])
    let items = list["events"] as! [[String: Any]]
    precondition(items.count == 3)
    let id = items[0]["evidence"] as! Int
    let detail = ["--detail", String(id)]
    _ = try cli(detail)
    let requests = try await connection.pending()
    precondition(requests.count == 1)
    let revision = try journal.record(requests[0].event_id)!
    try await connection.answer(requests[0], row: revision, details: revision.event.details)
    let answer = try cli(detail)
    precondition(String(describing: answer).contains("Latitude"))
    let record = try await connection.cite(.init(id: id, revision_id: nil))
    precondition(record.contains("Gym visit") && record.contains("Latitude"))
    visit.deleted = true
    try journal.save([visit])
    _ = try await connection.upload(journal.pending(keys))
    let after = try cli(["--from", range.start.wireDate, "--to", range.end.wireDate])
    precondition((after["events"] as? [Any])?.count == 2)
    print("Drilldown, citation, revision and deletion passed.")
    let backlog = try Journal(url: dir.appending(path: "backlog.db"))
    let observations = (0..<301).map {
      PhoneEvent.transition("Maps", action: "open", at: start.addingTimeInterval(Double($0)))
    }
    try backlog.save(observations)
    var total = 0
    var pages = [Int]()
    while true {
      let page = try backlog.pending(keys, page: 128)
      if page.isEmpty { break }
      let replies = try await connection.upload(page)
      precondition(replies.count == page.count)
      try backlog.acknowledge(page)
      total += replies.count
      pages.append(page.count)
    }
    precondition(total == observations.count && pages == [128, 128, 45])
    print("Backlog: \(total) confirmed, pages \(pages).")
  }
}
