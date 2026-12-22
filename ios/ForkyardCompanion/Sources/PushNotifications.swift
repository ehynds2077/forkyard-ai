import SwiftUI
import UserNotifications

@MainActor
protocol PushClient {
    func alertPermission() async -> Bool
    func requestPermission() async throws
    func register()
    func unregister()
}

@MainActor
struct SystemPushClient: PushClient {
    func alertPermission() async -> Bool {
        let settings = await UNUserNotificationCenter.current().notificationSettings()
        return settings.authorizationStatus == .authorized && settings.alertSetting == .enabled
    }
    func requestPermission() async throws {
        _ = try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
    }
    func register() { UIApplication.shared.registerForRemoteNotifications() }
    func unregister() { UIApplication.shared.unregisterForRemoteNotifications() }
}

@MainActor
final class PushNotifications: ObservableObject {
    @Published private(set) var isEnabled: Bool
    @Published private(set) var alertsAllowed = false
    @Published private(set) var token: String?
    @Published private(set) var registeredWithDesktop = false
    @Published var error: String?
    let installationID: String
    let environment: String
    private let defaults: UserDefaults
    private let client: any PushClient

    init(client: (any PushClient)? = nil, defaults: UserDefaults = .standard,
         environment: String = Bundle.main.object(forInfoDictionaryKey: "ForkyardPushEnvironment") as? String ?? "development") {
        self.client = client ?? SystemPushClient()
        self.defaults = defaults
        self.environment = environment
        isEnabled = defaults.bool(forKey: "pushNotificationsEnabled")
        installationID = defaults.string(forKey: "pushInstallationID") ?? UUID().uuidString.lowercased()
        defaults.set(installationID, forKey: "pushInstallationID")
        // APNs tokens are intentionally not cached. Ask iOS for the current token.
    }

    func refreshPermission() async {
        alertsAllowed = await client.alertPermission()
        if isEnabled { client.register() }
    }

    func enable() async throws {
        try await client.requestPermission()
        alertsAllowed = await client.alertPermission()
        guard alertsAllowed else {
            throw CompanionError(message: "Turn on Allow Notifications and Banners for Forkyard in iPhone Settings, then try again.")
        }
        isEnabled = true
        defaults.set(true, forKey: "pushNotificationsEnabled")
        registeredWithDesktop = false
        error = nil
        client.register()
    }

    // The connection calls this after the desktop acknowledges unsubscribe.
    func disable() {
        isEnabled = false
        defaults.set(false, forKey: "pushNotificationsEnabled")
        token = nil
        registeredWithDesktop = false
        error = nil
        client.unregister()
    }
    func receivedToken(_ data: Data) {
        let next = data.map { String(format: "%02x", $0) }.joined()
        if token != next { registeredWithDesktop = false }
        token = next
        error = nil
    }
    func registrationFailed() {
        registeredWithDesktop = false
        error = "Could not register this iPhone for push notifications. Check your internet connection and reopen Forkyard."
    }
    func disconnected() { registeredWithDesktop = false }
    func registered() { registeredWithDesktop = true; error = nil }

    func registration(badge: Bool) -> [String: JSONValue]? {
        guard isEnabled, let token, !token.isEmpty else { return nil }
        return ["installation_id": .string(installationID), "token": .string(token),
                "environment": .string(environment), "badge": .bool(badge), "sound": .bool(true)]
    }
}

struct PushSettingsSection: View {
    @EnvironmentObject private var connection: CompanionConnection
    @EnvironmentObject private var push: PushNotifications
    @Environment(\.openURL) private var openURL
    @State private var busy = false
    @State private var testSent = false

    var body: some View {
        Section {
            Toggle("Push notifications", isOn: Binding(get: { push.isEnabled }, set: { enabled in
                busy = true
                Task {
                    defer { busy = false }
                    do { try await connection.setPushEnabled(enabled) }
                    catch { push.error = error.localizedDescription }
                }
            }))
            .disabled(busy || !connection.online || (!connection.pushAvailable && !push.isEnabled))
            .accessibilityIdentifier("push-notifications")
            if !connection.pushAvailable {
                Text("Finish push setup on your computer, then reconnect Forkyard.").foregroundStyle(.secondary)
            } else if !connection.online {
                Text("Connect to your computer to change notification settings.").foregroundStyle(.secondary)
            } else if push.isEnabled {
                if push.registeredWithDesktop {
                    Label("Ready for agent updates", systemImage: "checkmark.circle")
                    Button(testSent ? "Send another test notification" : "Send test notification") {
                        busy = true
                        Task {
                            defer { busy = false }
                            do { try await connection.testPush(); testSent = true }
                            catch { push.error = error.localizedDescription }
                        }
                    }.disabled(busy)
                    if testSent { Text("Test requested. Check Notification Center; Focus may silence the alert.").font(.caption).foregroundStyle(.secondary) }
                } else {
                    Text("Registering this iPhone with your computer…").foregroundStyle(.secondary)
                }
                if !push.alertsAllowed {
                    Text("Alerts are turned off in iPhone Settings.").foregroundStyle(.secondary)
                }
            }
            Button("Open notification settings") {
                if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
            }
            if let error = push.error { Text(error).foregroundStyle(.red) }
            if let error = connection.pushError { Text(error).foregroundStyle(.red) }
        } header: {
            Text("Push notifications")
        } footer: {
            Text("Get the session name and an alert when an agent finishes or needs your input. Tapping opens that session. Your computer must be awake, online, and running Forkyard. Allow Forkyard in your Focus settings to see alerts while Focus is on.")
        }
    }
}
