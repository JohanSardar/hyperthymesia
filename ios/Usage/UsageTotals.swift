import Foundation

// Apple's segment duration is authoritative. App and website times can overlap.
// A pickup followed by an app is already attributed to that app.
struct UsageTotals: Equatable {
  var seconds: TimeInterval = 0
  var pickups = 0
  var notifications = 0

  mutating func addApp(pickups: Int, notifications: Int) {
    self.pickups += pickups
    self.notifications += notifications
  }
  static func + (lhs: Self, rhs: Self) -> Self {
    Self(
      seconds: lhs.seconds + rhs.seconds, pickups: lhs.pickups + rhs.pickups,
      notifications: lhs.notifications + rhs.notifications)
  }
}
