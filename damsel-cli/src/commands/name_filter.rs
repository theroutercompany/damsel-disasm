//! The name filter shared by `functions`, `strings`, `search` and `symbols`:
//! a literal substring or an unanchored regular expression, compared with
//! case, without case, or with smart case. Case-insensitive matching goes
//! through the regex engine for literals too, so the literal and the regex
//! path fold case the same way (Unicode simple case folding).

use super::annotate_bulk::escape_error;
use super::common::CliRunError;
use crate::output::OutputFormat;
use regex::{Regex, RegexBuilder};

/// How a pattern compares case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaseMode {
    /// Exact comparison.
    Sensitive,
    /// Unicode case-insensitive comparison.
    Insensitive,
    /// Insensitive when the pattern has no upper-case letter, else exact.
    Smart,
    /// The historical `symbols --name` rule: ASCII case is ignored for a
    /// literal; a regex ignores case like `Insensitive`.
    AsciiInsensitive,
}

impl CaseMode {
    /// The mode chosen by `-i` / `-S`, or `default` without either flag.
    pub(crate) fn from_flags(ignore_case: bool, smart_case: bool, default: CaseMode) -> Self {
        if ignore_case {
            CaseMode::Insensitive
        } else if smart_case {
            CaseMode::Smart
        } else {
            default
        }
    }
}

#[derive(Debug)]
enum Matcher {
    /// Case-sensitive literal: plain `==`, `starts_with`, `contains`.
    Exact(String),
    /// ASCII-folded literal (lower-cased pattern).
    Ascii(String),
    /// Regex (also used for case-insensitive literals). `whole` and `start`
    /// are anchored forms of the same expression, built only for ranking.
    Regex {
        any: Regex,
        whole: Option<Regex>,
        start: Option<Regex>,
    },
}

/// A compiled name filter.
#[derive(Debug)]
pub(crate) struct NameMatcher {
    matcher: Matcher,
}

impl NameMatcher {
    /// A filter for `is_match` only.
    pub(crate) fn new(pattern: &str, regex: bool, case: CaseMode) -> Result<Self, CliRunError> {
        Self::build(pattern, regex, case, false)
    }

    /// A filter that also ranks (`search`).
    pub(crate) fn ranking(pattern: &str, regex: bool, case: CaseMode) -> Result<Self, CliRunError> {
        Self::build(pattern, regex, case, true)
    }

    fn build(pattern: &str, regex: bool, case: CaseMode, ranks: bool) -> Result<Self, CliRunError> {
        let insensitive = match case {
            CaseMode::Sensitive => false,
            CaseMode::Insensitive => true,
            CaseMode::Smart => !has_upper_case_letter(pattern, regex),
            CaseMode::AsciiInsensitive => {
                if !regex {
                    return Ok(Self {
                        matcher: Matcher::Ascii(pattern.to_ascii_lowercase()),
                    });
                }
                true
            }
        };
        if !regex && !insensitive {
            return Ok(Self {
                matcher: Matcher::Exact(pattern.to_string()),
            });
        }
        let source = if regex {
            pattern.to_string()
        } else {
            regex::escape(pattern)
        };
        let compile = |expression: &str| compile_regex(pattern, expression, insensitive);
        let any = compile(&source)?;
        // The anchored forms for ranking. A verbose-mode (`(?x)`) pattern
        // that ends in a comment swallows the closing parenthesis; a newline
        // ends the comment. Without an anchored form, a match ranks 2.
        let anchored = |prefix: &str, suffix: &str| {
            compile(&format!("{prefix}(?:{source}){suffix}"))
                .or_else(|_| compile(&format!("{prefix}(?:{source}\n){suffix}")))
                .ok()
        };
        let (whole, start) = if ranks {
            (anchored(r"\A", r"\z"), anchored(r"\A", ""))
        } else {
            (None, None)
        };
        Ok(Self {
            matcher: Matcher::Regex { any, whole, start },
        })
    }

    /// Whether `name` matches anywhere.
    pub(crate) fn is_match(&self, name: &str) -> bool {
        match &self.matcher {
            Matcher::Exact(pattern) => name.contains(pattern.as_str()),
            Matcher::Ascii(pattern) => name.to_ascii_lowercase().contains(pattern.as_str()),
            Matcher::Regex { any, .. } => any.is_match(name),
        }
    }

    /// 0 when the whole name matches, 1 when a match starts the name, 2 for
    /// any other match, `None` for no match. Built with `ranking`; a filter
    /// built with `new` ranks every match 2.
    pub(crate) fn rank(&self, name: &str) -> Option<u8> {
        match &self.matcher {
            Matcher::Exact(pattern) => {
                if name == pattern {
                    Some(0)
                } else if name.starts_with(pattern.as_str()) {
                    Some(1)
                } else if name.contains(pattern.as_str()) {
                    Some(2)
                } else {
                    None
                }
            }
            Matcher::Ascii(pattern) => {
                let name = name.to_ascii_lowercase();
                if name == *pattern {
                    Some(0)
                } else if name.starts_with(pattern.as_str()) {
                    Some(1)
                } else if name.contains(pattern.as_str()) {
                    Some(2)
                } else {
                    None
                }
            }
            Matcher::Regex { any, whole, start } => {
                if !any.is_match(name) {
                    None
                } else if whole.as_ref().is_some_and(|re| re.is_match(name)) {
                    Some(0)
                } else if start.as_ref().is_some_and(|re| re.is_match(name)) {
                    Some(1)
                } else {
                    Some(2)
                }
            }
        }
    }
}

/// The error of a bad pattern as `format` shows it. The text error holds
/// the pattern and goes to a terminal, so its control characters are
/// escaped; JSON carries the text as it is.
pub(crate) fn pattern_error(format: OutputFormat) -> impl FnOnce(CliRunError) -> CliRunError {
    move |error| match format {
        OutputFormat::Text => escape_error(error),
        OutputFormat::Json => error,
    }
}

/// The regex of a search: `expression` built with the default size limits.
/// `pattern` is what the error names.
pub(crate) fn compile_regex(
    pattern: &str,
    expression: &str,
    insensitive: bool,
) -> Result<Regex, CliRunError> {
    RegexBuilder::new(expression)
        .case_insensitive(insensitive)
        .build()
        .map_err(|error| CliRunError {
            code: "invalid_args",
            message: format!("invalid regular expression `{pattern}`"),
            details: Some(error.to_string()),
        })
}

/// Whether smart case sees an upper-case letter. In a regex only literal
/// characters count (also inside a class such as `[A-Z]`); escapes and
/// classes such as `\S`, `\W` or `\p{Lu}` do not. A pattern that does not
/// parse is looked at as text (compiling it reports the error).
fn has_upper_case_letter(pattern: &str, regex: bool) -> bool {
    use regex_syntax::ast::{self, Ast, Visitor};

    struct Upper(bool);
    impl Visitor for Upper {
        type Output = bool;
        type Err = std::convert::Infallible;
        fn finish(self) -> Result<bool, Self::Err> {
            Ok(self.0)
        }
        fn visit_pre(&mut self, ast: &Ast) -> Result<(), Self::Err> {
            if let Ast::Literal(literal) = ast {
                self.0 |= literal.c.is_uppercase();
            }
            Ok(())
        }
        fn visit_class_set_item_pre(&mut self, item: &ast::ClassSetItem) -> Result<(), Self::Err> {
            match item {
                ast::ClassSetItem::Literal(literal) => self.0 |= literal.c.is_uppercase(),
                ast::ClassSetItem::Range(range) => {
                    self.0 |= range.start.c.is_uppercase() || range.end.c.is_uppercase();
                }
                _ => {}
            }
            Ok(())
        }
    }

    if regex && let Ok(parsed) = ast::parse::Parser::new().parse(pattern) {
        let Ok(found) = ast::visit(&parsed, Upper(false));
        return found;
    }
    pattern.chars().any(char::is_uppercase)
}

/// Splits a comma list (`--kind a,b`). Pieces are trimmed and empty pieces
/// dropped; `--kind ""` gives an empty list, which matches nothing, as
/// before lists.
pub(crate) fn split_kind_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher(pattern: &str, regex: bool, case: CaseMode) -> NameMatcher {
        NameMatcher::ranking(pattern, regex, case).expect("valid pattern")
    }

    #[test]
    fn literal_sensitive_keeps_the_three_ranks() {
        let m = matcher("main", false, CaseMode::Sensitive);
        assert_eq!(m.rank("main"), Some(0));
        assert_eq!(m.rank("main_loop"), Some(1));
        assert_eq!(m.rank("_main"), Some(2));
        assert_eq!(m.rank("MAIN"), None);
        assert!(m.is_match("_main"));
        assert!(!m.is_match("_Main"));
    }

    #[test]
    fn literal_is_not_a_regex() {
        let m = matcher("a.b", false, CaseMode::Insensitive);
        assert!(m.is_match("xA.Bx"));
        assert!(!m.is_match("axb"));
    }

    #[test]
    fn regex_ranks_whole_start_other() {
        let m = matcher("_main|elp|_e", true, CaseMode::Sensitive);
        assert_eq!(m.rank("_main"), Some(0));
        assert_eq!(m.rank("_exported_sum"), Some(1));
        assert_eq!(m.rank("_helper"), Some(2));
        assert_eq!(m.rank("zzz"), None);
    }

    #[test]
    fn regex_alternation_is_grouped_inside_anchors() {
        // `\Aa|b\z` would rank `ab..` wrongly without the group.
        let m = matcher("a|b", true, CaseMode::Sensitive);
        assert_eq!(m.rank("ax"), Some(1));
        assert_eq!(m.rank("xb"), Some(2));
        assert_eq!(m.rank("b"), Some(0));
    }

    #[test]
    fn insensitive_is_unicode_aware_on_both_paths() {
        for regex in [false, true] {
            let m = matcher("été", regex, CaseMode::Insensitive);
            assert!(m.is_match("ÉTÉ"), "regex={regex}");
            assert_eq!(m.rank("Été"), Some(0), "regex={regex}");
            let m = matcher("straße", regex, CaseMode::Insensitive);
            assert!(m.is_match("STRAẞE"), "regex={regex}");
        }
    }

    #[test]
    fn smart_case_depends_on_upper_case_letters() {
        assert!(matcher("main", false, CaseMode::Smart).is_match("_MAIN"));
        assert!(!matcher("Main", false, CaseMode::Smart).is_match("_main"));
        assert!(matcher("Main", false, CaseMode::Smart).is_match("_Main"));
        assert!(matcher("^_ma", true, CaseMode::Smart).is_match("_MAIN"));
        assert!(matcher("é", false, CaseMode::Smart).is_match("É"));
        assert!(!matcher("É", false, CaseMode::Smart).is_match("é"));
    }

    #[test]
    fn ascii_insensitive_is_the_old_symbols_rule() {
        let m = matcher("MAIN", false, CaseMode::AsciiInsensitive);
        assert!(m.is_match("_main"));
        assert_eq!(m.rank("main"), Some(0));
        // Non-ASCII letters were compared exactly, and still are.
        assert!(!matcher("É", false, CaseMode::AsciiInsensitive).is_match("é"));
    }

    #[test]
    fn from_flags_prefers_explicit_flags() {
        assert_eq!(
            CaseMode::from_flags(false, false, CaseMode::AsciiInsensitive),
            CaseMode::AsciiInsensitive
        );
        assert_eq!(
            CaseMode::from_flags(true, false, CaseMode::Sensitive),
            CaseMode::Insensitive
        );
        assert_eq!(
            CaseMode::from_flags(false, true, CaseMode::Sensitive),
            CaseMode::Smart
        );
    }

    #[test]
    fn invalid_regex_is_invalid_args() {
        let error = NameMatcher::new("(", true, CaseMode::Sensitive).unwrap_err();
        assert_eq!(error.code, "invalid_args");
        assert!(error.message.contains('('));
        assert!(error.details.is_some());
    }

    #[test]
    fn kind_lists_split_and_trim() {
        assert_eq!(split_kind_list("call, data"), ["call", "data"]);
        assert_eq!(split_kind_list("call,"), ["call"]);
        assert_eq!(split_kind_list(" , ,call,,data"), ["call", "data"]);
        assert!(split_kind_list("").is_empty());
    }

    #[test]
    fn verbose_pattern_with_a_trailing_comment_ranks() {
        let m = matcher("(?x) _main # comment", true, CaseMode::Sensitive);
        assert_eq!(m.rank("_main"), Some(0));
        assert_eq!(m.rank("_main_loop"), Some(1));
        assert_eq!(m.rank("x_main"), Some(2));
    }

    #[test]
    fn smart_case_counts_literal_letters_only() {
        for (pattern, subject) in [
            (r"foo\S+", "FOOBAR"),
            (r"foo\W", "FOO-"),
            (r"foo\D", "FOOB"),
            (r"\Afoo\B", "FOOBAR"),
            (r"foo\P{Lu}", "FOO1"),
            (r"foo\p{Lu}*", "FOOBAR"),
        ] {
            assert!(
                matcher(pattern, true, CaseMode::Smart).is_match(subject),
                "{pattern}"
            );
        }
        // Literal upper-case letters, also inside a class, make it exact.
        assert!(!matcher(r"Foo\S+", true, CaseMode::Smart).is_match("fooBAR"));
        assert!(!matcher(r"[F]oo", true, CaseMode::Smart).is_match("foo"));
        assert!(!matcher(r"[A-Z]oo", true, CaseMode::Smart).is_match("aoo"));
        // Plain text: every character is literal.
        assert!(!matcher(r"foo\S", false, CaseMode::Smart).is_match(r"foo\s"));
    }
}
