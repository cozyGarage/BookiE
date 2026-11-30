pub use bookie_app_services::result_editability::grammar_for_driver as grammar_for;
pub use bookie_app_services::statement_plan::{
    Lexing, PlannedStatements, adjacent_statement_start, script_statements, statement_at_cursor, statement_range_at,
};

pub(super) fn cursor_byte_offset(text: &str, character_offset: usize) -> usize {
    text.char_indices()
        .nth(character_offset)
        .map_or(text.len(), |(byte, _)| byte)
}

#[cfg(test)]
mod tests {
    use super::cursor_byte_offset;

    #[test]
    fn character_offsets_after_multibyte_text_map_to_utf8_bytes() {
        let sql = "SELECT '東京'; SELECT 2";
        let marker = "SELECT 2";
        let expected_byte = sql.len() - marker.len();
        let character_offset = sql[..expected_byte].chars().count();

        assert_eq!(cursor_byte_offset(sql, character_offset), expected_byte);
        assert_eq!(cursor_byte_offset(sql, usize::MAX), sql.len());
    }
}
