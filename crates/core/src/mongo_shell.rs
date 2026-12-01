pub struct FindShape<'a> {
    pub collection: String,
    pub filter_src: &'a str,
    pub skip: u64,
    pub limit: Option<i64>,
}

pub fn is_supported_find(input: &str) -> bool {
    let Some(shape) = parse_find_shape(input) else {
        return false;
    };
    !shape.collection.is_empty() && filter_is_object(shape.filter_src)
}

pub fn parse_find_shape(input: &str) -> Option<FindShape<'_>> {
    let input = input.trim().trim_end_matches(';');
    let (collection, rest) = split_collection_call(input, "find")?;
    let (filter_src, after_filter) = extract_balanced(rest.trim_start(), '(', ')')?;
    let mut skip = 0u64;
    let mut limit = None;
    let mut remaining = after_filter;
    while let Some(chained) = remaining.trim_start().strip_prefix('.') {
        remaining = chained;
        if let Some(rest) = remaining.strip_prefix("skip") {
            let (n, after) = extract_balanced(rest.trim_start(), '(', ')')?;
            skip = n.trim().parse().ok()?;
            remaining = after;
        } else {
            let rest = remaining.strip_prefix("limit")?;
            let (n, after) = extract_balanced(rest.trim_start(), '(', ')')?;
            limit = Some(n.trim().parse().ok()?);
            remaining = after;
        }
    }
    if !remaining.trim().is_empty() {
        return None;
    }
    Some(FindShape {
        collection,
        filter_src,
        skip,
        limit,
    })
}

pub fn split_collection_call<'a>(input: &'a str, method: &str) -> Option<(String, &'a str)> {
    let rest = input.strip_prefix("db")?;
    let (collection, after) = if let Some(rest) = rest.strip_prefix('.') {
        let end = rest.find('.')?;
        let name = &rest[..end];
        if !is_simple_ident(name) {
            return None;
        }
        (name.to_string(), &rest[end..])
    } else if let Some(rest) = rest.strip_prefix("[\"") {
        let end = rest.find("\"]")?;
        let name = rest[..end].to_string();
        let after = &rest[end + 2..];
        (name, after)
    } else {
        let rest = rest.strip_prefix("['")?;
        let end = rest.find("']")?;
        let name = rest[..end].to_string();
        let after = &rest[end + 2..];
        (name, after)
    };
    let after = after.strip_prefix('.')?;
    let after = after.strip_prefix(method)?;
    Some((collection, after))
}

pub fn extract_balanced(input: &str, open: char, close: char) -> Option<(&str, &str)> {
    let input = input.trim_start();
    if !input.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = None::<char>;
    let mut escaped = false;
    for (i, c) in input.char_indices() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                in_string = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_string = Some(c),
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some((&input[1..i], &input[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn filter_is_object(filter_src: &str) -> bool {
    let trimmed = filter_src.trim();
    if trimmed.is_empty() {
        return true;
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(value @ serde_json::Value::Object(_)) => !runs_server_side_javascript(&value),
        _ => false,
    }
}

fn runs_server_side_javascript(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => map.iter().any(|(key, inner)| {
            matches!(key.as_str(), "$where" | "$function" | "$accumulator") || runs_server_side_javascript(inner)
        }),
        serde_json::Value::Array(items) => items.iter().any(runs_server_side_javascript),
        _ => false,
    }
}

fn is_simple_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_filter_find_is_supported() {
        assert!(is_supported_find("db.people.find({})"));
        assert!(is_supported_find("db.people.find()"));
        assert!(is_supported_find(r#"db["my-coll"].find({})"#));
    }

    #[test]
    fn write_shell_forms_are_not_finds() {
        assert!(!is_supported_find("db.people.insertOne({})"));
        assert!(!is_supported_find("db.people.deleteMany({})"));
        assert!(!is_supported_find("db.people.updateOne({}, {})"));
        assert!(!is_supported_find("db.people.drop()"));
    }

    #[test]
    fn find_shape_keeps_skip_and_limit() {
        let shape = parse_find_shape(r#"db.users.find({"a":1}).skip(2).limit(10)"#).unwrap();
        assert_eq!(shape.collection, "users");
        assert_eq!(shape.filter_src, r#"{"a":1}"#);
        assert_eq!(shape.skip, 2);
        assert_eq!(shape.limit, Some(10));
    }

    #[test]
    fn a_filter_that_runs_server_side_javascript_is_not_a_plain_find() {
        for filter in [
            r#"{"$where":"sleep(60000)||true"}"#,
            r#"{"a":{"$where":"this.b > 1"}}"#,
            r#"{"$expr":{"$function":{"body":"function(){return true}","args":[],"lang":"js"}}}"#,
            r#"{"$and":[{"x":1},{"$expr":{"$accumulator":{}}}]}"#,
        ] {
            assert!(!is_supported_find(&format!("db.c.find({filter})")), "{filter}");
        }
    }

    #[test]
    fn ordinary_operators_and_expr_without_javascript_stay_supported() {
        for filter in [
            r#"{"a":{"$gt":1}}"#,
            r#"{"$or":[{"a":1},{"b":{"$in":[1,2]}}]}"#,
            r#"{"$expr":{"$gt":["$a","$b"]}}"#,
            r#"{"note":"$where is only text here"}"#,
        ] {
            assert!(is_supported_find(&format!("db.c.find({filter})")), "{filter}");
        }
    }
}
