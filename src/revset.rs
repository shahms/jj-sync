//! Building revset and string-pattern text.

/// A jj string literal, quoted and escaped.
///
/// jj parses bookmark names on its command line as revset symbols, so names
/// go there as literals.
pub fn literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A string pattern matching exactly `name`.
pub fn exact(name: &str) -> String {
    format!("exact:{}", literal(name))
}

/// The union of `terms`, valid even when there are none.
pub fn union<I>(terms: I) -> String
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let mut out = String::new();
    for term in terms {
        out.push_str(term.as_ref());
        out.push('|');
    }
    out.push_str("none()");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_escapes_quotes_and_backslashes() {
        assert_eq!(literal("main"), r#""main""#);
        assert_eq!(literal(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(literal("a\tb\nc"), r#""a\tb\nc""#);
    }

    #[test]
    fn exact_pattern() {
        assert_eq!(exact("feature/x"), r#"exact:"feature/x""#);
        assert_eq!(exact(r#"we"ird"#), r#"exact:"we\"ird""#);
    }

    #[test]
    fn union_of_terms() {
        assert_eq!(union(Vec::<String>::new()), "none()");
        assert_eq!(union(["abc", "def"]), "abc|def|none()");
    }
}
