use bookie_app_services::connection_details::short_server_version;
use gpui::Context;

use crate::GridView;

impl GridView {
    pub(crate) fn request_connection_info(&mut self, cx: &mut Context<Self>) {
        self.connection_info = None;
        self.request_table_sizes(cx);
        let Some(session) = self.live.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let query_session = session.clone();
            let info = cx
                .background_executor()
                .spawn(async move { query_session.server_info() })
                .await;
            this.update(cx, |this, cx| {
                if this.is_current_session(&session) {
                    this.connection_info = Some(info);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn request_table_sizes(&mut self, cx: &mut Context<Self>) {
        self.table_sizes = Default::default();
        let Some(session) = self.live.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let query_session = session.clone();
            let sizes = cx
                .background_executor()
                .spawn(async move { query_session.table_sizes() })
                .await;
            this.update(cx, |this, cx| {
                if this.is_current_session(&session) {
                    this.table_sizes = sizes;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn on_table_tab(&self) -> bool {
        matches!(self.tabs.current(), bookie_gpui::shell::Tab::Table(_))
    }

    fn status_origin(&self, cx: &gpui::App) -> String {
        if self.on_table_tab() || self.live.is_none() {
            return self.grid(cx).source.origin();
        }
        self.catalog.connection.clone()
    }

    pub(crate) fn connection_chip_text(&self, cx: &gpui::App) -> String {
        if self.privacy_mode {
            return "Connection".into();
        }
        let origin = self
            .status_origin(cx)
            .split(" · ")
            .filter(|part| !part.starts_with("page order may change") && *part != "snapshot for this load")
            .collect::<Vec<_>>()
            .join(" · ");
        let Some(version) = self.connection_version() else {
            return origin;
        };
        let driver = self.live.as_ref().map(|live| format!("{} · ", live.driver_id));
        match driver.as_deref().and_then(|driver| origin.strip_prefix(driver)) {
            Some(rest) => format!("{version} · {rest}"),
            None => format!("{version} · {origin}"),
        }
    }

    pub(crate) fn connection_tooltip(&self, cx: &gpui::App) -> String {
        let origin = if self.privacy_mode {
            "Connection".into()
        } else {
            self.status_origin(cx)
        };
        let Some(info) = self.connection_info.as_ref() else {
            return origin;
        };
        let details = match &info.details {
            Some(details) => {
                connection_details_tooltip(details, info.version.as_deref(), info.round_trip, self.privacy_mode)
            }
            None if self.privacy_mode => String::new(),
            None => [
                info.version.as_ref().map(|version| format!("Server: {version}")),
                info.round_trip
                    .map(|round_trip| format!("Round trip: {} ms", round_trip.as_millis())),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n"),
        };
        if details.is_empty() {
            origin
        } else {
            format!("{origin}\n{details}")
        }
    }

    fn connection_version(&self) -> Option<String> {
        self.connection_info
            .as_ref()
            .and_then(|info| info.version.as_deref())
            .map(short_server_version)
            .filter(|version| !version.is_empty())
    }
}

fn connection_details_tooltip(
    details: &bookie_app_services::connection_details::ConnectionDetails,
    server_version: Option<&str>,
    round_trip: Option<std::time::Duration>,
    privacy: bool,
) -> String {
    let mut lines = Vec::new();
    if !privacy {
        if let Some(version) = server_version.map(str::trim).filter(|version| !version.is_empty()) {
            lines.push(format!("Server: {version}"));
        }
        if !details.endpoint.is_empty() {
            lines.push(format!("Address: {}", details.endpoint));
        }
        if !details.database.is_empty() {
            lines.push(format!("Database: {}", details.database));
        }
    }
    lines.push(match details.ssh_hops {
        0 => "SSH: none".to_string(),
        1 => "SSH: 1 hop".to_string(),
        hops => format!("SSH: {hops} hops"),
    });
    lines.push(format!("TLS: {}", details.tls));
    if let Some(round_trip) = round_trip {
        lines.push(format!("Round trip: {} ms", round_trip.as_millis()));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_details_tooltip_keeps_the_displayed_fields() {
        let details = bookie_app_services::connection_details::ConnectionDetails {
            endpoint: "db.example:5432".into(),
            database: "app".into(),
            ssh_hops: 2,
            tls: "Verify CA".into(),
        };
        assert_eq!(
            connection_details_tooltip(
                &details,
                Some("PostgreSQL 16"),
                Some(std::time::Duration::from_millis(12)),
                false,
            ),
            "Server: PostgreSQL 16\nAddress: db.example:5432\nDatabase: app\nSSH: 2 hops\nTLS: Verify CA\nRound trip: 12 ms"
        );
        let file = bookie_app_services::connection_details::ConnectionDetails {
            endpoint: String::new(),
            database: "/tmp/app.db".into(),
            ssh_hops: 0,
            tls: "Not used".into(),
        };
        assert_eq!(
            connection_details_tooltip(&file, None, None, false),
            "Database: /tmp/app.db\nSSH: none\nTLS: Not used"
        );
    }
}
