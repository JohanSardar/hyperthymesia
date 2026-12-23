# iPhone control and Health writes

Checked 2026-12-23 against Apple documentation and the installed iOS 26.4 public SDK. The inventory describes API surface. Device authorization and enforcement require separate evidence.

## What the phone can set

[Managed Settings](https://developer.apple.com/documentation/managedsettings) exposes these writable groups.

- Account locks, app installation and removal, [hidden bundle IDs](https://developer.apple.com/documentation/managedsettings/applicationsettings/blockedapplications-swift.property) (50), in-app purchases, purchase password and app age rating.
- App cellular data, cellular plan and eSIM locks, automatic date and time, adding Game Center friends and multiplayer, explicit books and media, music service, movie and TV ratings, passcode lock, Safari cookie policy and AutoFill, and Siri.
- Web content filters for specific domains, automatic filtering with additions and exceptions, or all except named sites. App and website shields, plus specific or all app and website categories with exceptions. Clear the corresponding settings to undo. A stored setting cannot prove installation or that iOS enforces it for an individual account.
- [FamilyActivityData](https://developer.apple.com/documentation/familycontrols/familyactivitydata) supplies tokens for installed apps, categories and visited domains under approved data access. Apple restricts customer access to qualifying EU devices and accounts. A name alone cannot produce a category token. Ordinary individual access can use the system Family Activity picker. Keep tokens on device.
- [Device Activity](https://developer.apple.com/documentation/deviceactivity) supports [one-time and recurring intervals](https://developer.apple.com/documentation/deviceactivity/deviceactivityschedule), warning offsets, [threshold events](https://developer.apple.com/documentation/deviceactivity/deviceactivityevent) for apps, categories and domains including past activity, [monitor callbacks](https://developer.apple.com/documentation/deviceactivity/deviceactivitymonitor), inspection and stop. The minimum schedule is 15 minutes. A threshold and the monitored interval are different durations.

## HealthKit

[Saving Health data](https://developer.apple.com/documentation/healthkit/saving-data-to-healthkit) and [HKHealthStore](https://developer.apple.com/documentation/healthkit/hkhealthstore) distinguish constructible samples, authorization and successful saves. The [SDK inventory](../../ios/App/Sensors/HealthTypes.swift) lists every quantity and category identifier and category value. Use the same identifiers for writes, including nutrition, hydration, vitals, measurements, activity, sleep, mindfulness, symptoms and reproductive health. Do not infer writability from read access.

Other constructible samples include workouts, food and blood pressure correlations (authorize constituents), audiograms, state of mind, GAD-7 and PHQ-9 assessments, contacts and glasses prescriptions and CDA documents. [Workout routes](https://developer.apple.com/documentation/healthkit/hkworkoutroutebuilder), [heartbeat](https://developer.apple.com/documentation/healthkit/hkheartbeatseriesbuilder) and [quantity series](https://developer.apple.com/documentation/healthkit/hkquantityseriessamplebuilder) use builders. Validate route authorization with workouts and heartbeat authorization with HeartRateVariabilitySDNN, as required by HealthKit. Characteristics and activity summaries are not writable samples. ECG, medication dose events, user-annotated medications and clinical records lack public sample constructors. HealthKit reserves device-generated metrics and events, including Apple exercise, stand and move metrics. Use the installed HealthKit authorization validator for each type and return its reason. Only the originating app can delete its samples.

On the iOS 26.4 simulator, validating the share set with the required companion types returned “Authorization to share the following types is disallowed” for these 23 identifiers. Apple supplied no narrower reason. Test at runtime because a new OS can change the answer. All remaining available identifiers in the linked inventory enter the combined authorization request. A request alone does not prove a save.

- Quantity identifiers — ‘AppleExerciseTime’, ‘AppleMoveTime’, ‘AppleSleepingBreathingDisturbances’, ‘AppleSleepingWristTemperature’, ‘AppleStandTime’, ‘AppleWalkingSteadiness’, ‘AtrialFibrillationBurden’, ‘NikeFuel’, ‘WalkingAsymmetryPercentage’, ‘WalkingHeartRateAverage’.
- Category identifiers — ‘AppleStandHour’, ‘AppleWalkingSteadinessEvent’, ‘HeadphoneAudioExposureEvent’, ‘HighHeartRateEvent’, ‘HypertensionEvent’, ‘InfrequentMenstrualCycles’, ‘IrregularHeartRhythmEvent’, ‘IrregularMenstrualCycles’, ‘LowCardioFitnessEvent’, ‘LowHeartRateEvent’, ‘PersistentIntermenstrualBleeding’, ‘ProlongedMenstrualPeriods’, ‘SleepApneaEvent’.

[Syncky](https://github.com/syncky/syncky-open) separates pending writes from acknowledged writes. Keep that distinction and HealthKit's own per-type choice. Omit a second permission layer.

## Delivery and undo

A [notification extension](https://developer.apple.com/documentation/usernotifications/unnotificationserviceextension) can modify a mutable alert. A separate [background push](https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app) uses priority 5 and content-available 1. Delivery can be throttled or lost. [App refresh](https://developer.apple.com/documentation/backgroundtasks/bgapprefreshtask), foreground and sync each fetch current state. APNs acceptance proves no change.

App Store descriptions and screenshots reviewed 2026-12-23, without installing competitors.

- [Opal](https://apps.apple.com/us/app/id1497465230) ([screenshot](https://is1-ssl.mzstatic.com/image/thumb/PurpleSource211/v4/15/00/a9/1500a9ab-13f2-5000-b637-ffb905d69520/Artboard_10.jpg/320x480bb.jpg)). Show a named target. Omit intention prompts and timed breaks.
- [one sec](https://apps.apple.com/us/app/id1532875441) ([screenshot](https://is1-ssl.mzstatic.com/image/thumb/PurpleSource221/v4/6c/bb/ba/6cbbba80-0694-a216-413e-e17e95ba927f/01_01c-cut-screen-time.png/320x480bb.jpg)). Name the affected app. Omit the pause and repeated interventions.
- [Freedom](https://apps.apple.com/us/app/id1269788228) ([screenshot](https://is1-ssl.mzstatic.com/image/thumb/PurpleSource221/v4/85/b0/0b/85b00b5d-67b9-e389-2852-eb90bf1000f4/EN_-_iOS_-_1.png/320x480bb.jpg)). Separate active and scheduled items. Leave out session creation and Locked Mode.
- [Brick](https://apps.apple.com/us/app/id6448794069) ([screenshot](https://is1-ssl.mzstatic.com/image/thumb/PurpleSource211/v4/3f/fa/b0/3ffab03a-3a05-2826-d70f-235cea04b943/0_APP_IPHONE_69_0.png/320x480bb.jpg)). Keep an immediately visible exit. Omit hardware and limited emergency exits.
