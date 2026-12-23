import DeviceActivity
import SwiftUI

@main
struct ActivityReport: DeviceActivityReportExtension {
  var body: some DeviceActivityReportScene { HourlyScene { HourlyUsage(hours: $0) } }
}

struct HourlyScene: DeviceActivityReportScene {
  let context: DeviceActivityReport.Context = .usage
  let content: ([UsageHour]) -> HourlyUsage
  func makeConfiguration(representing data: DeviceActivityResults<DeviceActivityData>) async
    -> [UsageHour]
  {
    var hours = [UsageHour]()
    for await device in data { hours += await UsageHour.read(device) }
    return hours
  }
}
