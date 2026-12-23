import AuthenticationServices
import CryptoKit
import Ghoul
import SwiftUI

struct ManualEntryView: View {
  @ObservedObject var store: PhoneStore
  @Environment(\.dismiss) var dismiss
  @State var title = ""
  @State var note = ""
  @State var project = ""
  @State var start = Date()
  @State var end = Date()
  @State var hasEnd = false
  var body: some View {
    Form {
      if store.demo { Text("Turn off sample data in Settings to add a real entry.") }
      TextField("Activity", text: $title)
      TextField("Project or routine", text: $project)
      TextField("Details", text: $note, axis: .vertical)
      DatePicker("Start", selection: $start)
      Toggle("Include end time", isOn: $hasEnd)
      if hasEnd { DatePicker("End", selection: $end, in: start...) }
      GhoulAction("Save entry") {
        let event = PhoneEvent(
          id: "manual." + UUID().uuidString, kind: "manual", start: start, end: hasEnd ? end : nil,
          title: title, summary: note, details: ["Project": project])
        if store.record([event]) {
          store.day = start
          dismiss()
        }
      }.disabled(
        store.demo || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
          || (hasEnd && end < start))
      if !store.status.isEmpty { Text(store.status).font(.footnote) }
    }
    .navigationTitle("New entry")
    .onAppear {
      start =
        Calendar.current.date(
          bySettingHour: Calendar.current.component(.hour, from: .now),
          minute: Calendar.current.component(.minute, from: .now), second: 0, of: store.day)
        ?? store.day
      end = start
    }
  }
}

struct SettingsView: View {
  @ObservedObject var store: PhoneStore
  @Environment(\.webAuthenticationSession) private var browser
  @AppStorage("accountPortal") private var portal =
    Bundle.main.object(forInfoDictionaryKey: "HXAccountOrigin") as? String ?? ""
  @State private var pending: AccountLogin?
  @State private var history = false
  @State private var input = ""
  @State private var reader = ""
  @State private var scan = false
  @State private var busy = false
  @State private var failure: String?
  @State private var confirm = false

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: GhoulSpace.medium) {
        Text("Settings").font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
        Group {
          SettingDestination(title: "Control", symbol: "shield.lefthalf.filled") { ControlView() }
          Text("Activity sources").font(.headline).padding(.top, GhoulSpace.medium)
            .accessibilityAddTraits(.isHeader)
          Sources(hub: store.hub)

          SettingDestination(title: "Shortcuts", symbol: "bolt.fill") {
            ScrollView {
              Text(
                "In Shortcuts, create an App automation. Pick one app and select Is Opened. Add “Log an activity in Hyperthymesia”, enter its name and choose Opened. Select Run Immediately. Repeat with Is Closed and Closed.\n\nFor CarPlay, charging, Focus or a different trigger, choose Activity and enter a label. Each entry records when the automation runs. Missing transitions stay unknown."
              )
              .padding()
            }.navigationTitle("Shortcuts")
          }
        }
        Group {
          Text("Account & sync").font(.headline).padding(.top, GhoulSpace.medium)
            .accessibilityAddTraits(.isHeader)
          if let connection = store.connection {
            Text(connection.server.absoluteString).textSelection(.enabled)
            Text("\(store.queue) pending").font(.subheadline)
            if let date = store.lastSync {
              Text("Last sync \(date, style:.relative) ago").font(.footnote)
            }
            GhoulAction(store.syncing ? "Syncing…" : "Sync now") { Task { await store.refresh() } }
              .disabled(store.syncing || store.demo)
            if connection.reader.isEmpty {
              SecureField("Mac reader token", text: $reader).textInputAutocapitalization(.never)
                .autocorrectionDisabled().textContentType(.oneTimeCode)
              GhoulAction("Connect history") {
                perform {
                  try store.reader(reader)
                  reader = ""
                  await store.loadDay()
                }
              }.disabled(reader.isEmpty)
            } else {
              GhoulAction("Disconnect history") { perform { try store.reader("") } }
            }
            GhoulAction(connection.owner == nil ? "Disconnect Mac" : "Sign out", role: .destructive)
            { confirm = true }
            .confirmationDialog(
              "Remove this phone’s credentials? Your local journal and existing server copies will stay.",
              isPresented: $confirm
            ) {
              Button("Disconnect", role: .destructive) { perform { try await store.signOut() } }
            }
          } else {
            if let pending {
              Text(pending.server.absoluteString).textSelection(.enabled)
              GhoulSwitch("Read Mac and iPhone history", isOn: $history)
              Text("This includes raw entries and their sources. Sharing is configured separately.")
                .font(.footnote)
              GhoulAction("Connect this iPhone") {
                perform {
                  defer {
                    self.pending = nil
                    history = false
                  }
                  try store.install(await pending.connect(history: history))
                  await store.loadDay()
                }
              }
              GhoulAction("Cancel") {
                self.pending = nil
                history = false
              }
            } else {
              Text("Account server").font(.subheadline)
              TextField("https://your-server", text: $portal)
                .accessibilityLabel("Account server address").keyboardType(.URL)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
              GhoulAction("Sign in to Hyperthymesia") { perform { try await signIn() } }
                .disabled(portal.isEmpty)
              Text("Or pair directly without an account").font(.subheadline)
              GhoulAction("Scan Mac code") { scan = true }
              SecureField("Or paste pairing link", text: $input).textInputAutocapitalization(.never)
                .autocorrectionDisabled().textContentType(.oneTimeCode)
              if let link = try? PairLink(input) {
                Text(link.server.absoluteString).textSelection(.enabled)
                GhoulAction("Pair with this Mac") {
                  perform {
                    try await store.pair(link)
                    input = ""
                  }
                }
              } else if !input.isEmpty {
                Text("Enter a valid Mac pairing link.").foregroundStyle(.secondary)
              }
            }
          }
          if let failure { Text(failure).foregroundStyle(.red) }
          if !store.status.isEmpty { Text(store.status).font(.footnote) }
        }.disabled(busy)
        if store.connection != nil {
          Group {
            Text("Share with server").font(.headline).padding(.top, GhoulSpace.medium)
              .accessibilityAddTraits(.isHeader)
            Text(
              "Selected sources send existing and future entries to your server with their details, such as coordinates, sleep stages, readings and app use. Its configured AI provider may receive them. Turning sharing off leaves prior copies on your server."
            ).font(.footnote)
            ForEach(["location", "motion", "health", "screen_time", "shortcut", "manual"], id: \.self) { source in
              GhoulSwitch(
                [
                  "location": "Places and trips", "motion": "Movement",
                  "health": "Health: sleep, workouts and readings",
                  "screen_time": "Screen Time: apps and websites", "shortcut": "Shortcuts",
                  "manual": "Manual entries",
                ][source]!,
                isOn: Binding(
                  get: { store.sources.contains(source) }, set: { store.share(source, enabled: $0) }
                ))
            }
            Text(
              "Allow individual requests for more evidence from selected sources, such as steps during a movement. Your server stores answers and may share them with its configured AI provider."
            ).font(.footnote)
            GhoulSwitch(
              "Answer detail requests",
              isOn: Binding(get: { store.allowsDetails }, set: store.shareDetails))
          }
        }
        Group {
          Text("Daybook").font(.headline).padding(.top, GhoulSpace.medium).accessibilityAddTraits(
            .isHeader)
          GhoulSwitch("Sample data", systemImage: "flask.fill", isOn: $store.demo)
          Text("Samples are separate from recording and never sync.").font(.footnote)
            .foregroundStyle(
              .secondary)
        }
      }.frame(maxWidth: 680, alignment: .leading).padding(.horizontal, GhoulSpace.large).padding(
        .bottom, GhoulSpace.section)
    }
    .textFieldStyle(.roundedBorder)
    .scrollDismissesKeyboard(.interactively)
    .background(GhoulColor.canvas.ignoresSafeArea())
    .navigationBarTitleDisplayMode(.inline)
    .toolbar(.hidden, for: .navigationBar)
    .safeAreaInset(edge: .top, spacing: 0) {
      Color.clear.frame(height: 1).background(GhoulColor.canvas.ignoresSafeArea(edges: .top))
    }
    .sheet(isPresented: $scan) { PairScanner { input = $0 } }
  }
  private func signIn() async throws {
    let origin = try AccountLogin.origin(portal)
    let verifier = AccountLogin.random()
    let challenge = SHA256.hash(data: Data(verifier.utf8)).map { String(format: "%02x", $0) }
      .joined()
    let url = origin.appending(path: "account").appending(queryItems: [
      .init(name: "phone", value: challenge)
    ])
    let callback = try await browser.authenticate(
      using: url, callbackURLScheme: "hyperthymesia", preferredBrowserSession: .ephemeral)
    guard callback.host == "account",
      let items = URLComponents(url: callback, resolvingAgainstBaseURL: false)?.queryItems,
      items.first(where: { $0.name == "phone" })?.value == challenge,
      let server = items.first(where: { $0.name == "server" })?.value,
      let ticket = items.first(where: { $0.name == "ticket" })?.value,
      ticket.count == 64, ticket.allSatisfy(\.isHexDigit)
    else { throw JournalError.invalid("Sign-in could not be verified.") }
    pending = AccountLogin(
      server: try AccountLogin.origin(server), verifier: verifier, ticket: ticket)
  }
  private func perform(_ action: @escaping @MainActor () async throws -> Void) {
    busy = true
    failure = nil
    Task {
      defer { busy = false }
      do { try await action() } catch { failure = error.localizedDescription }
    }
  }
}

private struct Sources: View {
  @ObservedObject var hub: SensorHub
  var body: some View {
    ForEach(["health", "motion", "location"], id: \.self) { source in
      let title = [
        "health": "Sleep and workouts", "motion": "Movement", "location": "Location visits",
      ][source]!
      let symbol = ["health": "heart.fill", "motion": "figure.walk", "location": "location.fill"][
        source]!
      VStack(alignment: .leading, spacing: 0) {
        GhoulSwitch(
          title, systemImage: symbol,
          isOn: Binding(
            get: { hub.isEnabled(source) },
            set: { active in
              if active { Task { await hub.enable(source) } } else { hub.disable(source) }
            }))
        if let status = hub.status[source] {
          Text(status).font(.footnote).foregroundStyle(.secondary).padding(.leading, 36)
        }
      }
    }
    ScreenTimeSetting()
    SettingDestination(title: "Screen Time names", symbol: "tag") { ActivityNames() }
    if let status = hub.status["screen_time"] {
      Text(status).font(.footnote).foregroundStyle(.secondary).padding(.leading, 36)
    }
    SettingDestination(title: "Health metrics", symbol: "waveform.path.ecg") {
      HealthMetricsView(hub: hub)
    }
    SettingDestination(title: "Saved places", symbol: "mappin") { KnownPlacesView(hub: hub) }
  }
}

private struct SettingDestination<Destination: View>: View {
  let title: String
  let symbol: String
  @ViewBuilder var destination: () -> Destination
  var body: some View {
    NavigationLink(destination: destination) {
      HStack(spacing: GhoulSpace.medium) {
        Image(systemName: symbol).frame(width: 24).accessibilityHidden(true)
        Text(title)
        Spacer()
        Image(systemName: "chevron.forward").font(.footnote.weight(.semibold)).foregroundStyle(
          .secondary)
      }.frame(minHeight: 44).contentShape(Rectangle())
    }.buttonStyle(.plain)
  }
}
