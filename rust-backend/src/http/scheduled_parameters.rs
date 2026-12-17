//! Classify requests that cannot produce a ScheduledWrite. Keep the form
//! available for CSRF and client lookup. Report these errors only after
//! authentication, quota enforcement and activity recording.
use jiter::JsonValue;

use super::form::Form;
use super::scheduled_messages::DELIVERY_TIMESTAMP;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ParameterError {
    Missing(&'static str),
    Json(&'static str),
    Integer(&'static str),
    Boolean,
    Type,
    TopicAliases,
}

// Json[int | list[int]] reports the *first* union branch when both
// branches fail. Integers outside our storage range are still valid
// JSON integers. Leave the eventual range check to the normal path.
fn integer(value: &JsonValue<'_>) -> bool {
    matches!(value, JsonValue::Int(_) | JsonValue::BigInt(_))
}

fn validate(form: &Form, name: &'static str, required: bool) -> Result<(), ParameterError> {
    let Some(raw) = form.value(name) else {
        return if required {
            Err(ParameterError::Missing(name))
        } else {
            Ok(())
        };
    };
    if name == "type" {
        return match raw {
            "direct" | "private" | "stream" | "channel" => Ok(()),
            _ => Err(ParameterError::Type),
        };
    }
    let value = JsonValue::parse(raw.as_bytes(), true).map_err(|_| ParameterError::Json(name))?;
    match name {
        "read_by_sender" if !matches!(value, JsonValue::Bool(_)) => Err(ParameterError::Boolean),
        DELIVERY_TIMESTAMP if !integer(&value) => Err(ParameterError::Integer(name)),
        "to" if !integer(&value)
            && !matches!(value, JsonValue::Array(items) if items.iter().all(integer)) =>
        {
            Err(ParameterError::Integer("to[\"int\"]"))
        }
        _ => Ok(()),
    }
}

// typed_endpoint checks parameters in signature order, which differs
// between create_scheduled_message_backend and update_scheduled_message_backend.
pub(super) fn check(form: &Form, create: bool, channels: bool) -> Result<(), ParameterError> {
    let topic = form.value("topic").is_some();
    let subject = form.value("subject").is_some();
    if (create && form.post_value("method").is_some())
        || (!channels
            && (topic || subject || matches!(form.value("type"), Some("stream" | "channel"))))
    {
        return Ok(());
    }
    if create {
        if form.value("content").is_none() {
            return Err(ParameterError::Missing("content"));
        }
        validate(form, "read_by_sender", false)?;
        validate(form, "to", true)?;
        validate(form, "type", true)?;
        validate(form, DELIVERY_TIMESTAMP, true)?;
    } else {
        validate(form, "type", false)?;
        validate(form, DELIVERY_TIMESTAMP, false)?;
        validate(form, "to", false)?;
    }
    if topic && subject {
        return Err(ParameterError::TopicAliases);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ParameterError::*;

    #[test]
    fn follows_signature_order_before_job_or_delivery_checks() {
        for (fields, create, error) in [
            ("type=no&to=x", true, Missing("content")),
            ("content=x&read_by_sender=0&to=x", true, Boolean),
            ("content=x&to=x&type=no", true, Json("to")),
            ("type=no&to=x", false, Type),
            (
                "to=x&scheduled_delivery_timestamp=null",
                false,
                Integer(DELIVERY_TIMESTAMP),
            ),
            (
                "read_by_sender=x&to=[false]&topic=x&subject=y",
                false,
                Integer("to[\"int\"]"),
            ),
            ("topic=x&subject=x", false, TopicAliases),
            (
                "content=x&to=1&type=direct",
                true,
                Missing(DELIVERY_TIMESTAMP),
            ),
        ] {
            let form = Form::from_query(Some(fields)).ok().unwrap();
            assert_eq!(check(&form, create, true), Err(error), "{fields}");
        }
    }

    #[test]
    fn does_not_confuse_storage_limits_with_schema_errors() {
        for fields in [
            "to=[1,9223372036854775808]",
            "scheduled_delivery_timestamp=9223372036854775808",
            "read_by_sender=none",
        ] {
            let form = Form::from_query(Some(fields)).ok().unwrap();
            assert_eq!(check(&form, false, true), Ok(()));
        }
    }
}
