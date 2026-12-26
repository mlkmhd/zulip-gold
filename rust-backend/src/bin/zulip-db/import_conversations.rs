use std::collections::{BTreeMap, BTreeSet};

use _zulip_backend::direct_message_group::member_hash;
use serde_json::{Map, Value};

use super::{Result, realm_import::profile_id};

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
        let recipient = profile_id(&group["recipient"])?;
        if recipients.insert(recipient, index).is_some() {
            return Err("Duplicate direct conversation recipient".into());
        }
    }

    let mut members = vec![BTreeSet::new(); groups.len()];
    let mut local_member = vec![false; groups.len()];
    for subscription in subscriptions {
        let recipient = profile_id(&subscription["recipient"])?;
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
