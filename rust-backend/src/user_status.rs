pub struct StatusEmoji<'a> {
    pub name: &'a str,
    pub code: &'a str,
    pub reaction_type: &'a str,
}

pub struct UserStatus<'a> {
    pub away: bool,
    pub text: Option<&'a str>,
    pub emoji: Option<StatusEmoji<'a>>,
}

impl<'a> UserStatus<'a> {
    pub fn from_row(
        presence_enabled: bool,
        text: &'a str,
        emoji_name: &'a str,
        emoji_code: &'a str,
        reaction_type: &'a str,
    ) -> Self {
        Self {
            away: !presence_enabled,
            text: (!text.is_empty()).then_some(text),
            emoji: (!emoji_name.is_empty()).then_some(StatusEmoji {
                name: emoji_name,
                code: emoji_code,
                reaction_type,
            }),
        }
    }
}

#[derive(Clone, Copy)]
pub enum StatusUpdateError {
    NoValues,
    MissingEmojiName,
}

pub(crate) enum StatusUpdateAction {
    ClearEmoji,
    KeepValues,
}

pub(crate) fn classify_status_update(
    has_away: bool,
    has_text: bool,
    emoji_name_empty: Option<bool>,
    has_emoji_data: bool,
) -> Result<StatusUpdateAction, StatusUpdateError> {
    if !has_away && !has_text && emoji_name_empty.is_none() {
        return Err(StatusUpdateError::NoValues);
    }
    match emoji_name_empty {
        Some(true) => Ok(StatusUpdateAction::ClearEmoji),
        None if has_emoji_data => Err(StatusUpdateError::MissingEmojiName),
        _ => Ok(StatusUpdateAction::KeepValues),
    }
}

pub fn prepare_status_update<'a>(
    away: Option<bool>,
    status_text: Option<&str>,
    emoji_name: Option<&str>,
    emoji_code: Option<&'a str>,
    emoji_type: Option<&'a str>,
) -> Result<(Option<&'a str>, Option<&'a str>), StatusUpdateError> {
    match classify_status_update(
        away.is_some(),
        status_text.is_some(),
        emoji_name.map(str::is_empty),
        emoji_code.is_some_and(|code| !code.is_empty())
            || emoji_type.is_some_and(|kind| !kind.is_empty()),
    )? {
        StatusUpdateAction::ClearEmoji => Ok((Some(""), Some("unicode_emoji"))),
        StatusUpdateAction::KeepValues => Ok((emoji_code, emoji_type)),
    }
}
