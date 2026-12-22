import Foundation
import SwiftUI

struct DiscoveredHost: Identifiable, Equatable {
    let id: String
    let name: String
    let endpoint: String

    // Bonjour is untrusted metadata. Never accept an advertised URL, token,
    // certificate pin, arbitrary path, or nonlocal hostname.
    static func resolved(name: String, domain: String, hostname: String, port: Int, txt: [String:Data]) -> Self? {
        let host = hostname.lowercased().trimmingCharacters(in:CharacterSet(charactersIn:"."))
        let labels = host.split(separator:".",omittingEmptySubsequences:false)
        guard labels.count >= 2, labels.last == "local", host.utf8.count <= 253,
              labels.allSatisfy({ !$0.isEmpty && $0.utf8.count <= 63 && $0.first != "-" && $0.last != "-" && $0.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") } }),
              (1...65535).contains(port), domain.lowercased() == "local.",
              txt["v"] == Data("1".utf8), txt["tls"] == Data("1".utf8) else { return nil }
        var url = URLComponents()
        url.scheme = "wss"; url.host = host; url.port = port; url.path = "/v1/companion"
        guard let endpoint = url.string else { return nil }
        return Self(id:"\(name).\(domain)",name:name,endpoint:endpoint)
    }
}

@MainActor
// Browsing and resolving are started on the main run loop; Foundation delivers
// its legacy delegate callbacks there as well.
final class HostDiscovery: NSObject, ObservableObject, @preconcurrency NetServiceBrowserDelegate, @preconcurrency NetServiceDelegate {
    @Published private(set) var hosts: [DiscoveredHost] = []
    @Published private(set) var scanning = false
    @Published private(set) var error: String?
    private var browser: NetServiceBrowser?
    private var services: [String:NetService] = [:]
    private var scanTimeout: Task<Void, Never>?

    func start() {
        guard browser == nil else { return }
        error = nil; hosts = []; scanning = true
        let browser = NetServiceBrowser(); browser.delegate = self; self.browser = browser
        browser.searchForServices(ofType:"_forkyard._tcp.",inDomain:"local.")
        scanTimeout = Task { [weak self] in
            do { try await Task.sleep(for:.seconds(8)) } catch { return }
            // Keep browsing for late arrivals, but don't spin forever on an
            // empty network. Stop/retry cancels this task before a new scan.
            self?.scanning = false
        }
    }
    func stop() {
        scanTimeout?.cancel(); scanTimeout = nil
        browser?.delegate = nil; browser?.stop(); browser = nil
        for service in services.values { service.delegate = nil; service.stop() }
        services.removeAll(); hosts = []; scanning = false
    }
    func retry() { stop(); start() }
    private func key(_ service: NetService) -> String { "\(service.name).\(service.domain)" }
    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        guard browser === self.browser else { return }
        let id = key(service)
        guard services[id] == nil else { return }
        services[id] = service; service.delegate = self
        service.resolve(withTimeout:8)
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        guard browser === self.browser else { return }
        let id = key(service)
        services[id]?.delegate = nil; services[id]?.stop(); services.removeValue(forKey:id)
        hosts.removeAll { $0.id == id }
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errorDict: [String:NSNumber]) {
        guard browser === self.browser else { return }
        stop()
        error = "Local discovery is unavailable. Allow Local Network access for Forkyard in Settings, then scan again."
    }
    func netServiceDidResolveAddress(_ sender: NetService) {
        guard services[key(sender)] === sender, let hostname = sender.hostName,
              let host = DiscoveredHost.resolved(name:sender.name,domain:sender.domain,hostname:hostname,port:sender.port,
                                                txt:sender.txtRecordData().map(NetService.dictionary(fromTXTRecord:)) ?? [:]) else { return }
        hosts.removeAll { $0.id == host.id }; hosts.append(host)
        hosts.sort { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        scanTimeout?.cancel(); scanTimeout = nil; scanning = false; error = nil
    }
    func netService(_ sender: NetService, didNotResolve errorDict: [String:NSNumber]) {
        guard services[key(sender)] === sender else { return }
        hosts.removeAll { $0.id == key(sender) }
        services.removeValue(forKey:key(sender)); sender.delegate = nil; sender.stop()
        error = "A nearby computer did not respond. Check that Forkyard is open, then scan again."
    }
}
