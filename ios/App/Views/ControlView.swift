import FamilyControls
import Ghoul
import ManagedSettings
import SwiftUI

struct ControlView: View {
  @ObservedObject private var block = AppBlock.shared
  @ObservedObject private var authorization = AuthorizationCenter.shared
  @Environment(\.scenePhase) private var phase

  private var saved: PhoneControl.Saved { block.saved }
  private var access: Bool { authorization.authorizationStatus.permitsReports }
  private var apps: [String] {
    let pending = Set(saved.names.keys).subtracting(saved.byHand?.unblocked ?? [])
    return pending.union(block.blocked).sorted { (saved.names[$0] ?? $0) < (saved.names[$1] ?? $1) }
  }

  var body: some View {
    let rules = saved.rules ?? []
    let history = saved.history ?? []
    let tokens = (try? Targets.item.read()) ?? Targets()
    let ids = apps
    ScrollView {
      LazyVStack(alignment: .leading, spacing: GhoulSpace.large) {
        if !access {
          Label("Screen Time access is off", systemImage: "hourglass.badge.minus")
            .font(.headline)
          Text("Enforcement can’t be verified. You can still undo saved requests.").detail()
        }
        if saved.byHand != nil || !(saved.undo ?? []).isEmpty {
          Label("Undone here. Waiting to sync.", systemImage: "arrow.triangle.2.circlepath")
            .font(.subheadline).foregroundStyle(GhoulColor.accent)
        } else if let note = block.note {
          Label(note, systemImage: "exclamationmark.circle").detail()
        }

        if ids.isEmpty && rules.isEmpty {
          Label("No controls set by this app", systemImage: "checkmark.shield")
            .font(.headline).foregroundStyle(GhoulColor.ink)
        } else {
          GhoulAction("Undo All") { block.undo(apps: Set(ids), rules: Set(rules.map(\.id))) }
            .accessibilityHint("Remove all Screen Time settings and schedules on this phone.")
        }
        if !ids.isEmpty {
          heading("Apps · \(ids.count)")
          Text(
            "Screen Time hides apps without deleting them. A setting can exist even when the app isn’t installed."
          ).detail()
          ForEach(ids, id: \.self) { id in
            let actor = history.last { $0.kind == "block" && $0.apps.contains { $0.id == id } }
            let name = saved.names[id] ?? id
            let active = access && block.blocked.contains(id)
            ControlRow(
              title: name, detail: active ? "Set to hidden" : "Not verified", actor: actor,
              verified: active ? saved.verifiedApps?[id] : nil
            ) {
              block.undo(apps: [id])
            }
          }
        }
        if !rules.isEmpty {
          heading("Rules and limits")
          ForEach(rules) { rule in
            RuleRow(
              rule: rule, store: rule.store, access: access, tokens: tokens,
              receipt: saved.receipts?[rule.id]
            ) {
              block.undo(rules: [rule.id])
            }
          }
        }
        if !history.isEmpty {
          heading("History")
          ForEach(history.reversed(), id: \.historyID) { change in
            VStack(alignment: .leading, spacing: GhoulSpace.tiny) {
              if change.apps.count > 1 {
                GhoulDisclosure {
                  Text(change.summary)
                } detail: {
                  Text(change.apps.map(\.name).joined(separator: "\n")).detail()
                }
              } else {
                Text(change.summary).font(.body)
              }
              attribution(change)
            }.accessibilityElement(children: change.apps.count > 1 ? .contain : .combine)
            Divider()
          }
        }
      }
      .padding(GhoulSpace.large)
      .foregroundStyle(GhoulColor.ink)
    }
    .background(GhoulColor.canvas)
    .navigationTitle("Control")
    .onAppear { block.refresh() }
    .onChange(of: phase) { if phase == .active { block.refresh() } }
    .onChange(of: authorization.authorizationStatus) { block.refresh() }
    .refreshable {
      block.refresh()
      if let connection = PhoneStore.shared.connection { await block.checkIn(connection) }
    }
  }

  private func heading(_ title: String) -> some View {
    Text(title).font(.title2.bold()).padding(.top, GhoulSpace.small).accessibilityAddTraits(
      .isHeader)
  }
}

private struct RuleRow: View {
  let rule: ControlChange
  @ObservedObject var store: ManagedSettingsStore
  let access: Bool
  let tokens: Targets
  let receipt: Receipt?
  let undo: () -> Void

  var body: some View {
    let active = access && (try? rule.settings(tokens, write: false, source: store)) == true
    let scheduled = access && rule.timed && rule.monitoring
    let status =
      active
      ? "Setting active"
      : scheduled
        ? "Monitoring · not active"
        : receipt?.ok == false || receipt?.ended == true
          ? receipt?.message ?? "Unavailable" : "Not verified"
    ControlRow(
      title: rule.title,
      detail: [rule.timing, status].filter { !$0.isEmpty }.joined(separator: "\n"), actor: rule,
      verified: active ? try? rule.verifiedAt.read() : nil, undo: undo)
  }
}

private struct ControlRow: View {
  let title: String
  let detail: String
  let actor: ControlChange?
  let verified: Date?
  let undo: () -> Void
  @Environment(\.dynamicTypeSize) private var textSize

  var body: some View {
    let layout =
      textSize.isAccessibilitySize
      ? AnyLayout(VStackLayout(alignment: .leading, spacing: GhoulSpace.small))
      : AnyLayout(HStackLayout(alignment: .top, spacing: GhoulSpace.medium))
    layout {
      VStack(alignment: .leading, spacing: GhoulSpace.tiny) {
        Text(title).font(.headline)
        Text(detail).detail()
        if let actor { attribution(actor, verified: verified) }
      }.frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
      GhoulAction("Undo", action: undo).fixedSize(horizontal: true, vertical: true)
        .accessibilityLabel("Undo \(title)")
    }
    Divider()
  }
}

private func attribution(_ change: ControlChange, verified: Date? = nil) -> some View {
  let name = change.asked_by ?? "You"
  let when: String
  if let verified {
    when = "Verified " + verified.formatted(date: .abbreviated, time: .shortened)
  } else {
    let date =
      (try? Date(change.at, strategy: .iso8601))?.formatted(date: .abbreviated, time: .shortened)
      ?? change.at
    when = change.kind == "undo" ? date : "Requested " + date
  }
  return Text("\(name) · \(when)").detail()
}

extension View {
  fileprivate func detail() -> some View {
    font(.subheadline).foregroundStyle(GhoulColor.secondary).fixedSize(
      horizontal: false, vertical: true)
  }
}

extension ControlChange {
  // Active rules and history share the same action IDs in this lazy stack.
  fileprivate var historyID: String { "history-\(id)" }
  fileprivate var title: String {
    guard let settings = object["settings"] as? [String: Any] else { return "Screen Time" }
    let names = [
      "domains": "Websites", "hide": "Hide", "categories": "App categories",
      "webCategories": "Website categories",
      "shieldApps": "Shield apps", "shieldDomains": "Shield websites", "exceptApps": "Except apps",
      "exceptSites": "Except sites", "exceptDomains": "Except domains",
    ]
    return settings.keys.sorted().map { key in
      let name =
        names[key]
        ?? key.replacingOccurrences(
          of: "([a-z])([A-Z])", with: "$1 $2", options: .regularExpression
        ).capitalized
      if let list = settings[key] as? [String] {
        return "\(name) · \(list == ["*"] ? "All" : list.formatted(.list(type:.and)))"
      }
      if let flag = settings[key] as? Bool { return "\(name) · \(flag ? "On" : "Off")" }
      return "\(name) · \(settings[key].map(String.init(describing:)) ?? "")"
    }.joined(separator: "\n")
  }
  fileprivate var timing: String {
    guard let rule = try? JSONDecoder().decode(Rule.self, from: data) else { return "" }
    var parts = [String]()
    if let limit = rule.threshold { parts.append("After \(limit.minutes) min") }
    if let s = rule.schedule {
      func clock(_ raw: String) -> String {
        let parser = DateFormatter()
        parser.locale = Locale(identifier: "en_US_POSIX")
        let dated = raw.contains("T")
        parser.dateFormat = dated ? "yyyy-MM-dd'T'HH:mm" : "HH:mm"
        guard let date = parser.date(from: raw) else { return raw }
        return date.formatted(date: dated ? .abbreviated : .omitted, time: .shortened)
      }
      parts.append("\(clock(s.start)) – \(clock(s.end)) · \(s.repeats ? "Repeating" : "Once")")
    } else if rule.threshold != nil {
      parts.append("Daily")
    }
    return parts.joined(separator: " · ")
  }
  fileprivate var summary: String {
    let names = apps.count > 1 ? "\(apps.count) apps" : apps.first?.name ?? ""
    switch kind {
    case "block": return "Requested hiding \(names)"
    case "unblock": return "Requested restoring \(names)"
    case "rule": return "Requested \(title)"
    case "health":
      let type = (object["type"] as? String ?? "Health entry")
        .replacingOccurrences(of: "([a-z])([A-Z])", with: "$1 $2", options: .regularExpression)
      return object["delete_uuid"] == nil
        ? "Requested saving \(type)" : "Requested deleting \(type)"
    case "undo":
      let count = (object["remove"] as? [Int])?.count ?? 0
      let rules = count == 1 ? "1 rule" : "\(count) rules"
      return "Undid "
        + [names, count > 0 ? rules : ""].filter { !$0.isEmpty }.formatted(.list(type: .and))
    default: return "Requested removing Screen Time controls"
    }
  }
}
