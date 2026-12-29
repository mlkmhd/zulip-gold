use std::{
    collections::{HashMap, hash_map::Entry},
    io::{self, BufWriter, Write},
};

use serde::{Deserialize, Serialize};

use super::Result;

const SHORT_TEXT: u8 = 1;
const PARAGRAPH: u8 = 2;
const SHORT_TEXT_LENGTH: usize = 50;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    user_id: i64,
    fields: Vec<(String, FieldInput)>,
}

#[derive(Deserialize)]
struct FieldInput {
    value: String,
}

#[derive(Serialize)]
struct ProfileField {
    id: usize,
    name: String,
    field_type: u8,
}

#[derive(Serialize)]
struct ProfileValue {
    id: usize,
    user_profile: i64,
    field: usize,
    value: String,
}

#[derive(Default, Serialize)]
struct Plan {
    fields: Vec<ProfileField>,
    values: Vec<ProfileValue>,
}

pub(super) fn plan() -> Result<()> {
    let members: Vec<Member> = serde_json::from_reader(io::stdin().lock())?;
    let mut plan = Plan::default();
    let mut ids = HashMap::new();
    for member in members {
        for (key, FieldInput { value }) in member.fields {
            let field_id = match ids.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let id = plan.fields.len();
                    let name = match entry.key().as_str() {
                        "phone" | "skype" => entry.key().clone(),
                        _ => format!("Slack custom field {}", id + 1),
                    };
                    plan.fields.push(ProfileField {
                        id,
                        name,
                        field_type: SHORT_TEXT,
                    });
                    *entry.insert(id)
                }
            };
            if value.is_empty() {
                continue;
            }
            let field = &mut plan.fields[field_id];
            if field.field_type == SHORT_TEXT && value.chars().nth(SHORT_TEXT_LENGTH).is_some() {
                field.field_type = PARAGRAPH;
            }
            plan.values.push(ProfileValue {
                id: plan.values.len(),
                user_profile: member.user_id,
                field: field_id,
                value,
            });
        }
    }
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &plan)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
