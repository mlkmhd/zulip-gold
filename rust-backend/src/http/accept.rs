use std::cmp::Reverse;

// Django chooses the most specific accepted range for each response type,
// then compares their quality, specificity, and order in the Accept header.
pub(super) fn preference(accept: &str, content_type: &str) -> Option<(u16, u8, Reverse<usize>)> {
    let (main_type, sub_type) = content_type.split_once('/')?;
    accept
        .split(',')
        .enumerate()
        .filter_map(|(index, range)| {
            let mut parts = range.split(';');
            let (main, sub) = parts.next()?.trim().split_once('/')?;
            if !(main == "*" || main.eq_ignore_ascii_case(main_type))
                || !(sub == "*" || sub.eq_ignore_ascii_case(sub_type))
            {
                return None;
            }
            let specificity = if main == "*" {
                0
            } else if sub == "*" {
                1
            } else {
                2
            };
            let mut quality = 1.0;
            for parameter in parts {
                if let Some((name, value)) = parameter.trim().split_once('=') {
                    if !name.trim().eq_ignore_ascii_case("q") {
                        return None;
                    }
                    quality = value.trim().trim_matches('"').parse::<f64>().unwrap_or(1.0);
                }
            }
            if !(0.0..=1.0).contains(&quality) {
                quality = 1.0;
            }
            let quality = (1000.0 * quality).round_ties_even() as u16;
            (quality > 0).then_some((specificity, quality, Reverse(index)))
        })
        .max()
        .map(|(specificity, quality, index)| (quality, specificity, index))
}
