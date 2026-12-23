import Darwin
import Foundation

let directory = URL(fileURLWithPath: CommandLine.arguments[2])
enum SensorCheckpoint {
  static func path(_ leaf: String) throws -> URL { directory.appending(path: leaf) }
}
enum Samples { static func entries(_ day: Date) -> [PhoneEntry] { [] } }
struct KeychainItem<Value: Codable> {
  let account: String
  private var file: URL { directory.appending(path: account) }
  func read() throws -> Value? {
    guard FileManager.default.fileExists(atPath: file.path) else { return nil }
    return try JSONDecoder().decode(Value.self, from: Data(contentsOf: file))
  }
  func save(_ value: Value?) throws {
    if let value {
      try JSONEncoder().encode(value).write(to: file)
    } else if FileManager.default.fileExists(atPath: file.path) {
      try FileManager.default.removeItem(at: file)
      if account == "paired-mac" && CommandLine.arguments[3] == "crash-at-disconnect" {
        // Stop the process after the Keychain delete has taken effect.
        _exit(86)
      }
    }
  }
}
extension KeychainItem where Value == Connection {
  static let connection = Self(account: "paired-mac")
}
struct PhoneControl { static func forget() throws {} }
struct AppBlock {
  static let shared = AppBlock()
  func checkIn(_ link: Connection) async {}
}
enum SensorError: Error { case unavailable, save }
struct MockPlace: Codable {
  var id = UUID()
  var name: String
  var radius: Double?
}
class SensorHub {
  var status = [String: String]()
  var places = [MockPlace]()
  var placeNotice: String?
  var locatingPlace = false
  init(save: ([PhoneEvent]) -> Bool, existing: (String) -> PhoneEvent?) {}
  func refresh() async {}
  func restore() {}
  func isEnabled(_ s: String) -> Bool { false }
  func enable(_ s: String) async {}
  func disable(_ s: String) {}
  func locatePlace(name: String, radius: Double?) {
    locatingPlace = true
    places.append(MockPlace(name: name, radius: radius))
  }
  func removePlace(_ p: MockPlace) { places.removeAll { $0.id == p.id } }
  func detail(for event: PhoneEvent) async throws -> [String: String] { event.details }
}
struct AuthorizationCenter {
  static let shared = AuthorizationCenter()
  var authorizationStatus: Self { self }
  let permitsReports = false
  enum Kind { case individual }
  func requestAuthorization(for kind: Kind) async throws {}
  func revokeAuthorization(_ done: (Result<Void, Error>) -> Void) { done(.success(())) }
}

@main struct SignOutRetry {
  @MainActor static func main() async throws {
    let link = Connection(
      server: URL(string: CommandLine.arguments[1])!,
      device: "synthetic-phone",
      token: "synthetic-phone-login",
      owner: "synthetic-owner"
    )
    let store = PhoneStore.shared
    if ["start", "crash-at-disconnect"].contains(CommandLine.arguments[3]) {
      try store.install(link)
    }
    await store.sync()
    precondition(store.connection == nil)
    print("Locally disconnected after", CommandLine.arguments[3])
  }
}
