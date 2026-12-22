import SwiftUI

enum ChatMessageFormatting {
    private static let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)

    static func attributed(_ text: String) -> AttributedString {
        // Preserve the conversation's line breaks while rendering inline Markdown.
        var result = (try? AttributedString(markdown: text, options: .init(
            interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
        let plain = String(result.characters)
        for match in detector?.matches(in: plain, range: NSRange(plain.startIndex..., in: plain)) ?? [] {
            guard let url = match.url, let range = Range(match.range, in: plain),
                  let lower = AttributedString.Index(range.lowerBound, within: result),
                  let upper = AttributedString.Index(range.upperBound, within: result) else { continue }
            let attributedRange = lower..<upper
            // Preserve explicit destinations and leave URLs in code as code.
            guard result[attributedRange].runs.allSatisfy({
                $0.link == nil && !($0.inlinePresentationIntent?.contains(.code) ?? false)
            }) else { continue }
            result[attributedRange].link = url
        }
        // Underlines keep links recognizable inside both message colors.
        for run in result.runs where run.link != nil {
            result[run.range].underlineStyle = .single
        }
        return result
    }
}
