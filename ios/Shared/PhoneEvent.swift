import Foundation

struct PhoneMeasure: Codable, Equatable, Sendable {
  var metric: String
  var item: String?
  var category: String?
  var value: Double?
  var unit: String?
}

struct PhoneEvent: Codable, Identifiable, Equatable, Sendable {
  var id: String
  var kind: String
  var start: Date
  var end: Date?
  var title: String
  var summary: String
  var details: [String: String] = [:]
  var deleted: Bool = false
  var measures: [PhoneMeasure]?
  var timeZone: String?
}

struct PhoneEntry: Identifiable, Equatable {
  var id: String
  var title: String
  var summary: String
  var start: Date
  var end: Date?
  var apps: [String]
  var area: String
  var project: String
  var goal: String
  var steps: [PhoneStep]
  var kind: String = "mac"
}

struct PhoneStep: Identifiable, Equatable {
  var id: String
  var title: String
  var detail: String
  var start: Date?
  var end: Date?
  var apps: [String]
}

extension PhoneEvent {
  static func transition(_ name: String, action: String, at: Date) -> PhoneEvent {
    let prefix = action == "open" ? "Opened " : action == "close" ? "Closed " : ""
    return PhoneEvent(
      id: "shortcut." + UUID().uuidString, kind: "shortcut." + action, start: at,
      title: prefix + name, summary: "Shortcuts automation · execution time",
      details: ["Activity": name, "Trigger": action, "Observed": at.wireDate])
  }

  var entry: PhoneEntry {
    let area: String
    switch kind {
    case "health.workout": area = "Exercise"
    case "health.sleep": area = "Sleep"
    case "health.sample": area = "Health"
    case "screen_time.hour": area = "Screen Time"
    case "motion.activity": area = "Movement"
    case "location.visit", "location.change": area = "Places"
    case "manual": area = details["Area"] ?? "Personal"
    default: area = "Shortcuts"
    }
    let app = kind == "shortcut.open" || kind == "shortcut.close" ? details["Activity"] : nil
    return PhoneEntry(
      id: id, title: title, summary: summary, start: start, end: end, apps: app.map { [$0] } ?? [],
      area: area, project: details["Project"] ?? "", goal: details["Goal"] ?? "", steps: [],
      kind: kind)
  }
}
