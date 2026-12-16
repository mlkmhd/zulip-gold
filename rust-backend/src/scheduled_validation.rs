#[cfg(any(feature = "python", test))]
const MICROS_PER_SECOND: i64 = 1_000_000;
const FIRST_DATETIME_SECOND: i64 = -62_135_596_800;
const LAST_DATETIME_SECOND: i64 = 253_402_300_799;

pub(crate) fn delivery_time_is_in_range(timestamp: i64) -> bool {
    (FIRST_DATETIME_SECOND..=LAST_DATETIME_SECOND).contains(&timestamp)
}

#[cfg(any(feature = "python", test))]
pub(crate) fn delivery_time_is_future(timestamp: i64, now_microseconds: i64) -> Option<bool> {
    // Out-of-range integers keep the datetime conversion errors of the caller.
    delivery_time_is_in_range(timestamp).then(|| timestamp * MICROS_PER_SECOND > now_microseconds)
}

#[cfg(any(feature = "python", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RecipientKind {
    Channel,
    Direct,
}

#[cfg(any(feature = "python", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RecipientError {
    InvalidType,
    ChannelList,
    DirectInteger,
    EmptyDirectList,
}

#[cfg(any(feature = "python", test))]
pub(crate) fn classify_recipient(
    message_type: &str,
    list_length: Option<usize>,
) -> Result<RecipientKind, RecipientError> {
    match (message_type, list_length) {
        ("channel" | "stream", None) => Ok(RecipientKind::Channel),
        ("channel" | "stream", Some(_)) => Err(RecipientError::ChannelList),
        ("direct" | "private", None) => Err(RecipientError::DirectInteger),
        ("direct" | "private", Some(0)) => Err(RecipientError::EmptyDirectList),
        ("direct" | "private", Some(_)) => Ok(RecipientKind::Direct),
        _ => Err(RecipientError::InvalidType),
    }
}

#[cfg(feature = "python")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PatchHeaderError {
    NothingToChange,
    RecipientRequired,
    TopicRequired,
}

/// Classify the presence of already parsed edit fields, not recipient ownership or shape.
#[cfg(feature = "python")]
pub(crate) fn classify_patch_header(
    message_type: Option<&str>,
    has_recipient: bool,
    has_topic: bool,
    has_content: bool,
    has_delivery_time: bool,
) -> Option<Result<Option<RecipientKind>, PatchHeaderError>> {
    let Some(message_type) = message_type else {
        return Some(
            if has_recipient || has_topic || has_content || has_delivery_time {
                Ok(None)
            } else {
                Err(PatchHeaderError::NothingToChange)
            },
        );
    };
    let kind = match message_type {
        "channel" | "stream" => RecipientKind::Channel,
        "direct" | "private" => RecipientKind::Direct,
        _ => return None,
    };
    Some(if !has_recipient {
        Err(PatchHeaderError::RecipientRequired)
    } else if kind == RecipientKind::Channel && !has_topic {
        Err(PatchHeaderError::TopicRequired)
    } else {
        Ok(Some(kind))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_the_delivery_second_with_microsecond_precision() {
        assert_eq!(delivery_time_is_future(3, 2_999_999), Some(true));
        assert_eq!(delivery_time_is_future(3, 3_000_000), Some(false));
        assert_eq!(delivery_time_is_future(3, 3_000_001), Some(false));
        assert_eq!(delivery_time_is_future(-1, -1_000_001), Some(true));
        assert_eq!(delivery_time_is_future(-1, -1_000_000), Some(false));
        assert_eq!(
            delivery_time_is_future(FIRST_DATETIME_SECOND, 0),
            Some(false)
        );
        assert_eq!(delivery_time_is_future(LAST_DATETIME_SECOND, 0), Some(true));
        assert_eq!(delivery_time_is_future(FIRST_DATETIME_SECOND - 1, 0), None);
        assert_eq!(delivery_time_is_future(LAST_DATETIME_SECOND + 1, 0), None);
        assert_eq!(delivery_time_is_future(i64::MIN, 0), None);
        assert_eq!(delivery_time_is_future(i64::MAX, 0), None);
    }

    #[test]
    fn recognizes_aliases_and_checks_recipient_shape() {
        for message_type in ["channel", "stream"] {
            assert_eq!(
                classify_recipient(message_type, None),
                Ok(RecipientKind::Channel)
            );
            assert_eq!(
                classify_recipient(message_type, Some(0)),
                Err(RecipientError::ChannelList)
            );
            assert_eq!(
                classify_recipient(message_type, Some(1)),
                Err(RecipientError::ChannelList)
            );
        }
        for message_type in ["direct", "private"] {
            assert_eq!(
                classify_recipient(message_type, Some(2)),
                Ok(RecipientKind::Direct)
            );
            assert_eq!(
                classify_recipient(message_type, None),
                Err(RecipientError::DirectInteger)
            );
            assert_eq!(
                classify_recipient(message_type, Some(0)),
                Err(RecipientError::EmptyDirectList)
            );
        }
        assert_eq!(
            classify_recipient("Direct", Some(1)),
            Err(RecipientError::InvalidType)
        );
    }

    #[cfg(feature = "python")]
    #[test]
    fn keeps_patch_header_error_precedence_and_aliases() {
        use PatchHeaderError::*;
        assert_eq!(
            classify_patch_header(None, false, false, false, false),
            Some(Err(NothingToChange))
        );
        assert_eq!(
            classify_patch_header(None, false, false, true, false),
            Some(Ok(None))
        );
        assert_eq!(
            classify_patch_header(Some("channel"), false, false, false, false),
            Some(Err(RecipientRequired))
        );
        assert_eq!(
            classify_patch_header(Some("stream"), true, false, false, false),
            Some(Err(TopicRequired))
        );
        assert_eq!(
            classify_patch_header(Some("channel"), true, true, false, false),
            Some(Ok(Some(RecipientKind::Channel)))
        );
        assert_eq!(
            classify_patch_header(Some("direct"), true, false, false, false),
            Some(Ok(Some(RecipientKind::Direct)))
        );
        assert_eq!(
            classify_patch_header(Some("unknown"), true, true, false, false),
            None
        );
    }
}
