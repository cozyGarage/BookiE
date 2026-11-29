use std::sync::OnceLock;

pub struct Translator {
    pub singular: fn(&str) -> String,
    pub plural: fn(&str, &str, u32) -> String,
}

static TRANSLATOR: OnceLock<Translator> = OnceLock::new();

pub fn install(translator: Translator) {
    let _ = TRANSLATOR.set(translator);
}

pub fn message(source: &str) -> String {
    TRANSLATOR
        .get()
        .map_or_else(|| source.to_owned(), |translator| (translator.singular)(source))
}

pub fn plural(one: &str, many: &str, count: u32) -> String {
    TRANSLATOR.get().map_or_else(
        || if count == 1 { one } else { many }.to_owned(),
        |translator| (translator.plural)(one, many, count),
    )
}

#[macro_export]
macro_rules! tr {
    ($s:expr $(,)?) => {
        $crate::i18n::message($s)
    };
}

#[macro_export]
macro_rules! trn {
    ($one:expr, $many:expr, $n:expr $(,)?) => {
        $crate::i18n::plural($one, $many, u32::try_from($n).unwrap_or(u32::MAX))
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn source_messages_work_without_a_frontend() {
        assert_eq!(crate::tr!("message"), "message");
        assert_eq!(crate::trn!("one row", "many rows", 1usize), "one row");
        assert_eq!(crate::trn!("one row", "many rows", 0usize), "many rows");
        assert_eq!(crate::trn!("one row", "many rows", usize::MAX), "many rows");
    }
}
