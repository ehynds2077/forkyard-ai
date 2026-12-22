import Foundation
import CryptoKit
import Security

// This session carries PAKE messages only. Its temporary trust exception cannot
// send credentials or session actions. The observed TLS certificate is bound into
// SPAKE2; a substituted certificate prevents both key confirmation and decryption.
private final class PairingBootstrapDelegate: NSObject, URLSessionDelegate, URLSessionTaskDelegate {
    private let host: String
    private let lock = NSLock()
    private var fingerprint: Data?
    init(host: String) { self.host = host.lowercased() }
    var observedFingerprint: Data? { lock.lock(); defer { lock.unlock() }; return fingerprint }
    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              challenge.protectionSpace.host.lowercased() == host,
              let trust = challenge.protectionSpace.serverTrust,
              let certificates = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let certificate = certificates.first else {
            completionHandler(.cancelAuthenticationChallenge, nil); return
        }
        let digest = Data(SHA256.hash(data: SecCertificateCopyData(certificate) as Data))
        lock.lock()
        let matches = fingerprint == nil || fingerprint == digest
        if matches { fingerprint = digest }
        lock.unlock()
        completionHandler(matches ? .useCredential : .cancelAuthenticationChallenge, matches ? URLCredential(trust:trust) : nil)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) { completionHandler(nil) }
}

enum SixDigitPairing {
    static let context = Data("forkyard-pairing-v1".utf8)
    static func isValidCode(_ code: String) -> Bool { code.utf8.count == 6 && code.utf8.allSatisfy { (48...57).contains($0) } }
    static func pairingURL(_ endpoint: String) throws -> URL {
        guard var parts = URLComponents(string:endpoint.trimmingCharacters(in:.whitespacesAndNewlines)),
              parts.scheme == "wss", let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil, parts.query == nil, parts.fragment == nil,
              parts.path == "/v1/companion" else {
            throw CompanionError(message:"Choose a nearby computer or enter its secure wss:// address ending in /v1/companion.")
        }
        parts.path = "/v1/pair"
        guard let url = parts.url else { throw CompanionError(message:"Invalid computer address.") }
        return url
    }
    static func pair(endpoint: String, code: String) async throws -> ConnectionSettings {
        guard isValidCode(code), let number = UInt32(code) else { throw CompanionError(message:"Enter the six-digit code shown on your computer.") }
        let url = try pairingURL(endpoint)
        let delegate = PairingBootstrapDelegate(host:url.host!)
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false; config.urlCache = nil; config.urlCredentialStorage = nil
        config.timeoutIntervalForRequest = 15; config.timeoutIntervalForResource = 20
        let transport = URLSession(configuration:config, delegate:delegate, delegateQueue:nil)
        let socket = transport.webSocketTask(with:url)
        socket.maximumMessageSize = 4096
        defer { socket.cancel(with:.normalClosure,reason:nil); transport.invalidateAndCancel() }
        return try await withTaskCancellationHandler {
            try Task.checkCancellation()
            socket.resume()
            let greeting = try await receive(socket)
            guard greeting["pairing"] == .number(1), let pin = delegate.observedFingerprint, pin.count == 32 else {
                throw CompanionError(message:"Update Forkyard on your computer to use six-digit pairing.")
            }
            var pinBytes = ForkyardPairingBytes32()
            _ = withUnsafeMutableBytes(of:&pinBytes.bytes) { pin.copyBytes(to:$0) }
            var start = forkyard_pairing_start(number, pinBytes)
            guard start.handle != 0 else { throw CompanionError(message:"Could not start pairing. Try again.") }
            defer { forkyard_pairing_cancel(start.handle) }
            let message = withUnsafeBytes(of:&start.message.bytes) { Data($0) }
            try await send(socket, ["version":.number(1), "message":.string(message.hex)])
            let response = try await receive(socket)
            guard response["version"] == .number(1), let encoded = response["message"].string,
                  let serverMessage = Data(pairingHex:encoded), serverMessage.count == 33 else {
                throw CompanionError(message:"Invalid pairing response.")
            }
            var serverBytes = ForkyardPairingBytes33()
            _ = withUnsafeMutableBytes(of:&serverBytes.bytes) { serverMessage.copyBytes(to:$0) }
            var finished = forkyard_pairing_finish(start.handle, serverBytes)
            guard finished.success == 1 else { throw CompanionError(message:"Pairing failed. Check the code and try again.") }
            let key = withUnsafeBytes(of:&finished.key.bytes) { SymmetricKey(data:Data($0)) }
            _ = withUnsafeMutableBytes(of:&finished.key.bytes) { $0.initializeMemory(as:UInt8.self,repeating:0) }
            let proof = HMAC<SHA256>.authenticationCode(for:context, using:derive(key, label:"client-proof"))
            try await send(socket, ["proof":.string(Data(proof).hex)])
            let result = try await receive(socket)
            guard let value = result["credentials"].string, let encrypted = Data(pairingHex:value) else {
                throw CompanionError(message:"Could not finish pairing.")
            }
            let credential: Data
            do {
                credential = try AES.GCM.open(AES.GCM.SealedBox(combined:encrypted), using:derive(key,label:"credentials"), authenticating:context)
            } catch { throw CompanionError(message:"Could not verify this computer. Generate a new code and try again.") }
            let saved = String(decoding:credential,as:UTF8.self)
            let identity = try PairingIdentity.parse(saved)
            guard identity.certificateSHA256 == pin.hex else { throw CompanionError(message:"This computer's identity changed during pairing.") }
            try Task.checkCancellation()
            let settings = ConnectionSettings(endpoint:endpoint,token:saved)
            _ = try settings.validatedURL()
            return settings
        } onCancel: { transport.invalidateAndCancel() }
    }
    static func derive(_ key: SymmetricKey, label: String) -> SymmetricKey {
        HKDF<SHA256>.deriveKey(inputKeyMaterial:key,salt:context,info:Data(label.utf8),outputByteCount:32)
    }
    private static func send(_ socket: URLSessionWebSocketTask, _ value: [String:JSONValue]) async throws {
        let data = try JSONEncoder().encode(value)
        try await socket.send(.string(String(decoding:data,as:UTF8.self)))
    }
    private static func receive(_ socket: URLSessionWebSocketTask) async throws -> JSONValue {
        guard case .string(let text) = try await socket.receive() else { throw CompanionError(message:"Invalid pairing response.") }
        let value = try JSONDecoder().decode(JSONValue.self,from:Data(text.utf8))
        if let error = value["error"].string { throw CompanionError(message:error) }
        return value
    }
}

extension Data {
    var hex: String { map { String(format:"%02x",$0) }.joined() }
    init?(pairingHex: String) {
        let bytes = Array(pairingHex.utf8)
        guard bytes.count.isMultiple(of:2), bytes.count <= 4096 else { return nil }
        var decoded = [UInt8](); decoded.reserveCapacity(bytes.count / 2)
        func nibble(_ b: UInt8) -> UInt8? {
            switch b { case 48...57: return b - 48; case 97...102: return b - 87; case 65...70: return b - 55; default: return nil }
        }
        for index in stride(from:0,to:bytes.count,by:2) {
            guard let high = nibble(bytes[index]), let low = nibble(bytes[index+1]) else { return nil }
            decoded.append(high * 16 + low)
        }
        self.init(decoded)
    }
}
