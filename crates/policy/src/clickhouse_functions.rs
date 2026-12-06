use std::collections::HashSet;
use std::sync::OnceLock;

const PURE_FUNCTIONS: &str = include_str!("clickhouse_functions.txt");
const AGGREGATE_FUNCTIONS: &str = include_str!("clickhouse_aggregate_functions.txt");
const AGGREGATE_COMBINATORS: &[&str] = &[
    "ArgMax",
    "ArgMin",
    "Array",
    "Distinct",
    "ForEach",
    "If",
    "Map",
    "Merge",
    "Null",
    "OrDefault",
    "OrNull",
    "Resample",
    "SimpleState",
    "State",
];
const PURE_TABLE_FUNCTIONS: &[&str] = &["NUMBERS", "NUMBERS_MT"];

struct Catalog {
    exact: HashSet<&'static str>,
    folded: HashSet<String>,
}

impl Catalog {
    fn parse(source: &'static str) -> Self {
        let mut catalog = Self {
            exact: HashSet::new(),
            folded: HashSet::new(),
        };
        for line in source.split_whitespace() {
            match line.strip_prefix('~') {
                Some(name) => {
                    catalog.folded.insert(name.to_ascii_lowercase());
                }
                None => {
                    catalog.exact.insert(line);
                }
            }
        }
        catalog
    }

    fn contains(&self, name: &str) -> bool {
        self.exact.contains(name) || self.folded.contains(&name.to_ascii_lowercase())
    }
}

fn catalog(source: &'static str, cell: &'static OnceLock<Catalog>) -> &'static Catalog {
    cell.get_or_init(|| Catalog::parse(source))
}

fn is_aggregate_with_combinators(name: &str) -> bool {
    static AGGREGATES: OnceLock<Catalog> = OnceLock::new();
    let aggregates = catalog(AGGREGATE_FUNCTIONS, &AGGREGATES);
    let exact_base = |base: &str| aggregates.exact.contains(base) || aggregates.folded.contains(base);
    fn strip(name: &str, exact_base: &dyn Fn(&str) -> bool) -> bool {
        AGGREGATE_COMBINATORS.iter().any(|combinator| {
            name.strip_suffix(combinator)
                .is_some_and(|base| !base.is_empty() && (exact_base(base) || strip(base, exact_base)))
        })
    }
    aggregates.contains(name) || strip(name, &exact_base)
}

pub(crate) fn is_known_pure_function(name: &str) -> bool {
    static PURE: OnceLock<Catalog> = OnceLock::new();
    catalog(PURE_FUNCTIONS, &PURE).contains(name) || is_aggregate_with_combinators(name)
}

pub(crate) fn is_known_pure_table_function(name: &str) -> bool {
    PURE_TABLE_FUNCTIONS.contains(&name.to_ascii_uppercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::is_known_pure_function;

    #[test]
    fn everyday_analytics_functions_are_pure() {
        for name in [
            "uniq",
            "quantile",
            "toStartOfDay",
            "dateDiff",
            "arrayMap",
            "has",
            "splitByChar",
            "formatReadableSize",
            "countIf",
            "uniqIf",
            "quantileState",
            "sumMergeOrNull",
            "argMaxIf",
            "SUM",
            "Count",
            "LOWER",
        ] {
            assert!(is_known_pure_function(name), "{name}");
        }
    }

    #[test]
    fn functions_with_side_effects_or_outside_access_are_not_pure() {
        for name in [
            "file",
            "dictGet",
            "dictGetString",
            "sleep",
            "sleepEachRow",
            "hasColumnInTable",
            "logTrace",
            "catboostEvaluate",
            "addressToSymbol",
            "filesystemAvailable",
            "url",
            "s3",
            "remote",
            "lengthIf",
            "my_udf",
            "SumIf",
            "ArrayMap",
            "UNIQ",
        ] {
            assert!(!is_known_pure_function(name), "{name}");
        }
    }
}
