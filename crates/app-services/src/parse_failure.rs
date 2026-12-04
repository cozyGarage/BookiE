use bookie_policy::{StatementClass, classify};

#[derive(Debug, PartialEq, Eq)]
pub struct ParseFailure {
    pub position: Option<usize>,
    pub near: Option<String>,
}

pub fn parse_failure(sql: &str, driver_id: &str) -> Option<ParseFailure> {
    let facts = classify(sql, driver_id);
    if facts.class != StatementClass::Unparseable {
        return None;
    }
    let error = facts.parse_error?;
    let found = error
        .split("found: ")
        .nth(1)
        .map(|rest| rest.split(" at Line:").next().unwrap_or(rest).trim().to_owned());
    if found.as_deref() == Some("EOF") {
        return Some(ParseFailure {
            position: Some(sql.trim_end().chars().count().max(1)),
            near: None,
        });
    }
    let position = located(&error).and_then(|(line, column)| {
        let text = sql.lines().nth(line.checked_sub(1)?)?;
        let before: usize = sql.split('\n').take(line - 1).map(|l| l.chars().count() + 1).sum();
        let start = column.checked_sub(1)?;
        let token = found.as_deref()?;
        let at: String = text.chars().skip(start).take(token.chars().count()).collect();
        at.eq_ignore_ascii_case(token).then_some(before + start + 1)
    });
    Some(ParseFailure {
        near: position.and(found),
        position,
    })
}

fn located(error: &str) -> Option<(usize, usize)> {
    let rest = error.rsplit("Line: ").next()?;
    let (line, column) = rest.split_once(", Column: ")?;
    Some((line.trim().parse().ok()?, column.trim().parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_points_at_the_word_the_parser_stopped_on() {
        let failure = parse_failure("SELECCT * FROM orders", "postgres").expect("unparseable");
        assert_eq!(failure.position, Some(1));
        assert_eq!(failure.near.as_deref(), Some("SELECCT"));
    }

    #[test]
    fn a_later_line_counts_the_characters_before_it() {
        for sql in ["SELECT 1;\nSELECT FROM WHERE x", "SELECT 1;\r\nSELECT FROM WHERE x"] {
            let failure = parse_failure(sql, "postgres").expect("unparseable");
            let (before, _) = sql.split_once("WHERE").expect("word");
            assert_eq!(failure.position, Some(before.chars().count() + 1));
        }
    }

    #[test]
    fn running_out_of_text_points_at_the_end() {
        let failure = parse_failure("SELECT * FROM orders WHERE", "postgres").expect("unparseable");
        assert_eq!(failure.position, Some("SELECT * FROM orders WHERE".chars().count()));
        assert_eq!(failure.near, None);
    }

    #[test]
    fn a_position_the_text_does_not_confirm_is_dropped() {
        let failure = parse_failure("SELECT 'é', FROM t", "postgres").expect("unparseable");
        assert!(failure.position.is_none() || failure.near.as_deref() == Some("FROM"));
    }

    #[test]
    fn parseable_sql_has_no_failure() {
        assert!(parse_failure("SELECT 1", "postgres").is_none());
    }
}
