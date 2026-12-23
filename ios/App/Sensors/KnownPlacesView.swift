import Ghoul
import CoreLocation
import SwiftUI

struct KnownPlacesView: View {
    @ObservedObject var hub: SensorHub
    @State private var label = ""
    @State private var radius = ""
    @FocusState private var editing: Bool

    var body: some View {
        Form {
            Section {
                if hub.places.isEmpty {
                    Text("No places saved yet").foregroundStyle(.secondary)
                } else {
                    ForEach(hub.places) { place in
                        LabeledContent(place.name, value: "\(place.radius.formatted()) m")
                            .swipeActions {
                                Button("Remove", role: .destructive) { hub.removePlace(place) }
                            }
                    }
                }
            } header: {
                Text("Saved places")
            } footer: {
                Text("Place names appear in new entries and are shared with your Mac if location sync is on. Removing a place stops monitoring it and keeps past entries.")
            }
            Section {
                TextField("Place name", text: $label).focused($editing)
                TextField("Radius in metres", text: $radius).keyboardType(.decimalPad).focused($editing)
                GhoulAction("Save current place") {
                    editing = false
                    hub.locatePlace(name: label, radius: try? Double(radius, format: .number))
                }
                .disabled(hub.locatingPlace || !hub.isEnabled("location"))
                if hub.locatingPlace { ProgressView("Finding current location") }
                if !hub.isEnabled("location") { Text("Enable location in Settings first.") }
                if let notice = hub.placeNotice { Text(notice).foregroundStyle(.secondary) }
            } header: {
                Text("Add here")
            } footer: {
                Text("Choose a radius around your current position. Arrival and departure alerts are approximate, can be delayed and cannot reliably identify rooms. Background alerts require Always and Precise Location.")
            }
        }
        .navigationTitle("Places")
        .onChange(of: hub.places.count) { old, new in
            if new > old {
                label = ""
                radius = ""
            }
        }
    }
}
