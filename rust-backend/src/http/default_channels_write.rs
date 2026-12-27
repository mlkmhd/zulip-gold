use std::collections::BTreeSet;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Transaction};

use crate::{draft_recipients::CHANNEL_ID_BY_NAME_SQL, draft_text::is_python_whitespace};

use super::{form::Form, realm_write::RealmWrite, scheduled_recipients::set_order};

pub(super) const PATH: &str = "/api/v1/default_streams";
pub(super) const SESSION_PATH: &str = "/json/default_streams";
pub(super) const CREATE_PATH: &str = "/api/v1/default_stream_groups/create";
pub(super) const SESSION_CREATE_PATH: &str = "/json/default_stream_groups/create";
pub(super) const DETAIL_PATH: &str = "/api/v1/default_stream_groups/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/default_stream_groups/{id}";
pub(super) const MEMBERS_PATH: &str = "/api/v1/default_stream_groups/{id}/streams";
pub(super) const SESSION_MEMBERS_PATH: &str = "/json/default_stream_groups/{id}/streams";

pub(super) enum Target {
    Default(bool),
    Create,
    Info(i64),
    Members(i64),
    Delete(i64),
}

pub(super) enum Change {
    Default {
        id: i64,
        add: bool,
    },
    Create {
        name: String,
        description: String,
        streams: Vec<String>,
    },
    Info {
        id: i64,
        name: Option<String>,
        description: Option<String>,
    },
    Members {
        id: i64,
        add: bool,
        streams: Vec<String>,
    },
    Delete(i64),
}

enum Resolved {
    Default {
        id: i64,
        add: bool,
    },
    Create {
        name: String,
        description: String,
        streams: Vec<i64>,
    },
    Info {
        id: i64,
        name: Option<String>,
        description: Option<String>,
    },
    Members {
        id: i64,
        add: bool,
        streams: Vec<i64>,
    },
    Delete(i64),
}

pub(super) struct Prepared<'a> {
    write: RealmWrite<'a>,
    change: Resolved,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_default_channels_web"
    } else {
        "@zulip_django_default_channels_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn from_form(form: &Form, target: Target) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let streams = || serde_json::from_str::<Vec<String>>(form.value("stream_names")?).ok();
        let request = match target {
            Target::Default(add) => {
                let id = serde_json::from_str::<i64>(form.value("stream_id")?).ok()?;
                Self::Default { id, add }
            }
            Target::Create => {
                let name = form.value("group_name")?;
                let description = form.value("description")?;
                if !valid_name(name) || !valid_description(description) {
                    return None;
                }
                Self::Create {
                    name: name.to_owned(),
                    description: description.to_owned(),
                    streams: streams()?,
                }
            }
            Target::Info(id) => {
                let name = form.value("new_group_name");
                let description = form.value("new_description");
                if name.is_some_and(|name| !valid_name(name))
                    || description.is_some_and(|description| !valid_description(description))
                    || (name.is_none() && description.is_none_or(str::is_empty))
                {
                    return None;
                }
                Self::Info {
                    id,
                    name: name.map(str::to_owned),
                    description: description.map(str::to_owned),
                }
            }
            Target::Members(id) => {
                let add = match form.value("op")? {
                    "add" => true,
                    "remove" => false,
                    _ => return None,
                };
                Self::Members {
                    id,
                    add,
                    streams: streams()?,
                }
            }
            Target::Delete(id) => Self::Delete(id),
        };
        Some(request)
    }

    pub fn activity_name(&self) -> &'static str {
        match self {
            Self::Default { add: true, .. } => "add_default_stream",
            Self::Default { add: false, .. } => "remove_default_stream",
            Self::Create { .. } => "create_default_stream_group",
            Self::Info { .. } => "update_default_stream_group_info",
            Self::Members { .. } => "update_default_stream_group_streams",
            Self::Delete(_) => "remove_default_stream_group",
        }
    }

    pub fn fields(&self) -> &'static [&'static str] {
        match self {
            Self::Default { .. } => &["client", "stream_id"],
            Self::Create { .. } => &["client", "description", "group_name", "stream_names"],
            Self::Info { .. } => &["client", "new_description", "new_group_name"],
            Self::Members { .. } => &["client", "op", "stream_names"],
            Self::Delete(_) => &["client"],
        }
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_administrator() {
            return Ok(None);
        }
        let transaction = &write.transaction;
        let change = match self {
            Self::Default { id, add } => {
                let row = transaction
                    .query_opt(
                        "SELECT id FROM zulip.zerver_stream WHERE id = $1 AND realm_id = $2
                           AND NOT deactivated AND (NOT $3 OR NOT invite_only)
                         FOR NO KEY UPDATE",
                        &[&id, &realm, &add],
                    )
                    .await?;
                if row.is_none() {
                    return Ok(None);
                }
                Resolved::Default { id: *id, add: *add }
            }
            Self::Create {
                name,
                description,
                streams,
            } => {
                let Some(streams) = channel_ids(transaction, actor, realm, streams).await? else {
                    return Ok(None);
                };
                if name_exists(transaction, realm, name).await?
                    || has_defaults(transaction, realm, &streams).await?
                {
                    return Ok(None);
                }
                Resolved::Create {
                    name: name.clone(),
                    description: description.clone(),
                    streams,
                }
            }
            Self::Info {
                id,
                name,
                description,
            } => {
                if !group_exists(transaction, realm, *id).await? {
                    return Ok(None);
                }
                if let Some(name) = name
                    && name_exists(transaction, realm, name).await?
                {
                    return Ok(None);
                }
                Resolved::Info {
                    id: *id,
                    name: name.clone(),
                    description: description.clone(),
                }
            }
            Self::Members { id, add, streams } => {
                if !group_exists(transaction, realm, *id).await? {
                    return Ok(None);
                }
                let Some(streams) = channel_ids(transaction, actor, realm, streams).await? else {
                    return Ok(None);
                };
                let members = transaction
                    .query(
                        "SELECT stream_id FROM zulip.zerver_defaultstreamgroup_streams WHERE defaultstreamgroup_id = $1",
                        &[&id],
                    )
                    .await?
                    .iter()
                    .map(|r| r.try_get(0))
                    .collect::<Result<BTreeSet<i64>, _>>()?;
                if *add {
                    let mut known = members;
                    if streams.iter().any(|id| !known.insert(*id))
                        || has_defaults(transaction, realm, &streams).await?
                    {
                        return Ok(None);
                    }
                } else if streams.iter().any(|id| !members.contains(id)) {
                    return Ok(None);
                }
                Resolved::Members {
                    id: *id,
                    add: *add,
                    streams,
                }
            }
            Self::Delete(id) => {
                if !group_exists(transaction, realm, *id).await? {
                    return Ok(None);
                }
                Resolved::Delete(*id)
            }
        };
        Ok(Some(Prepared { write, change }))
    }
}

impl Prepared<'_> {
    pub async fn apply(&self) -> Result<(Vec<Value>, Vec<i32>), Error> {
        let transaction = &self.write.transaction;
        let realm = self.write.realm;
        let mut events = Vec::new();
        match &self.change {
            Resolved::Default { id, add } => {
                let event = update_defaults(transaction, realm, *id, *add).await?;
                if let Some(event) = event {
                    return Ok((vec![event], recipients(transaction, realm).await?));
                }
                return Ok((Vec::new(), Vec::new()));
            }
            Resolved::Create {
                name,
                description,
                streams,
            } => {
                let id = transaction
                    .query_one(
                        "INSERT INTO zulip.zerver_defaultstreamgroup (realm_id, name, description)
                         VALUES ($1, $2, $3) RETURNING id",
                        &[&realm, &name, &description],
                    )
                    .await?
                    .try_get(0)?;
                add_streams(transaction, id, streams).await?;
            }
            Resolved::Info {
                id,
                name,
                description,
            } => {
                if let Some(name) = name {
                    transaction
                        .execute(
                            "UPDATE zulip.zerver_defaultstreamgroup SET name = $2 WHERE id = $1",
                            &[&id, &name],
                        )
                        .await?;
                    if description.is_some() {
                        events.push(group_event(transaction, realm).await?);
                    }
                }
                if let Some(description) = description {
                    transaction
                        .execute("UPDATE zulip.zerver_defaultstreamgroup SET description = $2 WHERE id = $1", &[&id, &description])
                        .await?;
                }
            }
            Resolved::Members { id, add, streams } => {
                if *add {
                    add_streams(transaction, *id, streams).await?;
                } else {
                    transaction
                        .execute(
                            "DELETE FROM zulip.zerver_defaultstreamgroup_streams
                             WHERE defaultstreamgroup_id = $1 AND stream_id = ANY($2)",
                            &[&id, &streams],
                        )
                        .await?;
                }
            }
            Resolved::Delete(id) => {
                transaction
                    .execute(
                        "DELETE FROM zulip.zerver_defaultstreamgroup_streams WHERE defaultstreamgroup_id = $1",
                        &[&id],
                    )
                    .await?;
                transaction
                    .execute(
                        "DELETE FROM zulip.zerver_defaultstreamgroup WHERE id = $1",
                        &[&id],
                    )
                    .await?;
            }
        }
        events.push(group_event(transaction, realm).await?);
        Ok((events, recipients(transaction, realm).await?))
    }

    pub async fn commit(self) -> Result<(), Error> {
        self.write.transaction.commit().await
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim_matches(is_python_whitespace).is_empty()
        && !name.contains('\0')
        && name.chars().count() <= 60
}

fn valid_description(description: &str) -> bool {
    !description.contains('\0') && description.chars().count() <= 1024
}

async fn channel_ids(
    transaction: &Transaction<'_>,
    actor: i32,
    realm: i32,
    names: &[String],
) -> Result<Option<Vec<i64>>, Error> {
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        if name.contains('\0') {
            return Ok(None);
        }
        let name = name.trim_matches(is_python_whitespace);
        let Some(row) = transaction
            .query_opt(CHANNEL_ID_BY_NAME_SQL, &[&actor, &realm, &name])
            .await?
        else {
            return Ok(None);
        };
        ids.push(row.try_get(0)?);
    }
    Ok(Some(ids))
}

async fn name_exists(transaction: &Transaction<'_>, realm: i32, name: &str) -> Result<bool, Error> {
    transaction
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM zulip.zerver_defaultstreamgroup WHERE realm_id = $1 AND name = $2)",
            &[&realm, &name],
        )
        .await?
        .try_get(0)
}

async fn has_defaults(
    transaction: &Transaction<'_>,
    realm: i32,
    ids: &[i64],
) -> Result<bool, Error> {
    transaction
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM zulip.zerver_defaultstream WHERE realm_id = $1 AND stream_id = ANY($2))",
            &[&realm, &ids],
        )
        .await?
        .try_get(0)
}

async fn group_exists(transaction: &Transaction<'_>, realm: i32, id: i64) -> Result<bool, Error> {
    Ok(transaction
        .query_opt(
            "SELECT id FROM zulip.zerver_defaultstreamgroup WHERE realm_id = $1 AND id = $2 FOR NO KEY UPDATE",
            &[&realm, &id],
        )
        .await?
        .is_some())
}

async fn add_streams(transaction: &Transaction<'_>, id: i64, ids: &[i64]) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO zulip.zerver_defaultstreamgroup_streams (defaultstreamgroup_id, stream_id)
             SELECT $1, id FROM unnest($2::bigint[]) AS supplied(id)
             ON CONFLICT (defaultstreamgroup_id, stream_id) DO NOTHING",
            &[&id, &ids],
        )
        .await?;
    Ok(())
}

pub(super) async fn list_groups(db: &impl GenericClient, realm: i32) -> Result<Value, Error> {
    let row = db
        .query_one(
            "SELECT COALESCE(jsonb_agg(jsonb_build_object(
               'id', grp.id, 'name', grp.name, 'description', grp.description,
               'streams', ARRAY(
                   SELECT stream.id FROM zulip.zerver_defaultstreamgroup_streams AS member
                   JOIN zulip.zerver_stream AS stream ON stream.id = member.stream_id
                   WHERE member.defaultstreamgroup_id = grp.id ORDER BY stream.name
               )
             ) ORDER BY grp.name COLLATE \"C\"), '[]')::text
             FROM zulip.zerver_defaultstreamgroup AS grp WHERE realm_id = $1",
            &[&realm],
        )
        .await?;
    Ok(serde_json::from_str(row.try_get(0)?).expect("database formatted default groups"))
}

async fn group_event(transaction: &Transaction<'_>, realm: i32) -> Result<Value, Error> {
    let groups = list_groups(transaction, realm).await?;
    Ok(json!({"type": "default_stream_groups", "default_stream_groups": groups}))
}

async fn update_defaults(
    transaction: &Transaction<'_>,
    realm: i32,
    channel: i64,
    add: bool,
) -> Result<Option<Value>, Error> {
    if add {
        let inserted = transaction
            .execute(
                "INSERT INTO zulip.zerver_defaultstream (realm_id, stream_id)
                     VALUES ($1, $2) ON CONFLICT (realm_id, stream_id) DO NOTHING",
                &[&realm, &channel],
            )
            .await?;
        if inserted == 0 {
            return Ok(None);
        }
    } else {
        // Django emits a refreshed default list for a no-op removal.
        transaction
            .execute(
                "DELETE FROM zulip.zerver_defaultstream WHERE realm_id = $1 AND stream_id = $2",
                &[&realm, &channel],
            )
            .await?;
    }
    let ids = transaction
        .query(
            "SELECT stream_id::integer FROM zulip.zerver_defaultstream
                 WHERE realm_id = $1 ORDER BY id",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i32>, _>>()?;
    let streams = set_order(&ids).collect::<Vec<_>>();
    let event = json!({"type": "default_streams", "default_streams": streams});
    Ok(Some(event))
}

async fn recipients(transaction: &Transaction<'_>, realm: i32) -> Result<Vec<i32>, Error> {
    transaction
        .query(
            "SELECT id FROM zulip.zerver_userprofile
             WHERE is_active AND role <> 600 AND realm_id = $1 ORDER BY id",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}
