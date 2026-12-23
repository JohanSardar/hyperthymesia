import SwiftUI

/// Lazy by design. Expensive descendants only exist while the row is open.
public struct GhoulDisclosure<Label: View, Detail: View>: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var expanded = false
    private let label: () -> Label
    private let detail: () -> Detail

    public init(@ViewBuilder label: @escaping () -> Label, @ViewBuilder detail: @escaping () -> Detail) {
        self.label = label
        self.detail = detail
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: GhoulSpace.small) {
            Button {
                withAnimation(reduceMotion ? nil : .smooth) { expanded.toggle() }
            } label: {
                HStack(spacing: GhoulSpace.small) {
                    label().frame(maxWidth: .infinity, alignment: .leading)
                    Image(systemName: "chevron.forward")
                        .font(.caption.weight(.bold))
                        .foregroundStyle(GhoulColor.secondary)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                        .accessibilityHidden(true)
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            if expanded {
                detail().transition(.opacity)
            }
        }
        .lineLimit(nil)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// A compact text switcher that becomes a menu when labels no longer fit.
public struct GhoulPicker<Value: Hashable>: View {
    @Binding private var selection: Value
    private let title: LocalizedStringKey
    private let choices: [Value]
    private let label: (Value) -> String

    public init(_ title: LocalizedStringKey, selection: Binding<Value>, choices: [Value],
                label: @escaping (Value) -> String) {
        self.title = title
        _selection = selection
        self.choices = choices
        self.label = label
    }

    public var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: GhoulSpace.tiny) {
                ForEach(choices, id: \.self) { item in
                    let active = item == selection
                    Button {
                        selection = item
                    } label: {
                        Text(label(item))
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(active ? GhoulColor.accent : GhoulColor.secondary)
                            .padding(.horizontal, GhoulSpace.small)
                            .padding(.vertical, GhoulSpace.small)
                            .background(active ? GhoulColor.selection : .clear, in: .capsule)
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(active ? .isSelected : [])
                }
            }
            .fixedSize(horizontal: true, vertical: false)
            Picker(title, selection: $selection) {
                ForEach(choices, id: \.self) { item in Text(label(item)).tag(item) }
            }
            .pickerStyle(.menu)
        }
        .sensoryFeedback(.selection, trigger: selection)
    }
}

public struct GhoulDayPicker: View {
    @Binding private var date: Date
    @Environment(\.calendar) private var calendar
    @State private var showCalendar = false

    public init(date: Binding<Date>) { _date = date }

    public var body: some View {
        HStack(spacing: 0) {
            Button {
                showCalendar = true
            } label: {
                HStack(spacing: GhoulSpace.small) {
                    Text(date, format: .dateTime.weekday(.abbreviated).month(.abbreviated).day())
                        .font(.title2.bold())
                        .multilineTextAlignment(.leading)
                    Image(systemName: "chevron.down").font(.caption.bold()).foregroundStyle(GhoulColor.secondary)
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(date.formatted(date: .complete, time: .omitted))
            .accessibilityHint("Choose a date")
            Spacer()
            GhoulIconButton("Previous day", systemImage: "chevron.backward") { step(-1) }
            GhoulIconButton("Next day", systemImage: "chevron.forward") { step(1) }
        }
        .sheet(isPresented: $showCalendar) {
            NavigationStack {
                ScrollView {
                    DatePicker("Date", selection: $date, displayedComponents: .date)
                        .datePickerStyle(.graphical)
                        .padding()
                }
                .navigationTitle("Choose a date")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { showCalendar = false }
                    }
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Today") { date = Date(); showCalendar = false }
                    }
                }
            }
            .presentationDetents([.medium, .large])
        }
    }

    private func step(_ amount: Int) {
        if let next = calendar.date(byAdding: .day, value: amount, to: date) { date = next }
    }
}

/// Bind to the effective state, including changes made outside the app.
public struct GhoulSwitch: View {
    private let title: String
    private let symbol: String?
    @Binding private var isOn: Bool
    private let busy: Bool

    public init(_ title: String, systemImage: String? = nil, isOn: Binding<Bool>, busy: Bool = false) {
        self.title = title
        self.symbol = systemImage
        self._isOn = isOn
        self.busy = busy
    }

    public var body: some View {
        Toggle(isOn: $isOn) {
            HStack(spacing: GhoulSpace.medium) {
                if let symbol {
                    Image(systemName: symbol).symbolVariant(.fill).frame(width: 24).accessibilityHidden(true)
                }
                Text(title).fixedSize(horizontal: false, vertical: true)
                if busy { ProgressView().controlSize(.small) }
            }
        }
        .toggleStyle(.switch)
        .tint(GhoulColor.accent)
        .disabled(busy)
        .frame(minHeight: 44)
    }
}

/// Standalone, one-time command. Never use for an on/off preference.
public struct GhoulAction: View {
    private let title: String
    private let role: ButtonRole?
    private let action: () -> Void

    public init(_ title: String, role: ButtonRole? = nil, action: @escaping () -> Void) {
        self.title = title
        self.role = role
        self.action = action
    }

    public var body: some View {
        Button(role: role, action: action) {
            Text(title).font(.body.weight(.medium)).fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, minHeight: 32)
        }
        .buttonStyle(.bordered)
        .tint(role == .destructive ? Color.red : GhoulColor.accent)
        .buttonBorderShape(.capsule)
    }
}
