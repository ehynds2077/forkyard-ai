import XCTest
@testable import ForkyardCompanion

final class ChatMessageFormattingTests: XCTestCase {
    func testNamedLinksRenderTheirLabelAndPreserveLineBreaks() {
        let text = ChatMessageFormatting.attributed("See [the documentation](https://example.com/docs?q=ios#links).\n\nNext paragraph.")
        XCTAssertEqual(String(text.characters), "See the documentation.\n\nNext paragraph.")
        XCTAssertEqual(text.runs.compactMap(\.link), [URL(string: "https://example.com/docs?q=ios#links")!])
        XCTAssertNotNil(text.runs.first(where: { $0.link != nil })?.underlineStyle)
    }

    func testPastedURLsHandleUnicodeAndTrailingPunctuation() {
        let text = ChatMessageFormatting.attributed("📱 Try https://example.com/docs?q=ios&mode=1.\nOr https://example.org/help")
        XCTAssertEqual(text.runs.compactMap(\.link).map(\.absoluteString),
                       ["https://example.com/docs?q=ios&mode=1", "https://example.org/help"])
    }

    func testExplicitDestinationWinsAndInlineCodeDoesNotBecomeALink() {
        let text = ChatMessageFormatting.attributed("[https://label.example](https://destination.example) and `https://code.example`")
        XCTAssertEqual(text.runs.compactMap(\.link).map(\.absoluteString), ["https://destination.example"])
    }

    func testPlainTextAndIncompleteMarkdownRemainReadable() {
        for input in ["", "Hello 👋\n\nA plain reply.", "An unfinished [link](", "a < b && c > d"] {
            XCTAssertEqual(String(ChatMessageFormatting.attributed(input).characters), input)
        }
    }
}
