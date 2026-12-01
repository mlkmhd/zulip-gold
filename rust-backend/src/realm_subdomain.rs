//! Availability policy shared by Django and the standalone PostgreSQL proof.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    Available,
    Unavailable,
    ExtremalDash,
    BadCharacter,
    TooShort,
    Reserved,
}

impl Availability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unavailable => "unavailable",
            Self::ExtremalDash => "extremal dash",
            Self::BadCharacter => "bad character",
            Self::TooShort => "too short",
            Self::Reserved => "reserved",
        }
    }

    pub(crate) fn from_available(available: bool) -> Self {
        if available {
            Self::Available
        } else {
            Self::Unavailable
        }
    }
}

pub(crate) enum Gate {
    Ready(Availability),
    Root,
    Lookup,
}

pub(crate) fn classify(name: &str, root: &str) -> Option<Gate> {
    if name == root {
        return Some(Gate::Root);
    }
    if name.is_empty() {
        return None;
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Some(Gate::Ready(Availability::ExtremalDash));
    }
    // Python re.match with a trailing '$' allows one final newline.
    let syntax = name.strip_suffix('\n').unwrap_or(name);
    if !syntax
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Some(Gate::Ready(Availability::BadCharacter));
    }
    if name.len() < 3 {
        return Some(Gate::Ready(Availability::TooShort));
    }
    Some(Gate::Lookup)
}

pub(crate) fn decide_lookup<E>(
    occupied: bool,
    allow_reserved: bool,
    reserved: impl FnOnce() -> Result<bool, E>,
) -> Result<Availability, E> {
    if occupied {
        return Ok(Availability::Unavailable);
    }
    if reserved()? && !allow_reserved {
        return Ok(Availability::Reserved);
    }
    Ok(Availability::Available)
}

#[derive(Clone, Copy)]
pub(crate) enum ReservationSet {
    Zulip,
    Generic,
}

pub(crate) fn is_reserved<E>(
    name: &str,
    configured_name: impl FnOnce() -> Result<bool, E>,
    mut contains: impl FnMut(ReservationSet, &str) -> Result<bool, E>,
    corporate: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    if configured_name()? {
        return Ok(true);
    }
    let singular = name.strip_suffix('s');
    for group in [ReservationSet::Zulip, ReservationSet::Generic] {
        if contains(group, name)? {
            return Ok(true);
        }
        if let Some(singular) = singular
            && contains(group, singular)?
        {
            return Ok(true);
        }
    }
    Ok(corporate()? && (name.contains("zulip") || name.contains("kandra")))
}

#[cfg(feature = "http")]
mod database {
    use std::{collections::HashSet, convert::Infallible};

    use tokio_postgres::{Client, Error};

    use super::{Availability, Gate, ReservationSet, classify, decide_lookup, is_reserved};

    pub struct ReservationInputs<'a> {
        pub root_landing_page: bool,
        pub social_auth_name: Option<&'a str>,
        pub self_hosting_management_name: Option<&'a str>,
        pub corporate: bool,
        pub zulip_names: &'a HashSet<String>,
        pub generic_names: &'a HashSet<String>,
    }

    async fn occupied(client: &Client, name: &str) -> Result<bool, Error> {
        let row = client
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM zulip.zerver_realm WHERE string_id = $1)",
                &[&name],
            )
            .await?;
        row.try_get(0)
    }

    /// Read against an existing connection. This function is not an HTTP handler.
    pub async fn read_availability(
        client: &Client,
        name: &str,
        allow_reserved: bool,
        inputs: &ReservationInputs<'_>,
    ) -> Result<Availability, Error> {
        let gate = classify(name, "").expect("empty name always selects the root");
        match gate {
            Gate::Ready(outcome) => Ok(outcome),
            Gate::Root => Ok(Availability::from_available(
                !inputs.root_landing_page && !occupied(client, name).await?,
            )),
            Gate::Lookup => {
                let exists = occupied(client, name).await?;
                Ok(decide_lookup(exists, allow_reserved, || {
                    is_reserved(
                        name,
                        || {
                            Ok::<_, Infallible>(
                                inputs.social_auth_name == Some(name)
                                    || inputs.self_hosting_management_name == Some(name),
                            )
                        },
                        |group, candidate| {
                            Ok(match group {
                                ReservationSet::Zulip => inputs.zulip_names.contains(candidate),
                                ReservationSet::Generic => inputs.generic_names.contains(candidate),
                            })
                        },
                        || Ok(inputs.corporate),
                    )
                })
                .unwrap_or_else(|never| match never {}))
            }
        }
    }
}

#[cfg(feature = "http")]
pub use database::{ReservationInputs, read_availability};
