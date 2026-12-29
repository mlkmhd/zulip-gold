use std::collections::{BTreeMap, BTreeSet};

use _zulip_backend::direct_message_group::member_hash;
use serde_json::{Map, Value};

use super::{Result, realm_import::profile_id};

fn recipient(row: &Value) -> &Value {
    let explicit = &row["recipient_id"];
    if explicit.is_null() {
        &row["recipient"]
    } else {
        explicit
    }
}

pub(super) fn restore_recipient_links(data: &mut Map<String, Value>) -> Result<()> {
    let mut by_target = BTreeMap::new();
    if let Some(rows) = data.get("zerver_recipient") {
        for row in rows.as_array().ok_or("Expected recipient records")? {
            let Some(kind @ (2 | 3)) = row["type"].as_i64() else {
                continue;
            };
            let target = row["type_id"].as_i64().ok_or("Missing recipient target")?;
            let id = row["id"].as_i64().ok_or("Missing recipient ID")?;
            if by_target.insert((kind, target), id).is_some() {
                return Err("Multiple recipients for an archived conversation".into());
            }
        }
    }

    for (table, kind) in [("zerver_stream", 2), ("zerver_huddle", 3)] {
        let Some(rows) = data.get_mut(table) else {
            continue;
        };
        for row in rows.as_array_mut().ok_or("Expected conversation records")? {
            let id = if recipient(row).is_null() {
                let target = row["id"].as_i64().ok_or("Missing conversation ID")?;
                let Some(id) = by_target.get(&(kind, target)) else {
                    continue;
                };
                Value::from(*id)
            } else {
                recipient(row).clone()
            };
            let fields = row
                .as_object_mut()
                .ok_or("Expected a conversation record")?;
            fields.insert("recipient_id".into(), id);
        }
    }
    Ok(())
}

pub(super) fn rekey(
    data: &mut Map<String, Value>,
    local_profiles: &BTreeMap<i32, i32>,
    system_profiles: &BTreeMap<i32, i32>,
) -> Result<()> {
    let Some(Value::Array(mut groups)) = data.remove("zerver_huddle") else {
        return Err("Missing direct conversation records".into());
    };
    let subscriptions = data["zerver_subscription"]
        .as_array()
        .ok_or("Missing imported subscriptions")?;
    let mut recipients = BTreeMap::new();
    for (index, group) in groups.iter().enumerate() {
        let recipient = profile_id(recipient(group))?;
        if recipients.insert(recipient, index).is_some() {
            return Err("Duplicate direct conversation recipient".into());
        }
    }

    let mut members = vec![BTreeSet::new(); groups.len()];
    let mut local_member = vec![false; groups.len()];
    for subscription in subscriptions {
        let recipient = profile_id(recipient(subscription))?;
        let Some(&group) = recipients.get(&recipient) else {
            continue;
        };
        let old_user = profile_id(&subscription["user_profile"])?;
        let user = if let Some(&local) = local_profiles.get(&old_user) {
            local_member[group] = true;
            local
        } else {
            *system_profiles
                .get(&old_user)
                .ok_or("Direct conversation contains a profile outside the archive")?
        };
        if !members[group].insert(user) {
            return Err("Duplicate direct conversation member".into());
        }
    }

    for (index, group) in groups.iter_mut().enumerate() {
        let users: Vec<_> = members[index].iter().copied().collect();
        if !local_member[index] || group["group_size"].as_u64() != Some(users.len() as u64) {
            return Err("Direct conversation membership does not match the archive".into());
        }
        let fields = group
            .as_object_mut()
            .ok_or("Expected a direct conversation record")?;
        fields.insert("huddle_hash".into(), member_hash(&users).into());
    }
    data.insert("zerver_huddle".into(), Value::Array(groups));
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rekeys_a_conversation_with_zero_based_recipient_and_profile_ids() {
        let mut data = Map::from_iter([
            (
                "zerver_huddle".into(),
                json!([{"recipient": 0, "group_size": 2}]),
            ),
            (
                "zerver_subscription".into(),
                json!([
                    {"recipient": 0, "user_profile": 0},
                    {"recipient": 0, "user_profile": 1},
                ]),
            ),
        ]);
        let local = BTreeMap::from([(0, 17), (1, 18)]);
        rekey(&mut data, &local, &BTreeMap::new()).unwrap();
        assert_eq!(
            data["zerver_huddle"][0]["huddle_hash"],
            member_hash(&[17, 18])
        );
        assert!(profile_id(&json!(-1)).is_err());
    }
}
