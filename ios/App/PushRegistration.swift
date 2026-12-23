import UIKit
import UserNotifications

/// Gives the server an address to reach this phone at while the app is closed.
@MainActor
final class PushRegistration: NSObject, UIApplicationDelegate, @preconcurrency UNUserNotificationCenterDelegate {
  func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil
  ) -> Bool {
    UNUserNotificationCenter.current().delegate = self
    return true
  }

  /// iOS runs the extension only for notifications it may show, so without that
  /// permission there is no address to give.
  static func refresh() async {
    guard PhoneStore.shared.connection != nil, await PhoneControl.screenTimeAccess() else { return }
    let center = UNUserNotificationCenter.current()
    if await center.notificationSettings().authorizationStatus == .notDetermined {
      _ = try? await center.requestAuthorization(options: [.alert])
    }
    if await center.notificationSettings().authorizationStatus == .authorized {
      UIApplication.shared.registerForRemoteNotifications()
    } else {
      await save(nil)
    }
  }

  func application(
    _ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data
  ) {
    let address = PhoneControl.PushAddress(
      token: token.map { String(format: "%02x", $0) }.joined(),
      topic: Bundle.main.bundleIdentifier ?? "", sandbox: Self.sandbox)
    Task { await Self.save(address) }
  }

  private static func save(_ address: PhoneControl.PushAddress?) async {
    try? PhoneControl.remember(address)
    if let connection = PhoneStore.shared.connection {
      await AppBlock.shared.checkIn(connection)
    }
  }

  /// Apple gives development builds addresses that only its sandbox knows. Only those
  /// builds carry a profile that says so.
  private static let sandbox: Bool = {
    #if targetEnvironment(simulator)
      return true
    #else
      guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"),
        let data = try? Data(contentsOf: url)
      else { return false }
      let profile = String(decoding: data, as: UTF8.self)
      guard let key = profile.range(of: "<key>aps-environment</key>") else { return false }
      return profile[key.upperBound...].prefix(60).contains("development")
    #endif
  }()

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification
  ) async -> UNNotificationPresentationOptions { [.banner, .list] }
}
