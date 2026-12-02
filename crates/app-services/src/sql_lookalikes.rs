const LOOKALIKES: [(char, &str, &str); 14] = [
    ('\u{2018}', "a curly single quote", "'"),
    ('\u{2019}', "a curly single quote", "'"),
    ('\u{201C}', "a curly double quote", "\""),
    ('\u{201D}', "a curly double quote", "\""),
    ('\u{00A0}', "a non-breaking space", "a plain space"),
    ('\u{2013}', "an en dash", "-"),
    ('\u{2014}', "an em dash", "-"),
    ('\u{2212}', "a minus sign", "-"),
    ('\u{200B}', "a zero-width space", "nothing"),
    ('\u{200C}', "a zero-width non-joiner", "nothing"),
    ('\u{FEFF}', "a byte order mark", "nothing"),
    ('\u{FF1B}', "a full-width semicolon", ";"),
    ('\u{FF08}', "a full-width parenthesis", "("),
    ('\u{FF09}', "a full-width parenthesis", ")"),
];

enum Scan {
    Code,
    Quoted(char),
    LineComment,
    BlockComment,
}

pub fn lookalike_hint(sql: &str) -> Option<String> {
    let chars: Vec<char> = sql.chars().collect();
    let (mut line, mut column) = (1usize, 0usize);
    let mut state = Scan::Code;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        column += 1;
        if ch == '\n' {
            line += 1;
            column = 0;
        }
        match state {
            Scan::Code => {
                if let Some((_, name, plain)) = LOOKALIKES.iter().find(|(candidate, _, _)| *candidate == ch) {
                    return Some(format!(
                        "This statement has {name} at line {line}, column {column}; a database needs {plain} there"
                    ));
                }
                if matches!(ch, '\'' | '"' | '`') {
                    state = Scan::Quoted(ch);
                } else if ch == '-' && next == Some('-') {
                    state = Scan::LineComment;
                } else if ch == '/' && next == Some('*') {
                    state = Scan::BlockComment;
                }
            }
            Scan::Quoted(quote) => {
                if ch == quote {
                    if next == Some(quote) {
                        index += 1;
                        column += 1;
                    } else {
                        state = Scan::Code;
                    }
                }
            }
            Scan::LineComment => {
                if ch == '\n' {
                    state = Scan::Code;
                }
            }
            Scan::BlockComment => {
                if ch == '*' && next == Some('/') {
                    index += 1;
                    column += 1;
                    state = Scan::Code;
                }
            }
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curly_quote_is_named_with_its_position() {
        let hint = lookalike_hint("select 1\nwhere a = \u{2018}x'").unwrap();
        assert!(
            hint.contains("curly single quote") && hint.contains("line 2, column 11"),
            "{hint}"
        );
    }

    #[test]
    fn plain_sql_has_no_hint() {
        assert_eq!(lookalike_hint("select 'x' - 1; -- ok"), None);
    }

    #[test]
    fn invisible_characters_are_reported() {
        assert!(
            lookalike_hint("select\u{00A0}1")
                .unwrap()
                .contains("non-breaking space")
        );
        assert!(lookalike_hint("select 1\u{200B}").unwrap().contains("zero-width"));
    }

    #[test]
    fn a_look_alike_inside_text_or_a_comment_is_not_reported() {
        assert_eq!(lookalike_hint("insert into t values ('Smith \u{2013} Jones')"), None);
        assert_eq!(lookalike_hint("select \"na\u{00A0}me\" from t"), None);
        assert_eq!(lookalike_hint("select 1 -- it\u{2019}s fine\nfrom t"), None);
        assert_eq!(lookalike_hint("select /* \u{201C}x\u{201D} */ 1"), None);
        assert_eq!(lookalike_hint("select 'it''s \u{2018}' from t"), None);
        assert!(
            lookalike_hint("select 'a' \u{2013} 1").is_some(),
            "after the string it is code again"
        );
    }
}
