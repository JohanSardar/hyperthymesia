import Ghoul
import SwiftUI
import UserNotifications

/// The blocks as this app shows them. PhoneControl does the work.
@MainActor
final class AppBlock: ObservableObject {
    static let shared = AppBlock()
    @Published private(set) var blocked = PhoneControl.blocked.sorted()
    @Published private(set) var note: String?

    func block(_ bundles: Set<String>) async {
        guard await PhoneControl.screenTimeAccess() else {
            note = "Turn on Screen Time access to block apps."
            return
        }
        await change { try PhoneControl.byHand(block: bundles) }
    }

    func unblock() async { await change { try PhoneControl.byHand(unblock: PhoneControl.blocked) } }

    private func change(_ make: () throws -> Void) async {
        do {
            try make()
            note = nil
        } catch { note = error.localizedDescription }
        blocked = PhoneControl.blocked.sorted()
        if let connection = PhoneStore.shared.connection { await checkIn(connection) }
    }

    private var running: Task<Void, Never>?

    /// A failure here only waits for the next check-in, which every sync makes.
    /// Opening the app asks for several at once, so they take turns.
    func checkIn(_ connection: Connection) async {
        let earlier = running
        let mine = Task {
            await earlier?.value
            await report(connection)
        }
        running = mine
        await mine.value
    }

    private func report(_ connection: Connection) async {
        if let notice = try? await PhoneControl.checkIn(connection) {
            // The push for the same change carries the same identifier and replaces this.
            try? await UNUserNotificationCenter.current().add(
                UNNotificationRequest(identifier: notice.id, content: notice.content, trigger: nil))
        }
        blocked = PhoneControl.blocked.sorted()
    }
}

struct BlockedApps: View {
    @ObservedObject private var block = AppBlock.shared
    var body: some View {
        if !block.blocked.isEmpty {
            Text("Blocked apps").font(.subheadline).padding(.top, GhoulSpace.medium)
            Text(block.blocked.map(PhoneControl.name).joined(separator: "\n"))
                .font(.footnote).foregroundStyle(.secondary)
            GhoulAction("Unblock apps") { Task { await block.unblock() } }
        }
        if let note = block.note { Text(note).font(.footnote).foregroundStyle(.secondary) }
    }
}
