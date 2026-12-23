import DeviceActivity
import FamilyControls
import Ghoul
import SwiftUI

extension AuthorizationStatus {
    var permitsReports: Bool {
        if #available(iOS 26.4, *), self == .approvedWithDataAccess { return true }
        return self == .approved
    }
}

struct ScreenTimeSetting: View {
    @ObservedObject private var center = AuthorizationCenter.shared
    @State private var message: String?
    @State private var busy = false

    var body: some View {
        GhoulSwitch("Screen Time", systemImage: "hourglass", isOn: Binding(
            get: { center.authorizationStatus.permitsReports }, set: change
        ), busy: busy)
        if let message {
            Text(message).font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func change(_ value: Bool) {
        guard !busy else { return }
        busy = true
        message = nil
        Task { @MainActor in
            defer { busy = false }
            do {
                if value { try await center.requestAuthorization(for: .individual) }
                else {
                    try await withCheckedThrowingContinuation { continuation in
                        center.revokeAuthorization { continuation.resume(with: $0) }
                    }
                }
            } catch {
                if center.authorizationStatus == .denied {
                    message = "Screen Time access is off. Review access in iPhone Settings."
                } else { message = error.localizedDescription }
            }
        }
    }
}

// Only offer report navigation when there is actual access. Revoking it
// while a report is visible removes the detail view immediately.
struct ScreenTimeReportLink: View {
    let day: Date
    @ObservedObject private var center = AuthorizationCenter.shared
    var body: some View {
        if center.authorizationStatus.permitsReports {
            NavigationLink {
                ScreenTimeReport(day: day)
            } label: {
                HStack {
                    Label("Screen Time", systemImage: "hourglass")
                    Spacer()
                    Image(systemName: "chevron.forward").font(.footnote.weight(.semibold))
                }.contentShape(Rectangle()).frame(minHeight: 44)
            }.buttonStyle(.plain)
        }
    }
}

private struct ScreenTimeReport: View {
    let day: Date
    @ObservedObject private var center = AuthorizationCenter.shared
    @Environment(\.dismiss) private var dismiss
    @State private var hours: [UsageHour]?
    private var filter: DeviceActivityFilter {
        .init(segment: .hourly(during: Calendar.current.dateInterval(of: .day, for: day)!), devices: .init([.iPhone]))
    }
    var body: some View {
        Group {
            if center.authorizationStatus.permitsReports {
                if let hours { HourlyUsage(hours: hours) }
                else { DeviceActivityReport(.usage, filter: filter) }
            }
        }
        .navigationTitle(day.formatted(date: .abbreviated, time: .omitted))
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: center.authorizationStatus) {
            hours = nil
            if !center.authorizationStatus.permitsReports { dismiss() }
        }
        .task(id: day) {
            hours = nil
            guard #available(iOS 26.4, *), center.authorizationStatus == .approvedWithDataAccess else { return }
            do {
                var result = [UsageHour]()
                for try await item in DeviceActivityData.activityData(filteredBy: filter) {
                    result += await UsageHour.read(item)
                }
                try Task.checkCancellation()
                if center.authorizationStatus == .approvedWithDataAccess { hours = result }
            } catch { /* The system report remains available when direct reads fail. */ }
        }
    }
}

// Outside Apple's direct data access regions a picker token is opaque. The name
// attached here lets an agent refer to the same selection without receiving it.
struct ActivityNames: View {
    @State private var selection = FamilyActivitySelection()
    @State private var name = ""
    @State private var message: String?
    var body: some View {
        VStack(alignment:.leading,spacing:GhoulSpace.medium) {
            Text("Name an app, category or website for Screen Time limits and shields when Apple keeps its identity private.")
                .foregroundStyle(GhoulColor.secondary)
            TextField("App ID, category name or domain",text:$name)
                .textFieldStyle(.roundedBorder).textInputAutocapitalization(.never).autocorrectionDisabled()
            FamilyActivityPicker(selection:$selection)
            GhoulAction("Save name") {
                do {
                    var targets = try Targets.item.read() ?? Targets()
                    let key = name.lowercased()
                    if let app = selection.applicationTokens.first {targets.applications[key] = app}
                    if let group = selection.categoryTokens.first {targets.categories[key] = group}
                    if let site = selection.webDomainTokens.first {targets.domains[key] = site}
                    try Targets.item.save(targets)
                    message = "Saved \(name)."
                    name = ""
                    selection = FamilyActivitySelection()
                    if let connection = PhoneStore.shared.connection {Task {await AppBlock.shared.checkIn(connection)}}
                } catch {message = error.localizedDescription}
            }.disabled(name.isEmpty || selection.applicationTokens.count + selection.categoryTokens.count + selection.webDomainTokens.count != 1)
            if let message {Text(message).font(.footnote)}
        }.padding().navigationTitle("Screen Time names").navigationBarTitleDisplayMode(.inline)
    }
}
