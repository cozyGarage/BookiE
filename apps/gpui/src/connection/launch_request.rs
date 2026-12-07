use std::ffi::OsString;
use std::path::{Path, PathBuf};

use bookie_app_services::open_request::{OpenRejection, OpenablePath, classify_openable};
use bookie_app_services::sql_file::read_sql_file;

use super::external_open_requests::Inbox;
use crate::*;

pub(crate) fn subscribe_external_requests(
    view: &Entity<GridView>,
    inbox: Inbox,
    receiver: async_channel::Receiver<Vec<OsString>>,
    cx: &mut App,
) {
    view.update(cx, |_, cx| {
        cx.spawn(async move |this, cx| {
            while let Ok(arguments) = receiver.recv().await {
                let _ = this.update(cx, |view, cx| {
                    cx.activate(true);
                    if let Some(request) = launch_request(&arguments) {
                        view.handle_external_launch_request(request, cx);
                    }
                });
                if inbox.overflowed() {
                    let _ = this.update(cx, |view, cx| {
                        view.status = "Some open requests could not be queued; reopen those files".into();
                        cx.activate(true);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    });
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LaunchRequest {
    Database(PathBuf),
    SqlScript(PathBuf),
    ConnectionUrl(String),
}

fn is_connection_url(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
    })
}

fn refusal(rejection: OpenRejection) -> String {
    match rejection {
        OpenRejection::Missing(path) => format!("{} does not exist", path.display()),
        OpenRejection::NotADatabase(path) => {
            format!("{} is not a SQLite or DuckDB database or a .sql script", path.display())
        }
        OpenRejection::NonUtf8Path(path) => format!("The path {} is not valid text", path.display()),
    }
}

const LAUNCH_PASSWORD_NOTICE: &str = "The launch URL contained a password. It was not used, because other local users can read command-line arguments. Enter the password here, then save";

pub(crate) fn launch_request(args: &[OsString]) -> Option<Result<LaunchRequest, String>> {
    let mut before_separator = true;
    let mut inputs = args.iter().filter(|arg| {
        if before_separator && *arg == "--" {
            before_separator = false;
            return false;
        }
        !before_separator || !arg.to_string_lossy().starts_with('-')
    });
    let arg = inputs.next()?;
    if inputs.next().is_some() {
        return Some(Err("Open one file or connection URL at a time".into()));
    }
    let path = match arg
        .to_str()
        .and_then(|text| text.split_once(':').map(|(scheme, rest)| (scheme, rest, text)))
    {
        Some((scheme, rest, text)) if scheme.eq_ignore_ascii_case("file") => {
            if !rest.starts_with('/') || rest.contains('\\') {
                return Some(Err("Open a local file URL with an absolute slash-separated path".into()));
            }
            let Some(path) = url::Url::parse(text).ok().and_then(|url| {
                if url.host_str().is_some() || url.query().is_some() || url.fragment().is_some() {
                    return None;
                }
                url.to_file_path().ok()
            }) else {
                return Some(Err("Open a local file URL without a query or fragment".into()));
            };
            path
        }
        Some((_, _, text)) if is_connection_url(text) => return Some(Ok(LaunchRequest::ConnectionUrl(text.into()))),
        _ => PathBuf::from(arg),
    };
    Some(match classify_openable(&path) {
        Ok(OpenablePath::Database(file)) => Ok(LaunchRequest::Database(file.path().to_path_buf())),
        Ok(OpenablePath::SqlScript(path)) => Ok(LaunchRequest::SqlScript(path)),
        Err(rejection) => Err(refusal(rejection)),
    })
}

pub(crate) fn apply_launch_options(view: &mut GridView, prototype_table_loaded: bool, cx: &mut Context<GridView>) {
    view.search.origin = crate::launch_origin();
    if prototype_table_loaded {
        return;
    }
    if let Some(request) = launch_request(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        view.handle_launch_request(request, cx);
    }
}

impl GridView {
    fn handle_external_launch_request(&mut self, request: Result<LaunchRequest, String>, cx: &mut Context<Self>) {
        if matches!(
            &request,
            Ok(LaunchRequest::Database(_) | LaunchRequest::ConnectionUrl(_))
        ) && (self.connection_form.open || self.connection_form.saving || self.connection_form.testing)
        {
            self.status = "Finish or cancel the connection form before opening another database or connection".into();
            cx.notify();
            return;
        }
        self.handle_launch_request(request, cx);
    }

    pub(crate) fn handle_launch_request(&mut self, request: Result<LaunchRequest, String>, cx: &mut Context<Self>) {
        match request {
            Ok(LaunchRequest::Database(path)) => self.open_launch_database(&path, cx),
            Ok(LaunchRequest::SqlScript(path)) => self.open_launch_script(path, cx),
            Ok(LaunchRequest::ConnectionUrl(url)) => {
                self.reset_connection_form(cx);
                self.open_connection_dialog(cx);
                self.fill_from_connection_url(&url, cx);
                if !self.connection_form.password.read(cx).content().is_empty() {
                    self.connection_form
                        .password
                        .update(cx, |input, cx| input.set_content("", cx));
                    self.connection_form.status = LAUNCH_PASSWORD_NOTICE.into();
                }
            }
            Err(message) => {
                self.status = message;
                cx.notify();
            }
        }
    }

    fn open_launch_database(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Ok(file) = bookie_app_services::open_request::classify_file(path) else {
            self.status = format!("{} is not a SQLite or DuckDB database", path.display());
            cx.notify();
            return;
        };
        let known = self
            .connections
            .iter()
            .find(|saved| saved.driver_id == file.driver_id() && saved.location.database == file.database_path())
            .map(|saved| saved.id);
        if let Some(id) = known {
            self.connect(bookie_gpui::live::Origin::Saved(id.to_string()), cx);
            return;
        }
        if self.privacy_mode {
            self.status = "Turn off privacy mode to open a new database file".into();
            cx.notify();
            return;
        }
        let draft =
            bookie_app_services::connection_save::draft_for_database_file(&drivers_registry::default_registry(), &file);
        self.fill_connection_form(draft, cx);
        self.save_connection_with_open(true, cx);
    }

    fn open_launch_script(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.search.sql_file.launch_read_pending || self.search.sql_file.opened.is_some() {
            self.status = "A SQL file is already being opened; try again after it completes".into();
            cx.notify();
            return;
        }
        self.search.sql_file.launch_read_pending = true;
        self.status = "Reading…".into();
        let shown = path.display().to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { read_sql_file(&path).map(|file| file.text) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.search.sql_file.launch_read_pending = false;
                this.status = match result {
                    Ok(text) => {
                        this.search.sql_file.opened = Some(text);
                        if this.live.is_none() {
                            format!("Opened {shown}. Connect to a database to run it")
                        } else {
                            format!("Opened {shown}")
                        }
                    }
                    Err(message) => message,
                };
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_argument_or_only_flags_open_nothing() {
        assert!(launch_request(&args(&[])).is_none());
        assert!(launch_request(&args(&["--verbose"])).is_none());
    }

    #[test]
    fn a_connection_url_is_recognised_and_a_path_is_not_one() {
        assert_eq!(
            launch_request(&args(&["postgres://alice@db.example.com/app"])),
            Some(Ok(LaunchRequest::ConnectionUrl(
                "postgres://alice@db.example.com/app".into()
            )))
        );
        assert!(!is_connection_url("/home/me/notes://odd.sql"));
        assert!(!is_connection_url("plain.sqlite"));
        assert!(!is_connection_url("://nothing"));
    }

    #[test]
    fn a_script_a_database_and_a_bad_path_are_told_apart() {
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("report.sql");
        std::fs::write(&script, "SELECT 1;").expect("write");
        assert_eq!(
            launch_request(&[script.clone().into_os_string()]),
            Some(Ok(LaunchRequest::SqlScript(script)))
        );

        let database = directory.path().join("shop.sqlite");
        let mut header = b"SQLite format 3\0".to_vec();
        header.resize(100, 0);
        std::fs::write(&database, header).expect("write");
        assert_eq!(
            launch_request(&[database.clone().into_os_string()]),
            Some(Ok(LaunchRequest::Database(database)))
        );

        let text = directory.path().join("notes.txt");
        std::fs::write(&text, "hello").expect("write");
        let refused = launch_request(&[text.into_os_string()]);
        assert!(
            matches!(&refused, Some(Err(message)) if message.contains("not a SQLite")),
            "{refused:?}"
        );
        let missing = launch_request(&args(&["/definitely/not/here.sqlite"]));
        assert!(
            matches!(&missing, Some(Err(message)) if message.contains("does not exist")),
            "{missing:?}"
        );
    }

    #[test]
    fn a_flag_before_the_path_is_skipped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("a.sql");
        std::fs::write(&script, "SELECT 1;").expect("write");
        let items = vec![OsString::from("--flag"), script.clone().into_os_string()];
        assert_eq!(launch_request(&items), Some(Ok(LaunchRequest::SqlScript(script))));
    }

    #[test]
    fn a_batch_is_reported_before_any_item_is_opened() {
        let items = args(&["postgres://alice@db.example.com/app", "report.sql"]);
        assert!(matches!(launch_request(&items), Some(Err(message)) if message.contains("one file")));
    }

    #[test]
    fn file_urls_use_the_local_file_classifier() {
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("sales #1.sql");
        std::fs::write(&script, "SELECT 1;").expect("write script");
        let url = url::Url::from_file_path(&script).expect("absolute file path");
        assert_eq!(
            launch_request(&args(&[url.as_str()])),
            Some(Ok(LaunchRequest::SqlScript(script)))
        );
        for invalid in [
            "file:report.sql",
            r"file:///tmp\report.sql",
            "file://other.example/report.sql",
            "file:///report.sql?query=1",
            "file:///report.sql#part",
        ] {
            assert!(
                matches!(launch_request(&args(&[invalid])), Some(Err(message)) if message.contains("local file URL"))
            );
        }
    }

    #[test]
    fn an_option_terminator_preserves_a_path_beginning_with_a_dash() {
        assert!(matches!(
            launch_request(&args(&["--", "-missing.sql"])),
            Some(Err(message)) if message.contains("-missing.sql")
        ));
    }

    #[gpui::test]
    fn a_launch_url_opens_the_connection_form_filled_and_a_bad_path_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.handle_launch_request(
                    Ok(LaunchRequest::ConnectionUrl(
                        "postgres://alice@db.example.com:5432/app".into(),
                    )),
                    cx,
                )
            })
        });
        view.read_with(cx, |view, cx| {
            assert!(view.connection_form.open);
            assert_eq!(view.connection_form.draft(cx).host, "db.example.com");
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.handle_launch_request(Err("/nowhere.sqlite does not exist".into()), cx)
            })
        });
        view.read_with(cx, |view, _| assert!(view.status.contains("does not exist")));
    }

    #[gpui::test]
    fn an_external_connection_url_starts_a_new_draft_after_a_save(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.open_connection_dialog(cx);
                view.connection_form
                    .name
                    .update(cx, |input, cx| input.set_content("Saved SQLite profile", cx));
                let id = uuid::Uuid::new_v4();
                assert_eq!(
                    view.finish_connection_save(Ok((id, "Saved SQLite profile".into(), Vec::new(), true)), cx),
                    Some(id)
                );
                assert!(!view.connection_form.open);
                assert_eq!(view.connection_form.draft(cx).id, Some(id));
                view.handle_external_launch_request(
                    Ok(LaunchRequest::ConnectionUrl(
                        "postgres://alice:fixture-password@db.example.com/app".into(),
                    )),
                    cx,
                );
            })
        });
        view.read_with(cx, |view, cx| {
            assert!(view.connection_form.open);
            let draft = view.connection_form.draft(cx);
            assert_eq!(draft.id, None);
            assert_ne!(draft.name, "Saved SQLite profile");
            assert_eq!(draft.database, "app");
            assert!(draft.read_only);
            assert!(view.connection_form.password.read(cx).content().is_empty());
            assert_eq!(view.connection_form.status, LAUNCH_PASSWORD_NOTICE);
        });
    }

    #[gpui::test]
    fn an_external_connection_url_preserves_an_open_connection_draft(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.open_connection_dialog(cx);
                view.connection_form
                    .host
                    .update(cx, |input, cx| input.set_content("draft.example", cx));
                view.handle_external_launch_request(
                    Ok(LaunchRequest::ConnectionUrl("postgres://other@other.example/db".into())),
                    cx,
                );
            })
        });
        view.read_with(cx, |view, cx| {
            assert!(view.connection_form.open);
            assert_eq!(view.connection_form.draft(cx).host, "draft.example");
            assert!(view.status.contains("Finish or cancel"));
        });
    }

    #[gpui::test]
    fn an_external_database_open_preserves_an_open_connection_draft(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let database = directory.path().join("database.sqlite");
        std::fs::write(&database, b"SQLite format 3\0").expect("database header");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.open_connection_dialog(cx);
                view.connection_form
                    .host
                    .update(cx, |input, cx| input.set_content("draft.example", cx));
                view.handle_external_launch_request(Ok(LaunchRequest::Database(database)), cx);
            })
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.connection_form.draft(cx).host, "draft.example");
            assert!(!view.connection_form.saving);
            assert!(view.status.contains("Finish or cancel"));
        });
    }

    #[gpui::test]
    fn a_running_window_routes_an_external_sql_request_to_its_editor(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("external.sql");
        std::fs::write(&script, "SELECT 99;").expect("script");
        let (inbox, receiver) = Inbox::new();
        cx.update(|_, app| subscribe_external_requests(&view, inbox.clone(), receiver, app));
        inbox.enqueue(vec![script.into_os_string()]);
        cx.run_until_parked();
        cx.update(|window, app| {
            view.update(app, |view, app| view.apply_opened_sql(window, app));
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 99;");
        });
    }

    #[gpui::test]
    fn a_running_window_reports_a_batched_external_open(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let (inbox, receiver) = Inbox::new();
        cx.update(|_, app| subscribe_external_requests(&view, inbox.clone(), receiver, app));
        inbox.enqueue(vec!["first.sql".into(), "second.sql".into()]);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.status.contains("Open one file or connection URL at a time"));
            assert!(view.sql_input(cx).read(cx).value().is_empty());
        });
    }

    #[gpui::test]
    fn a_launch_script_is_read_into_the_editor(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("report.sql");
        std::fs::write(&script, "SELECT 42;").expect("write");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.handle_launch_request(Ok(LaunchRequest::SqlScript(script)), cx)
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.apply_opened_sql(window, cx));
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 42;");
            assert!(view.status.starts_with("Opened "), "{}", view.status);
        });
    }

    #[gpui::test]
    fn a_second_launch_script_does_not_replace_the_file_being_read(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let first = directory.path().join("first.sql");
        let second = directory.path().join("second.sql");
        std::fs::write(&first, "SELECT 1;").expect("first script");
        std::fs::write(&second, "SELECT 2;").expect("second script");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.handle_launch_request(Ok(LaunchRequest::SqlScript(first)), cx);
                view.handle_launch_request(Ok(LaunchRequest::SqlScript(second)), cx);
                assert!(view.status.contains("already being opened"));
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.apply_opened_sql(window, cx));
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 1;");
        });
    }

    #[gpui::test]
    fn refusing_a_launch_script_keeps_the_current_tab_and_query_draft(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("report.sql");
        std::fs::write(&script, "SELECT 42;").expect("write");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.set_sql_text("SELECT 'draft';", window, cx);
                view.tabs.open_settings();
                view.handle_launch_request(Ok(LaunchRequest::SqlScript(script)), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.apply_opened_sql(window, cx));
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Settings);
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'draft';");
            assert!(view.status.contains("editor is not empty"), "{}", view.status);
        });
    }

    #[gpui::test]
    fn a_launch_script_shows_in_the_editor_of_a_connected_session(cx: &mut gpui::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("report.sql");
        std::fs::write(&script, "SELECT 7;").expect("write");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.handle_launch_request(Ok(LaunchRequest::SqlScript(script)), cx)
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, cx| {
            assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 7;");
            assert!(!view.status.contains("Connect to a database"), "{}", view.status);
        });
    }
}
