//! Lightweight zero-dependency code tokenizer for `SmoothMarkdown` code blocks.
//!
//! Produces ordered, non-overlapping semantic ranges suitable for synchronous
//! painting during streaming without blocking the UI thread.

use std::ops::Range;

use morino_ui_kit::style::{self, ColorRole};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TokenKind {
    Comment,
    String,
    Keyword,
    Number,
    TypeOrAttr,
}

impl TokenKind {
    pub(super) fn color(self) -> nsh_core::element::AdaptiveColor {
        match self {
            Self::Comment => style::color(ColorRole::Muted).into(),
            Self::String => style::color(ColorRole::Success).into(),
            Self::Keyword => style::color(ColorRole::Accent).into(),
            Self::Number => style::color(ColorRole::Warning).into(),
            Self::TypeOrAttr => style::color(ColorRole::Link).into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    CStyle,
    Hash,
    Sql,
    Markup,
    Json,
    Plain,
}

fn classify_lang(lang: Option<&str>) -> Lang {
    let Some(raw) = lang else {
        return Lang::Plain;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go" | "c" | "cc" | "cpp"
        | "cxx" | "h" | "hpp" | "swift" | "java" | "kt" | "kts" | "css" | "scss" | "less" => {
            Lang::CStyle
        }
        "py" | "python" | "sh" | "bash" | "zsh" | "fish" | "toml" | "yaml" | "yml" | "rb"
        | "ruby" | "r" => Lang::Hash,
        "sql" => Lang::Sql,
        "html" | "xml" | "svg" | "vue" | "svelte" => Lang::Markup,
        "json" | "jsonc" => Lang::Json,
        _ => Lang::Plain,
    }
}

fn is_keyword(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::CStyle => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "const"
                | "static"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "type"
                | "where"
                | "match"
                | "if"
                | "else"
                | "for"
                | "while"
                | "loop"
                | "break"
                | "continue"
                | "return"
                | "async"
                | "await"
                | "move"
                | "use"
                | "mod"
                | "crate"
                | "self"
                | "Self"
                | "super"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "var"
                | "function"
                | "class"
                | "interface"
                | "extends"
                | "implements"
                | "import"
                | "export"
                | "from"
                | "as"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "switch"
                | "case"
                | "default"
                | "func"
                | "package"
                | "defer"
                | "chan"
                | "select"
                | "void"
                | "public"
                | "private"
                | "protected"
                | "final"
                | "unsafe"
                | "extern"
        ),
        Lang::Hash => matches!(
            word,
            "def"
                | "class"
                | "import"
                | "from"
                | "as"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "break"
                | "continue"
                | "pass"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "with"
                | "yield"
                | "lambda"
                | "async"
                | "await"
                | "and"
                | "or"
                | "not"
                | "is"
                | "None"
                | "True"
                | "False"
                | "true"
                | "false"
                | "null"
                | "then"
                | "fi"
                | "do"
                | "done"
                | "esac"
                | "export"
                | "local"
                | "function"
                | "end"
        ),
        Lang::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "INDEX"
                | "DROP"
                | "ALTER"
                | "JOIN"
                | "LEFT"
                | "RIGHT"
                | "INNER"
                | "ON"
                | "GROUP"
                | "ORDER"
                | "BY"
                | "LIMIT"
                | "OFFSET"
                | "AS"
                | "AND"
                | "OR"
                | "NOT"
                | "NULL"
                | "TRUE"
                | "FALSE"
                | "DISTINCT"
                | "HAVING"
                | "UNION"
        ),
        Lang::Json => matches!(word, "true" | "false" | "null"),
        Lang::Markup | Lang::Plain => false,
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn scan_string(code: &str, start: usize, quote: u8) -> usize {
    let bytes = code.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i += code[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += code[i..].chars().next().map_or(1, char::len_utf8);
    }
    bytes.len()
}

fn scan_rust_char(code: &str, start: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let inner_start = start + 1;
    if inner_start >= bytes.len() {
        return None;
    }
    let b = bytes[inner_start];
    if b == b'\n' || b == b'\'' {
        return None;
    }
    if b == b'\\' {
        let mut i = inner_start + 1;
        let limit = (start + 12).min(bytes.len());
        while i < limit {
            if bytes[i] == b'\n' {
                return None;
            }
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            i += code[i..].chars().next().map_or(1, char::len_utf8);
        }
        return None;
    }
    let ch_len = code[inner_start..].chars().next()?.len_utf8();
    let after = inner_start + ch_len;
    (bytes.get(after) == Some(&b'\'')).then_some(after + 1)
}

fn is_rust_lang(lang: Option<&str>) -> bool {
    matches!(
        lang.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("rs" | "rust")
    )
}

fn push_span(out: &mut Vec<(Range<usize>, TokenKind)>, range: Range<usize>, kind: TokenKind) {
    if range.start >= range.end {
        return;
    }
    if let Some((last_range, last_kind)) = out.last_mut()
        && last_range.end == range.start
        && *last_kind == kind
    {
        last_range.end = range.end;
        return;
    }
    out.push((range, kind));
}

pub(super) fn tokenize(code: &str, language: Option<&str>) -> Vec<(Range<usize>, TokenKind)> {
    let lang = classify_lang(language);
    if lang == Lang::Plain || code.is_empty() {
        return Vec::new();
    }
    let is_rust = is_rust_lang(language);
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];

        // Comments.
        if (matches!(lang, Lang::CStyle | Lang::Json)
            && b == b'/'
            && bytes.get(i + 1) == Some(&b'/'))
            || (lang == Lang::Hash && b == b'#')
            || (lang == Lang::Sql && b == b'-' && bytes.get(i + 1) == Some(&b'-'))
        {
            let mut end = i + 1;
            while end < bytes.len() && bytes[end] != b'\n' {
                end += 1;
            }
            push_span(&mut out, i..end, TokenKind::Comment);
            i = end;
            continue;
        }
        if lang == Lang::CStyle && b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut end = i + 2;
            while end + 1 < bytes.len() && !(bytes[end] == b'*' && bytes[end + 1] == b'/') {
                end += 1;
            }
            end = (end + 2).min(bytes.len());
            push_span(&mut out, i..end, TokenKind::Comment);
            i = end;
            continue;
        }
        if lang == Lang::Markup && code[i..].starts_with("<!--") {
            let end = code[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |off| i + 4 + off + 3);
            push_span(&mut out, i..end, TokenKind::Comment);
            i = end;
            continue;
        }

        // Strings.
        if b == b'\'' && is_rust {
            if let Some(end) = scan_rust_char(code, i) {
                push_span(&mut out, i..end, TokenKind::String);
                i = end;
                continue;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' || (matches!(lang, Lang::CStyle | Lang::Hash) && b == b'`') {
            let end = scan_string(code, i, b);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            continue;
        }

        // Rust/Python attributes & decorators, markup tags.
        if (lang == Lang::CStyle && b == b'#' && bytes.get(i + 1) == Some(&b'['))
            || (lang == Lang::Hash && b == b'@')
        {
            let mut end = i + 1;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            if end > i + 1 {
                push_span(&mut out, i..end, TokenKind::TypeOrAttr);
                i = end;
                continue;
            }
        }
        if lang == Lang::Markup && b == b'<' {
            let mut end = i + 1;
            if bytes.get(end) == Some(&b'/') {
                end += 1;
            }
            let name_start = end;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'-') {
                end += 1;
            }
            if end > name_start {
                push_span(&mut out, name_start..end, TokenKind::Keyword);
                i = end;
                continue;
            }
        }

        // Numbers.
        if b.is_ascii_digit() {
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'.')
            {
                end += 1;
            }
            push_span(&mut out, i..end, TokenKind::Number);
            i = end;
            continue;
        }

        // Identifiers, keywords, and PascalCase types.
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < bytes.len() && is_ident_continue(bytes[end]) {
                end += 1;
            }
            let word = &code[i..end];
            if is_keyword(lang, word) {
                push_span(&mut out, i..end, TokenKind::Keyword);
            } else if matches!(lang, Lang::CStyle | Lang::Hash)
                && word.len() >= 2
                && bytes[i].is_ascii_uppercase()
            {
                push_span(&mut out, i..end, TokenKind::TypeOrAttr);
            }
            i = end;
            continue;
        }

        // Advance one UTF-8 scalar safely.
        let step = code[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_rust_marks_comments_keywords_types_strings_and_numbers() {
        let src = "// note\npub fn demo(x: String) -> usize { let s = \"hi\"; 42 }";
        let spans = tokenize(src, Some("rust"));
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "// note" && *k == TokenKind::Comment)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "pub" && *k == TokenKind::Keyword)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "fn" && *k == TokenKind::Keyword)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "String" && *k == TokenKind::TypeOrAttr)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "\"hi\"" && *k == TokenKind::String)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &src[r.clone()] == "42" && *k == TokenKind::Number)
        );
    }

    #[test]
    fn tokenize_handles_utf8_and_plain_text_without_panicking() {
        assert!(tokenize("你好世界", None).is_empty());
        let src = "let msg = \"你好🙂\"; // 注释";
        let spans = tokenize(src, Some("ts"));
        assert_eq!(spans.len(), 3);
    }

    #[test]
    fn tokenize_handles_escaped_utf8_and_rust_lifetimes() {
        let escaped = "let s = \"\\中文\";";
        let spans = tokenize(escaped, Some("rust"));
        assert!(
            spans
                .iter()
                .any(|(r, k)| &escaped[r.clone()] == "\"\\中文\"" && *k == TokenKind::String)
        );

        let lifetime = "fn f<'a>(s: &'a str) -> char { 'x' }";
        let spans = tokenize(lifetime, Some("rs"));
        assert!(
            spans
                .iter()
                .any(|(r, k)| &lifetime[r.clone()] == "fn" && *k == TokenKind::Keyword)
        );
        assert!(
            spans
                .iter()
                .any(|(r, k)| &lifetime[r.clone()] == "'x'" && *k == TokenKind::String)
        );
        assert!(
            !spans
                .iter()
                .any(|(r, k)| lifetime[r.clone()].starts_with("'a") && *k == TokenKind::String)
        );
    }
}
