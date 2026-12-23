import Foundation

enum Grouping: String, CaseIterable {
    case area = "Area", project = "Project", goal = "Goal"

    func label(_ entry: PhoneEntry) -> String {
        let name: String
        switch self {
        case .area: name = entry.area
        case .project: name = entry.project
        case .goal: name = entry.goal
        }
        return name.isEmpty ? "Unassigned" : name
    }
}

struct EntryLabels: Codable {
    var area: String
    var project: String
    var goal: String

    init(_ entry: PhoneEntry) {
        area = entry.area
        project = entry.project
        goal = entry.goal
    }

    func applying(to entry: PhoneEntry) -> PhoneEntry {
        var updated = entry
        updated.area = area
        updated.project = project
        updated.goal = goal
        return updated
    }

    private static func url(demo: Bool) -> URL {
        URL.applicationSupportDirectory.appending(path: demo ? "demo-labels.json" : "entry-labels.json")
    }

    static func read(demo: Bool) throws -> [String: Self] {
        let path = url(demo: demo)
        guard FileManager.default.fileExists(atPath: path.path) else { return [:] }
        return try JSONDecoder().decode([String: Self].self, from: Data(contentsOf: path))
    }

    static func save(_ labels: [String: Self], demo: Bool) throws {
        let path = url(demo: demo)
        let manager = FileManager.default
        try manager.createDirectory(at: path.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(labels).write(to: path, options: [.atomic, .completeFileProtection])
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var saved = path
        try saved.setResourceValues(values)
    }
}

extension PhoneEntry {
    var interval: DateInterval? {
        guard let end, end > start else { return nil }
        return DateInterval(start: start, end: end)
    }

    func overlaps(_ bounds: DateInterval) -> Bool {
        guard start < bounds.end else { return false }
        return interval.map { $0.end > bounds.start } ?? (start >= bounds.start)
    }

    func matches(_ query: String) -> Bool {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !term.isEmpty else { return true }
        let fields = [title, summary, area, project, goal] + apps
        return fields.contains { $0.localizedStandardContains(term) } ||
            steps.contains { step in
                ([step.title, step.detail] + step.apps).contains { $0.localizedStandardContains(term) }
            }
    }
}

extension Array where Element == PhoneEntry {
    /// Union of recorded intervals. Concurrent observations count once.
    func coverage(in bounds: DateInterval) -> TimeInterval {
        var cursor = bounds.start
        var total: TimeInterval = 0
        for entry in sorted(by: { $0.start < $1.start }) {
            guard let interval = entry.interval else { continue }
            let end = Swift.min(bounds.end, interval.end)
            guard end > cursor else { continue }
            total += Swift.max(0, end.timeIntervalSince(Swift.max(cursor, interval.start)))
            cursor = end
        }
        return total
    }
}

func elapsed(_ interval: TimeInterval) -> String {
    let units: Set<Duration.UnitsFormatStyle.Unit> = interval < 60 ? [.seconds] : [.hours, .minutes]
    return Duration.seconds(interval).formatted(.units(allowed: units,
                                               width: .narrow, fractionalPart: .hide(rounded: .down)))
}

func clock(_ date: Date) -> String {
    date.formatted(date: .omitted, time: .shortened)
}
