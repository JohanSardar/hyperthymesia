import UserNotifications

/// iOS runs this for each push, even while Hyperthymesia is closed. It makes the
/// change and then writes the notification, so the text says what happened.
final class NotificationService: UNNotificationServiceExtension {
  private var work: Task<Void, Never>?
  private var show: ((UNNotificationContent) -> Void)?
  private var original = UNNotificationContent()

  override func didReceive(
    _ request: UNNotificationRequest,
    withContentHandler show: @escaping (UNNotificationContent) -> Void
  ) {
    self.show = show
    original = request.content
    work = Task { @MainActor in
      // Keep trying: the phone may have just come back online. iOS allows about 30 seconds.
      while !Task.isCancelled {
        if let connection = try? KeychainItem.connection.read(),
          let notice = try? await PhoneControl.checkIn(
            connection, pushed: request.content.userInfo["version"] as? Int)
        {
          finish(notice.content)
          return
        }
        try? await Task.sleep(for: .seconds(1))
      }
    }
  }

  override func serviceExtensionTimeWillExpire() {
    work?.cancel()
    finish(original)
  }

  private func finish(_ content: UNNotificationContent) {
    show?(content)
    show = nil
  }
}
