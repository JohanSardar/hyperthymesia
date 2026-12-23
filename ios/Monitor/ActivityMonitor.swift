import DeviceActivity
import Foundation

final class ActivityMonitor: DeviceActivityMonitor {
  override func intervalDidStart(for activity: DeviceActivityName) {
    super.intervalDidStart(for: activity)
    update(activity, event: false, ended: false)
  }
  override func intervalDidEnd(for activity: DeviceActivityName) {
    super.intervalDidEnd(for: activity)
    update(activity, event: false, ended: true)
  }
  override func eventDidReachThreshold(
    _ event: DeviceActivityEvent.Name, activity: DeviceActivityName
  ) {
    super.eventDidReachThreshold(event, activity: activity)
    update(activity, event: true, ended: false)
  }

  private func update(_ activity: DeviceActivityName, event: Bool, ended: Bool) {
    try? PhoneControl.locked("callbacks.lock") {
      guard let saved = try PhoneControl.item.read(), saved.access == true,
        let rule = saved.rules?.first(where: { $0.name == activity })
      else { return }
      defer { PhoneControl.announce() }
      if ended || (!event && rule.object["threshold"] is [String: Any]) {
        rule.store.clearAllSettings()
        try rule.verifiedAt.save(nil)
      } else if try rule.settings(Targets.item.read() ?? Targets(), write: true) {
        try rule.verifiedAt.save(Date())
      }
    }
  }
}
