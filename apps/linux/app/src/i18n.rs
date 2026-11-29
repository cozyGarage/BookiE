use gettextrs::{LocaleCategory, bind_textdomain_codeset, bindtextdomain, setlocale, textdomain};

pub(crate) use bookie_app_services::tr;

pub const DOMAIN: &str = "bookie";

pub fn init() {
    unsafe {
        setlocale(LocaleCategory::LcAll, "");
    }
    let dir = locale_dir();
    if let Err(e) = bindtextdomain(DOMAIN, dir) {
        tracing::debug!(error = %e, "bindtextdomain failed; falling back to msgid");
    }
    if let Err(e) = bind_textdomain_codeset(DOMAIN, "UTF-8") {
        tracing::debug!(error = %e, "bind_textdomain_codeset failed");
    }
    if let Err(e) = textdomain(DOMAIN) {
        tracing::debug!(error = %e, "textdomain failed");
    }
    bookie_app_services::i18n::install(bookie_app_services::i18n::Translator {
        singular: |source| gettextrs::gettext(source),
        plural: |one, many, count| gettextrs::ngettext(one, many, count),
    });
}

fn locale_dir() -> String {
    if let Ok(d) = std::env::var("BOOKIE_LOCALEDIR") {
        return d;
    }
    if std::path::Path::new("/app/share/locale").is_dir() {
        return "/app/share/locale".into();
    }
    "/usr/share/locale".into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn plural_messages_choose_the_form_for_the_count() {
        assert_eq!(
            bookie_app_services::trn!("Delete {n} row?", "Delete {n} rows?", 1usize),
            "Delete {n} row?"
        );
        assert_eq!(
            bookie_app_services::trn!("Delete {n} row?", "Delete {n} rows?", 2usize),
            "Delete {n} rows?"
        );
        assert_eq!(
            bookie_app_services::trn!("Delete {n} row?", "Delete {n} rows?", usize::MAX),
            "Delete {n} rows?"
        );
    }
}
