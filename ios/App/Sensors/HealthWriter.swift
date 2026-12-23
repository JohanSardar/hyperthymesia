import CoreLocation
import Foundation
import HealthKit
import UIKit

enum HealthWriter {
  typealias Fields = [String: Any]
  private static let store = HKHealthStore()

  static let types: [String: HKSampleType] = {
    var values: [String: HKSampleType] = [
      "Workout": HKObjectType.workoutType(), "StateOfMind": HKObjectType.stateOfMindType(),
      "Audiogram": HKObjectType.audiogramSampleType(),
      "Glasses": HKObjectType.visionPrescriptionType(),
      "Contacts": HKObjectType.visionPrescriptionType(), "CDA": HKDocumentType(.CDA),
      "GAD7": HKScoredAssessmentType(.GAD7), "PHQ9": HKScoredAssessmentType(.PHQ9),
      "BloodPressure": HKCorrelationType(.bloodPressure), "Food": HKCorrelationType(.food),
      "WorkoutRoute": HKSeriesType.workoutRoute(), "HeartbeatSeries": HKSeriesType.heartbeat(),
    ]
    for key in HealthTypes.quantities {
      values[String(key.dropFirst("HKQuantityTypeIdentifier".count))] = HKObjectType.quantityType(
        forIdentifier: .init(rawValue: key))
    }
    for key in HealthTypes.categories {
      values[String(key.dropFirst("HKCategoryTypeIdentifier".count))] = HKObjectType.categoryType(
        forIdentifier: .init(rawValue: key))
    }
    for type in Array(values.values) { values[type.identifier] = type }
    return values
  }()

  // HealthKit validates each proposed share type without presenting a sheet.
  // Only the single combined request below can show the authorization UI.
  private static let inventory: (allowed: Set<HKSampleType>, errors: [String: String]) = {
    var allowed = Set<HKSampleType>()
    var errors = [String: String]()
    for type in Set(types.values) where !(type is HKCorrelationType) {
      var share: Set<HKSampleType> = [type]
      if type == HKSeriesType.workoutRoute() { share.insert(HKObjectType.workoutType()) }
      if type == HKSeriesType.heartbeat() {
        share.insert(HKQuantityType(.heartRateVariabilitySDNN))
      }
      if let reason = HXException({
        store.getRequestStatusForAuthorization(toShare: share, read: []) { _, _ in }
      }) {
        errors[type.identifier] = reason
      } else {
        allowed.insert(type)
      }
    }
    return (allowed, errors)
  }()

  static func authorize(_ store: HKHealthStore, read: Set<HKSampleType>) async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      if let reason = HXException({
        store.requestAuthorization(toShare: inventory.allowed, read: read) { ok, error in
          if ok {
            continuation.resume()
          } else {
            continuation.resume(
              throwing: error ?? JournalError.invalid("Health authorization failed."))
          }
        }
      }) {
        continuation.resume(throwing: JournalError.invalid(reason))
      }
    }
  }

  @MainActor static func perform(_ command: ControlChange) async -> Receipt? {
    do {
      let fields = command.object
      let key: String = try fields.required("type")
      guard let type = types[key] else {
        throw JournalError.invalid("No public HealthKit sample constructor for \(key).")
      }
      if let reason = inventory.errors[type.identifier] { throw JournalError.invalid(reason) }
      if UIApplication.shared.applicationState == .active {
        try await authorize(store, read: [])
      } else if !(type is HKCorrelationType)
        && store.authorizationStatus(for: type) == .notDetermined
      {
        return nil
      }
      if fields["delete_uuid"] != nil {
        guard let uuid = UUID(uuidString: try fields.required("delete_uuid")) else {
          throw JournalError.invalid("Invalid sample UUID.")
        }
        let count = try await store.deleteObjects(
          of: type, predicate: HKQuery.predicateForObject(with: uuid))
        return Receipt(
          ok: true, message: "Deleted \(count) matching Health samples.", uuid: uuid.uuidString)
      }
      guard let device = try KeychainItem.connection.read()?.device else { return nil }
      let sync = "hx.\(device).\(command.id)"
      let query = HKSampleQueryDescriptor(
        predicates: [
          .sample(
            type: type,
            predicate: HKQuery.predicateForObjects(
              withMetadataKey: HKMetadataKeySyncIdentifier, allowedValues: [sync]))
        ], sortDescriptors: [])
      let existing = try await query.result(for: store)
      if !existing.isEmpty { return try saved(existing) }
      if type is HKSeriesType || fields["series"] != nil {
        return try await series(fields, type: type, sync: sync)
      }
      var built: Result<HKSample, Error>?
      if let reason = HXException({ built = Result { try sample(fields, sync: sync) } }) {
        throw JournalError.invalid(reason)
      }
      guard let entry = try built?.get() else {
        throw JournalError.invalid("Cannot construct Health sample.")
      }
      try await store.save(entry)
      return Receipt(ok: true, message: "Saved in Apple Health.", uuid: entry.uuid.uuidString)
    } catch let error as HKError where error.code == .errorDatabaseInaccessible {
      return nil
    } catch { return Receipt(ok: false, message: error.localizedDescription) }
  }

  private static func saved(_ samples: [HKSample]) throws -> Receipt {
    guard let first = samples.first else {
      throw JournalError.invalid("HealthKit returned no samples.")
    }
    return Receipt(
      ok: true, message: "Saved in Apple Health.", uuid: first.uuid.uuidString,
      uuids: samples.count > 1 ? samples.map { $0.uuid.uuidString } : nil)
  }

  // Finishing a builder saves its samples. Do not call store.save a second time.
  private static func series(_ fields: Fields, type: HKSampleType, sync: String) async throws
    -> Receipt
  {
    var metadata = fields["metadata"] as? Fields ?? [:]
    metadata[HKMetadataKeySyncIdentifier] = sync
    metadata[HKMetadataKeySyncVersion] = 1
    if type == HKSeriesType.workoutRoute() {
      guard let uuid = UUID(uuidString: try fields.required("workout_uuid")) else {
        throw JournalError.invalid("Invalid workout UUID.")
      }
      let query = HKSampleQueryDescriptor(
        predicates: [.workout(HKQuery.predicateForObject(with: uuid))], sortDescriptors: [])
      guard let workout = try await query.result(for: store).first else {
        throw JournalError.invalid("HealthKit did not return the saved workout.")
      }
      let points: [Fields] = try fields.required("points")
      let locations = try points.map { p in
        let coordinate = try CLLocationCoordinate2D(
          latitude: p.required("latitude"), longitude: p.required("longitude"))
        guard CLLocationCoordinate2DIsValid(coordinate), let date = try p.date("at") else {
          throw JournalError.invalid("Each route point needs a valid coordinate and timestamp.")
        }
        return CLLocation(
          coordinate: coordinate, altitude: p["altitude"] as? Double ?? 0,
          horizontalAccuracy: p["horizontalAccuracy"] as? Double ?? -1,
          verticalAccuracy: p["verticalAccuracy"] as? Double ?? -1, timestamp: date)
      }
      let builder = HKWorkoutRouteBuilder(healthStore: store, device: nil)
      try await builder.insertRouteData(locations)
      return try await saved([builder.finishRoute(with: workout, metadata: metadata)])
    }
    guard let start = try fields.date("start") else {
      throw JournalError.invalid("Supply the series start date.")
    }
    if type == HKSeriesType.heartbeat() {
      let beats: [Fields] = try fields.required("beats")
      let builder = HKHeartbeatSeriesBuilder(healthStore: store, device: nil, start: start)
      try await builder.addMetadata(metadata)
      for beat in beats {
        try await builder.addHeartbeat(
          at: beat.required("seconds"), precededByGap: beat["gap"] as? Bool ?? false)
      }
      return try await saved([builder.finishSeries()])
    }
    guard let quantity = type as? HKQuantityType else {
      throw JournalError.invalid("Use a quantity type for a quantity series.")
    }
    let points: [Fields] = try fields.required("series")
    let raw: String = try fields.required("unit")
    var parsed: HKUnit?
    if let reason = HXException({ parsed = HKUnit(from: raw) }) {
      throw JournalError.invalid(reason)
    }
    guard let unit = parsed, quantity.is(compatibleWith: unit) else {
      throw JournalError.invalid("Incompatible unit for \(type.identifier).")
    }
    let builder = HKQuantitySeriesSampleBuilder(
      healthStore: store, quantityType: quantity, startDate: start, device: nil)
    for point in points {
      guard let date = try point.date("at") else {
        throw JournalError.invalid("Missing quantity timestamp.")
      }
      let value = try HKQuantity(unit: unit, doubleValue: point.required("value"))
      if let end = try point.date("end") {
        guard end >= date else { throw JournalError.invalid("Quantity end precedes its start.") }
        try builder.insert(value, for: DateInterval(start: date, end: end))
      } else {
        try builder.insert(value, at: date)
      }
    }
    return try await saved(builder.finishSeries(metadata: metadata, endDate: fields.date("end")))
  }

  private static func sample(_ fields: Fields, sync: String, date: Date = .now) throws -> HKSample {
    let name: String = try fields.required("type")
    guard let type = types[name] else { throw JournalError.invalid("Unknown sample type \(name).") }
    var metadata = fields["metadata"] as? Fields ?? [:]
    metadata[HKMetadataKeySyncIdentifier] = sync
    metadata[HKMetadataKeySyncVersion] = 1
    let start = try fields.date("start") ?? date
    let end = try fields.date("end") ?? start
    if let t = type as? HKQuantityType {
      let unit = HKUnit(from: try fields.required("unit") as String)
      guard t.is(compatibleWith: unit) else {
        throw JournalError.invalid("Incompatible HealthKit unit for \(name).")
      }
      return HKQuantitySample(
        type: t, quantity: HKQuantity(unit: unit, doubleValue: try fields.required("value")),
        start: start, end: end, metadata: metadata)
    }
    if let t = type as? HKCategoryType {
      return HKCategorySample(
        type: t, value: try fields.required("value"), start: start, end: end, metadata: metadata)
    }
    if let t = type as? HKCorrelationType {
      let entries: [Fields] = try fields.required("samples")
      let samples = try entries.enumerated().map {
        try sample($0.element, sync: "\(sync).\($0.offset)", date: start)
      }
      return HKCorrelation(
        type: t, start: start, end: end, objects: Set(samples), metadata: metadata)
    }
    if type is HKWorkoutType {
      guard let activity = HKWorkoutActivityType(rawValue: try fields.required("activity")) else {
        throw JournalError.invalid("Invalid workout activity.")
      }
      return HXWorkout(
        activity, start, end, fields.quantity("kcal", .kilocalorie()),
        fields.quantity("meters", .meter()), metadata)
    }
    if type is HKStateOfMindType {
      guard let kind = HKStateOfMind.Kind(rawValue: try fields.required("kind")) else {
        throw JournalError.invalid("Invalid mood kind.")
      }
      return try HKStateOfMind(
        date: start, kind: kind, valence: fields.required("valence"),
        labels: fields.enums("labels"), associations: fields.enums("associations"),
        metadata: metadata)
    }
    if type == types["GAD7"] {
      return try HKGAD7Assessment(date: start, answers: fields.enums("answers"), metadata: metadata)
    }
    if type == types["PHQ9"] {
      return try HKPHQ9Assessment(date: start, answers: fields.enums("answers"), metadata: metadata)
    }
    if type is HKAudiogramSampleType {
      let points: [Fields] = try fields.required("points")
      let entries = try points.map { p in
        let hz = HKQuantity(unit: .hertz(), doubleValue: try p.required("hz"))
        if #available(iOS 18.1, *) {
          var tests = [HKAudiogramSensitivityTest]()
          for side in ["left", "right"] {
            if let value = p.quantity(side, .decibelHearingLevel()) {
              tests.append(
                try .init(
                  sensitivity: value, type: .air, masked: false,
                  side: side == "left" ? .left : .right, clampingRange: nil))
            }
          }
          return try HKAudiogramSensitivityPoint(frequency: hz, tests: tests)
        }
        return try HKAudiogramSensitivityPoint(
          frequency: hz, leftEarSensitivity: p.quantity("left", .decibelHearingLevel()),
          rightEarSensitivity: p.quantity("right", .decibelHearingLevel()))
      }
      if #available(iOS 18.1, *) {
        return HKAudiogramSample(
          sensitivityPoints: entries, start: start, end: end, device: nil, metadata: metadata)
      }
      return HKAudiogramSample(
        sensitivityPoints: entries, start: start, end: end, metadata: metadata)
    }
    if type is HKDocumentType {
      guard let data = Data(base64Encoded: try fields.required("data") as String) else {
        throw JournalError.invalid("Expected base64 CDA data.")
      }
      var error: NSError?
      guard let doc = HXDocument(data, start, end, metadata, &error) else {
        throw error ?? JournalError.invalid("Invalid CDA document.")
      }
      return doc
    }
    if type is HKPrescriptionType {
      let left = fields["left"] as? Fields
      let right = fields["right"] as? Fields
      let expiration = try fields.date("expiration")
      if name == "Contacts" {
        return try HKContactsPrescription(
          rightEyeSpecification: right?.contacts(), leftEyeSpecification: left?.contacts(),
          brand: fields.required("brand"), dateIssued: start, expirationDate: expiration,
          device: nil, metadata: metadata)
      }
      return try HKGlassesPrescription(
        rightEyeSpecification: right?.glasses(), leftEyeSpecification: left?.glasses(),
        dateIssued: start, expirationDate: expiration, device: nil, metadata: metadata)
    }
    throw JournalError.invalid("\(name) requires a HealthKit series builder.")
  }
}

extension Dictionary where Key == String, Value == Any {
  fileprivate func required<T>(_ key: String) throws -> T {
    guard let value = self[key] as? T else {
      throw JournalError.invalid("Missing or invalid \(key).")
    }
    return value
  }
  fileprivate func date(_ key: String) throws -> Date? {
    guard let value = self[key] else { return nil }
    guard let text = value as? String else {
      throw JournalError.invalid("Expected an ISO 8601 date.")
    }
    return try Date(text, strategy: .iso8601)
  }
  fileprivate func quantity(_ key: String, _ unit: HKUnit) -> HKQuantity? {
    (self[key] as? Double).map { HKQuantity(unit: unit, doubleValue: $0) }
  }
  fileprivate func enums<T: RawRepresentable>(_ key: String) throws -> [T] where T.RawValue == Int {
    let numbers: [Int] = self[key] == nil ? [] : try required(key)
    return try numbers.map {
      guard let item = T(rawValue: $0) else {
        throw JournalError.invalid("Invalid \(key) value \($0).")
      }
      return item
    }
  }
  fileprivate func contacts() throws -> HKContactsLensSpecification {
    let mm = HKUnit.meterUnit(with: .milli)
    return try .init(
      sphere: HKQuantity(unit: .diopter(), doubleValue: required("sphere")),
      cylinder: quantity("cylinder", .diopter()), axis: quantity("axis", .degreeAngle()),
      addPower: quantity("addPower", .diopter()), baseCurve: quantity("baseCurve", mm),
      diameter: quantity("diameter", mm))
  }
  fileprivate func glasses() throws -> HKGlassesLensSpecification {
    let mm = HKUnit.meterUnit(with: .milli)
    return try .init(
      sphere: HKQuantity(unit: .diopter(), doubleValue: required("sphere")),
      cylinder: quantity("cylinder", .diopter()), axis: quantity("axis", .degreeAngle()),
      addPower: quantity("addPower", .diopter()), vertexDistance: quantity("vertexDistance", mm),
      prism: nil, farPupillaryDistance: quantity("farPupillaryDistance", mm),
      nearPupillaryDistance: quantity("nearPupillaryDistance", mm))
  }
}
