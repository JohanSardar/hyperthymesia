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
    try KeychainItem.connection.save(nil)
    try PhoneControl.forget()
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
    guard let journal, let connection else { return }
    syncing = true
    async let control: Void = AppBlock.shared.checkIn(connection)
    defer {
      syncing = false
      reload()
    }
    do {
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
