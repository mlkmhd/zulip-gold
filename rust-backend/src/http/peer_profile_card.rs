//! Wire projection for an already authorized peer-profile snapshot.
//!
//! The reader must apply Django-compatible target selection, mask delivery
//! email and resolve avatars before calling this serializer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct ProfileField {
    value: String,
    #[serde(default, deserialize_with = "present")]
    rendered_value: Option<Option<String>>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl Serialize for ProfileField {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Field<'a> {
            value: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            rendered_value: Option<&'a Option<String>>,
        }
        Field {
            value: &self.value,
            rendered_value: self.rendered_value.as_ref(),
        }
        .serialize(serializer)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ProfileCard {
    pub email: String,
    pub user_id: i32,
    pub avatar_source: String,
    pub avatar_version: i16,
    pub is_admin: bool,
    pub is_owner: bool,
    pub is_guest: bool,
    pub role: i16,
    pub is_bot: bool,
    pub full_name: String,
    pub timezone: String,
    pub is_active: bool,
    pub date_joined: String,
    pub delivery_email: Option<String>,
    pub is_imported_stub: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_deleted: bool,
    pub avatar_url: Option<String>,
    #[serde(flatten)]
    pub bot: Option<BotCard>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_data: Option<BTreeMap<i64, ProfileField>>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BotCard {
    pub bot_type: Option<i16>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_system_bot: bool,
    pub bot_owner_id: Option<i32>,
}

pub fn success_body(card: &ProfileCard) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    struct Payload<'a> {
        result: &'static str,
        msg: &'static str,
        user: &'a ProfileCard,
    }

    let mut body = serde_json::to_vec(&Payload {
        result: "success",
        msg: "",
        user: card,
    })?;
    body.push(b'\n');
    Ok(body)
}
