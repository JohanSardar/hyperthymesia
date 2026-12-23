import Foundation

// Replays synthetic inputs against the shipping parsers, region geometry,
// journal and wire formatter. No user location or device APIs are queried.
@main enum SensorReplay {
    static func main() throws {
        var morning = UsageTotals(seconds: 1120, pickups: 2)
        morning.addApp(pickups: 3, notifications: 13)
        morning.addApp(pickups: 1, notifications: 7)
        let afternoon = UsageTotals(seconds: 482, pickups: 1)
        precondition(morning + afternoon == UsageTotals(seconds: 1602, pickups: 7, notifications: 20))
        print("PASS synthetic Screen Time counts · 2 hours, 2 apps, 7 pickups, 20 notifications, 1602 seconds")
        do {
        let open = PhoneEvent.transition("Maps", action: "open", at: Date())
        let closed = PhoneEvent.transition("Maps", action: "close", at: open.start.addingTimeInterval(8))
        precondition(open.end == nil && closed.end == nil && open.entry.apps == ["Maps"] && open.id != closed.id)
        print("PASS Shortcuts · open and close preserve point times without fabricated duration")
        }

        print("Synthetic sensor data · native Swift parsing, Core Location geometry, SQLite journal and wire encoding")
        let directory = URL(fileURLWithPath: CommandLine.arguments[1])
        let file = directory.appending(path: "events.sqlite")
        let route = try XMLDocument(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))
        let nodes = try route.nodes(forXPath: "//*[local-name()='wpt']") as! [XMLElement]
        let points = try nodes.map { point in
            let date = try Date(point.elements(forLocalName: "time", uri: point.uri).first!.stringValue!, strategy: .iso8601)
            return (date, PlaceObservation(
                latitude: Double(point.attribute(forName: "lat")!.stringValue!)!,
                longitude: Double(point.attribute(forName: "lon")!.stringValue!)!, accuracy: 9
            ))
        }
        let origin = points.first!.0
        let places = [KnownPlace(name: "Park", radius: 75, latitude: 41.879, longitude: -87.62),
                      KnownPlace(name: "Gym", radius: 75, latitude: 41.887, longitude: -87.62)]
        let changes = points.map { $0.1.significantUpdate(at: $0.0, places: places) }
        precondition(points.map { $0.1.nearby(places) } == ["Park", nil, nil, "Gym", "Gym", nil])
        let (arrival, gym) = points[3]
        let departure = points[4].0
        let open = gym.visit(arrival: arrival, departure: .distantFuture, places: places)!
        let closed = gym.visit(arrival: arrival, departure: departure, places: places)!
        let orphan = gym.visit(arrival: .distantPast, departure: departure, places: places)!
        precondition(open.id == closed.id && open.end == nil && closed.end == departure)
        precondition(orphan.start == departure && orphan.end == nil && orphan.id != closed.id)
        precondition(gym.visit(arrival: .distantPast, departure: .distantFuture, places: places) == nil)
        let revision: Revision
        do {
            let journal = try Journal(url: file)
            try journal.save(changes + [open])
            revision = try journal.record(open.id)!
        }
        let journal = try Journal(url: file)
        try journal.save([closed])
        try journal.acknowledge(revision)
        let amended = try journal.record(open.id)!
        precondition(!amended.sent && amended.event == closed && amended.revision != revision.revision)
        try journal.save([closed])
        let retry = try journal.record(open.id)!
        precondition(retry.revision == amended.revision)
        print("PASS GPX \(points.count) points · Park → Gym → return · open visit amended after restart · late acknowledgment and duplicate replay")

        func when(_ seconds: Double) -> Date { origin.addingTimeInterval(seconds) }
        func motion(_ t: Double, _ states: [String], _ confidence: String = "High") -> MotionChange {
            MotionChange(date: when(t), states: states, confidence: confidence)
        }
        var cursor = MotionCursor(through: origin)
        let batch = cursor.consume([
            motion(-50, ["Stationary"]), motion(4, ["Walking"]), motion(5, ["Walking"], "Low"),
            motion(8, ["Stationary", "Vehicle"])
        ], from: origin, to: when(15))
        precondition(batch.count == 3 && batch[0].start == origin)
        precondition(batch[1].end == when(8) && batch[1].details["Confidence"] == "Mixed")
        try journal.save(batch)
        let saved = try JSONEncoder().encode(cursor)
        var resumed = try JSONDecoder().decode(MotionCursor.self, from: saved)
        let more = resumed.consume([motion(8, ["Stationary", "Vehicle"]), motion(25, ["Cycling"])],
                                   from: when(15), to: when(30))
        precondition(more.first!.id == batch.last!.id && more.first!.end == when(25))
        try journal.save(more)
        let gap = resumed.consume([motion(90, ["Walking"])], from: when(90), to: when(99))
        precondition(gap.first!.end == when(30) && gap.last!.start == when(90))
        try journal.save(gap)
        let missing = resumed.consume([], from: when(99), to: when(140))
        precondition(missing.count == 1 && missing.first?.end == when(99) && resumed.current == nil)
        try journal.save(missing)
        print("PASS motion · retained 4-second walk · mixed confidence · simultaneous states · paused interval and empty history excluded")

        let first = SleepSlice.sessions([
            .init(start: when(-1200), end: when(-100), phase: .inBed),
            .init(start: when(-1000), end: when(-700), phase: .rem),
            .init(start: when(-1000), end: when(-700), phase: .asleep),
            .init(start: when(-700), end: when(-300), phase: .deep),
            .init(start: when(-300), end: when(-200), phase: .awake)
        ])
        precondition(first.count == 1 && first.values.first!.details["Asleep (s)"] == "700.0")
        try journal.save(Array(first.values))
        let next = SleepSlice.sessions([.init(start: when(-990), end: when(-750), phase: .core)])
        let revisions = SleepSlice.revisions(from: first, to: next)
        precondition(revisions.count == 2 && revisions.first!.deleted)
        try journal.save(revisions)
        let corrected = try journal.entries(DateInterval(start: when(-1300), end: origin))
        precondition(corrected.count == 1 && corrected.first == next.values.first)
        print("PASS sleep · overlapping sources, REM, in-bed and awake intervals · late correction supersedes prior session")

        // Only the sources asked for are queued.
        let queue = try journal.pending(["location"])
        precondition(queue.count == changes.count + 1 && queue.allSatisfy { $0.event.shareKind == "location" })
        let encoded = try JSONSerialization.data(withJSONObject: queue.map(Connection.compact))
        let text = String(decoding: encoded, as: UTF8.self)
        // Sharing a source sends its details too, as Settings says.
        precondition(text.contains("Gym") && text.contains("Latitude"))
        let others = try journal.pending(["motion", "health"])
        precondition(!others.isEmpty)
        print("PASS compact sync · \(queue.count) location events with their details · other sources stay queued")
    }
}
