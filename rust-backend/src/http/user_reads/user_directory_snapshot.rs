use serde_json::{Value, json};
use tokio_postgres::Client;

use super::super::{
    database::postgres_sql,
    own_profile::ProfileReadRehearsal,
    peer_profile_card::ReadError,
    user_directory::{self, DirectorySelection},
};
use super::ApiError;
use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

pub(super) struct DirectoryProfile<'a> {
    pub profile: &'a ProfileReadRehearsal,
    pub client_gravatar: bool,
    pub incomplete_users: bool,
    pub external_host: &'a str,
}

pub(super) async fn add(
    state: &mut Value,
    database: &Client,
    viewer: i32,
    realm: i32,
    options: DirectoryProfile<'_>,
) -> Result<(), ApiError> {
    let DirectoryProfile {
        profile,
        client_gravatar,
        incomplete_users,
        external_host,
    } = options;
    let users = user_directory::read_directory(
        database,
        DirectorySelection {
            actor: Some(viewer),
            realm,
            ids: None,
            partial: false,
            server_public_streams: false,
            include_fields: true,
            client_gravatar,
        },
        profile,
    )
    .await
    .map_err(directory_error)?
    .ok_or(ApiError::MissingAuthentication)?;
    let own = users
        .iter()
        .find(|user| user.user_id == viewer)
        .ok_or(ApiError::MissingAuthentication)?;
    state["user_id"] = own.user_id.into();
    state["email"] = json!(own.email);
    state["delivery_email"] = json!(own.delivery_email);
    state["full_name"] = json!(own.full_name);
    state["avatar_source"] = json!(own.avatar_source);
    state["is_admin"] = own.is_admin.into();
    state["is_owner"] = own.is_owner.into();
    state["is_guest"] = own.is_guest.into();
    state["is_moderator"] = (own.is_admin || own.role == 300).into();
    let avatar = user_directory::own_avatar(database, viewer, realm, profile)
        .await
        .map_err(directory_error)?
        .ok_or(ApiError::MissingAuthentication)?;
    state["avatar_url"] = json!(avatar.0);
    state["avatar_url_medium"] = json!(avatar.1);

    let groups = postgres_sql(RECURSIVE_GROUP_IDS_SQL);
    let allowed = database
        .query_one(
            &format!(
                "WITH groups AS ({groups})
         SELECT can_create_private_channel_group_id IN (SELECT id FROM groups),
                can_create_public_channel_group_id IN (SELECT id FROM groups),
                can_create_web_public_channel_group_id IN (SELECT id FROM groups),
                can_invite_users_group_id IN (SELECT id FROM groups)
         FROM zulip.zerver_realm WHERE id = $2"
            ),
            &[&viewer, &realm],
        )
        .await?;
    let private: bool = allowed.try_get(0)?;
    let public: bool = allowed.try_get(1)?;
    let web_public: bool = allowed.try_get(2)?;
    state["can_create_private_streams"] = private.into();
    state["can_create_public_streams"] = public.into();
    state["can_create_web_public_streams"] = web_public.into();
    state["can_create_streams"] = (private || public || web_public).into();
    state["can_invite_others_to_realm"] = allowed.try_get::<_, bool>(3)?.into();

    let legacy_guest = own.is_guest && !incomplete_users;
    let known_ids: Vec<_> = if legacy_guest {
        users.iter().map(|user| user.user_id).collect()
    } else {
        Vec::new()
    };
    let mut active = Vec::new();
    let mut inactive = Vec::new();
    for user in users {
        let destination = if user.is_active {
            &mut active
        } else {
            &mut inactive
        };
        let mut properties = serde_json::to_value(user).expect("user cards can serialize to JSON");
        properties
            .as_object_mut()
            .expect("user cards serialize as objects")
            .remove("is_active");
        destination.push(properties);
    }
    if legacy_guest {
        let realm_slug: String = database
            .query_one(
                "SELECT string_id FROM zulip.zerver_realm WHERE id = $1",
                &[&realm],
            )
            .await?
            .try_get(0)?;
        let domain = if realm_slug.is_empty() {
            external_host.to_owned()
        } else {
            format!("{realm_slug}.{external_host}")
        };
        let hidden = database.query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND NOT (id = ANY($2::integer[]))",
            &[&realm, &known_ids],
        ).await?;
        for row in hidden {
            let id: i32 = row.try_get(0)?;
            active.push(json!({
                "user_id": id, "email": format!("user{id}@{domain}"), "avatar_version": 1,
                "is_admin": false, "is_owner": false, "is_guest": false, "role": 400,
                "is_bot": false, "full_name": "Unknown user", "timezone": "",
                "date_joined": "1970-01-01T00:00:00+00:00", "delivery_email": null,
                "avatar_url": "/static/images/unknown-user-avatar.png", "profile_data": {},
                "is_imported_stub": false,
            }));
        }
        active.sort_by_key(|user| user["user_id"].as_i64());
    }
    state["realm_users"] = Value::Array(active);
    state["realm_non_active_users"] = Value::Array(inactive);
    state["cross_realm_bots"] = json!(
        user_directory::system_bots(database, profile)
            .await
            .map_err(directory_error)?
    );
    Ok(())
}

fn directory_error(error: ReadError) -> ApiError {
    match error {
        ReadError::Database(error) => ApiError::database_unavailable(error),
        _ => ApiError::DatabaseUnavailable,
    }
}
