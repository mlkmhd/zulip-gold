//! Offsets for the welcome email series, excluding weekend delivery.

pub(crate) fn delay_days(weekday: u8) -> Option<(u8, u8, u8)> {
    match weekday {
        1 | 7 => Some((2, 4, 8)),
        2 | 3 => Some((2, 6, 8)),
        4 => Some((4, 6, 8)),
        5 => Some((4, 6, 10)),
        6 => Some((2, 4, 6)),
        _ => None,
    }
}
