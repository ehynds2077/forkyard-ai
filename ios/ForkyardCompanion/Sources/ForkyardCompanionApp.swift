import SwiftUI
import UserNotifications

@main
struct ForkyardCompanionApp: App {
    @AppStorage("shift") private var shift: Shift = .system
    @StateObject private var connection = CompanionConnection()
    @UIApplicationDelegateAdaptor(NotificationDelegate.self) private var notifications
    var body: some Scene {
        WindowGroup {
            SessionsView().environmentObject(connection).environmentObject(connection.badge)
                .environmentObject(connection.push).environmentObject(notifications)
                .tint(Yard.accent)
                .preferredColorScheme(shift.scheme)
                .onAppear { notifications.attach(connection.push) }
        }
    }
}

@MainActor
final class NotificationDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate, ObservableObject {
    weak var push: PushNotifications?
    @Published var sessionToOpen: String?
    private var pendingToken: Data?
    private var registrationError = false

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }
    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        registrationError = false
        pendingToken = deviceToken
        push?.receivedToken(deviceToken)
    }
    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        registrationError = true
        push?.registrationFailed()
    }
    func attach(_ push: PushNotifications) {
        self.push = push
        if let pendingToken { push.receivedToken(pendingToken) }
        if registrationError { push.registrationFailed() }
    }
    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        // Persist navigation in memory until the view exists, including cold launch.
        guard let id = response.notification.request.content.userInfo["session_id"] as? String,
              UUID(uuidString: id) != nil else { return }
        sessionToOpen = id
    }
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        guard push?.isEnabled == true else { return [] }
        var options: UNNotificationPresentationOptions = [.banner, .list, .sound]
        if UserDefaults.standard.bool(forKey: "appBadgeEnabled") { options.insert(.badge) }
        return options
    }
}

struct ConnectionErrorView: View {
    @EnvironmentObject private var connection: CompanionConnection
    var body: some View {
        if let error = connection.error {
            HStack(alignment:.top) {
                Image(systemName:"exclamationmark.circle")
                Text(error).font(.caption).textSelection(.enabled)
                Spacer()
                Button { connection.error = nil } label: { Image(systemName:"xmark") }.accessibilityLabel("Dismiss error")
            }.padding().background(.regularMaterial)
        }
    }
}
struct ConnectionSettingsView: View {
    @AppStorage("shift") private var shift: Shift = .system
    @StateObject private var discovery = HostDiscovery()
    @Environment(\.scenePhase) private var scenePhase
    @EnvironmentObject private var connection: CompanionConnection
    @Environment(\.dismiss) private var dismiss
    @State private var endpoint = UserDefaults.standard.string(forKey:"endpoint") ?? ""
    @State private var code = ""
    @State private var legacyToken = ""
    @State private var useLegacyToken = false
    @State private var pairing = false
    @State private var pairingTask: Task<Void, Never>?
    @State private var error: String?
    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker("Appearance", selection: $shift) {
                        ForEach(Shift.allCases, id: \.self) { Text($0.rawValue) }
                    }
                    Link("Privacy policy", destination: URL(string: "https://forkyard.ai/ios/#privacy")!)
                }
                .listRowBackground(Yard.surface)
                Section {
                    ForEach(discovery.hosts) { host in
                        Button {
                            if endpoint != host.endpoint { code = ""; legacyToken = "" }
                            endpoint = host.endpoint
                        } label: {
                            HStack(spacing:12) {
                                Image(systemName:"desktopcomputer").font(.title2)
                                VStack(alignment:.leading,spacing:4) {
                                    Text(host.name).foregroundStyle(.primary)
                                    Text("Secure local connection").font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                if endpoint == host.endpoint { Image(systemName:"checkmark.circle.fill") }
                            }.padding(.vertical,4)
                        }.accessibilityIdentifier("nearby-host")
                    }
                    if discovery.hosts.isEmpty && discovery.scanning {
                        HStack { ProgressView(); Text("Looking for nearby computers…").foregroundStyle(.secondary) }
                    } else if discovery.hosts.isEmpty && discovery.error == nil {
                        Label("No computers found yet",systemImage:"desktopcomputer")
                            .foregroundStyle(.secondary)
                    }
                    if let error = discovery.error { Text(error).font(.subheadline).foregroundStyle(.secondary) }
                    Button("Scan again",systemImage:"arrow.clockwise") { discovery.retry() }
                } header: {
                    Text("Nearby computers")
                } footer: {
                    Text("On the same network, open Forkyard on your computer. In Settings → iPhone, enable Local discovery. Choose your computer above.")
                }
                .listRowBackground(Yard.surface)
                Section("Pair with this computer") {
                    if let host = discovery.hosts.first(where:{ $0.endpoint == endpoint }) {
                        Label(host.name,systemImage:"checkmark.shield")
                    }
                    if useLegacyToken {
                        SecureField("Legacy pairing token",text:$legacyToken).textInputAutocapitalization(.never).autocorrectionDisabled()
                    } else {
                        TextField("000000", text:$code)
                            .font(.system(.largeTitle,design:.monospaced)).tracking(6)
                            .keyboardType(.numberPad).textContentType(.oneTimeCode)
                            .autocorrectionDisabled().accessibilityLabel("Six-digit pairing code")
                            .accessibilityIdentifier("pairing-code")
                            .onChange(of:code) { _, value in
                                code = String(value.filter { $0.isASCII && $0.isNumber }.prefix(6))
                            }
                        Text("On your computer, choose Settings → iPhone → Pair iPhone. The code works once and expires in five minutes.")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
                .listRowBackground(Yard.surface)
                Section {
                    DisclosureGroup("Enter an address manually") {
                        TextField("wss://computer.tailnet.ts.net:8443/v1/companion", text:$endpoint)
                            .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                            .accessibilityIdentifier("manual-endpoint")
                        Toggle("Use a legacy or Tailscale Serve token",isOn:$useLegacyToken)
                    }
                }
                .listRowBackground(Yard.surface)
                if let error { Section { Text(error).foregroundStyle(.red) } }
                Section {
                    Button {
                        pairing = true; error = nil
                        let chosenEndpoint = endpoint
                        let chosenCode = code
                        let chosenLegacyToken = legacyToken
                        let legacy = useLegacyToken
                        pairingTask = Task {
                            defer { pairing = false; pairingTask = nil }
                            do {
                                let settings: ConnectionSettings
                                if legacy {
                                    settings = ConnectionSettings(endpoint:chosenEndpoint,token:chosenLegacyToken.trimmingCharacters(in:.whitespacesAndNewlines))
                                } else {
                                    settings = try await SixDigitPairing.pair(endpoint:chosenEndpoint,code:chosenCode)
                                }
                                try Task.checkCancellation()
                                try await connection.pair(settings)
                                Task { await connection.tick() }; dismiss()
                            } catch {
                                if !Task.isCancelled { self.error = error.localizedDescription }
                            }
                        }
                    } label: {
                        HStack { if pairing { ProgressView() }; Text(pairing ? "Pairing…" : "Connect") }
                            .frame(maxWidth: .infinity)
                    }.buttonStyle(PrimaryAction())
                        .disabled(pairing || endpoint.isEmpty || (useLegacyToken ? legacyToken.isEmpty : !SixDigitPairing.isValidCode(code)))
                        .accessibilityIdentifier("pair-computer")
                        .listRowInsets(EdgeInsets()).listRowBackground(Color.clear)
                }
                BadgeSettingsSection().listRowBackground(Yard.surface)
                PushSettingsSection().listRowBackground(Yard.surface)
                if connection.configured {
                    Section { Button("Forget this computer", role:.destructive) {
                        Task {
                            do { try await connection.forget(); dismiss() }
                            catch { self.error = error.localizedDescription }
                        }
                    } }
                }
            }.disabled(pairing).yardList()
                .navigationTitle("Settings").navigationBarTitleDisplayMode(.inline)
                .task(id:scenePhase) {
                    if scenePhase == .active { discovery.start() } else { discovery.stop(); pairingTask?.cancel() }
                }
                .onDisappear { discovery.stop(); pairingTask?.cancel(); pairingTask = nil }
                .toolbar { ToolbarItem(placement:.cancellationAction) { Button("Done") { dismiss() } } }
        }
        .preferredColorScheme(shift.scheme)
    }
}
