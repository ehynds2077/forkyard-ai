import SwiftUI
import UserNotifications

enum BadgePermission: Equatable {
    case notDetermined, denied, disabled, enabled
}

@MainActor
protocol BadgeClient {
    func permission() async -> BadgePermission
    func requestPermission() async throws
    func setCount(_ count: Int) async throws
}

@MainActor
struct SystemBadgeClient: BadgeClient {
    func permission() async -> BadgePermission {
        let settings = await UNUserNotificationCenter.current().notificationSettings()
        switch settings.authorizationStatus {
        case .notDetermined: return .notDetermined
        case .denied: return .denied
        default: return settings.badgeSetting == .enabled ? .enabled : .disabled
        }
    }

    func requestPermission() async throws {
        _ = try await UNUserNotificationCenter.current().requestAuthorization(options: [.badge])
    }

    func setCount(_ count: Int) async throws {
        try await UNUserNotificationCenter.current().setBadgeCount(count)
    }
}

@MainActor
final class AppBadge: ObservableObject {
    @Published private(set) var isEnabled: Bool
    @Published private(set) var count: Int
    @Published private(set) var permission: BadgePermission = .notDetermined
    @Published private(set) var requestingPermission = false
    @Published private(set) var error: String?

    private let client: any BadgeClient
    private let defaults: UserDefaults
    private var lastAppliedCount: Int?
    private var updateTask: Task<Void, Never>?
    private var permissionGeneration = 0
    private var desiredCount: Int { isEnabled && permission == .enabled ? count : 0 }

    init(client: (any BadgeClient)? = nil, defaults: UserDefaults = .standard) {
        self.client = client ?? SystemBadgeClient()
        self.defaults = defaults
        isEnabled = defaults.bool(forKey: "appBadgeEnabled")
        count = max(0, defaults.integer(forKey: "appBadgeCount"))
    }

    // The v1 desktop snapshot exposes activity labels, not an unread counter.
    // Match desktop waiting_count: Attention, Ready, and Offline agent sessions.
    // A session counts once regardless of how many requests it contains.
    static func waitingCount(_ sessions: [SessionSummary]) -> Int {
        SessionOrganization(sessions: sessions, mode: .dashboard).count(.waiting)
    }

    @discardableResult
    func update(sessions: [SessionSummary]) -> Task<Void, Never>? {
        count = Self.waitingCount(sessions)
        defaults.set(count, forKey: "appBadgeCount")
        return scheduleUpdate()
    }

    // Clear a forgotten/replaced computer, but keep the last known count during
    // ordinary disconnection, backgrounding, or an app restart.
    @discardableResult
    func reset() -> Task<Void, Never>? { update(sessions: []) }

    func setEnabled(_ enabled: Bool) async {
        isEnabled = enabled
        defaults.set(enabled, forKey: "appBadgeEnabled")
        error = nil
        if enabled && !requestingPermission {
            requestingPermission = true
            defer { requestingPermission = false }
            if await client.permission() == .notDetermined {
                do { try await client.requestPermission() }
                catch {
                    self.error = "Could not request badge permission. Please try again."
                    return
                }
            }
            await refreshPermission()
        } else {
            await scheduleUpdate()?.value
        }
    }

    func refreshPermission() async {
        permissionGeneration += 1
        let generation = permissionGeneration
        let current = await client.permission()
        guard generation == permissionGeneration else { return }
        permission = current
        // Settings can change outside the app. Reapply on foregrounding.
        lastAppliedCount = nil
        await scheduleUpdate()?.value
    }

    private func scheduleUpdate() -> Task<Void, Never>? {
        if let updateTask { return updateTask }
        guard lastAppliedCount != desiredCount else { return nil }
        let task = Task { [weak self] in
            guard let self else { return }
            // Serialize writes so an older snapshot cannot overwrite a newer
            // count or the zero from switching off/forgetting the computer.
            while self.lastAppliedCount != self.desiredCount {
                let next = self.desiredCount
                do {
                    try await self.client.setCount(next)
                    self.lastAppliedCount = next
                    self.error = nil
                } catch {
                    self.error = "Could not update the app badge. It will retry on the next refresh."
                    break
                }
            }
            self.updateTask = nil
        }
        updateTask = task
        return task
    }
}

struct BadgeSettingsSection: View {
    @EnvironmentObject private var badge: AppBadge
    @Environment(\.openURL) private var openURL

    var body: some View {
        Section {
            Toggle("App icon badge", isOn: Binding(
                get: { badge.isEnabled },
                set: { enabled in Task { await badge.setEnabled(enabled) } }
            ))
            .disabled(badge.requestingPermission)
            .accessibilityIdentifier("app-icon-badge")
            if badge.requestingPermission {
                ProgressView("Enabling badge…")
            } else if badge.isEnabled {
                switch badge.permission {
                case .enabled:
                    Label(badge.count == 1 ? "1 agent waiting for you" : "\(badge.count) agents waiting for you",
                          systemImage: "app.badge")
                case .notDetermined:
                    Button("Allow badges") { Task { await badge.setEnabled(true) } }
                case .denied, .disabled:
                    Text("Badges are turned off in iPhone Settings.")
                        .foregroundStyle(.secondary)
                    Button("Open notification settings") {
                        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
                    }
                }
            }
            if let error = badge.error { Text(error).foregroundStyle(.red) }
        } header: {
            Text("App icon badge")
        } footer: {
            Text("Counts agents waiting for you, including finished runs, requests for input, and disconnected sessions. Updates while Forkyard is open. Enable push notifications below to also receive updates when the app is closed.")
        }
    }
}
