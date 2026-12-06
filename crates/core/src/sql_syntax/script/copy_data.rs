use crate::sql_syntax::script::ScriptTokenKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CopyState {
    #[default]
    Start,
    Copy,
    From,
    Stdin,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CopyTracker {
    state: CopyState,
}

impl CopyTracker {
    pub fn observe(&mut self, kind: ScriptTokenKind, text: &str) {
        self.state = match (self.state, kind) {
            (CopyState::Stdin | CopyState::Other, _) => self.state,
            (state, ScriptTokenKind::Word | ScriptTokenKind::Number) => next_word(state, text),
            (CopyState::Start, ScriptTokenKind::StringLiteral)
            | (CopyState::Start, ScriptTokenKind::QuotedIdentifier)
            | (CopyState::Start, ScriptTokenKind::DollarQuoted)
            | (CopyState::Start, ScriptTokenKind::Unterminated) => CopyState::Other,
            (
                CopyState::From,
                ScriptTokenKind::StringLiteral
                | ScriptTokenKind::QuotedIdentifier
                | ScriptTokenKind::DollarQuoted
                | ScriptTokenKind::Unterminated,
            ) => CopyState::Copy,
            (state, _) => state,
        };
    }

    pub fn reads_stdin(&self) -> bool {
        self.state == CopyState::Stdin
    }
}

fn next_word(state: CopyState, word: &str) -> CopyState {
    match state {
        CopyState::Start if word.eq_ignore_ascii_case("copy") => CopyState::Copy,
        CopyState::Start => CopyState::Other,
        CopyState::From if word.eq_ignore_ascii_case("stdin") => CopyState::Stdin,
        _ if word.eq_ignore_ascii_case("from") => CopyState::From,
        _ => CopyState::Copy,
    }
}

pub(crate) fn copy_data_end(text: &str, after_semicolon: usize) -> usize {
    let mut position = text[after_semicolon..]
        .find('\n')
        .map_or(text.len(), |offset| after_semicolon + offset + 1);
    while position < text.len() {
        let line_end = text[position..]
            .find('\n')
            .map_or(text.len(), |offset| position + offset);
        if text[position..line_end].trim_end_matches('\r') == "\\." {
            return line_end;
        }
        position = (line_end + 1).min(text.len());
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads_stdin(tokens: &[(ScriptTokenKind, &str)]) -> bool {
        let mut tracker = CopyTracker::default();
        for (kind, text) in tokens {
            tracker.observe(*kind, text);
        }
        tracker.reads_stdin()
    }

    #[test]
    fn only_a_copy_that_names_stdin_right_after_from_reads_inline_data() {
        use ScriptTokenKind::{Punct, QuotedIdentifier, Word};
        assert!(reads_stdin(&[
            (Word, "COPY"),
            (Word, "t"),
            (Word, "FROM"),
            (Word, "stdin")
        ]));
        assert!(reads_stdin(&[
            (Punct, "\\"),
            (Word, "copy"),
            (Word, "from"),
            (Punct, ","),
            (Word, "STDIN")
        ]));
        assert!(!reads_stdin(&[
            (Word, "COPY"),
            (Word, "t"),
            (Word, "TO"),
            (Word, "STDOUT")
        ]));
        assert!(!reads_stdin(&[(Word, "SELECT"), (Word, "FROM"), (Word, "stdin")]));
        assert!(!reads_stdin(&[
            (QuotedIdentifier, "\"copy\""),
            (Word, "FROM"),
            (Word, "stdin")
        ]));
        assert!(!reads_stdin(&[
            (Word, "COPY"),
            (Word, "FROM"),
            (QuotedIdentifier, "\"x\""),
            (Word, "stdin")
        ]));
    }

    #[test]
    fn copy_data_ends_at_the_line_holding_only_a_backslash_dot() {
        let text = "COPY t FROM STDIN; tail\n1\t2\r\n\\.\r\nSELECT 1";
        let end = copy_data_end(text, text.find(';').unwrap() + 1);
        assert_eq!(&text[..end], "COPY t FROM STDIN; tail\n1\t2\r\n\\.\r");
        assert_eq!(copy_data_end("COPY t FROM STDIN;", 18), 18);
        assert_eq!(copy_data_end("COPY t FROM STDIN;\n1\n", 18), 21);
    }
}
