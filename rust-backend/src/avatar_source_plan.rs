//! Select a non-system avatar presentation from already prepared settings.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AvatarSourcePlan {
    ClientGravatar,
    Stored,
    ServerDefault,
}

pub(crate) fn select(source: &str, client_gravatar: bool) -> AvatarSourcePlan {
    match source {
        "G" if client_gravatar => AvatarSourcePlan::ClientGravatar,
        "U" | "J" => AvatarSourcePlan::Stored,
        _ => AvatarSourcePlan::ServerDefault,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_delegated_and_stored_sources() {
        for source in ["U", "J"] {
            assert_eq!(select(source, true), AvatarSourcePlan::Stored);
            assert_eq!(select(source, false), AvatarSourcePlan::Stored);
        }
        assert_eq!(select("G", true), AvatarSourcePlan::ClientGravatar);
        assert_eq!(select("G", false), AvatarSourcePlan::ServerDefault);
        assert_eq!(select("unknown", true), AvatarSourcePlan::ServerDefault);
    }
}
