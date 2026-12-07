use bookie_app_services::snippets::{Snippet, SnippetStore};

use crate::*;

enum SnippetChange {
    Save(String, String),
    Delete(String),
}

fn apply(change: &SnippetChange) -> Result<(String, Vec<Snippet>), String> {
    let store = SnippetStore::open().ok_or_else(|| "The snippet file location is not available".to_string())?;
    let message = match change {
        SnippetChange::Save(name, body) => {
            let replaced = store.get(name).is_some();
            store.save(name, body)?;
            let verb = if replaced { "Replaced" } else { "Saved" };
            format!("{verb} snippet \u{201c}{name}\u{201d}")
        }
        SnippetChange::Delete(name) => {
            if !store.delete(name)? {
                return Err(format!("There is no snippet named \u{201c}{name}\u{201d}"));
            }
            format!("Deleted snippet \u{201c}{name}\u{201d}")
        }
    };
    store.flush()?;
    Ok((message, store.list()))
}

impl GridView {
    pub(crate) fn save_editor_as_snippet(&mut self, name: &str, cx: &mut Context<Self>) {
        let body = self.sql_input(cx).read(cx).value().to_string();
        if body.trim().is_empty() {
            self.status = "Type some SQL first, then save it as a snippet".into();
            cx.notify();
            return;
        }
        self.change_snippets(SnippetChange::Save(name.to_string(), body), cx);
    }

    pub(crate) fn delete_snippet_named(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_snippets(SnippetChange::Delete(name.to_string()), cx);
    }

    fn change_snippets(&mut self, change: SnippetChange, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { apply(&change) }).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok((message, snippets)) => {
                        view.sql_snippets = Some(snippets);
                        view.status.clone_from(&message);
                        view.notices.push(message, crate::notifications::NoticeKind::Success);
                    }
                    Err(message) => view.report_failure("change the snippet", &message),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    fn snippet_body(
        view: &gpui::Entity<crate::GridView>,
        cx: &mut gpui::VisualTestContext,
        name: &str,
    ) -> Option<String> {
        view.read_with(cx, |view, _| {
            view.sql_snippets
                .as_ref()?
                .iter()
                .find(|snippet| snippet.name == name)
                .map(|snippet| snippet.body.clone())
        })
    }

    #[gpui::test]
    fn the_editor_text_saves_replaces_and_deletes_as_a_named_snippet(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let name = format!("edit-test-{}", std::process::id());

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value("   ", window, cx));
                view.save_editor_as_snippet(&name, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(snippet_body(&view, cx, &name), None, "an empty editor saves nothing");
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("Type some SQL"), "{}", view.status)
        });

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
                view.save_editor_as_snippet(&name, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(snippet_body(&view, cx, &name).as_deref(), Some("SELECT 1"));
        view.read_with(cx, |view, _| {
            assert!(view.status.starts_with("Saved snippet"), "{}", view.status)
        });

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value("SELECT 2", window, cx));
                view.save_editor_as_snippet(&name, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(snippet_body(&view, cx, &name).as_deref(), Some("SELECT 2"));
        view.read_with(cx, |view, _| {
            assert!(view.status.starts_with("Replaced snippet"), "{}", view.status)
        });

        cx.update(|_, cx| view.update(cx, |view, cx| view.delete_snippet_named(&name, cx)));
        cx.run_until_parked();
        assert_eq!(snippet_body(&view, cx, &name), None, "the deleted snippet is gone");
        view.read_with(cx, |view, _| {
            assert!(view.status.starts_with("Deleted snippet"), "{}", view.status)
        });
    }
}
