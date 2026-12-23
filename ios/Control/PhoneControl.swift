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
    var times: [String: String]?
    var at: String
  }
  /// An updated app reads what the last version saved, so any new field is optional.
  struct Saved: Codable {
    /// The server's version that is in effect here.
    var applied = 0
    /// The newest version the owner has been notified about.
    var notified = 0
    var byHand: ByHand?
    var push: PushAddress?
    var names = [String: String]()
    /// Whether Screen Time access was on when the app last ran.
    var access: Bool?
    var verifiedApps: [String: Date]?
    var rules: [ControlChange]?
    var history: [ControlChange]?
    var undo: Set<Int>?
    var stopping: [ControlChange]?
    var receipts: [Int: Receipt]?
  }
  private struct Report: Encodable {
    let undo: Set<Int>?
    let receipts: [String: Receipt]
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
    let changes: [ControlChange]
    let rules: [ControlChange]?
    let pending: [ControlChange]?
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
  static let item = KeychainItem<Saved>(account: "control")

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
    if #available(iOS 26.4, *), center.authorizationStatus == .approvedWithDataAccess {
      return true
    }
    return center.authorizationStatus == .approved
  }

  // The app, monitor and notification service can run concurrently. Keep
  // network waits and HealthKit authorization outside this cross-process lock.
  static let changed = "org.hyperthymesia.phone-control.changed"

  static func announce() {
    CFNotificationCenterPostNotification(
      CFNotificationCenterGetDarwinNotifyCenter(),
      CFNotificationName(changed as CFString), nil, nil, true)
  }

  static func locked<T>(_ file: String = "reconcile.lock", _ body: () throws -> T) throws -> T {
    guard
      let dir = FileManager.default.containerURL(
        forSecurityApplicationGroupIdentifier: "group.com.johansardar.hyperthymesia")
    else {
      #if targetEnvironment(simulator)
        return try body()
      #else
        throw JournalError.invalid("The shared phone control container is unavailable.")
      #endif
    }
    let fd = open(dir.appending(path: file).path, O_RDWR | O_CREAT, 0o600)
    guard fd >= 0 else { throw JournalError.invalid("Cannot open the phone control lock.") }
    defer { close(fd) }
    guard flock(fd, LOCK_EX) == 0 else { throw JournalError.invalid("Cannot lock phone control.") }
    defer { flock(fd, LOCK_UN) }
    return try body()
  }

  // Journal first. A kill at any point before cleanup is retried locally,
  // even if the app opens with no connection to the server.
  static func recover() throws {
    try locked {
      guard var saved = try item.read() else { return }
      if let byHand = saved.byHand, !blocked.isDisjoint(with: byHand.unblocked) {
        set(blocked.subtracting(byHand.unblocked))
      }
      if let stopping = saved.stopping {
        for rule in stopping { rule.stop() }
        saved.stopping = nil
        try item.save(saved)
      }
    }
  }

  // Starting/stopping a schedule can synchronously wait for the monitor.
  // Publish membership under a separate lock and release it before calling iOS.
  private static func publish(_ saved: Saved) throws {
    try locked("callbacks.lock") { try item.save(saved) }
    announce()
  }

  static func undo(apps: Set<String>, rules: Set<Int>) throws {
    try locked {
      var saved = try item.read() ?? Saved()
      if !apps.isEmpty {
        var hand = saved.byHand ?? ByHand(at: "")
        hand.blocked.subtract(apps)
        hand.unblocked.formUnion(apps)
        var times =
          hand.times
          ?? Dictionary(
            uniqueKeysWithValues: (hand.unblocked.union(hand.blocked)).map { ($0, hand.at) })
        hand.at = Date().wireDate
        for app in apps { times[app] = hand.at }
        hand.times = times
        saved.byHand = hand
      }
      for id in apps { saved.verifiedApps?[id] = nil }
      saved.undo = (saved.undo ?? []).union(rules)
      let stopped = (saved.rules ?? []).filter { rules.contains($0.id) }
      saved.rules?.removeAll { rules.contains($0.id) }
      for id in rules { saved.receipts?[id] = nil }
      let history = ControlChange(
        id: -(saved.history?.count ?? 0) - 1, kind: "undo",
        apps: apps.map { App(id: $0, name: saved.names[$0] ?? $0) }, asked_by: nil,
        at: Date().wireDate,
        payload: ["remove": .list(rules.map { .number(Double($0)) })])
      saved.history = (saved.history ?? []) + [history]
      saved.stopping = (saved.stopping ?? []) + stopped
      try publish(saved)
      set(blocked.subtracting(apps))
      for rule in saved.stopping ?? [] { rule.stop() }
      saved.stopping = nil
      try publish(saved)
    }
  }

  static func remember(_ push: PushAddress?) throws {
    try locked {
      var saved = try item.read() ?? Saved()
      guard saved.push != push else { return }
      saved.push = push
      try item.save(saved)
    }
  }

  static func forget() throws {
    try locked {
      let previous = try item.read()
      var saved = Saved()
      saved.push = previous?.push
      saved.stopping = (previous?.stopping ?? []) + (previous?.rules ?? [])
      try publish(saved)
      for rule in saved.stopping ?? [] { rule.stop() }
      saved.stopping = nil
      try publish(saved)
    }
  }

  typealias Write = (ControlChange) async -> Receipt?
  /// Tell the server what is blocked, do what it wants, and repeat until both agree.
  /// Returns what to tell the owner, if agents changed something. `pushed` is the
  /// version that woke the extension: its notification must describe that change.
  static func checkIn(_ connection: Connection, pushed: Int? = nil, write: Write? = nil)
    async throws -> Notice?
  {
    try recover()
    let access =
      if pushed == nil { await screenTimeAccess() } else { try item.read()?.access ?? false }
    let initial = try item.read()
    let notifyAfter = min(initial?.notified ?? 0, pushed.map { $0 - 1 } ?? .max)
    // Upgrades may have delivered notifications before local history existed.
    let since = min(notifyAfter, initial?.history?.map(\.id).max().map { max(0, $0) } ?? 0)
    var attempted: Int?
    while !Task.isCancelled {
      let sent = try item.read() ?? Saved()
      let now = access ? blocked : []
      let report = Report(
        undo: sent.undo,
        receipts: Dictionary(
          uniqueKeysWithValues: (sent.receipts ?? [:]).map { (String($0.key), $0.value) }),
        applied: sent.applied, blocked: now, problem: access ? nil : "screen_time_off",
        by_hand: sent.byHand, since: since, time_zone: TimeZone.current.identifier, push: sent.push)
      let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(report))
      let wanted = try JSONDecoder().decode(
        Wanted.self,
        from: await connection.request(
          "v1/phone/\(connection.device)/control", body: body as? [String: Any], timeout: 8))
      guard try KeychainItem.connection.read()?.device == connection.device else { return nil }
      var writes = [Int: Receipt]()
      // First apply and report this version's Screen Time changes. A new
      // Health authorization sheet must never hold those changes up.
      if let write, sent.applied == wanted.version {
        for command in wanted.pending ?? [] where command.kind == "health" {
          if let receipt = sent.receipts?[command.id] {
            writes[command.id] = receipt
          } else if let result = await write(command) {
            writes[command.id] = result
            try locked {
              guard try KeychainItem.connection.read()?.device == connection.device else { return }
              var updated = try item.read() ?? Saved()
              updated.receipts = (updated.receipts ?? [:]).merging([command.id: result]) { _, new in
                new
              }
              try item.save(updated)
            }
          }
        }
      }
      let settled = try locked {
        var saved = try item.read() ?? Saved()
        guard try KeychainItem.connection.read()?.device == connection.device,
          saved.applied == sent.applied, wanted.version >= saved.applied,
          saved.undo == sent.undo, saved.byHand == sent.byHand, saved.push == sent.push
        else { return false }
        let ids = Set(wanted.blocked.map(\.id))
        if access && now != ids {
          if attempted == wanted.version {
            throw JournalError.invalid("The phone did not retain the requested app settings.")
          }
          set(ids)
          attempted = wanted.version
        }
        // Record the first successful readback. A replay or app restart
        // must not move the timestamp of an uninterrupted setting.
        let actual = access ? blocked.intersection(ids) : []
        var verified = (saved.verifiedApps ?? [:]).filter {
          actual.contains($0.key) && now.contains($0.key)
        }
        for id in actual where verified[id] == nil { verified[id] = Date() }
        saved.verifiedApps = verified
        let rules = wanted.rules ?? []
        let removed = (saved.rules ?? []).filter { old in !rules.contains { $0.id == old.id } }
        saved.stopping = (saved.stopping ?? []) + removed
        saved.rules = rules
        saved.access = access
        saved.names = Dictionary(wanted.blocked.map { ($0.id, $0.name) }, uniquingKeysWith: { $1 })
        let known = Set((saved.history ?? []).map(\.id))
        saved.history = (saved.history ?? []) + wanted.changes.filter { !known.contains($0.id) }
        try publish(saved)
        for old in saved.stopping ?? [] { old.stop() }
        saved.stopping = nil
        var receipts = writes
        // A concurrent extension cannot consume an app-only Health command.
        for command in wanted.pending ?? [] where command.kind == "health" {
          if let result = saved.receipts?[command.id] { receipts[command.id] = result }
        }
        let tokens = try Targets.item.read() ?? Targets()
        for rule in rules {
          do {
            guard access else { throw JournalError.invalid("Screen Time access is off.") }
            let result = try rule.install(tokens)
            if !rule.timed, result.active == true, (try? rule.verifiedAt.read()) == nil {
              try? rule.verifiedAt.save(Date())
            }
            receipts[rule.id] = result
          } catch {
            rule.stop()
            receipts[rule.id] = .init(ok: false, message: error.localizedDescription)
          }
        }
        for command in wanted.pending ?? [] where command.kind == "remove" {
          let removed = command.object["remove"] as? [Int] ?? []
          let gone = removed.allSatisfy { id in !rules.contains { $0.id == id } }
          let ok = gone && (command.apps.isEmpty || blocked == ids)
          receipts[command.id] = .init(
            ok: ok, message: ok ? "Controls removed." : "The settings still differ.")
        }
        let done =
          sent.applied == wanted.version && (!access || now == ids)
          && receipts.allSatisfy { sent.receipts?[$0.key] == $0.value }
        saved.receipts = receipts
        saved.byHand = nil
        saved.undo = nil
        saved.applied = wanted.version
        if done { saved.notified = max(saved.notified, wanted.version) }
        try publish(saved)
        return done
      }
      if settled {
        guard let last = wanted.changes.last, last.id > notifyAfter else { return nil }
        let actor = last.asked_by ?? "You"
        let apps = last.apps.map(\.name).formatted(.list(type: .and))
        let confirmed =
          access && last.apps.allSatisfy { blocked.contains($0.id) == (last.kind == "block") }
        let title: String
        switch last.kind {
        case "block", "unblock":
          title =
            confirmed ? "\(actor) \(last.kind)ed \(apps)" : "\(actor) requested a change to \(apps)"
        case "health": title = "\(actor) requested an Apple Health change"
        default: title = "\(actor) requested a Screen Time change"
        }
        return Notice(
          id: "control-\(last.id)", title: title,
          body: access || last.kind == "health"
            ? "Review changes in Control." : "Screen Time access is off.")
      }
    }
    throw CancellationError()
  }
}
