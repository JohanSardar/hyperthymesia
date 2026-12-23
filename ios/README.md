# Hyperthymesia for iPhone

Open `Hyperthymesia.xcodeproj` with Xcode 26.4 or later. The SwiftUI app and
Screen Time report extension target iOS 18 or later. The standalone Ghoul
Swift package under `Vendor/Ghoul` includes its source and design checks.
The project is generated from `project.yml` with XcodeGen. Regenerate after
adding files to an app target. Keep the checked-in project for clean builds.

## Try it

In Settings, enable Sample data to preview a day, or use the Debug launch
argument `--sample`. It changes only the displayed data. Existing collection
and synchronization settings stay in effect. No sensors or sharing are enabled
on first install. Use + on a real day to record something manually.

For a physical device, select a development team and provision both targets
with Family Controls. The app also needs HealthKit with background delivery.
For eligible direct usage reports, provision App and Website Usage and set the
app target's Code Signing Entitlements to `PhoneDirect.entitlements`. Keep the
extension on `Report.entitlements`. Apple requires additional approval for
distribution and restricts direct access for customer installations to eligible
EU devices and Apple Accounts. The default target uses Apple's isolated report.

## Connect

For [account sign-in](../accounts/README.md), configure migration 0012 and
link the server in a browser first. In Settings under Account & sync use the
account server address and select Sign in to Hyperthymesia. Enable history if
you want to see Mac entries. Sharing stays off until you choose sources.

For direct pairing use an updated server with all migrations applied. The listener stays on
loopback. Use a private HTTPS route reachable by the phone, or loopback HTTP
for the simulator running on the same Mac. From the repository root, run

```sh
hx-server pair --phone --name iPhone --url https://your-private-host | swift ios/pair-qr.swift
```

Scan the code in Settings and confirm the destination. Omit the pipe to copy
the single-use link instead. Protect the link like a password. Pairing grants
only the ability to upload this phone's own entries and answer requests.
To display Mac history, issue a separate reader with the required namespaces.
For example, for Mac and phone evidence only, run

```sh
hx-server token create --name phone-reader --prefix macos-agent: --prefix ios: --scopes read_raw
```

Enter the reader in Settings. This credential gives raw read access to those
namespaces. A day entry citing an additional namespace needs a reader covering
it too. Disconnecting removes the credentials from the iPhone. Revoke issued
tokens separately on the server. Mac history and expanded citations are
fetched on demand. The phone journal, preferences and unsent events survive
restarts. Locally edited grouping labels apply only on this phone.

## What moves between devices

- Sharing is opt-in per source. Enabling a source includes existing entries.
  Visits, significant changes, named region crossings, manual entries and
  Shortcuts triggers send time, type, title and summary with stable identity.
  Coordinates and additional fields stay local unless an owner enables
  detail requests and a particular revision is requested.
- The paired Mac and its configured AI provider can receive shared summaries
  and approved answers. See the [server disclosure controls](../crates/hx-server/README.md).
  Pausing sharing leaves earlier copies on the Mac. The journal and sensor
  state are excluded from device backup. The app uses the iOS Keychain for
  connection credentials.
- A database transaction commits each event and its delivery state together.
  The outbox sends up to 128 revisions per network request and drains every
  page. A receipt for an older revision cannot acknowledge its replacement.
  iOS chooses background execution times. Open the app to resume sync.
- For extra context, request `read_evidence(id, phone_detail: true)` from the
  interpretation broker, or use `hx-server phone --detail ID`. Pending means
  the phone has not answered. Read the same ID again after sync. Follow
  `next_offset` on paginated answers. The Mac never asks the phone to run
  arbitrary queries. A request is scoped to an already shared revision.
- Health, motion and Screen Time stay on the phone. Sleep and workout changes
  update automatically when enabled. Health metrics and workout routes load
  when requested. No reading can mean no data or missing permission.
  Screen Time uses an authorization switch under Activity sources. When
  authorized, open the report from Insights. Hourly counts do not establish
  every unlock time. Personal Shortcuts can log selected app transitions.
- Significant changes and visits are approximate. A region callback gives a
  notification time. A phone being stationary cannot establish posture.
  Geofences cannot identify rooms reliably. Motion history is limited by iOS.
  Missing data does not establish inactivity.

## Verification

Run these commands on a Mac with Xcode 26.4 or later, from the repository root.

```sh
ios/Verification/actions.sh
ios/Verification/sensors.sh
cargo build --locked -p hx-server
ios/Verification/replay.sh
xcodebuild -project ios/Hyperthymesia.xcodeproj -scheme Hyperthymesia -destination 'generic/platform=iOS Simulator' build
```

The sensor replay uses synthetic samples and GPS coordinates. The sync replay
runs the production Swift transport against a fresh disposable SQLite server
with the model provider stubbed. It never opens the owner's installed database.
For device acceptance, use a test phone with a provisioned build. Compare
known trips, short walks, workouts, sleep and Screen Time reports against
the phone's source records. Test revocation, phone lock, network loss, restart
and later delivery. A simulator run cannot establish real pickup, sleep or
location accuracy.

References: [Apple toggles](https://developer.apple.com/design/human-interface-guidelines/toggles),
[usage export](https://developer.apple.com/documentation/deviceactivity/deviceactivitydata/activitydata%28filteredby:using:%29),
[HealthKit delivery](https://developer.apple.com/documentation/healthkit/hkhealthstore/enablebackgrounddelivery%28for:frequency:withcompletion:%29),
[location simulation](https://developer.apple.com/documentation/corelocation/cllocationsourceinformation/issimulatedbysoftware),
[agent tool design](https://www.anthropic.com/engineering/writing-tools-for-agents).
