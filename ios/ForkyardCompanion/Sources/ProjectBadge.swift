import SwiftUI

struct ProjectBadge: View {
    let name: String
    var rgb: [UInt8]? = nil

    private var background: Color {
        // Older desktop versions still get a readable badge during an update.
        let channels = rgb.flatMap { $0.count == 3 ? $0 : nil } ?? [193, 171, 255]
        return Color(.sRGB, red: Double(channels[0]) / 255,
                     green: Double(channels[1]) / 255, blue: Double(channels[2]) / 255, opacity: 1)
    }

    var body: some View {
        Text(name)
            .font(Yard.geist(12, relativeTo: .caption).weight(.semibold))
            .foregroundStyle(Yard.ink)
            .lineLimit(2)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 6).padding(.vertical, 2)
            .background(background, in: RoundedRectangle(cornerRadius: 6))
            .textCase(nil)
            .accessibilityLabel("Project, \(name)")
    }
}
