import DeviceActivity
import FamilyControls
import Foundation

// Saves each Screen Time hour, with every app, website and category Apple
// reports, once the owner grants Screen Time data access.
@available(iOS 26.4, *)
enum ScreenTimeFeed {
    private struct Cursor: Codable { var through: Date }

    static func refresh(save: ([PhoneEvent]) -> Bool) async throws {
        guard AuthorizationCenter.shared.authorizationStatus == .approvedWithDataAccess else { return }
        let calendar = Calendar.current
        let now = Date()
        // Reread the previous day too, so late Screen Time updates replace earlier copies.
        let cursor: Cursor? = try SensorCheckpoint.read("screentime")
        let start = cursor.flatMap { calendar.date(byAdding: .day, value: -1, to: calendar.startOfDay(for: $0.through)) }
            ?? .distantPast
        let filter = DeviceActivityFilter(segment: .hourly(during: DateInterval(start: start, end: now)), devices: .init([.iPhone]))
        var events = [PhoneEvent]()
        for try await item in DeviceActivityData.activityData(filteredBy: filter) {
            for hour in await UsageHour.read(item) { events.append(event(hour)) }
        }
        try Task.checkCancellation()
        guard save(events) else { throw SensorError.save }
        try SensorCheckpoint.write(Cursor(through: now), "screentime")
    }

    static func event(_ hour: UsageHour) -> PhoneEvent {
        var details = [String: String]()
        func put(_ key: String, _ value: String) {
            var name = key
            var copy = 2
            while details[name] != nil { name = "\(key) #\(copy)"; copy += 1 }
            details[name] = value
        }
        let totals = hour.totals
        put("Total (s)", seconds(hour.seconds))
        put("Pickups", String(totals.pickups))
        put("Notifications", String(totals.notifications))
        put("Pickups without an app", String(hour.withoutApp))
        if let first = hour.first { put("First pickup", first.wireDate) }
        if let span = hour.longest { put("Longest session", span.start.wireDate + " – " + span.end.wireDate) }
        var used = [(String, TimeInterval)]()
        for group in hour.groups {
            let category = group.category.localizedDisplayName ?? "Uncategorized"
            put("Category: \(category) (s)", seconds(group.duration))
            for app in group.apps {
                let name = app.application.localizedDisplayName ?? app.application.bundleIdentifier ?? "Unnamed app"
                let bundle = app.application.bundleIdentifier.map { " (\($0))" } ?? ""
                put("App: \(name)\(bundle)",
                    "\(seconds(app.totalActivityDuration)) s · \(app.numberOfPickups) pickups · \(app.numberOfNotifications) notifications · \(category)")
                used.append((name, app.totalActivityDuration))
            }
            for site in group.sites {
                let domain = site.webDomain.domain ?? "Unnamed website"
                put("Website: \(domain)", "\(seconds(site.totalActivityDuration)) s · \(category)")
                used.append((domain, site.totalActivityDuration))
            }
        }
        let listed = used.filter { $0.1 > 0 }.sorted { $0.1 > $1.1 }.map { "\($0.0) \(short($0.1))" }
        return PhoneEvent(
            id: "screen_time." + hour.range.start.wireDate, kind: "screen_time.hour",
            start: hour.range.start, end: hour.range.end,
            title: "Screen Time · " + short(hour.seconds),
            summary: listed.isEmpty
                ? "\(totals.pickups) pickups · \(totals.notifications) notifications"
                : listed.joined(separator: ", "),
            details: details)
    }

    private static func seconds(_ value: TimeInterval) -> String { String(Int(value.rounded())) }
    private static func short(_ value: TimeInterval) -> String {
        Duration.seconds(value.rounded()).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .narrow))
    }
}
