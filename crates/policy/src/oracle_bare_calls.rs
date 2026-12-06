use std::collections::HashSet;
use std::ops::ControlFlow;

use sqlparser::ast::{Expr, Ident, ObjectNamePart, Query, Select, SetExpr, Statement, TableFactor, Visit, Visitor};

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

#[derive(Default)]
struct Scope {
    names: HashSet<String>,
    only_dual: bool,
    awaiting_body: Option<*const Select>,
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
                match alias {
                    Some(alias) => {
                        self.names.insert(folded(&alias.name));
                    }
                    None => self.names.extend(last),
                }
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
    derived_table_starts: Vec<usize>,
}

impl BareCalls {
    fn is_source(&self, name: &str) -> bool {
        let visible_from = self.derived_table_starts.last().copied().unwrap_or(0);
        self.scopes[visible_from..]
            .iter()
            .any(|scope| scope.names.contains(name))
    }
}

fn is_isolated_derived_table(factor: &TableFactor) -> bool {
    matches!(factor, TableFactor::Derived { lateral: false, .. })
}

impl Visitor for BareCalls {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        let awaiting_body = match query.body.as_ref() {
            SetExpr::Select(select) => Some(std::ptr::from_ref(select.as_ref())),
            _ => None,
        };
        self.scopes.push(Scope {
            awaiting_body,
            ..Scope::default()
        });
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<()> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if is_isolated_derived_table(factor) {
            self.derived_table_starts.push(self.scopes.len());
        }
        ControlFlow::Continue(())
    }

    fn post_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if is_isolated_derived_table(factor) {
            self.derived_table_starts.pop();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        self.scopes.push(Scope::of(select));
        ControlFlow::Continue(())
    }

    fn post_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        self.scopes.pop();
        if let Some(query) = self.scopes.last_mut()
            && query.awaiting_body == Some(std::ptr::from_ref(select))
        {
            *query = Scope::of(select);
        }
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
            "WITH x AS (SELECT audit_pkg.log_and_return AS v FROM dual) SELECT x.v FROM x, orders audit_pkg",
            "SELECT 1 FROM orders audit_pkg WHERE EXISTS (SELECT 1 FROM (SELECT audit_pkg.log_and_return v FROM dual) x)",
            "SELECT * FROM orders audit_pkg WHERE audit_pkg.id IN (SELECT v FROM (SELECT audit_pkg.f v FROM dual))",
            "SELECT audit_pkg.log_and_return FROM other_schema.audit_pkg t",
            "SELECT 1 FROM dual ORDER BY delayed_write",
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
            "WITH c AS (SELECT id FROM orders) SELECT c.id FROM c ORDER BY c.id",
            "SELECT o.id FROM orders o ORDER BY o.id",
            "SELECT id FROM orders ORDER BY orders.id",
            "SELECT x.id FROM (SELECT o.id FROM orders o ORDER BY o.id) x",
            "SELECT o.id FROM orders o UNION ALL SELECT i.id FROM items i ORDER BY 1",
        ] {
            let facts = classify(sql, "oracle");
            assert!(!facts.writes(), "{sql}: {facts:?}");
        }
    }
}
