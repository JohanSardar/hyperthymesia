import Ghoul
import CoreLocation
import HealthKit
import SwiftUI

struct HealthMetric: Identifiable {
    let type: HKQuantityType
    let name: String
    let unit: HKUnit
    let suffix: String
    var id: String { type.identifier }

    init(_ identifier: HKQuantityTypeIdentifier, _ name: String, _ unit: HKUnit, _ suffix: String = "") {
        self.type = HKQuantityType(identifier)
        self.name = name
        self.unit = unit
        self.suffix = suffix
    }

    static let catalog: [HealthMetric] = {
        let rate = HKUnit.count().unitDivided(by: .minute())
        let speed = HKUnit.meter().unitDivided(by: .second())
        let ml = HKUnit.literUnit(with: .milli)
        let oxygen = ml.unitDivided(by: .gramUnit(with: .kilo)).unitDivided(by: .minute())
        return [
            HealthMetric(.stepCount, "Steps", .count()),
            HealthMetric(.distanceWalkingRunning, "Walking and running", .meter(), "m"),
            HealthMetric(.distanceCycling, "Cycling distance", .meter(), "m"),
            HealthMetric(.distanceSwimming, "Swimming distance", .meter(), "m"),
            HealthMetric(.flightsClimbed, "Flights climbed", .count()),
            HealthMetric(.appleExerciseTime, "Exercise", .minute(), "min"),
            HealthMetric(.appleStandTime, "Standing", .minute(), "min"),
            HealthMetric(.appleMoveTime, "Move time", .minute(), "min"),
            HealthMetric(.activeEnergyBurned, "Active energy", .kilocalorie(), "kcal"),
            HealthMetric(.basalEnergyBurned, "Resting energy", .kilocalorie(), "kcal"),
            HealthMetric(.heartRate, "Heart rate", rate, "bpm"),
            HealthMetric(.restingHeartRate, "Resting heart rate", rate, "bpm"),
            HealthMetric(.heartRateVariabilitySDNN, "Heart rate variability", .secondUnit(with: .milli), "ms"),
            HealthMetric(.respiratoryRate, "Respiratory rate", rate, "breaths/min"),
            HealthMetric(.oxygenSaturation, "Blood oxygen", .percent(), "%"),
            HealthMetric(.appleSleepingWristTemperature, "Sleeping wrist temperature", .degreeCelsius(), "°C"),
            HealthMetric(.vo2Max, "VO₂ max", oxygen, "mL/kg/min"),
            HealthMetric(.runningPower, "Running power", .watt(), "W"),
            HealthMetric(.runningSpeed, "Running speed", speed, "m/s"),
            HealthMetric(.walkingSpeed, "Walking speed", speed, "m/s"),
            HealthMetric(.walkingStepLength, "Walking step length", .meterUnit(with: .centi), "cm"),
            HealthMetric(.walkingDoubleSupportPercentage, "Double support", .percent(), "%"),
            HealthMetric(.walkingAsymmetryPercentage, "Walking asymmetry", .percent(), "%"),
            HealthMetric(.cyclingSpeed, "Cycling speed", speed, "m/s"),
            HealthMetric(.cyclingPower, "Cycling power", .watt(), "W"),
            HealthMetric(.cyclingCadence, "Cycling cadence", rate, "rpm"),
            HealthMetric(.bodyMass, "Weight", .gramUnit(with: .kilo), "kg"),
            HealthMetric(.bodyMassIndex, "Body mass index", .count()),
            HealthMetric(.bodyFatPercentage, "Body fat", .percent(), "%"),
            HealthMetric(.leanBodyMass, "Lean body mass", .gramUnit(with: .kilo), "kg"),
            HealthMetric(.dietaryWater, "Water", ml, "mL"),
            HealthMetric(.dietaryCaffeine, "Caffeine", .gramUnit(with: .milli), "mg"),
            HealthMetric(.dietaryEnergyConsumed, "Food energy", .kilocalorie(), "kcal"),
            HealthMetric(.dietaryProtein, "Protein", .gram(), "g"),
            HealthMetric(.dietaryCarbohydrates, "Carbohydrates", .gram(), "g"),
            HealthMetric(.dietaryFatTotal, "Fat", .gram(), "g"),
            HealthMetric(.dietarySugar, "Sugar", .gram(), "g"),
            HealthMetric(.dietaryFiber, "Fiber", .gram(), "g"),
            HealthMetric(.timeInDaylight, "Time in daylight", .minute(), "min"),
            HealthMetric(.environmentalAudioExposure, "Environmental sound", .decibelAWeightedSoundPressureLevel(), "dBA"),
            HealthMetric(.headphoneAudioExposure, "Headphone audio", .decibelAWeightedSoundPressureLevel(), "dBA")
        ]
    }()

    func value(_ quantity: HKQuantity?) -> String? {
        guard let quantity, quantity.is(compatibleWith: unit) else { return nil }
        let amount = quantity.doubleValue(for: unit) * (suffix == "%" ? 100 : 1)
        let number = amount.formatted(.number.precision(.fractionLength(0...2)))
        return suffix.isEmpty ? number : "\(number) \(suffix)"
    }

    func format(_ stats: HKStatistics) -> String? {
        let cumulative = type.aggregationStyle == .cumulative
        if cumulative { return value(stats.sumQuantity()) }
        guard let average = value(stats.averageQuantity()) else { return nil }
        if let low = value(stats.minimumQuantity()), let high = value(stats.maximumQuantity()), low != high {
            return "\(average) average · \(low)–\(high)"
        }
        return average
    }

    func read(_ store: HKHealthStore, from start: Date, to end: Date) async throws -> String? {
        guard HKHealthStore.isHealthDataAvailable() else { throw SensorError.unavailable }
        guard start < end, end <= Date() else { throw SensorError.invalidRange }
        try await store.requestAuthorization(toShare: [], read: [type])
        let range = HKQuery.predicateForSamples(withStart: start, end: end)
        let stats = try await HKStatisticsQueryDescriptor(
            predicate: .quantitySample(type: type, predicate: range),
            options: type.aggregationStyle == .cumulative ? .cumulativeSum : [.discreteAverage, .discreteMin, .discreteMax]
        ).result(for: store)
        return stats.flatMap(format)
    }
}

private enum HealthHistory: String, CaseIterable {
    case sleep = "Sleep stages", workouts = "Workouts", routes = "Workout routes"
    case mindfulness = "Mindful minutes", standing = "Stand hours"

    var type: HKSampleType {
        switch self {
        case .sleep: HKCategoryType(.sleepAnalysis)
        case .workouts: HKObjectType.workoutType()
        case .routes: HKSeriesType.workoutRoute()
        case .mindfulness: HKCategoryType(.mindfulSession)
        case .standing: HKCategoryType(.appleStandHour)
        }
    }

    func read(_ store: HKHealthStore, from start: Date, to end: Date) async throws -> [HKSample] {
        guard HKHealthStore.isHealthDataAvailable() else { throw SensorError.unavailable }
        guard start < end, end <= Date() else { throw SensorError.invalidRange }
        var reads: Set<HKObjectType> = [type]
        if self == .routes { reads.insert(HKObjectType.workoutType()) }
        try await store.requestAuthorization(toShare: [], read: reads)
        let interval = HKQuery.predicateForSamples(withStart: start, end: end)
        return try await HKSampleQueryDescriptor(
            predicates: [.sample(type: type, predicate: interval)], sortDescriptors: [SortDescriptor(\.startDate)]
        ).result(for: store)
    }

    @MainActor func label(_ sample: HKSample) -> String {
        if let workout = sample as? HKWorkout { return workout.workoutActivityType.activityTitle }
        guard let category = sample as? HKCategorySample else { return rawValue }
        switch self {
        case .sleep: return HealthFeed.slice(category).phase.rawValue
        case .standing:
            switch HKCategoryValueAppleStandHour(rawValue: category.value) {
            case .stood: return "Stood during this hour"
            case .idle: return "Idle hour"
            default: return rawValue
            }
        case .mindfulness: return "Mindful session"
        default: return rawValue
        }
    }
}

// Fetch the dense series only after the user opens one route.
private struct WorkoutRouteView: View {
    let store: HKHealthStore
    let route: HKWorkoutRoute
    @State private var points = [CLLocation]()
    @State private var failure: String?
    @State private var finished = false

    var body: some View {
        Group {
            if let failure { Text(failure) }
            else if !finished { ProgressView("Reading workout route") }
            else if points.isEmpty { Text("No shared locations for this route.") }
            else {
                List {
                    Section {
                        Text("\(points.count) locations · \(route.sourceRevision.source.name)")
                        Text(route.startDate.formatted() + " – " + route.endDate.formatted())
                    }
                    Section("Recorded coordinates") {
                        ForEach(points.indices, id: \.self) { index in
                            let point = points[index]
                            VStack(alignment: .leading) {
                                Text(point.timestamp, format: .dateTime.hour().minute().second())
                                Text("\(String(point.coordinate.latitude)), \(String(point.coordinate.longitude))")
                                    .font(.caption.monospacedDigit()).textSelection(.enabled)
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle("Workout route")
        .task {
            do {
                var values = [CLLocation]()
                for try await point in HKWorkoutRouteQueryDescriptor(route).results(for: store) {
                    try Task.checkCancellation()
                    values.append(point)
                }
                points = values
                finished = true
            } catch { if !Task.isCancelled { failure = error.localizedDescription } }
        }
    }
}

struct HealthMetricsView: View {
    @ObservedObject var hub: SensorHub
    @State private var metric = HealthMetric.catalog[0].id
    @State private var start = Calendar.current.startOfDay(for: Date())
    @State private var end = Date()
    @State private var samples = [HKSample]()
    @State private var response: String?
    @State private var loading = false

    var body: some View {
        Form {
            Section {
                Picker("Metric", selection: $metric) {
                    ForEach(HealthHistory.allCases, id: \.self) { item in Text(item.rawValue).tag(item.rawValue) }
                    ForEach(HealthMetric.catalog) { item in Text(item.name).tag(item.id) }
                }
                .pickerStyle(.navigationLink)
                DatePicker("From", selection: $start, in: ...Date())
                DatePicker("To", selection: $end, in: ...Date())
            } footer: {
                Text("Read one metric from Apple Health for this interval. Results stay on this phone.")
            }
            .disabled(loading)
            .onChange(of: metric) { response = nil; samples = [] }
            .onChange(of: start) { response = nil; samples = [] }
            .onChange(of: end) { response = nil; samples = [] }
            Section {
                GhoulAction("Read from Apple Health") {
                    loading = true
                    response = nil
                    samples = []
                    Task {
                        defer { loading = false }
                        do {
                            if let selected = HealthMetric.catalog.first(where: { $0.id == metric }) {
                                response = try await selected.read(hub.healthStore, from: start, to: end)
                            } else if let series = HealthHistory(rawValue: metric) {
                                samples = try await series.read(hub.healthStore, from: start, to: end)
                            }
                            if samples.isEmpty && response == nil {
                                response = "No shared readings for this interval. Check Health permissions and the selected dates."
                            }
                        } catch { response = error.localizedDescription }
                    }
                }
                .disabled(loading || end <= start)
                if loading { ProgressView() }
                if end <= start { Text(SensorError.invalidRange.localizedDescription) }
                if let response { Text(response).textSelection(.enabled) }
            }
            if let series = HealthHistory(rawValue: metric), !samples.isEmpty {
                Section("Records by source · may overlap") {
                    ForEach(samples, id: \HKSample.uuid) { sample in
                        let label = VStack(alignment: .leading) {
                            Text(series.label(sample))
                            Text(sample.startDate.formatted() + " – " + sample.endDate.formatted()).font(.footnote)
                            Text(sample.sourceRevision.source.name).font(.caption).foregroundStyle(.secondary)
                        }
                        if let route = sample as? HKWorkoutRoute {
                            NavigationLink { WorkoutRouteView(store: hub.healthStore, route: route) } label: { label }
                        } else { label }
                    }
                }
            }
        }
        .navigationTitle("Health metrics")
        .navigationBarTitleDisplayMode(.inline)
    }
}
