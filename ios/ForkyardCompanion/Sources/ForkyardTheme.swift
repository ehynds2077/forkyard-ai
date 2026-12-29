import SwiftUI

enum Shift: String, CaseIterable {
    case system = "System"
    case night = "Night shift"
    case day = "Day shift"

    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .night: .dark
        case .day: .light
        }
    }
}

// Match the desktop palette in shared/theme/palette.rs. Use dynamic UIColors
// so sheets, toolbars and UIKit-backed controls follow the same shift.
enum Yard {
    private static func color(_ night: Int, _ day: Int) -> Color {
        Color(uiColor: UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? night : day
            return UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        })
    }

    static let canvas = color(0x121417, 0xf7f6f0)
    static let surface = color(0x1b1f24, 0xffffff)
    static let raised = color(0x24292f, 0xf1f0e9)
    static let inset = color(0x181b20, 0xf1f2ed)
    static let chat = color(0x252b34, 0xe8eae7)
    static let title = color(0xf5f6f3, 0x181b1e)
    static let body = color(0xe0e3e6, 0x31383b)
    static let subtle = color(0xa0a9b5, 0x565f66)
    static let accent = color(0xffd156, 0x805717)
    static let selection = color(0x39332a, 0xffdf84)
    static let yellow = color(0xffcb45, 0xffc634)
    static let ink = color(0x1a1b1e, 0x16191b)
    static let live = color(0x66dab2, 0x147254)
    static let wait = color(0xffca50, 0x986100)
    static let lounge = color(0x69afff, 0x1b63be)
    static let tile = color(0x1b1f24, 0x33415c)

    static func geist(_ size: CGFloat, relativeTo style: Font.TextStyle = .body) -> Font {
        .custom("Geist-Regular", size: size, relativeTo: style)
    }

    static let label = Font.custom("IBMPlexMono-Medium", size: 12, relativeTo: .caption)

    // The desktop's PNGs are copied into the bundle outside Assets.xcassets.
    static func artwork(_ name: String) -> Image {
        Image(uiImage: UIImage(named: name) ?? UIImage())
    }
}

extension View {
    func yardList() -> some View {
        scrollContentBackground(.hidden).background(Yard.canvas)
    }
}

struct PrimaryAction: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Yard.geist(16).weight(.semibold))
            .padding(.horizontal, 18).frame(minHeight: 46)
            .foregroundStyle(Yard.ink)
            .background(Yard.yellow, in: RoundedRectangle(cornerRadius: 12))
            .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.45)
    }
}

struct Wordmark: View {
    @Environment(\.colorScheme) private var scheme
    var size: CGFloat = 22

    var body: some View {
        HStack(spacing: size * 0.35) {
            Yard.artwork(scheme == .dark ? "mark-night" : "mark-day")
                .resizable().interpolation(.none).scaledToFit().frame(width: size * 1.6)
            HStack(spacing: 0) {
                Text("Forkyard").foregroundStyle(Yard.title)
                Text(".ai").foregroundStyle(Yard.subtle)
            }
            .font(Yard.geist(size, relativeTo: .title2).weight(.heavy))
            .tracking(-size * 0.04).lineLimit(1).minimumScaleFactor(0.65)
        }
        .accessibilityElement(children: .ignore).accessibilityLabel("Forkyard")
    }
}

enum AgentArt: String, CaseIterable {
    case sunglasses, headphones, beanie = "propeller-beanie"

    init(sessionID: String) {
        // The desktop picks the session UUID modulo three. Since 16 ≡ 1
        // modulo three, summing its hex digits works without a 128-bit type.
        let sum = sessionID.compactMap(\.hexDigitValue).reduce(0, +)
        self = Self.allCases[sum % 3]
    }

    func figure(height: CGFloat) -> some View {
        Yard.artwork(rawValue).resizable().interpolation(.none).scaledToFit().frame(height: height)
    }
}

struct FactoryFloor: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        Yard.artwork(scheme == .dark ? "background-night" : "background-day")
            .resizable().interpolation(.none).scaledToFit()
            .overlay {
                GeometryReader { proxy in
                    let height = proxy.size.height
                    HStack(alignment: .bottom, spacing: height * 0.18) {
                        AgentArt.headphones.figure(height: height * 0.35)
                        AgentArt.beanie.figure(height: height * 0.35)
                        AgentArt.sunglasses.figure(height: height * 0.38)
                    }
                    .position(x: proxy.size.width * 0.52, y: height * 0.71)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .accessibilityHidden(true)
    }
}
