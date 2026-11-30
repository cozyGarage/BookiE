pub use bookie_app_services::column_widths::ColumnWidthStore;

pub fn saved_column_order(names: &[String], saved: &[String]) -> Vec<usize> {
    let mut order: Vec<usize> = Vec::with_capacity(names.len());
    for name in saved {
        let Some(index) = names.iter().position(|candidate| candidate == name) else {
            continue;
        };
        if !order.contains(&index) {
            order.push(index);
        }
    }
    let missing: Vec<usize> = (0..names.len()).filter(|index| !order.contains(index)).collect();
    order.extend(missing);
    order
}

pub fn may_hide(total: usize, already_hidden: usize) -> bool {
    total > 0 && already_hidden + 1 < total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn saved_order_keeps_unknown_and_new_columns_at_the_end() {
        let current = names(&["id", "name", "email", "created"]);
        assert_eq!(saved_column_order(&current, &names(&["email", "id"])), vec![2, 0, 1, 3]);
        assert_eq!(
            saved_column_order(&current, &names(&["gone", "name", "name"])),
            vec![1, 0, 2, 3]
        );
        assert_eq!(saved_column_order(&current, &[]), vec![0, 1, 2, 3]);
    }

    #[test]
    fn at_least_one_column_stays_visible() {
        assert!(!may_hide(0, 0));
        assert!(!may_hide(1, 0));
        assert!(may_hide(2, 0));
        assert!(!may_hide(2, 1));
        assert!(may_hide(3, 1));
        assert!(!may_hide(3, 2));
        assert!(!may_hide(3, 3));
        assert!(may_hide(5, 3));
        assert!(!may_hide(5, 4));
    }
}
