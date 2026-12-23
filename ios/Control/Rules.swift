import DeviceActivity
import FamilyControls
import Foundation
import ManagedSettings

// Decode each payload separately. A malformed rule must not prevent a clear or Health save.
enum Field: Codable {
  case string(String)
  case number(Double)
  case flag(Bool)
  case list([Field])
  case object([String: Field])
  case null
  init(from decoder: Decoder) throws {
    let c = try decoder.singleValueContainer()
    if c.decodeNil() {
      self = .null
    } else if let b = try? c.decode(Bool.self) {
      self = .flag(b)
    } else if let n = try? c.decode(Double.self) {
      self = .number(n)
    } else if let s = try? c.decode(String.self) {
      self = .string(s)
    } else if let a = try? c.decode([Field].self) {
      self = .list(a)
    } else {
      self = .object(try c.decode([String: Field].self))
    }
  }
  func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    switch self {
    case .string(let v): try c.encode(v)
    case .number(let v): try c.encode(v)
    case .flag(let v): try c.encode(v)
    case .list(let v): try c.encode(v)
    case .object(let v): try c.encode(v)
    case .null: try c.encodeNil()
    }
  }
}

struct Receipt: Codable, Equatable {
  let ok: Bool
  let message: String
  var active: Bool?
  var uuid: String?
  var uuids: [String]?
  var ended: Bool?
}

struct ControlChange: Codable, Identifiable {
  let id: Int
  let kind: String
  let apps: [PhoneControl.App]
  let asked_by: String?
  let at: String
  let payload: [String: Field]?
  var data: Data { (try? JSONEncoder().encode(payload)) ?? Data() }
  var object: [String: Any] {
    (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
  }
  var name: DeviceActivityName { .init("hx.\(id)") }
  var store: ManagedSettingsStore { .init(named: .init(name.rawValue)) }
  var timed: Bool { object["schedule"] is [String: Any] || object["threshold"] is [String: Any] }
  var monitoring: Bool { DeviceActivityCenter().schedule(for: name) != nil }
  var verifiedAt: KeychainItem<Date> { .init(account: "verified.\(id)") }
  // A non-repeating clock interval must never be registered a second time
  // after iOS has removed it. Keep its original end across app restarts.
  var expiration: KeychainItem<Date> { .init(account: "ends.\(id)") }

  func stop() {
    if timed && monitoring { DeviceActivityCenter().stopMonitoring([name]) }
    store.clearAllSettings()
    try? verifiedAt.save(nil)
    if timed { try? expiration.save(nil) }
  }

  struct Rule: Decodable {
    let schedule: Interval?
    let threshold: Limit?
    struct Interval: Decodable {
      let start, end: String
      let repeats: Bool
      let warning_minutes: Int?
      static let daily = Interval(start: "00:00", end: "23:59", repeats: true, warning_minutes: nil)
      func components(_ time: String) throws -> DateComponents {
        let dated = time.contains("T")
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = dated ? "yyyy-MM-dd'T'HH:mm" : "HH:mm"
        guard let date = format.date(from: time) else {
          throw JournalError.invalid("Invalid schedule time \(time).")
        }
        let parts = Calendar.current.dateComponents(
          dated ? [.year, .month, .day, .hour, .minute] : [.hour, .minute], from: date)
        return parts
      }
    }
    struct Limit: Decodable {
      let minutes: Int
      let apps, categories, domains: [String]?
      let includesPastActivity: Bool?
    }
  }

  /// Build and verify using the same typed key paths. Never equate APNs delivery
  /// or a scheduled event with an active setting.
  func settings(_ tokens: Targets, write: Bool, source: ManagedSettingsStore? = nil) throws -> Bool
  {
    let store = source ?? store
    guard let values = object["settings"] as? [String: Any] else {
      throw JournalError.invalid("Missing settings.")
    }
    var match = true
    var count = 0
    func set<T: Equatable>(_ path: ReferenceWritableKeyPath<ManagedSettingsStore, T?>, _ value: T) {
      if write { store[keyPath: path] = value }
      count += 1
      if store[keyPath: path] != value { match = false }
    }
    func array(_ key: String) throws -> [String] {
      guard let v = values[key] else { return [] }
      guard let list = v as? [String] else {
        throw JournalError.invalid("\(key) requires an array of names.")
      }
      return list
    }
    func domains(_ key: String) throws -> Set<WebDomain> {
      Set(try array(key).map { WebDomain(domain: $0) })
    }
    for (key, value) in values {
      func field<T>() throws -> T {
        guard let v = value as? T else { throw JournalError.invalid("Invalid value for \(key).") }
        return v
      }
      switch key {
      case "hide":
        set(
          \.application.blockedApplications,
          Set(try array(key).map { Application(bundleIdentifier: $0) }))
      case "domains", "filter":
        if key == "domains", values["filter"] != nil { continue }
        let sites = try domains("domains")
        let except = try domains("exceptDomains")
        switch values["filter"] as? String ?? "specific" {
        case "all": set(\.webContent.blockedByFilter, .all(except: except))
        case "auto": set(\.webContent.blockedByFilter, .auto(sites, except: except))
        case "specific": set(\.webContent.blockedByFilter, .specific(sites))
        default: throw JournalError.invalid("Use specific, auto or all for filter.")
        }
      case "shieldApps": set(\.shield.applications, try tokens.apps(array(key)))
      case "shieldDomains": set(\.shield.webDomains, try tokens.sites(array(key)))
      case "categories":
        let names = try array(key)
        let except = try tokens.apps(array("exceptApps"))
        set(
          \.shield.applicationCategories,
          try names == ["*"]
            ? .all(except: except) : .specific(tokens.groups(names), except: except))
      case "webCategories":
        let names = try array(key)
        let except = try tokens.sites(array("exceptSites"))
        set(
          \.shield.webDomainCategories,
          try names == ["*"]
            ? .all(except: except) : .specific(tokens.groups(names), except: except))
      case "exceptApps", "exceptSites", "exceptDomains": continue
      case "cookiePolicy":
        guard let policy = SafariSettings.CookiePolicy(rawValue: try field()) else {
          throw JournalError.invalid("Unknown Safari cookie policy.")
        }
        set(\.safari.cookiePolicy, policy)
      case "lockAccounts": set(\.account.lockAccounts, try field())
      case "denyAppInstallation": set(\.application.denyAppInstallation, try field())
      case "denyAppRemoval": set(\.application.denyAppRemoval, try field())
      case "denyInAppPurchases": set(\.appStore.denyInAppPurchases, try field())
      case "maximumRating": set(\.appStore.maximumRating, try field())
      case "requirePasswordForPurchases": set(\.appStore.requirePasswordForPurchases, try field())
      case "lockAppCellularData": set(\.cellular.lockAppCellularData, try field())
      case "lockCellularPlan": set(\.cellular.lockCellularPlan, try field())
      case "lockESIM": set(\.cellular.lockESIM, try field())
      case "requireAutomaticDateAndTime":
        set(\.dateAndTime.requireAutomaticDateAndTime, try field())
      case "denyAddingFriends": set(\.gameCenter.denyAddingFriends, try field())
      case "denyMultiplayerGaming": set(\.gameCenter.denyMultiplayerGaming, try field())
      case "denyBookstoreErotica": set(\.media.denyBookstoreErotica, try field())
      case "denyExplicitContent": set(\.media.denyExplicitContent, try field())
      case "denyMusicService": set(\.media.denyMusicService, try field())
      case "maximumMovieRating": set(\.media.maximumMovieRating, try field())
      case "maximumTVShowRating": set(\.media.maximumTVShowRating, try field())
      case "lockPasscode": set(\.passcode.lockPasscode, try field())
      case "denyAutoFill": set(\.safari.denyAutoFill, try field())
      case "denySiri": set(\.siri.denySiri, try field())
      default: throw JournalError.invalid("Unknown Managed Settings field \(key).")
      }
    }
    guard count > 0 else { throw JournalError.invalid("Specify the setting to apply.") }
    return match
  }

  func install(_ tokens: Targets) throws -> Receipt {
    let rule = try JSONDecoder().decode(Rule.self, from: data)
    if !timed {
      guard try settings(tokens, write: true) else {
        throw JournalError.invalid("Managed Settings did not retain the requested settings.")
      }
      return .init(ok: true, message: "Settings verified on the phone.", active: true)
    }
    if let spec = rule.schedule, !spec.repeats {
      let end = try spec.components(spec.end)
      let deadline =
        try expiration.read() ?? (end.year == nil ? nil : Calendar.current.date(from: end))
      if let deadline, deadline <= Date() {
        if monitoring { DeviceActivityCenter().stopMonitoring([name]) }
        store.clearAllSettings()
        try? verifiedAt.save(nil)
        return .init(ok: true, message: "Schedule ended.", active: false, ended: true)
      }
    }
    _ = try settings(tokens, write: false)
    let center = DeviceActivityCenter()
    if !monitoring {
      let spec = rule.schedule ?? .daily
      var end = try spec.components(spec.end)
      if rule.schedule == nil { end.second = 59 }
      let schedule = try DeviceActivitySchedule(
        intervalStart: spec.components(spec.start),
        intervalEnd: end, repeats: spec.repeats,
        warningTime: spec.warning_minutes.map { DateComponents(minute: $0) })
      var events = [DeviceActivityEvent.Name: DeviceActivityEvent]()
      if let limit = rule.threshold {
        events[.init("limit")] = try DeviceActivityEvent(
          applications: tokens.apps(limit.apps ?? []),
          categories: tokens.groups(limit.categories ?? []),
          webDomains: tokens.sites(limit.domains ?? []),
          threshold: DateComponents(minute: limit.minutes),
          includesPastActivity: limit.includesPastActivity ?? true)
      }
      if !spec.repeats, let end = schedule.nextInterval?.end {
        try expiration.save(end)
      }
      try center.startMonitoring(name, during: schedule, events: events)
    }
    guard monitoring, rule.threshold == nil || center.events(for: name)[.init("limit")] != nil
    else { throw JournalError.invalid("Device Activity did not register the schedule.") }
    let active = try settings(tokens, write: false)
    return .init(
      ok: true, message: active ? "Scheduled settings active." : "Monitoring on the phone.",
      active: active)
  }
}

struct Targets: Codable {
  static let item = KeychainItem<Self>(account: "activity-targets")
  var applications = [String: ApplicationToken]()
  var categories = [String: ActivityCategoryToken]()
  var domains = [String: WebDomainToken]()
  func resolve<T: Hashable>(_ keys: [String], _ values: [String: T]) throws -> Set<T> {
    try Set(
      keys.map { key in
        guard let token = values[key.lowercased()] else {
          throw JournalError.invalid("Apple has not supplied a Screen Time token for \(key).")
        }
        return token
      })
  }
  func apps(_ keys: [String]) throws -> Set<ApplicationToken> {
    try Set(
      keys.map { key in
        guard let token = applications[key.lowercased()] ?? Application(bundleIdentifier: key).token
        else {
          throw JournalError.invalid("Apple has not supplied a Screen Time token for \(key).")
        }
        return token
      })
  }
  func groups(_ keys: [String]) throws -> Set<ActivityCategoryToken> {
    try resolve(keys, categories)
  }
  func sites(_ keys: [String]) throws -> Set<WebDomainToken> {
    try Set(
      keys.map { key in
        guard let token = domains[key.lowercased()] ?? WebDomain(domain: key).token else {
          throw JournalError.invalid("Apple has not supplied a Screen Time token for \(key).")
        }
        return token
      })
  }

  static func refresh() async {
    guard #available(iOS 26.4, *),
      AuthorizationCenter.shared.authorizationStatus == .approvedWithDataAccess
    else { return }
    let data = FamilyActivityData.shared
    var targets = (try? item.read()) ?? Self()
    for app in (try? await data.installedApplications) ?? [] {
      if let key = app.bundleIdentifier { targets.applications[key.lowercased()] = app.token }
      if let key = app.localizedDisplayName { targets.applications[key.lowercased()] = app.token }
    }
    for group in (try? await data.activityCategories) ?? [] {
      if let key = group.localizedDisplayName { targets.categories[key.lowercased()] = group.token }
    }
    for site in (try? await data.visitedWebDomains) ?? [] {
      if let key = site.domain { targets.domains[key.lowercased()] = site.token }
    }
    try? item.save(targets)
  }
}
