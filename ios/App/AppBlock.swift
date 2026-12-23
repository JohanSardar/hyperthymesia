import Network
import SwiftUI
import UserNotifications

/// The blocks as this app shows them. PhoneControl does the work.
@MainActor
final class AppBlock: ObservableObject {
  static let shared = AppBlock()
  private let network = NWPathMonitor()

  private init() {
    do { try PhoneControl.recover() } catch { note = error.localizedDescription }
    CFNotificationCenterAddObserver(
      CFNotificationCenterGetDarwinNotifyCenter(), nil,
      { _, _, _, _, _ in
        Task { @MainActor in AppBlock.shared.refresh() }
      }, PhoneControl.changed as CFString, nil, .deliverImmediately)
    network.pathUpdateHandler = { path in
      guard path.status == .satisfied else { return }
      Task { @MainActor in
        if let connection = PhoneStore.shared.connection {
          await AppBlock.shared.checkIn(connection)
        }
      }
    }
    network.start(queue: .main)
  }
  @Published private(set) var blocked = PhoneControl.blocked.sorted()
  @Published private(set) var note: String?

  @Published private(set) var saved = PhoneControl.Saved()

  func refresh() {
    blocked = PhoneControl.blocked.sorted()
    do { saved = try PhoneControl.item.read() ?? PhoneControl.Saved() } catch {
      note = error.localizedDescription
    }
  }

  func undo(apps: Set<String> = [], rules: Set<Int> = []) {
    do {
      try PhoneControl.undo(apps: apps, rules: rules)
      note = nil
      refresh()
      if let connection = PhoneStore.shared.connection {
        Task { await checkIn(connection) }
      }
    } catch { note = error.localizedDescription }
  }

  private var writingHealth = false

  // Only one check-in may save Health samples. Screen Time still reconciles
  // on every wake, even while HealthKit waits for a response to its sheet.
  func checkIn(_ connection: Connection, notify: Bool = true) async {
    let canWrite = !writingHealth
    if canWrite { writingHealth = true }
    defer { if canWrite { writingHealth = false } }
    do {
      let notice: PhoneControl.Notice?
      if canWrite {
        notice = try await PhoneControl.checkIn(connection, write: HealthWriter.perform)
      } else {
        notice = try await PhoneControl.checkIn(connection)
      }
      note = nil
      if notify, let notice {
        // The push for the same change carries the same identifier and replaces this.
        try? await UNUserNotificationCenter.current().add(
          UNNotificationRequest(identifier: notice.id, content: notice.content, trigger: nil))
      }
    } catch { note = error.localizedDescription }
    refresh()
  }
}
