import Combine
import CoreLocation
import CoreMotion
import Foundation
import HealthKit

enum SensorError: LocalizedError {
    case unavailable, save, disabled, invalidRange

    var errorDescription: String? {
        switch self {
        case .unavailable: "Unavailable on this device."
        case .save: "Unable to save changes. Check available storage and retry."
        case .disabled: "Source is paused."
        case .invalidRange: "Choose an end time after the start and no later than now."
        }
    }
}

// Keep derived cursors and the partial sleep index off iCloud, including
// device backups. An inaccessible checkpoint is an error, never a reset.
enum SensorCheckpoint {
    static func path(_ name: String) throws -> URL {
        var directory = URL.applicationSupportDirectory.appending(path: "SensorState", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        return directory.appending(path: name)
    }

    static func read<T: Decodable>(_ name: String) throws -> T? {
        do { return try JSONDecoder().decode(T.self, from: Data(contentsOf: path(name))) }
        catch CocoaError.fileReadNoSuchFile { return nil }
    }

    static func write<T: Encodable>(_ value: T, _ name: String) throws {
        try JSONEncoder().encode(value).write(
            to: path(name), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication]
        )
    }
}

@MainActor
final class SensorHub: NSObject, ObservableObject {
    private let save: ([PhoneEvent]) -> Bool
    private let existing: (String) -> PhoneEvent?
    @Published private(set) var status = [String: String]()
    private let location = CLLocationManager()
    private let oneShot = CLLocationManager()
    private var requestedPlace: (String, Double)?
    private var placeReadFailed = false
    @Published private(set) var places = [KnownPlace]()
    @Published private(set) var locatingPlace = false
    @Published private(set) var placeNotice: String?
    private let activities = CMMotionActivityManager()
    private let pedometer = CMPedometer()
    private var motionRefresh: Task<Void, Never>?
    private var motionUpdateRequested = false
    private var requestingAlways = false
    private var healthFeed: HealthFeed?
    let healthStore = HKHealthStore()
    private let defaults = UserDefaults.standard
    private var enabled: [String: Date] {
        get { defaults.dictionary(forKey: "SensorStartDates") as? [String: Date] ?? [:] }
        set { defaults.set(newValue, forKey: "SensorStartDates") }
    }

    init(save: @escaping ([PhoneEvent]) -> Bool, existing: @escaping (String) -> PhoneEvent?) {
        self.save = save
        self.existing = existing
        super.init()
        restorePlaces()
        oneShot.delegate = self
        location.delegate = self
    }

    func isEnabled(_ source: String) -> Bool { enabled[source] != nil }

    func restore() {
        if isEnabled("health") { startHealth() }
        if isEnabled("location") { configureLocation() }
        if isEnabled("motion") { startMotion() }
    }

    func enable(_ source: String) async {
        do {
            switch source {
            case "health":
                guard HKHealthStore.isHealthDataAvailable() else { throw SensorError.unavailable }
                try await healthStore.requestAuthorization(toShare: [], read: HealthFeed.types)
                enabled[source] = enabled[source] ?? Date()
                startHealth()
            case "motion":
                guard CMMotionActivityManager.isActivityAvailable() else { throw SensorError.unavailable }
                enabled[source] = enabled[source] ?? Date()
                startMotion()
                await refreshMotion()
            case "location":
                enabled[source] = enabled[source] ?? Date()
                requestingAlways = true
                if location.authorizationStatus == .notDetermined {
                    status[source] = "Waiting for permission"
                    location.requestWhenInUseAuthorization()
                } else { configureLocation() }
            default: return
            }
        } catch { status[source] = error.localizedDescription }
    }

    func disable(_ source: String) {
        enabled[source] = nil
        switch source {
        case "location":
            requestingAlways = false
            oneShot.stopUpdatingLocation()
            requestedPlace = nil
            locatingPlace = false
            for region in location.monitoredRegions where region.identifier.hasPrefix("daybook.") {
                location.stopMonitoring(for: region)
            }
            location.stopMonitoringVisits()
            location.stopMonitoringSignificantLocationChanges()
        case "motion":
            activities.stopActivityUpdates()
            motionRefresh?.cancel()
            motionUpdateRequested = false
            do {
                if var cursor: MotionCursor = try SensorCheckpoint.read("motion"), let current = cursor.current {
                    var event = current.event
                    event.end = cursor.through
                    if !save([event]) { throw SensorError.save }
                    cursor.current = nil
                    try SensorCheckpoint.write(cursor, "motion")
                }
            } catch { status[source] = error.localizedDescription; return }
        case "health":
            healthFeed?.stop()
            healthFeed = nil
        default: return
        }
        status[source] = "Paused"
    }

    func refresh() async {
        if isEnabled("health") { await healthFeed?.refresh() }
        if isEnabled("motion") { await refreshMotion() }
        if isEnabled("location") { configureLocation() }
        if #available(iOS 26.4, *) {
            do {
                try await ScreenTimeFeed.refresh(save: save)
                status["screen_time"] = nil
            } catch { status["screen_time"] = "Screen Time read failed: \(error.localizedDescription)" }
        }
    }

    func detail(for event: PhoneEvent) async throws -> [String: String] {
        var fields = event.details
        guard !event.deleted else { return [:] }
        if event.kind.hasPrefix("health."), let healthFeed {
            fields.merge(try await healthFeed.detail(event)) { _, new in new }
        } else if event.kind == "motion.activity", isEnabled("motion") {
            let end = event.end ?? Date()
            guard end > event.start else { return fields }
            guard event.start >= motionHistoryLimit() else {
                fields["Motion history"] = "Outside the device’s recent motion window"
                return fields
            }
            if fields["Confidence"] == "Mixed", CMMotionActivityManager.authorizationStatus() == .authorized {
                let readings = try await history(from: event.start, to: end)
                for item in readings where item.date < end {
                    let timestamp = max(item.date, event.start).ISO8601Format(Date.ISO8601FormatStyle(includingFractionalSeconds: true))
                    fields[timestamp] = item.confidence + " confidence"
                }
            }
            guard CMPedometer.isStepCountingAvailable(), CMPedometer.authorizationStatus() == .authorized
            else { return fields }
            let data: CMPedometerData? = try await withCheckedThrowingContinuation { continuation in
                pedometer.queryPedometerData(from: event.start, to: end) { data, error in
                    if let error { continuation.resume(throwing: error) }
                    else { continuation.resume(returning: data) }
                }
            }
            if let data {
                fields["Steps"] = data.numberOfSteps.stringValue
                fields["Distance (m)"] = data.distance?.stringValue
                fields["Floors climbed"] = data.floorsAscended?.stringValue
                fields["Floors descended"] = data.floorsDescended?.stringValue
            }
        }
        return fields
    }

    private func startHealth() {
        guard let start = enabled["health"], healthFeed == nil else { return }
        guard HKHealthStore.isHealthDataAvailable() else {
            status["health"] = SensorError.unavailable.localizedDescription
            return
        }
        let feed = HealthFeed(store: healthStore, since: start, save: save, existing: existing) { [weak self] note in
            self?.status["health"] = note
        }
        healthFeed = feed
        feed.start()
        // Types added in an update need the owner's answer first; returns at once once asked.
        Task {
            do { try await healthStore.requestAuthorization(toShare: [], read: HealthFeed.types) } catch {
                feed.permissionFailure = "Health permission: \(error.localizedDescription)"
                print("HXHEALTH", error)
            }
            guard healthFeed === feed else { return }
            await feed.refresh()
        }
    }

    private func startMotion() {
        guard CMMotionActivityManager.isActivityAvailable() else {
            status["motion"] = SensorError.unavailable.localizedDescription
            return
        }
        activities.startActivityUpdates(to: .main) { [weak self] update in
            guard update != nil else { return }
            Task { @MainActor in await self?.refreshMotion() }
        }
    }

    // The Core Motion history API retains at most seven days.
    private func motionHistoryLimit() -> Date { Date().addingTimeInterval(-7 * 24 * 3600) }

    private func refreshMotion() async {
        guard isEnabled("motion"), CMMotionActivityManager.isActivityAvailable() else { return }
        motionUpdateRequested = true
        if let motionRefresh { await motionRefresh.value; return }
        let task = Task { @MainActor in
            defer { motionRefresh = nil }
            while motionUpdateRequested, let start = enabled["motion"] {
                motionUpdateRequested = false
                do {
                    var cursor = try SensorCheckpoint.read("motion") ?? MotionCursor(through: start)
                    let from = max(start, cursor.through, motionHistoryLimit())
                    let until = Date()
                    guard until > from else { return }
                    let changes = try await history(from: from, to: until)
                    guard !Task.isCancelled, enabled["motion"] == start else { return }
                    let previous = cursor.current?.event
                    let batch = cursor.consume(changes, from: from, to: until).filter { $0 != previous }
                    if !batch.isEmpty, !save(batch) { throw SensorError.save }
                    try SensorCheckpoint.write(cursor, "motion")
                    status["motion"] = changes.isEmpty ? "No motion readings in this interval" : "Recording activity changes"
                } catch { status["motion"] = error.localizedDescription }
            }
        }
        motionRefresh = task
        await task.value
    }

    private func history(from: Date, to: Date) async throws -> [MotionChange] {
        try await withCheckedThrowingContinuation { continuation in
            activities.queryActivityStarting(from: from, to: to, to: .main) { items, error in
                if let error { continuation.resume(throwing: error); return }
                continuation.resume(returning: (items ?? []).map { sample in
                    let states = [
                        (sample.walking, "Walking"), (sample.running, "Running"),
                        (sample.cycling, "Cycling"), (sample.automotive, "Vehicle"),
                        (sample.stationary, "Stationary"), (sample.unknown, "Unknown")
                    ].filter(\.0).map(\.1)
                    let confidence: String
                    switch sample.confidence {
                    case .low: confidence = "Low"
                    case .medium: confidence = "Medium"
                    case .high: confidence = "High"
                    @unknown default: confidence = "Unknown"
                    }
                    return MotionChange(date: sample.startDate, states: states, confidence: confidence)
                })
            }
        }
    }

    private func restorePlaces() {
        do {
            places = try SensorCheckpoint.read("places") ?? []
            placeReadFailed = false
        } catch {
            placeReadFailed = true
            placeNotice = error.localizedDescription
        }
    }

    func locatePlace(name: String, radius: Double?) {
        guard !locatingPlace else { return }
        if placeReadFailed { restorePlaces() }
        guard !placeReadFailed else { return }
        guard isEnabled("location"),
              [.authorizedAlways, .authorizedWhenInUse].contains(location.authorizationStatus),
              location.accuracyAuthorization == .fullAccuracy,
              CLLocationManager.isMonitoringAvailable(for: CLCircularRegion.self) else {
            placeNotice = "Enable Precise Location and check region monitoring availability."
            return
        }
        let label = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !label.isEmpty else { placeNotice = "Enter a place name."; return }
        guard let radius, radius.isFinite, radius > 0,
              radius <= location.maximumRegionMonitoringDistance else {
            placeNotice = "Enter a positive radius up to \(location.maximumRegionMonitoringDistance.formatted()) m."
            return
        }
        // Core Location allows 20 conditions across an app at once.
        guard places.count < 20 else {
            placeNotice = "iOS monitors up to 20 places. Remove a place before adding another."
            return
        }
        locatingPlace = true
        placeNotice = nil
        requestedPlace = (label, radius)
        oneShot.requestLocation()
    }

    private func savePlace(_ point: CLLocation?) {
        defer { locatingPlace = false; requestedPlace = nil }
        guard let (name, radius) = requestedPlace, isEnabled("location") else { return }
        guard let point, point.horizontalAccuracy >= 0, CLLocationCoordinate2DIsValid(point.coordinate) else {
            placeNotice = "No usable position yet. Try again."
            return
        }
        let item = KnownPlace(name: name, radius: radius, latitude: point.coordinate.latitude,
                              longitude: point.coordinate.longitude)
        do {
            try SensorCheckpoint.write(places + [item], "places")
            places.append(item)
            placeNotice = "Saved \(name) · estimated accuracy ±\(point.horizontalAccuracy.formatted()) m"
            location.startMonitoring(for: item.region)
        } catch { placeNotice = error.localizedDescription }
    }

    func removePlace(_ place: KnownPlace) {
        do {
            let remaining = places.filter { $0.id != place.id }
            try SensorCheckpoint.write(remaining, "places")
            places = remaining
            location.stopMonitoring(for: place.region)
            placeNotice = nil
        } catch { placeNotice = error.localizedDescription }
    }

    private func crossing(_ region: CLRegion, entering: Bool) {
        guard isEnabled("location"), let match = places.first(where: {
            $0.region.identifier == region.identifier
        }) else { return }
        let received = Date()
        let event = PhoneEvent(
            id: "location.crossing.\(UUID().uuidString)", kind: "location.change", start: received, end: nil,
            title: entering ? "Entered \(match.name) area" : "Left \(match.name) area",
            summary: "\(match.name) · boundary notification time",
            details: ["Radius (m)": String(match.radius), "Source": "Core Location region monitoring"]
        )
        if !save([event]) { status["location"] = SensorError.save.localizedDescription }
    }

    private func configureLocation() {
        guard isEnabled("location") else { return }
        switch location.authorizationStatus {
        case .authorizedWhenInUse, .authorizedAlways:
            if placeReadFailed { restorePlaces() }
            if location.accuracyAuthorization == .fullAccuracy {
                let registered = Set(location.monitoredRegions.map(\.identifier))
                for place in places where !registered.contains(place.region.identifier) {
                    location.startMonitoring(for: place.region)
                }
            }
            location.startMonitoringVisits()
            if CLLocationManager.significantLocationChangeMonitoringAvailable() {
                location.startMonitoringSignificantLocationChanges()
            }
            if location.authorizationStatus == .authorizedWhenInUse {
                status["location"] = "While in use · allow Always in Settings for background visits"
                if requestingAlways {
                    requestingAlways = false
                    location.requestAlwaysAuthorization()
                }
            } else {
                requestingAlways = false
                status["location"] = "Monitoring visits and significant changes"
            }
        case .denied, .restricted: status["location"] = "Location unavailable · check Settings"
        default: status["location"] = "Waiting for permission"
        }
    }
}

extension SensorHub: @preconcurrency CLLocationManagerDelegate {
    func locationManager(_ manager: CLLocationManager, didEnterRegion region: CLRegion) {
        guard manager === location else { return }
        crossing(region, entering: true)
    }

    func locationManager(_ manager: CLLocationManager, didExitRegion region: CLRegion) {
        guard manager === location else { return }
        crossing(region, entering: false)
    }

    func locationManager(_ manager: CLLocationManager, monitoringDidFailFor region: CLRegion?, withError error: Error) {
        placeNotice = "Region monitoring unavailable · \(error.localizedDescription)"
        status["location"] = placeNotice
    }

    func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        guard manager === location else { return }
        configureLocation()
    }

    func locationManager(_ manager: CLLocationManager, didVisit visit: CLVisit) {
        guard manager === location else { return }
        guard isEnabled("location"), CLLocationCoordinate2DIsValid(visit.coordinate) else { return }
        let point = PlaceObservation(
            latitude: visit.coordinate.latitude, longitude: visit.coordinate.longitude, accuracy: visit.horizontalAccuracy
        )
        guard let event = point.visit(arrival: visit.arrivalDate, departure: visit.departureDate, places: places)
        else { return }
        if !save([event]) { status["location"] = SensorError.save.localizedDescription }
    }

    func locationManager(_ manager: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        if manager === oneShot { savePlace(locations.last); return }
        guard let start = enabled["location"] else { return }
        let batch = locations.compactMap { point -> PhoneEvent? in
            guard point.timestamp >= start, point.horizontalAccuracy >= 0,
                  CLLocationCoordinate2DIsValid(point.coordinate) else { return nil }
            let place = PlaceObservation(
                latitude: point.coordinate.latitude, longitude: point.coordinate.longitude,
                accuracy: point.horizontalAccuracy
            )
            return place.significantUpdate(at: point.timestamp, places: places)
        }
        if !batch.isEmpty, !save(batch) { status["location"] = SensorError.save.localizedDescription }
    }

    func locationManager(_ manager: CLLocationManager, didFailWithError error: Error) {
        if manager === oneShot {
            requestedPlace = nil
            locatingPlace = false
            placeNotice = error.localizedDescription
        } else if isEnabled("location") { status["location"] = error.localizedDescription }
    }
}
