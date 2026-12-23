import SwiftUI

/// Semantic colors resolve on the current display, including sheet presentations.
public enum GhoulColor {
    public static let canvas = pair(0xfafaf9, 0x161619)
    public static let ink = pair(0x222225, 0xf5f4f7)
    public static let secondary = pair(0x68676e, 0xb0aeb9)
    public static let accent = pair(0x6344ba, 0xbea9ff)
    public static let selection = pair(0xeee9ff, 0x35294c)
    public static let soft = pair(0xf0eff1, 0x2b2b31)

    private static let series: [Color] = [
        accent, pair(0x0f7263, 0x6ad8c2), pair(0xaf461f, 0xff926f),
        pair(0x245ea8, 0x86bfff), pair(0xa33068, 0xf698c8), pair(0x855b00, 0xf3c368)
    ]

    /// Stable across process launches, without retaining user labels.
    public static func category(_ key: String) -> Color {
        let hash = key.utf8.reduce(UInt(5381)) { ($0 &* 33) &+ UInt($1) }
        return series[Int(hash % UInt(series.count))]
    }

    private static func pair(_ light: Int, _ dark: Int) -> Color {
        Color(uiColor: UIColor { traits in
            let n = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(n >> 16) / 255, green: CGFloat((n >> 8) & 255) / 255,
                           blue: CGFloat(n & 255) / 255, alpha: 1)
        })
    }
}

public enum GhoulSpace {
    public static let tiny: CGFloat = 4
    public static let small: CGFloat = 8
    public static let medium: CGFloat = 12
    public static let large: CGFloat = 16
    public static let section: CGFloat = 24
}

public struct GhoulIconButton: View {
    private let title: LocalizedStringKey
    private let symbol: String
    private let action: () -> Void

    public init(_ title: LocalizedStringKey, systemImage: String, action: @escaping () -> Void) {
        self.title = title
        self.symbol = systemImage
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .symbolVariant(.fill)
                .font(.body.weight(.semibold))
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel(Text(title))
        .buttonStyle(.plain)
    }
}
