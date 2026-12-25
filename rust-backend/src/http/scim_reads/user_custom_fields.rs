use std::collections::{BTreeMap, HashMap, HashSet};

use tokio_postgres::{Error, GenericClient};

pub(super) type CustomFields = BTreeMap<String, String>;

pub(super) fn valid(attributes: &BTreeMap<String, String>) -> bool {
    if attributes.is_empty() {
        return true;
    }
    let mut names = HashSet::from(
        [
            "schemas",
            "id",
            "username",
            "name",
            "displayname",
            "active",
            "role",
            "meta",
        ]
        .map(str::to_owned),
    );
    attributes.iter().all(|(field, attribute)| {
        !field.is_empty() && !attribute.is_empty() && names.insert(attribute.to_lowercase())
    })
}

pub(super) async fn read(
    database: &impl GenericClient,
    realm: i32,
    attributes: &BTreeMap<String, String>,
    users: &[i32],
) -> Result<Option<HashMap<i32, CustomFields>>, Error> {
    let mut fields_by_user = HashMap::<i32, CustomFields>::new();
    if attributes.is_empty() || users.is_empty() {
        return Ok(Some(fields_by_user));
    }
    let rows = database
        .query(
            "SELECT v.user_profile_id, f.name, v.value
             FROM zulip.zerver_customprofilefieldvalue v
             JOIN zulip.zerver_customprofilefield f ON f.id = v.field_id AND f.realm_id = $1
             JOIN zulip.zerver_userprofile u ON u.id = v.user_profile_id AND u.realm_id = $1
             WHERE v.user_profile_id = ANY($2::integer[])",
            &[&realm, &users],
        )
        .await?;
    for row in rows {
        let name: &str = row.try_get("name")?;
        let Some(attribute) = attributes.get(&name.to_lowercase().replace(' ', "_")) else {
            continue;
        };
        let replaced = fields_by_user
            .entry(row.try_get("user_profile_id")?)
            .or_default()
            .insert(attribute.clone(), row.try_get("value")?);
        // Two stored fields can normalize to the same configured name.
        if replaced.is_some() {
            return Ok(None);
        }
    }
    Ok(Some(fields_by_user))
}
