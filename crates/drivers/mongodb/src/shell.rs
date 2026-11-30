use mongodb::bson::Document;

use super::codec::serde_json_to_document;
use bookie_core::MAX_QUERY_ROWS;
use bookie_core::mongo_shell::{extract_balanced, parse_find_shape, split_collection_call};

pub(super) struct FindQuery {
    pub(super) collection: String,
    pub(super) filter: Document,
    pub(super) skip: u64,
    pub(super) limit: i64,
    pub(super) sort: Document,
}

pub(super) struct AggregateQuery {
    pub(super) collection: String,
    pub(super) pipeline: Vec<Document>,
}

pub(super) fn parse_find_shell(input: &str) -> Option<FindQuery> {
    let shape = parse_find_shape(input)?;
    let filter = if shape.filter_src.trim().is_empty() {
        Document::new()
    } else {
        serde_json_to_document(shape.filter_src).ok()?
    };
    Some(FindQuery {
        collection: shape.collection,
        filter,
        skip: shape.skip,
        limit: shape.limit.unwrap_or(MAX_QUERY_ROWS as i64),
        sort: Document::new(),
    })
}

pub(super) fn parse_aggregate_shell(input: &str) -> Option<AggregateQuery> {
    let input = input.trim().trim_end_matches(';');
    let (collection, rest) = split_collection_call(input, "aggregate")?;
    let (pipeline_src, trailing) = extract_balanced(rest.trim_start(), '(', ')')?;
    if !trailing.trim().is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(pipeline_src).ok()?;
    let arr = value.as_array()?;
    let mut pipeline = Vec::new();
    for item in arr {
        pipeline.push(serde_json_to_document(&item.to_string()).ok()?);
    }
    Some(AggregateQuery { collection, pipeline })
}

pub(super) fn parse_insert_one(input: &str) -> Option<(String, Document)> {
    let (collection, rest) = split_collection_call(input.trim().trim_end_matches(';'), "insertOne")?;
    let (doc_src, trailing) = extract_balanced(rest.trim_start(), '(', ')')?;
    if !trailing.trim().is_empty() {
        return None;
    }
    Some((collection, serde_json_to_document(doc_src).ok()?))
}

pub(super) fn parse_delete_many(input: &str) -> Option<(String, Document)> {
    let (collection, rest) = split_collection_call(input.trim().trim_end_matches(';'), "deleteMany")?;
    let (doc_src, trailing) = extract_balanced(rest.trim_start(), '(', ')')?;
    if !trailing.trim().is_empty() {
        return None;
    }
    Some((collection, serde_json_to_document(doc_src).ok()?))
}

/// The Structure tab's "Drop table" action builds engine-neutral SQL
/// through `bookie_core::sql_ddl::build_drop_table`, which has no
/// MongoDB-specific case -- it emits `DROP TABLE IF EXISTS "name"`
/// with the same quoting every other driver gets. Recognize that shape
/// here and translate it into a native collection drop instead of
/// failing the drop outright.
pub(super) fn parse_drop_table_sql(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_end_matches(';').trim();
    let rest = trimmed.strip_prefix("DROP TABLE")?.trim_start();
    let rest = rest.strip_prefix("IF EXISTS").unwrap_or(rest).trim_start();
    let Some(quoted) = rest.strip_prefix('"') else {
        return is_simple_ident(rest).then(|| rest.to_owned());
    };
    let mut chars = quoted.chars();
    let mut name = String::new();
    loop {
        match chars.next()? {
            '"' if chars.clone().next() == Some('"') => {
                chars.next();
                name.push('"');
            }
            '"' => break,
            c => name.push(c),
        }
    }
    chars.as_str().trim().is_empty().then_some(name)
}

fn is_simple_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_table_sql_extracts_the_collection_name() {
        assert_eq!(
            parse_drop_table_sql(r#"DROP TABLE IF EXISTS "widgets""#),
            Some("widgets".to_string())
        );
        assert_eq!(
            parse_drop_table_sql(r#"DROP TABLE "widgets""#),
            Some("widgets".to_string())
        );
    }

    #[test]
    fn drop_table_sql_unescapes_a_doubled_quote_in_the_name() {
        assert_eq!(
            parse_drop_table_sql(r#"DROP TABLE IF EXISTS "a""b""#),
            Some(r#"a"b"#.to_string())
        );
    }

    #[test]
    fn drop_table_sql_ignores_an_unrelated_statement() {
        assert_eq!(parse_drop_table_sql("SELECT 1"), None);
        assert_eq!(parse_drop_table_sql("DROP TABLE widgets"), Some("widgets".into()));
        assert_eq!(
            parse_drop_table_sql("DROP TABLE IF EXISTS widgets"),
            Some("widgets".into())
        );
        assert_eq!(parse_drop_table_sql("DROP TABLE widgets extra"), None);
        assert_eq!(parse_drop_table_sql("DROP TABLE wid-gets"), None);
        assert_eq!(parse_drop_table_sql("DROP TABLE "), None);
        assert_eq!(parse_drop_table_sql(r#"db.widgets.deleteMany({})"#), None);
    }

    #[test]
    fn parse_find_shell_basic() {
        let q = parse_find_shell(r#"db.users.find({"age": {"$gt": 18}}).limit(10)"#).unwrap();
        assert_eq!(q.collection, "users");
        assert_eq!(q.limit, 10);
        assert_eq!(q.filter.get_document("age").unwrap().get_i64("$gt").unwrap(), 18);
    }

    #[test]
    fn parse_find_shell_bracket_name() {
        let q = parse_find_shell(r#"db["my-coll"].find({})"#).unwrap();
        assert_eq!(q.collection, "my-coll");
    }

    #[test]
    fn shell_commands_reject_trailing_text_instead_of_executing_a_prefix() {
        assert!(parse_find_shell("db.users.find({}).").is_none());
        assert!(parse_find_shell("db.users.find({}).limit(1). ").is_none());
        assert!(parse_find_shell(r#"db.users.find({}).limit(1) unexpected"#).is_none());
        assert!(parse_find_shell(r#"db.users.find({}).unknown()"#).is_none());
        assert!(parse_find_shell(r#"db.users.find({})x.limit(1)"#).is_none());
        assert!(parse_find_shell(r#"db.users.find({}) garbage .limit(5)"#).is_none());
        assert!(parse_find_shell(r#"db.users.find({}) .skip(1).limit(5)"#).is_some());
        assert!(parse_aggregate_shell(r#"db.users.aggregate([]) unexpected"#).is_none());
        assert!(parse_insert_one(r#"db.users.insertOne({"name":"Ada"}) unexpected"#).is_none());
        assert!(parse_delete_many(r#"db.users.deleteMany({}) unexpected"#).is_none());
        assert!(parse_drop_table_sql(r#"DROP TABLE "users" unexpected"#).is_none());
    }

    #[test]
    fn parse_aggregate_shell_pipeline() {
        let q = parse_aggregate_shell(r#"db.orders.aggregate([{"$match": {"status": "a"}}])"#).unwrap();
        assert_eq!(q.collection, "orders");
        assert_eq!(q.pipeline.len(), 1);
    }
}
