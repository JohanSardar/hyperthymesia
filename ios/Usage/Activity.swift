import DeviceActivity
import FamilyControls
import ManagedSettings
import ManagedSettingsUI
import SwiftUI

extension DeviceActivityReport.Context {
  static let usage = Self("Daily device use")
}

// These values stay inside the report extension, or the authorized direct reader.
struct UsageHour: Identifiable {
  let id = UUID()
  let range: DateInterval
  let seconds: TimeInterval
  let first: Date?
  let longest: DateInterval?
  let withoutApp: Int
  var groups = [Group]()
  struct Group: Identifiable {
    let id = UUID()
    let category: ActivityCategory
    let duration: TimeInterval
    var apps = [DeviceActivityData.ApplicationActivity]()
    var sites = [DeviceActivityData.WebDomainActivity]()
  }
  var totals: UsageTotals {
    var totals = UsageTotals(seconds: seconds, pickups: withoutApp)
    for group in groups {
      for app in group.apps {
        totals.addApp(pickups: app.numberOfPickups, notifications: app.numberOfNotifications)
      }
    }
    return totals
  }

  static func read(_ data: DeviceActivityData) async -> [Self] {
    var hours = [Self]()
    for await segment in data.activitySegments {
      var hour = Self(
        range: segment.dateInterval, seconds: segment.totalActivityDuration,
        first: segment.firstPickup, longest: segment.longestActivity,
        withoutApp: segment.totalPickupsWithoutApplicationActivity)
      for await category in segment.categories {
        var group = Group(category: category.category, duration: category.totalActivityDuration)
        for await app in category.applications { group.apps.append(app) }
        for await site in category.webDomains { group.sites.append(site) }
        if !group.apps.isEmpty || !group.sites.isEmpty || group.duration > 0 {
          hour.groups.append(group)
        }
      }
      if hour.seconds > 0 || hour.totals.pickups > 0 || hour.totals.notifications > 0
        || hour.first != nil || !hour.groups.isEmpty
      {
        hours.append(hour)
      }
    }
    return hours
  }
}

struct HourlyUsage: View {
  let hours: [UsageHour]
  private func duration(_ seconds: Double) -> String {
    Duration.seconds(seconds).formatted(
      .units(allowed: [.hours, .minutes, .seconds], width: .narrow))
  }
  var body: some View {
    if hours.isEmpty {
      ContentUnavailableView(
        "No usage reported", systemImage: "hourglass",
        description: Text("Screen Time may still be updating."))
    } else {
      let daily = hours.map(\.totals).reduce(UsageTotals(), +)
      ScrollView {
        LazyVStack(alignment: .leading, spacing: 20) {
          Text(duration(daily.seconds)).font(.largeTitle.bold())
          Text("\(daily.pickups) pickups · \(daily.notifications) notifications")
            .foregroundStyle(.secondary)
          ForEach(hours.sorted { $0.range.start < $1.range.start }) { hour in
            DisclosureGroup {
              VStack(alignment: .leading, spacing: 12) {
                if let first = hour.first { Text("First pickup \(first, style: .time)") }
                if let span = hour.longest {
                  Text("Longest session \(span.start, style: .time) – \(span.end, style: .time)")
                }
                Text("\(hour.withoutApp) pickups without an app")
                ForEach(hour.groups) { group in
                  HStack {
                    if let token = group.category.token {
                      Label(token)
                    } else {
                      Text(group.category.localizedDisplayName ?? "Category")
                    }
                    Spacer()
                    Text(duration(group.duration))
                  }.font(.headline)
                  ForEach(group.apps, id: \.self) { app in
                    VStack(alignment: .leading) {
                      if let token = app.application.token {
                        Label(token)
                      } else {
                        Text(
                          app.application.localizedDisplayName ?? app.application.bundleIdentifier
                            ?? "App")
                      }
                      Text(
                        "\(duration(app.totalActivityDuration)) · \(app.numberOfPickups) pickups · \(app.numberOfNotifications) notifications"
                      ).foregroundStyle(.secondary)
                    }
                  }
                  ForEach(group.sites, id: \.self) { site in
                    HStack {
                      if let token = site.webDomain.token {
                        Label(token)
                      } else {
                        Text(site.webDomain.domain ?? "Website")
                      }
                      Spacer()
                      Text(duration(site.totalActivityDuration))
                    }
                  }
                }
              }.font(.subheadline).padding(.vertical, 8)
            } label: {
              VStack(alignment: .leading) {
                Text(hour.range.start, style: .time).font(.headline)
                Text("\(duration(hour.seconds)) · \(hour.totals.pickups) pickups").foregroundStyle(
                  .secondary)
              }
            }
          }
        }.padding()
      }
    }
  }
}
