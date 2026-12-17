#[derive(Clone, Copy)]
pub(crate) enum Property {
    HomeView,
    Muted,
    Color,
    Desktop,
    Audible,
    Push,
    Email,
    Pinned,
    WildcardMentions,
}

impl Property {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "in_home_view" => Self::HomeView,
            "is_muted" => Self::Muted,
            "color" => Self::Color,
            "desktop_notifications" => Self::Desktop,
            "audible_notifications" => Self::Audible,
            "push_notifications" => Self::Push,
            "email_notifications" => Self::Email,
            "pin_to_top" => Self::Pinned,
            "wildcard_mentions_notify" => Self::WildcardMentions,
            _ => return None,
        })
    }

    #[cfg(feature = "http")]
    pub fn database_name(self) -> &'static str {
        match self {
            Self::HomeView | Self::Muted => "is_muted",
            Self::Color => "color",
            Self::Desktop => "desktop_notifications",
            Self::Audible => "audible_notifications",
            Self::Push => "push_notifications",
            Self::Email => "email_notifications",
            Self::Pinned => "pin_to_top",
            Self::WildcardMentions => "wildcard_mentions_notify",
        }
    }

    pub fn muted_value(self, input: bool) -> Option<bool> {
        match self {
            Self::HomeView => Some(!input),
            Self::Muted => Some(input),
            _ => None,
        }
    }
}
