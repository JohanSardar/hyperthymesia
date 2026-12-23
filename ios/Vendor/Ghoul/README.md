# Ghoul Swift

A standalone Swift Package for iOS 18 and later. Add the local package to your Xcode project and link the `Ghoul` product. The package uses SwiftUI and system controls, with no WebView or JavaScript dependency.

```swift
import Ghoul
import SwiftUI

struct Example: View {
    @State private var date = Date()
    @State private var filter = "All"

    var body: some View {
        VStack(alignment: .leading, spacing: GhoulSpace.medium) {
            GhoulDayPicker(date: $date)
            GhoulPicker("Show", selection: $filter, choices: ["All", "Selected"]) { $0 }
            GhoulDisclosure {
                Text("Details").font(.headline)
            } detail: {
                Text(date, style: .date)
            }
        }
        .padding(GhoulSpace.large)
        .foregroundStyle(GhoulColor.ink)
        .background(GhoulColor.canvas)
        .tint(GhoulColor.accent)
    }
}
```

Use `GhoulDisclosure` for expanding rows. Load detail with a child view’s `.task` so collapsing cancels the work and releases the child state. Keep long-lived caches with the consumer. The label is a button, so any other controls belong in its detail.

Use `GhoulIconButton` with a descriptive label for quiet actions. Use standalone filled glyphs, spacing and type to group related information. Keep actual logo artwork and visible keyboard focus. `GhoulPicker` adapts to available width and Dynamic Type, switching to a native menu when needed. `GhoulDayPicker` advances by local calendar day, including daylight saving changes.

To verify from this directory, run `xcodebuild -scheme Ghoul -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build`. Consumer projects can vendor `Package.swift` and `Sources` to build without a sibling checkout.

## Settings and actions

Represent an on/off preference, including permission to read a source, with a
`GhoulSwitch` bound to the actual effective state. Keep it on the settings row.
Never build a permission landing page from a date, explanatory paragraph and
tinted text action. Put dates in the report and show report navigation only
when authorized. Use a `GhoulAction` for a one-time command. Leave system menus,
toolbar commands, alerts and swipe actions in their native containers.

Run `Checks/check-actions` with the Swift source paths from a macOS checkout
with Xcode. It checks standalone, title-initialized SwiftUI buttons using the
toolchain's SwiftSyntax. Review custom label builders and custom styling visually.
