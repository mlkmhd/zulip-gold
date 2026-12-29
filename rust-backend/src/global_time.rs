// The imported display formats use Python datetime's Gregorian range.

pub(crate) fn validate_components(fields: [u32; 6]) -> Option<[u32; 6]> {
    let [year, month, day, hour, minute, second] = fields;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let leap_year =
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap_year {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=days).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(fields)
}

pub(crate) fn format_local_global_time(fields: [u32; 6]) -> Option<String> {
    let [year, month, day, hour, minute, second] = validate_components(fields)?;
    Some(format!(
        "<time:{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
    ))
}

pub(crate) fn format_utc_components(fields: [u32; 6]) -> Option<String> {
    let mut text = format_local_global_time(fields)?;
    text.push_str("+00:00>");
    Some(text)
}

pub(crate) fn format_unix_global_time(seconds: i64) -> Option<String> {
    // Python datetime's inclusive bounds, 0001-01-01 through 9999-12-31.
    if !(-62_135_596_800..=253_402_300_799).contains(&seconds) {
        return None;
    }
    let second_of_day = seconds.rem_euclid(86_400);
    // The Gregorian calendar repeats every 400 years. Using March as
    // month zero places leap day at the end of its year.
    let march_based_day = seconds.div_euclid(86_400) + 719_468;
    let era = march_based_day / 146_097;
    let day_of_era = march_based_day % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = 400 * era + year_of_era + i64::from(month <= 2);
    format_utc_components([
        u32::try_from(year).ok()?,
        u32::try_from(month).ok()?,
        u32::try_from(day).ok()?,
        u32::try_from(second_of_day / 3_600).ok()?,
        u32::try_from(second_of_day / 60 % 60).ok()?,
        u32::try_from(second_of_day % 60).ok()?,
    ])
}
