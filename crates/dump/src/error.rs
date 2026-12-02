#[derive(Debug, thiserror::Error)]
pub enum DumpError {
    #[error("{tool} was not found in /usr/bin or /usr/local/bin; install the PostgreSQL client tools")]
    ToolMissing { tool: String },
    #[error("{tool} reported a version BookiE cannot read: {reason}")]
    ToolVersionUnknown { tool: String, reason: String },
    #[error("{tool} {tool_major} is older than the server ({server_major}); install a newer client")]
    ToolTooOld {
        tool: String,
        tool_major: u32,
        server_major: u32,
    },
    #[error("{tool} {tool_major} is newer than the server ({server_major}); install the matching client")]
    ToolTooNew {
        tool: String,
        tool_major: u32,
        server_major: u32,
    },
    #[error("this connection cannot be used for a backup or restore: {0}")]
    Unsupported(&'static str),
    #[error("the backup file location must be an absolute path")]
    PathNotAbsolute,
    #[error("the operation was cancelled")]
    Cancelled,
    #[error("{}", failed_text(.tool, .status, .stderr))]
    Failed {
        tool: String,
        status: Option<i32>,
        stderr: String,
    },
    #[error("backup file error: {0}")]
    Io(#[from] std::io::Error),
}

fn failed_text(tool: &str, status: &Option<i32>, stderr: &str) -> String {
    let head = match status {
        Some(code) => format!("{tool} failed with exit code {code}"),
        None => format!("{tool} was stopped before it finished"),
    };
    match stderr.trim() {
        "" => head,
        detail => format!("{head}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(status: Option<i32>, stderr: &str) -> String {
        DumpError::Failed {
            tool: "pg_restore".into(),
            status,
            stderr: stderr.into(),
        }
        .to_string()
    }

    #[test]
    fn a_failure_with_an_exit_code_and_output_keeps_its_wording() {
        assert_eq!(
            failed(Some(1), "pg_restore: error: boom\n"),
            "pg_restore failed with exit code 1: pg_restore: error: boom"
        );
    }

    #[test]
    fn a_tool_stopped_by_a_signal_says_so_instead_of_ending_in_a_bare_colon() {
        assert_eq!(failed(None, ""), "pg_restore was stopped before it finished");
    }

    #[test]
    fn an_exit_code_without_output_has_no_trailing_colon() {
        assert_eq!(failed(Some(2), "  \n"), "pg_restore failed with exit code 2");
    }
}
