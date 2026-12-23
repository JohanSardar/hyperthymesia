import Foundation

struct PairLink {
  let server: URL
  let code: String
  init(_ input: String) throws {
    let invalid = JournalError.invalid(
      "Use a phone pairing link with an HTTPS address reachable from this iPhone.")
    guard let link = URLComponents(string: input.trimmingCharacters(in: .whitespacesAndNewlines)),
      link.scheme == "hyperthymesia", link.host == "pair",
      let items = link.queryItems, items.count == 2,
      let code = items.first(where: { $0.name == "code" })?.value,
      code.utf8.count == 64, code.allSatisfy(\.isHexDigit),
      let address = items.first(where: { $0.name == "server" })?.value,
      let url = Self.home(address)
    else { throw invalid }
    self.server = url
    self.code = code
  }

  static func home(_ address: String) -> URL? {
    guard let url = URL(string: address), let host = url.host, !host.isEmpty,
      url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
      url.scheme == "https"
        || (url.scheme == "http" && ["127.0.0.1", "[::1]", "localhost"].contains(host))
    else { return nil }
    return url
  }
}

private final class NoRedirect: NSObject, URLSessionTaskDelegate {
  func urlSession(
    _ session: URLSession, task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
  ) {
    completionHandler(nil)
  }
}

struct Connection: Codable, Equatable, Sendable {
  var server: URL
  var device: String
  var token: String
  var reader: String = ""
  var owner: String? = nil
  private static let session = URLSession(
    configuration: .ephemeral, delegate: NoRedirect(), delegateQueue: nil)
  private var path: String { "v1/phone/\(device)" }

  // A trusted development launch can point an existing installation at a
  // restored copy of its home. No new identity or delivery reset is needed.
  func moved(to address: String) throws -> Self {
    guard let url = PairLink.home(address) else {
      throw JournalError.invalid("Use the HTTPS address of the restored home.")
    }
    var copy = self
    copy.server = url
    return copy
  }

  static func pair(_ link: PairLink) async throws -> Self {
    var value = Self(server: link.server, device: UUID().uuidString.lowercased(), token: "")
    struct Reply: Decodable { let token: String }
    let data = try await value.request(
      "v1/phone/pair", body: ["code": link.code, "device_id": value.device])
    value.token = try JSONDecoder().decode(Reply.self, from: data).token
    return value
  }

  func request(
    _ path: String, query: [URLQueryItem] = [], body: [String: Any]? = nil, read: Bool = false,
    timeout: TimeInterval = 60
  ) async throws -> Data {
    if read && reader.isEmpty { throw JournalError.invalid("Connect a Mac reader in Settings.") }
    var url = server.appending(path: path)
    if !query.isEmpty { url.append(queryItems: query) }
    var req = URLRequest(url: url)
    req.timeoutInterval = timeout
    req.cachePolicy = .reloadIgnoringLocalCacheData
    req.httpShouldHandleCookies = false
    let key = read ? reader : token
    if !key.isEmpty { req.setValue("Bearer " + key, forHTTPHeaderField: "Authorization") }
    if let body {
      req.httpMethod = "POST"
      req.httpBody = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
      req.setValue("application/json", forHTTPHeaderField: "Content-Type")
    }
    let (data, response) = try await Self.session.data(for: req)
    let code = (response as? HTTPURLResponse)?.statusCode ?? 0
    if path == "v1/account/session", code == 403 {
      throw JournalError.invalid(
        "Sign in again with the account that owns this server. Link the server first if it is new.")
    }
    guard (200...299).contains(code) else {
      throw JournalError.invalid(
        "Mac returned HTTP \(code) for \(path). Check pairing and permissions.")
    }
    return data
  }

  static func compact(_ row: Revision) throws -> [String: Any] {
    let e = row.event
    guard let kind = e.shareKind else { throw JournalError.invalid("This source stays on iPhone.") }
    var item: [String: Any] = [
      "id": e.id, "kind": kind, "revision": row.revision,
      "start": e.start.wireDate, "observed_at": row.observed.wireDate,
      "title": e.title, "summary": e.summary, "deleted": e.deleted, "details": e.details,
    ]
    if let measures = e.measures {
      item["measures"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(measures))
    }
    item["time_zone"] = e.timeZone
    if let end = e.end { item["end"] = end.wireDate }
    return item
  }

  func upload(_ rows: [Revision]) async throws -> Set<String> {
    struct Reply: Decodable { let accepted: [String] }
    let data = try await request(path + "/events", body: ["events": try rows.map(Self.compact)])
    return Set(try JSONDecoder().decode(Reply.self, from: data).accepted)
  }

  struct Query: Codable {
    let id: String
    let event_id: String
    let revision: String
  }
  func pending() async throws -> [Query] {
    struct Reply: Decodable { let requests: [Query] }
    let data = try await request(path + "/pending")
    return try JSONDecoder().decode(Reply.self, from: data).requests
  }
  func answer(_ query: Query, row: Revision, details: [String: String]) async throws {
    guard row.event.id == query.event_id, row.revision == query.revision, row.sent,
      !row.event.deleted, row.event.shareKind != nil
    else { throw JournalError.invalid("Outdated detail request.") }
    let data = try JSONSerialization.data(withJSONObject: details, options: [.sortedKeys])
    _ = try await request(
      path + "/answer", body: ["id": query.id, "detail": String(decoding: data, as: UTF8.self)])
  }
  func projectDay(_ range: DateInterval) async throws -> [(PhoneEntry, [MacDay.Citation])] {
    try await day(range).project()
  }
  func day(_ range: DateInterval) async throws -> MacDay {
    let data = try await request(
      "v1/day",
      query: [
        .init(name: "from", value: range.start.wireDate),
        .init(name: "to", value: range.end.wireDate),
      ], read: true)
    return try JSONDecoder().decode(MacDay.self, from: data)
  }
  func cite(_ ref: MacDay.Citation) async throws -> String {
    let query = ref.revision_id.map { [URLQueryItem(name: "revision", value: String($0))] } ?? []
    let data = try await request("v1/cite/\(ref.id)", query: query, read: true)
    let json = try JSONSerialization.jsonObject(with: data) as? [String: Any]
    let record = json?["record"] as? [String: Any]
    let envelope = record?["envelope"] as? [String: Any]
    guard let payload = envelope?["payload"] as? [String: Any] else {
      throw JournalError.invalid("Missing evidence payload.")
    }
    let text =
      (["window_title", "url", "text", "title", "summary"].compactMap { payload[$0] as? String }
      + [record?["phone_detail"] as? String].compactMap { $0 }).joined(separator: "\n")
    if !text.isEmpty { return text }
    return String(
      decoding: try JSONSerialization.data(
        withJSONObject: payload, options: [.prettyPrinted, .sortedKeys]), as: UTF8.self)
  }
}
extension Date {
  var wireDate: String { ISO8601Format(Date.ISO8601FormatStyle(includingFractionalSeconds: true)) }
}

/// The browser holds the Supabase session. The phone proves it started this sign-in
/// and stores only the resulting server-specific credentials in Keychain.
struct AccountLogin {
  let server: URL
  let verifier: String
  let ticket: String

  static func origin(_ input: String) throws -> URL {
    let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
    guard let url = URL(string: trimmed), let host = url.host, !host.isEmpty,
      url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
      url.path.isEmpty || url.path == "/",
      url.scheme == "https"
        || (url.scheme == "http" && ["localhost", "127.0.0.1", "[::1]"].contains(host))
    else { throw JournalError.invalid("Enter the HTTPS address of your Hyperthymesia server.") }
    return url
  }

  func connect(history: Bool) async throws -> Connection {
    struct Reply: Decodable {
      let owner: String
      let token: String
      let reader: String?
    }
    let device = Self.random()
    let pending = Connection(server: server, device: device, token: "")
    let data = try await pending.request(
      "v1/account/session",
      body: [
        "verifier": verifier, "ticket": ticket, "device": device, "history": history,
      ])
    let reply = try JSONDecoder().decode(Reply.self, from: data)
    return Connection(
      server: server, device: device, token: reply.token, reader: reply.reader ?? "",
      owner: reply.owner)
  }

  static func random() -> String {
    var generator = SystemRandomNumberGenerator()
    return (0..<32).map { _ in
      String(format: "%02x", UInt8.random(in: .min ... .max, using: &generator))
    }.joined()
  }
}
