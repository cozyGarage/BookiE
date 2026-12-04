use std::sync::Arc;

use crate::*;

impl GridView {
    pub(crate) fn sample_pubsub(&mut self, pattern: String, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone() else {
            return;
        };
        self.status = format!(
            "Listening to {pattern} for {} s…",
            bookie_gpui::pubsub_view::SAMPLE_SECONDS
        );
        let target = pattern.clone();
        self.begin_background(
            Work::Tool(crate::ToolKind::PubSub),
            cx,
            move |cancel| {
                live.sample_pubsub(
                    std::slice::from_ref(&target),
                    bookie_gpui::pubsub_view::SAMPLE_MESSAGES,
                    Duration::from_secs(bookie_gpui::pubsub_view::SAMPLE_SECONDS),
                    &cancel,
                )
            },
            move |this, outcome| {
                let lines = bookie_gpui::pubsub_view::describe(&pattern, outcome);
                if let Some((_, headline)) = lines.first() {
                    this.status = headline.clone();
                }
                for (kind, text) in lines {
                    this.panel.messages.push(kind, text);
                }
            },
        );
    }

    pub(crate) fn kafka_topics(&mut self, broker: String, cx: &mut Context<Self>) {
        self.status = format!("Listing topics at {broker}…");
        self.begin_background(
            Work::Tool(crate::ToolKind::Kafka),
            cx,
            move |_| bookie_gpui::net_check::kafka_topics(&broker),
            |this, outcome| {
                let (kind, text) = match outcome {
                    Ok(text) => (MessageKind::Success, text),
                    Err(error) => (MessageKind::Error, format!("Kafka · {error}")),
                };
                this.panel.messages.push(kind, text.clone());
                this.status = text;
            },
        );
    }

    pub(crate) fn check_tcp(&mut self, address: String, cx: &mut Context<Self>) {
        self.status = format!("Checking {address}…");
        let target = address.clone();
        self.begin_background(
            Work::Tool(crate::ToolKind::Tcp),
            cx,
            move |_| bookie_gpui::net_check::run_check(&target),
            move |this, outcome| {
                let (up, text) = bookie_gpui::net_check::record(&mut this.check_histories, &address, outcome);
                let kind = if up { MessageKind::Success } else { MessageKind::Error };
                this.panel.messages.push(kind, text.clone());
                this.status = text;
            },
        );
    }

    pub(crate) fn show_status(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone() else {
            self.status = "No active database connection".into();
            return;
        };
        cx.spawn(async move |this, cx| {
            let session = live.clone();
            let overview = cx.background_executor().spawn(async move { session.overview() }).await;
            this.update(cx, |this, cx| {
                if this
                    .live
                    .as_ref()
                    .is_some_and(|current| std::sync::Arc::ptr_eq(current, &live))
                {
                    this.apply_status(overview);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_status(
        &mut self,
        overview: Result<Vec<bookie_app_services::database_service::ConnectionOverview>, String>,
    ) {
        let overview = match overview {
            Ok(overview) => overview,
            Err(error) => {
                self.report_failure("read connection status", &error);
                self.panel.messages.push(MessageKind::Error, self.status.clone());
                return;
            }
        };
        let lines = bookie_gpui::status_view::describe(&overview);
        if let Some((_, headline)) = lines.first() {
            self.status = headline.clone();
        }
        for (kind, text) in lines {
            self.panel.messages.push(kind, text);
        }
    }

    pub(crate) fn show_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.as_ref().is_some_and(|live| live.driver_id == "postgres") {
            if !self.open_external_sql(bookie_app_services::pg_sessions::SESSIONS_SQL, window, cx) {
                return;
            }
            self.search.sql_file.activity_sql = Some(bookie_app_services::pg_sessions::SESSIONS_SQL.to_owned());
            self.pending_cancel_process = true;
            self.run_query(cx);
            return;
        }
        self.show_activity(bookie_core::ActivityQuery::Sessions, window, cx);
    }

    pub(crate) fn show_activity(
        &mut self,
        kind: bookie_core::ActivityQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = &self.live else { return };
        if let Ok(sql) = bookie_core::activity_sql(&live.driver_id, kind, None) {
            if !self.open_external_sql(&sql, window, cx) {
                return;
            }
            self.search.sql_file.activity_sql = Some(sql);
            self.pending_cancel_process = matches!(
                kind,
                bookie_core::ActivityQuery::Sessions | bookie_core::ActivityQuery::LongRunning
            );
            self.run_query(cx);
        }
    }

    pub(crate) fn cancel_server_process(&mut self, pid: i64, cx: &mut Context<Self>) {
        let Some(live) = self.live.as_ref() else {
            self.status = "No active database connection".into();
            return;
        };
        let driver = live.driver_id.clone();
        if bookie_app_services::server_process::cancel_statement(&driver, pid).is_none() {
            self.status = "Canceling processes is not supported for this database engine".into();
            return;
        }
        let Some((connection_id, _)) = live.saved.clone() else {
            self.status = "Canceling a server process requires a saved connection".into();
            return;
        };
        if live.writable.is_none() {
            self.status = "Canceling a server process requires a writable connection".into();
            return;
        }
        let opened_with = live.stamp.clone();
        let approvals = self.approval.tx.clone();
        let prompter = Arc::new(bookie_app_services::ssh_prompt::ChannelHostKeyPrompter::new(
            self.host_key.tx.clone(),
        ));
        self.status = format!("Requesting cancellation of server process {pid}…");
        self.begin_background(
            Work::Tool(crate::ToolKind::ServerProcess),
            cx,
            move |cancel| {
                let write = bookie_gpui::live::WriteSession::open_saved_controlled(
                    connection_id,
                    approvals,
                    opened_with.as_deref(),
                    Some(prompter),
                    &cancel,
                )?;
                write.cancel_server_process(pid, &cancel)
            },
            move |this, result| match result {
                Ok(_) => this.report_success(format!("Cancellation command completed for server process {pid}")),
                Err(error) => this.report_failure("cancel server process", &error),
            },
        );
    }

    pub(crate) fn cancel_selected_process(&mut self, cx: &mut Context<Self>) {
        if !self.grid_is_query
            || !self
                .run_tabs
                .slots
                .get(self.run_tabs.active)
                .is_some_and(|slot| slot.cancel_process)
        {
            self.status = "Open a server sessions or long-running query result to cancel a process".into();
            return;
        }
        let Some((row, _)) = self.active_row_with_names() else {
            self.status = "Select a process row to cancel".into();
            return;
        };
        let driver_id = self.live.as_ref().map_or("", |live| live.driver_id.as_str());
        let pid = activity_process_id(true, driver_id, &row);
        let Some(pid) = pid else {
            self.status = "No process PID found in selected row".into();
            return;
        };
        self.ask_to_cancel_process(pid, cx);
    }
}

fn activity_process_id(is_activity_result: bool, driver_id: &str, row: &[(String, bookie_core::Value)]) -> Option<i64> {
    if !is_activity_result {
        return None;
    }
    let column = match driver_id {
        "postgres" => "pid",
        "mysql" => "id",
        _ => return None,
    };
    row.iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(column))
        .and_then(|(_, value)| match value {
            bookie_core::Value::Int(id) if *id > 0 => Some(*id),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::activity_process_id;
    use bookie_core::Value;

    #[test]
    fn process_cancel_requires_an_activity_result_and_engine_specific_id() {
        let pg_row = vec![("pid".into(), Value::Int(42))];
        assert_eq!(activity_process_id(false, "postgres", &pg_row), None);
        assert_eq!(activity_process_id(true, "postgres", &pg_row), Some(42));

        let mysql_row = vec![("Id".into(), Value::Int(43))];
        assert_eq!(activity_process_id(true, "mysql", &mysql_row), Some(43));
        assert_eq!(activity_process_id(true, "mssql", &pg_row), None);
        assert_eq!(
            activity_process_id(true, "postgres", &[("pid".into(), Value::Int(0))]),
            None
        );
    }
}
