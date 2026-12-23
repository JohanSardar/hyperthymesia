import Foundation

enum Samples {
  static func entries(_ day: Date) -> [PhoneEntry] {
    let cal = Calendar.current
    let zero = cal.startOfDay(for: day)
    func event(
      _ minute: Int, _ minutes: Int, _ title: String, _ summary: String, _ area: String,
      _ project: String,
      _ goal: String, _ apps: [String], _ kind: String = "mac"
    ) -> PhoneEntry {
      let start = cal.date(byAdding: .minute, value: minute, to: zero)!
      return PhoneEntry(
        id: "sample.\(minute)", title: title, summary: summary, start: start,
        end: start.addingTimeInterval(Double(minutes * 60)), apps: apps, area: area,
        project: project, goal: goal, steps: [], kind: kind)
    }
    var build = event(
      552, 38, "Built the activity log",
      "Compared entry layouts, then implemented tap-to-expand evidence in SwiftUI. Verified that the activity labels reflow on a narrow screen.",
      "Work", "Hyperthymesia", "Ship the iPhone app", ["T3 Code", "Chrome", "GitHub"])
    build.steps = [
      PhoneStep(
        id: "research", title: "Reviewed disclosure behavior",
        detail: "Read the SwiftUI DisclosureGroup documentation and compared accessibility labels.",
        start: build.start, end: build.start.addingTimeInterval(480), apps: ["Chrome"]),
      PhoneStep(
        id: "implementation", title: "Implemented expandable rows",
        detail: "Updated EntryRow.swift and tested the nested summary.",
        start: build.start.addingTimeInterval(480), end: build.end, apps: ["T3 Code", "GitHub"]),
    ]
    return [
      event(
        0, 418, "6 hr 58 min asleep", "Core, deep and REM sleep recorded.", "Sleep", "Recovery",
        "Rest", [], "health.sleep"),
      event(
        445, 26, "Morning run", "4.1 km along the lakeshore.", "Exercise", "Running", "Endurance",
        [], "health.workout"),
      event(
        489, 18, "Breakfast", "Oatmeal and coffee.", "Personal", "Meals", "Nutrition", [],
        "manual.meal"),
      build,
      event(
        590, 7, "Browsed the X feed", "Read posts about music and film.", "Personal", "Social", "",
        ["X"]),
      event(
        597, 25, "Reviewed the sync changes", "Checked retry behavior and the delivery queue.",
        "Work", "Hyperthymesia", "Ship the iPhone app", ["GitHub", "T3 Code"]),
      event(
        637, 38, "Drafted a newsletter", "Outlined the piece and finished the introduction.",
        "Writing", "Newsletter", "Publish Friday", ["Notes", "Chrome"]),
      event(
        735, 34, "Practiced free throws", "Recorded a basketball workout.", "Exercise",
        "Basketball", "Improve consistency", [], "health.workout"),
    ]
  }
}
