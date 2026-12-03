//! Render public SDK timestamps consistently across transports.

pub(crate) fn format(value: prost_types::Timestamp) -> Option<String> {
    // google.protobuf.Timestamp spans 0001-01-01 through 9999-12-31 UTC.
    if !(-62_135_596_800..=253_402_300_799).contains(&value.seconds)
        || !(0..1_000_000_000).contains(&value.nanos)
    {
        return None;
    }
    Some(value.to_string())
}
