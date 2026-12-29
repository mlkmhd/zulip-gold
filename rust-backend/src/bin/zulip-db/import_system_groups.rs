use serde_json::{Map, Value};

use super::{Result, first_realm};

const GROUP_TABLES: [&str; 3] = [
    "zerver_usergroup",
    "zerver_namedusergroup",
    "zerver_groupgroupmembership",
];

pub(super) fn prepare(data: &mut Map<String, Value>, realm_id: i64) -> Result<bool> {
    if data.contains_key("zerver_usergroup") {
        return Ok(false);
    }
    if GROUP_TABLES[1..]
        .iter()
        .copied()
        .chain(["zerver_usergroupmembership"])
        .any(|table| {
            data.get(table)
                .is_some_and(|rows| rows.as_array().is_none_or(|rows| !rows.is_empty()))
        })
    {
        return Err(
            "An archive without user groups cannot include group records or memberships".into(),
        );
    }

    let mut template = first_realm::load_template()?;
    let realm_settings = first_realm::template_row(&mut template, "zerver_realm")?;
    let realm = data
        .get_mut("zerver_realm")
        .and_then(Value::as_array_mut)
        .and_then(|rows| rows.first_mut())
        .and_then(Value::as_object_mut)
        .ok_or("Expected an organization record")?;
    copy_settings(realm, realm_settings);
    let moderator_group = realm_settings
        .get("can_set_delete_message_policy_group_id")
        .ok_or("Missing moderator system group template")?
        .clone();

    let channel_settings = first_realm::template_row(&mut template, "zerver_stream")?;
    if let Some(channels) = data.get_mut("zerver_stream") {
        for row in channels.as_array_mut().ok_or("Expected channel records")? {
            let stream = row.as_object_mut().ok_or("Expected a channel record")?;
            copy_settings(stream, channel_settings);
            // Legacy read-only Rocket.Chat streams used the moderator-only posting policy.
            if stream
                .remove("stream_post_policy")
                .and_then(|policy| policy.as_u64())
                == Some(4)
            {
                stream.insert("can_send_message_group_id".into(), moderator_group.clone());
            }
        }
    }

    for table in GROUP_TABLES {
        let mut rows = template
            .remove(table)
            .ok_or("Missing system group template")?;
        for row in &mut rows {
            if row.contains_key("realm_id") {
                row.insert("realm_id".into(), realm_id.into());
            }
            if let Some(group_id) = row.get("usergroup_ptr_id").cloned() {
                row.insert("id".into(), group_id);
            }
        }
        data.insert(
            table.into(),
            Value::Array(rows.into_iter().map(Value::Object).collect()),
        );
    }

    Ok(true)
}

fn copy_settings(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    target.extend(
        source
            .iter()
            .filter(|(field, _)| {
                field.ends_with("_group_id")
                    || matches!(
                        field.as_str(),
                        "can_create_groups_id" | "can_manage_all_groups_id"
                    )
            })
            .map(|(field, group)| (field.clone(), group.clone())),
    );
}
