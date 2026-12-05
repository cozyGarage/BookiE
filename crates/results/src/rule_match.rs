use std::borrow::Cow;
use std::cmp::Ordering;

use bookie_core::{FilterOp, FilterValue, Value};

use crate::result_predicate::{CellTally, PredicateError, SearchText, search_text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnRule {
    pub column: usize,
    pub op: FilterOp,
    pub value: Option<FilterValue>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedRule {
    pub column: usize,
    op: FilterOp,
    operands: Vec<Operand>,
}

#[derive(Debug, Clone)]
struct Operand {
    text: String,
    number: Option<f64>,
    exact: Option<rust_decimal::Decimal>,
}

impl Operand {
    fn new(text: &str) -> Self {
        let number = text.trim().parse::<f64>().ok().filter(|number| number.is_finite());
        Self {
            text: text.to_string(),
            number,
            exact: text.trim().parse().ok(),
        }
    }
}

impl ColumnRule {
    pub(crate) fn prepare(self) -> Result<PreparedRule, PredicateError> {
        let operands: Vec<Operand> = match &self.value {
            None => Vec::new(),
            Some(FilterValue::Single(text)) => vec![Operand::new(text)],
            Some(FilterValue::Pair(low, high)) => vec![Operand::new(low), Operand::new(high)],
            Some(FilterValue::List(items)) => items.iter().map(|item| Operand::new(item)).collect(),
        };
        let needed = match self.op {
            FilterOp::IsNull | FilterOp::IsNotNull => 0,
            FilterOp::Between => 2,
            _ => 1,
        };
        if operands.len() < needed {
            return Err(PredicateError::MissingOperand);
        }
        Ok(PreparedRule {
            column: self.column,
            op: self.op,
            operands,
        })
    }
}

impl PreparedRule {
    pub(crate) fn matches(&self, cell: Option<&Value>, tally: &mut CellTally) -> bool {
        let null = cell.is_none_or(|cell| matches!(cell, Value::Null) || cell.is_missing_field());
        match self.op {
            FilterOp::IsNull => return null,
            FilterOp::IsNotNull => return !null,
            _ => {}
        }
        let Some(cell) = cell.filter(|_| !null) else {
            return false;
        };
        if matches!(search_text(cell), SearchText::Unsearchable) {
            tally.unsearchable_cells = tally.unsearchable_cells.saturating_add(1);
            return false;
        }
        match self.op {
            FilterOp::Eq => self.first_ordering(cell) == Some(Ordering::Equal),
            FilterOp::NotEq => self.first_ordering(cell).is_some_and(|order| order != Ordering::Equal),
            FilterOp::Lt => self.first_ordering(cell) == Some(Ordering::Less),
            FilterOp::LtEq => matches!(self.first_ordering(cell), Some(Ordering::Less | Ordering::Equal)),
            FilterOp::Gt => self.first_ordering(cell) == Some(Ordering::Greater),
            FilterOp::GtEq => matches!(self.first_ordering(cell), Some(Ordering::Greater | Ordering::Equal)),
            FilterOp::Between => match (self.operands.first(), self.operands.get(1)) {
                (Some(low), Some(high)) => {
                    matches!(compare(cell, low), Some(Ordering::Greater | Ordering::Equal))
                        && matches!(compare(cell, high), Some(Ordering::Less | Ordering::Equal))
                }
                _ => false,
            },
            FilterOp::In => self
                .operands
                .iter()
                .any(|operand| compare(cell, operand) == Some(Ordering::Equal)),
            FilterOp::NotIn => self
                .operands
                .iter()
                .all(|operand| compare(cell, operand).is_some_and(|order| order != Ordering::Equal)),
            FilterOp::Contains => self.with_text(cell, false, |text, needle| text.contains(needle)),
            FilterOp::IContains => self.with_text(cell, true, |text, needle| text.contains(needle)),
            FilterOp::StartsWith => self.with_text(cell, false, |text, needle| text.starts_with(needle)),
            FilterOp::EndsWith => self.with_text(cell, false, |text, needle| text.ends_with(needle)),
            FilterOp::Like => self.with_text(cell, false, like_match),
            FilterOp::NotLike => cell_text(cell).is_some() && !self.with_text(cell, false, like_match),
            FilterOp::Ilike => self.with_text(cell, true, like_match),
            FilterOp::IsNull | FilterOp::IsNotNull => false,
        }
    }

    fn first_ordering(&self, cell: &Value) -> Option<Ordering> {
        compare(cell, self.operands.first()?)
    }

    fn with_text(&self, cell: &Value, fold_case: bool, test: impl Fn(&str, &str) -> bool) -> bool {
        let (Some(text), Some(operand)) = (cell_text(cell), self.operands.first()) else {
            return false;
        };
        if fold_case {
            test(&text.to_lowercase(), &operand.text.to_lowercase())
        } else {
            test(&text, &operand.text)
        }
    }
}

fn cell_text(cell: &Value) -> Option<Cow<'_, str>> {
    match search_text(cell) {
        SearchText::Text(text) => Some(text),
        SearchText::TextOrHex(text, _) => Some(Cow::Borrowed(text)),
        SearchText::Never | SearchText::Unsearchable => None,
    }
}

fn cell_number(cell: &Value) -> Option<f64> {
    match cell {
        Value::Int(value) => Some(*value as f64),
        Value::Float(value) => Some(*value).filter(|value| value.is_finite()),
        Value::Decimal(value) => value.to_string().parse().ok(),
        _ => None,
    }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "true" | "t" | "1" | "yes" => Some(true),
        "false" | "f" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn compare(cell: &Value, operand: &Operand) -> Option<Ordering> {
    if let Value::Bool(flag) = cell {
        return parse_bool(&operand.text).map(|wanted| flag.cmp(&wanted));
    }
    let exact_cell = match cell {
        Value::Int(value) => Some(rust_decimal::Decimal::from(*value)),
        Value::Decimal(value) => Some(*value),
        _ => None,
    };
    if let (Some(value), Some(wanted)) = (exact_cell, operand.exact) {
        return Some(value.cmp(&wanted));
    }
    if let Some(number) = cell_number(cell) {
        return number.partial_cmp(&operand.number?);
    }
    cell_text(cell).map(|text| text.as_ref().cmp(operand.text.as_str()))
}

fn like_match(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut t, mut p) = (0usize, 0usize);
    let (mut star, mut resume) = (None, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '_' || (pattern[p] != '%' && pattern[p] == text[t])) {
            t += 1;
            p += 1;
        } else if p < pattern.len() && pattern[p] == '%' {
            star = Some(p);
            resume = t;
            p += 1;
        } else if let Some(at) = star {
            resume += 1;
            t = resume;
            p = at + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|ch| *ch == '%')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(op: FilterOp, value: Option<FilterValue>, cell: Value) -> bool {
        let rule = ColumnRule { column: 0, op, value }.prepare().unwrap();
        rule.matches(Some(&cell), &mut CellTally::default())
    }

    fn one(text: &str) -> Option<FilterValue> {
        Some(FilterValue::Single(text.into()))
    }

    #[test]
    fn whitespace_in_the_operand_is_kept_for_text_and_ignored_for_numbers() {
        assert!(!run(FilterOp::Contains, one(" "), Value::Text("ab".into())));
        assert!(run(FilterOp::Contains, one(" "), Value::Text("a b".into())));
        assert!(run(FilterOp::Eq, one("foo "), Value::Text("foo ".into())));
        assert!(run(FilterOp::Eq, one(" 5 "), Value::Int(5)));
    }

    #[test]
    fn a_letters_only_operand_matches_no_number() {
        assert!(!run(FilterOp::Gt, one("abc"), Value::Int(5)));
        assert!(!run(FilterOp::NotEq, one("abc"), Value::Int(5)));
    }

    #[test]
    fn numbers_compare_as_numbers_not_text() {
        assert!(
            run(FilterOp::Gt, one("9"), Value::Int(10)),
            "10 > 9 even though \"10\" < \"9\" as text"
        );
        assert!(run(FilterOp::LtEq, one("2.5"), Value::Float(2.5)));
        assert!(!run(FilterOp::Lt, one("5"), Value::Int(5)));
        assert!(run(FilterOp::Eq, one("7"), Value::Int(7)));
        assert!(run(FilterOp::NotEq, one("7"), Value::Int(8)));
    }

    #[test]
    fn large_integers_and_decimals_compare_exactly() {
        let big = 9_007_199_254_740_993_i64;
        assert!(!run(FilterOp::Eq, one("9007199254740992"), Value::Int(big)));
        assert!(run(FilterOp::NotEq, one("9007199254740992"), Value::Int(big)));
        assert!(run(FilterOp::Eq, one("9007199254740993"), Value::Int(big)));
        assert!(run(FilterOp::Gt, one("9007199254740992"), Value::Int(big)));
        let list = Some(FilterValue::List(vec!["9007199254740992".into()]));
        assert!(!run(FilterOp::In, list, Value::Int(big)));
        let decimal: rust_decimal::Decimal = "12345678901234567.89".parse().unwrap();
        assert!(!run(FilterOp::Eq, one("12345678901234567.88"), Value::Decimal(decimal)));
        assert!(run(FilterOp::Eq, one("12345678901234567.890"), Value::Decimal(decimal)));
        assert!(
            run(FilterOp::Lt, one("1e20"), Value::Int(big)),
            "an exponent still compares as a number"
        );
        assert!(run(FilterOp::Gt, one("2.5"), Value::Int(3)));
    }

    #[test]
    fn between_and_lists_use_every_operand() {
        let pair = Some(FilterValue::Pair("3".into(), "5".into()));
        assert!(run(FilterOp::Between, pair.clone(), Value::Int(3)));
        assert!(run(FilterOp::Between, pair.clone(), Value::Int(5)));
        assert!(!run(FilterOp::Between, pair, Value::Int(6)));
        let list = Some(FilterValue::List(vec!["a".into(), "b".into()]));
        assert!(run(FilterOp::In, list.clone(), Value::Text("b".into())));
        assert!(!run(FilterOp::In, list.clone(), Value::Text("c".into())));
        assert!(run(FilterOp::NotIn, list, Value::Text("c".into())));
    }

    #[test]
    fn text_operators_and_like_patterns() {
        let text = || Value::Text("Item 19".into());
        assert!(run(FilterOp::Contains, one("em 1"), text()));
        assert!(!run(FilterOp::Contains, one("ITEM"), text()));
        assert!(run(FilterOp::IContains, one("ITEM"), text()));
        assert!(run(FilterOp::StartsWith, one("Item"), text()));
        assert!(run(FilterOp::EndsWith, one("19"), text()));
        assert!(run(FilterOp::Like, one("Item _9"), text()));
        assert!(run(FilterOp::Like, one("%19"), text()));
        assert!(!run(FilterOp::Like, one("Item _"), text()));
        assert!(run(FilterOp::NotLike, one("x%"), text()));
        assert!(run(FilterOp::Ilike, one("item%"), text()));
    }

    #[test]
    fn null_follows_sql_rules() {
        for op in [
            FilterOp::Eq,
            FilterOp::NotEq,
            FilterOp::Lt,
            FilterOp::Contains,
            FilterOp::NotLike,
        ] {
            assert!(!run(op, one("x"), Value::Null), "{op:?} is never true for NULL");
        }
        assert!(run(FilterOp::IsNull, None, Value::Null));
        assert!(!run(FilterOp::IsNotNull, None, Value::Null));
        assert!(run(FilterOp::IsNotNull, None, Value::Int(0)));
    }

    #[test]
    fn booleans_and_missing_operands() {
        assert!(run(FilterOp::Eq, one("true"), Value::Bool(true)));
        assert!(!run(FilterOp::Eq, one("false"), Value::Bool(true)));
        assert!(
            ColumnRule {
                column: 0,
                op: FilterOp::Eq,
                value: None
            }
            .prepare()
            .is_err()
        );
        assert!(
            ColumnRule {
                column: 0,
                op: FilterOp::Between,
                value: one("1")
            }
            .prepare()
            .is_err()
        );
    }

    #[test]
    fn unreadable_cells_are_counted_not_matched() {
        let rule = ColumnRule {
            column: 0,
            op: FilterOp::Contains,
            value: one("x"),
        }
        .prepare()
        .unwrap();
        let mut tally = CellTally::default();
        assert!(!rule.matches(Some(&Value::Undecodable("numeric".into())), &mut tally));
        assert_eq!(tally.unsearchable_cells, 1);
    }
}
