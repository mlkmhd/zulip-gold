use tokio_postgres::{Error, Transaction};

use super::ScheduledEmoji;

const REALM: &str = "realm_emoji";
const EXTRA: &str = "zulip_extra_emoji";
const UNICODE: &str = "unicode_emoji";

pub(super) enum InvalidEmoji {
    Unknown(String),
    InvalidCode,
    InvalidName,
    InvalidType,
    InvalidCustom,
    InvalidCustomName,
    Deactivated,
}

impl InvalidEmoji {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "Emoji '{emoji_name}' does not exist",
            Self::InvalidCode => "Invalid emoji code.",
            Self::InvalidName => "Invalid emoji name.",
            Self::InvalidType => "Invalid emoji type.",
            Self::InvalidCustom => "Invalid custom emoji.",
            Self::InvalidCustomName => "Invalid custom emoji name.",
            Self::Deactivated => "This custom emoji has been deactivated.",
        }
    }
}

pub(super) struct EmojiRequest<'a> {
    pub name: &'a str,
    pub code: Option<&'a str>,
    pub reaction_type: Option<&'a str>,
}

impl EmojiRequest<'_> {
    pub async fn resolve(
        &self,
        transaction: &Transaction<'_>,
        realm: i32,
        catalog: &ScheduledEmoji,
    ) -> Result<Result<(String, &'static str), InvalidEmoji>, Error> {
        if let (Some(code), Some(reaction_type)) = (self.code, self.reaction_type) {
            return self
                .validate(transaction, realm, catalog, code, reaction_type)
                .await;
        }

        let (default_code, default_kind) =
            match Self::defaults(transaction, realm, catalog, self.name).await? {
                Ok(defaults) => defaults,
                Err(error) => return Ok(Err(error)),
            };
        let code = self.code.unwrap_or(&default_code);
        let kind = self.reaction_type.unwrap_or(default_kind);
        if default_kind == REALM && self.code.is_none() && self.reaction_type.is_none() {
            return Ok(Ok((default_code, default_kind)));
        }
        self.validate(transaction, realm, catalog, code, kind).await
    }

    pub async fn defaults(
        transaction: &Transaction<'_>,
        realm: i32,
        catalog: &ScheduledEmoji,
        name: &str,
    ) -> Result<Result<(String, &'static str), InvalidEmoji>, Error> {
        let custom = transaction
            .query_opt(
                "SELECT id FROM zulip.zerver_realmemoji
                 WHERE realm_id = $1 AND name = $2 AND NOT deactivated AND file_name IS NOT NULL",
                &[&realm, &name],
            )
            .await?;
        let resolved = if let Some(row) = custom {
            (row.try_get::<_, i64>(0)?.to_string(), REALM)
        } else if name == "zulip" {
            (name.to_owned(), EXTRA)
        } else if let Some(code) = catalog.code_for_name(name) {
            (code.to_owned(), UNICODE)
        } else {
            return Ok(Err(InvalidEmoji::Unknown(name.to_owned())));
        };
        Ok(Ok(resolved))
    }

    async fn validate(
        &self,
        transaction: &Transaction<'_>,
        realm: i32,
        catalog: &ScheduledEmoji,
        code: &str,
        kind: &str,
    ) -> Result<Result<(String, &'static str), InvalidEmoji>, Error> {
        let validated = match kind {
            REALM => {
                let Some(id) = code.parse::<i64>().ok().filter(|id| id.to_string() == code) else {
                    return Ok(Err(InvalidEmoji::InvalidCustom));
                };
                let Some(row) = transaction
                    .query_opt(
                        "SELECT name, deactivated FROM zulip.zerver_realmemoji
                         WHERE id = $1 AND realm_id = $2 AND file_name IS NOT NULL",
                        &[&id, &realm],
                    )
                    .await?
                else {
                    return Ok(Err(InvalidEmoji::InvalidCustom));
                };
                if row.try_get::<_, &str>(0)? != self.name {
                    Err(InvalidEmoji::InvalidCustomName)
                } else if row.try_get(1)? {
                    Err(InvalidEmoji::Deactivated)
                } else {
                    Ok(REALM)
                }
            }
            EXTRA if code != "zulip" => Err(InvalidEmoji::InvalidCode),
            EXTRA if self.name != code => Err(InvalidEmoji::InvalidName),
            EXTRA => Ok(EXTRA),
            UNICODE if !catalog.contains_code(code) => Err(InvalidEmoji::InvalidCode),
            UNICODE if catalog.code_for_name(self.name) != Some(code) => {
                Err(InvalidEmoji::InvalidName)
            }
            UNICODE => Ok(UNICODE),
            _ => Err(InvalidEmoji::InvalidType),
        };
        Ok(validated.map(|kind| (code.to_owned(), kind)))
    }
}
