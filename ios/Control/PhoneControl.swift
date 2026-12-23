import FamilyControls
import Foundation
import ManagedSettings
import UserNotifications

/// Keeps this phone's blocked apps the way its server says they should be. The app
/// and the notification extension both run this, so a change arrives either way.
enum PhoneControl {
  struct App: Codable {
    let id: String
    let name: String
  }
  struct PushAddress: Codable, Equatable {
    let token: String
    let topic: String
    let sandbox: Bool
  }
  /// Changes made on this phone that the server has not heard about yet.
  struct ByHand: Codable, Equatable {
    var blocked = Set<String>()
    var unblocked = Set<String>()
    var at: String
  }
  /// An updated app reads what the last version saved, so any new field is optional.
  private struct Saved: Codable {
    /// The server's version that is in effect here.
    var applied = 0
    /// The newest version the owner has been notified about.
    var notified = 0
    var byHand: ByHand?
    var push: PushAddress?
    var names = [String: String]()
    /// Whether Screen Time access was on when the app last ran.
    var access: Bool?
  }
  private struct Report: Encodable {
    let applied: Int
    let blocked: Set<String>
    let problem: String?
    let by_hand: ByHand?
    let since: Int
    let time_zone: String
    let push: PushAddress?
  }
  private struct Wanted: Decodable {
    let version: Int
    let blocked: [App]
    let changes: [Change]
  }
  private struct Change: Decodable {
    let id: Int
    let kind: String
    let apps: [App]
    let asked_by: String
  }
  struct Notice {
    let id: String
    let title: String
    let body: String
    var content: UNMutableNotificationContent {
      let content = UNMutableNotificationContent()
      content.title = title
      content.body = body
      return content
    }
  }

  private static let store = ManagedSettingsStore(named: .init("hyperthymesia.block"))
  private static let item = KeychainItem<Saved>(account: "control")

  static var blocked: Set<String> {
    Set((store.application.blockedApplications ?? []).compactMap(\.bundleIdentifier))
  }
  static func name(_ id: String) -> String { (try? item.read())?.names[id] ?? id }

  private static func set(_ ids: Set<String>) {
    store.application.blockedApplications =
      ids.isEmpty ? nil : Set(ids.map { Application(bundleIdentifier: $0) })
  }

  /// Only the app can ask. In an extension iOS always answers "not determined".
  static func screenTimeAccess() async -> Bool {
    let center = AuthorizationCenter.shared
    // Right after launch iOS may not have reported the saved answer yet.
    for _ in 0..<20 where center.authorizationStatus == .notDetermined {
      try? await Task.sleep(for: .milliseconds(100))
    }
    if #available(iOS 26.4, *), center.authorizationStatus == .approvedWithDataAccess { return true }
    return center.authorizationStatus == .approved
  }

  /// Change the blocks here, on the owner's word. The next check-in tells the server.
  static func byHand(block ids: Set<String> = [], unblock gone: Set<String> = []) throws {
    var saved = try item.read() ?? Saved()
    var hand = saved.byHand ?? ByHand(at: "")
    hand.blocked = hand.blocked.subtracting(gone).union(ids)
    hand.unblocked = hand.unblocked.subtracting(ids).union(gone)
    hand.at = Date().wireDate
    saved.byHand = hand
    try item.save(saved)
    set(blocked.subtracting(gone).union(ids))
  }

  static func remember(_ push: PushAddress?) throws {
    var saved = try item.read() ?? Saved()
    guard saved.push != push else { return }
    saved.push = push
    try item.save(saved)
  }

  /// A new server starts from what is blocked here now.
  static func forget() throws {
    var saved = Saved()
    saved.push = try item.read()?.push
    try item.save(saved)
  }

  /// Tell the server what is blocked, do what it wants, and repeat until both agree.
  /// Returns what to tell the owner, if agents changed something. `pushed` is the
  /// version that woke the extension: its notification must describe that change.
  static func checkIn(_ connection: Connection, pushed: Int? = nil) async throws -> Notice? {
    let access =
      if pushed == nil { await screenTimeAccess() } else { try item.read()?.access ?? false }
    let since = min(try item.read()?.notified ?? 0, pushed.map { $0 - 1 } ?? .max)
    for _ in 0..<10 {
      let sent = try item.read() ?? Saved()
      let now = access ? blocked : []
      let report = Report(
        applied: sent.applied, blocked: now, problem: access ? nil : "screen_time_off",
        by_hand: sent.byHand, since: since, time_zone: TimeZone.current.identifier,
        push: sent.push)
      let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(report))
      let wanted = try JSONDecoder().decode(
        Wanted.self,
        from: await connection.request(
          "v1/phone/\(connection.device)/control", body: body as? [String: Any], timeout: 8))

      var saved = try item.read() ?? Saved()
      // The app and extension can be in flight together. Discard an obsolete
      // reply before it can undo a newer checkpoint or a local edit.
      guard try KeychainItem.connection.read()?.device == connection.device else { return nil }
      guard saved.applied == sent.applied, wanted.version >= saved.applied,
        saved.byHand == sent.byHand, saved.push == sent.push else { continue }
      saved.byHand = nil
      saved.access = access
      let ids = Set(wanted.blocked.map(\.id))
      let settled = sent.applied == wanted.version && (!access || now == ids)
      if !settled && access { set(ids) }
      saved.applied = wanted.version
      saved.names = Dictionary(
        wanted.blocked.map { ($0.id, $0.name) }, uniquingKeysWith: { $1 })
      if settled { saved.notified = max(saved.notified, wanted.version) }
      try item.save(saved)
      if settled { return notice(wanted.changes, blocked: ids, access: access) }
    }
    throw JournalError.invalid("The blocked apps keep changing.")
  }

  private static func notice(_ changes: [Change], blocked: Set<String>, access: Bool) -> Notice? {
    guard let last = changes.last else { return nil }
    let did = { (change: Change, what: String) in
      access
        ? "\(change.asked_by) \(change.kind)ed \(what)"
        : "\(change.asked_by) could not \(change.kind) \(what)"
    }
    let list = { (apps: [App]) in apps.map(\.name).formatted(.list(type: .and)) }
    let title: String
    var body: [String]
    // A single wake can carry several requests. Only the final setting
    // for each app was applied. Keep the earlier requests attributed too.
    var later = Set<String>()
    var lines = [String]()
    for change in changes.reversed() {
      let current = change.apps.filter {
        !later.contains($0.id) && blocked.contains($0.id) == (change.kind == "block")
      }
      let replaced = change.apps.filter { app in !current.contains { $0.id == app.id } }
      if !current.isEmpty { lines.append(did(change, list(current))) }
      if !replaced.isEmpty {
        lines.append("\(change.asked_by)’s request to \(change.kind) \(list(replaced)) was superseded.")
      }
      later.formUnion(change.apps.map(\.id))
    }
    if changes.count > 1 || last.apps.contains(where: { blocked.contains($0.id) != (last.kind == "block") }) {
      title = lines.first ?? "Blocked apps"
      body = Array(lines.dropFirst())
    } else if last.apps.count > 1 {
      // A title has room for one name. The rest go below it.
      title = did(last, "\(last.apps.count) apps")
      body = [list(last.apps)]
    } else {
      title = did(last, list(last.apps))
      body = []
    }
    if !access {
      body.append("Turn on Screen Time access in Hyperthymesia.")
    } else if last.kind == "block" && last.apps.contains(where: { blocked.contains($0.id) }) {
      body.append("Unblock in Hyperthymesia settings.")
    }
    return Notice(id: "control-\(last.id)", title: title, body: body.joined(separator: "\n"))
  }
}
