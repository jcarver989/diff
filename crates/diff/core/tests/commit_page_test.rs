use clankerdiff_core::format_age;

#[test]
fn ages_are_compact_enough_for_a_column() {
    for (seconds, age) in [
        (5, "now"),
        (60, "1m"),
        (3 * 3600, "3h"),
        (86_400, "1d"),
        (4 * 86_400, "4d"),
        (21 * 86_400, "3w"),
        (60 * 86_400, "2mo"),
        (800 * 86_400, "2y"),
    ] {
        assert_eq!(format_age(seconds), age);
    }
}
