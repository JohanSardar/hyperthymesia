import Ghoul
import SwiftUI

struct EntryRow: View {
    let entry: PhoneEntry
    let timeline: Bool
    let store: PhoneStore
    let onEdit: (() -> Void)?
    @Environment(\.dynamicTypeSize) private var type

    private var accent: Color {
        GhoulColor.category(timeline || entry.project.isEmpty ? entry.area : entry.project)
    }
    private var time: String {
        if let end = entry.interval?.end { return "\(clock(entry.start)) – \(clock(end))" }
        return clock(entry.start)
    }

    var body: some View {
        HStack(alignment: .top, spacing: GhoulSpace.medium) {
            if timeline {
                Circle().fill(accent).frame(width: 9, height: 9)
                    .padding(.top, 20).accessibilityHidden(true)
            }
            GhoulDisclosure {
                VStack(alignment: .leading, spacing: GhoulSpace.small) {
                    HStack(alignment: .firstTextBaseline) {
                        Text(time)
                        Spacer(minLength: 0)
                        if let duration = entry.interval?.duration {
                            Text(elapsed(duration))
                        }
                    }
                    .font(.footnote.monospacedDigit())
                    .foregroundStyle(GhoulColor.secondary)
                    Text(entry.title).font(.headline).multilineTextAlignment(.leading)
                    let layout = type.isAccessibilitySize || entry.apps.count > 3
                        ? AnyLayout(VStackLayout(alignment: .leading, spacing: GhoulSpace.small))
                        : AnyLayout(HStackLayout(spacing: GhoulSpace.small))
                    layout {
                        AppMarks(apps: entry.apps, kind: entry.kind)
                        let tags = [entry.project, entry.area].filter { !$0.isEmpty }
                        if !tags.isEmpty {
                            Text(tags.joined(separator: "  ·  "))
                                .font(.subheadline.weight(.medium))
                                .foregroundStyle(accent)
                                .multilineTextAlignment(.leading)
                        }
                    }
                }
            } detail: {
                VStack(alignment: .leading, spacing: GhoulSpace.medium) {
                    if !entry.summary.isEmpty {
                        Text(entry.summary).font(.body).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                    if !entry.goal.isEmpty {
                        Label(entry.goal, systemImage: "target").font(.subheadline)
                    }
                    ForEach(entry.steps) { step in
                        GhoulDisclosure {
                            VStack(alignment: .leading, spacing: GhoulSpace.tiny) {
                                if let start = step.start {
                                    Text(clock(start) + (step.end.map { " – " + clock($0) } ?? ""))
                                        .font(.caption.monospacedDigit()).foregroundStyle(GhoulColor.secondary)
                                }
                                Text(step.title).font(.subheadline.weight(.semibold))
                                    .multilineTextAlignment(.leading)
                                if !step.apps.isEmpty { AppMarks(apps: step.apps, kind: "") }
                            }
                        } detail: {
                            Text(step.detail.isEmpty ? "No additional step detail." : step.detail)
                                .font(.subheadline).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                        }
                    }
                    GhoulDisclosure {
                        Label("Evidence", systemImage: "doc.text.fill")
                            .font(.subheadline.weight(.medium))
                    } detail: {
                        Evidence(entry: entry, store: store)
                    }
                    if let onEdit {
                        Button(action: onEdit) {
                            Label("Organize", systemImage: "tag.fill")
                                .font(.subheadline.weight(.medium)).frame(minHeight: 44)
                        }
                    }
                }
            }
            .padding(.vertical, GhoulSpace.large)
        }
        .background(alignment: .leading) {
            if timeline {
                Rectangle().fill(GhoulColor.secondary.opacity(0.25)).frame(width: 1).padding(.leading, 4)
            }
        }
    }
}

private struct Evidence: View {
    let entry: PhoneEntry
    let store: PhoneStore

    var body: some View {
        VStack(alignment: .leading, spacing: GhoulSpace.medium) {
            Text(entry.start.formatted(date: .abbreviated, time: .standard))
            if let end = entry.end {
                Text("Until \(end.formatted(date: .abbreviated, time: .standard))")
            }
            if !entry.apps.isEmpty { Text(entry.apps.joined(separator: " · ")) }
            LoadEvidence(fetch: { try await store.detail(for: entry) }) { fields in
                if fields.isEmpty { Text("No additional evidence available.") }
                ForEach(fields.keys.sorted(), id: \.self) { key in
                    VStack(alignment: .leading, spacing: GhoulSpace.tiny) {
                        Text(key).font(.footnote.bold()).foregroundStyle(GhoulColor.secondary)
                        Text(fields[key] ?? "").fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            ForEach(store.refs(for: entry), id: \.self) { ref in
                GhoulDisclosure {
                    Text("Record #\(ref.id)").font(.subheadline.weight(.medium))
                } detail: {
                    LoadEvidence(fetch: { try await store.cite(ref) }) { value in
                        Text(value).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
        .font(.subheadline)
        .textSelection(.enabled)
    }
}

/// Each expanded source has independent loading, cancellation and retry.
private struct LoadEvidence<Value, Content: View>: View {
    let fetch: () async throws -> Value
    @ViewBuilder let content: (Value) -> Content
    @State private var data: Value?
    @State private var failure: String?
    @State private var retry = 0

    var body: some View {
        VStack(alignment: .leading, spacing: GhoulSpace.small) {
            if let failure {
                Text(failure).foregroundStyle(.red)
                GhoulAction("Retry") { retry += 1 }
            } else if let data {
                content(data)
            } else {
                ProgressView("Loading evidence")
            }
        }
        .task(id: retry) {
            guard data == nil else { return }
            failure = nil
            do {
                let result = try await fetch()
                try Task.checkCancellation()
                data = result
            } catch {
                if !Task.isCancelled { failure = error.localizedDescription }
            }
        }
    }
}

struct AppMarks: View {
    let apps: [String]
    let kind: String
    @ScaledMetric(relativeTo: .subheadline) private var size = 20.0
    private static let marks = [
        "Chrome": "MarkChrome", "Google Chrome": "MarkChrome", "T3 Code": "MarkT3",
        "GitHub": "MarkGithub", "Messages": "MarkMessages", "Notes": "MarkNotes", "X": "MarkX"
    ]
    private static let symbols = [
        "manual.meal": "fork.knife",
        "health.sleep": "bed.double.fill", "health.workout": "dumbbell.fill", "health.sample": "heart.fill", "screen_time.hour": "hourglass",
        "motion.activity": "figure.walk",
        "location.visit": "mappin", "location.change": "location.fill", "mac": "desktopcomputer"
    ]

    static func hasArtwork(_ app: String) -> Bool { marks[app] != nil }

    var body: some View {
        if apps.isEmpty {
            Image(systemName: Self.symbols[kind] ?? "iphone")
                .foregroundStyle(.primary)
                .accessibilityHidden(true)
        } else {
            MarkFlow {
                ForEach(Array(apps.enumerated()), id: \.offset) { _, app in
                    Group {
                        if let mark = Self.marks[app] {
                            Image(mark).resizable().scaledToFit().frame(width: size, height: size)
                        } else {
                            Text(app).font(.caption.weight(.medium))
                        }
                    }
                    .foregroundStyle(.primary)
                    .accessibilityLabel(app)
                }
            }
        }
    }
}

/// Fits the actual logo or fallback name, wrapping before the next mark.
private struct MarkFlow: Layout {
    private func layout(_ width: CGFloat, _ views: Subviews,
                        place: (LayoutSubview, CGPoint, CGSize) -> Void) -> CGSize {
        var x: CGFloat = 0
        var y: CGFloat = 0
        var height: CGFloat = 0
        var measured: CGFloat = 0
        for view in views {
            let size = view.sizeThatFits(.init(width: width, height: nil))
            if x > 0 && x + size.width > width {
                x = 0
                y += height + GhoulSpace.tiny
                height = 0
            }
            place(view, CGPoint(x: x, y: y), size)
            measured = max(measured, x + size.width)
            height = max(height, size.height)
            x += size.width + GhoulSpace.tiny
        }
        return CGSize(width: measured, height: y + height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        layout(proposal.width ?? .greatestFiniteMagnitude, subviews) { _, _, _ in }
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        _ = layout(bounds.width, subviews) { view, position, size in
            view.place(at: CGPoint(x: bounds.minX + position.x, y: bounds.minY + position.y),
                       proposal: ProposedViewSize(size))
        }
    }
}
