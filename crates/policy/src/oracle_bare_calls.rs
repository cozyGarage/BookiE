use std::collections::HashSet;
use std::ops::ControlFlow;

use sqlparser::ast::{Expr, Ident, ObjectName, ObjectNamePart, Query, Statement, TableFactor, Visit, Visitor};

const PSEUDO_COLUMNS: [&str; 14] = [
    "DUMMY",
    "ROWNUM",
    "ROWID",
    "LEVEL",
    "SYSDATE",
    "SYSTIMESTAMP",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "LOCALTIMESTAMP",
    "USER",
    "UID",
    "SESSIONTIMEZONE",
    "DBTIMEZONE",
    "ORA_ROWSCN",
];

pub(crate) fn found(statements: &[Statement]) -> bool {
    statements.iter().any(statement_has_bare_call)
}

fn statement_has_bare_call(statement: &Statement) -> bool {
    let mut sources = Sources::default();
    let _ = statement.visit(&mut sources);
    statement.visit(&mut BareCalls { sources: &sources }).is_break()
}

#[derive(Default)]
struct Sources {
    names: HashSet<String>,
}

impl Visitor for Sources {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                self.names.insert(folded(&cte.alias.name));
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
        if let Some(ObjectNamePart::Identifier(last)) = relation.0.last() {
            self.names.insert(folded(last));
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, table_factor: &TableFactor) -> ControlFlow<()> {
        let alias = match table_factor {
            TableFactor::Table { alias, .. } | TableFactor::Derived { alias, .. } => alias.as_ref(),
            _ => None,
        };
        if let Some(alias) = alias {
            self.names.insert(folded(&alias.name));
        }
        ControlFlow::Continue(())
    }
}

struct BareCalls<'a> {
    sources: &'a Sources,
}

impl Visitor for BareCalls<'_> {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        let call = match expr {
            Expr::CompoundIdentifier(parts) => compound_is_call(parts, self.sources),
            Expr::Identifier(ident) => bare_is_call(ident, self.sources),
            _ => false,
        };
        if call {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

fn compound_is_call(parts: &[Ident], sources: &Sources) -> bool {
    let [.., qualifier, last] = parts else {
        return false;
    };
    let last = folded(last);
    last == "NEXTVAL" || last == "CURRVAL" || !sources.names.contains(&folded(qualifier))
}

fn bare_is_call(ident: &Ident, sources: &Sources) -> bool {
    ident.quote_style.is_none()
        && sources.names.len() == 1
        && sources.names.contains("DUAL")
        && !PSEUDO_COLUMNS.contains(&folded(ident).as_str())
}

fn folded(ident: &Ident) -> String {
    if ident.quote_style.is_some() {
        ident.value.clone()
    } else {
        ident.value.to_ascii_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use crate::classify::classify;

    #[test]
    fn oracle_calls_without_parentheses_are_not_reads() {
        for sql in [
            "SELECT s.NEXTVAL FROM dual",
            "SELECT app.orders_seq.nextval FROM dual",
            "SELECT bookie_it.delayed_write FROM dual",
            "SELECT delayed_write FROM dual",
            "SELECT o.id FROM orders o WHERE o.id = audit_pkg.log_and_return",
        ] {
            assert!(classify(sql, "oracle").writes(), "{sql}");
        }
    }

    #[test]
    fn oracle_columns_and_pseudo_columns_stay_reads() {
        for sql in [
            "SELECT o.id, o.total FROM orders o",
            "SELECT orders.id FROM orders",
            "SELECT app.orders.id FROM app.orders",
            "SELECT id, total FROM orders WHERE total > 1",
            "SELECT SYSDATE, USER, ROWNUM FROM dual",
            "SELECT dummy FROM dual",
            "WITH x AS (SELECT 1 AS n FROM dual) SELECT x.n FROM x",
        ] {
            let facts = classify(sql, "oracle");
            assert!(!facts.writes(), "{sql}: {facts:?}");
        }
    }
}
