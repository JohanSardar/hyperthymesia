import CoreLocation
import Foundation
import HealthKit

/// Follows sleep, workouts and every Health sample type iOS shares as they change.
@MainActor
final class HealthFeed {
    static let sleep = HKCategoryType(.sleepAnalysis)
    static let mindful = HKCategoryType(.mindfulSession)
    static let stand = HKCategoryType(.appleStandHour)
    static let metrics = Dictionary(uniqueKeysWithValues: HealthMetric.catalog.map { ($0.type, $0) })
    // The set builds 5 and 6 asked for; still readable while newer types await an answer.
    static let catalogued = Set<HKSampleType>(HealthMetric.catalog.map(\.type)).union([.workoutType(), sleep, mindful, stand])
    static let types: Set<HKSampleType> = {
        var types = catalogued
        // NikeFuel is a retired type that nothing writes any more.
        for id in HealthTypes.quantities where id != "HKQuantityTypeIdentifierNikeFuel" {
            if let type = HKObjectType.quantityType(forIdentifier: .init(rawValue: id)) { types.insert(type) }
        }
        for id in HealthTypes.categories {
            if let type = HKObjectType.categoryType(forIdentifier: .init(rawValue: id)) { types.insert(type) }
        }
        types.formUnion([HKObjectType.stateOfMindType(), HKObjectType.electrocardiogramType(),
                         HKObjectType.audiogramSampleType(), HKSeriesType.workoutRoute()])
        return types
    }()
    private struct Checkpoint: Codable {
        let since: Date
        var anchor: Data?
        var sleepIndex = [UUID: SleepSlice]()
        var workouts = [UUID: PhoneEvent]()
        // One anchor covers every type. Adding a type rereads from `since`.
        var types: [String]?
    }

    private let store: HKHealthStore
    private let since: Date
    private let save: ([PhoneEvent]) -> Bool
    private let existing: (String) -> PhoneEvent?
    private let status: (String) -> Void
    private var observers = [HKObserverQuery]()
    // Reuse the incremental index for observer wakes. Publish a new cursor only after saving all events.
    private var cached: Checkpoint?
    private var units = [HKQuantityType: HKUnit]()
    private var pending = false
    private var operation: Task<Void, Never>?
    private var backgroundFailure: String?
    var permissionFailure: String?

    init(store: HKHealthStore, since: Date, save: @escaping ([PhoneEvent]) -> Bool,
         existing: @escaping (String) -> PhoneEvent?, status: @escaping (String) -> Void) {
        self.store = store
        self.since = .distantPast
        self.save = save
        self.existing = existing
        self.status = status
    }

    func start() {
        status("Waiting for Apple Health")
        for type in Self.types {
            let observer = HKObserverQuery(sampleType: type, predicate: nil) { [weak self] _, finish, error in
                Task { @MainActor in
                    defer { finish() }
                    guard let self, !self.observers.isEmpty else { return }
                    if let error { self.status(error.localizedDescription) }
                    else { await self.refresh() }
                }
            }
            observers.append(observer)
            store.execute(observer)
            store.enableBackgroundDelivery(for: type, frequency: .immediate) { [weak self] _, error in
                guard let error else { return }
                Task { @MainActor in
                    guard let self, !self.observers.isEmpty else { return }
                    self.backgroundFailure = "Foreground only · \(error.localizedDescription)"
                    self.status(self.backgroundFailure ?? error.localizedDescription)
                }
            }
        }
        Task { await refresh() }
    }

    func stop() {
        operation?.cancel()
        observers.forEach(store.stop)
        observers.removeAll()
        for type in Self.types { store.disableBackgroundDelivery(for: type) { _, _ in } }
    }

    // An observer callback can arrive while an anchor query is suspended.
    // Drain again before completing either callback, with one writer.
    func refresh() async {
        pending = true
        if let operation { await operation.value; return }
        let work = Task { @MainActor in
            defer { operation = nil }
            while pending, !observers.isEmpty {
                pending = false
                do {
                    try await readChanges()
                    status(permissionFailure ?? backgroundFailure ?? "Watching Apple Health")
                } catch {
                    if !Task.isCancelled { status(error.localizedDescription) }
                }
            }
        }
        operation = work
        await work.value
    }

    private func readChanges() async throws {
        // Until the owner has answered the Health sheet for every type, read only sleep and
        // workouts; the answer changes the set, which rereads everything since `since`.
        var types: Set<HKSampleType> = [.workoutType(), Self.sleep]
        for tier in [Self.catalogued, Self.types] {
            if (try? await store.statusForAuthorizationRequest(toShare: [], read: tier)) == .unnecessary { types = tier }
        }
        let ids = types.map(\.identifier).sorted()
        var checkpoint = try cached ?? SensorCheckpoint.read("health") ?? Checkpoint(since: since, types: ids)
        if checkpoint.since != since || checkpoint.types != ids { checkpoint = Checkpoint(since: since, types: ids) }
        let anchor = try checkpoint.anchor.flatMap {
            try NSKeyedUnarchiver.unarchivedObject(ofClass: HKQueryAnchor.self, from: $0)
        }
        let interval: NSPredicate? = nil
        let predicates: [HKSamplePredicate<HKSample>] = types.sorted { $0.identifier < $1.identifier }
            .map { .sample(type: $0, predicate: interval) }
        let changes = try await HKAnchoredObjectQueryDescriptor(predicates: predicates, anchor: anchor).result(for: store)
        try Task.checkCancellation()
        if changes.addedSamples.isEmpty && changes.deletedObjects.isEmpty && anchor == changes.newAnchor {
            cached = checkpoint
            return
        }
        let unknown = Set(changes.addedSamples.compactMap { ($0 as? HKQuantitySample)?.quantityType })
            .filter { Self.metrics[$0] == nil && units[$0] == nil }
        if !unknown.isEmpty { units.merge(try await store.preferredUnits(for: unknown)) { _, new in new } }
        let oldSleep = checkpoint.sleepIndex
        var events = [PhoneEvent]()
        var sleepChanged = false
        for sample in changes.addedSamples {
            if let workout = sample as? HKWorkout {
                let event = Self.event(workout)
                checkpoint.workouts[workout.uuid] = event
                events.append(event)
            } else if let item = sample as? HKCategorySample, item.categoryType == Self.sleep {
                checkpoint.sleepIndex[item.uuid] = Self.slice(item)
                sleepChanged = true
            } else if let event = try await reading(sample) {
                events.append(event)
            }
        }
        for item in changes.deletedObjects {
            if var event = checkpoint.workouts.removeValue(forKey: item.uuid) {
                event.deleted = true
                events.append(event)
            } else if checkpoint.sleepIndex.removeValue(forKey: item.uuid) != nil {
                sleepChanged = true
            } else if var event = existing("health.sample.\(item.uuid.uuidString)"), !event.deleted {
                event.deleted = true
                events.append(event)
            }
        }
        events += try await hourlyTotals(changed: events)
        if sleepChanged {
            events += SleepSlice.revisions(
                from: SleepSlice.sessions(Array(oldSleep.values)),
                to: SleepSlice.sessions(Array(checkpoint.sleepIndex.values))
            )
        }
        // Commit the cursor after durable delivery. A crash replays the same IDs.
        if !events.isEmpty, !save(events) { throw SensorError.save }
        checkpoint.anchor = try NSKeyedArchiver.archivedData(withRootObject: changes.newAnchor, requiringSecureCoding: true)
        try SensorCheckpoint.write(checkpoint, "health")
        cached = checkpoint
    }

    // Ask Apple to merge sources. Recompute the hours touched by inserts AND
    // deletions before checkpointing, including the full initial anchored read.
    private func hourlyTotals(changed: [PhoneEvent]) async throws -> [PhoneEvent] {
        var result = [PhoneEvent]()
        let byType = Dictionary(grouping: changed) { $0.details["Type"] ?? "" }
        for (id, samples) in byType {
            guard let type = HKQuantityType.quantityType(forIdentifier: .init(rawValue: id)),
                  type.aggregationStyle == .cumulative,
                  let unit = Self.metrics[type]?.unit ?? units[type],
                  let first = samples.map(\.start).min(),
                  let last = samples.map({ $0.end ?? $0.start }).max()
            else { continue }
            let anchor = Date(timeIntervalSince1970: 0)
            let query = HKStatisticsCollectionQuery(quantityType: type, quantitySamplePredicate: nil,
                options: .cumulativeSum, anchorDate: anchor, intervalComponents: DateComponents(hour: 1))
            let collection: HKStatisticsCollection = try await withCheckedThrowingContinuation { continuation in
                query.initialResultsHandler = { _, collection, error in
                    if let collection { continuation.resume(returning: collection) }
                    else { continuation.resume(throwing: error ?? SensorError.unavailable) }
                }
                store.execute(query)
            }
            try Task.checkCancellation()
            let name = Self.name(type)
            collection.enumerateStatistics(from: first, to: last.addingTimeInterval(1)) { stats, _ in
                let key = "health.hour.\(id).\(stats.startDate.wireDate)"
                guard let quantity = stats.sumQuantity() else {
                    if var prior = self.existing(key), !prior.deleted {
                        prior.deleted = true
                        result.append(prior)
                    }
                    return
                }
                let number = quantity.doubleValue(for: unit)
                let measure = PhoneMeasure(metric: id, item: name, category: "hourly",
                                           value: number, unit: unit.unitString)
                result.append(PhoneEvent(id: key, kind: "health.hour", start: stats.startDate,
                    end: stats.endDate, title: name, summary: quantity.description,
                    details: ["Type": id], measures: [measure], timeZone: TimeZone.current.identifier))
            }
        }
        return result
    }

    static func slice(_ sample: HKCategorySample) -> SleepSlice {
        let phase: SleepSlice.Phase
        switch HKCategoryValueSleepAnalysis(rawValue: sample.value) {
        case .asleepREM: phase = .rem
        case .asleepDeep: phase = .deep
        case .asleepCore: phase = .core
        case .asleepUnspecified: phase = .asleep
        case .awake: phase = .awake
        case .inBed: phase = .inBed
        default: phase = .other
        }
        return SleepSlice(start: sample.startDate, end: sample.endDate, phase: phase)
    }

    private static func event(_ workout: HKWorkout) -> PhoneEvent {
        let duration = Duration.seconds(workout.duration).formatted(.units(allowed: [.hours, .minutes, .seconds]))
        var fields = origin(workout)
        fields["Active (s)"] = String(workout.duration)
        for activity in workout.workoutActivities {
            fields[activity.startDate.ISO8601Format()] = activity.workoutConfiguration.activityType.activityTitle
        }
        for metric in HealthMetric.catalog {
            if let stats = workout.allStatistics[metric.type], let value = metric.format(stats) {
                fields[metric.name] = value
            }
        }
        return PhoneEvent(
            id: "health.workout.\(workout.uuid.uuidString)", kind: "health.workout",
            start: workout.startDate, end: workout.endDate,
            title: workout.workoutActivityType.activityTitle,
            summary: "\(duration) active · \(workout.sourceRevision.source.name)", details: fields,
            measures: [PhoneMeasure(metric: "workout", item: workout.workoutActivityType.activityTitle,
                                    value: workout.duration, unit: "s")], timeZone: fields["HKTimeZone"] ?? TimeZone.current.identifier
        )
    }

    private func reading(_ sample: HKSample) async throws -> PhoneEvent? {
        var fields = Self.origin(sample)
        var title = Self.name(sample.sampleType)
        var measure = PhoneMeasure(metric: sample.sampleType.identifier, item: title)
        switch sample {
        case let item as HKQuantitySample:
            guard let value = Self.metrics[item.quantityType]?.value(item.quantity) ?? format(item.quantity, item.quantityType)
            else { return nil }
            if let unit = Self.metrics[item.quantityType]?.unit ?? units[item.quantityType],
               item.quantity.is(compatibleWith: unit) {
                measure.value = item.quantity.doubleValue(for: unit)
                measure.unit = unit.unitString
                measure.category = item.quantityType.aggregationStyle == .cumulative ? "cumulative_sample" : "sample"
            }
            title += " \(value)"
            fields["Value"] = value
            if item.count > 1 { fields["Samples"] = String(item.count) }
        case let item as HKCategorySample:
            measure.value = Double(item.value)
            measure.unit = "category"
            if let value = HealthTypes.categoryValues[item.categoryType.identifier]?[item.value] {
                title += " · \(value)"
                fields["Value"] = value
            } else if item.value != HKCategoryValue.notApplicable.rawValue {
                fields["Value"] = String(item.value)
            }
        case let item as HKStateOfMind:
            let labels = item.labels.compactMap { HealthTypes.moodLabels[$0.rawValue] }
            title = (HealthTypes.moodKind[item.kind.rawValue] ?? "State of mind") + (labels.isEmpty ? "" : " · " + labels.joined(separator: ", "))
            measure.value = item.valence
            measure.unit = "valence"
            fields["Valence"] = String(item.valence)
            fields["Feeling"] = HealthTypes.moodValence[item.valenceClassification.rawValue]
            fields["Labels"] = labels.joined(separator: ", ")
            fields["Associations"] = item.associations.compactMap { HealthTypes.moodAssociations[$0.rawValue] }.joined(separator: ", ")
        case let item as HKElectrocardiogram:
            let result = HealthTypes.ecg[item.classification.rawValue] ?? "Unclassified"
            title = "ECG · \(result)"
            fields["Classification"] = result
            fields["Average heart rate"] = item.averageHeartRate.flatMap { Self.metrics[HKQuantityType(.heartRate)]?.value($0) }
            fields["Symptoms"] = item.symptomsStatus == .present ? "Present" : item.symptomsStatus == .none ? "None" : "Not set"
        case let item as HKAudiogramSample:
            title = "Hearing test"
            if #available(iOS 18.1, *) { for point in item.sensitivityPoints {
                let hertz = Int(point.frequency.doubleValue(for: .hertz()))
                fields["\(hertz) Hz"] = point.tests.map {
                    "\($0.side == .left ? "Left" : "Right") \(Int($0.sensitivity.doubleValue(for: .decibelHearingLevel()))) dB HL"
                }.joined(separator: " · ")
            } }
        case let item as HKWorkoutRoute:
            let points = try await route(item)
            title = "Workout route · \(points.count) points"
            fields["Points"] = points.map {
                "\($0.timestamp.ISO8601Format()) \($0.coordinate.latitude),\($0.coordinate.longitude) \(Int($0.altitude)) m ±\(Int($0.horizontalAccuracy)) m"
            }.joined(separator: "; ")
        default:
            return nil
        }
        return PhoneEvent(
            id: "health.sample.\(sample.uuid.uuidString)", kind: "health.sample", start: sample.startDate,
            end: sample.endDate > sample.startDate ? sample.endDate : nil,
            title: title, summary: sample.sourceRevision.source.name, details: fields,
            measures: [measure], timeZone: fields["HKTimeZone"] ?? TimeZone.current.identifier
        )
    }

    // A value in the owner's preferred Health unit; percentages are stored as fractions.
    private func format(_ quantity: HKQuantity, _ type: HKQuantityType) -> String? {
        guard let unit = units[type] ?? Self.metrics[type]?.unit, quantity.is(compatibleWith: unit) else {
            return quantity.description
        }
        let percent = unit == .percent()
        let amount = quantity.doubleValue(for: unit) * (percent ? 100 : 1)
        let number = amount.formatted(.number.precision(.fractionLength(0...2)))
        return unit == .count() ? number : "\(number) \(percent ? "%" : unit.unitString)"
    }

    private func route(_ route: HKWorkoutRoute) async throws -> [CLLocation] {
        final class Points: @unchecked Sendable { var all = [CLLocation]() }
        let points = Points()
        return try await withCheckedThrowingContinuation { continuation in
            // HealthKit delivers batches serially on its own queue.
            store.execute(HKWorkoutRouteQuery(route: route) { _, batch, done, error in
                if let error { continuation.resume(throwing: error); return }
                points.all += batch ?? []
                if done { continuation.resume(returning: points.all) }
            })
        }
    }

    // "HKQuantityTypeIdentifierHeartRateVariabilitySDNN" -> "Heart rate variability SDNN"
    static func name(_ type: HKSampleType) -> String {
        if let quantity = type as? HKQuantityType, let metric = metrics[quantity] { return metric.name }
        let raw = type.identifier.replacingOccurrences(of: "HKQuantityTypeIdentifier", with: "")
            .replacingOccurrences(of: "HKCategoryTypeIdentifier", with: "")
        var words = [String]()
        var word = ""
        let chars = Array(raw)
        for (i, c) in chars.enumerated() {
            let next = i + 1 < chars.count ? chars[i + 1] : " "
            let previous = i > 0 ? chars[i - 1] : " "
            if !word.isEmpty, (c.isUppercase && (previous.isLowercase || previous.isNumber || next.isLowercase)) || (c.isNumber && previous.isLowercase) {
                words.append(word)
                word = ""
            }
            word.append(c)
        }
        words.append(word)
        let text = words.enumerated().map { i, w in
            i == 0 || w.filter(\.isUppercase).count > 1 || w.contains(where: \.isNumber) ? w : w.lowercased()
        }.joined(separator: " ")
        return text.isEmpty ? type.identifier : text
    }

    // Where a sample came from, plus the metadata its app attached (food names, motion context, weather).
    private static func origin(_ sample: HKSample) -> [String: String] {
        var fields = ["Source": sample.sourceRevision.source.name, "Type": sample.sampleType.identifier]
        if let device = sample.device {
            let name = [device.name, device.model].compactMap { $0 }.reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }
                .joined(separator: " · ")
            if !name.isEmpty { fields["Device"] = name }
        }
        for (key, value) in sample.metadata ?? [:] {
            let label = key.replacingOccurrences(of: "HKMetadataKey", with: "")
            switch value {
            case let text as String: fields[label] = text
            case let number as NSNumber: fields[label] = number.stringValue
            case let date as Date: fields[label] = date.ISO8601Format()
            case let quantity as HKQuantity: fields[label] = quantity.description
            default: continue
            }
        }
        return fields
    }

    func detail(_ event: PhoneEvent) async throws -> [String: String] {
        guard let end = event.end else { return [:] }
        if event.kind == "health.sleep" {
            let interval = HKQuery.predicateForSamples(withStart: event.start, end: end)
            let samples = try await HKSampleQueryDescriptor(
                predicates: [.categorySample(type: Self.sleep, predicate: interval)],
                sortDescriptors: [SortDescriptor(\.startDate)]
            ).result(for: store)
            var result = [String: String]()
            for (index, item) in samples.enumerated() where item.startDate < end && item.endDate > event.start {
                let phase = Self.slice(item).phase.rawValue
                result["\(item.startDate.ISO8601Format()) · \(index + 1)"] =
                    "\(phase) until \(item.endDate.ISO8601Format()) · \(item.sourceRevision.source.name)"
            }
            return result
        }
        return [:]
    }
}

extension HKWorkoutActivityType {
    var activityTitle: String {
        switch self {
        case .americanFootball: "American football"
        case .archery: "Archery"
        case .australianFootball: "Australian football"
        case .badminton: "Badminton"
        case .barre: "Barre"
        case .baseball: "Baseball"
        case .basketball: "Basketball"
        case .bowling: "Bowling"
        case .boxing: "Boxing"
        case .cardioDance: "Cardio dance"
        case .climbing: "Climbing"
        case .cooldown: "Cooldown"
        case .coreTraining: "Core training"
        case .cricket: "Cricket"
        case .crossCountrySkiing: "Cross country skiing"
        case .crossTraining: "Cross training"
        case .curling: "Curling"
        case .cycling: "Cycling"
        case .discSports: "Disc sports"
        case .downhillSkiing: "Downhill skiing"
        case .elliptical: "Elliptical"
        case .equestrianSports: "Equestrian sports"
        case .fencing: "Fencing"
        case .fishing: "Fishing"
        case .fitnessGaming: "Fitness gaming"
        case .flexibility: "Flexibility"
        case .functionalStrengthTraining: "Functional strength training"
        case .golf: "Golf"
        case .gymnastics: "Gymnastics"
        case .handCycling: "Hand cycling"
        case .handball: "Handball"
        case .highIntensityIntervalTraining: "High-intensity interval training"
        case .hiking: "Hiking"
        case .hockey: "Hockey"
        case .hunting: "Hunting"
        case .jumpRope: "Jump rope"
        case .kickboxing: "Kickboxing"
        case .lacrosse: "Lacrosse"
        case .martialArts: "Martial arts"
        case .mindAndBody: "Mind and body"
        case .mixedCardio: "Mixed cardio"
        case .other: "Workout"
        case .paddleSports: "Paddle sports"
        case .pickleball: "Pickleball"
        case .pilates: "Pilates"
        case .play: "Play"
        case .preparationAndRecovery: "Preparation and recovery"
        case .racquetball: "Racquetball"
        case .rowing: "Rowing"
        case .rugby: "Rugby"
        case .running: "Running"
        case .sailing: "Sailing"
        case .skatingSports: "Skating sports"
        case .snowSports: "Snow sports"
        case .snowboarding: "Snowboarding"
        case .soccer: "Soccer"
        case .socialDance: "Social dance"
        case .softball: "Softball"
        case .squash: "Squash"
        case .stairClimbing: "Stair climbing"
        case .stairs: "Stairs"
        case .stepTraining: "Step training"
        case .surfingSports: "Surfing sports"
        case .swimBikeRun: "Swim, bike and run"
        case .swimming: "Swimming"
        case .tableTennis: "Table tennis"
        case .taiChi: "Tai chi"
        case .tennis: "Tennis"
        case .trackAndField: "Track and field"
        case .traditionalStrengthTraining: "Strength training"
        case .transition: "Transition"
        case .underwaterDiving: "Underwater diving"
        case .volleyball: "Volleyball"
        case .walking: "Walking"
        case .waterFitness: "Water fitness"
        case .waterPolo: "Water polo"
        case .waterSports: "Water sports"
        case .wheelchairRunPace: "Wheelchair run pace"
        case .wheelchairWalkPace: "Wheelchair walk pace"
        case .wrestling: "Wrestling"
        case .yoga: "Yoga"
        default: "Workout · type \(rawValue)"
        }
    }
}
