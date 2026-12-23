import AppIntents
import BackgroundTasks
import SwiftUI

@main
struct Hyperthymesia: App {
  @Environment(\.scenePhase) private var phase
  @StateObject private var store = PhoneStore.shared
  static let refreshID = "com.johansardar.hyperthymesia.sync"
  init() { PhoneStore.shared.start() }

  var body: some Scene {
    WindowGroup {
      DaybookView(store: store)
        .task(id: store.day) { await store.loadDay() }
        .onChange(of: store.demo) { store.reload() }
        .task {
          // Developer launch commands from a paired Mac: --block id,id or --unblock.
          let args = ProcessInfo.processInfo.arguments
          if args.contains("--unblock") { AppBlock.shared.unblock() }
          if let i = args.firstIndex(of: "--block"), i + 1 < args.count {
            await AppBlock.shared.block(Set(args[i + 1].split(separator: ",").map(String.init)))
          }
        }
        .onChange(of: phase, initial: true) { _, phase in
          if phase == .active {
            Task {
              await store.hub.refresh()
              await store.sync()
            }
          } else if phase == .background {
            Self.schedule()
          }
        }
    }
    .backgroundTask(.appRefresh(Self.refreshID)) {
      await Self.schedule()
      await PhoneStore.shared.hub.refresh()
      await PhoneStore.shared.sync()
    }
  }

  static func schedule() {
    guard PhoneStore.shared.connection != nil || PhoneStore.shared.hub.isEnabled("motion") else {
      return
    }
    do { try BGTaskScheduler.shared.submit(BGAppRefreshTaskRequest(identifier: refreshID)) } catch {
      PhoneStore.shared.status = "Background refresh unavailable. Open the app to sync."
    }
  }
}

enum Transition: String, AppEnum {
  case open, close, event
  static var typeDisplayRepresentation: TypeDisplayRepresentation = "Transition"
  static var caseDisplayRepresentations: [Self: DisplayRepresentation] = [
    .open: "Opened", .close: "Closed", .event: "Activity",
  ]
}

// The user chooses the app and transition in a personal Shortcuts automation.
struct RecordTransition: AppIntent {
  static var title: LocalizedStringResource = "Log an activity in Hyperthymesia"
  static var description = IntentDescription(
    "Add this automation's execution time to your daybook.")
  @Parameter(title: "App or activity") var name: String
  @Parameter(title: "Transition") var action: Transition
  @MainActor func perform() async throws -> some IntentResult {
    let label = name.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !label.isEmpty else { throw JournalError.invalid("Choose an app or activity.") }
    let event = PhoneEvent.transition(label, action: action.rawValue, at: .now)
    guard PhoneStore.shared.record([event]) else {
      throw JournalError.invalid("Unable to save activity.")
    }
    return .result()
  }
}
