use bookie_core::sql_ddl::{BuildDdlError, DraftColumn, StructureOp, build_table_comment, materialize_ops};
use bookie_core::sql_dialect::quote_ident;
use bookie_core::{ColumnInfo, ForeignKeyInfo, IndexInfo};

use crate::cell_save_plan::SaveTarget;
use crate::change_tracker::EditStatement;
use crate::read_session::TableStructure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructureChangeKind {
    AddColumn,
    RenameColumn,
    AlterColumn,
    EditColumnComment,
    EditTableComment,
    DropColumn,
    AddIndex,
    DropIndex,
    AddForeignKey,
    DropForeignKey,
    RenameTable,
    TruncateTable,
    DropTable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructureChangePlan {
    pub statements: Vec<EditStatement>,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StructureChangeError {
    #[error("{0}")]
    Input(String),
    #[error("{0}")]
    Build(String),
}

impl StructureChangeKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::AddColumn => "Add column",
            Self::RenameColumn => "Rename column",
            Self::AlterColumn => "Change column",
            Self::EditColumnComment => "Edit column comment",
            Self::EditTableComment => "Edit table comment",
            Self::DropColumn => "Drop column",
            Self::AddIndex => "Create index",
            Self::DropIndex => "Drop index",
            Self::AddForeignKey => "Add foreign key",
            Self::DropForeignKey => "Drop foreign key",
            Self::RenameTable => "Rename table",
            Self::TruncateTable => "Empty table",
            Self::DropTable => "Drop table",
        }
    }

    pub fn needs_structure(self) -> bool {
        matches!(self, Self::DropIndex | Self::DropForeignKey | Self::DropTable)
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::AddColumn => "name type, for example: note TEXT",
            Self::RenameColumn => "old_name new_name",
            Self::AlterColumn => "column type [not null] [default value], for example: qty INTEGER not null default 0",
            Self::EditColumnComment => {
                "column = comment (quote names containing = and leave the comment empty to clear)"
            }
            Self::EditTableComment => "New table comment (leave empty to remove it)",
            Self::DropColumn => "name of the column to drop",
            Self::DropIndex => "name of the index to drop",
            Self::AddForeignKey => "name column[, column…] -> other_table column[, column…]",
            Self::DropForeignKey => "name of the foreign key to drop",
            Self::RenameTable => "new table name",
            Self::TruncateTable => "type the table name to empty it",
            Self::DropTable => "type the table name to delete it",
            Self::AddIndex => "[unique] index_name column[, column…], for example: unique by_name customer",
        }
    }
}

pub fn supports_edit_column_comment(driver_id: &str) -> bool {
    use bookie_core::sql_ddl::{CommentPlacement, column_comment_placement};

    column_comment_placement(driver_id) == CommentPlacement::Separate
}

pub fn plan_structure_change(
    target: SaveTarget<'_>,
    kind: StructureChangeKind,
    text: &str,
    structure: &TableStructure,
) -> Result<StructureChangePlan, StructureChangeError> {
    if matches!(
        kind,
        StructureChangeKind::TruncateTable | StructureChangeKind::DropTable
    ) {
        return plan_table_removal(&target, kind, text, structure);
    }
    if matches!(
        kind,
        StructureChangeKind::AddForeignKey | StructureChangeKind::DropForeignKey
    ) && !bookie_core::sql_dialect::alters_foreign_keys(target.driver_id)
    {
        return Err(StructureChangeError::Input(
            "This database cannot add or drop a foreign key on an existing table".into(),
        ));
    }
    if kind == StructureChangeKind::EditTableComment {
        let sql = build_table_comment(target.driver_id, target.schema, target.table, Some(text)).map_err(describe)?;
        return Ok(plan_from_sql(vec![sql]));
    }
    let op = build_op(&target, kind, text, structure)?;
    let op_name = match &op {
        StructureOp::DropIndex { index_name, .. } => Some(format!("Index {index_name}")),
        StructureOp::DropForeignKey { fk_name, .. } => Some(foreign_key_label(&structure.foreign_keys, fk_name)),
        _ => None,
    };
    let sql = materialize_ops(&[op], target.driver_id).map_err(describe)?;
    let preview = match &op_name {
        Some(label) => format!("{label}\n{}", sql.join("\n")),
        None => sql.join("\n"),
    };
    Ok(StructureChangePlan {
        statements: sql.into_iter().map(|statement| (statement, Vec::new())).collect(),
        preview,
    })
}

pub fn plan_add_columns(
    target: SaveTarget<'_>,
    columns: Vec<DraftColumn>,
) -> Result<StructureChangePlan, StructureChangeError> {
    check_draft_columns(&columns)?;
    for column in &columns {
        refuse_duplicate(target.columns, &column.name)?;
    }
    let ops: Vec<StructureOp> = columns
        .into_iter()
        .map(|column| StructureOp::AddColumn {
            schema: target.schema.map(str::to_string),
            table: target.table.to_string(),
            column,
        })
        .collect();
    draft_plan(&ops, target.driver_id)
}

pub fn plan_create_table(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: Vec<DraftColumn>,
    table_comment: Option<&str>,
) -> Result<StructureChangePlan, StructureChangeError> {
    check_draft_columns(&columns)?;
    let op = StructureOp::CreateTable {
        schema: schema.map(str::to_string),
        table: table.to_string(),
        columns,
        indexes: Vec::new(),
        fks: Vec::new(),
        default_collation: None,
    };
    let mut sql = materialize_ops(&[op], driver_id).map_err(describe)?;
    if let Some(comment) = table_comment.filter(|text| !text.is_empty()) {
        if driver_id == "mysql" {
            let option = bookie_core::sql_ddl::mysql_table_comment_option(Some(comment)).map_err(describe)?;
            sql.first_mut()
                .ok_or_else(|| StructureChangeError::Input("Create table produced no statement".into()))?
                .push_str(&format!(" {option}"));
        } else {
            sql.push(build_table_comment(driver_id, schema, table, Some(comment)).map_err(describe)?);
        }
    }
    Ok(plan_from_sql(sql))
}

fn check_draft_columns(columns: &[DraftColumn]) -> Result<(), StructureChangeError> {
    if columns.is_empty()
        || columns
            .iter()
            .any(|column| column.name.is_empty() || column.data_type.is_empty())
    {
        return Err(StructureChangeError::Input(
            "Enter a name and SQL type for every column".into(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for column in columns {
        refuse_unplain_type(&column.data_type)?;
        if !seen.insert(column.name.to_lowercase()) {
            return Err(StructureChangeError::Input(format!(
                "The draft names the column {} twice",
                column.name
            )));
        }
    }
    Ok(())
}

fn draft_plan(ops: &[StructureOp], driver_id: &str) -> Result<StructureChangePlan, StructureChangeError> {
    let sql = materialize_ops(ops, driver_id).map_err(describe)?;
    Ok(plan_from_sql(sql))
}

fn plan_from_sql(sql: Vec<String>) -> StructureChangePlan {
    StructureChangePlan {
        preview: sql.join(";\n"),
        statements: sql.into_iter().map(|statement| (statement, Vec::new())).collect(),
    }
}

pub fn plan_foreign_key(
    target: SaveTarget<'_>,
    key: ForeignKeyInfo,
    referenced: &[ColumnInfo],
) -> Result<StructureChangePlan, StructureChangeError> {
    if !bookie_core::sql_dialect::alters_foreign_keys(target.driver_id) {
        return Err(StructureChangeError::Input(
            "This database cannot add foreign keys to an existing table".into(),
        ));
    }
    if key.name.trim().is_empty() || key.columns.is_empty() || key.columns.len() != key.ref_columns.len() {
        return Err(StructureChangeError::Input(
            "Name the foreign key and choose matching column pairs".into(),
        ));
    }
    for (columns, names) in [(target.columns, &key.columns), (referenced, &key.ref_columns)] {
        let mut seen = std::collections::BTreeSet::new();
        for name in names {
            if !columns.iter().any(|column| column.name == *name) || !seen.insert(name) {
                return Err(StructureChangeError::Input(format!(
                    "Column {name} is missing or repeated"
                )));
            }
        }
    }
    let op = StructureOp::AddForeignKey {
        schema: target.schema.map(str::to_owned),
        table: target.table.to_owned(),
        fk: key,
    };
    let sql = materialize_ops(&[op], target.driver_id).map_err(describe)?;
    Ok(StructureChangePlan {
        preview: sql.join("\n"),
        statements: sql.into_iter().map(|statement| (statement, Vec::new())).collect(),
    })
}

fn plan_table_removal(
    target: &SaveTarget<'_>,
    kind: StructureChangeKind,
    text: &str,
    structure: &TableStructure,
) -> Result<StructureChangePlan, StructureChangeError> {
    if text.trim() != target.table {
        return Err(StructureChangeError::Input(format!(
            "Type the table name, {}, exactly to confirm",
            target.table
        )));
    }
    let (sql, preview) = if kind == StructureChangeKind::TruncateTable {
        let sql = bookie_core::sql_ddl::build_truncate_table(target.driver_id, target.schema, target.table)
            .map_err(describe)?;
        (sql.clone(), format!("Removes every row of {}\n{sql}", target.table))
    } else {
        let sql = bookie_core::sql_ddl::build_drop_table(target.driver_id, target.schema, target.table, false, false)
            .map_err(describe)?;
        let preview = match referencing_tables(&structure.referenced_by) {
            Some(names) => format!("Referenced by: {names}\n{sql}"),
            None => sql.clone(),
        };
        (sql, preview)
    };
    Ok(StructureChangePlan {
        statements: vec![(sql, Vec::new())],
        preview,
    })
}

fn referencing_tables(keys: &[bookie_core::InboundForeignKeyInfo]) -> Option<String> {
    let mut names: Vec<String> = keys.iter().map(|key| key.source_table.clone()).collect();
    names.sort();
    names.dedup();
    (!names.is_empty()).then(|| names.join(", "))
}

fn build_op(
    target: &SaveTarget<'_>,
    kind: StructureChangeKind,
    text: &str,
    structure: &TableStructure,
) -> Result<StructureOp, StructureChangeError> {
    let schema = target.schema.map(str::to_string);
    let table = target.table.to_string();
    match kind {
        StructureChangeKind::AddColumn => add_column(target.columns, schema, table, text),
        StructureChangeKind::RenameColumn => rename_column(target.columns, schema, table, text),
        StructureChangeKind::AlterColumn => alter_column(target.columns, schema, table, text),
        StructureChangeKind::EditColumnComment => edit_column_comment(target, schema, table, text),
        StructureChangeKind::AddIndex => add_index(target.columns, schema, table, text),
        StructureChangeKind::RenameTable => rename_table(schema, table, text),
        StructureChangeKind::TruncateTable | StructureChangeKind::DropTable | StructureChangeKind::EditTableComment => {
            Err(StructureChangeError::Input(
                "This table change is planned separately".into(),
            ))
        }
        StructureChangeKind::DropIndex => drop_index(&structure.indexes, schema, table, text),
        StructureChangeKind::AddForeignKey => add_foreign_key(target.columns, schema, table, text),
        StructureChangeKind::DropForeignKey => drop_foreign_key(&structure.foreign_keys, schema, table, text),
        StructureChangeKind::DropColumn => {
            let column = existing(target.columns, text.trim())?;
            Ok(StructureOp::DropColumn {
                schema,
                table,
                column_name: column.name.clone(),
                has_default: column.default_value.is_some(),
            })
        }
    }
}

fn add_column(
    columns: &[ColumnInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let (name, data_type) = text
        .trim()
        .split_once(char::is_whitespace)
        .map(|(name, rest)| (name.trim(), rest.trim()))
        .filter(|(name, rest)| !name.is_empty() && !rest.is_empty())
        .ok_or_else(|| StructureChangeError::Input("Type the new column's name and type".into()))?;
    refuse_duplicate(columns, name)?;
    refuse_unplain_type(data_type)?;
    Ok(StructureOp::AddColumn {
        schema,
        table,
        column: DraftColumn {
            original: None,
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            default_value: None,
            comment: None,
            collation: None,
        },
    })
}

fn rename_column(
    columns: &[ColumnInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if words.len() == 3 && words[1].eq_ignore_ascii_case("to") {
        words.remove(1);
    }
    let [old_name, new_name] = words[..] else {
        return Err(StructureChangeError::Input(
            "Type the current name and the new name".into(),
        ));
    };
    let old_name = existing(columns, old_name)?.name.clone();
    refuse_duplicate(columns, new_name)?;
    Ok(StructureOp::RenameColumn {
        schema,
        table,
        old_name,
        new_name: new_name.to_string(),
    })
}

fn edit_column_comment(
    target: &SaveTarget<'_>,
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    if !supports_edit_column_comment(target.driver_id) {
        return Err(StructureChangeError::Input(
            "This database cannot change a column comment independently of its definition".into(),
        ));
    }
    let text = text.trim_start();
    let (original, comment) = if let Some(quoted) = target.columns.iter().find_map(|column| {
        let name = quote_ident(target.driver_id, &column.name);
        let comment = text.strip_prefix(&name)?.trim_start().strip_prefix('=')?;
        Some((column, comment))
    }) {
        quoted
    } else {
        let (name, comment) = text
            .split_once('=')
            .ok_or_else(|| StructureChangeError::Input("Type a column name followed by = and the comment".into()))?;
        if target.columns.iter().any(|column| {
            column.name.contains('=')
                && text
                    .strip_prefix(&column.name)
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
        }) {
            return Err(StructureChangeError::Input(
                "Quote the column name to disambiguate =".into(),
            ));
        }
        let name = name.trim();
        let column = target
            .columns
            .iter()
            .find(|column| column.name == name)
            .ok_or_else(|| StructureChangeError::Input(format!("The table has no column named {name}")))?;
        (column, comment)
    };
    let mut column = DraftColumn::from_info(original.clone());
    let comment = comment.trim();
    column.comment = (!comment.is_empty()).then(|| comment.to_string());
    if !column.differs_beyond_name() {
        return Err(StructureChangeError::Input("The comment is already the same".into()));
    }
    Ok(StructureOp::AlterColumn { schema, table, column })
}

fn alter_column(
    columns: &[ColumnInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let usage = || StructureChangeError::Input("Type the column, its new type, then optional null and default".into());
    let text = text.trim();
    let (name, rest) = text.split_once(char::is_whitespace).ok_or_else(usage)?;
    let original = existing(columns, name)?.clone();
    let lower = rest.to_ascii_lowercase();
    let (head, default) = match lower.find(" default ") {
        Some(at) => (rest[..at].trim(), Some(rest[at + " default ".len()..].trim())),
        None => (rest.trim(), None),
    };
    let head_lower = head.to_ascii_lowercase();
    let (data_type, nullable) = if let Some(base) = head_lower.strip_suffix(" not null") {
        (head[..base.len()].trim(), Some(false))
    } else if let Some(base) = head_lower.strip_suffix(" null") {
        (head[..base.len()].trim(), Some(true))
    } else {
        (head, None)
    };
    if data_type.is_empty() || default == Some("") {
        return Err(usage());
    }
    refuse_unplain_type(data_type)?;
    let mut draft = DraftColumn::from_info(original);
    draft.data_type = data_type.to_string();
    if let Some(nullable) = nullable {
        draft.nullable = nullable;
    }
    if let Some(default) = default {
        draft.default_value = Some(default.to_string());
    }
    if !draft.differs_beyond_name() {
        return Err(StructureChangeError::Input("That leaves the column as it is".into()));
    }
    Ok(StructureOp::AlterColumn {
        schema,
        table,
        column: draft,
    })
}

const CLAUSE_WORDS: [&str; 16] = [
    "CHECK",
    "REFERENCES",
    "GENERATED",
    "COLLATE",
    "DEFAULT",
    "PRIMARY",
    "UNIQUE",
    "AS",
    "NOT",
    "NULL",
    "CONSTRAINT",
    "KEY",
    "AUTOINCREMENT",
    "AUTO_INCREMENT",
    "ON",
    "COMMENT",
];

fn refuse_unplain_type(data_type: &str) -> Result<(), StructureChangeError> {
    let mut base_type = data_type;
    while let Some(base) = base_type.strip_suffix("[]") {
        base_type = base.trim_end();
    }
    let plain = !base_type.is_empty()
        && base_type
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ' ' | '(' | ')' | ',' | '.'));
    let mut depth = 0i32;
    let mut balanced = true;
    for c in data_type.chars() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        balanced &= depth >= 0;
    }
    let clause = data_type
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| CLAUSE_WORDS.iter().any(|reserved| word.eq_ignore_ascii_case(reserved)));
    if plain && balanced && depth == 0 && !clause {
        return Ok(());
    }
    Err(StructureChangeError::Input(
        "Give only a column type such as TEXT, INTEGER or VARCHAR(40); constraints and defaults are not supported here"
            .into(),
    ))
}

fn add_index(
    columns: &[ColumnInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let mut rest = text.trim();
    let unique = rest
        .split_once(char::is_whitespace)
        .is_some_and(|(word, _)| word.eq_ignore_ascii_case("unique"));
    if unique {
        rest = rest.split_once(char::is_whitespace).map_or("", |(_, tail)| tail.trim());
    }
    let (name, list) = rest
        .split_once(char::is_whitespace)
        .map(|(name, list)| (name.trim(), list.trim()))
        .filter(|(name, list)| !name.is_empty() && !list.is_empty())
        .ok_or_else(|| StructureChangeError::Input("Type the index name and its columns".into()))?;
    let mut named = Vec::new();
    for word in list.split([',', ' ']).filter(|word| !word.is_empty()) {
        named.push(existing(columns, word)?.name.clone());
    }
    Ok(StructureOp::AddIndex {
        schema,
        table,
        index: IndexInfo {
            name: name.to_string(),
            columns: named,
            unique,
            primary: false,
            predicate: None,
            constraint: None,
            has_expression_key: false,
            using_clause: None,
        },
    })
}

fn drop_index(
    indexes: &[IndexInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let name = text.trim();
    let exact: Vec<&IndexInfo> = indexes.iter().filter(|index| index.name == name).collect();
    let candidates: Vec<&IndexInfo> = if exact.is_empty() {
        indexes
            .iter()
            .filter(|index| index.name.eq_ignore_ascii_case(name))
            .collect()
    } else {
        exact
    };
    let index = match candidates[..] {
        [one] => one,
        [] => {
            return Err(StructureChangeError::Input(format!(
                "The table has no index named {name}"
            )));
        }
        _ => {
            let names: Vec<&str> = candidates.iter().map(|index| index.name.as_str()).collect();
            return Err(StructureChangeError::Input(format!(
                "Several indexes match {name}: {}. Type the exact name",
                names.join(", ")
            )));
        }
    };
    if index.primary || index.constraint.is_some() {
        return Err(StructureChangeError::Input(format!(
            "{} belongs to a key or constraint; drop the constraint instead",
            index.name
        )));
    }
    Ok(StructureOp::DropIndex {
        schema,
        table,
        index_name: index.name.clone(),
        constraint: None,
    })
}

fn add_foreign_key(
    columns: &[ColumnInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let usage = || StructureChangeError::Input("Type: name column[, column…] -> other_table column[, column…]".into());
    let (left, right) = text.split_once("->").ok_or_else(usage)?;
    let (name, own) = left
        .trim()
        .split_once(char::is_whitespace)
        .map(|(name, own)| (name.trim(), own.trim()))
        .filter(|(name, own)| !name.is_empty() && !own.is_empty())
        .ok_or_else(usage)?;
    let (target, theirs) = right
        .trim()
        .split_once(char::is_whitespace)
        .map(|(target, theirs)| (target.trim(), theirs.trim()))
        .filter(|(target, theirs)| !target.is_empty() && !theirs.is_empty())
        .ok_or_else(usage)?;
    let mut own_columns = Vec::new();
    for word in own.split([',', ' ']).filter(|word| !word.is_empty()) {
        own_columns.push(existing(columns, word)?.name.clone());
    }
    let ref_columns: Vec<String> = theirs
        .split([',', ' '])
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    if own_columns.len() != ref_columns.len() {
        return Err(StructureChangeError::Input(
            "The foreign key needs as many columns on the other table as on this one".into(),
        ));
    }
    Ok(StructureOp::AddForeignKey {
        schema: schema.clone(),
        table,
        fk: ForeignKeyInfo {
            name: name.to_string(),
            columns: own_columns,
            ref_schema: schema,
            ref_table: target.to_string(),
            ref_columns,
            on_delete: None,
            on_update: None,
        },
    })
}

fn drop_foreign_key(
    keys: &[ForeignKeyInfo],
    schema: Option<String>,
    table: String,
    text: &str,
) -> Result<StructureOp, StructureChangeError> {
    let name = text.trim();
    let exact: Vec<&ForeignKeyInfo> = keys.iter().filter(|key| key.name == name).collect();
    let candidates: Vec<&ForeignKeyInfo> = if exact.is_empty() {
        keys.iter().filter(|key| key.name.eq_ignore_ascii_case(name)).collect()
    } else {
        exact
    };
    match candidates[..] {
        [one] => Ok(StructureOp::DropForeignKey {
            schema,
            table,
            fk_name: one.name.clone(),
        }),
        [] => Err(StructureChangeError::Input(format!(
            "The table has no foreign key named {name}"
        ))),
        _ => Err(StructureChangeError::Input(format!(
            "Several foreign keys match {name}; type the exact name"
        ))),
    }
}

fn foreign_key_label(keys: &[ForeignKeyInfo], name: &str) -> String {
    match keys.iter().find(|key| key.name == name) {
        Some(key) => format!(
            "Foreign key {name} ({}) → {} ({})",
            key.columns.join(", "),
            key.ref_table,
            key.ref_columns.join(", ")
        ),
        None => format!("Foreign key {name}"),
    }
}

fn rename_table(schema: Option<String>, table: String, text: &str) -> Result<StructureOp, StructureChangeError> {
    let new_name = text.trim();
    if new_name.is_empty() || new_name.contains(char::is_whitespace) {
        return Err(StructureChangeError::Input("Type one new name for the table".into()));
    }
    if new_name == table {
        return Err(StructureChangeError::Input("That is already the table's name".into()));
    }
    Ok(StructureOp::RenameTable {
        schema,
        old_name: table,
        new_name: new_name.to_string(),
    })
}

fn refuse_duplicate(columns: &[ColumnInfo], name: &str) -> Result<(), StructureChangeError> {
    match find(columns, name) {
        Some(_) => Err(StructureChangeError::Input(format!(
            "The table already has a column named {name}"
        ))),
        None => Ok(()),
    }
}

fn find<'a>(columns: &'a [ColumnInfo], name: &str) -> Option<&'a ColumnInfo> {
    columns
        .iter()
        .find(|column| column.name == name)
        .or_else(|| columns.iter().find(|column| column.name.eq_ignore_ascii_case(name)))
}

fn existing<'a>(columns: &'a [ColumnInfo], name: &str) -> Result<&'a ColumnInfo, StructureChangeError> {
    find(columns, name).ok_or_else(|| StructureChangeError::Input(format!("The table has no column named {name}")))
}

fn describe(error: BuildDdlError) -> StructureChangeError {
    StructureChangeError::Build(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "TEXT".into(),
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: Some("TEXT".into()),
            enum_type: None,
            domain_type: None,
        }
    }

    fn alter_plan(driver: &str, text: &str) -> Result<StructureChangePlan, StructureChangeError> {
        let columns = [column("qty")];
        let target = SaveTarget {
            driver_id: driver,
            schema: Some("public"),
            table: "orders",
            columns: &columns,
        };
        plan_structure_change(
            target,
            StructureChangeKind::AlterColumn,
            text,
            &TableStructure::default(),
        )
    }

    #[test]
    fn postgres_table_comments_are_qualified_and_reviewed_after_create() {
        let plan = plan_create_table(
            "postgres",
            Some("Sales"),
            "Order Items",
            vec![DraftColumn::from_info(column("note"))],
            Some("Owner's notes"),
        )
        .unwrap();
        assert_eq!(plan.statements.len(), 2);
        assert!(plan.statements[0].0.starts_with("CREATE TABLE"));
        assert_eq!(
            plan.statements[1].0,
            r#"COMMENT ON TABLE "Sales"."Order Items" IS 'Owner''s notes'"#
        );
        assert!(plan.preview.ends_with(plan.statements[1].0.as_str()));
        let clear = plan_structure_change(
            SaveTarget {
                driver_id: "postgres",
                schema: Some("Sales"),
                table: "Order Items",
                columns: &[],
            },
            StructureChangeKind::EditTableComment,
            "",
            &TableStructure::default(),
        )
        .unwrap();
        assert_eq!(clear.preview, r#"COMMENT ON TABLE "Sales"."Order Items" IS NULL"#);
        assert!(build_table_comment("sqlite", None, "items", Some("note")).is_err());
    }

    #[test]
    fn mysql_table_comment_create_and_edit_use_reviewed_statements() {
        let plan = plan_create_table(
            "mysql",
            Some("sales"),
            "orders",
            vec![DraftColumn::from_info(column("id"))],
            Some("owner's note"),
        )
        .unwrap();
        assert_eq!(plan.statements.len(), 1);
        assert!(plan.statements[0].0.ends_with("COMMENT = 'owner''s note'"));
        let edit = plan_structure_change(
            SaveTarget {
                driver_id: "mysql",
                schema: Some("sales"),
                table: "orders",
                columns: &[],
            },
            StructureChangeKind::EditTableComment,
            "",
            &TableStructure::default(),
        )
        .unwrap();
        assert_eq!(edit.preview, "ALTER TABLE `sales`.`orders` COMMENT = ''");
        for statement in [&plan.statements.last().unwrap().0, &edit.preview] {
            let facts = bookie_policy::classify(statement, "mysql");
            assert!(
                facts.writes(),
                "comment changes must require write permission: {facts:?}"
            );
            assert!(
                facts.contains_ddl(),
                "comment changes must be governed as DDL: {facts:?}"
            );
        }
    }

    #[test]
    fn editing_a_column_comment_leaves_the_column_definition_alone() {
        let mut original = column("Order item");
        original.comment = Some("old note".into());
        original.default_value = Some("'draft'".into());
        let columns = [original];
        let target = |driver_id| SaveTarget {
            driver_id,
            schema: Some("public"),
            table: "orders",
            columns: &columns,
        };
        let plan = |driver_id, text| {
            plan_structure_change(
                target(driver_id),
                StructureChangeKind::EditColumnComment,
                text,
                &TableStructure::default(),
            )
        };

        assert_eq!(
            plan("postgres", "Order item = Owner's note").unwrap().preview,
            r#"COMMENT ON COLUMN "public"."orders"."Order item" IS 'Owner''s note'"#
        );
        assert_eq!(
            plan("postgres", "Order item =").unwrap().preview,
            r#"COMMENT ON COLUMN "public"."orders"."Order item" IS NULL"#
        );
        assert!(plan("mysql", "Order item = new").is_err());
        assert!(plan("postgres", "order item = new").is_err());
        assert!(plan("postgres", "Order item = old note").is_err());
    }

    #[test]
    fn a_quoted_column_with_an_equals_sign_keeps_its_identity() {
        let columns = [column("tax"), column("tax=rate")];
        let target = SaveTarget {
            driver_id: "postgres",
            schema: Some("sales"),
            table: "orders",
            columns: &columns,
        };
        let plan = plan_structure_change(
            target,
            StructureChangeKind::EditColumnComment,
            r#""tax=rate" = a=b"#,
            &TableStructure::default(),
        )
        .unwrap();
        assert_eq!(
            plan.preview,
            r#"COMMENT ON COLUMN "sales"."orders"."tax=rate" IS 'a=b'"#
        );
        assert!(
            plan_structure_change(
                target,
                StructureChangeKind::EditColumnComment,
                "tax=rate = a=b",
                &TableStructure::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn changing_a_column_writes_one_alter_per_changed_attribute() {
        let plan = alter_plan("postgres", "qty INTEGER not null default 0").unwrap();
        assert!(
            plan.preview.contains(r#"ALTER TABLE "public"."orders""#),
            "{}",
            plan.preview
        );
        assert!(plan.preview.contains("TYPE INTEGER"), "{}", plan.preview);
        assert!(plan.preview.contains("SET NOT NULL"), "{}", plan.preview);
        assert!(plan.preview.contains("SET DEFAULT"), "{}", plan.preview);
    }

    #[test]
    fn changing_postgres_column_types_preserves_modifiers_and_array_dimensions() {
        for data_type in [
            "VARCHAR(24)[][]",
            "NUMERIC(12, 4)",
            "TIMESTAMP(3) WITH TIME ZONE",
            "TIME(3) WITH TIME ZONE",
        ] {
            let plan = alter_plan("postgres", &format!("qty {data_type}")).unwrap();
            assert_eq!(
                plan.preview,
                format!(
                    r#"ALTER TABLE "public"."orders" ALTER COLUMN "qty" TYPE {data_type} USING "qty"::{data_type}"#
                ),
            );
        }
        for data_type in ["[]", "VARCHAR[", "VARCHAR[] TEXT", "VARCHAR [ ]"] {
            assert!(alter_plan("postgres", &format!("qty {data_type}")).is_err());
        }
    }

    #[test]
    fn changing_a_column_refuses_unknown_columns_no_change_and_smuggled_clauses() {
        assert!(alter_plan("postgres", "nope INTEGER").is_err());
        assert!(alter_plan("postgres", "qty TEXT").is_err(), "same type changes nothing");
        assert!(alter_plan("postgres", "qty").is_err());
        assert!(alter_plan("postgres", "qty INTEGER; DROP TABLE orders").is_err());
        assert!(alter_plan("postgres", "qty INTEGER default").is_err());
    }

    #[test]
    fn diagram_foreign_key_keeps_qualified_identity_and_column_order() {
        let columns = [column("child 1"), column("child 2")];
        let referenced = [column("parent 2"), column("parent 1")];
        let target = SaveTarget {
            driver_id: "postgres",
            schema: Some("work space"),
            table: "child.table",
            columns: &columns,
        };
        let key = ForeignKeyInfo {
            name: "linked records".into(),
            columns: vec!["child 1".into(), "child 2".into()],
            ref_schema: Some("other space".into()),
            ref_table: "parent.table".into(),
            ref_columns: vec!["parent 1".into(), "parent 2".into()],
            on_delete: None,
            on_update: None,
        };
        let plan = plan_foreign_key(target, key.clone(), &referenced).unwrap();
        assert!(plan.preview.contains(r#"ALTER TABLE "work space"."child.table" "#));
        assert!(plan.preview.contains(r#"FOREIGN KEY ("child 1", "child 2")"#));
        assert!(
            plan.preview
                .contains(r#"REFERENCES "other space"."parent.table" ("parent 1", "parent 2")"#)
        );
        let missing = [column("parent 2")];
        let target = SaveTarget {
            driver_id: "postgres",
            schema: Some("work space"),
            table: "child.table",
            columns: &columns,
        };
        assert!(plan_foreign_key(target, key, &missing).is_err());
    }

    fn stored_index(name: &str) -> IndexInfo {
        IndexInfo {
            name: name.into(),
            columns: vec!["note".into()],
            unique: false,
            primary: false,
            predicate: None,
            constraint: None,
            has_expression_key: false,
            using_clause: None,
        }
    }

    fn stored_key(name: &str) -> ForeignKeyInfo {
        ForeignKeyInfo {
            name: name.into(),
            columns: vec!["note".into()],
            ref_schema: None,
            ref_table: "people".into(),
            ref_columns: vec!["id".into()],
            on_delete: None,
            on_update: None,
        }
    }

    fn key_index() -> IndexInfo {
        IndexInfo {
            primary: true,
            ..stored_index("PRIMARY")
        }
    }

    fn plan(kind: StructureChangeKind, text: &str) -> Result<StructureChangePlan, StructureChangeError> {
        plan_for_driver("sqlite", kind, text)
    }

    fn plan_for_driver(
        driver_id: &str,
        kind: StructureChangeKind,
        text: &str,
    ) -> Result<StructureChangePlan, StructureChangeError> {
        let columns = [column("id"), column("note")];
        let target = SaveTarget {
            driver_id,
            schema: None,
            table: "orders",
            columns: &columns,
        };
        let structure = TableStructure {
            indexes_supported: true,
            foreign_keys_supported: true,
            indexes: vec![stored_index("by_note"), key_index()],
            foreign_keys: vec![stored_key("fk_owner")],
            referenced_by: vec![bookie_core::InboundForeignKeyInfo {
                name: "fk_child".into(),
                source_schema: None,
                source_table: "children".into(),
                source_columns: vec!["order_id".into()],
                target_columns: vec!["id".into()],
            }],
        };
        plan_structure_change(target, kind, text, &structure)
    }

    #[test]
    fn drafted_columns_get_the_same_checks_as_a_single_added_column() {
        let existing = [column("id"), column("note")];
        let target = SaveTarget {
            driver_id: "sqlite",
            schema: None,
            table: "orders",
            columns: &existing,
        };
        let draft = |name: &str, data_type: &str| DraftColumn {
            original: None,
            name: name.into(),
            data_type: data_type.into(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            default_value: None,
            comment: None,
            collation: None,
        };
        let added = plan_add_columns(target, vec![draft("flag", "INTEGER"), draft("memo", "TEXT")]).unwrap();
        assert_eq!(added.statements.len(), 2, "{}", added.preview);
        for refused in [
            vec![draft("Note", "TEXT")],
            vec![draft("flag", "int REFERENCES other(id)")],
            vec![draft("flag", "integer CHECK (flag > 0)")],
            vec![draft("flag", "INTEGER"), draft("FLAG", "TEXT")],
            vec![draft("", "TEXT")],
            Vec::new(),
        ] {
            assert!(plan_add_columns(target, refused).is_err());
        }
        let created = plan_create_table(
            "sqlite",
            None,
            "Order Items",
            vec![draft("Line Number", "integer")],
            None,
        )
        .unwrap();
        assert!(created.preview.contains("\"Order Items\""), "{}", created.preview);
        assert!(
            plan_create_table(
                "sqlite",
                None,
                "t",
                vec![draft("a", "int); DROP TABLE users; --")],
                None
            )
            .is_err(),
            "SQL in a type is refused"
        );
        assert!(plan_create_table("sqlite", None, "t", vec![draft("a", "int"), draft("A", "int")], None).is_err());
    }

    #[test]
    fn each_kind_becomes_one_reviewable_statement() {
        let add = plan(StructureChangeKind::AddColumn, "flag INTEGER").unwrap();
        assert!(add.preview.contains("ADD COLUMN"), "{}", add.preview);
        let rename = plan(StructureChangeKind::RenameColumn, "note to memo").unwrap();
        assert!(rename.preview.contains("RENAME"), "{}", rename.preview);
        let drop = plan(StructureChangeKind::DropColumn, "note").unwrap();
        assert!(drop.preview.contains("DROP"), "{}", drop.preview);
        let index = plan(StructureChangeKind::AddIndex, "unique by_note NOTE, id").unwrap();
        assert!(index.preview.contains("CREATE UNIQUE INDEX"), "{}", index.preview);
        assert!(index.preview.contains("\"note\""), "{}", index.preview);
        let gone = plan(StructureChangeKind::DropIndex, "BY_NOTE").unwrap();
        assert!(gone.preview.contains("DROP INDEX"), "{}", gone.preview);
        assert!(
            gone.preview.contains("by_note"),
            "the live spelling is used: {}",
            gone.preview
        );
        assert!(add.statements.iter().all(|(_, values)| values.is_empty()));
    }

    #[test]
    fn unknown_duplicate_and_incomplete_input_is_refused_before_any_sql() {
        for (kind, text) in [
            (StructureChangeKind::AddColumn, "note TEXT"),
            (StructureChangeKind::AddColumn, "justaname"),
            (StructureChangeKind::AddColumn, "Note TEXT"),
            (StructureChangeKind::AddColumn, "x TEXT DEFAULT 'a'"),
            (StructureChangeKind::AddColumn, "x TEXT CHECK (1)"),
            (StructureChangeKind::AddColumn, "x TEXT REFERENCES orders"),
            (StructureChangeKind::AddColumn, "x TEXT DEFAULT 'a\\'' , DROP COLUMN id"),
            (StructureChangeKind::RenameColumn, "ghost memo"),
            (StructureChangeKind::RenameColumn, "note id"),
            (StructureChangeKind::DropColumn, "ghost"),
            (StructureChangeKind::AddIndex, "by_x"),
            (StructureChangeKind::AddIndex, "by_x ghost"),
            (StructureChangeKind::DropIndex, "ghost"),
            (StructureChangeKind::DropIndex, "primary"),
            (StructureChangeKind::AddForeignKey, "fk note"),
            (StructureChangeKind::AddForeignKey, "fk ghost -> people id"),
            (StructureChangeKind::AddForeignKey, "fk note -> people id, extra"),
            (StructureChangeKind::DropForeignKey, "ghost"),
            (StructureChangeKind::RenameTable, "two words"),
            (StructureChangeKind::DropTable, "wrong"),
            (StructureChangeKind::TruncateTable, ""),
            (StructureChangeKind::RenameTable, "orders"),
            (StructureChangeKind::RenameTable, ""),
            (StructureChangeKind::DropIndex, "by_NOTE two"),
        ] {
            assert!(
                matches!(plan(kind, text), Err(StructureChangeError::Input(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn a_type_that_smuggles_more_sql_is_refused() {
        assert!(plan(StructureChangeKind::AddColumn, "x TEXT); DROP TABLE orders; --").is_err());
        let quoted = plan(StructureChangeKind::AddColumn, "we\"ird TEXT").unwrap();
        assert!(quoted.preview.contains("\"we\"\"ird\""), "{}", quoted.preview);
    }

    #[test]
    fn two_indexes_that_differ_only_by_case_are_never_guessed() {
        let two = [stored_index("Foo"), stored_index("foo")];
        assert!(drop_index(&two, None, "t".into(), "FOO").is_err());
        assert!(
            drop_index(&two, None, "t".into(), "foo").is_ok(),
            "the exact spelling wins"
        );
    }

    #[test]
    fn every_kind_has_its_own_title_and_only_the_drops_that_resolve_a_name_need_the_live_structure() {
        let all = [
            StructureChangeKind::AddColumn,
            StructureChangeKind::RenameColumn,
            StructureChangeKind::DropColumn,
            StructureChangeKind::AddIndex,
            StructureChangeKind::DropIndex,
            StructureChangeKind::AddForeignKey,
            StructureChangeKind::DropForeignKey,
            StructureChangeKind::RenameTable,
            StructureChangeKind::TruncateTable,
            StructureChangeKind::DropTable,
        ];
        let mut titles: Vec<&str> = all.iter().map(|kind| kind.title()).collect();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), all.len(), "titles must be distinct");
        let needing: Vec<StructureChangeKind> = all.into_iter().filter(|kind| kind.needs_structure()).collect();
        assert_eq!(
            needing,
            [
                StructureChangeKind::DropIndex,
                StructureChangeKind::DropForeignKey,
                StructureChangeKind::DropTable
            ]
        );
    }
}
