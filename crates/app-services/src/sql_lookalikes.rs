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

enum Skip {
    Quoted(char),
    LineComment,
    BlockComment,
}

pub fn lookalike_hint(sql: &str) -> Option<String> {
    let (mut line, mut column) = (1usize, 0usize);
    let mut skipping: Option<Skip> = None;
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        column += 1;
        let newline = ch == '\n';
        match &skipping {
            Some(Skip::Quoted(quote)) => {
                if ch == *quote && chars.next_if_eq(quote).is_none() {
                    skipping = None;
                }
            }
            Some(Skip::LineComment) => {
                if newline {
                    skipping = None;
                }
            }
            Some(Skip::BlockComment) => {
                if ch == '*' && chars.next_if_eq(&'/').is_some() {
                    skipping = None;
                }
            }
            None => match ch {
                '\'' | '"' | '`' => skipping = Some(Skip::Quoted(ch)),
                '-' if chars.next_if_eq(&'-').is_some() => skipping = Some(Skip::LineComment),
                '/' if chars.next_if_eq(&'*').is_some() => skipping = Some(Skip::BlockComment),
                _ => {
                    if let Some((_, name, plain)) = LOOKALIKES.iter().find(|(candidate, _, _)| *candidate == ch) {
                        return Some(format!(
                            "The statement has {name} at line {line}, column {column}; a database needs {plain} there"
                        ));
                    }
                }
            },
        }
        if newline {
            line += 1;
            column = 0;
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
    fn look_alikes_inside_literals_and_comments_are_data_not_mistakes() {
        assert_eq!(lookalike_hint("select 'it\u{2019}s' from t"), None);
        assert_eq!(lookalike_hint("select 'a''\u{2019}b'"), None);
        assert_eq!(lookalike_hint("select 1 -- \u{2013} note\nfrom t"), None);
        assert_eq!(lookalike_hint("select /* \u{00A0} */ 1"), None);
        let hint = lookalike_hint("select 'x' -- c\nwhere a = \u{2018}y").unwrap();
        assert!(hint.contains("line 2, column 11"), "{hint}");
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
