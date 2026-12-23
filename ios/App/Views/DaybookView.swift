import SwiftUI
import Ghoul

struct DaybookView: View {
    @ObservedObject var store: PhoneStore
    @Environment(\.calendar) private var calendar
    @State private var tab = Page.daybook
    @State private var assignments: [String: EntryLabels] = [:]
    @State private var assignmentError: String?
    @State private var editing: PhoneEntry?
    @State private var layout: Layout = .log
    @State private var grouping: Grouping = .area
    @State private var query = ""
    @State private var searching = false
    @FocusState private var searchFocus: Bool

    private enum Page { case daybook, groups, insights, settings }
    private enum Layout: String, CaseIterable { case log = "Log", timeline = "Timeline" }

    var body: some View {
        let rows = store.entries.map { assignments[$0.id]?.applying(to: $0) ?? $0 }
            .sorted { $0.start < $1.start }
        let day = calendar.dateInterval(of: .day, for: store.day)!
        let entries = rows.filter { $0.overlaps(day) }
        TabView(selection: $tab) {
            Tab("Daybook", systemImage: "book.closed.fill", value: Page.daybook) {
                page {
                    log(entries: entries, day: day)
                }
            }
            Tab("Groups", systemImage: "square.stack.3d.up.fill", value: Page.groups) {
                page {
                    groups(entries: entries, day: day)
                }
            }
            Tab("Insights", systemImage: "chart.bar.fill", value: Page.insights) {
                page {
                    InsightsView(entries: entries, rows: rows, day: day, store: store) { date in
                        store.day = date
                        tab = .daybook
                    }
                }
            }
            Tab("Settings", systemImage: "gearshape.fill", value: Page.settings) {
                NavigationStack { SettingsView(store: store) }
            }
        }
        .tint(GhoulColor.accent)
        .onChange(of: store.demo, initial: true) { _, demo in
            editing = nil
            assignments = [:]
            do {
                assignments = try EntryLabels.read(demo: demo)
                assignmentError = nil
            } catch { assignmentError = error.localizedDescription }
        }
        .sheet(item: $editing) { entry in
            LabelEditor(entry: entry, canReset: assignments[entry.id] != nil) { change in
                var next = assignments
                next[entry.id] = change
                try EntryLabels.save(next, demo: store.demo)
                assignments = next
            }
        }
    }

    private func page<Body: View>(@ViewBuilder content: () -> Body) -> some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: GhoulSpace.medium) {
                    if store.demo {
                        Label("Sample data", systemImage: "flask.fill")
                            .font(.caption.bold())
                            .foregroundStyle(GhoulColor.accent)
                    }
                    if let assignmentError {
                        Text("Couldn’t read saved labels. \(assignmentError)")
                            .font(.footnote).foregroundStyle(.red)
                    }
                    content()
                    if !store.status.isEmpty {
                        Text(store.status).font(.footnote).foregroundStyle(GhoulColor.secondary)
                            .textSelection(.enabled).padding(.vertical)
                    }
                }
                .frame(maxWidth: 680, alignment: .leading)
                .padding(.horizontal, GhoulSpace.large)
                .padding(.bottom, GhoulSpace.section)
                .frame(maxWidth: .infinity)
            }
            .safeAreaInset(edge: .top, spacing: 0) {
                GhoulDayPicker(date: $store.day)
                    .frame(maxWidth: 680)
                    .padding(.horizontal, GhoulSpace.large)
                    .padding(.bottom, GhoulSpace.small)
                    .frame(maxWidth: .infinity)
                    .background(GhoulColor.canvas, ignoresSafeAreaEdges: .top)
            }
            .refreshable { await store.refresh() }
            .background(GhoulColor.canvas.ignoresSafeArea())
            .foregroundStyle(GhoulColor.ink)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar(.hidden, for: .navigationBar)
        }
    }

    @ViewBuilder private func log(entries: [PhoneEntry], day: DateInterval) -> some View {
        let hits = entries.filter { $0.matches(query) }
        HStack(spacing: 0) {
            GhoulPicker("View", selection: $layout, choices: Layout.allCases, label: { $0.rawValue })
            Spacer()
            GhoulIconButton(searching ? "Close search" : "Search entries", systemImage: searching ? "xmark" : "magnifyingglass") {
                searching.toggle()
                if !searching { query = "" }
                searchFocus = searching
            }
            NavigationLink {
                ManualEntryView(store: store)
            } label: {
                Image(systemName: "plus")
                    .font(.body.weight(.semibold)).frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }.accessibilityLabel("Add entry")
        }
        if searching {
            TextField("Search entries, apps and steps", text: $query)
                .focused($searchFocus)
                .textFieldStyle(.roundedBorder)
                .submitLabel(.search)
        }
        if hits.isEmpty {
            ContentUnavailableView(
                entries.isEmpty ? "No entries on this day" : "No matches",
                systemImage: entries.isEmpty ? "calendar" : "magnifyingglass",
                description: Text(entries.isEmpty ? "Pull to refresh or add an entry with +." : "Try another search.")
            )
        } else {
            let duration = hits.coverage(in: day)
            HStack {
                Text(hits.count == 1 ? "1 entry" : "\(hits.count) entries")
                Spacer()
                if duration > 0 { Text("\(elapsed(duration)) recorded") }
            }
            .font(.footnote.weight(.medium))
            .foregroundStyle(GhoulColor.secondary)
            if layout == .timeline {
                VStack(spacing: GhoulSpace.tiny) {
                    ActivityStrip(entries: hits, day: day)
                    HStack {
                        Text(clock(day.start))
                        Spacer()
                        Text(clock(day.start.addingTimeInterval(day.duration / 2)))
                        Spacer()
                        Text(clock(day.end))
                    }
                    .font(.caption.monospacedDigit()).foregroundStyle(GhoulColor.secondary)
                }.accessibilityHidden(true)
            }
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(hits) { entry in
                    EntryRow(entry: entry, timeline: layout == .timeline,
                             store: store, onEdit: assignmentError == nil ? { editing = entry } : nil)
                }
            }
            .id(day.start)
        }
    }

    @ViewBuilder private func groups(entries: [PhoneEntry], day: DateInterval) -> some View {
        Text("Projects & goals").font(.title.bold()).accessibilityAddTraits(.isHeader)
        GhoulPicker("Group by", selection: $grouping, choices: Grouping.allCases, label: { $0.rawValue })
        if entries.isEmpty {
            ContentUnavailableView("No entries to group", systemImage: "square.stack.3d.up.fill")
        } else {
            let groups = Dictionary(grouping: entries, by: grouping.label)
            LazyVStack(alignment: .leading, spacing: GhoulSpace.section) {
                ForEach(groups.keys.sorted(), id: \.self) { key in
                    let members = groups[key] ?? []
                    let duration = members.coverage(in: day)
                    GhoulDisclosure {
                        VStack(alignment: .leading, spacing: GhoulSpace.small) {
                            HStack(alignment: .firstTextBaseline) {
                                Text(key).font(.title3.bold()).foregroundStyle(GhoulColor.category(key))
                                Spacer()
                                if duration > 0 { Text(elapsed(duration)).font(.subheadline.monospacedDigit()) }
                            }
                            Text(members.count == 1 ? "1 entry" : "\(members.count) entries")
                                .font(.footnote).foregroundStyle(GhoulColor.secondary)
                            ActivityStrip(entries: members, day: day, color: GhoulColor.category(key))
                        }
                    } detail: {
                        ForEach(members) { entry in
                            EntryRow(entry: entry, timeline: false, store: store,
                                     onEdit: assignmentError == nil ? { editing = entry } : nil)
                        }
                    }
                }
            }.id(grouping.rawValue + day.start.description)
        }
    }
}

private struct LabelEditor: View {
    let entry: PhoneEntry
    let canReset: Bool
    let save: (EntryLabels?) throws -> Void
    @State private var labels: EntryLabels
    @State private var errorMessage: String?
    @Environment(\.dismiss) private var dismiss

    init(entry: PhoneEntry, canReset: Bool, save: @escaping (EntryLabels?) throws -> Void) {
        self.entry = entry
        self.canReset = canReset
        self.save = save
        _labels = State(initialValue: EntryLabels(entry))
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Area", text: $labels.area, prompt: Text("Area"))
                    TextField("Project", text: $labels.project, prompt: Text("Project"))
                    TextField("Goal", text: $labels.goal, prompt: Text("Goal"))
                } header: { Text(entry.title).textCase(nil) } footer: {
                    Text("These labels organize this entry on this iPhone.")
                }
                if canReset { GhoulAction("Use original labels") { commit(nil) } }
                if let errorMessage { Text(errorMessage).foregroundStyle(.red) }
            }
            .navigationTitle("Organize")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Save") { commit(labels) } }
            }
        }
    }

    private func commit(_ value: EntryLabels?) {
        do { try save(value); dismiss() }
        catch { errorMessage = error.localizedDescription }
    }
}
