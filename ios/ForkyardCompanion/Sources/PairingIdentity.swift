import Foundation
import CryptoKit
import Security

struct PairingIdentity {
    let token: String
    let certificateSHA256: String?
    static func parse(_ value: String) throws -> Self {
        let value = value.trimmingCharacters(in:.whitespacesAndNewlines)
        let parts = value.split(separator:":",omittingEmptySubsequences:false)
        if parts.count == 1, isDigest(value) { return Self(token:value,certificateSHA256:nil) }
        guard parts.count == 3, parts[0] == "forkyard1", isDigest(String(parts[1])), isDigest(String(parts[2])) else {
            throw CompanionError(message:"Invalid saved or legacy credential. For a six-digit code, use the standard pairing field.")
        }
        return Self(token:String(parts[1]),certificateSHA256:String(parts[2]).lowercased())
    }
    private static func isDigest(_ value: String) -> Bool {
        value.count == 64 && value.allSatisfy { $0.isASCII && $0.isHexDigit }
    }
    func matches(certificate: Data) -> Bool {
        guard let certificateSHA256 else { return false }
        let digest = SHA256.hash(data:certificate).map { String(format:"%02x",$0) }.joined()
        return digest == certificateSHA256
    }
}

final class CompanionTransportDelegate: NSObject, URLSessionDelegate, URLSessionTaskDelegate {
    private let identity: PairingIdentity
    private let host: String
    init(identity: PairingIdentity, host: String) { self.identity = identity; self.host = host.lowercased() }
    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard identity.certificateSHA256 != nil else { completionHandler(.performDefaultHandling,nil); return }
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              challenge.protectionSpace.host.lowercased() == host,
              let trust = challenge.protectionSpace.serverTrust,
              let certificates = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let certificate = certificates.first,
              identity.matches(certificate:SecCertificateCopyData(certificate) as Data) else {
            completionHandler(.cancelAuthenticationChallenge,nil); return
        }
        // The exact leaf pin established by PAKE (or copied out of band) is the trust anchor.
        // Discovery metadata alone can never cause a trust exception.
        completionHandler(.useCredential,URLCredential(trust:trust))
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) { completionHandler(nil) }
}
