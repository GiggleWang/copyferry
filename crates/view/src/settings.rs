//! Rules of the settings window.

use copyferry_core::protocol::Settings;

/// The usual choices, and the current value in case it was set elsewhere.
pub fn choices<T: Ord + Copy>(usual: &[T], current: T) -> Vec<T> {
    let mut all = usual.to_vec();
    if let Err(place) = all.binary_search(&current) {
        all.insert(place, current);
    }
    all
}

/// Whether entries may disappear as soon as `new` replaces `old`.
pub fn deletes_entries(old: &Settings, new: &Settings) -> bool {
    new.retention_days < old.retention_days
        || new.max_entries < old.max_entries
        || new.max_image_mb < old.max_image_mb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_include_the_current_value() {
        assert_eq!(choices(&[1, 7, 30], 7), [1, 7, 30]);
        assert_eq!(choices(&[1, 7, 30], 9), [1, 7, 9, 30]);
    }

    #[test]
    fn only_lower_limits_delete() {
        let old = Settings {
            retention_days: 7,
            max_entries: 500,
            max_image_mb: 500,
            ignored_apps: vec![],
        };
        let mut new = old.clone();
        assert!(!deletes_entries(&old, &new));
        new.retention_days = 30;
        assert!(!deletes_entries(&old, &new));
        for change in [
            |s: &mut Settings| s.retention_days = 1,
            |s: &mut Settings| s.max_entries = 100,
            |s: &mut Settings| s.max_image_mb = 100,
        ] {
            let mut new = new.clone();
            change(&mut new);
            assert!(deletes_entries(&old, &new));
        }
    }
}
