import CoreLocation
import Foundation

// A motion estimate describes the device. Core Motion can report multiple
// simultaneous states (e.g. a vehicle stationary at a stoplight).
struct MotionChange: Codable, Equatable {
    var date: Date
    var states: [String]
    var confidence: String

    var event: PhoneEvent {
        let label = states.isEmpty ? "Unclassified motion" : states.joined(separator: " · ")
        return PhoneEvent(
            id: "motion.\(date.timeIntervalSince1970.bitPattern)", kind: "motion.activity",
            start: date, end: nil, title: label, summary: "iPhone movement · \(confidence) confidence",
            details: ["Confidence": confidence, "Source": "Core Motion"]
        )
    }
}

struct MotionCursor: Codable {
    var through: Date
    var current: MotionChange?

    // History includes the state that was already in progress at the start
    // of the requested interval. Clip it to the first observable instant.
    mutating func consume(_ changes: [MotionChange], from: Date, to: Date) -> [PhoneEvent] {
        var events = [PhoneEvent]()
        let ordered = changes.filter { $0.date <= to }.sorted { $0.date < $1.date }
        // Do not bridge a missing history window with the preceding activity.
        if from > through || ordered.isEmpty, let current {
            var previous = current.event
            previous.end = through
            events.append(previous)
            self.current = nil
        }
        for var next in ordered {
            next.date = max(next.date, from)
            if var active = current {
                guard next.date >= active.date else { continue }
                if active.states == next.states {
                    if active.confidence != next.confidence {
                        active.confidence = "Mixed"
                        current = active
                    }
                    continue
                }
                if active.date < next.date {
                    var completed = active.event
                    completed.end = next.date
                    events.append(completed)
                }
            }
            current = next
        }
        through = to
        if let current { events.append(current.event) }
        return events
    }
}

struct SleepSlice: Codable {
    enum Phase: String, Codable {
        case rem = "REM", deep = "Deep", core = "Core", asleep = "Asleep"
        case awake = "Awake", inBed = "In bed", other = "Unclassified"

        var asleep: Bool {
            switch self {
            case .asleep, .rem, .deep, .core: true
            default: false
            }
        }
    }
    let start: Date
    let end: Date
    let phase: Phase

    // Union across devices. In-bed records can bridge stages of the same
    // recording, but never contribute to time asleep.
    static func sessions(_ slices: [SleepSlice]) -> [String: PhoneEvent] {
        let ordered = slices.sorted { $0.start < $1.start }
        var results = [String: PhoneEvent]()
        var i = 0
        while i < ordered.count {
            let start = ordered[i].start
            var end = start
            var asleepThrough = start
            var duration: TimeInterval = 0
            var phases = Set<String>()
            var totals = [String: TimeInterval]()
            var stages = [String]()
            while i < ordered.count, ordered[i].start <= end {
                let slice = ordered[i]
                i += 1
                end = max(end, slice.end)
                phases.insert(slice.phase.rawValue)
                totals[slice.phase.rawValue, default: 0] += slice.end.timeIntervalSince(slice.start)
                stages.append("\(slice.start.ISO8601Format())–\(slice.end.ISO8601Format()) \(slice.phase.rawValue)")
                if slice.phase.asleep {
                    duration += max(0, slice.end.timeIntervalSince(max(slice.start, asleepThrough)))
                    asleepThrough = max(asleepThrough, slice.end)
                }
            }
            let id = "health.sleep.\(start.timeIntervalSince1970.bitPattern)"
            let summary = phases.sorted().joined(separator: " · ")
            let label = Duration.seconds(duration).formatted(.units(allowed: [.hours, .minutes, .seconds]))
            var details = ["Asleep (s)": String(duration), "Source": "Apple Health", "Stages": stages.joined(separator: "; ")]
            for (phase, seconds) in totals {
                // Sleep without a stage is only part of the night's total above.
                let name = phase == Phase.asleep.rawValue ? "Asleep unspecified" : phase
                details["\(name) (s)"] = String(seconds)
            }
            results[id] = PhoneEvent(
                id: id, kind: "health.sleep", start: start, end: end,
                title: duration > 0 ? "\(label) asleep" : "Sleep observation",
                summary: summary, details: details,
                measures: [PhoneMeasure(metric: "sleep", value: duration, unit: "s")],
                timeZone: TimeZone.current.identifier
            )
        }
        return results
    }

    static func revisions(from old: [String: PhoneEvent], to new: [String: PhoneEvent]) -> [PhoneEvent] {
        let removals = old.values.compactMap { existing -> PhoneEvent? in
            guard new[existing.id] == nil else { return nil }
            var deleted = existing
            deleted.deleted = true
            return deleted
        }
        return removals + new.values.filter { old[$0.id] != $0 }
    }
}

struct KnownPlace: Codable, Identifiable {
    var id = UUID()
    let name: String
    let radius: Double
    let latitude: Double
    let longitude: Double

    var region: CLCircularRegion {
        CLCircularRegion(
            center: .init(latitude: latitude, longitude: longitude),
            radius: radius, identifier: "daybook.\(id.uuidString)"
        )
    }
}

struct PlaceObservation {
    let latitude: Double
    let longitude: Double
    let accuracy: Double

    var fields: [String: String] {
        ["Latitude": String(latitude), "Longitude": String(longitude),
         "Horizontal accuracy (m)": String(accuracy)]
    }

    func nearby(_ places: [KnownPlace]) -> String? {
        let coordinate = CLLocationCoordinate2D(latitude: latitude, longitude: longitude)
        let names = places.filter { $0.region.contains(coordinate) }.map(\.name)
        return names.isEmpty ? nil : names.joined(separator: ", ")
    }

    func significantUpdate(at date: Date, places: [KnownPlace]) -> PhoneEvent {
        let prefix = nearby(places).map { "Near \($0) · " } ?? ""
        return PhoneEvent(
            id: "location.change.\(date.timeIntervalSince1970.bitPattern)", kind: "location.change",
            start: date, end: nil, title: "Location update",
            summary: prefix + "Significant-change service · ±\(accuracy.formatted(.number.precision(.fractionLength(0)))) m",
            details: fields
        )
    }

    func visit(arrival: Date, departure: Date, places: [KnownPlace]) -> PhoneEvent? {
        let arrived = arrival != .distantPast
        let left = departure != .distantFuture
        guard arrived || left, departure >= arrival, accuracy >= 0 else { return nil }
        let start = arrived ? arrival : departure
        let place = nearby(places)
        let noun = place.map { "the \($0) area" } ?? "a place"
        let label = arrived ? (left ? "Visited \(noun)" : "Arrived at \(noun)") : "Left \(noun)"
        let key = arrived ? "arrival" : "departure"
        var details = fields
        details["Place"] = place
        details["Arrival"] = arrived ? arrival.ISO8601Format() : "Unknown"
        details["Departure"] = left ? departure.ISO8601Format() : "Not observed"
        return PhoneEvent(
            id: "location.visit.\(key).\(start.timeIntervalSince1970.bitPattern)",
            kind: "location.visit", start: start, end: left && arrived ? departure : nil,
            title: label, summary: (place.map { "\($0) · " } ?? "") + "Core Location visit · ±\(accuracy.formatted(.number.precision(.fractionLength(0)))) m",
            details: details
        )
    }
}
