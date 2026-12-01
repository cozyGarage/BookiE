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

pub fn lookalike_hint(sql: &str) -> Option<String> {
    let mut line = 1usize;
    let mut column = 0usize;
    for ch in sql.chars() {
        column += 1;
        if ch == '\n' {
            line += 1;
            column = 0;
            continue;
        }
        if let Some((_, name, plain)) = LOOKALIKES.iter().find(|(candidate, _, _)| *candidate == ch) {
            return Some(format!(
                "The statement has {name} at line {line}, column {column}; a database needs {plain} there"
            ));
        }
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
}
