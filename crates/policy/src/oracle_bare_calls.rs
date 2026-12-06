use std::collections::HashSet;
use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, FromTable, Ident, ObjectNamePart, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
    UpdateTableFromKind, Visit, Visitor,
};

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
    qualified: HashSet<Vec<String>>,
    columns: Option<HashSet<String>>,
    pending_body: Option<*const Select>,
}

impl Scope {
    fn of(select: &Select) -> Self {
        let mut scope = Scope {
            columns: (!select.from.is_empty()).then(HashSet::new),
            ..Scope::default()
        };
        scope.add_tables(&select.from);
        scope
    }

    fn of_dml(statement: &Statement) -> Option<Self> {
        let mut scope = Scope::default();
        match statement {
            Statement::Update(update) => {
                scope.add_tables(std::slice::from_ref(&update.table));
                if let Some(UpdateTableFromKind::BeforeSet(tables) | UpdateTableFromKind::AfterSet(tables)) =
                    &update.from
                {
                    scope.add_tables(tables);
                }
            }
            Statement::Delete(delete) => {
                let (FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables)) = &delete.from;
                scope.add_tables(tables);
                scope.add_tables(delete.using.as_deref().unwrap_or_default());
            }
            Statement::Merge(merge) => {
                scope.add(&merge.table);
                scope.add(&merge.source);
            }
            _ => return None,
        }
        Some(scope)
    }

    fn add_tables(&mut self, tables: &[TableWithJoins]) {
        for table in tables {
            self.add(&table.relation);
            for join in &table.joins {
                self.add(&join.relation);
            }
        }
    }

    fn for_order_by(select: &Select) -> Self {
        let mut scope = Scope::of(select);
        if let (Some(columns), Some(outputs)) = (scope.columns.as_mut(), output_columns(select)) {
            columns.extend(outputs);
        }
        scope
    }

    fn add(&mut self, factor: &TableFactor) {
        match factor {
            TableFactor::Table { name, alias, .. } => {
                let path: Option<Vec<String>> = name
                    .0
                    .iter()
                    .map(|part| match part {
                        ObjectNamePart::Identifier(ident) => Some(folded(ident)),
                        _ => None,
                    })
                    .collect();
                let last = path.as_ref().and_then(|path| path.last().cloned());
                if last.as_deref() != Some("DUAL") {
                    self.columns = None;
                }
                match alias {
                    Some(alias) => {
                        self.names.insert(folded(&alias.name));
                    }
                    None => {
                        self.names.extend(last);
                        self.qualified.extend(path);
                    }
                }
            }
            TableFactor::Derived { subquery, alias, .. } => {
                self.names.extend(alias.as_ref().map(|alias| folded(&alias.name)));
                let outputs = match subquery.body.as_ref() {
                    SetExpr::Select(select) => output_columns(select),
                    _ => None,
                };
                match (self.columns.as_mut(), outputs) {
                    (Some(columns), Some(outputs)) => columns.extend(outputs),
                    _ => self.columns = None,
                }
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias,
            } => {
                self.names.extend(alias.as_ref().map(|alias| folded(&alias.name)));
                self.add_tables(std::slice::from_ref(table_with_joins));
            }
            _ => self.columns = None,
        }
    }
}

fn output_columns(select: &Select) -> Option<Vec<String>> {
    let mut columns = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::ExprWithAlias { alias, .. } => columns.push(folded(alias)),
            SelectItem::ExprWithAliases { aliases, .. } => columns.extend(aliases.iter().map(folded)),
            SelectItem::UnnamedExpr(Expr::Identifier(ident)) => columns.push(folded(ident)),
            SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => columns.extend(parts.last().map(folded)),
            SelectItem::UnnamedExpr(_) => {}
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => return None,
        }
    }
    Some(columns)
}

#[derive(Default)]
struct BareCalls {
    scopes: Vec<Scope>,
    isolation_starts: Vec<usize>,
    cte_bodies: HashSet<*const Query>,
}

impl BareCalls {
    fn visible_scopes(&self) -> &[Scope] {
        &self.scopes[self.isolation_starts.last().copied().unwrap_or(0)..]
    }

    fn is_source(&self, name: &str) -> bool {
        self.visible_scopes().iter().any(|scope| scope.names.contains(name))
    }

    fn is_qualified_source(&self, path: &[String]) -> bool {
        self.visible_scopes()
            .iter()
            .any(|scope| scope.qualified.iter().any(|table| table == path))
    }

    fn isolate(&mut self) {
        self.isolation_starts.push(self.scopes.len());
    }

    fn end_isolation(&mut self) {
        self.isolation_starts.pop();
    }
}

fn is_isolated_derived_table(factor: &TableFactor) -> bool {
    matches!(factor, TableFactor::Derived { lateral: false, .. })
}

impl Visitor for BareCalls {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        if let Some(scope) = Scope::of_dml(statement) {
            self.scopes.push(scope);
        }
        ControlFlow::Continue(())
    }

    fn post_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        if matches!(
            statement,
            Statement::Update(_) | Statement::Delete(_) | Statement::Merge(_)
        ) {
            self.scopes.pop();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if self.cte_bodies.contains(&std::ptr::from_ref(query)) {
            self.isolate();
        }
        if let Some(with) = &query.with {
            self.cte_bodies
                .extend(with.cte_tables.iter().map(|cte| std::ptr::from_ref(cte.query.as_ref())));
        }
        let pending_body = match query.body.as_ref() {
            SetExpr::Select(select) => Some(std::ptr::from_ref(select.as_ref())),
            _ => None,
        };
        self.scopes.push(Scope {
            pending_body,
            ..Scope::default()
        });
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        self.scopes.pop();
        if self.cte_bodies.contains(&std::ptr::from_ref(query)) {
            self.end_isolation();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if is_isolated_derived_table(factor) {
            self.isolate();
        }
        ControlFlow::Continue(())
    }

    fn post_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if is_isolated_derived_table(factor) {
            self.end_isolation();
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
            && query.pending_body == Some(std::ptr::from_ref(select))
        {
            *query = Scope::for_order_by(select);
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
    let [qualifiers @ .., last] = parts else {
        return false;
    };
    let last = folded(last);
    if last == "NEXTVAL" || last == "CURRVAL" {
        return true;
    }
    match qualifiers {
        [] => false,
        [qualifier] => !calls.is_source(&folded(qualifier)),
        path => !calls.is_qualified_source(&path.iter().map(folded).collect::<Vec<_>>()),
    }
}

fn bare_is_call(ident: &Ident, scope: Option<&Scope>) -> bool {
    let name = folded(ident);
    ident.quote_style.is_none()
        && scope
            .and_then(|scope| scope.columns.as_ref())
            .is_some_and(|columns| !columns.contains(&name))
        && !PSEUDO_COLUMNS.contains(&name.as_str())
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
    use crate::effects::Effects;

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
            "SELECT (WITH c AS (SELECT audit_pkg.f v FROM dual) SELECT v FROM c) FROM orders audit_pkg",
            "SELECT 1 FROM orders audit_pkg WHERE EXISTS (WITH c AS (SELECT audit_pkg.f v FROM dual) SELECT 1 FROM c WHERE v > 0)",
            "SELECT bk2.audit_pkg.f FROM orders audit_pkg",
            "SELECT delayed_write FROM (SELECT 1 AS x FROM dual)",
            "SELECT d.x FROM (SELECT x FROM (SELECT 1 x FROM dual)) d WHERE delayed_write = 1",
        ] {
            assert!(classify(sql, "oracle").writes(), "{sql}");
        }
    }

    #[test]
    fn qualified_oracle_dml_columns_are_writes_not_calls() {
        for sql in [
            "UPDATE orders o SET o.total = 1 WHERE o.id = 2",
            "UPDATE orders SET total = orders.total + 1 WHERE orders.id = 2",
            "UPDATE app.orders SET total = 1 WHERE app.orders.id = 2",
            "DELETE FROM orders o WHERE o.id = 2",
            "DELETE orders o WHERE o.id = 2",
            "DELETE FROM orders o WHERE EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)",
            "UPDATE orders o SET o.total = (SELECT sum(i.price) FROM items i WHERE i.order_id = o.id)",
            "MERGE INTO orders o USING items i ON (o.id = i.order_id) WHEN MATCHED THEN UPDATE SET o.total = i.price",
            "MERGE INTO orders o USING (SELECT order_id, price FROM items) s ON (o.id = s.order_id) \
             WHEN NOT MATCHED THEN INSERT (id, total) VALUES (s.order_id, s.price)",
        ] {
            let facts = classify(sql, "oracle");
            assert!(facts.writes(), "{sql}: {facts:?}");
            assert!(!facts.effects.contains(Effects::ADMIN), "{sql}: {facts:?}");
        }
    }

    #[test]
    fn oracle_package_calls_inside_dml_are_administrative() {
        for sql in [
            "UPDATE orders o SET o.total = audit_pkg.log_and_return WHERE o.id = 2",
            "DELETE FROM orders o WHERE o.id = audit_pkg.log_and_return",
            "UPDATE orders o SET o.id = orders_seq.nextval",
            "MERGE INTO orders o USING items i ON (o.id = i.order_id) WHEN MATCHED THEN UPDATE SET o.total = audit_pkg.f",
            "DELETE FROM orders o WHERE o.id IN (SELECT v FROM (SELECT o.id v FROM dual))",
        ] {
            let facts = classify(sql, "oracle");
            assert!(facts.effects.contains(Effects::ADMIN), "{sql}: {facts:?}");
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
            "SELECT x FROM (SELECT 1 AS x FROM dual)",
            "SELECT d.x, y FROM (SELECT 1 AS x, 2 y FROM dual) d",
            "SELECT x FROM (SELECT * FROM orders)",
            "SELECT 1 AS y FROM dual ORDER BY y",
            "WITH a AS (SELECT 1 x FROM dual), b AS (SELECT x FROM a) SELECT x FROM b",
            "SELECT bk.audit_pkg.f FROM bk.audit_pkg",
        ] {
            let facts = classify(sql, "oracle");
            assert!(!facts.writes(), "{sql}: {facts:?}");
        }
    }
}
