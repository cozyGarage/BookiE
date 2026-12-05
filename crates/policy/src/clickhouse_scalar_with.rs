use sqlparser::dialect::Dialect;
use sqlparser::tokenizer::{Token, Tokenizer};

pub(crate) fn as_standard_ctes(sql: &str, dialect: &dyn Dialect) -> Option<String> {
    let tokens = Tokenizer::new(dialect, sql).tokenize().ok()?;
    if tokens.iter().map(ToString::to_string).collect::<String>() != sql {
        return None;
    }
    let start = tokens.iter().position(|token| !is_space(token))?;
    if !is_keyword(&tokens[start], "WITH") {
        return None;
    }
    let mut out: String = tokens[..=start].iter().map(ToString::to_string).collect();
    let mut item = Vec::new();
    let mut depth = 0usize;
    let mut rewrote = false;
    for (index, token) in tokens.iter().enumerate().skip(start + 1) {
        match token {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth = depth.checked_sub(1)?,
            _ => {}
        }
        let ends_item = depth == 0 && matches!(token, Token::Comma);
        let ends_list = depth == 0 && is_keyword(token, "SELECT");
        if !ends_item && !ends_list {
            item.push(token);
            continue;
        }
        let (text, scalar) = rewrite_item(&item)?;
        rewrote |= scalar;
        out.push(' ');
        out.push_str(&text);
        item.clear();
        if ends_list {
            out.push(' ');
            out.extend(tokens[index..].iter().map(ToString::to_string));
            return rewrote.then_some(out);
        }
        out.push(',');
    }
    None
}

fn rewrite_item(item: &[&Token]) -> Option<(String, bool)> {
    let words: Vec<&Token> = item.iter().copied().filter(|token| !is_space(token)).collect();
    let is_standard =
        words.len() >= 3 && is_word(words[0]) && is_keyword(words[1], "AS") && matches!(words[2], Token::LParen);
    if is_standard {
        return Some((join(&words), false));
    }
    let [expression @ .., as_keyword, name] = words.as_slice() else {
        return None;
    };
    if expression.is_empty() || !is_keyword(as_keyword, "AS") || !is_word(name) {
        return None;
    }
    Some((format!("{name} AS (SELECT {})", join(expression)), true))
}

fn join(tokens: &[&Token]) -> String {
    tokens.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
}

fn is_space(token: &Token) -> bool {
    matches!(token, Token::Whitespace(_))
}

fn is_word(token: &Token) -> bool {
    matches!(token, Token::Word(_))
}

fn is_keyword(token: &Token, keyword: &str) -> bool {
    matches!(token, Token::Word(word) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case(keyword))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::ClickHouseDialect;

    fn rewrite(sql: &str) -> Option<String> {
        as_standard_ctes(sql, &ClickHouseDialect {})
    }

    #[test]
    fn scalar_items_become_standard_ctes_and_the_rest_is_kept() {
        assert_eq!(
            rewrite("WITH 1 AS one SELECT one").as_deref(),
            Some("WITH one AS (SELECT 1) SELECT one")
        );
        assert_eq!(
            rewrite("WITH t AS (SELECT 1), now() AS ts SELECT ts FROM t; DROP TABLE x").as_deref(),
            Some("WITH t AS ( SELECT 1 ), ts AS (SELECT now ( )) SELECT ts FROM t; DROP TABLE x")
        );
    }

    #[test]
    fn statements_without_a_scalar_item_or_with_unbalanced_text_are_left_alone() {
        assert_eq!(
            rewrite("WITH [1, 2] AS ids SELECT ids").as_deref(),
            Some("WITH ids AS (SELECT [ 1 , 2 ]) SELECT ids")
        );
        assert_eq!(rewrite("WITH t AS (SELECT 1) SELECT * FROM t"), None);
        assert_eq!(rewrite("SELECT 1 AS one"), None);
        assert_eq!(rewrite("WITH 1 AS one"), None);
        assert_eq!(rewrite("WITH (1 AS one SELECT one"), None);
        assert_eq!(rewrite("WITH 1 one SELECT one"), None);
        assert_eq!(
            rewrite(r"WITH 'x\\' AS a SELECT 1; DROP TABLE t; SELECT 'y' AS b SELECT 2"),
            None,
            "text whose tokens do not print back exactly is never rewritten"
        );
    }
}
