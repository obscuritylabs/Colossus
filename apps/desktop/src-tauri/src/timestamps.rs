use std::cmp::Ordering;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Order RFC 3339 instants, including fractions and equivalent offset spellings.
/// Unparseable dates in older cache records sort first in text order.
pub(crate) fn compare(left: &str, right: &str) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    match (
        OffsetDateTime::parse(left, &Rfc3339),
        OffsetDateTime::parse(right, &Rfc3339),
    ) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        (Err(_), Err(_)) => left.cmp(right),
        (Err(_), Ok(_)) => Ordering::Less,
        (Ok(_), Err(_)) => Ordering::Greater,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_dates_and_valid_offsets_form_a_total_order() {
        let invalid = "2026-01-01T09:45:bad";
        let earlier = "2026-01-01T10:00:00+01:00";
        let later = "2026-01-01T09:30:00Z";
        assert!(compare(invalid, earlier).is_lt());
        assert!(compare(earlier, later).is_lt());
        assert!(compare(invalid, later).is_lt());
        assert!(compare(invalid, "unknown").is_lt());
        assert!(compare(earlier, "2026-01-01T09:00:00.000000000Z").is_eq());
    }
}
