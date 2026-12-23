import SwiftUI
import Ghoul

struct ActivityStrip: View {
    let entries: [PhoneEntry]
    let day: DateInterval
    var color: Color?

    var body: some View {
        Canvas { context, size in
            let track = CGRect(origin: .zero, size: size)
            context.fill(Path(roundedRect: track, cornerRadius: 3), with: .color(GhoulColor.soft))
            for entry in entries where entry.overlaps(day) {
                let start = max(day.start, entry.start)
                let end = min(day.end, entry.interval?.end ?? start)
                let x = start.timeIntervalSince(day.start) / day.duration * size.width
                let width = end.timeIntervalSince(start) / day.duration * size.width
                let rect = CGRect(x: x, y: 0, width: width > 0 ? width : 1, height: size.height)
                context.fill(Path(rect), with: .color(color ?? GhoulColor.category(entry.area)))
            }
        }
        .frame(height: 12)
        .clipShape(.rect(cornerRadius: 3))
        .accessibilityHidden(true)
    }
}

struct InsightsView: View {
    let entries: [PhoneEntry]
    let rows: [PhoneEntry]
    let day: DateInterval
    let store: PhoneStore
    let openDay: (Date) -> Void
    @Environment(\.calendar) private var calendar
    @State private var lens = Lens.week

    private enum Lens: String, CaseIterable {
        case week = "Week", detours = "Detours", clock = "Body clock", intent = "Intent"
    }

    var body: some View {
        GhoulPicker("Insight", selection: $lens, choices: Lens.allCases, label: { $0.rawValue })
        VStack(alignment: .leading, spacing: GhoulSpace.large) {
            switch lens {
            case .week:
                VStack(alignment: .leading, spacing: GhoulSpace.large) { week }
                    .task(id: day.start) { await store.loadDay(week: true) }
            case .detours: detours
            case .clock: bodyClock
            case .intent: intent
            }
        }.id(lens.rawValue + day.start.description)
        ScreenTimeReportLink(day: day.start)
    }

    private func intro(_ title: String, _ note: String) -> some View {
        VStack(alignment: .leading, spacing: GhoulSpace.small) {
            Text(title).font(.title.bold()).accessibilityAddTraits(.isHeader)
            Text(note).font(.subheadline).foregroundStyle(GhoulColor.secondary)
        }
    }

    @ViewBuilder private var week: some View {
        intro("Seven days", "Recorded time from midnight to midnight. Tap a day to open its log. Blank days have no loaded entries.")
        ForEach(-6...0, id: \.self) { offset in
            if let date = calendar.date(byAdding: .day, value: offset, to: day.start),
               let bounds = calendar.dateInterval(of: .day, for: date) {
                let subset = rows.filter { $0.overlaps(bounds) }
                let duration = subset.coverage(in: bounds)
                Button { openDay(date) } label: {
                    VStack(spacing: GhoulSpace.small) {
                        HStack(alignment: .firstTextBaseline) {
                            Text(date, format: .dateTime.weekday(.abbreviated).day().month(.abbreviated))
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(offset == 0 ? GhoulColor.accent : GhoulColor.ink)
                            Spacer()
                            Text(duration > 0 ? elapsed(duration) : subset.isEmpty ? "—" : "Events only")
                                .font(.footnote.monospacedDigit()).foregroundStyle(GhoulColor.secondary)
                            Image(systemName: "chevron.forward").font(.caption2.bold())
                        }
                        ActivityStrip(entries: subset, day: bounds)
                    }
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
        }
        Text("Selected day by area").font(.headline)
        breakdown(entries, level: .area)
    }

    private var returns: [(start: PhoneEntry, away: [PhoneEntry], back: PhoneEntry)] {
        let sessions = entries.filter { !$0.project.isEmpty && $0.interval != nil }
        var result: [(PhoneEntry, [PhoneEntry], PhoneEntry)] = []
        var latest: [String: Int] = [:]
        for (index, back) in sessions.enumerated() {
            if let previous = latest[back.project], let end = sessions[previous].end, end < back.start {
                let away = sessions[(previous + 1)..<index].filter {
                    $0.start >= end && ($0.end ?? $0.start) <= back.start
                }
                if !away.isEmpty { result.append((sessions[previous], away, back)) }
            }
            if let previous = latest[back.project],
               let end = sessions[previous].end, let next = back.end, next <= end { continue }
            latest[back.project] = index
        }
        return result
    }

    @ViewBuilder private var detours: some View {
        intro("Returns to a project", "Gaps between sessions of the same project with other projects recorded in between. Elapsed gaps can include unrecorded time.")
        let matches = returns
        if matches.isEmpty {
            ContentUnavailableView("No returns recorded", systemImage: "arrow.uturn.backward")
        }
        ForEach(matches, id: \.back.id) { match in
            if let end = match.start.end {
                GhoulDisclosure {
                    VStack(alignment: .leading, spacing: GhoulSpace.small) {
                        Text(match.back.project).font(.headline)
                            .foregroundStyle(GhoulColor.category(match.back.project))
                        Text("\(clock(end)) – \(clock(match.back.start)) · \(elapsed(match.back.start.timeIntervalSince(end)))")
                            .font(.footnote.monospacedDigit())
                    }
                } detail: {
                    ForEach(match.away) { entry in
                        Text("\(clock(entry.start)) · \(entry.title)").font(.subheadline)
                    }
                }
            }
        }
    }

    @ViewBuilder private var bodyClock: some View {
        let activity = entries.filter { ["health.sleep", "health.workout", "motion.activity"].contains($0.kind) }
        intro("Activity & sleep", "Sleep windows can include time awake. Expand the evidence for recorded stages. Movement describes the device.")
        if activity.isEmpty {
            ContentUnavailableView("No health or movement entries", systemImage: "heart.fill",
                                   description: Text("Check access in Settings or choose another date."))
        } else {
            ForEach(activity) { entry in
                EntryRow(entry: entry, timeline: true, store: store, onEdit: nil)
            }
        }
    }

    @ViewBuilder private var intent: some View {
        intro("Apps by project", "Each app is associated with the whole entry. These durations can overlap and do not measure foreground use.")
        let apps = Set(entries.flatMap(\.apps)).sorted()
        if apps.isEmpty {
            ContentUnavailableView("No apps recorded", systemImage: "square.stack.3d.up.fill")
        }
        ForEach(apps, id: \.self) { app in
            let related = entries.filter { $0.apps.contains(app) }
            let duration = related.coverage(in: day)
            GhoulDisclosure {
                HStack {
                    if AppMarks.hasArtwork(app) { AppMarks(apps: [app], kind: "") }
                    Text(app).font(.headline)
                    Spacer()
                    if duration > 0 { Text(elapsed(duration)).font(.footnote.monospacedDigit()) }
                }
            } detail: {
                breakdown(related, level: .project)
            }
        }
    }

    @ViewBuilder private func breakdown(_ subset: [PhoneEntry], level: Grouping) -> some View {
        let groups = Dictionary(grouping: subset, by: level.label)
        ForEach(groups.keys.sorted(), id: \.self) { key in
            let items = groups[key] ?? []
            let duration = items.coverage(in: day)
            VStack(alignment: .leading, spacing: GhoulSpace.small) {
                HStack {
                    Text(key).font(.subheadline.weight(.medium))
                    Spacer()
                    Text(duration > 0 ? elapsed(duration) : "Events only").font(.footnote.monospacedDigit())
                }
                ActivityStrip(entries: items, day: day, color: GhoulColor.category(key))
            }
        }
    }
}
