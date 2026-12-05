use std::collections::HashSet;
use std::ops::ControlFlow;

use sqlparser::ast::{Expr, Ident, ObjectNamePart, Select, Statement, TableFactor, Visit, Visitor};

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
    statements
        .iter()
        .any(|statement| statement.visit(&mut BareCalls::default()).is_break())
}

/// The sources one `SELECT` brings into scope through its `FROM` clause.
/// A CTE name only becomes a source where a `FROM` references it, so the
/// `WITH` list itself adds nothing.
#[derive(Default)]
struct Scope {
    names: HashSet<String>,
    only_dual: bool,
    /// Nonzero while visiting a derived table of this `FROM`, which cannot
    /// see this `FROM`'s sources.
    hidden: usize,
}

impl Scope {
    fn of(select: &Select) -> Self {
        let mut scope = Scope {
            only_dual: !select.from.is_empty(),
            ..Scope::default()
        };
        for table in &select.from {
            scope.add(&table.relation);
            for join in &table.joins {
                scope.add(&join.relation);
            }
        }
        scope
    }

    fn add(&mut self, factor: &TableFactor) {
        match factor {
            TableFactor::Table { name, alias, .. } => {
                let last = match name.0.last() {
                    Some(ObjectNamePart::Identifier(last)) => Some(folded(last)),
                    _ => None,
                };
                self.only_dual &= last.as_deref() == Some("DUAL");
                self.names.extend(last);
                self.names.extend(alias.as_ref().map(|alias| folded(&alias.name)));
            }
            TableFactor::Derived { alias, .. } => {
                self.only_dual = false;
                self.names.extend(alias.as_ref().map(|alias| folded(&alias.name)));
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias,
            } => {
                self.names.extend(alias.as_ref().map(|alias| folded(&alias.name)));
                self.add(&table_with_joins.relation);
                for join in &table_with_joins.joins {
                    self.add(&join.relation);
                }
            }
            _ => self.only_dual = false,
        }
    }
}

#[derive(Default)]
struct BareCalls {
    scopes: Vec<Scope>,
}

impl BareCalls {
    fn is_source(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.hidden == 0 && scope.names.contains(name))
    }

    /// The enclosing `SELECT` whose `FROM` holds `factor`, when `factor` is a
    /// derived table that cannot see that `FROM`'s sources. A derived table
    /// under `APPLY` is isolated too: an outer qualifier inside it then counts
    /// as a call, which fails closed.
    fn isolating(&mut self, factor: &TableFactor) -> Option<&mut Scope> {
        let TableFactor::Derived { lateral: false, .. } = factor else {
            return None;
        };
        self.scopes.last_mut()
    }
}

impl Visitor for BareCalls {
    type Break = ();

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if let Some(scope) = self.isolating(factor) {
            scope.hidden += 1;
        }
        ControlFlow::Continue(())
    }

    fn post_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if let Some(scope) = self.isolating(factor) {
            scope.hidden -= 1;
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        self.scopes.push(Scope::of(select));
        ControlFlow::Continue(())
    }

    fn post_visit_select(&mut self, _select: &Select) -> ControlFlow<()> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        let call = match expr {
            Expr::CompoundIdentifier(parts) => compound_is_call(parts, self),
            Expr::Identifier(ident) => bare_is_call(ident, self.scopes.last()),
            _ => false,
        };
        if call {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

fn compound_is_call(parts: &[Ident], calls: &BareCalls) -> bool {
    let [.., qualifier, last] = parts else {
        return false;
    };
    let last = folded(last);
    last == "NEXTVAL" || last == "CURRVAL" || !calls.is_source(&folded(qualifier))
}

fn bare_is_call(ident: &Ident, scope: Option<&Scope>) -> bool {
    ident.quote_style.is_none()
        && scope.is_some_and(|scope| scope.only_dual)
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
            "SELECT delayed_write FROM dual d",
            "SELECT delayed_write FROM sys.dual",
            "SELECT audit_pkg.log_and_return FROM dual WHERE EXISTS (SELECT 1 FROM orders audit_pkg)",
            "SELECT x.audit FROM (SELECT 1 AS audit FROM orders) x WHERE audit_pkg.log_and_return = 1",
            "SELECT delayed_write FROM dual UNION ALL SELECT o.id FROM orders o",
            "SELECT 1 FROM dual d UNION ALL SELECT d.delayed_write FROM orders o",
            "SELECT d.delayed_write FROM orders o UNION ALL SELECT 1 FROM dual d",
            "SELECT audit_pkg.v FROM (SELECT audit_pkg.log_and_return AS v FROM dual) audit_pkg",
            "SELECT x.v FROM (SELECT audit_pkg.log_and_return AS v FROM dual) x, orders audit_pkg",
            "WITH audit_pkg AS (SELECT 1 AS x FROM dual) SELECT audit_pkg.log_and_return FROM dual",
            "WITH audit_pkg AS (SELECT audit_pkg.log_and_return AS x FROM dual) SELECT x FROM audit_pkg",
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
            "SELECT d.dummy FROM dual d",
            "SELECT o.id FROM orders o WHERE EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)",
            "WITH c AS (SELECT id FROM orders) SELECT c.id FROM c",
            "SELECT (SELECT max(id) FROM orders) FROM dual",
            "SELECT o.id FROM orders o UNION ALL SELECT d.dummy FROM dual d",
            "WITH c AS (SELECT id FROM orders) SELECT o.id FROM orders o WHERE o.id IN (SELECT c.id FROM c)",
            "SELECT x.id FROM (SELECT o.id FROM orders o WHERE EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)) x",
        ] {
            let facts = classify(sql, "oracle");
            assert!(!facts.writes(), "{sql}: {facts:?}");
        }
    }
}
