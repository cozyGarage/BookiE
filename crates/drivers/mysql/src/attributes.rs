pub(super) fn with_on_update(default: String, column_type: &str, extra: &str) -> String {
    let lower_type = column_type.to_ascii_lowercase();
    let temporal = lower_type.starts_with("timestamp") || lower_type.starts_with("datetime");
    let Some((_, action)) = extra.split_once("on update ").filter(|_| temporal) else {
        return default;
    };
    format!("{default} ON UPDATE {}", action.trim().to_ascii_uppercase())
}

pub(super) fn with_invisible(column_type: String, extra: &str) -> String {
    if extra.contains("invisible") {
        format!("{column_type} INVISIBLE")
    } else {
        column_type
    }
}

pub(super) fn with_generation(column_type: String, expression: Option<&str>, extra: &str) -> String {
    let Some(expression) = expression.filter(|expression| !expression.is_empty()) else {
        return column_type;
    };
    let Some(expression) = normalize_generation_expression(expression) else {
        return column_type;
    };
    let storage = if extra.contains("stored generated") {
        "STORED"
    } else {
        "VIRTUAL"
    };
    format!("{column_type} GENERATED ALWAYS AS ({expression}) {storage}")
}

fn normalize_generation_expression(expression: &str) -> Option<String> {
    let decoded = if has_escaped_quote_delimiter_at_first_quote(expression) {
        decode_catalog_escapes(expression)?
    } else {
        expression.to_owned()
    };
    let mut normalized = String::with_capacity(decoded.len());
    let mut chars = decoded.chars().peekable();
    let mut in_identifier = false;
    while let Some(character) = chars.next() {
        if in_identifier {
            normalized.push(character);
            if character == '`' {
                if chars.peek() == Some(&'`') {
                    normalized.push(chars.next()?);
                } else {
                    in_identifier = false;
                }
            }
            continue;
        }
        if character == '`' {
            in_identifier = true;
            normalized.push(character);
            continue;
        }
        if character != '\'' {
            if character == '\\' {
                return None;
            }
            normalized.push(character);
            continue;
        }
        let charset = trailing_charset(&normalized);
        let literal = read_catalog_string(&mut chars)?;
        if literal.contains('\'') {
            if let Some((prefix_start, charset)) = charset {
                let bytes = encode_literal(charset, &literal)?;
                normalized.truncate(prefix_start);
                while normalized.ends_with(char::is_whitespace) {
                    normalized.pop();
                }
                append_charset_hex(&mut normalized, charset, &bytes);
            } else {
                normalized.push('\'');
                for character in literal.chars() {
                    normalized.push(character);
                    if character == '\'' {
                        normalized.push('\'');
                    }
                }
                normalized.push('\'');
            }
        } else {
            normalized.push('\'');
            normalized.push_str(&literal);
            normalized.push('\'');
        }
    }
    if in_identifier {
        return None;
    }
    Some(normalized)
}

fn has_escaped_quote_delimiter_at_first_quote(expression: &str) -> bool {
    expression
        .find('\'')
        .is_some_and(|quote| quote > 0 && expression.as_bytes()[quote - 1] == b'\\')
}

fn read_catalog_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut value = String::new();
    while let Some(character) = chars.next() {
        if character == '\\' {
            if chars.next()? != '\'' {
                return None;
            }
            value.push('\'');
        } else if character == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                value.push('\'');
            } else {
                return Some(value);
            }
        } else if character.is_control() {
            return None;
        } else {
            value.push(character);
        }
    }
    None
}

fn trailing_charset(expression: &str) -> Option<(usize, &'static str)> {
    let trimmed = expression.trim_end();
    let start = trimmed
        .char_indices()
        .rev()
        .find(|(_, character)| !character.is_ascii_alphanumeric() && *character != '_')
        .map(|(index, character)| index + character.len_utf8())
        .unwrap_or(0);
    let token = &trimmed[start..];
    let charset = match token.to_ascii_lowercase().as_str() {
        "_utf8mb4" => "utf8mb4",
        "_utf8mb3" => "utf8mb3",
        "_latin1" => "latin1",
        "_binary" => "binary",
        _ => return None,
    };
    Some((start, charset))
}

fn encode_literal(charset: &str, value: &str) -> Option<Vec<u8>> {
    match charset {
        "utf8mb4" => Some(value.as_bytes().to_vec()),
        "utf8mb3" if value.chars().all(|character| character as u32 <= 0xffff) => Some(value.as_bytes().to_vec()),
        "latin1" | "binary" if value.is_ascii() => Some(value.as_bytes().to_vec()),
        _ => None,
    }
}

fn append_charset_hex(expression: &mut String, charset: &str, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    expression.push_str("CONVERT(X'");
    for byte in bytes {
        expression.push(HEX[(byte >> 4) as usize] as char);
        expression.push(HEX[(byte & 0x0f) as usize] as char);
    }
    expression.push_str("' USING ");
    expression.push_str(charset);
    expression.push(')');
}

fn decode_catalog_escapes(expression: &str) -> Option<String> {
    let mut decoded = String::with_capacity(expression.len());
    let mut chars = expression.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        match chars.next()? {
            '\\' => decoded.push('\\'),
            '\'' => decoded.push('\''),
            _ => return None,
        }
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generation_clause_preserves_quoted_identifiers() {
        assert_eq!(
            with_generation("int".into(), Some("(`a` + `b`)"), "stored generated"),
            "int GENERATED ALWAYS AS ((`a` + `b`)) STORED"
        );
        assert_eq!(
            with_generation("int".into(), Some("(`a` * 2)"), "virtual generated"),
            "int GENERATED ALWAYS AS ((`a` * 2)) VIRTUAL"
        );
        assert_eq!(
            with_generation(
                "varchar(80)".into(),
                Some(r"(concat(_latin1\'customer\\\'s \',`a`))"),
                "stored generated",
            ),
            "varchar(80) GENERATED ALWAYS AS ((concat(CONVERT(X'637573746F6D6572277320' USING latin1),`a`))) STORED"
        );
        assert_eq!(
            with_generation(
                "varchar(80)".into(),
                Some(r"(concat(_utf8mb4\'customer\\\'s \',`a`))"),
                "stored generated",
            ),
            "varchar(80) GENERATED ALWAYS AS ((concat(CONVERT(X'637573746F6D6572277320' USING utf8mb4),`a`))) STORED"
        );
        assert_eq!(
            with_generation(
                "varchar(80)".into(),
                Some(r"(concat('customer\'s ',`a`))"),
                "stored generated",
            ),
            "varchar(80) GENERATED ALWAYS AS ((concat('customer''s ',`a`))) STORED"
        );
        assert_eq!(
            with_generation("int".into(), Some("(CONCAT('x`y',`order`))"), "virtual generated"),
            "int GENERATED ALWAYS AS ((CONCAT('x`y',`order`))) VIRTUAL"
        );
        assert_eq!(
            with_generation(
                "varchar(80)".into(),
                Some("(CONCAT(`_latin1'foo''bar'`, `a`))"),
                "stored generated",
            ),
            "varchar(80) GENERATED ALWAYS AS ((CONCAT(`_latin1'foo''bar'`, `a`))) STORED"
        );
        for unsafe_expression in [
            r"(concat('path\to',`a`))",
            "(concat('unclosed,`a`))",
            "(concat(`_latin1'foo''bar', `a`))",
        ] {
            assert_eq!(
                with_generation("int".into(), Some(unsafe_expression), "virtual generated"),
                "int"
            );
        }
        assert_eq!(with_generation("int".into(), Some(""), ""), "int");
        assert_eq!(with_generation("int".into(), None, ""), "int");
    }
}
