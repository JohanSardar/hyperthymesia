import FamilyControls
import Foundation
import Ghoul
import ManagedSettings
import SwiftUI

// Blocks apps by bundle ID until they are unblocked here.
@MainActor
final class AppBlock: ObservableObject {
    static let shared = AppBlock()
    private let store = ManagedSettingsStore(named: .init("hyperthymesia.block"))
    @Published private(set) var blocked: [String]
    @Published private(set) var note: String?

    private init() { blocked = (store.application.blockedApplications ?? []).compactMap(\.bundleIdentifier).sorted() }

    func block(_ bundles: Set<String>) async {
        // Right after launch iOS may not have reported the saved answer yet.
        for await status in AuthorizationCenter.shared.$authorizationStatus.values where status != .notDetermined { break }
        guard AuthorizationCenter.shared.authorizationStatus != .denied else {
            note = "Turn on Screen Time access to block apps."
            return
        }
        let next = Set(blocked).union(bundles)
        store.application.blockedApplications = Set(next.map { Application(bundleIdentifier: $0) })
        blocked = next.sorted()
        note = nil
    }

    func unblock() {
        store.application.blockedApplications = nil
        blocked = []
        note = nil
    }
}

struct BlockedApps: View {
    @ObservedObject private var block = AppBlock.shared
    var body: some View {
        if !block.blocked.isEmpty {
            Text("Blocked apps").font(.subheadline).padding(.top, GhoulSpace.medium)
            Text(block.blocked.joined(separator: "\n")).font(.footnote).foregroundStyle(.secondary)
            GhoulAction("Unblock apps") { block.unblock() }
        }
        if let note = block.note { Text(note).font(.footnote).foregroundStyle(.secondary) }
    }
}
