import FamilyControls
import Combine
import Foundation

@MainActor
final class PhoneStore: ObservableObject {
  static let shared = PhoneStore()
  @Published var day = Date()
  @Published private(set) var entries: [PhoneEntry] = []
  @Published private var currentStatus = ""
  var status: String {
    get { [moveError, currentStatus].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " ") }
    set { currentStatus = newValue }
  }
  @Published var demo = false
  @Published private(set) var connection: Connection?
  @Published private(set) var queue = 0
  @Published private(set) var syncing = false
  @Published private(set) var lastSync: Date?
  @Published private(set) var sources = Set<String>()
  @Published private(set) var allowsDetails = false
  lazy var hub = SensorHub(
    save: { [weak self] batch in self?.record(batch) ?? false },
    existing: { [weak self] id in (try? self?.journal?.record(id))??.event })
  private var journal: Journal?
  private var citations = [String: [MacDay.Citation]]()
  private var remote = [Date: [(PhoneEntry, [MacDay.Citation])]]()
  private var more = false
  private var started = false
  private var moveError: String?

  private init() {
    do {
      journal = try Journal(url: SensorCheckpoint.path("Journal.sqlite"))
      connection = try KeychainItem.connection.read()
      try finishDisconnect(Self.pending.read() ?? [:])
      if let connection {
        sources = Set(
          UserDefaults.standard.stringArray(forKey: connection.device + ".sources") ?? [])
        allowsDetails = UserDefaults.standard.bool(forKey: connection.device + ".details")
      }
      // Apply before launch-time sync, including the first background upload.
      let args = ProcessInfo.processInfo.arguments
      if let i = args.firstIndex(of: "--move-home"), let current = connection {
        do {
          let raw = i + 1 < args.count ? args[i + 1] : ""
          let moved = try current.moved(to: raw)
          try KeychainItem.connection.save(moved)
          connection = moved
        } catch {
          let message = "Couldn’t move home. Still using the previous server. " + error.localizedDescription
          moveError = message
        }
      }
    } catch { status = error.localizedDescription }
    #if DEBUG
      demo = ProcessInfo.processInfo.arguments.contains("--sample")
    #endif
  }
  func start() {
    guard !started else { return }
    started = true
    hub.restore()
    reload()
  }
  func pair(_ link: PairLink) async throws {
    guard connection == nil else {
      throw JournalError.invalid("Disconnect your current Mac first.")
    }
    try install(await Connection.pair(link))
  }
  func install(_ new: Connection) throws {
    guard connection == nil else {
      throw JournalError.invalid("Disconnect the current server first.")
    }
    try journal?.resetDelivery()
    try KeychainItem.connection.save(new)
    connection = new
    status = "Paired. Select what to share."
  }
  func signOut() async throws {
    guard let previous = connection else { return }
    try disconnect()
    if previous.owner != nil {
      do { _ = try await previous.request("v1/account/logout", body: [:]) } catch {
        if connection == nil {
          status =
            "Signed out here. Server unavailable. Revoke this phone’s credentials on the server."
        }
      }
    }
  }
  func disconnect() throws {
    // Removing the login is the last durable step of local disconnect.
    try PhoneControl.forget()
    try KeychainItem.connection.save(nil)
    sources = []
    allowsDetails = false
    connection = nil
    moveError = nil
    remote.removeAll()
    lastSync = nil
    status = "Disconnected"
    reload()
  }
  func reader(_ token: String) throws {
    guard var new = connection else { return }
    new.reader = token.trimmingCharacters(in: .whitespacesAndNewlines)
    try KeychainItem.connection.save(new)
    connection = new
    remote.removeAll()
    reload()
  }
  func share(_ kind: String, enabled: Bool) {
    guard let connection else { return }
    if enabled { sources.insert(kind) } else { sources.remove(kind) }
    UserDefaults.standard.set(Array(sources), forKey: connection.device + ".sources")
    reload()
    if enabled { Task { await sync() } }
  }
  func shareDetails(_ value: Bool) {
    guard let connection else { return }
    allowsDetails = value
    UserDefaults.standard.set(value, forKey: connection.device + ".details")
  }
  @discardableResult func record(_ batch: [PhoneEvent]) -> Bool {
    guard let journal else { return false }
    do {
      try journal.save(batch)
      reload()
      if batch.contains(where: { sources.contains($0.shareKind ?? "") }) {
        Task { await sync() }
      }
      return true
    } catch {
      status = error.localizedDescription
      return false
    }
  }
  private var days: [DateInterval] {
    let cal = Calendar.current
    return (0...6).compactMap { offset in
      cal.date(byAdding: .day, value: -offset, to: day).flatMap {
        cal.dateInterval(of: .day, for: $0)
      }
    }
  }
  func reload() {
    guard let journal, let first = days.last, let last = days.first else { return }
    do {
      queue = try journal.pendingCount(sources)
      citations = [:]
      if demo {
        entries = Samples.entries(day)
        return
      }
      var rows = try journal.entries(DateInterval(start: first.start, end: last.end)).map(\.entry)
      var seen = Set<String>()
      for interval in days {
        guard let mac = remote[interval.start] else { continue }
        for (row, refs) in mac where seen.insert(row.id).inserted {
          rows.append(row)
          citations[row.id] = refs
        }
      }
      entries = rows
    } catch { status = error.localizedDescription }
  }
  func refresh() async {
    guard !demo else {
      reload()
      return
    }
    await hub.refresh()
    await sync()
    await loadDay()
  }
  func loadDay(week: Bool = false) async {
    reload()
    guard !demo, let connection, !connection.reader.isEmpty else { return }
    do {
      for interval in days.prefix(week ? days.count : 1) {
        if week, remote[interval.start] != nil { continue }
        let data = try await connection.projectDay(interval)
        guard !Task.isCancelled, self.connection == connection else { return }
        remote[interval.start] = data
        remote = remote.filter { key, _ in days.contains { $0.start == key } }
        reload()
      }
    } catch {
      if !Task.isCancelled && self.connection == connection { status = error.localizedDescription }
    }
  }
  func sync() async {
    if syncing {
      more = true
      return
    }
    syncing = true
    defer {
      syncing = false
      reload()
    }
    do { try await retryDisconnects(Self.pending.read() ?? [:]) } catch {
      status = error.localizedDescription
      return
    }
    guard let journal, let connection else { return }
    async let control: Void = AppBlock.shared.checkIn(connection)
    do {
      try await handleOperations(connection)
      guard self.connection == connection else { return }
      repeat {
        more = false
        // Drain the entire backlog in bounded requests. A new edit during
        // transport stays pending until its own revision is confirmed.
        while !Task.isCancelled {
          let rows = try journal.pending(sources, page: 128)
          guard !rows.isEmpty else { break }
          let ids = try await connection.upload(rows)
          guard self.connection == connection else { return }
          try journal.acknowledge(rows.filter { ids.contains($0.event.id) })
          guard rows.allSatisfy({ ids.contains($0.event.id) }) else {
            throw JournalError.invalid("Some entries are still waiting for confirmation.")
          }
        }
        if allowsDetails && !sources.isEmpty {
          for request in try await connection.pending() {
            guard self.connection == connection, allowsDetails else { return }
            guard let row = try journal.record(request.event_id), row.revision == request.revision,
              sources.contains(row.event.shareKind ?? ""), row.sent
            else { continue }
            try await connection.answer(request, row: row, details: try await hub.detail(for: row.event))
          }
        }
        guard self.connection == connection else { return }
        lastSync = Date()
        status = "Sync complete"
      } while more && !Task.isCancelled
    } catch { if self.connection == connection { status = error.localizedDescription } }
    await control
  }
  func refs(for entry: PhoneEntry) -> [MacDay.Citation] { citations[entry.id] ?? [] }
  func cite(_ ref: MacDay.Citation) async throws -> String {
    guard let connection else { throw JournalError.invalid("Mac is disconnected.") }
    return try await connection.cite(ref)
  }
  func detail(for entry: PhoneEntry) async throws -> [String: String] {
    if demo { return ["Source": "Sample entry", "Context": entry.summary] }
    if let refs = citations[entry.id] {
      return ["Source": "\(entry.area) · \(refs.count) evidence records"]
    }
    guard let row = try journal?.record(entry.id) else {
      throw JournalError.invalid("Entry unavailable.")
    }
    return try await hub.detail(for: row.event)
  }
}

extension PhoneStore {
  // Record intent before removing the login. A restart can then finish the
  // matching disconnect without disturbing a new pairing.
  private static let pending = KeychainItem<[String: Connection]>(account: "disconnect-receipts")

  private func finishDisconnect(_ pending: [String: Connection]) throws {
    guard !pending.isEmpty, let active = try connection ?? KeychainItem.connection.read(),
      pending.values.contains(where: {
        $0.server == active.server && $0.device == active.device && $0.token == active.token
      })
    else { return }
    try disconnect()
  }

  private func retryDisconnects(_ receipts: [String: Connection]) async throws {
    try finishDisconnect(receipts)
    var pending = receipts
    for (id, link) in receipts {
      let path = "v1/phone/\(link.device)/operations"
      do {
        _ = try await link.request(path, body: ["id": id, "status": "applied"])
        pending.removeValue(forKey: id)
        try Self.pending.save(pending.isEmpty ? nil : pending)
      } catch { status = "Disconnected. Receipt pending. " + error.localizedDescription }
    }
  }

  // Leave the upload path usable with servers that predate remote operations.
  private func handleOperations(_ link: Connection) async throws {
    let path = "v1/phone/\(link.device)/operations"
    guard let data = try? await link.request(path),
      let batch = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]]
    else { return }
    for operation in batch {
      guard connection == link, let id = operation["id"] as? String,
        let name = operation["action"] as? String, let fields = operation["arguments"] as? [String: Any]
      else { return }
      if name == "phone_disconnect" || name == "phone_signout" {
        var pending = try Self.pending.read() ?? [:]
        pending[id] = Connection(server: link.server, device: link.device, token: link.token)
        try Self.pending.save(pending)
        try await retryDisconnects(pending)
        return
      }
      var report: [String: Any]
      do {
        report = try await applyOperation(name, id: id, fields: fields)
        if report["status"] == nil { report["status"] = "applied" }
      } catch { report = ["status": "failed", "message": error.localizedDescription] }
      report["id"] = id
      guard (try? await link.request(path, body: report)) != nil else { return }
    }
  }

  private func applyOperation(_ name: String, id: String, fields: [String: Any]) async throws -> [String: Any] {
    func string(_ key: String) throws -> String {
      guard let s = fields[key] as? String else { throw JournalError.invalid("Supply \(key).") }
      return s
    }
    func enabled() throws -> Bool {
      guard let b = fields["enabled"] as? Bool else { throw JournalError.invalid("Supply enabled.") }
      return b
    }
    func date(_ key: String) throws -> Date {
      let s = try string(key)
      let format = ISO8601DateFormatter()
      if let d = format.date(from: s) { return d }
      format.formatOptions.insert(.withFractionalSeconds)
      guard let d = format.date(from: s) else { throw JournalError.invalid("Use RFC3339 for \(key).") }
      return d
    }
    let center = AuthorizationCenter.shared
    let sensors = ["health", "motion", "location"]
    switch name {
    case "phone_settings":
      var states = Dictionary(uniqueKeysWithValues: sensors.map { ($0, hub.isEnabled($0)) })
      states["screen_time"] = center.authorizationStatus.permitsReports
      return ["sensors": states, "sharing": Array(sources), "details": allowsDetails,
              "reader": connection?.reader.isEmpty == false, "sample_data": demo,
              "queue": queue, "sensor_status": hub.status, "account_portal": UserDefaults.standard.string(forKey: "accountPortal") ?? ""]
    case "phone_sensor":
      let source = try string("source"), on = try enabled()
      if source == "screen_time" {
        if on { try await center.requestAuthorization(for: .individual) }
        else {
          try await withCheckedThrowingContinuation { continuation in
            center.revokeAuthorization { continuation.resume(with: $0) }
          }
        }
        guard center.authorizationStatus.permitsReports == on else { throw SensorError.unavailable }
      } else {
        guard sensors.contains(source) else { throw JournalError.invalid("Use health, location, motion or screen_time.") }
        if on { await hub.enable(source) } else { hub.disable(source) }
        guard hub.isEnabled(source) == on else { throw JournalError.invalid(hub.status[source] ?? "Unavailable") }
        return ["enabled": on, "sensor_status": hub.status[source] ?? ""]
      }
    case "phone_share":
      let source = try string("source")
      guard (sensors + ["screen_time", "shortcut", "manual"]).contains(source) else {
        throw JournalError.invalid("Use health, location, motion, screen_time, shortcut or manual.")
      }
      share(source, enabled: try enabled())
    case "phone_details": shareDetails(try enabled())
    case "phone_sample": demo = try enabled(); reload()
    case "phone_portal":
      let origin = try AccountLogin.origin(string("server"))
      UserDefaults.standard.set(origin.absoluteString, forKey: "accountPortal")
    case "phone_sync":
      await hub.refresh()
      return ["status": "refresh_complete", "pending_uploads": queue, "sensor_status": hub.status]
    case "phone_resend": try journal?.resetDelivery()
    case "phone_entry", "phone_shortcut":
      let title = try string("title"), start = try date("start")
      var event: PhoneEvent
      if name == "phone_entry" {
        let end = fields["end"] == nil ? nil : try date("end")
        guard end == nil || end! >= start else { throw JournalError.invalid("End precedes start.") }
        event = PhoneEvent(id: "manual." + id, kind: "manual", start: start, end: end, title: title,
          summary: fields["note"] as? String ?? "", details: ["Project": fields["project"] as? String ?? ""])
      } else {
        let action = try string("action")
        guard ["open", "close", "event"].contains(action) else { throw JournalError.invalid("Use open, close or event.") }
        event = .transition(title, action: action, at: start)
        event.id = "shortcut." + id
      }
      guard record([event]) else { throw SensorError.save }
      return ["event_id": event.id, "sharing": sources.contains(event.shareKind ?? "")]
    case "phone_places":
      return ["places": try JSONSerialization.jsonObject(with: JSONEncoder().encode(hub.places)), "notice": hub.placeNotice ?? ""]
    case "phone_add_place":
      guard !hub.locatingPlace else { throw JournalError.invalid("Already locating a place.") }
      hub.locatePlace(name: try string("name"), radius: fields["radius"] as? Double)
      guard hub.locatingPlace else { throw JournalError.invalid(hub.placeNotice ?? "Location unavailable.") }
      return ["status": "locating", "next": "Check phone_places for the result."]
    case "phone_remove_place":
      let key = try string("id")
      guard let place = hub.places.first(where: { $0.id.uuidString == key }) else {
        throw JournalError.invalid("Use an id from phone_places.")
      }
      hub.removePlace(place)
      if let message = hub.placeNotice { throw JournalError.invalid(message) }
    case "phone_reader": try reader(string("token"))
    default: throw JournalError.invalid("Update the phone app to run \(name).")
    }
    return [:]
  }
}
