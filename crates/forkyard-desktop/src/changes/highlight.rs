//! A small lexer that colours diff lines by file type.
//!
//! A patch shows parts of a file, so nothing here needs the whole file: each
//! line is read on its own, and only an open block comment or multi-line string
//! carries over to the next line of the same hunk.
use eframe::egui::Color32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Token {
    Comment,
    String,
    Number,
    Keyword,
    Function,
    Type,
    Key,
}

impl Token {
    /// Its ink, on the night's dark ground or the day's light one.
    pub fn color(self) -> Color32 {
        let (night, day) = match self {
            Self::Comment => ([139, 148, 158], [110, 119, 129]),
            Self::String => ([165, 214, 255], [10, 48, 105]),
            Self::Number => ([121, 192, 255], [5, 80, 174]),
            Self::Keyword => ([255, 123, 114], [207, 34, 46]),
            Self::Function => ([210, 168, 255], [130, 80, 223]),
            Self::Type => ([255, 166, 87], [149, 56, 0]),
            Self::Key => ([126, 231, 135], [17, 99, 41]),
        };
        let [r, g, b] = match crate::shared::theme::shift() {
            crate::shared::theme::Shift::Night => night,
            crate::shared::theme::Shift::Day => day,
        };
        Color32::from_rgb(r, g, b)
    }
}

/// A coloured byte range of one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub start: u32,
    pub end: u32,
    pub token: Token,
}

/// What a line left open for the next one: the text that closes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct State(Option<(&'static str, Token)>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Statements with keywords, strings and comments.
    Code,
    /// `key: value` or `key = value` lines.
    Keys(u8),
    Json,
    Markup,
    Markdown,
}

pub(super) struct Language {
    shape: Shape,
    line_comments: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static [u8],
    triple_quotes: bool,
    /// A lone `'` starts a lifetime or a label, not a string.
    lifetimes: bool,
    keywords: &'static [&'static str],
    ignore_case: bool,
    /// Names starting with a capital are types.
    capital_types: bool,
}

const PLAIN: Language = Language {
    shape: Shape::Code,
    line_comments: &[],
    block: None,
    quotes: b"\"'",
    triple_quotes: false,
    lifetimes: false,
    keywords: &[],
    ignore_case: false,
    capital_types: false,
};

const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));

const RUST: Language = Language {
    line_comments: &["//"],
    block: C_BLOCK,
    quotes: b"\"",
    lifetimes: true,
    capital_types: true,
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
        "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "type",
        "unsafe", "use", "where", "while", "true", "false",
    ],
    ..PLAIN
};

const SCRIPT: Language = Language {
    line_comments: &["//"],
    block: C_BLOCK,
    quotes: b"\"'`",
    capital_types: true,
    keywords: &[
        "abstract",
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "declare",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "finally",
        "for",
        "from",
        "function",
        "get",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "is",
        "keyof",
        "let",
        "namespace",
        "new",
        "of",
        "private",
        "protected",
        "public",
        "readonly",
        "return",
        "set",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "try",
        "type",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "true",
        "false",
        "null",
        "undefined",
    ],
    ..PLAIN
};

const PYTHON: Language = Language {
    line_comments: &["#"],
    triple_quotes: true,
    capital_types: true,
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is",
        "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
        "yield", "True", "False", "None", "self", "match", "case",
    ],
    ..PLAIN
};

const GO: Language = Language {
    line_comments: &["//"],
    block: C_BLOCK,
    quotes: b"\"'`",
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
        "true",
        "false",
        "nil",
    ],
    ..PLAIN
};

/// C, C++, C#, Java, Kotlin, Swift and their relatives share most of these.
const C_LIKE: Language = Language {
    line_comments: &["//"],
    block: C_BLOCK,
    capital_types: true,
    keywords: &[
        "abstract",
        "as",
        "async",
        "auto",
        "await",
        "bool",
        "break",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "constexpr",
        "continue",
        "default",
        "defer",
        "delete",
        "do",
        "double",
        "else",
        "enum",
        "explicit",
        "extends",
        "extension",
        "extern",
        "final",
        "finally",
        "float",
        "for",
        "func",
        "fun",
        "guard",
        "if",
        "implements",
        "import",
        "in",
        "init",
        "inline",
        "int",
        "interface",
        "internal",
        "is",
        "let",
        "long",
        "namespace",
        "new",
        "nil",
        "null",
        "nullptr",
        "object",
        "operator",
        "override",
        "package",
        "private",
        "protected",
        "protocol",
        "public",
        "return",
        "self",
        "short",
        "signed",
        "sizeof",
        "static",
        "struct",
        "super",
        "switch",
        "template",
        "this",
        "throw",
        "throws",
        "try",
        "typedef",
        "typename",
        "union",
        "unsigned",
        "using",
        "val",
        "var",
        "virtual",
        "void",
        "volatile",
        "when",
        "where",
        "while",
        "true",
        "false",
    ],
    ..PLAIN
};

const SHELL: Language = Language {
    line_comments: &["#"],
    keywords: &[
        "case", "do", "done", "elif", "else", "esac", "exit", "export", "fi", "for", "function",
        "if", "in", "local", "readonly", "return", "set", "shift", "source", "then", "unset",
        "until", "while",
    ],
    ..PLAIN
};

const RUBY: Language = Language {
    line_comments: &["#"],
    capital_types: true,
    keywords: &[
        "alias", "and", "begin", "break", "case", "class", "def", "do", "else", "elsif", "end",
        "ensure", "false", "for", "if", "in", "module", "next", "nil", "not", "or", "redo",
        "require", "rescue", "retry", "return", "self", "super", "then", "true", "unless", "until",
        "when", "while", "yield",
    ],
    ..PLAIN
};

const SQL: Language = Language {
    line_comments: &["--"],
    block: C_BLOCK,
    quotes: b"'",
    ignore_case: true,
    keywords: &[
        "add",
        "alter",
        "and",
        "as",
        "asc",
        "begin",
        "by",
        "case",
        "check",
        "column",
        "commit",
        "constraint",
        "create",
        "default",
        "delete",
        "desc",
        "distinct",
        "drop",
        "else",
        "end",
        "exists",
        "foreign",
        "from",
        "group",
        "having",
        "if",
        "in",
        "index",
        "inner",
        "insert",
        "into",
        "is",
        "join",
        "key",
        "left",
        "like",
        "limit",
        "not",
        "null",
        "on",
        "or",
        "order",
        "outer",
        "primary",
        "references",
        "right",
        "select",
        "set",
        "table",
        "then",
        "union",
        "unique",
        "update",
        "values",
        "view",
        "when",
        "where",
        "with",
    ],
    ..PLAIN
};

const CSS: Language = Language {
    shape: Shape::Keys(b':'),
    block: C_BLOCK,
    ..PLAIN
};

const YAML: Language = Language {
    shape: Shape::Keys(b':'),
    line_comments: &["#"],
    keywords: &["true", "false", "null", "yes", "no"],
    ..PLAIN
};

const TOML: Language = Language {
    shape: Shape::Keys(b'='),
    line_comments: &["#"],
    triple_quotes: true,
    keywords: &["true", "false"],
    ..PLAIN
};

const JSON: Language = Language {
    shape: Shape::Json,
    line_comments: &["//"],
    block: C_BLOCK,
    quotes: b"\"",
    keywords: &["true", "false", "null"],
    ..PLAIN
};

const MARKUP: Language = Language {
    shape: Shape::Markup,
    block: Some(("<!--", "-->")),
    // An apostrophe in the page's text is not a string.
    quotes: b"\"",
    ..PLAIN
};

const MARKDOWN: Language = Language {
    shape: Shape::Markdown,
    quotes: b"`",
    ..PLAIN
};

impl Language {
    /// The language of a repository path, when it is one that is coloured.
    pub fn of(path: &str) -> Option<&'static Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
        Some(match extension.to_ascii_lowercase().as_str() {
            "rs" => &RUST,
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => &SCRIPT,
            "py" | "pyi" => &PYTHON,
            "go" => &GO,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "cs" | "java" | "kt"
            | "kts" | "swift" | "scala" | "dart" | "zig" | "glsl" | "wgsl" | "proto" => &C_LIKE,
            "sh" | "bash" | "zsh" | "fish" | "ps1" => &SHELL,
            "rb" | "rake" | "gemspec" => &RUBY,
            "sql" => &SQL,
            "css" | "scss" | "less" => &CSS,
            "yml" | "yaml" => &YAML,
            "lock" if name == "yarn.lock" => &YAML,
            "toml" | "ini" | "cfg" | "conf" | "properties" | "env" | "lock" => &TOML,
            "json" | "jsonc" | "json5" => &JSON,
            "html" | "htm" | "xml" | "svg" | "vue" | "svelte" | "plist" | "storyboard" => &MARKUP,
            "md" | "mdx" | "markdown" => &MARKDOWN,
            _ => match name {
                "Dockerfile" | "Makefile" | "Justfile" | "Gemfile" | "Rakefile" => &SHELL,
                _ if name.starts_with('.') && !name[1..].contains('.') => &SHELL,
                _ => return None,
            },
        })
    }

    /// Appends the coloured ranges of `text`, which is one line without its newline.
    pub fn line(&self, text: &str, state: &mut State, out: &mut Vec<Span>) {
        let bytes = text.as_bytes();
        let mut push = |start: usize, end: usize, token| {
            if start < end {
                out.push(Span {
                    start: start as u32,
                    end: end as u32,
                    token,
                });
            }
        };
        let mut i = 0;
        if let Some((close, token)) = state.0 {
            match text.find(close) {
                Some(at) => {
                    i = at + close.len();
                    push(0, i, token);
                    state.0 = None;
                }
                None => return push(0, bytes.len(), token),
            }
        }
        if self.shape == Shape::Markdown {
            let trimmed = text.trim_start();
            if trimmed.starts_with('#') {
                return push(0, bytes.len(), Token::Number);
            }
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                return push(0, bytes.len(), Token::Comment);
            }
        }
        if let Shape::Keys(separator) = self.shape
            && i == 0
            && let Some(key) = key_range(bytes, separator)
        {
            push(key.0, key.1, Token::Key);
            i = key.1;
        }
        while i < bytes.len() {
            let rest = &text[i..];
            let byte = bytes[i];
            if self.line_comments.iter().any(|c| rest.starts_with(c)) {
                // A URL's `//` and a shell `$#` are not comments.
                let glued = i > 0 && matches!(bytes[i - 1], b':' | b'$' | b'\\' | b'{' | b'&');
                if !glued {
                    return push(i, bytes.len(), Token::Comment);
                }
            }
            if let Some((open, close)) = self.block
                && rest.starts_with(open)
            {
                i = until(text, i, open.len(), close, Token::Comment, state, &mut push);
                continue;
            }
            if self.triple_quotes
                && let Some(quote) = ["\"\"\"", "'''"].into_iter().find(|q| rest.starts_with(q))
            {
                i = until(text, i, 3, quote, Token::String, state, &mut push);
                continue;
            }
            if self.quotes.contains(&byte) {
                let end = string_end(bytes, i);
                let key = self.shape == Shape::Json
                    && bytes[end..].iter().find(|b| **b != b' ') == Some(&b':');
                push(i, end, if key { Token::Key } else { Token::String });
                i = end;
                continue;
            }
            if self.lifetimes && byte == b'\'' {
                // 'a' and '\n' are characters; 'a alone is a lifetime.
                let inner = if bytes.get(i + 1) == Some(&b'\\') {
                    rest[1..].find('\'').filter(|at| *at <= 8)
                } else {
                    rest[1..].chars().next().map(char::len_utf8)
                };
                if let Some(inner) = inner
                    && bytes.get(i + 1 + inner) == Some(&b'\'')
                {
                    push(i, i + inner + 2, Token::String);
                    i += inner + 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if self.shape == Shape::Markup && byte == b'<' {
                let start = i + 1 + usize::from(bytes.get(i + 1) == Some(&b'/'));
                let end = (start..bytes.len())
                    .find(|j| !is_word(bytes[*j]) && !matches!(bytes[*j], b'-' | b':' | b'.'))
                    .unwrap_or(bytes.len());
                push(start, end, Token::Key);
                i = end.max(i + 1);
                continue;
            }
            let prose = matches!(self.shape, Shape::Markup | Shape::Markdown);
            if byte.is_ascii_digit() {
                let end = (i..bytes.len())
                    .find(|j| {
                        !bytes[*j].is_ascii_alphanumeric() && !matches!(bytes[*j], b'.' | b'_')
                    })
                    .unwrap_or(bytes.len());
                if !prose {
                    push(i, end, Token::Number);
                }
                i = end;
                continue;
            }
            if is_word(byte) {
                let mut end = (i..bytes.len())
                    .find(|j| !is_word(bytes[*j]))
                    .unwrap_or(bytes.len());
                let word = &text[i..end];
                let quoted = bytes.get(end).is_some_and(|b| self.quotes.contains(b));
                if quoted && word.len() <= 2 && word.bytes().all(|b| b"rbfuRBFU".contains(&b)) {
                    // A prefix such as r"…" or f'…' belongs to its string.
                    i = end;
                    continue;
                }
                let keyword = self.keywords.iter().any(|k| {
                    if self.ignore_case {
                        k.eq_ignore_ascii_case(word)
                    } else {
                        *k == word
                    }
                });
                let called = bytes.get(end) == Some(&b'(') || text[end..].starts_with("!(");
                let code = self.shape == Shape::Code;
                if keyword {
                    push(i, end, Token::Keyword);
                } else if code && called {
                    push(i, end, Token::Function);
                } else if code && word.len() > 1 && is_constant(word) {
                    push(i, end, Token::Number);
                } else if self.capital_types && byte.is_ascii_uppercase() {
                    push(i, end, Token::Type);
                }
                // The apostrophe of "don't" does not open a string.
                if bytes.get(end) == Some(&b'\'') {
                    end += 1;
                }
                i = end;
                continue;
            }
            i += 1;
        }
    }
}

/// Colours from `start` to the closing text, or leaves the line open.
fn until(
    text: &str,
    start: usize,
    open: usize,
    close: &'static str,
    token: Token,
    state: &mut State,
    push: &mut impl FnMut(usize, usize, Token),
) -> usize {
    let end = match text[start + open..].find(close) {
        Some(at) => start + open + at + close.len(),
        None => {
            state.0 = Some((close, token));
            text.len()
        }
    };
    push(start, end, token);
    end
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn is_constant(word: &str) -> bool {
    word.bytes().any(|b| b.is_ascii_uppercase())
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// The end of the string that opens at `start`, or the end of the line.
fn string_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b if b == quote => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The key of a `key: value` line, after its indentation and any list dash.
fn key_range(bytes: &[u8], separator: u8) -> Option<(usize, usize)> {
    let mut start = bytes.iter().position(|b| *b != b' ')?;
    if bytes[start] == b'-' && bytes.get(start + 1) == Some(&b' ') {
        start += 2;
    }
    let end = (start..bytes.len())
        .find(|i| !is_word(bytes[*i]) && !matches!(bytes[*i], b'-' | b'.' | b'"'))?;
    let after = bytes[end..].iter().position(|b| *b != b' ')? + end;
    let valued = separator != b':' || matches!(bytes.get(after + 1), None | Some(b' '));
    (end > start && bytes[after] == separator && valued).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(path: &str, lines: &[&str]) -> Vec<Vec<(String, Token)>> {
        let language = Language::of(path).unwrap();
        let mut state = State::default();
        lines
            .iter()
            .map(|line| {
                let mut spans = Vec::new();
                language.line(line, &mut state, &mut spans);
                spans
                    .iter()
                    .map(|s| (line[s.start as usize..s.end as usize].to_owned(), s.token))
                    .collect()
            })
            .collect()
    }

    fn pair(text: &str, token: Token) -> (String, Token) {
        (text.to_owned(), token)
    }

    #[test]
    fn rust_lines_separate_keywords_calls_types_strings_and_comments() {
        let lines = tokens(
            "src/lib.rs",
            &[
                "pub fn open<'a>(path: &'a Path) -> Result<u8> { // héllo",
                "    let c = '\\n'; read(\"a\\\"b\", MAX_LEN, 42)",
            ],
        );
        assert_eq!(
            lines[0],
            [
                pair("pub", Token::Keyword),
                pair("fn", Token::Keyword),
                pair("Path", Token::Type),
                pair("Result", Token::Type),
                pair("// héllo", Token::Comment),
            ]
        );
        assert_eq!(
            lines[1],
            [
                pair("let", Token::Keyword),
                pair("'\\n'", Token::String),
                pair("read", Token::Function),
                pair("\"a\\\"b\"", Token::String),
                pair("MAX_LEN", Token::Number),
                pair("42", Token::Number),
            ]
        );
    }

    #[test]
    fn an_open_comment_or_string_continues_on_the_next_line() {
        let lines = tokens("a.ts", &["const a = 1 /* start", "still */ return x"]);
        assert_eq!(lines[0].last().unwrap(), &pair("/* start", Token::Comment));
        assert_eq!(
            lines[1],
            [
                pair("still */", Token::Comment),
                pair("return", Token::Keyword)
            ]
        );
        let lines = tokens("a.py", &["x = \"\"\"doc", "more", "end\"\"\" # done"]);
        assert_eq!(lines[1], [pair("more", Token::String)]);
        assert_eq!(
            lines[2],
            [
                pair("end\"\"\"", Token::String),
                pair("# done", Token::Comment)
            ]
        );
    }

    #[test]
    fn data_files_colour_their_keys() {
        let lines = tokens(
            "a.json",
            &["  \"name\": \"forkyard\", \"n\": 3, \"ok\": true"],
        );
        assert_eq!(
            lines[0],
            [
                pair("\"name\"", Token::Key),
                pair("\"forkyard\"", Token::String),
                pair("\"n\"", Token::Key),
                pair("3", Token::Number),
                pair("\"ok\"", Token::Key),
                pair("true", Token::Keyword),
            ]
        );
        let lines = tokens(
            "ci.yml",
            &["  - run: cargo test # all", "url: https://example.com"],
        );
        assert_eq!(
            lines[0],
            [pair("run", Token::Key), pair("# all", Token::Comment)]
        );
        assert_eq!(lines[1], [pair("url", Token::Key)]);
        let lines = tokens("Cargo.toml", &["version = \"1.0\""]);
        assert_eq!(
            lines[0],
            [pair("version", Token::Key), pair("\"1.0\"", Token::String)]
        );
    }

    #[test]
    fn unknown_files_are_left_plain() {
        assert!(Language::of("notes.txt").is_none());
        assert!(Language::of("LICENSE").is_none());
        assert!(Language::of("crates/a/b.RS").is_some());
    }
}
