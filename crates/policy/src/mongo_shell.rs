pub(crate) fn is_supported_find(input: &str) -> bool {
    let input = input.trim().trim_end_matches(';');
    let Some((collection, rest)) = split_collection_call(input, "find") else {
        return false;
    };
    if collection.is_empty() {
        return false;
    }
    let Some((filter_src, after_filter)) = extract_balanced(rest.trim_start(), '(', ')') else {
        return false;
    };
    if !filter_is_object(filter_src) {
        return false;
    }
    let mut remaining = after_filter;
    while let Some(chained) = remaining.trim_start().strip_prefix('.') {
        remaining = chained;
        if let Some(rest) = remaining.strip_prefix("skip") {
            let Some((n, after)) = extract_balanced(rest.trim_start(), '(', ')') else {
                return false;
            };
            if n.trim().parse::<u64>().is_err() {
                return false;
            }
            remaining = after;
        } else {
            let Some(rest) = remaining.strip_prefix("limit") else {
                return false;
            };
            let Some((n, after)) = extract_balanced(rest.trim_start(), '(', ')') else {
                return false;
            };
            if n.trim().parse::<i64>().is_err() {
                return false;
            }
            remaining = after;
        }
    }
    remaining.trim().is_empty()
}

fn filter_is_object(filter_src: &str) -> bool {
    let trimmed = filter_src.trim();
    if trimmed.is_empty() {
        return true;
    }
    matches!(
        serde_json::from_str::<serde_json::Value>(trimmed),
        Ok(serde_json::Value::Object(_))
    )
}

fn split_collection_call<'a>(input: &'a str, method: &str) -> Option<(String, &'a str)> {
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

fn extract_balanced(input: &str, open: char, close: char) -> Option<(&str, &str)> {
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
}
