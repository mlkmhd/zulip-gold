use std::collections::{HashMap, HashSet};
use std::{io, net::SocketAddr};

use jiter::NumberInt;
use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyConnectionError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyInt, PyList, PySet, PyString, PyTuple};

use crate::draft_fields::{DraftFields, Recipients};
use crate::draft_input::{self, DraftInput, Location, ParseError, Timestamp};
use crate::draft_recipients::{DirectRecipient, DirectRecipientError, validate_direct_recipients};
use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes, trim_python_text};
use crate::scheduled_fields::{MessageFields, Recipient, ScheduledJob};
use crate::scheduled_input::{self, ArgumentKind, ScheduledArgument};
use crate::scheduled_validation::{self, RecipientError, RecipientKind};
use crate::{
    alert_words, attachment_access, bot_storage, client_defaults, direct_message_group, draft_text,
    draft_timestamp, memcached, mention_data, message_topic, role_permissions, stream_color,
    url_fragments, user_status,
};
use crate::{
    markdown_alerts, markdown_blockquotes, markdown_blocks, markdown_channel_links,
    markdown_channel_spans, markdown_code, markdown_code_blocks, markdown_emphasis,
    markdown_fences, markdown_headings, markdown_horizontal_rules, markdown_inline_mentions,
    markdown_inline_stash, markdown_list_blocks, markdown_list_indent, markdown_list_indent_layout,
    markdown_list_layout, markdown_lists, markdown_mentions, markdown_native_inline,
    markdown_paragraphs, markdown_postprocessing, markdown_prettify, markdown_serialization,
    markdown_tables, markdown_unescape, markdown_upload, markdown_whitespace, reminder_access,
    reminder_context, reminder_quote, scheduled_attachments, send_permissions,
};

#[pyclass]
struct MarkdownInlineStashScanner {
    scanner: markdown_inline_stash::Scanner,
}

#[pymethods]
impl MarkdownInlineStashScanner {
    fn next(&mut self, accepted: bool) -> Option<(String, Option<String>, Option<String>)> {
        self.scanner
            .next(accepted)
            .map(|step| (step.text, step.rejected_text, step.identifier))
    }
}

type InlineCodeMatch = (
    usize,
    usize,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

type ChannelLinkFields = (
    Vec<(&'static str, String)>,
    String,
    bool,
    Option<&'static str>,
);

type EmphasisMatch = (String, &'static str, String, Option<&'static str>, String);

type SerializationNode = (
    u8,
    String,
    Option<String>,
    Option<String>,
    Vec<(String, String)>,
    usize,
);

#[pyclass(frozen)]
struct SignupEmailDomains {
    domains: HashMap<Vec<u8>, bool>,
}

#[pymethods]
impl SignupEmailDomains {
    fn __call__(&self, domain: &Bound<'_, PyString>) -> PyResult<bool> {
        let domain = python_string_bytes(domain)
            .ok_or_else(|| PyValueError::new_err("Unable to read email domain"))?;
        let mut suffix = domain.as_ref();
        if self.domains.contains_key(suffix) {
            return Ok(true);
        }
        while !suffix.is_empty() {
            suffix = match suffix.iter().position(|&byte| byte == b'.') {
                Some(separator) => &suffix[separator + 1..],
                None => b"",
            };
            if self.domains.get(suffix) == Some(&true) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Preserve exact-model gating, row order and the prepared-value fallback used by GET adapters.
fn render_prepared_required_get_rows<'py>(
    queryset: &Bound<'py, PyAny>,
    model: &Bound<'py, PyAny>,
    render: &Bound<'py, PyAny>,
    keys: &[&str],
    prepare: impl Fn(Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>>,
    fallback: impl Fn(Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyList>> {
    let py = queryset.py();
    let models = py
        .get_type::<PyList>()
        .call1((queryset.try_iter()?,))?
        .cast_into::<PyList>()?;
    let output = PyList::empty(py);
    if models.iter().any(|row| !row.get_type().is(model)) {
        for row in models.iter() {
            output.append(fallback(row)?)?;
        }
        return Ok(output);
    }

    let rows = PyList::empty(py);
    for row in models.iter() {
        rows.append(prepare(row)?)?;
    }
    let rendered = render.call1((&rows,))?;
    if let Ok(result) = rendered.cast_exact::<PyList>()
        && result.len() == rows.len()
        && result.iter().all(|row| row.cast_exact::<PyDict>().is_ok())
    {
        return Ok(result.clone());
    }
    for row in rows.iter() {
        let item = PyDict::new(py);
        for (index, key) in keys.iter().enumerate() {
            item.set_item(*key, row.get_item(index)?)?;
        }
        output.append(item)?;
    }
    Ok(output)
}

fn prepared_get_envelope<'py>(
    rows: &Bound<'py, PyAny>,
    key: impl IntoPyObject<'py>,
) -> PyResult<Bound<'py, PyDict>> {
    let envelope = PyDict::new(rows.py());
    envelope.set_item(key, rows)?;
    Ok(envelope)
}

type NativeInlineText = (String, bool);
type NativeInlineNode = (
    String,
    String,
    Option<NativeInlineText>,
    Option<NativeInlineText>,
    Vec<usize>,
);
pub(crate) type NativeInlinePlannedNode = (
    String,
    String,
    Option<NativeInlineText>,
    Option<NativeInlineText>,
    Vec<usize>,
    Vec<(String, String)>,
);
type NativeEmojiCatalog = (HashMap<String, String>, HashMap<String, String>);
type NativeEmoticonCatalog = (Vec<(String, String)>, HashMap<String, String>);
type NativeUnicodeEmojiCatalog = (String, HashMap<String, String>);
type NativeAutolinkSpec = (String, Vec<String>, Vec<String>, bool);
type NativeLinkPolicy = (Vec<String>, Vec<String>, bool, Option<String>);
type NativeChannelInputs = (
    HashMap<String, (i64, bool)>,
    HashMap<(String, String), i64>,
    String,
    Vec<char>,
);
type NativeMentionUser = (i32, String, bool);
type NativeMentionGroup = (i32, String, bool);
type NativeMentionData = (
    HashMap<String, Option<NativeMentionUser>>,
    HashMap<i32, NativeMentionUser>,
    HashMap<String, Option<NativeMentionGroup>>,
);
type NativeMentionInputs = (Option<NativeMentionData>, HashMap<char, u8>, usize);
type NativeMentionEffects = (Vec<i32>, Vec<i32>, bool, bool);
type NativeInlineStash = (Option<usize>, Option<NativeInlineText>);
pub(crate) type NativeInlineResult = (
    Vec<NativeInlinePlannedNode>,
    Vec<(usize, usize)>,
    Vec<NativeInlineStash>,
    Vec<String>,
    bool,
    NativeMentionEffects,
);

type PrettifyNode = (String, Option<String>, Option<String>, bool, usize);

type PrettifyChange = (usize, bool, bool, String);

type DraftParseResult<T> = (Option<T>, Option<(&'static str, Vec<Location>)>);
type CompatibleStatusUpdate<'py> = (Bound<'py, PyAny>, Bound<'py, PyAny>, Option<&'static str>);

type MentionSpanFields = (
    Option<Vec<(&'static str, String)>>,
    Option<String>,
    Option<&'static str>,
    Option<i32>,
);

fn mention_span_fields(span: Option<markdown_inline_mentions::MentionSpan>) -> MentionSpanFields {
    use markdown_inline_mentions::MentionNotification;

    let Some(span) = span else {
        return (None, None, None, None);
    };
    let (kind, id) = match span.notification {
        Some(MentionNotification::User(id)) => (Some("user"), Some(id)),
        Some(MentionNotification::Group(id)) => (Some("group"), Some(id)),
        Some(MentionNotification::Channel) => (Some("stream"), None),
        Some(MentionNotification::Topic) => (Some("topic"), None),
        None => (None, None),
    };
    (Some(span.attributes), Some(span.text), kind, id)
}

struct PythonDraftInteger(NumberInt);

impl<'py> IntoPyObject<'py> for markdown_blocks::BlockStep<'_> {
    type Target = PyTuple;
    type Output = Bound<'py, PyTuple>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        let (kind, text, language, header, default_language) = match self {
            Self::Line(line) => ("line", Some(line), None, None, None),
            Self::Open {
                fence,
                language,
                header,
                default_language,
            } => ("open", Some(fence), language, header, default_language),
            Self::Close => ("close", None, None, None, None),
        };
        (kind, text, language, header, default_language).into_pyobject(py)
    }
}

impl<'py> IntoPyObject<'py> for PythonDraftInteger {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        match self.0 {
            NumberInt::Int(value) => Ok(value.into_pyobject(py)?.into_any()),
            NumberInt::BigInt(value) => Ok(value.into_pyobject(py)?.into_any()),
        }
    }
}

impl<'py> IntoPyObject<'py> for Timestamp {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        match self {
            Self::Integer(value) => PythonDraftInteger(value).into_pyobject(py),
            Self::Float(value) => Ok(value.into_pyobject(py)?.into_any()),
        }
    }
}

impl DraftInput {
    fn into_model_dict(
        self,
        py: Python<'_>,
        include_unset_timestamp: bool,
    ) -> PyResult<Bound<'_, PyDict>> {
        let draft = PyDict::new(py);
        draft.set_item("type", self.r#type)?;
        draft.set_item(
            "to",
            PyList::new(py, self.to.into_iter().map(PythonDraftInteger))?,
        )?;
        draft.set_item("topic", self.topic)?;
        draft.set_item("content", self.content)?;
        if include_unset_timestamp || self.timestamp_provided {
            draft.set_item("timestamp", self.timestamp)?;
        }
        Ok(draft)
    }
}

impl<'py> IntoPyObject<'py> for DraftInput {
    type Target = PyDict;
    type Output = Bound<'py, PyDict>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        self.into_model_dict(py, true)
    }
}

impl<'py> IntoPyObject<'py> for Location {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        match self {
            Self::Index(value) => Ok(value.into_pyobject(py)?.into_any()),
            Self::Field(value) => Ok(value.into_pyobject(py)?.into_any()),
        }
    }
}

fn draft_parse_result<T>(
    value: &Bound<'_, PyString>,
    parse: impl FnOnce(&str) -> Result<T, ParseError>,
) -> DraftParseResult<T> {
    match value
        .to_str()
        .map_err(|_| ParseError::Unsupported)
        .and_then(parse)
    {
        Ok(draft) => (Some(draft), None),
        Err(ParseError::Schema(kind, path)) => (None, Some((kind, path))),
        Err(ParseError::Unsupported) => (None, None),
    }
}

pub(crate) type NativeInlinePlan = (NativeInlineResult, Vec<String>, bool, Vec<String>);

pub(crate) fn serialize_inline_plan(result: markdown_native_inline::State) -> NativeInlinePlan {
    use markdown_native_inline::{Stashed, Text};
    let text = |text: Text| (text.value, text.atomic);
    let planned = (
        result
            .nodes
            .into_iter()
            .map(|node| {
                (
                    node.tag,
                    node.lower_tag,
                    node.text.map(text),
                    node.tail.map(text),
                    node.children,
                    node.attributes,
                )
            })
            .collect(),
        result
            .parent_order
            .into_iter()
            .map(|child| (child, result.parents[child].unwrap()))
            .collect(),
        result
            .stash
            .into_iter()
            .map(|stashed| match stashed {
                Stashed::Node(node) => (Some(node), None),
                Stashed::Text(value) => (None, Some(text(value))),
            })
            .collect(),
        result.ancestors,
        result.registry_used,
        (
            result.mentions.users.into_iter().collect(),
            result.mentions.groups.into_iter().collect(),
            result.mentions.channel,
            result.mentions.topic,
        ),
    );
    (
        planned,
        result.attachment_paths,
        result.has_image,
        result.html_blocks,
    )
}

#[pymodule]
mod _zulip_backend {
    use super::*;

    #[pyfunction]
    fn encode_django_session(payload: &[u8], secret: &str, timestamp: u64) -> PyResult<String> {
        Ok(crate::django_signing::encode_session(
            payload, secret, timestamp,
        )?)
    }

    #[pyfunction]
    fn decode_django_session<'py>(
        py: Python<'py>,
        signed: &Bound<'_, PyString>,
        secret: &Bound<'_, PyString>,
    ) -> Option<Bound<'py, PyBytes>> {
        use crate::django_signing::{SESSION_SALT, decode_session_payload, derive_key};

        let key = derive_key(SESSION_SALT, secret.to_str().ok()?);
        let payload = decode_session_payload(&key, signed.to_str().ok()?)?;
        Some(PyBytes::new(py, &payload))
    }

    #[pyfunction]
    fn save_django_session(
        cursor: &Bound<'_, PyAny>,
        key: &str,
        data: &str,
        expiry: &Bound<'_, PyAny>,
        must_create: bool,
    ) -> PyResult<bool> {
        let query = if must_create {
            "INSERT INTO zulip.django_session (session_data, expire_date, session_key)
             VALUES (%s, %s, %s)"
        } else {
            "UPDATE zulip.django_session SET session_data = %s, expire_date = %s
             WHERE session_key = %s"
        };
        cursor.call_method1("execute", (query, (data, expiry, key)))?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn load_django_session<'py>(
        cursor: &Bound<'py, PyAny>,
        key: &str,
        now: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT session_key, session_data, expire_date
                 FROM zulip.django_session
                 WHERE session_key = %s AND expire_date > %s",
                (key, now),
            ),
        )?;
        cursor.call_method0("fetchone")
    }

    #[pyfunction]
    fn delete_django_session(cursor: &Bound<'_, PyAny>, key: &str) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "DELETE FROM zulip.django_session WHERE session_key = %s",
                (key,),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn clear_expired_django_sessions(
        cursor: &Bound<'_, PyAny>,
        cutoff: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "DELETE FROM zulip.django_session WHERE expire_date < %s",
                (cutoff,),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn scan_django_sessions_for_revocation(
        cursor: &Bound<'_, PyAny>,
        include_user: bool,
    ) -> PyResult<()> {
        let query = if include_user {
            "SELECT session_key, session_data FROM zulip.django_session"
        } else {
            "SELECT session_key FROM zulip.django_session"
        };
        cursor.call_method1("execute", (query,))?;
        Ok(())
    }

    #[pyfunction]
    fn read_session_revocation_account_status(
        cursor: &Bound<'_, PyAny>,
        user_ids: Vec<i32>,
    ) -> PyResult<HashMap<i32, bool>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT profile.id, (NOT profile.is_active OR realm.deactivated)
                 FROM zulip.zerver_userprofile AS profile
                 JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
                 WHERE profile.id = ANY(%s::integer[])",
                (user_ids,),
            ),
        )?;
        let rows: Vec<(i32, bool)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().collect())
    }

    #[pyfunction]
    fn read_session_revocation_realm_members<'py>(
        cursor: &Bound<'py, PyAny>,
        realm_id: i32,
    ) -> PyResult<Bound<'py, PySet>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT ARRAY(SELECT id FROM zulip.zerver_userprofile WHERE realm_id = %s)",
                (realm_id,),
            ),
        )?;
        let row = cursor.call_method0("fetchone")?;
        let ids = row.get_item(0)?.cast_into::<PyList>()?;
        PySet::new(cursor.py(), ids.iter())
    }

    #[pyfunction]
    fn insert_account_creation_memberships(
        cursor: &Bound<'_, PyAny>,
        target: i32,
        groups: &Bound<'_, PyList>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                crate::account_creation_writes::INSERT_MEMBERSHIPS,
                (target, groups),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_account_creation_audit(
        cursor: &Bound<'_, PyAny>,
        realm: i32,
        actor: i32,
        target: i32,
        joined: &Bound<'_, PyAny>,
        counts: &str,
        groups: &Bound<'_, PyList>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                crate::account_creation_writes::INSERT_AUDIT,
                (realm, actor, target, joined, counts, groups),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_signup_group_membership_audit(
        cursor: &Bound<'_, PyAny>,
        realm: i32,
        actor: Option<i32>,
        target: i32,
        event_time: &Bound<'_, PyAny>,
        event_type: i16,
        groups: &Bound<'_, PyList>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, modified_user_group_id,
                     event_type, event_time, extra_data, backfilled)
                 SELECT %s, %s, %s, group_id, %s, %s, '{}'::jsonb, false
                 FROM unnest(%s::bigint[]) WITH ORDINALITY AS membership(group_id, position)
                 ORDER BY position",
                (realm, actor, target, event_type, event_time, groups),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn write_user_delivery_email(
        cursor: &Bound<'_, PyAny>,
        target: i32,
        realm: i32,
        email: &str,
        public_email: bool,
    ) -> PyResult<bool> {
        if public_email {
            cursor.call_method1(
                "execute",
                (
                    "UPDATE zulip.zerver_userprofile SET delivery_email = %s, email = %s
                     WHERE id = %s AND realm_id = %s",
                    (email, email, target, realm),
                ),
            )?;
        } else {
            cursor.call_method1(
                "execute",
                (
                    "UPDATE zulip.zerver_userprofile SET delivery_email = %s
                     WHERE id = %s AND realm_id = %s",
                    (email, target, realm),
                ),
            )?;
        }
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn write_user_delivery_email_audit(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, event_type, event_time, extra_data,
                     backfilled)
                 VALUES (%(realm)s, %(actor)s, %(target)s, 125, %(event_time)s,
                    jsonb_build_object('1', %(old_email)s::text, '2', %(new_email)s::text), false)",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_account_profile<'py>(
        cursor: &Bound<'py, PyAny>,
        columns: Vec<String>,
        values: &Bound<'py, PyTuple>,
        returning: Vec<String>,
    ) -> PyResult<Bound<'py, PyAny>> {
        if columns.is_empty()
            || returning.is_empty()
            || columns.len() != values.len()
            || columns.iter().chain(&returning).any(|column| {
                column.is_empty()
                    || !column.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            })
        {
            return Err(PyValueError::new_err("Invalid account profile columns"));
        }
        let placeholders = std::iter::repeat_n("%s", columns.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO zulip.zerver_userprofile (\"{}\") VALUES ({placeholders}) RETURNING \"{}\"",
            columns.join("\", \""),
            returning.join("\", \""),
        );
        cursor.call_method1("execute", (sql, values))?;
        cursor.call_method0("fetchone")
    }

    #[pyfunction]
    fn write_user_terms_version(
        cursor: &Bound<'_, PyAny>,
        target: i32,
        realm: i32,
        version: Option<&str>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_userprofile SET tos_version = %s
                 WHERE id = %s AND realm_id = %s",
                (version, target, realm),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn write_user_terms_audit(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, event_type, event_time, extra_data,
                     backfilled)
                 VALUES (%(realm)s, %(target)s, %(target)s, 126, %(event_time)s,
                    jsonb_build_object('1', %(old_version)s::text, '2', %(new_version)s::text), false)",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn read_auth_page_user_defaults(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
    ) -> PyResult<Option<(i16, String)>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT email_address_visibility, emojiset FROM zulip.zerver_realmuserdefault
                 WHERE realm_id = %s LIMIT 2",
                (realm_id,),
            ),
        )?;
        let rows: Vec<(i16, String)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(if rows.len() == 1 {
            rows.into_iter().next()
        } else {
            None
        })
    }

    #[pyfunction]
    fn copy_signup_onboarding_steps(
        cursor: &Bound<'_, PyAny>,
        source_id: i32,
        target_id: i32,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
                 SELECT %s, onboarding_step, timestamp FROM zulip.zerver_onboardingstep WHERE user_id = %s",
                (target_id, source_id),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_signup_subscriptions(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        user_active: bool,
        rows: Vec<(i32, String, Option<bool>)>,
    ) -> PyResult<HashMap<i32, i64>> {
        let mut recipients = Vec::with_capacity(rows.len());
        let mut colors = Vec::with_capacity(rows.len());
        let mut push_notifications = Vec::with_capacity(rows.len());
        for (recipient_id, color, push) in rows {
            recipients.push(recipient_id);
            colors.push(color);
            push_notifications.push(push);
        }
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_subscription
                    (user_profile_id, recipient_id, active, is_user_active, color,
                     is_muted, pin_to_top, push_notifications)
                 SELECT %s, recipient_id, true, %s, color, false, false, push
                 FROM unnest(%s::integer[], %s::text[], %s::boolean[])
                     WITH ORDINALITY AS prepared(recipient_id, color, push, position)
                 ORDER BY position RETURNING recipient_id, id",
                (user_id, user_active, recipients, colors, push_notifications),
            ),
        )?;
        let rows: Vec<(i32, i64)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().collect())
    }

    #[pyfunction]
    fn insert_signup_subscription_audit(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        actor_id: Option<i32>,
        user_id: i32,
        event_time: &Bound<'_, PyAny>,
        event_type: i16,
        stream_ids: Vec<i32>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, event_type, event_time,
                     modified_stream_id, event_last_message_id, extra_data, backfilled)
                 SELECT %s, %s, %s, %s, %s, stream_id,
                        coalesce((SELECT max(id) FROM zulip.zerver_message), -1), '{}'::jsonb, false
                 FROM unnest(%s::integer[]) WITH ORDINALITY AS prepared(stream_id, position)
                 ORDER BY position",
                (
                    realm_id, actor_id, user_id, event_type, event_time, stream_ids,
                ),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn star_signup_welcome_messages(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        message_ids: Vec<i32>,
        starred: i64,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_usermessage SET flags = flags | %s::bigint
                 WHERE user_profile_id = %s AND message_id = ANY(%s::integer[])",
                (starred, user_id, message_ids),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn record_signup_visibility_banner(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        timestamp: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
                 VALUES (%s, 'visibility_policy_banner', %s)
                 ON CONFLICT (user_id, onboarding_step) DO NOTHING",
                (user_id, timestamp),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn write_signup_history(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        user_id: i32,
        recipient_ids: Vec<i32>,
        limits: (i64, i64),
        masks: (i64, i64, i64, i64),
    ) -> PyResult<bool> {
        let (recent_limit, unread_limit) = limits;
        let (historical, read, starred, onboarding_starred) = masks;
        // Multiple tracking rows for one message have no defined order in Django.
        // Let the caller handle those realms before writing any rows.
        cursor.call_method1(
            "execute",
            (
                "WITH recent AS MATERIALIZED (
                    SELECT id AS message_id FROM zulip.zerver_message
                    WHERE realm_id = %s AND recipient_id = ANY(%s::integer[])
                    ORDER BY id DESC LIMIT %s
                 ), tracked AS MATERIALIZED (
                    SELECT message_id, bool_or(flags & %s::bigint <> 0) AS starred,
                           count(*) AS copies
                    FROM zulip.zerver_onboardingusermessage WHERE realm_id = %s
                    GROUP BY message_id
                 ), policy AS (
                    SELECT NOT EXISTS (SELECT 1 FROM tracked WHERE copies > 1) AS supported,
                           EXISTS (SELECT 1 FROM tracked) AS has_tracked
                 ), candidates AS (
                    SELECT coalesce(recent.message_id, tracked.message_id) AS message_id,
                           tracked.message_id IS NOT NULL AS is_tracked, tracked.starred,
                           row_number() OVER (
                               ORDER BY coalesce(recent.message_id, tracked.message_id) DESC
                           ) AS newest_rank
                    FROM recent FULL JOIN tracked USING (message_id)
                    WHERE NOT EXISTS (
                        SELECT 1 FROM zulip.zerver_usermessage AS delivered
                        WHERE delivered.user_profile_id = %s
                          AND delivered.message_id = recent.message_id
                    )
                 ), inserted AS (
                    INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
                    SELECT %s, message_id, %s::bigint
                         | CASE WHEN starred THEN %s::bigint ELSE 0 END
                         | CASE WHEN (policy.has_tracked AND NOT is_tracked)
                                      OR (NOT policy.has_tracked AND %s AND newest_rank > %s)
                                THEN %s::bigint ELSE 0 END
                    FROM candidates CROSS JOIN policy WHERE policy.supported
                    ORDER BY message_id
                 ) SELECT supported FROM policy",
                (
                    realm_id,
                    recipient_ids,
                    recent_limit,
                    onboarding_starred,
                    realm_id,
                    user_id,
                    user_id,
                    historical,
                    starred,
                    unread_limit > 0,
                    unread_limit,
                    read,
                ),
            ),
        )?;
        let (supported,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(supported)
    }

    #[pyfunction]
    fn read_signup_stream_group_names(
        cursor: &Bound<'_, PyAny>,
        group_ids: &Bound<'_, PyList>,
    ) -> PyResult<HashMap<i64, Vec<String>>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT link.defaultstreamgroup_id, array_agg(stream.name ORDER BY stream.name, stream.id)
                 FROM zulip.zerver_defaultstreamgroup_streams link
                 JOIN zulip.zerver_stream stream ON stream.id = link.stream_id
                 WHERE link.defaultstreamgroup_id = ANY(%s::bigint[])
                 GROUP BY link.defaultstreamgroup_id",
                (group_ids,),
            ),
        )?;
        let rows: Vec<(i64, Vec<String>)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().collect())
    }

    #[pyfunction]
    fn write_email_preference(
        cursor: &Bound<'_, PyAny>,
        setting: &str,
        value: bool,
        audit: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        let query = match setting {
            "enable_digest_emails" => {
                "UPDATE zulip.zerver_userprofile SET enable_digest_emails = %s WHERE id = %s"
            }
            "enable_login_emails" => {
                "UPDATE zulip.zerver_userprofile SET enable_login_emails = %s WHERE id = %s"
            }
            "enable_marketing_emails" => {
                "UPDATE zulip.zerver_userprofile SET enable_marketing_emails = %s WHERE id = %s"
            }
            "enable_offline_email_notifications" => {
                "UPDATE zulip.zerver_userprofile SET enable_offline_email_notifications = %s WHERE id = %s"
            }
            _ => return Err(PyValueError::new_err("Unsupported email preference")),
        };
        let target = audit
            .get_item("target")?
            .ok_or_else(|| PyValueError::new_err("Missing email preference user ID"))?;
        cursor.call_method1("execute", (query, (value, target)))?;
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, event_type, event_time, extra_data,
                     backfilled)
                 VALUES (%(realm)s, %(actor)s, %(target)s, %(event_type)s, %(event_time)s,
                         %(extra_data)s::jsonb, false)",
                audit,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn write_first_login_field(
        cursor: &Bound<'_, PyAny>,
        target: i32,
        field: &str,
        value: &Bound<'_, PyAny>,
    ) -> PyResult<bool> {
        let query = match field {
            "is_imported_stub" => {
                "UPDATE zulip.zerver_userprofile SET is_imported_stub = %s WHERE id = %s"
            }
            "date_joined" => "UPDATE zulip.zerver_userprofile SET date_joined = %s WHERE id = %s",
            _ => {
                return Err(PyValueError::new_err(
                    "Unsupported first login profile field",
                ));
            }
        };
        cursor.call_method1("execute", (query, (value, target)))?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn write_first_login_audit(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, event_type, event_time, extra_data,
                     backfilled)
                 VALUES (%(realm)s, %(target)s, %(target)s, %(event_type)s, %(event_time)s,
                         %(extra_data)s::jsonb, false)",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn write_role_membership(
        cursor: &Bound<'_, PyAny>,
        realm: i32,
        target: i32,
        actor: Option<i32>,
        old_group: i64,
        new_group: i64,
        event_time: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "WITH request(realm, actor, target, recorded_at, old_group, new_group) AS (
                     VALUES (%s::integer, %s::integer, %s::integer, %s::timestamptz,
                             %s::bigint, %s::bigint)
                 ), membership AS (
                     INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id)
                     SELECT target, new_group FROM request
                     RETURNING user_profile_id
                 )
                 INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, modified_user_id, modified_user_group_id,
                     event_type, event_time, extra_data, backfilled)
                 SELECT request.realm, request.actor, request.target, changes.group_id,
                        changes.event_type, request.recorded_at, '{}'::jsonb, false
                 FROM request JOIN membership ON membership.user_profile_id = request.target
                 CROSS JOIN LATERAL (
                     VALUES (1, request.old_group, 704), (2, request.new_group, 703)
                 ) AS changes(position, group_id, event_type)
                 ORDER BY changes.position",
                (realm, actor, target, event_time, old_group, new_group),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn sign_password_reset_payload(
        salt: &[u8],
        secret: &str,
        timestamp: &str,
        payload: &[u8],
    ) -> String {
        crate::django_signing::sign_password_reset_payload(salt, secret, timestamp, payload)
    }

    #[pyfunction]
    fn encode_oauth_authorization_query(parameters: Vec<(String, String)>) -> String {
        crate::url_fragments::encode_oauth_authorization_query(&parameters)
    }

    #[pyfunction]
    fn generate_oauth_state() -> PyResult<String> {
        use rand::{SeedableRng, distr::Alphanumeric, distr::SampleString, rngs::SysRng};

        let mut rng = rand::rngs::StdRng::try_from_rng(&mut SysRng)
            .map_err(|_| pyo3::exceptions::PyOSError::new_err("Could not generate OAuth state"))?;
        Ok(Alphanumeric.sample_string(&mut rng, 32))
    }

    #[pyfunction]
    fn oauth_states_match(requested: &[u8], stored: &[u8]) -> bool {
        use ctutils::CtEq;

        bool::from(requested.ct_eq(stored))
    }

    #[pyfunction]
    fn rewrite_sentry_envelope<'py>(
        py: Python<'py>,
        header: &[u8],
        items: &[u8],
        remote_address: Option<&str>,
        loads: &Bound<'py, PyAny>,
        dumps: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyBytes>>> {
        crate::python_sentry_envelope::rewrite(py, header, items, remote_address, loads, dumps)
    }

    #[pyfunction]
    fn verify_django_hs256_email(
        token: &Bound<'_, PyString>,
        key: &[u8],
        timestamp: f64,
    ) -> Option<String> {
        use std::time::{Duration, UNIX_EPOCH};

        let now = UNIX_EPOCH.checked_add(Duration::try_from_secs_f64(timestamp).ok()?)?;
        match crate::api_jwt_token::authenticate_standard(token.to_str().ok()?, key, now) {
            crate::api_jwt_token::Claims::Authenticated(email) => Some(email),
            _ => None,
        }
    }

    #[cfg(feature = "password-verification")]
    #[pyfunction]
    fn verify_django_argon2(
        py: Python<'_>,
        password: &Bound<'_, PyString>,
        encoded: &Bound<'_, PyString>,
    ) -> Option<bool> {
        let password = password.to_str().ok()?;
        if password.len() > 4096 {
            return None;
        }
        let hash = crate::password_verification::current_hash(encoded.to_str().ok()?)?;
        Some(py.detach(|| crate::password_verification::verify(password, hash)))
    }

    #[cfg(feature = "password-verification")]
    #[pyfunction]
    fn encode_django_argon2(
        py: Python<'_>,
        password: &Bound<'_, PyString>,
        salt: &Bound<'_, PyString>,
    ) -> Option<String> {
        let password = password.to_str().ok()?;
        let salt = salt.to_str().ok()?.as_bytes();
        if password.len() > 4096 || salt.len() != 22 || !salt.iter().all(u8::is_ascii_alphanumeric)
        {
            return None;
        }
        py.detach(|| crate::password_verification::encode_current(password, salt))
    }

    #[pyfunction]
    fn write_signup_confirmation(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "WITH preregistration AS (
                    INSERT INTO zulip.zerver_preregistrationuser
                        (email, full_name_validated, notify_referrer_on_join, invited_at,
                         realm_creation, password_required, status, realm_id, invited_as,
                         include_realm_default_subscriptions, is_realm_importer,
                         multiuse_invite_id, welcome_message_custom_text)
                    VALUES (%(email)s, false, true, %(invited_at)s,
                            false, true, 0, %(realm)s, %(role)s, %(include_defaults)s, false,
                            %(invite)s, %(welcome_text)s)
                    RETURNING id
                 ), channels AS (
                    INSERT INTO zulip.zerver_preregistrationuser_streams
                        (preregistrationuser_id, stream_id)
                    SELECT preregistration.id, source.stream_id
                    FROM preregistration CROSS JOIN zulip.zerver_multiuseinvite_streams AS source
                    WHERE source.multiuseinvite_id = %(invite)s
                 ), user_groups AS (
                    INSERT INTO zulip.zerver_preregistrationuser_groups
                        (preregistrationuser_id, namedusergroup_id)
                    SELECT preregistration.id, source.namedusergroup_id
                    FROM preregistration CROSS JOIN zulip.zerver_multiuseinvite_groups AS source
                    WHERE source.multiuseinvite_id = %(invite)s
                 )
                 INSERT INTO zulip.confirmation_confirmation
                     (content_type_id, object_id, date_sent, confirmation_key, expiry_date,
                      realm_id, type)
                 SELECT %(content_type)s, id, %(date_sent)s, %(key)s, %(expiry_date)s,
                        %(realm)s, %(confirmation_type)s FROM preregistration",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_invitation_preregistration(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<i64> {
        cursor.call_method1(
            "execute",
            (
                "WITH preregistration AS (
                    INSERT INTO zulip.zerver_preregistrationuser
                        (email, full_name, full_name_validated, referred_by_id,
                         notify_referrer_on_join, invited_at, realm_creation, welcome_message_custom_text,
                         password_required, status, realm_id, invited_as, multiuse_invite_id,
                         created_user_id, include_realm_default_subscriptions, is_realm_importer,
                         external_auth_method_name, external_auth_id)
                    VALUES (%(email)s, %(full_name)s, %(full_name_validated)s, %(referred_by)s,
                            %(notify_referrer_on_join)s, %(invited_at)s, %(realm_creation)s, %(welcome_text)s,
                            %(password_required)s, %(status)s, %(realm)s, %(role)s, %(multiuse_invite)s,
                            %(created_user)s, %(include_defaults)s, %(is_realm_importer)s,
                            %(external_auth_method_name)s, %(external_auth_id)s)
                    RETURNING id
                 ), channels AS (
                    INSERT INTO zulip.zerver_preregistrationuser_streams
                        (preregistrationuser_id, stream_id)
                    SELECT DISTINCT preregistration.id, channel_id
                    FROM preregistration CROSS JOIN unnest(%(streams)s::bigint[]) AS channel_id
                 ), user_groups AS (
                    INSERT INTO zulip.zerver_preregistrationuser_groups
                        (preregistrationuser_id, namedusergroup_id)
                    SELECT DISTINCT preregistration.id, group_id
                    FROM preregistration CROSS JOIN unnest(%(groups)s::bigint[]) AS group_id
                 )
                 SELECT id FROM preregistration",
                fields,
            ),
        )?;
        let (id,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(id)
    }

    #[pyfunction]
    fn update_revoked_invitation_status(
        cursor: &Bound<'_, PyAny>,
        invitation_id: i64,
        status: i32,
        multiuse: bool,
    ) -> PyResult<bool> {
        let query = if multiuse {
            "UPDATE zulip.zerver_multiuseinvite SET status = %s WHERE id = %s"
        } else {
            "UPDATE zulip.zerver_preregistrationuser SET status = %s WHERE id = %s"
        };
        cursor.call_method1("execute", (query, (status, invitation_id)))?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn insert_invitation_revocation_audit(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id, acting_user_id, event_type, event_time, backfilled, scrubbed, extra_data)
                 VALUES (%(realm)s, %(actor)s, %(event_type)s, %(event_time)s, false, false,
                         jsonb_build_object('confirmation_id', %(confirmation_id)s::bigint,
                                            'invitation_type', %(invitation_type)s::smallint,
                                            'invitation_object_id', %(invitation_object_id)s::bigint))",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn clear_invitation_reminders(
        cursor: &Bound<'_, PyAny>,
        email: &Bound<'_, PyString>,
        reminder_type: i16,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "SELECT id FROM zulip.zerver_scheduledemail
                 WHERE type = %s AND UPPER(address::text) = UPPER(%s)
                 ORDER BY id FOR UPDATE",
                (reminder_type, email),
            ),
        )?;
        let rows: Vec<(i64,)> = cursor.call_method0("fetchall")?.extract()?;
        if !rows.is_empty() {
            // Read recipient rows after taking the email locks, with a fresh statement snapshot.
            let ids = PyList::new(cursor.py(), rows.into_iter().map(|(id,)| id))?;
            cursor.call_method1(
                "execute",
                (
                    "WITH recipients AS (
                        DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id = ANY(%s::bigint[])
                     )
                     DELETE FROM zulip.zerver_scheduledemail WHERE id = ANY(%s::bigint[])",
                    (&ids, &ids),
                ),
            )?;
        }
        Ok(())
    }

    #[pyfunction]
    fn clear_scheduled_email_recipients(
        cursor: &Bound<'_, PyAny>,
        user_ids: &Bound<'_, PyList>,
        email_type: Option<i16>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "SELECT email.id FROM zulip.zerver_scheduledemail email
                 WHERE (%s::smallint IS NULL OR email.type = %s)
                   AND EXISTS (
                       SELECT 1 FROM zulip.zerver_scheduledemail_users recipient
                       WHERE recipient.scheduledemail_id = email.id
                         AND recipient.userprofile_id = ANY(%s::integer[])
                   )
                 ORDER BY email.id FOR UPDATE",
                (email_type, email_type, user_ids),
            ),
        )?;
        let rows: Vec<(i64,)> = cursor.call_method0("fetchall")?.extract()?;
        if rows.is_empty() {
            return Ok(());
        }

        let email_ids = PyList::new(cursor.py(), rows.into_iter().map(|(id,)| id))?;
        cursor.call_method1(
            "execute",
            (
                "DELETE FROM zulip.zerver_scheduledemail_users
                 WHERE scheduledemail_id = ANY(%s::bigint[]) AND userprofile_id = ANY(%s::integer[])",
                (&email_ids, user_ids),
            ),
        )?;
        // Check for remaining recipients after the targeted rows have been deleted.
        cursor.call_method1(
            "execute",
            (
                "DELETE FROM zulip.zerver_scheduledemail email
                 WHERE email.id = ANY(%s::bigint[])
                   AND NOT EXISTS (
                       SELECT 1 FROM zulip.zerver_scheduledemail_users recipient
                       WHERE recipient.scheduledemail_id = email.id
                   )",
                (&email_ids,),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_multiuse_invitation(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<i64> {
        cursor.call_method1(
            "execute",
            (
                "WITH invitation AS (
                    INSERT INTO zulip.zerver_multiuseinvite
                        (realm_id, referred_by_id, invited_as, include_realm_default_subscriptions,
                         welcome_message_custom_text, status)
                    VALUES (%(realm)s, %(referred_by)s, %(role)s, %(include_defaults)s,
                            %(welcome_text)s, %(status)s)
                    RETURNING id
                 ), channels AS (
                    INSERT INTO zulip.zerver_multiuseinvite_streams (multiuseinvite_id, stream_id)
                    SELECT DISTINCT invitation.id, channel_id
                    FROM invitation CROSS JOIN unnest(%(streams)s::bigint[]) AS channel_id
                 ), user_groups AS (
                    INSERT INTO zulip.zerver_multiuseinvite_groups (multiuseinvite_id, namedusergroup_id)
                    SELECT DISTINCT invitation.id, group_id
                    FROM invitation CROSS JOIN unnest(%(groups)s::bigint[]) AS group_id
                 )
                 SELECT id FROM invitation",
                fields,
            ),
        )?;
        let (id,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(id)
    }

    #[pyfunction]
    fn insert_invitation_confirmation(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyTuple>,
    ) -> PyResult<i64> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.confirmation_confirmation
                    (content_type_id, object_id, date_sent, confirmation_key, expiry_date,
                     realm_id, type)
                 VALUES (%s, %s, %s, %s, %s, %s, %s)
                 RETURNING id",
                fields,
            ),
        )?;
        let (id,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(id)
    }

    #[pyfunction]
    fn write_realm_signup_confirmation(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "WITH preregistration AS (
                    INSERT INTO zulip.zerver_preregistrationrealm
                        (email, name, string_id, org_type, default_language, data_import_metadata,
                         status)
                    VALUES (%(email)s, %(name)s, %(subdomain)s, %(org_type)s, %(language)s,
                            jsonb_build_object('import_from', %(import_from)s::text), 0)
                    RETURNING id
                 )
                 INSERT INTO zulip.confirmation_confirmation
                     (content_type_id, object_id, date_sent, confirmation_key, expiry_date,
                      realm_id, type)
                 SELECT %(content_type)s, id, %(date_sent)s, %(key)s, %(expiry_date)s,
                        NULL, %(confirmation_type)s FROM preregistration",
                fields,
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn read_external_auth_linked_email(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        method: &str,
        external_id: &str,
    ) -> PyResult<Vec<(Option<String>,)>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT profile.delivery_email FROM zulip.zerver_externalauthid AS link
                 LEFT JOIN zulip.zerver_userprofile AS profile
                    ON profile.id = link.user_id AND profile.realm_id = link.realm_id
                 WHERE link.realm_id = %s AND link.external_auth_method_name = %s
                   AND link.external_auth_id = %s
                 LIMIT 2",
                (realm_id, method, external_id),
            ),
        )?;
        cursor.call_method0("fetchall")?.extract()
    }

    #[pyfunction]
    fn read_external_auth_id_for_user(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        method: &str,
    ) -> PyResult<Vec<(i64, String)>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT id, external_auth_id FROM zulip.zerver_externalauthid
                 WHERE user_id = %s AND external_auth_method_name = %s ORDER BY id LIMIT 2",
                (user_id, method),
            ),
        )?;
        cursor.call_method0("fetchall")?.extract()
    }

    #[pyfunction]
    fn update_ldap_external_auth_id(
        cursor: &Bound<'_, PyAny>,
        row_id: i64,
        external_id: &str,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_externalauthid SET external_auth_id = %s WHERE id = %s",
                (external_id, row_id),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn insert_external_auth_ids(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        realm_id: i32,
        methods: &Bound<'_, PyList>,
        external_ids: &Bound<'_, PyList>,
        timestamps: &Bound<'_, PyList>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.zerver_externalauthid
                    (user_id, realm_id, external_auth_method_name, external_auth_id, date_created)
                 SELECT %s, %s, method, external_id, date_created
                 FROM unnest(%s::text[], %s::text[], %s::timestamptz[])
                     WITH ORDINALITY AS prepared(method, external_id, date_created, position)
                 ORDER BY position",
                (user_id, realm_id, methods, external_ids, timestamps),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn link_realm_signup_record(
        cursor: &Bound<'_, PyAny>,
        preregistration_id: i64,
        related_id: i32,
        status: Option<i32>,
    ) -> PyResult<bool> {
        if let Some(status) = status {
            cursor.call_method1(
                "execute",
                (
                    "UPDATE zulip.zerver_preregistrationrealm SET created_realm_id = %s, status = %s
                     WHERE id = %s",
                    (related_id, status, preregistration_id),
                ),
            )?;
        } else {
            cursor.call_method1(
                "execute",
                (
                    "UPDATE zulip.zerver_preregistrationrealm SET created_user_id = %s WHERE id = %s",
                    (related_id, preregistration_id),
                ),
            )?;
        }
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn attribute_realm_signup_audit(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        owner_id: i32,
        event_type: i16,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_realmauditlog SET acting_user_id = %s
                 WHERE id = (
                     SELECT id FROM zulip.zerver_realmauditlog
                     WHERE realm_id = %s AND event_type = %s ORDER BY id DESC LIMIT 1
                 )",
                (owner_id, realm_id, event_type),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn read_signup_confirmation<'py>(
        cursor: &Bound<'py, PyAny>,
        key: &str,
        confirmation_types: Vec<i16>,
    ) -> PyResult<Bound<'py, PyAny>> {
        read_confirmation_row(cursor, key, confirmation_types, true)
    }

    #[pyfunction]
    fn read_unsubscribe_confirmation<'py>(
        cursor: &Bound<'py, PyAny>,
        key: &str,
        confirmation_types: Vec<i16>,
    ) -> PyResult<Bound<'py, PyAny>> {
        read_confirmation_row(cursor, key, confirmation_types, false)
    }

    fn read_confirmation_row<'py>(
        cursor: &Bound<'py, PyAny>,
        key: &str,
        confirmation_types: Vec<i16>,
        require_single_object_confirmation: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "WITH matching AS (
                    SELECT id, object_id, type, expiry_date, content_type_id
                    FROM zulip.confirmation_confirmation
                    WHERE confirmation_key = %s AND type = ANY(%s::smallint[])
                 )
                 SELECT m.object_id, m.type, m.expiry_date, content_type.model
                 FROM matching m
                 JOIN zulip.django_content_type content_type ON content_type.id = m.content_type_id
                 WHERE content_type.app_label = 'zerver' AND (SELECT count(*) FROM matching) = 1
                   AND (NOT %s OR NOT EXISTS (
                       SELECT 1 FROM zulip.confirmation_confirmation other
                       WHERE other.content_type_id = m.content_type_id
                         AND other.object_id = m.object_id AND other.id <> m.id
                   ))",
                (key, confirmation_types, require_single_object_confirmation),
            ),
        )?;
        cursor.call_method0("fetchone")
    }

    #[pyfunction]
    fn find_account_matches<'py>(
        cursor: &Bound<'py, PyAny>,
        emails: Vec<String>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT account.id, account.delivery_email, realm.name, realm.string_id
                 FROM zulip.zerver_userprofile account
                 JOIN zulip.zerver_realm realm ON realm.id = account.realm_id
                 WHERE account.is_active AND NOT account.is_bot AND NOT realm.deactivated
                   AND UPPER(account.delivery_email::text) IN (
                       SELECT UPPER(email) FROM unnest(%s::text[]) AS requested(email)
                   )
                 ORDER BY account.id",
                (emails,),
            ),
        )?;
        cursor.call_method0("fetchall")
    }

    type SignupAccountFields = (i32, i32, String, String, String, String, i16);
    type SignupAccountLookupRow = (i32, i32, String, String, String, String, i16, bool);

    #[pyfunction]
    fn read_signup_account_list(
        cursor: &Bound<'_, PyAny>,
        email: &str,
    ) -> PyResult<Option<Vec<SignupAccountFields>>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT account.id, realm.id, realm.name, account.full_name,
                        account.delivery_email, account.avatar_source, account.avatar_version,
                        COUNT(*) OVER (PARTITION BY account.date_joined) > 1
                 FROM zulip.zerver_userprofile account
                 JOIN zulip.zerver_realm realm ON realm.id = account.realm_id
                 WHERE account.is_active AND NOT account.is_bot AND NOT realm.deactivated
                   AND UPPER(account.delivery_email::text) = UPPER(%s)
                 ORDER BY account.date_joined",
                (email,),
            ),
        )?;
        let rows: Vec<SignupAccountLookupRow> = cursor.call_method0("fetchall")?.extract()?;
        let mut accounts = Vec::with_capacity(rows.len());
        for (id, realm, realm_name, full_name, email, source, version, tied) in rows {
            // Django's existing query controls the initial form choice when dates tie.
            if tied {
                return Ok(None);
            }
            accounts.push((id, realm, realm_name, full_name, email, source, version));
        }
        Ok(Some(accounts))
    }

    #[pyfunction]
    fn read_signup_email_domains(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
    ) -> PyResult<SignupEmailDomains> {
        cursor.call_method1(
            "execute",
            (
                "SELECT domain, allow_subdomains FROM zulip.zerver_realmdomain WHERE realm_id = %s",
                (realm_id,),
            ),
        )?;
        let rows: Vec<(String, bool)> = cursor.call_method0("fetchall")?.extract()?;
        let mut domains = HashMap::new();
        for (domain, allow_subdomains) in rows {
            domains
                .entry(domain.into_bytes())
                .and_modify(|allowed| *allowed |= allow_subdomains)
                .or_insert(allow_subdomains);
        }
        Ok(SignupEmailDomains { domains })
    }

    #[pyfunction]
    fn find_existing_email_account<'py>(
        cursor: &Bound<'py, PyAny>,
        realm_id: i32,
        email: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT delivery_email, is_active, is_mirror_dummy
                 FROM zulip.zerver_userprofile
                 WHERE realm_id = %s AND UPPER(delivery_email::text) = UPPER(%s)",
                (realm_id, email),
            ),
        )?;
        cursor.call_method0("fetchall")
    }

    #[pyfunction]
    fn read_invitation_admins(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        owner_role: i32,
        admin_role: i32,
    ) -> PyResult<Vec<i32>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT id FROM zulip.zerver_userprofile
                 WHERE realm_id = %s AND is_active AND role IN (%s, %s)",
                (realm_id, owner_role, admin_role),
            ),
        )?;
        let rows: Vec<(i32,)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    #[pyfunction]
    fn expire_invitation_confirmations(
        cursor: &Bound<'_, PyAny>,
        confirmation_ids: &Bound<'_, PyList>,
        expiry: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.confirmation_confirmation
                 SET expiry_date = %s WHERE id = ANY(%s::bigint[])",
                (expiry, confirmation_ids),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn read_email_invitation_expiries(
        cursor: &Bound<'_, PyAny>,
        content_type_id: i32,
        invitation_ids: &Bound<'_, PyList>,
        referrer_ids: &Bound<'_, PyList>,
    ) -> PyResult<HashMap<i64, Py<PyAny>>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT requested.id, MIN(c.expiry_date)
                 FROM unnest(%s::bigint[], %s::integer[]) AS requested(id, referrer_id)
                 JOIN zulip.zerver_userprofile AS u ON u.id = requested.referrer_id
                 JOIN zulip.confirmation_confirmation AS c
                   ON c.object_id = requested.id AND c.content_type_id = %s
                 GROUP BY requested.id HAVING COUNT(*) = 1",
                (invitation_ids, referrer_ids, content_type_id),
            ),
        )?;
        let rows: Vec<(i64, Py<PyAny>)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().collect())
    }

    #[pyfunction]
    fn read_multiuse_invitation_details(
        cursor: &Bound<'_, PyAny>,
        invitation_ids: &Bound<'_, PyList>,
    ) -> PyResult<HashMap<i64, (i32, i16, i32)>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT id, referred_by_id, invited_as, status
                 FROM zulip.zerver_multiuseinvite WHERE id = ANY(%s::bigint[])",
                (invitation_ids,),
            ),
        )?;
        let rows: Vec<(i64, i32, i16, i32)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows
            .into_iter()
            .map(|(id, referrer, role, status)| (id, (referrer, role, status)))
            .collect())
    }

    #[pyfunction]
    fn increment_invite_count(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        property: &str,
        end_time: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "INSERT INTO zulip.analytics_realmcount (realm_id, property, subgroup, end_time, value)
                 VALUES (%s, %s, NULL, %s, 1)
                 ON CONFLICT (property, end_time, realm_id) WHERE subgroup IS NULL
                 DO UPDATE SET value = analytics_realmcount.value + EXCLUDED.value",
                (realm_id, property, end_time),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn count_realm_invites<'py>(
        cursor: &Bound<'py, PyAny>,
        realm_id: i32,
        cutoff: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT COALESCE(SUM(value), 0)::text
                 FROM zulip.analytics_realmcount
                 WHERE realm_id = %s AND property = 'invites_sent::day'
                   AND subgroup IS NULL AND end_time >= %s",
                (realm_id, cutoff),
            ),
        )?;
        invite_count(cursor)
    }

    #[pyfunction]
    fn count_new_realm_invites<'py>(
        cursor: &Bound<'py, PyAny>,
        created_since: &Bound<'py, PyAny>,
        default_max: &Bound<'py, PyInt>,
        cutoff: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT COALESCE(SUM(counts.value), 0)::text
                 FROM zulip.analytics_realmcount counts
                 JOIN zulip.zerver_realm realm ON counts.realm_id = realm.id
                 WHERE realm.date_created >= %s AND realm.max_invites <= %s
                   AND counts.property = 'invites_sent::day' AND counts.subgroup IS NULL
                   AND counts.end_time >= %s",
                (created_since, default_max, cutoff),
            ),
        )?;
        invite_count(cursor)
    }

    fn invite_count<'py>(cursor: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        // PostgreSQL sums bigint into numeric. Preserve Django's unbounded integer result.
        let total = cursor.call_method0("fetchone")?.get_item(0)?;
        cursor.py().get_type::<PyInt>().call1((total,))
    }

    #[pyfunction]
    fn find_existing_email_accounts<'py>(
        cursor: &Bound<'py, PyAny>,
        realm_id: i32,
        emails: &Bound<'py, PyList>,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT delivery_email, is_active, is_mirror_dummy
                 FROM zulip.zerver_userprofile
                 WHERE realm_id = %s AND UPPER(delivery_email::text) IN (
                     SELECT UPPER(email) FROM unnest(%s::text[]) AS requested(email)
                 )",
                (realm_id, emails),
            ),
        )?;
        cursor.call_method0("fetchall")
    }

    #[pyfunction]
    fn find_login_account_locations<'py>(
        cursor: &Bound<'py, PyAny>,
        email: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT realm_id, id FROM zulip.zerver_userprofile
                 WHERE UPPER(delivery_email::text) = UPPER(%s::text)
                 ORDER BY id",
                (email,),
            ),
        )?;
        cursor.call_method0("fetchall")
    }

    #[pyfunction]
    fn password_reset_account_subdomains(
        cursor: &Bound<'_, PyAny>,
        email: &str,
    ) -> PyResult<Vec<String>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT realm.string_id FROM zulip.zerver_userprofile account
                 JOIN zulip.zerver_realm realm ON realm.id = account.realm_id
                 WHERE account.is_active AND UPPER(account.delivery_email::text) = UPPER(%s::text)
                 ORDER BY account.id",
                (email,),
            ),
        )?;
        let rows: Vec<(String,)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().map(|(subdomain,)| subdomain).collect())
    }

    #[pyfunction]
    fn find_realm_redirect_subdomain<'py>(
        cursor: &Bound<'py, PyAny>,
        subdomain: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        cursor.call_method1(
            "execute",
            (
                "SELECT string_id FROM zulip.zerver_realm WHERE string_id = %s",
                (subdomain,),
            ),
        )?;
        cursor.call_method0("fetchone")
    }

    #[pyfunction]
    fn desktop_download_link<'py>(
        platform: &str,
        fetch_tag: &Bound<'py, PyAny>,
        verify_link: &Bound<'py, PyAny>,
        format_python_link: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let (prefix, suffix) = match platform {
            "linux" => ("Zulip-", "-x86_64.AppImage"),
            "mac" | "mac-arm64" => ("Zulip-", "-arm64.dmg"),
            "mac-intel" => ("Zulip-", "-x64.dmg"),
            "windows" => ("Zulip-Web-Setup-", ".exe"),
            _ => return Ok(None),
        };
        let tag = fetch_tag.call1(("zulip-desktop",))?;
        if tag.is_truthy()? {
            let link = if let Ok(tag) = tag.cast_exact::<PyString>()
                && let Ok(tag) = tag.to_str()
            {
                let version = tag.strip_prefix('v').unwrap_or(tag);
                let link = format!(
                    "https://desktop-download.zulip.com/v{version}/{prefix}{version}{suffix}"
                );
                PyString::new(fetch_tag.py(), &link).into_any()
            } else {
                format_python_link.call1((platform, tag))?
            };
            if verify_link.call1((&link,))?.is_truthy()? {
                return Ok(Some(link));
            }
        }
        Ok(Some(
            PyString::new(
                fetch_tag.py(),
                "https://github.com/zulip/zulip-desktop/releases/latest",
            )
            .into_any(),
        ))
    }

    #[pyfunction]
    fn realm_audit_event_exists(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        event_type: i16,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "SELECT EXISTS (
                    SELECT 1 FROM zulip.zerver_realmauditlog WHERE realm_id = %s AND event_type = %s
                 )",
                (realm_id, event_type),
            ),
        )?;
        let (found,) = cursor.call_method0("fetchone")?.extract::<(bool,)>()?;
        Ok(found)
    }

    #[pyfunction]
    fn consume_signup_confirmation(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "WITH claimed AS (
                    UPDATE zulip.zerver_preregistrationuser
                    SET status = %(used)s, created_user_id = %(user)s
                    WHERE id = %(preregistration)s AND realm_id = %(realm)s
                    RETURNING id
                 ), revoked AS (
                    UPDATE zulip.zerver_preregistrationuser AS previous
                    SET status = %(revoked)s
                    FROM claimed
                    WHERE previous.id <> claimed.id AND previous.realm_id = %(realm)s
                      AND UPPER(previous.email::text) = UPPER(%(email)s::text)
                 )
                 SELECT EXISTS (SELECT 1 FROM claimed)",
                fields,
            ),
        )?;
        let (claimed,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(claimed)
    }

    fn external_login_key(token: &str) -> Option<String> {
        (token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .then(|| format!("login_key_{token}"))
    }

    #[pyfunction]
    fn store_external_login_state(
        redis: &Bound<'_, PyAny>,
        token: &str,
        payload: &Bound<'_, PyBytes>,
        expiration_seconds: i64,
    ) -> PyResult<()> {
        let Some(key) = external_login_key(token) else {
            return Err(PyValueError::new_err("Invalid external login token"));
        };
        let kwargs = PyDict::new(redis.py());
        kwargs.set_item("ex", expiration_seconds)?;
        redis.call_method("set", (key, payload), Some(&kwargs))?;
        Ok(())
    }

    #[pyfunction]
    fn take_external_login_state<'py>(
        redis: &Bound<'py, PyAny>,
        token: &str,
    ) -> PyResult<Option<Bound<'py, PyBytes>>> {
        let Some(key) = external_login_key(token) else {
            return Ok(None);
        };
        let Ok(raw) = redis.call_method1("get", (&key,))?.cast_into::<PyBytes>() else {
            return Ok(None);
        };
        let Ok(serde_json::Value::Object(fields)) = serde_json::from_slice(raw.as_bytes()) else {
            return Ok(None);
        };
        if ["email", "subdomain"]
            .iter()
            .any(|field| fields.get(*field).is_none_or(serde_json::Value::is_null))
        {
            return Ok(None);
        }
        let deleted: u32 = redis
            .call_method1(
                "eval",
                (
                    "if redis.call('GET', KEYS[1]) == ARGV[1] then
                         return redis.call('DEL', KEYS[1])
                     end
                     return 0",
                    1,
                    &key,
                    &raw,
                ),
            )?
            .extract()?;
        Ok((deleted == 1).then_some(raw))
    }

    #[pymodule_init]
    fn export_capabilities(module: &Bound<'_, PyModule>) -> PyResult<()> {
        module.add("WIDGET_PARSER_API", 1)?;
        module.add("VISIBLE_TOPIC_HISTORY_API", 1)?;
        module.add("RAW_GLOBAL_MOBILE_COMPATIBILITY_API", 1)?;
        module.add("SERVER_UPGRADE_NOTICE_API", 1)?;
        module.add("DESKTOP_COMPATIBILITY_STATUS_API", 1)?;
        module.add("RAW_DESKTOP_COMPATIBILITY_API", 1)?;
        module.add("RAW_PRONOUNS_COMPATIBILITY_API", 1)?;
        module.add("REALM_SUBDOMAIN_AVAILABILITY_API", 1)?;
        module.add("REALM_SUBDOMAIN_RESERVATIONS_API", 1)?;
        module.add("ANTISPAM_CHALLENGE_API", 1)?;
        module.add("SCIM_RESOURCE_API", 1)?;
        module.add("SESSION_ENCODING_API", 1)?;
        module.add("SESSION_DECODING_API", 1)?;
        module.add("SESSION_PERSISTENCE_API", 1)?;
        module.add("SESSION_DATABASE_READ_API", 1)?;
        module.add("SESSION_DATABASE_DELETE_API", 1)?;
        module.add("SESSION_EXPIRED_CLEANUP_API", 1)?;
        module.add("SESSION_REVOCATION_SCAN_API", 1)?;
        module.add("SESSION_REVOCATION_ACCOUNT_STATUS_API", 1)?;
        module.add("SESSION_REVOCATION_REALM_MEMBERS_API", 1)?;
        module.add("ACCOUNT_CREATION_WRITE_API", 1)?;
        module.add("SIGNUP_GROUP_MEMBERSHIP_WRITE_API", 1)?;
        module.add("ACCOUNT_PROFILE_INSERT_API", 1)?;
        module.add("USER_EMAIL_WRITE_API", 1)?;
        module.add("USER_TERMS_WRITE_API", 1)?;
        module.add("FIRST_LOGIN_PROFILE_WRITE_API", 1)?;
        module.add("EMAIL_PREFERENCE_WRITE_API", 1)?;
        module.add("AUTH_PAGE_USER_DEFAULTS_READ_API", 1)?;
        module.add("SIGNUP_STREAM_GROUP_READ_API", 1)?;
        module.add("SIGNUP_ONBOARDING_COPY_API", 1)?;
        module.add("SIGNUP_HISTORY_WRITE_API", 1)?;
        module.add("SIGNUP_WELCOME_WRITE_API", 1)?;
        module.add("SIGNUP_SUBSCRIPTION_WRITE_API", 1)?;
        module.add("ROLE_MEMBERSHIP_WRITE_API", 1)?;
        module.add("PASSWORD_RESET_TOKEN_API", 1)?;
        module.add("PASSWORD_RESET_ACCOUNT_LOOKUP_API", 1)?;
        module.add("REALM_REDIRECT_LOOKUP_API", 1)?;
        module.add("DEACTIVATION_NOTICE_READ_API", 1)?;
        module.add("EXISTING_EMAIL_READ_API", 1)?;
        module.add("EXISTING_EMAIL_BATCH_READ_API", 1)?;
        module.add("INVITE_COUNT_READ_API", 1)?;
        module.add("INVITE_COUNT_WRITE_API", 1)?;
        module.add("INVITATION_AUDIENCE_READ_API", 1)?;
        module.add("DEACTIVATED_USER_INVITATION_EXPIRY_API", 1)?;
        module.add("EMAIL_INVITATION_LIST_READ_API", 1)?;
        module.add("MULTIUSE_INVITATION_LIST_READ_API", 1)?;
        module.add("INVITATION_CONFIRMATION_WRITE_API", 1)?;
        module.add("INVITATION_PREREGISTRATION_WRITE_API", 1)?;
        module.add("MULTIUSE_INVITATION_WRITE_API", 1)?;
        module.add("INVITATION_REMINDER_CLEAR_API", 1)?;
        module.add("SCHEDULED_EMAIL_RECIPIENT_CLEAR_API", 1)?;
        module.add("INVITATION_REVOCATION_WRITE_API", 1)?;
        module.add("SIGNUP_EMAIL_DOMAINS_API", 1)?;
        module.add("DESKTOP_DOWNLOAD_LINK_API", 1)?;
        module.add("OAUTH_AUTHORIZATION_QUERY_API", 1)?;
        module.add("OAUTH_SESSION_STATE_API", 1)?;
        module.add("SENTRY_ENVELOPE_API", 1)?;
        module.add("JWT_EMAIL_VERIFICATION_API", 1)?;
        module.add("SIGNUP_CONFIRMATION_WRITE_API", 2)?;
        module.add("SIGNUP_CONFIRMATION_READ_API", 1)?;
        module.add("UNSUBSCRIBE_CONFIRMATION_READ_API", 1)?;
        module.add("FIND_ACCOUNT_MATCHES_API", 1)?;
        module.add("SIGNUP_ACCOUNT_LIST_READ_API", 1)?;
        module.add("LOGIN_ACCOUNT_LOCATIONS_API", 1)?;
        module.add("REALM_SIGNUP_CONFIRMATION_WRITE_API", 1)?;
        module.add("REALM_SIGNUP_COMPLETION_WRITE_API", 1)?;
        module.add("EXTERNAL_AUTH_ID_WRITE_API", 1)?;
        module.add("EXTERNAL_AUTH_ID_READ_API", 1)?;
        module.add("EXTERNAL_AUTH_ID_USER_READ_API", 1)?;
        module.add("LDAP_EXTERNAL_AUTH_ID_SYNC_API", 1)?;
        module.add("SIGNUP_CONFIRMATION_CONSUMPTION_API", 1)?;
        module.add("EXTERNAL_LOGIN_STATE_API", 1)?;
        module.add("EXTERNAL_LOGIN_STATE_WRITE_API", 1)?;
        #[cfg(feature = "password-verification")]
        module.add("ARGON2_VERIFICATION_API", 1)?;
        #[cfg(feature = "password-verification")]
        module.add("ARGON2_ENCODING_API", 1)?;
        module.add("PREPARED_TOPIC_HISTORY_RESPONSE_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_topic_history_response,
            module
        )?)?;
        module.add("USER_STATUS_READ_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_user_status_response,
            module
        )?)?;
        module.add("PREPARED_USER_STATUS_UPDATE_API", 1)?;
        module.add("PREPARED_USER_STATUS_PERSISTENCE_API", 1)?;
        module.add("PREPARED_EVENT_CLASSIFICATION_API", 1)?;
        module.add("PREPARED_EVENT_FOLD_API", 1)?;
        module.add("PREPARED_EVENT_MERGE_API", 1)?;
        module.add("EVENT_ACKNOWLEDGMENT_API", 1)?;
        module.add("EVENT_POLLING_API", 1)?;
        module.add("EVENT_QUEUE_GC_API", 1)?;
        module.add("PREPARED_QUEUE_RETRY_API", 1)?;
        module.add("PREPARED_USER_DIRECTORY_API", 1)?;
        module.add("PREPARED_USER_DIRECTORY_RESPONSE_API", 1)?;
        module.add("PREPARED_CLOSE_FENCES_API", 1)?;
        module.add("PREPARED_FENCE_PARSER_API", 1)?;
        module.add("PREPARED_MARKDOWN_ATTACHMENT_LINK_API", 1)?;
        module.add("PREPARED_SEND_EVENT_LABELS_API", 1)?;
        module.add("PREPARED_ACTIVITY_BATCH_API", 1)?;
        module.add("PREPARED_ACTIVITY_UPSERT_VALUES_API", 1)?;
        module.add("SCHEDULED_ORM_CLAIM_API", 1)?;
        module.add("SCHEDULED_ORM_RESULT_API", 1)?;
        module.add("PREPARED_ACTIVITY_INTERVAL_API", 1)?;
        module.add("PREPARED_MISSED_EMAIL_BATCH_API", 1)?;
        module.add("PREPARED_MISSED_EMAIL_BUCKET_API", 1)?;
        module.add("PREPARED_MISSED_GROUP_EMAIL_TITLE_API", 1)?;
        module.add("PREPARED_MATTERMOST_NAME_API", 1)?;
        module.add("PREPARED_DURATION_TEXT_API", 1)?;
        module.add("USER_STATUS_REPLAY_API", 1)?;
        module.add("PREPARED_USER_STATUS_EVENT_API", 1)?;
        module.add("PREPARED_USER_TOPIC_EVENT_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_muted_topics_event, module)?)?;
        module.add("USER_TOPIC_REPLAY_API", 1)?;
        module.add("TOPIC_TITLE_API", 1)?;
        module.add("PREPARED_MESSAGE_TOPIC_FIELD_API", 1)?;
        module.add("PREPARED_MESSAGE_EDIT_TIMESTAMPS_API", 1)?;
        module.add("MESSAGE_CONTENT_FINALIZER_API", 1)?;
        module.add("PREPARED_MESSAGE_ANNOTATIONS_API", 1)?;
        module.add("PREPARED_CACHED_MESSAGE_FRAME_API", 1)?;
        module.add("DISPLAY_MENTION_API", 1)?;
        module.add("EMAIL_PLAIN_PREFIX_API", 1)?;
        module.add("EMAIL_THREAD_ID_API", 1)?;
        module.add("EMAIL_PLAIN_SPOILER_API", 1)?;
        module.add("EMAIL_SENDER_BLOCKS_API", 1)?;
        module.add("EMAIL_CUSTOM_EMOJI_API", 1)?;
        module.add("PREPARED_EMAIL_LOCAL_TIME_API", 1)?;
        module.add("PREPARED_EMAIL_UTC_STAMP_API", 1)?;
        module.add("PREPARED_ATTACHMENT_DISPLAY_API", 1)?;
        module.add("PREPARED_ATTACHMENT_LIST_API", 1)?;
        module.add("PREPARED_AVATAR_SOURCE_FORMAT_API", 1)?;
        module.add("PREPARED_EMAIL_SPOILER_LABEL_API", 1)?;
        module.add("PREPARED_EMAIL_SENDER_HTML_API", 1)?;
        module.add("PREPARED_EMAIL_DIGEST_HEADER_API", 1)?;
        module.add("PREPARED_EMAIL_PLAIN_BODY_API", 1)?;
        module.add("PREPARED_EMAIL_HTML_BODY_API", 1)?;
        module.add("PREPARED_MIRRORED_EMAIL_BODY_API", 1)?;
        module.add("PREPARED_MIRRORED_EMAIL_FOOTER_API", 1)?;
        module.add("PREPARED_MIRRORED_MIME_PART_API", 1)?;
        module.add("PREPARED_MIRRORED_MIME_CHARSET_API", 1)?;
        module.add("PREPARED_MIRRORED_SUBJECT_API", 1)?;
        module.add("PREPARED_MIRRORED_ASSEMBLY_API", 1)?;
        module.add("PREPARED_NOTIFICATION_DATE_ORDER_API", 1)?;
        module.add("EMAIL_EMOJI_SPANS_API", 1)?;
        module.add("EMAIL_INLINE_IMAGE_LINKS_API", 1)?;
        module.add("EMAIL_IMAGE_PREVIEWS_API", 1)?;
        module.add("EMAIL_NARROW_DISPLAY_LINKS_API", 1)?;
        module.add("EMAIL_JOB_FORMAT_API", 1)?;
        module.add("EMAIL_HEADER_SELECTION_API", 1)?;
        module.add("EMAIL_SUBJECT_NORMALIZATION_API", 1)?;
        module.add("EMAIL_QUERY_ENCODING_API", 1)?;
        module.add("EMAIL_EMOJI_SOURCE_API", 1)?;
        module.add("EMAIL_PLAINTEXT_URLS_API", 1)?;
        module.add("ONBOARDING_TEXT_API", 1)?;
        module.add("ONBOARDING_EMAIL_DELAY_API", 1)?;
        module.add("ORG_GUIDE_API", 1)?;
        module.add("WELCOME_SENDER_API", 1)?;
        module.add("WELCOME_BOT_REPLY_API", 1)?;
        module.add("LOCALE_CATALOG_API", 1)?;
        module.add("EMAIL_PLAINTEXT_SURROGATES", 1)?;
        module.add("DIGEST_TOPIC_RANK_API", 1)?;
        module.add("DIGEST_TOPIC_AGGREGATION_API", 1)?;
        module.add("DIGEST_TOPIC_SAMPLES_API", 1)?;
        module.add("DIGEST_TOPIC_TEASER_API", 1)?;
        module.add("DIGEST_RECENT_SELECTION_API", 1)?;
        module.add("DIGEST_MUTED_TOPIC_ROWS_API", 1)?;
        module.add("DIGEST_STREAM_ROWS_API", 1)?;
        module.add("DIGEST_TRAFFIC_API", 1)?;
        module.add("ANALYTICS_CLIENT_SERIES_API", 1)?;
        module.add("ANALYTICS_CHART_ORDER_API", 1)?;
        module.add("ANALYTICS_CHART_DEFINITION_API", 1)?;
        module.add("PREPARED_ANALYTICS_CHART_PAYLOAD_API", 1)?;
        module.add("ANALYTICS_SUBGROUP_PROJECTION_API", 1)?;
        module.add("ANALYTICS_TIME_BUCKETS_API", 1)?;
        module.add("ANALYTICS_FILL_DIAGNOSTICS_API", 1)?;
        module.add("ANALYTICS_CHART_TIMESTAMP_API", 1)?;
        module.add("SAVED_SNIPPET_DISPLAY_API", 1)?;
        module.add("SAVED_SNIPPET_PROJECTED_ROWS_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_saved_snippet_event,
            module
        )?)?;
        module.add("PREPARED_SAVED_SNIPPET_EVENT_API", 1)?;
        module.add("PREPARED_SAVED_SNIPPET_AUDIT_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_saved_snippet_audit,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_saved_snippet_create_result,
            module
        )?)?;
        module.add("NAVIGATION_VIEW_DISPLAY_API", 1)?;
        module.add("NAVIGATION_VIEW_VALUES_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_navigation_event, module)?)?;
        module.add("PREPARED_NAVIGATION_EVENT_API", 1)?;
        module.add("PREPARED_NAVIGATION_AUDIT_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_navigation_audit, module)?)?;
        module.add("DRAFT_GET_DISPLAY_API", 1)?;
        module.add("DRAFT_MODEL_PROJECTION_API", 1)?;
        module.add("CHANNEL_FOLDER_DISPLAY_ORDER_API", 1)?;
        module.add("CHANNEL_FOLDER_DISPLAY_ROWS_API", 1)?;
        module.add("CHANNEL_FOLDER_ORDERED_PAYLOADS_API", 1)?;
        module.add("PREPARED_DEFAULT_STREAM_GROUP_DISPLAY_API", 1)?;
        module.add("CHANNEL_FOLDER_RESPONSE_API", 1)?;
        module.add_function(wrap_pyfunction!(channel_folder_create_envelope, module)?)?;
        module.add("DOCUMENTATION_DISPLAY_TITLE_API", 1)?;
        module.add("GONG_DISPLAY_API", 1)?;
        module.add("NEWRELIC_DISPLAY_LIST_API", 1)?;
        module.add("REDMINE_DISPLAY_API", 1)?;
        module.add("GRAFANA_LEGACY_DISPLAY_API", 1)?;
        module.add("GRAFANA_CURRENT_DISPLAY_API", 1)?;
        module.add("ALERTMANAGER_DISPLAY_API", 1)?;
        module.add("PINGDOM_DISPLAY_API", 1)?;
        module.add("STATUSPAGE_DISPLAY_API", 1)?;
        module.add("AIRBYTE_DISPLAY_API", 1)?;
        module.add("UPTIMEROBOT_DISPLAY_API", 1)?;
        module.add("FRESHSTATUS_DISPLAY_API", 1)?;
        module.add("CIRCLECI_DISPLAY_API", 1)?;
        module.add("BUILDBOT_DISPLAY_API", 1)?;
        module.add("TEAMCITY_DISPLAY_API", 1)?;
        module.add("APPVEYOR_DISPLAY_API", 1)?;
        module.add("TRAVIS_DISPLAY_API", 1)?;
        module.add("SEMAPHORE_DISPLAY_API", 1)?;
        module.add("GOCD_DISPLAY_API", 1)?;
        module.add("CODESHIP_DISPLAY_API", 1)?;
        module.add("SENTRY_DISPLAY_API", 1)?;
        module.add("RUNDECK_DISPLAY_API", 1)?;
        module.add("ANSIBLE_TOWER_DISPLAY_API", 1)?;
        module.add("DBT_DISPLAY_API", 1)?;
        module.add("FRESHPING_DISPLAY_API", 1)?;
        module.add("DELIGHTED_DISPLAY_API", 1)?;
        module.add("FRONT_LIFECYCLE_DISPLAY_API", 1)?;
        module.add("FRONT_MESSAGE_DISPLAY_API", 1)?;
        module.add("FRONT_INTERACTION_DISPLAY_API", 1)?;
        module.add("AIRBRAKE_DISPLAY_API", 1)?;
        module.add("WEKAN_DISPLAY_API", 1)?;
        module.add("DROPBOXSIGN_DISPLAY_API", 1)?;
        module.add("GREENHOUSE_DISPLAY_API", 1)?;
        module.add("INTERCOM_DISPLAY_API", 1)?;
        module.add("PATREON_DISPLAY_API", 1)?;
        module.add("LIDARR_DISPLAY_API", 1)?;
        module.add("RADARR_DISPLAY_API", 1)?;
        module.add("SONARR_DISPLAY_API", 1)?;
        module.add("OPENCOLLECTIVE_DISPLAY_API", 1)?;
        module.add("TRANSIFEX_DISPLAY_API", 1)?;
        module.add("BEANSTALK_DISPLAY_API", 1)?;
        module.add("AZUREDEVOPS_DISPLAY_API", 1)?;
        module.add("MENTION_DISPLAY_API", 1)?;
        module.add("ZENDESK_DISPLAY_API", 1)?;
        module.add("OPENPROJECT_NOTICE_API", 1)?;
        module.add("REVIEWBOARD_NOTICE_API", 1)?;
        module.add("TAIGA_NOTICE_API", 1)?;
        module.add("CANARYTOKEN_DISPLAY_API", 1)?;
        module.add("HARBOR_DISPLAY_API", 1)?;
        module.add("SHORTCUT_DISPLAY_API", 1)?;
        module.add("NETLIFY_DISPLAY_API", 1)?;
        module.add("RAYGUN_DISPLAY_API", 1)?;
        module.add("CRASHLYTICS_DISPLAY_API", 1)?;
        module.add("ZABBIX_DISPLAY_API", 1)?;
        module.add("GOSQUARED_DISPLAY_API", 1)?;
        module.add("SPLUNK_DISPLAY_API", 1)?;
        module.add("OPSGENIE_DISPLAY_API", 1)?;
        module.add("PAPERTRAIL_DISPLAY_API", 1)?;
        module.add("LIBRATO_DISPLAY_API", 1)?;
        module.add("WORDPRESS_NOTICE_API", 1)?;
        module.add("PAGERDUTY_DISPLAY_API", 1)?;
        module.add("HEROKU_DISPLAY_API", 1)?;
        module.add("BEEMINDER_DISPLAY_API", 1)?;
        module.add("BASECAMP_DISPLAY_API", 1)?;
        module.add("FRESHDESK_DISPLAY_API", 1)?;
        module.add("GROOVE_DISPLAY_API", 1)?;
        module.add("GIT_DISPLAY_PEOPLE_API", 1)?;
        module.add("UPDOWN_DURATION_DISPLAY_API", 1)?;
        module.add("SONARQUBE_DISPLAY_API", 1)?;
        module.add("ACTIVITY_DATE_DISPLAY_API", 1)?;
        module.add("GIT_COMMIT_SUMMARY_API", 1)?;
        module.add("JOTFORM_VALUE_DISPLAY_API", 1)?;
        module.add("OPENPROJECT_DURATION_DISPLAY_API", 1)?;
        module.add("MARKDOWN_WHITESPACE_API", 1)?;
        module.add("API_TYPE_DISPLAY_API", 1)?;
        module.add("API_DOC_TYPE_TREE_API", 1)?;
        module.add("API_ENUM_DISPLAY_API", 1)?;
        module.add("API_RETURN_INDENT_API", 1)?;
        module.add("URL_FRAGMENTS_API", 1)?;
        module.add("PREPARED_MESSAGE_LINK_ROUTER_API", 1)?;
        module.add("PREPARED_GROUP_DM_MEMBER_IDS_API", 1)?;
        module.add("PREPARED_PERSONAL_NARROW_URL_API", 1)?;
        module.add("PREPARED_GROUP_NARROW_URL_API", 1)?;
        module.add("PREPARED_SMALL_DM_NARROW_URL_API", 1)?;
        module.add("PREPARED_NAMED_STREAM_MESSAGE_URL_API", 1)?;
        module.add("CHANNEL_NARROW_SLUG_API", 1)?;
        module.add("ASCII_USER_NARROW_SLUG_API", 1)?;
        module.add("NARROW_RECIPIENT_SLUG_API", 1)?;
        module.add("NARROW_FRAGMENT_TEXT_API", 1)?;
        module.add("NARROW_TERM_GRAMMAR_API", 1)?;
        module.add("TIMEZONE_ALIAS_SOURCE_API", 1)?;
        module.add("TIMEZONE_ALIAS_LOOKUP_API", 1)?;
        module.add("TIME_DISPLAY_API", 1)?;
        module.add("PREPARED_DATETIME_TO_EPOCH_API", 1)?;
        module.add("PREPARED_EPOCH_TO_DATETIME_API", 1)?;
        module.add("DESCRIPTION_TEXT_API", 1)?;
        module.add("DESCRIPTION_SEGMENTS_API", 1)?;
        module.add("PREPARED_DESCRIPTION_ELEMENTS_API", 1)?;
        module.add("LOG_DISPLAY_API", 1)?;
        module.add("MIGRATION_DISPLAY_API", 1)?;
        module.add("REALM_LIST_DISPLAY_API", 1)?;
        module.add("TABBED_TEXT_API", 1)?;
        module.add("PLAIN_DISPLAY_LIST_API", 1)?;
        module.add("SLACK_IMPORT_PIECES_API", 1)?;
        module.add("SLACK_FIELD_DISPLAY_API", 1)?;
        module.add("SLACK_USER_MESSAGES_API", 1)?;
        module.add("COMMIT_DISPLAY_API", 1)?;
        module.add("ROCKETCHAT_DISPLAY_NAME_API", 1)?;
        module.add("INTEGRATION_CATALOG_DISPLAY_API", 1)?;
        module.add("MOBILE_REPLY_LINKS_API", 1)?;
        module.add("PREPARED_MOBILE_REPLY_EVENTS_API", 1)?;
        module.add("MOBILE_PUSH_TEXT_API", 1)?;
        module.add("MOBILE_PUSH_ELEMENT_TEXT_API", 1)?;
        module.add("MOBILE_SPOILER_HEADER_API", 1)?;
        module.add("MOBILE_REMOVE_PAYLOAD_API", 1)?;
        module.add("MOBILE_BASE_PAYLOAD_API", 1)?;
        module.add("MOBILE_MESSAGE_IDENTITY_API", 1)?;
        module.add("ANDROID_MESSAGE_ENVELOPE_API", 1)?;
        module.add("MOBILE_DIRECT_RECIPIENTS_API", 1)?;
        module.add("MOBILE_CHANNEL_RECIPIENT_API", 1)?;
        module.add("APNS_ALERT_TITLE_API", 1)?;
        module.add("APNS_ALERT_SUBTITLE_API", 1)?;
        module.add("APNS_MESSAGE_ENVELOPE_API", 1)?;
        module.add("MOBILE_QUOTE_COLLAPSE_API", 1)?;
        module.add("MOBILE_QUOTE_ATTRIBUTION_API", 1)?;
        module.add("MOBILE_PLAIN_PREVIEW_TREE_API", 1)?;
        module.add("MOBILE_ORDERED_LIST_API", 1)?;
        module.add("SEARCH_HIGHLIGHTS_API", 1)?;
        module.add("SELECTED_SEARCH_HIGHLIGHTS_API", 1)?;
        module.add("PREPARED_NARROW_MATCH_RESPONSE_API", 1)?;
        module.add("PREPARED_CHANNEL_NOTICE_TEXT_API", 1)?;
        module.add("PREPARED_CHANNEL_ANNOUNCEMENT_API", 1)?;
        module.add("PREPARED_CHANNEL_INTRO_TEXT_API", 1)?;
        module.add("PREPARED_INVITATION_LIST_API", 1)?;
        module.add("PREPARED_OPEN_GRAPH_METADATA_API", 1)?;
        module.add("PREPARED_GENERIC_LINK_TEXT_API", 1)?;
        module.add("PREPARED_SUMMARY_MESSAGES_API", 1)?;
        module.add("EVENT_STORAGE_API", 1)?;
        module.add("EVENT_FANOUT_API", 1)?;
        #[cfg(feature = "summary-provider")]
        {
            module.add("SUMMARY_PROVIDER_API", 1)?;
            module.add_function(wrap_pyfunction!(
                crate::python_outbound_post::post_summary_request,
                module
            )?)?;
            module.add_function(wrap_pyfunction!(
                crate::python_summary_request::build_summary_request_messages,
                module
            )?)?;
            module.add_function(wrap_pyfunction!(
                crate::python_summary_request::calculate_summary_credits,
                module
            )?)?;
        }
        #[cfg(feature = "outgoing-webhook")]
        {
            module.add("OUTGOING_WEBHOOK_TRANSPORT_API", 1)?;
            module.add_function(wrap_pyfunction!(
                crate::python_outbound_post::post_webhook_request,
                module
            )?)?;
        }
        #[cfg(feature = "smtp-transport")]
        {
            module.add("SMTP_TRANSPORT_API", 1)?;
            module.add_function(wrap_pyfunction!(crate::python_smtp::deliver_smtp, module)?)?;
        }
        #[cfg(feature = "push-bouncer-transport")]
        {
            module.add("PUSH_BOUNCER_TRANSPORT_API", 1)?;
            module.add_function(wrap_pyfunction!(
                crate::python_outbound_post::post_push_bouncer_request,
                module
            )?)?;
        }
        module.add("PREPARED_EXPORT_CONSENT_ROWS_API", 1)?;
        module.add("PREPARED_EDIT_TYPING_EVENT_API", 1)?;
        module.add("PREPARED_COMPOSE_TYPING_EVENT_API", 1)?;
        module.add("PREPARED_REACTION_EVENT_API", 1)?;
        module.add("PREPARED_SCHEDULED_EVENT_API", 1)?;
        module.add("PREPARED_SCHEDULED_JOB_MODELS_API", 1)?;
        module.add("PREPARED_REALM_DOMAIN_EVENT_API", 1)?;
        module.add("PREPARED_REALM_EMOJI_EVENT_API", 1)?;
        module.add("PREPARED_DM_PIN_EVENT_API", 1)?;
        module.add("PREPARED_SUBMESSAGE_EVENT_API", 1)?;
        module.add_function(wrap_pyfunction!(dump_prepared_widget_content, module)?)?;
        module.add_function(wrap_pyfunction!(build_prepared_widget_rows, module)?)?;
        module.add_function(wrap_pyfunction!(read_prepared_widget_type, module)?)?;
        module.add("PREPARED_WIDGET_PERSISTENCE_API", 1)?;
        module.add("PREPARED_MESSAGE_CACHE_MAP_API", 1)?;
        module.add("PREPARED_MESSAGE_SENDER_HYDRATION_API", 1)?;
        module.add("PREPARED_MESSAGE_RECIPIENT_HYDRATION_API", 1)?;
        module.add("PREPARED_MESSAGE_RECIPIENT_BATCH_API", 1)?;
        module.add("PREPARED_MESSAGE_SENDER_BATCH_API", 1)?;
        module.add("PREPARED_WIDE_MESSAGE_BATCH_API", 1)?;
        module.add("PREPARED_MESSAGE_READ_BATCH_API", 1)?;
        module.add("PREPARED_MESSAGE_CACHE_MODEL_ROWS_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_raw_message_frames, module)?)?;
        module.add("PREPARED_RAW_MESSAGE_FRAMES_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_send_realm_batches, module)?)?;
        module.add("PREPARED_SEND_REALM_BATCHES_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_send_event_users, module)?)?;
        module.add("PREPARED_SEND_EVENT_USERS_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_send_event_frame, module)?)?;
        module.add("PREPARED_SEND_EVENT_FRAME_API", 1)?;
        module.add("PREPARED_MESSAGE_INTERNAL_FIELDS_API", 1)?;
        module.add("PREPARED_SUMMARY_RECEIPTS_API", 1)?;
        module.add("PREPARED_LEGACY_NARROW_MATCHES_API", 1)?;
        module.add("FENCED_CODE_HEADER_API", 1)?;
        module.add("FENCED_CODE_HIGHLIGHT_API", 1)?;
        module.add("FENCED_CODE_ESCAPE_API", 1)?;
        module.add("FENCED_CURL_VALIDATION_API", 1)?;
        module.add("FENCED_QUOTE_DELIMITER_API", 1)?;
        module.add("FENCED_QUOTE_TEXT_API", 1)?;
        module.add("FENCED_SPOILER_API", 1)?;
        module.add("FENCED_HANDLER_FACTORY_API", 1)?;
        module.add("FENCED_NEW_DISPATCH_API", 1)?;
        module.add("FENCED_NESTED_LINE_API", 1)?;
        module.add("FENCED_INPUT_DISPATCH_API", 1)?;
        module.add("FENCED_BASE_LINE_API", 1)?;
        module.add("FENCED_INPUT_COMPLETION_API", 1)?;
        module.add("FENCED_BLOCK_COMPLETION_API", 1)?;
        module.add("EMOJI_PRESENTATION_SELECTOR_API", 1)?;
        module.add("EMOJI_HEX_LABEL_API", 1)?;
        module.add("EMOJI_CANONICAL_HEX_DECODE_API", 1)?;
        module.add("IMPORT_BODY_TEXT_API", 1)?;
        module.add("IMPORT_REACTION_EMOJI_API", 1)?;
        module.add("IMPORT_ATTACHMENT_TEXT_API", 1)?;
        module.add("MATTERMOST_MENTIONS_API", 1)?;
        module.add("ROCKETCHAT_MENTIONS_API", 1)?;
        module.add("CHANNEL_STOCK_COLORS_API", 1)?;
        module.add("COMPOSE_QUOTE_BUDGET_API", 1)?;
        module.add("THUMBNAIL_DISPLAY_RANK_API", 1)?;
        module.add("THUMBNAIL_FRAME_OPTIONS_API", 1)?;
        module.add("THUMBNAIL_FORMAT_STRING_API", 1)?;
        module.add("THUMBNAIL_FORMAT_PARSE_API", 1)?;
        module.add("THUMBNAIL_STORED_VARIANT_API", 1)?;
        module.add("THUMBNAIL_READINESS_API", 1)?;
        module.add("THUMBNAIL_MISSING_PLAN_API", 1)?;
        module.add("PREPARED_TRANSCODE_SELECTION_API", 1)?;
        module.add("REMINDER_QUOTE_TEXT_API", 1)?;
        module.add("REPORT_PREVIEW_API", 1)?;
        module.add("PREPARED_CONTENT_TRUNCATION_API", 1)?;
        module.add("REPORT_CONFIRMATION_API", 1)?;
        module.add("REPORT_HEADING_API", 1)?;
        module.add("SCHEDULED_FAILURE_TEXT_API", 1)?;
        module.add("PREPARED_NOTIFICATION_GROUP_RANK_API", 1)?;
        module.add("PREPARED_NOTIFICATION_TRIGGER_API", 1)?;
        module.add("PREPARED_REMINDER_BODY_API", 1)?;
        module.add("PREPARED_REMINDER_CONTEXT_API", 1)?;
        module.add("PRESENCE_MODERN_TIMESTAMPS_API", 1)?;
        module.add("PRESENCE_LEGACY_DISPLAY_API", 1)?;
        module.add("PRESENCE_SINGLE_USER_RESPONSE_API", 1)?;
        module.add("SINGLE_PRESENCE_FROM_ROWS_API", 1)?;
        module.add("REALM_PRESENCE_SNAPSHOT_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_single_presence_response,
            module
        )?)?;
        module.add("PREPARED_PRESENCE_ROWS_API", 1)?;
        module.add("PREPARED_PRESENCE_REPLAY_API", 1)?;
        module.add("PREPARED_CLIENT_PRESENCE_EVENTS_API", 1)?;
        module.add("PREPARED_CLIENT_REALM_EMOJI_EVENTS_API", 1)?;
        module.add("PREPARED_CLIENT_PROFILE_FIELDS_EVENT_API", 1)?;
        module.add("CLIENT_EMPTY_TOPIC_FALLBACK_API", 1)?;
        module.add("CLIENT_DELETE_EMPTY_TOPIC_FALLBACK_API", 1)?;
        module.add("PREPARED_LEGACY_MESSAGE_TOPIC_API", 1)?;
        module.add_function(wrap_pyfunction!(
            apply_prepared_legacy_message_topic,
            module
        )?)?;
        module.add("CLIENT_ARCHIVED_CHANNEL_MARKER_API", 1)?;
        module.add("CLIENT_USER_GROUP_MARKER_API", 1)?;
        module.add("CLIENT_REALM_USER_ADD_MARKER_API", 1)?;
        module.add_function(wrap_pyfunction!(
            strip_client_realm_user_add_marker,
            module
        )?)?;
        module.add("CLIENT_UNREAD_STREAM_TOPICS_API", 1)?;
        module.add("CLIENT_MESSAGE_UPDATE_TOPICS_API", 1)?;
        module.add("PREPARED_CLIENT_MESSAGE_EVENT_API", 1)?;
        module.add("PREPARED_MESSAGE_NOTIFICATION_DATA_API", 1)?;
        module.add_function(wrap_pyfunction!(prepare_message_notification_data, module)?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_client_message_event,
            module
        )?)?;
        module.add("PREPARED_MESSAGE_UPDATE_FIELDS_API", 1)?;
        module.add_function(wrap_pyfunction!(
            merge_prepared_message_update_fields,
            module
        )?)?;
        module.add("PREPARED_SINGLE_MESSAGE_DELETION_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_single_message_deletion,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            rewrite_prepared_message_update_topics,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            rewrite_prepared_unread_stream_topics,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(strip_client_user_group_marker, module)?)?;
        module.add_function(wrap_pyfunction!(
            strip_client_archived_channel_marker,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(build_client_empty_topic_fallback, module)?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_legacy_profile_fields_event,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_client_realm_emoji_events,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_client_presence_events,
            module
        )?)?;
        module.add("PREPARED_INTERNAL_PRESENCE_EVENT_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_internal_presence_event,
            module
        )?)?;
        module.add("PREPARED_PRESENCE_CURSOR_API", 1)?;
        module.add("PREPARED_PRESENCE_RESPONSE_API", 1)?;
        module.add_function(wrap_pyfunction!(
            prepared_legacy_realm_presence_response,
            module
        )?)?;
        module.add("REMINDER_NOTE_TEXT_API", 1)?;
        module.add("REMINDER_WIDGET_LABEL_API", 1)?;
        module.add("REMINDER_TOPIC_CAPTION_API", 1)?;
        module.add("TOPIC_LINK_LABEL_ESCAPE_API", 1)?;
        module.add("PREPARED_TOPIC_LINK_SYNTAX_API", 1)?;
        module.add("REMINDER_RECIPIENT_LABELS_API", 1)?;
        module.add("DRAFT_TOPIC_TEXT_API", 1)?;
        module.add("PREPARED_EMOJI_METADATA_API", 1)?;
        module.add("PREPARED_EMOTICON_TEXT_API", 1)?;
        module.add("PREPARED_CUSTOM_EMOJI_NAME_API", 1)?;
        module.add("EMPTY_TOPIC_COMPAT_API", 1)?;
        module.add("EDIT_HISTORY_ASSEMBLY_API", 1)?;
        module.add("EXPORT_JSON_FRAMING_API", 1)?;
        module.add("EXPORT_JSON_PART_PLAN_API", 1)?;
        module.add("EXPORT_DATETIME_FIELDS_API", 1)?;
        module.add("IMPORT_DATETIME_FIELDS_API", 1)?;
        module.add("DRAFT_BODY_TEXT_API", 1)?;
        module.add("DRAFT_TIMESTAMP_API", 1)?;
        module.add("PREPARED_DJANGO_DRAFT_INPUT_API", 1)?;
        module.add("PREPARED_DRAFT_CREATE_MODELS_API", 1)?;
        module.add("PREPARED_DRAFT_EDIT_FIELDS_API", 1)?;
        module.add_function(wrap_pyfunction!(apply_prepared_draft_edit_fields, module)?)?;
        module.add_function(wrap_pyfunction!(build_prepared_draft_event, module)?)?;
        module.add("PREPARED_DRAFT_EVENT_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_draft_remove_event, module)?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_draft_create_result,
            module
        )?)?;
        module.add("PREPARED_DRAFT_CREATE_RESULT_API", 1)?;
        module.add("CHANNEL_FOLDER_REPLAY_API", 1)?;
        module.add("DRAFT_REPLAY_API", 1)?;
        module.add("PERSONAL_LIST_REPLAY_API", 1)?;
        module.add("SCHEDULED_RECIPIENT_SHAPE_API", 1)?;
        module.add("SCHEDULED_PATCH_HEADER_API", 1)?;
        module.add("SCHEDULED_DELIVERY_COMPARISON_API", 1)?;
        module.add("SCHEDULED_LIST_REPLAY_API", 1)?;
        module.add("RECENT_DM_RESPONSE_API", 1)?;
        module.add("RECENT_CONVERSATION_PIN_REPLAY_API", 1)?;
        module.add("RECENT_CONVERSATION_REPLAY_API", 1)?;
        module.add("REGISTER_LEGACY_TOPICS_API", 1)?;
        module.add("REGISTER_LEGACY_NOTIFICATIONS_API", 1)?;
        module.add("VISIBLE_MESSAGE_WINDOW_API", 1)?;
        module.add("PREPARED_MESSAGE_DISPLAY_FIELDS_API", 1)?;
        module.add("SETTINGS_CATALOGS_API", 1)?;
        module.add("SETTINGS_SNAPSHOT_API", 1)?;
        module.add("PREPARED_REGISTRATION_SETTINGS_API", 1)?;
        module.add("PREPARED_SETTINGS_REPLAY_API", 1)?;
        module.add("PREPARED_REGISTRATION_BOT_CATALOG_API", 1)?;
        module.add("PUBLIC_SERVER_SETTINGS_RESPONSE_API", 1)?;
        module.add("USER_AGENT_PARSE_API", 1)?;
        module.add("CLIENT_NUMERIC_VERSION_API", 1)?;
        module.add("GROUP_ROSTER_REPLAY_API", 1)?;
        module.add("PREPARED_GROUP_MEMBERSHIP_API", 1)?;
        module.add("PREPARED_REALM_GROUP_PAYLOAD_API", 1)?;
        module.add("PREPARED_ANONYMOUS_GROUP_MODELS_API", 1)?;
        module.add("REGISTER_PROFILE_PRUNE_API", 1)?;
        module.add("REGISTER_USER_PARTITION_API", 1)?;
        module.add("UNREAD_AGGREGATE_API", 1)?;
        module.add("UNREAD_RAW_PRESENTATION_API", 1)?;
        module.add("UNREAD_DETAILS_API", 1)?;
        module.add("UNREAD_REMOVAL_API", 1)?;
        module.add("UNREAD_MOVE_API", 1)?;
        module.add("UNREAD_REPLAY_API", 1)?;
        module.add("STARRED_MESSAGE_REPLAY_API", 1)?;
        module.add("SUBSCRIPTION_REMOVAL_PARTITION_API", 1)?;
        module.add("SUBSCRIPTION_ADDITION_PARTITION_API", 1)?;
        module.add("SUBSCRIPTION_PEER_REPLAY_API", 1)?;
        module.add("SUBSCRIPTION_UPDATE_REPLAY_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_SETTING_WRITE_API", 1)?;
        module.add("PREPARED_USER_GROUP_REPLAY_API", 1)?;
        module.add("PRIVATE_UNREAD_ARRIVAL_API", 1)?;
        module.add("CLIENT_READ_DEFAULTS_API", 1)?;
        module.add("EXACT_CHANNEL_TOPIC_API", 1)?;
        module.add("PREPARED_SCHEDULED_RESPONSE_API", 1)?;
        module.add_function(wrap_pyfunction!(render_projected_reminder_rows, module)?)?;
        module.add_function(wrap_pyfunction!(render_projected_send_later_rows, module)?)?;
        module.add_function(wrap_pyfunction!(collect_prepared_scheduled_ids, module)?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_scheduled_create_result,
            module
        )?)?;
        module.add("PREPARED_USER_TOPIC_PRESENTATION_API", 1)?;
        module.add("PREPARED_MUTED_USER_PRESENTATION_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_muted_users_event, module)?)?;
        module.add_function(wrap_pyfunction!(build_prepared_muted_user_audit, module)?)?;
        module.add("PREPARED_CUSTOM_PROFILE_FIELDS_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_profile_field_create_response,
            module
        )?)?;
        module.add("PREPARED_REALM_PLAYGROUND_DISPLAY_API", 1)?;
        module.add("PREPARED_EXTERNAL_ACCOUNT_CATALOG_API", 1)?;
        module.add_function(wrap_pyfunction!(render_external_account_catalog, module)?)?;
        module.add_function(wrap_pyfunction!(
            render_prepared_removed_playground,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            render_prepared_realm_playground_row,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_realm_playgrounds_event,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(build_prepared_playground_result, module)?)?;
        module.add("PREPARED_REALM_LINKIFIER_DISPLAY_API", 1)?;
        module.add_function(wrap_pyfunction!(
            render_prepared_linkifier_audit_row,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_realm_linkifiers_event,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(build_prepared_linkifier_list, module)?)?;
        module.add_function(wrap_pyfunction!(build_prepared_linkifier_result, module)?)?;
        module.add("PREPARED_REALM_EMOJI_DISPLAY_API", 1)?;
        module.add_function(wrap_pyfunction!(build_prepared_realm_emoji_list, module)?)?;
        module.add_function(wrap_pyfunction!(
            index_prepared_active_realm_emoji_rows,
            module
        )?)?;
        module.add("PREPARED_REALM_LOGO_EVENT_API", 1)?;
        module.add("REALM_LOGO_SOURCE_API", 1)?;
        module.add("REALM_ICON_SOURCE_API", 1)?;
        module.add("REALM_ASSET_PATH_API", 1)?;
        module.add("PREPARED_REALM_ICON_PRESENTATION_API", 1)?;
        module.add("PREPARED_REALM_DOMAIN_ROWS_API", 1)?;
        module.add_function(wrap_pyfunction!(render_prepared_realm_domain_row, module)?)?;
        module.add_function(wrap_pyfunction!(build_prepared_realm_domain_list, module)?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_realm_domain_result,
            module
        )?)?;
        module.add("REALM_DOMAIN_REPLAY_API", 1)?;
        module.add("REALM_EMOJI_REPLAY_API", 1)?;
        module.add("PREPARED_REALM_EXPORT_ROWS_API", 1)?;
        module.add("PREPARED_REALM_DESCRIPTION_API", 1)?;
        module.add("PREPARED_LEGACY_REALM_SETTING_EVENT_API", 1)?;
        module.add("OWN_PROFILE_PAYLOAD_API", 1)?;
        module.add("PREPARED_PROFILE_FIELD_VALUES_API", 1)?;
        module.add("PREPARED_PROFILE_FIELD_EVENT_API", 1)?;
        module.add("PREPARED_HTML_MARKDOWN_API", 1)?;
        module.add("PREPARED_HTML_MARKDOWN_DOCUMENT_API", 1)?;
        module.add("PREPARED_DOC_NESTED_CODE_API", 1)?;
        module.add("PREPARED_SCHEDULED_INPUT_API", 1)?;
        module.add("PREPARED_TOPIC_LINK_SELECTION_API", 1)?;
        module.add("PREPARED_MESSAGE_EDIT_FLAGS_API", 1)?;
        module.add("PREPARED_SEND_RECEIPT_MASKS_API", 1)?;
        module.add("PREPARED_MESSAGE_FETCH_LABELS_API", 1)?;
        module.add("PREPARED_SELECTED_MESSAGE_RECEIPTS_API", 1)?;
        module.add("PREPARED_FETCH_DEFAULT_LABELS_API", 1)?;
        module.add("PREPARED_MESSAGE_FETCH_RESPONSE_API", 1)?;
        module.add("PREPARED_ALERT_WORD_ADDITIONS_API", 1)?;
        module.add("PROJECTED_REALM_ALERT_WORDS_API", 1)?;
        module.add_function(wrap_pyfunction!(group_projected_realm_alert_words, module)?)?;
        module.add("PREPARED_ALERT_WORD_REMOVALS_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_alert_words_payload,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(build_prepared_alert_words_event, module)?)?;
        module.add("PREPARED_ALERT_WORD_DELIVERY_API", 1)?;
        module.add_function(wrap_pyfunction!(clean_prepared_django_alert_words, module)?)?;
        module.add("PREPARED_DJANGO_ALERT_WORD_INPUT_API", 1)?;
        module.add("PREPARED_CHANNEL_LINK_FIELDS_API", 1)?;
        module.add("PREPARED_CHANNEL_TRAFFIC_API", 1)?;
        module.add("PREPARED_OWN_SUBSCRIPTIONS_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_ROSTERS_API", 1)?;
        module.add("PREPARED_SUBSCRIBER_ROWS_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_ROW_SELECTION_API", 1)?;
        module.add_function(wrap_pyfunction!(
            resolve_projected_subscription_rows,
            module
        )?)?;
        module.add("PREPARED_SUBSCRIPTION_ORDER_API", 1)?;
        module.add_function(wrap_pyfunction!(order_prepared_subscription_lists, module)?)?;
        module.add_function(wrap_pyfunction!(
            resolve_prepared_subscription_rows,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(group_prepared_subscriber_rows, module)?)?;
        module.add("PREPARED_SUBSCRIPTION_CHANNEL_INDEXES_API", 1)?;
        module.add_function(wrap_pyfunction!(
            build_projected_subscription_channel_indexes,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_subscription_channel_indexes,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            attach_prepared_subscription_rosters,
            module
        )?)?;
        module.add_function(wrap_pyfunction!(
            build_prepared_own_subscriptions_response,
            module
        )?)?;
        module.add("PREPARED_NEVER_SUBSCRIBED_CHANNEL_API", 1)?;
        module.add("PREPARED_CHANNEL_API_ROW_API", 1)?;
        module.add("PREPARED_SPECTATOR_CHANNEL_ROW_API", 1)?;
        module.add("PREPARED_MODEL_STREAM_ROW_API", 1)?;
        module.add("PREPARED_CHANNEL_SUBSCRIPTION_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_ADD_EVENT_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_REMOVE_EVENT_API", 1)?;
        module.add("PREPARED_SUBSCRIPTION_AUDIT_API", 1)?;
        module.add("PREPARED_BOT_STORAGE_DELTA_API", 1)?;
        module.add("PREPARED_USER_MENTION_SCAN_API", 1)?;
        module.add("PREPARED_GROUP_MENTION_SCAN_API", 1)?;
        module.add("PREPARED_QUOTE_MENTION_API", 1)?;
        module.add("PREPARED_USER_MENTION_FIELDS_API", 1)?;
        module.add("PREPARED_GROUP_MENTION_FIELDS_API", 1)?;
        module.add("EXACT_MESSAGE_BODY_API", 1)?;
        module.add("PREPARED_RECENT_DM_ROWS_API", 1)?;
        module.add("INLINE_CODE_API", 1)?;
        module.add("MARKDOWN_HEADINGS_API", 1)?;
        module.add("MARKDOWN_HORIZONTAL_RULES_API", 1)?;
        module.add("MARKDOWN_PARAGRAPHS_API", 1)?;
        module.add("MARKDOWN_BLOCKQUOTES_API", 1)?;
        module.add("MARKDOWN_CODE_BLOCKS_API", 1)?;
        module.add("MARKDOWN_EMPHASIS_API", 1)?;
        module.add("MARKDOWN_LISTS_API", 1)?;
        module.add("MARKDOWN_UNESCAPE_API", 1)?;
        module.add("MARKDOWN_LIST_INDENT_LAYOUT_API", 1)?;
        module.add("MARKDOWN_LIST_LAYOUT_API", 1)?;
        module.add("PREPARED_MARKDOWN_LIST_START_API", 1)?;
        module.add("PREPARED_MARKDOWN_LIST_DETAB_API", 1)?;
        module.add("PREPARED_MARKDOWN_LIST_PARENT_API", 1)?;
        module.add("PREPARED_MARKDOWN_CHANNEL_REFERENCES_API", 1)?;
        module.add("MARKDOWN_TABLES_API", 1)?;
        module.add("MARKDOWN_TABLE_LAYOUT_API", 1)?;
        module.add("MARKDOWN_PRETTIFY_API", 1)?;
        module.add("MARKDOWN_INLINE_PATTERNS_API", 1)?;
        module.add("MARKDOWN_INLINE_TREE_API", 1)?;
        module.add("MARKDOWN_INLINE_APPLY_API", 1)?;
        module.add("MARKDOWN_INLINE_STASH_API", 1)?;
        module.add("MARKDOWN_SERIALIZATION_API", 1)?;
        module.add("MARKDOWN_POSTPROCESSING_API", 1)?;
        module.add("MARKDOWN_TEX_SYNTAX_API", 1)?;
        module.add("MARKDOWN_DISPLAY_TEX_HANDLER_API", 1)?;
        module.add("MARKDOWN_INLINE_TEX_HANDLER_API", 1)?;
        module.add("KATEX_SUCCESS_BYTES_API", 1)?;
        module.add("KATEX_SERVICE_RESPONSE_API", 1)?;
        module.add("DEVELOPMENT_KATEX_CLI_API", 1)?;
        module.add("RAW_LATEX_NOTIFICATION_API", 1)?;
        module.add("DISPLAY_RECIPIENT_PARTITION_API", 1)?;
        module.add("DISPLAY_RECIPIENT_STREAM_INDEX_API", 1)?;
        module.add("DISPLAY_RECIPIENT_ORDER_API", 1)
    }

    #[pymodule_export]
    use crate::python_inline_checkpoint::MarkdownInlineCheckpoint;

    #[pymodule_export]
    use crate::python_presence::{
        finish_single_user_presence, format_modern_presence_timestamps,
        format_presence_information, format_presence_rows,
    };

    #[pymodule_export]
    use crate::python_unread::{
        aggregate_unread_payload, assemble_raw_unread_payload, format_unread_details,
    };

    #[pymodule_export]
    use crate::python_unread_replay::{
        move_unread_messages, plan_private_unread_arrival, remove_unread_messages,
        restore_unread_messages,
    };

    #[pymodule_export]
    use crate::python_group_payload::{
        append_and_sort_register_group_ids, assemble_group_membership,
        assemble_projected_group_membership, assemble_realm_group_payload,
        materialize_prepared_anonymous_group_models, realm_group_payload_permission_fields,
        subtract_register_group_ids,
    };

    #[pymodule_export]
    use crate::python_event_queue::plan_prepared_queue_retry;

    #[pymodule_export]
    use crate::python_event_fanout::{
        EventNarrow, compile_event_narrow, select_event_recipients, select_message_recipients,
    };

    #[pymodule_export]
    use crate::python_event_queue::{
        EventPollConnection, acknowledge_queued_events, classify_queued_event,
        collect_event_queues, fold_queued_flag_event, lookup_event_queue,
        merge_prepared_queued_events, merge_queued_events, plan_event_queue_gc, prepare_event_poll,
        public_queued_events,
    };

    #[pymodule_export]
    use crate::python_event_storage::{
        RustEventStorage, prepare_event_storage_message, restore_event_storage,
    };

    #[pymodule_export]
    use crate::python_settings_payload::{
        append_prepared_registration_settings, append_prepared_server_settings,
        format_settings_emoji_choices, format_settings_notification_sounds,
        replay_prepared_settings_event, snapshot_settings_properties,
    };

    #[pymodule_export]
    use crate::python_channel_payload::{
        assemble_channel_subscription, assemble_own_subscription_batch,
        assemble_prepared_channel_api_row, assemble_prepared_model_stream_row,
        assemble_prepared_never_subscribed_channel, assemble_prepared_spectator_channel_row,
        build_prepared_subscription_add_event_row, build_prepared_subscription_remove_event_rows,
        calculate_weekly_channel_traffic, index_prepared_removed_subscriptions,
    };

    #[pymodule_export]
    use crate::python_channel_payload::build_prepared_subscription_audit_rows;

    #[pymodule_export]
    use crate::python_register_state::{
        fill_legacy_register_notifications, fill_legacy_register_topics, partition_register_users,
        prune_register_custom_profile_fields,
    };

    #[pymodule_export]
    use crate::python_own_profile::assemble_own_profile;

    #[pymodule_export]
    use crate::python_thumbnail_display_rank::rank_thumbnail_display;

    #[pymodule_export]
    use crate::python_thumbnail_status::{
        parse_canonical_thumbnail_format, thumbnail_format_string, thumbnail_frame_load_options,
        thumbnail_has_stored_variant, thumbnail_missing_indexes, thumbnail_status_complete,
        thumbnail_transcode_indexes, thumbnail_transcode_required,
    };

    #[pymodule_export]
    use crate::python_search_highlights::{
        assemble_legacy_narrow_matches, assemble_search_highlights,
        assemble_selected_search_highlights, assemble_unhighlighted_narrow_matches,
        format_prepared_narrow_matches,
    };

    #[pymodule_export]
    use crate::python_user_directory::{
        assemble_prepared_user_directory_response, assemble_user_directory,
    };

    #[pymodule_export]
    use crate::python_schedule_replay::apply_scheduled_list_event;

    #[pymodule_export]
    use crate::python_personal_replay::apply_personal_list_event;

    #[pymodule_export]
    use crate::python_folder_replay::apply_channel_folder_event;

    #[pymodule_export]
    use crate::python_recent_conversations::{
        assemble_projected_recent_conversations, assemble_recent_conversations,
        finalize_recent_conversations, replay_recent_conversation_message,
        replay_recent_conversation_pin,
    };

    #[pymodule_export]
    use crate::python_message_payload::{
        adapt_mobile_message_events, assemble_cached_message_frame, assemble_message_reactions,
        assemble_message_submessages, assemble_prepared_message_fetch_response,
        fill_prepared_fetch_default_labels, finalize_message_payload_content,
        label_user_message_flags, plan_new_user_message_masks, plan_user_message_flag_deltas,
        project_selected_message_receipts,
    };

    #[pymodule_export]
    use crate::python_message_window::plan_sorted_message_window;

    #[pymodule_export]
    use crate::python_emoji_codepoints::{
        classify_prepared_custom_emoji_name, decode_emoji_codepoints,
        decode_exact_emoji_codepoints, encode_emoji_codepoints, encode_exact_emoji_codepoints,
        select_prepared_emoji_metadata, translate_prepared_emoticons, unqualify_emoji_text,
        unqualify_exact_emoji_text,
    };

    #[pymodule_export]
    use crate::python_import_body::{
        normalize_exact_imported_message_body, normalize_imported_message_body,
    };

    #[pymodule_export]
    use crate::python_digest_rank::{
        add_prepared_digest_topic_message, assemble_recent_digest_topics,
        build_prepared_digest_message_context, build_prepared_digest_teaser,
        collect_prepared_digest_recent_topics, group_prepared_digest_muted_topic_rows,
        group_prepared_digest_stream_rows, index_prepared_slim_channels,
        rank_eligible_digest_topic_indices, render_prepared_digest_channel_labels,
    };

    #[pymodule_export]
    use crate::python_edit_history::{
        assemble_prepared_edit_history, prepared_message_edit_timestamps,
    };

    #[pymodule_export]
    use crate::python_export_framing::{
        format_prepared_export_datetimes, frame_prepared_export_json, plan_prepared_export_parts,
        restore_prepared_import_datetimes,
    };

    #[pymodule_export]
    use crate::python_topic_text::{
        format_legacy_empty_topic, format_prepared_topic_display, normalize_empty_topic_alias,
        prepared_topic_resolution_toggled, split_resolved_topic_title, truncate_topic_title,
    };

    #[pymodule_export]
    use crate::python_compose_quote::{
        allocate_compose_quote_lengths, truncate_compose_quote_text,
        truncate_exact_compose_quote_text,
    };

    #[pymodule_export]
    use crate::python_notification_group::{
        plan_event_notification_triggers, prepare_notification_group_ids,
        select_prepared_notification_group, select_prepared_notification_member_groups,
        select_prepared_notification_trigger,
    };

    #[pymodule_export]
    use crate::python_content_truncation::truncate_prepared_content;

    #[pymodule_export]
    use crate::python_report_preview::{
        format_prepared_report_confirmation, format_prepared_report_heading,
        format_prepared_report_preview, format_prepared_scheduled_failure_text,
    };

    #[pymodule_export]
    use crate::python_mirrored_assembly::{
        assemble_prepared_mirrored_email, finish_prepared_mirrored_body,
        format_prepared_mirrored_headers,
    };

    #[pymodule_export]
    use crate::python_mirrored_subject::prepare_mirrored_subject;

    #[pymodule_export]
    use crate::python_notification_dates::order_prepared_notification_dates;

    #[pymodule_export]
    use crate::python_attachment_display::{
        project_prepared_attachment_fields, serialize_prepared_attachment_models,
        serialize_projected_attachment_models,
    };

    #[pymodule_export]
    use crate::python_avatar_source_format::{
        format_prepared_gravatar_url, format_prepared_static_avatar_file,
        select_prepared_avatar_source,
    };

    #[pymodule_export]
    use crate::python_email_plain_prefix::{
        format_prepared_email_plaintext_urls, group_prepared_email_sender_blocks,
        prepend_prepared_email_plaintext_sender, quote_prepared_email_plaintext,
        redact_prepared_email_plaintext_spoilers, select_prepared_email_sender_label,
    };

    #[pyfunction]
    fn format_prepared_email_thread_id(
        recipient_id: &Bound<'_, PyAny>,
        topic: &Bound<'_, PyAny>,
        hostname: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        use base64::{Engine, engine::general_purpose::STANDARD};

        let Ok(recipient_id) = recipient_id.cast_exact::<PyInt>() else {
            return Ok(None);
        };
        let Ok(recipient_id) = recipient_id.extract::<i64>() else {
            return Ok(None);
        };
        let Ok(hostname) = hostname.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Ok(hostname) = hostname.to_str() else {
            return Ok(None);
        };

        if topic.is_none() {
            return Ok(Some(format!("<{recipient_id}@{hostname}>")));
        }
        let Ok(topic) = topic.cast_exact::<PyString>() else {
            return Ok(None);
        };
        // Keep CPython's Unicode version and contextual case mapping, since
        // even a one-character difference would split existing email threads.
        let lowered = topic.call_method0("lower")?.cast_into_exact::<PyString>()?;
        let Ok(lowered) = lowered.to_str() else {
            return Ok(None);
        };
        let encoded = STANDARD.encode(lowered.as_bytes());
        Ok(Some(format!("<{recipient_id}.{encoded}@{hostname}>")))
    }

    #[pymodule_export]
    use crate::python_email_emoji_source::{extract_email_emoji_code, format_email_emoji_source};

    #[pyfunction]
    fn build_prepared_email_emoji_image<'py>(
        span: &Bound<'py, PyAny>,
        emoji_code: &Bound<'py, PyAny>,
        image_source: &Bound<'py, PyAny>,
        make_image: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let code = emoji_code.call1((span.getattr("attrib")?.get_item("class")?,))?;
        let title = span.getattr("attrib")?.get_item("title")?;
        let alt = span.getattr("text")?;
        if alt.is_none() {
            return Err(pyo3::exceptions::PyAssertionError::new_err(()));
        }
        let source = image_source.call1((code,))?;
        let kwargs = PyDict::new(span.py());
        kwargs.set_item("alt", alt)?;
        kwargs.set_item("src", source)?;
        kwargs.set_item("title", title)?;
        kwargs.set_item("height", "20")?;
        kwargs.set_item("width", "20")?;
        let image = make_image.call((), Some(&kwargs))?;
        image.setattr("tail", span.getattr("tail")?)?;
        Ok(image)
    }

    #[pyfunction]
    fn encode_prepared_email_query(
        values: &Bound<'_, PyList>,
        campaign: &Bound<'_, PyAny>,
    ) -> Option<String> {
        fn encode(output: &mut String, value: &str) {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            for b in value.bytes() {
                match b {
                    b' ' => output.push('+'),
                    b'-' | b'_' | b'.' | b'~' => output.push(char::from(b)),
                    b if b.is_ascii_alphanumeric() => output.push(char::from(b)),
                    _ => {
                        output.push('%');
                        output.push(char::from(HEX[(b >> 4) as usize]));
                        output.push(char::from(HEX[(b & 15) as usize]));
                    }
                }
            }
        }

        fn text(value: &Bound<'_, PyAny>) -> Option<String> {
            Some(
                value
                    .cast_exact::<PyString>()
                    .ok()?
                    .to_str()
                    .ok()?
                    .to_owned(),
            )
        }

        let campaign = text(campaign)?;
        let mut indices = std::collections::HashMap::new();
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut put = |key: String, value: String| {
            if let Some(&i) = indices.get(&key) {
                let pair: &mut (String, String) = &mut pairs[i];
                pair.1 = value;
            } else {
                indices.insert(key.clone(), pairs.len());
                pairs.push((key, value));
            }
        };
        for row in values.iter() {
            let row = row.cast_exact::<PyTuple>().ok()?;
            if row.len() != 2 {
                return None;
            }
            put(text(&row.get_item(0).ok()?)?, text(&row.get_item(1).ok()?)?);
        }
        put("utm_source".to_owned(), "newsletter".to_owned());
        put("utm_medium".to_owned(), "email".to_owned());
        put("utm_campaign".to_owned(), campaign);

        let mut output = String::new();
        for (index, (key, value)) in pairs.iter().enumerate() {
            if index > 0 {
                output.push('&');
            }
            encode(&mut output, key);
            output.push('=');
            encode(&mut output, value);
        }
        Some(output)
    }

    #[pyfunction]
    fn normalize_prepared_email_subject(subject: &Bound<'_, PyAny>) -> Option<String> {
        let subject = subject.cast_exact::<PyString>().ok()?.to_str().ok()?;
        // Python's default strip also treats the four ASCII separators as whitespace.
        let trimmed = subject
            .trim_matches(|c: char| c.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&c));
        Some(
            trimmed
                .chars()
                .filter(|c| !matches!(c, '\r' | '\n'))
                .collect(),
        )
    }

    #[pyfunction]
    fn enough_prepared_digest_traffic(
        hot_conversations: &Bound<'_, PyAny>,
        new_streams: &Bound<'_, PyAny>,
        new_messages: &Bound<'_, PyAny>,
        show_message_content: &Bound<'_, PyAny>,
    ) -> Option<bool> {
        fn stock_int(value: &Bound<'_, PyAny>) -> Option<i64> {
            value.cast_exact::<PyInt>().ok()?.extract().ok()
        }

        if stock_int(new_streams)? > 0 {
            return Some(true);
        }
        let show = show_message_content
            .cast_exact::<pyo3::types::PyBool>()
            .ok()?
            .extract::<bool>()
            .ok()?;
        let relevant = if show {
            hot_conversations
        } else {
            new_messages
        };
        Some(stock_int(relevant)? > 0)
    }

    #[pyfunction]
    fn select_prepared_email_header<'py>(
        option: &Bound<'py, PyAny>,
        header: &Bound<'py, PyAny>,
        name: &Bound<'py, PyAny>,
        doubled: &Bound<'py, PyAny>,
        missing: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyString>> {
        if option.is_truthy()? && header.is_truthy()? {
            return Err(PyErr::from_value(doubled.call1((name,))?));
        }
        if !option.is_truthy()? && !header.is_truthy()? {
            return Err(PyErr::from_value(missing.call1((name,))?));
        }
        if option.is_truthy()? {
            option.str()
        } else {
            header.str()
        }
    }

    #[pyfunction]
    fn update_prepared_email_job_format(job: &Bound<'_, PyAny>) -> PyResult<()> {
        for (legacy, current) in [("to_email", "to_emails"), ("to_user_id", "to_user_ids")] {
            if job.contains(legacy)? {
                if !job.get_item(legacy)?.is_none() {
                    job.set_item(current, PyList::new(job.py(), [job.get_item(legacy)?])?)?;
                }
                job.del_item(legacy)?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn expand_prepared_email_narrow_links(
        fragment: &Bound<'_, PyAny>,
        matches_narrow: &Bound<'_, PyAny>,
        replace_prefix: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for link_info in fragment.call_method0("iterlinks")?.try_iter()? {
            let (element, attribute, link, _position): (_, _, _, _) = link_info?.extract::<(
                Bound<'_, PyAny>,
                Bound<'_, PyAny>,
                Bound<'_, PyAny>,
                Bound<'_, PyAny>,
            )>()?;
            let matched = matches_narrow.call1((&link,))?;
            if attribute.is_none() || !matched.is_truthy()? {
                continue;
            }
            let expanded = replace_prefix.call1((link,))?;
            element.call_method1("set", (attribute, &expanded))?;
            if !element.call_method1("get", ("title",))?.is_none() {
                element.call_method1("set", ("title", expanded))?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn replace_prepared_email_image_previews(
        fragment: &Bound<'_, PyAny>,
        link_builder: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        if fragment.len()? == 1
            && fragment
                .get_item(0)?
                .call_method1("get", ("class",))?
                .eq("message_inline_image")?
        {
            let inner = fragment.get_item(0)?;
            let anchor = inner.call_method1("find", ("a",))?;
            if anchor.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            let href = anchor.getattr("attrib")?.get_item("href")?;
            let title = anchor.call_method1("get", ("title",))?;
            inner.call_method0("clear")?;
            inner.setattr("tag", "p")?;
            let kwargs = PyDict::new(fragment.py());
            kwargs.set_item("href", &href)?;
            kwargs.set_item("target", "_blank")?;
            if !title.is_none() {
                kwargs.set_item("title", title)?;
            }
            let link = link_builder.call0()?.call((href,), Some(&kwargs))?;
            inner.call_method1("append", (link,))?;
        } else {
            for preview in fragment
                .call_method1("find_class", ("message_inline_image",))?
                .try_iter()?
            {
                preview?.call_method0("drop_tree")?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn replace_prepared_email_inline_images(
        fragment: &Bound<'_, PyAny>,
        fallback_text: &Bound<'_, PyAny>,
        make_link: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for image in fragment
            .call_method1("cssselect", ("img.inline-image",))?
            .try_iter()?
        {
            let image = image?;
            let original = image.call_method1("get", ("data-original-src",))?;
            if original.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            let alt = image.call_method1("get", ("alt",))?;
            let text = if alt.is_truthy()? {
                alt
            } else {
                fallback_text.call1((&original,))?
            };
            let link = make_link.call1((text, original))?;
            link.setattr("tail", image.getattr("tail")?)?;
            let parent = image.call_method0("getparent")?;
            if parent.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            parent.call_method1("replace", (image, link))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn replace_email_emoji_spans(
        fragment: &Bound<'_, PyAny>,
        make_image: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for span in fragment
            .call_method1("cssselect", ("span.emoji",))?
            .try_iter()?
        {
            let span = span?;
            let parent = span.call_method0("getparent")?;
            if parent.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            let image = make_image.call1((&span,))?;
            parent.call_method1("replace", (span, image))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn size_email_custom_emoji(fragment: &Bound<'_, PyAny>) -> PyResult<()> {
        for image in fragment
            .call_method1("cssselect", ("img.emoji",))?
            .try_iter()?
        {
            let image = image?;
            image.getattr("attrib")?.del_item("class")?;
            image.call_method1("set", ("height", "20"))?;
            image.call_method1("set", ("width", "20"))?;
        }
        Ok(())
    }

    #[pymodule_export]
    use crate::python_email_utc_stamp::parse_prepared_email_utc_stamp;

    #[pyfunction]
    fn localize_prepared_email_times(
        fragment: &Bound<'_, PyAny>,
        parse: &Bound<'_, PyAny>,
        timezone: &Bound<'_, PyAny>,
        render: &Bound<'_, PyAny>,
        warn: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for element in fragment.call_method1("findall", (".//time",))?.try_iter()? {
            let element = element?;
            let value = element.call_method1("get", ("datetime",))?;
            if !value.is_truthy()? {
                continue;
            }
            let update = (|| -> PyResult<()> {
                let parsed = parse.call1((&value,))?;
                let to_timezone = parsed.getattr("astimezone")?;
                let local_time = to_timezone.call1((timezone.call0()?,))?;
                element.setattr("text", render.call1((local_time,))?)
            })();
            if let Err(error) = update {
                if !error.is_instance_of::<pyo3::exceptions::PyException>(fragment.py()) {
                    return Err(error);
                }
                warn.call1((value, error.value(fragment.py())))?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn format_prepared_email_html_body<'py>(
        parse: &Bound<'py, PyAny>,
        stages: &Bound<'py, PyTuple>,
        render: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fragment = parse.call0()?;
        for stage in stages.iter() {
            stage.call1((&fragment,))?;
        }
        render.call1((fragment,))
    }

    #[pyfunction]
    fn format_prepared_email_plain_body<'py>(
        format_urls: &Bound<'py, PyAny>,
        redact_spoilers: &Bound<'py, PyAny>,
        quote: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let normalized = format_urls.call0()?;
        let redacted = redact_spoilers.call1((normalized,))?;
        quote.call1((redacted,))
    }

    #[pyfunction]
    fn format_prepared_email_digest_header<'py>(
        topic_name: &Bound<'py, PyAny>,
        topic_display: &Bound<'py, PyAny>,
        channel_icon: &Bound<'py, PyAny>,
        channel_name: &Bound<'py, PyAny>,
        narrow_link: &Bound<'py, PyAny>,
        get_stream_link: &Bound<'py, PyAny>,
        markup: &Bound<'py, PyAny>,
    ) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyAny>)> {
        let py = topic_name.py();
        let plain = PyString::new(py, "{}{} > {}")
            .call_method1("format", (channel_icon, channel_name, topic_display))?;
        let mut topic_html = markup.call_method1("escape", (topic_display,))?;
        if topic_name.eq("")? {
            topic_html = markup
                .call1(("<span class='empty-topic-display'>{}</span>",))?
                .call_method1("format", (topic_html,))?;
        }
        let stream_link = get_stream_link.call0()?;
        let kwargs = PyDict::new(py);
        kwargs.set_item("stream_link", stream_link)?;
        kwargs.set_item("channel_icon", channel_icon)?;
        kwargs.set_item("channel_name", channel_name)?;
        kwargs.set_item("narrow_link", narrow_link)?;
        kwargs.set_item("topic_html", topic_html)?;
        let html = markup
            .call1(("<a href='{stream_link}'>{channel_icon}{channel_name}</a> &gt; <a href='{narrow_link}'>{topic_html}</a>",))?
            .call_method("format", (), Some(&kwargs))?;
        Ok((plain, html))
    }

    #[pyfunction]
    fn prepend_prepared_email_sender_html(
        message: &Bound<'_, PyAny>,
        sender_name: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let mut first = message.call_method0("find")?;
        if first.is_truthy()? && first.getattr("name")?.eq("div")? {
            first = first.call_method0("find")?;
        }
        let target = if first.is_truthy()? && first.getattr("name")?.eq("p")? {
            &first
        } else {
            message
        };
        target.call_method1("insert", (0, sender_name))?;
        Ok(())
    }

    #[pyfunction]
    fn append_prepared_email_spoiler_label(
        header: &Bound<'_, PyAny>,
        make_paragraph: &Bound<'_, PyAny>,
        make_label: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let mut paragraph = header.call_method1("find", ("p",))?;
        if paragraph.is_none() {
            paragraph = make_paragraph.call0()?;
            header.call_method1("append", (&paragraph,))?;
        } else {
            let rear = if paragraph.len()? == 0 {
                paragraph.clone()
            } else {
                paragraph.get_item(-1)?
            };
            let tail = rear.getattr("tail")?;
            let tail = if tail.is_truthy()? {
                tail
            } else {
                PyString::new(header.py(), "").into_any()
            };
            rear.setattr("tail", tail.add(" ")?)?;
        }
        let label = make_label.call0()?;
        paragraph.call_method1("append", (label,))?;
        Ok(())
    }

    #[pymodule_export]
    use crate::python_onboarding_text::{
        build_prepared_welcome_email_links, classify_prepared_welcome_bot_reply,
        flatten_prepared_onboarding_newlines, format_prepared_welcome_bot_commands,
        prepared_onboarding_email_delay_days, render_prepared_onboarding_step_rows,
        render_unseen_onboarding_step_rows, select_prepared_organization_guide,
        select_prepared_welcome_sender, select_unseen_onboarding_steps,
        wrap_prepared_welcome_quote,
    };

    #[pymodule_export]
    use crate::python_display_mentions::plan_display_mentions;

    #[pymodule_export]
    use crate::python_linear_comment::render_prepared_linear_comment;

    #[pymodule_export]
    use crate::python_wordpress_notice::render_prepared_wordpress_notice;

    #[pymodule_export]
    use crate::python_widget_text::{
        classify_widget_subclass, extract_poll_widget_text, extract_todo_widget_text,
        parse_widget_shorthand,
    };

    #[pymodule_export]
    use crate::python_locale_catalog::{
        lookup_catalog_display_name, project_catalog_language_codes,
    };

    #[pymodule_export]
    use crate::python_analytics_client_series::rewrite_analytics_client_series;

    #[pymodule_export]
    use crate::python_analytics_chart_order::{
        describe_analytics_chart, finish_prepared_analytics_chart_payload,
        order_analytics_chart_clients, order_analytics_chart_totals,
    };

    #[pymodule_export]
    use crate::python_analytics_time_buckets::{
        classify_prepared_analytics_fill_lag, convert_prepared_utc, make_prepared_utc_ceiling,
        make_prepared_utc_floor, plan_analytics_time_buckets,
        summarize_prepared_analytics_fill_lag, walk_prepared_analytics_time_grid,
    };

    #[pymodule_export]
    use crate::python_timezone_aliases::{lookup_timezone_alias, parse_timezone_alias_lines};

    #[pymodule_export]
    use crate::python_stream_color::pick_exact_stock_channel_colors;

    #[pymodule_export]
    use crate::python_description_text::{
        collect_prepared_description_segments, normalize_description_text,
    };

    #[pymodule_export]
    use crate::python_slack_import_pieces::join_slack_import_pieces;

    #[pymodule_export]
    use crate::python_plain_display_list::format_plain_display_list;

    #[pymodule_export]
    use crate::python_duration_text::format_prepared_duration;

    #[pymodule_export]
    use crate::python_time_display::{
        epoch_seconds_from_prepared_utc, format_gmt_display_name,
        format_prepared_fixed_offset_global_time, format_prepared_icu_gmt_offset,
        format_prepared_slack_missing_parent_topic, format_prepared_unix_global_time,
        format_prepared_utc_global_time, mattermost_epoch_millis_to_seconds,
        parse_prepared_teams_utc_timestamp, parse_slack_export_timestamp, wrap_global_time_display,
    };

    #[pymodule_export]
    use crate::python_log_display::{log_level_display_prefix, standard_log_display_format};

    #[pymodule_export]
    use crate::python_migration_display::{
        format_migration_display_row, format_prepared_realm_setting, format_prepared_realm_summary,
        render_prepared_migration_status_row, strip_migration_display_sgr,
    };

    #[pymodule_export]
    use crate::python_api_type_display::{
        append_doc_nullable_label, choose_prepared_api_property_detail,
        decorate_prepared_api_description, expand_prepared_api_doc_macros,
        expand_prepared_settings_help_macros, join_prepared_doc_type_labels,
        prepare_api_doc_badges, render_api_doc_type_tree, render_prepared_api_event_sections,
        render_prepared_api_event_strings, render_prepared_api_events_index,
        render_prepared_api_object_properties, render_prepared_api_oneof,
        render_prepared_api_parameter_list, render_prepared_api_parameter_row,
        render_prepared_api_property_row, render_prepared_api_return_oneof,
        render_prepared_api_return_table, render_prepared_settings_help_link,
        wrap_prepared_doc_array_label,
    };

    #[pymodule_export]
    use crate::python_analytics_subgroup_projection::{
        group_prepared_analytics_rows, project_analytics_subgroup_series,
    };

    #[pymodule_export]
    use crate::python_tabbed_text::{
        build_prepared_tab_content, build_prepared_tab_nav, join_prepared_tabbed_blocks,
        normalize_prepared_tabbed_lines, parse_prepared_tab_markers,
    };

    #[pymodule_export]
    use crate::python_commit_display::{project_commit_display_row, rank_commit_display_names};

    #[pymodule_export]
    use crate::python_api_return_indent::{
        indent_prepared_api_return_description, render_prepared_api_return_description,
    };

    #[pymodule_export]
    use crate::python_api_enum_display::join_prepared_api_enum_examples;

    #[pymodule_export]
    use crate::python_slack_field_display::{
        assemble_prepared_slack_section_table, assemble_raw_slack_section_table,
        convert_ascii_slack_formatting, convert_utf8_slack_formatting,
        format_prepared_slack_block_label, format_prepared_slack_thread_reply,
        format_prepared_slack_thread_topic, join_prepared_slack_attachment_fields,
        prepare_slack_message_attachments, prepare_slack_message_blocks, prepare_slack_thread_key,
        prepare_slack_thread_topic, prepared_slack_blocks_need_raw,
        render_prepared_slack_attachment_fields, render_prepared_slack_link_text,
        replace_prepared_slack_workspace_mentions,
    };

    #[pymodule_export]
    use crate::slack_markup::DisplayContext;

    #[pymodule_export]
    use crate::python_git_display_people::{
        format_git_display_committers, join_git_display_assignees,
    };

    #[pymodule_export]
    use crate::python_git_commit_summary_text::{
        build_prepared_git_comment_message, build_prepared_pr_event_body,
        finish_git_commit_summary_text, finish_gitlab_pipeline, format_gogs_author_word,
        format_gogs_push_branch, format_prepared_tag_event, render_bitbucket_commit_status,
        render_bitbucket_fork, render_bitbucket_repo_update, render_datacenter_branch_update,
        render_datacenter_fork, render_datacenter_pr_review, render_datacenter_rename,
        render_github_check_run, render_github_comment_action, render_github_commit_status,
        render_github_deployment, render_github_deployment_status, render_github_discussion_answer,
        render_github_discussion_category, render_github_discussion_content,
        render_github_discussion_label, render_github_discussion_simple,
        render_github_discussion_state, render_github_discussion_transfer, render_github_fork,
        render_github_issue_transfer_in, render_github_issue_transfer_out,
        render_github_pages_build, render_github_pr_label, render_github_pr_lock,
        render_github_pr_review_request, render_github_pr_state, render_github_public,
        render_github_ref_event, render_github_repository_event, render_github_repository_member,
        render_github_review_title, render_github_sponsor_notice, render_github_star,
        render_github_team_description, render_github_team_membership, render_github_team_name,
        render_github_team_repository, render_github_team_visibility, render_github_wiki_notice,
        render_github_wiki_row, render_gitlab_deployment_decision, render_gitlab_deployment_status,
        render_gitlab_design_comment, render_gitlab_emoji, render_gitlab_feature_flag,
        render_gitlab_job, render_gitlab_pipeline_build, render_gitlab_wiki_notice,
        render_gogs_branch_url, render_gogs_comment_action, render_gogs_item_url,
        render_prepared_git_branch_notice, render_prepared_git_commit_rows,
        render_prepared_git_release_notice, render_prepared_gitlab_release_notice,
        render_prepared_issue_taxonomy, render_prepared_pr_event_header,
    };

    #[pymodule_export]
    use crate::python_updown_duration_display::{
        format_updown_duration_display, render_prepared_updown_outage,
        render_prepared_updown_recovery,
    };

    #[pymodule_export]
    use crate::python_display_recipient_order::{
        index_prepared_stream_recipients, partition_prepared_display_recipients,
        plan_display_recipient_order,
    };

    #[pymodule_export]
    use crate::python_sonarqube_display::{
        format_sonarqube_metric_label, join_sonarqube_condition_lines,
        render_prepared_sonarqube_analysis,
    };

    #[pymodule_export]
    use crate::python_chart_timestamp_display::truncate_chart_timestamp_display;

    #[pymodule_export]
    use crate::python_saved_snippet_display::{
        render_prepared_saved_snippet_event_row, render_projected_saved_snippet_rows,
        render_saved_snippet_display_rows,
    };

    #[pymodule_export]
    use crate::python_navigation_view_display::{
        render_navigation_view_display_rows, render_prepared_navigation_add_row,
        render_prepared_navigation_update_fields, render_projected_navigation_view_rows,
    };

    #[pymodule_export]
    use crate::python_draft_display::{render_prepared_draft, render_projected_draft_list_rows};

    #[pymodule_export]
    use crate::python_gong_display::{format_gong_duration_display, join_gong_topic_display};

    #[pymodule_export]
    use crate::python_channel_folder_display::{
        assemble_channel_folder_payloads, assemble_ordered_channel_folder_payloads,
        plan_channel_folder_display_order, render_prepared_channel_folder_update_fields,
        sort_prepared_channel_folder_rows,
    };

    #[pymodule_export]
    use crate::python_jotform_value_display::join_jotform_display_values;

    #[pymodule_export]
    use crate::python_rocketchat_display_name::{
        format_rocketchat_import_topic, prefix_rocketchat_team_display_name,
        truncate_rocketchat_display_name,
    };

    #[pymodule_export]
    use crate::python_openproject_duration_display::{
        format_openproject_duration_part, join_openproject_duration_parts,
    };

    #[pymodule_export]
    use crate::python_integration_catalog_display::{
        project_integration_display_categories, round_integration_display_count,
    };

    #[pymodule_export]
    use crate::python_activity_date_display::{
        format_activity_display_day, format_activity_display_minute,
    };

    #[pymodule_export]
    use crate::python_activity_worker::{
        group_prepared_user_activity, plan_prepared_activity_interval,
        plan_prepared_activity_values,
    };

    #[pymodule_export]
    use crate::python_missed_email_batch::{
        bucket_prepared_missed_email_messages, collect_prepared_missed_email_senders,
        deduplicate_prepared_missed_email_bucket, format_prepared_missed_group_email_title,
        group_prepared_missed_email_rows, order_prepared_missed_email_buckets,
        summarize_prepared_missed_email_flags,
    };

    #[pymodule_export]
    use crate::python_mattermost_display_name::plan_mattermost_display_name;

    #[pymodule_export]
    use crate::python_airbyte_display::render_prepared_airbyte_sync;

    #[pymodule_export]
    use crate::python_wekan_display::render_prepared_wekan;

    #[pymodule_export]
    use crate::python_dropboxsign_display::render_prepared_dropboxsign;

    #[pymodule_export]
    use crate::python_greenhouse_display::render_prepared_greenhouse;

    #[pymodule_export]
    use crate::python_intercom_display::render_prepared_intercom;

    #[pymodule_export]
    use crate::python_patreon_display::render_prepared_patreon;

    #[pymodule_export]
    use crate::python_lidarr_display::render_prepared_lidarr;

    #[pymodule_export]
    use crate::python_radarr_display::render_prepared_radarr;

    #[pymodule_export]
    use crate::python_sonarr_display::render_prepared_sonarr;

    #[pymodule_export]
    use crate::python_opencollective_display::render_prepared_opencollective;

    #[pymodule_export]
    use crate::python_transifex_display::render_prepared_transifex;

    #[pymodule_export]
    use crate::python_beanstalk_display::render_prepared_beanstalk_svn;

    #[pymodule_export]
    use crate::python_azuredevops_display::{
        build_azuredevops_commit_url, build_azuredevops_compare_url, normalize_azuredevops_branch,
    };

    #[pymodule_export]
    use crate::python_mention_display::render_prepared_mention_notice;

    #[pymodule_export]
    use crate::python_zendesk_display::prepare_zendesk_ticket_topic;

    #[pymodule_export]
    use crate::python_librato_display::{
        render_prepared_librato_violation_header, render_prepared_librato_violation_row,
    };

    #[pymodule_export]
    use crate::python_openproject_notice::render_prepared_openproject_notice;

    #[pymodule_export]
    use crate::python_reviewboard_notice::render_prepared_reviewboard_notice;

    #[pymodule_export]
    use crate::python_taiga_notice::render_prepared_taiga_notice;

    #[pymodule_export]
    use crate::python_canarytoken_display::render_prepared_canarytoken;

    #[pymodule_export]
    use crate::python_harbor_display::render_prepared_harbor_push;

    #[pymodule_export]
    use crate::python_shortcut_display::render_prepared_shortcut_deletion_notice;

    #[pymodule_export]
    use crate::python_netlify_display::render_prepared_netlify_lock_notice;

    #[pymodule_export]
    use crate::python_grafana_display::{
        group_prepared_gocd_jobs, render_prepared_airbrake, render_prepared_alertmanager_groups,
        render_prepared_ansible_hosts, render_prepared_ansible_tower, render_prepared_appveyor,
        render_prepared_basecamp, render_prepared_beeminder, render_prepared_buildbot,
        render_prepared_circleci_commit_details, render_prepared_circleci_result,
        render_prepared_codeship, render_prepared_crashlytics, render_prepared_dbt,
        render_prepared_delighted, render_prepared_freshdesk, render_prepared_freshping,
        render_prepared_freshstatus, render_prepared_freshstatus_services,
        render_prepared_front_interaction, render_prepared_front_lifecycle,
        render_prepared_front_message, render_prepared_gocd, render_prepared_gosquared_chat,
        render_prepared_gosquared_traffic, render_prepared_grafana_current,
        render_prepared_grafana_legacy, render_prepared_groove, render_prepared_heroku,
        render_prepared_librato, render_prepared_opsgenie, render_prepared_pagerduty,
        render_prepared_papertrail, render_prepared_pingdom_status, render_prepared_raygun,
        render_prepared_rundeck, render_prepared_semaphore, render_prepared_sentry_issue,
        render_prepared_sentry_traceback, render_prepared_splunk,
        render_prepared_statuspage_update, render_prepared_teamcity, render_prepared_travis,
        render_prepared_uptimerobot_transition, render_prepared_zabbix,
    };

    #[pymodule_export]
    use crate::python_redmine_display::{
        format_redmine_display_issue_label, join_redmine_display_name,
        render_prepared_redmine_notice,
    };

    #[pymodule_export]
    use crate::python_newrelic_display_list::{
        join_newrelic_display_list, render_prepared_newrelic_notice,
    };

    #[pymodule_export]
    use crate::python_documentation_display_title::{
        format_documentation_display_title, format_integration_documentation_title,
    };

    #[pymodule_export]
    use crate::python_push_text::{
        assemble_prepared_apns_message, assemble_prepared_apns_reaction,
        assemble_prepared_apns_remove, classify_mobile_quote_attribution,
        format_apns_channel_title, format_apns_group_title, format_mobile_base_payload,
        format_mobile_channel_recipient, format_mobile_direct_recipient_ids,
        format_mobile_message_identity, format_mobile_ordered_list, format_mobile_remove_fields,
        format_mobile_spoiler_header, format_prepared_android_message, plan_mobile_quote_collapse,
        quote_mobile_push_text, remove_legacy_apns_fields, render_mobile_preview_emoji_tree,
        render_mobile_preview_ordered_tree, render_mobile_preview_quote_tree,
        render_mobile_preview_spoiler_tree, render_mobile_push_element_text,
        render_plain_mobile_preview_tree, render_prepared_apns_subtitle,
        render_prepared_apns_title, truncate_mobile_push_text,
    };

    #[pymodule_export]
    use crate::python_import_attachment_text::{
        append_prepared_import_attachment_text, join_prepared_import_attachment_text,
    };

    #[pymodule_export]
    use crate::python_import_reactions::{
        classify_imported_reaction_emoji, group_slack_reaction_users,
    };

    #[pymodule_export]
    use crate::python_slack_usermessages::prepare_slack_usermessages;

    #[pymodule_export]
    use crate::python_mattermost_mentions::{
        find_prepared_mattermost_mentions, replace_prepared_mattermost_workspace_mentions,
    };

    #[pymodule_export]
    use crate::python_rocketchat_mentions::replace_prepared_rocketchat_mentions;

    #[pymodule_export]
    use crate::python_topic_history::format_visible_topic_history;

    #[pymodule_export]
    use crate::python_presence::{build_single_presence_from_rows, format_realm_presence_snapshot};

    #[pymodule_export]
    use crate::python_server_upgrade::prepared_server_upgrade_due;

    #[pymodule_export]
    use crate::python_realm_subdomain::{
        check_prepared_subdomain_availability, is_prepared_subdomain_reserved,
    };

    #[pymodule_export]
    use crate::python_antispam::create_antispam_challenge;

    #[pymodule_export]
    use crate::python_scim::{build_scim_group, build_scim_user};

    #[pymodule_export]
    use crate::python_user_topic_replay::apply_user_topic_event;

    #[pymodule_export]
    use crate::python_starred_message_replay::replay_starred_message_event;

    #[pymodule_export]
    use crate::python_subscription_replay::{
        partition_prepared_added_subscriptions, partition_prepared_removed_subscriptions,
        replay_prepared_subscription_peers, without_prepared_added_subscriptions,
    };

    #[pymodule_export]
    use crate::python_subscription_replay::replay_prepared_subscription_update;

    #[pymodule_export]
    use crate::python_subscription_replay::prepare_subscription_setting_write;

    #[pymodule_export]
    use crate::python_user_group_replay::apply_prepared_user_group_event;

    #[pymodule_export]
    use crate::python_presence_replay::apply_prepared_presence_event;

    #[pymodule_export]
    use crate::python_registration_bot_catalog::{
        build_prepared_embedded_bot_catalog, build_prepared_webhook_bot_catalog,
    };

    #[pymodule_export]
    use crate::python_realm_domain_replay::replay_realm_domain_event;

    #[pymodule_export]
    use crate::python_realm_emoji_replay::replay_realm_emoji_event;

    #[pymodule_export]
    use crate::python_user_status_batch::{
        apply_user_status_row_event, format_projected_visible_user_statuses,
        format_visible_user_statuses,
    };

    #[pymodule_export]
    use crate::python_user_status_persistence::{
        update_existing_user_status, update_prepared_user_status,
    };

    #[pymodule_export]
    use crate::python_channel_folder_order::update_channel_folder_order;

    #[pymodule_export]
    use crate::python_dm_pin::set_existing_dm_pin;

    #[pymodule_export]
    use crate::markdown_reply_links::{
        mobile_client_needs_plain_reply_links, mobile_plain_reply_link_fields,
        render_mobile_plain_reply_links,
    };

    #[pymodule_export]
    use crate::python_tex_checkpoint::{MarkdownTexCheckpoint, preflight_markdown_tex_checkpoint};

    #[pymodule_export]
    use crate::python_highlight::{
        create_fenced_block_handler, dispatch_fenced_input_lines, dispatch_new_fenced_block,
        escape_exact_fenced_code, escape_fenced_code, find_invalid_fenced_curl_line,
        finish_fenced_block, finish_fenced_highlight, finish_fenced_input, format_fenced_spoiler,
        handle_fenced_block_line, handle_nested_fenced_block_line, normalize_fenced_code_language,
        parse_fenced_code_header, parse_fenced_highlight_lines, prepare_fenced_highlight,
    };
    #[pymodule_export]
    use crate::python_tex::{
        change_katex_to_raw_latex, decode_katex_success_text, encode_katex_input,
        find_markdown_tex, finish_katex_cli, katex_native_cli_allowed, locate_katex_cli,
        render_katex_response, request_katex_service, run_katex_cli, select_katex_encoding,
    };

    #[pymodule_export]
    use crate::markdown_tex_handlers::{render_markdown_display_tex, render_markdown_inline_tex};

    #[pymodule_export]
    use crate::markdown_inline_runtime::{
        apply_markdown_inline, handle_markdown_inline, run_markdown_inline,
        run_markdown_inline_engine,
    };

    #[pyfunction]
    fn markdown_preview_url_value(
        url: &Bound<'_, PyAny>,
        operation: &str,
    ) -> Option<(Option<String>,)> {
        use crate::markdown_preview_urls as previews;

        let url = url.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let result = match operation {
            "youtube" => previews::youtube_id(url),
            "vimeo" => previews::vimeo_id(url),
            "github_image" => previews::github_image_url(url),
            "corrected_image" => previews::corrected_image_source(url),
            _ => return None,
        };
        Some((result.ok()?,))
    }

    fn extract_topic_link_candidates(
        candidates: &Bound<'_, PyList>,
    ) -> Option<Vec<crate::markdown_topic_links::WireCandidate>> {
        if candidates.len() > crate::markdown_topic_links::MAX_CANDIDATES {
            return None;
        }
        candidates
            .iter()
            .map(|value| value.extract().ok())
            .collect()
    }

    #[pyfunction]
    fn plan_markdown_topic_links(
        topic: &Bound<'_, PyAny>,
        candidates: &Bound<'_, PyList>,
        spec: NativeAutolinkSpec,
    ) -> Option<Vec<crate::markdown_topic_links::Payload>> {
        use crate::{markdown_autolinks as autolinks, markdown_topic_links as topics};

        let topic = topic.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let (version, tlds, schemes, enable_file_links) = spec;
        if version != autolinks::UNICODE_VERSION {
            return None;
        }
        let mut candidates = extract_topic_link_candidates(candidates)?;
        let matcher = autolinks::Matcher::cached(autolinks::Spec {
            tlds,
            schemes,
            enable_file_links,
        })?;
        candidates.extend(topics::raw_candidates(&matcher, topic)?);
        topics::select(candidates)
    }

    #[pyfunction]
    fn select_markdown_topic_links(
        candidates: &Bound<'_, PyList>,
    ) -> Option<Vec<crate::markdown_topic_links::Payload>> {
        crate::markdown_topic_links::select(extract_topic_link_candidates(candidates)?)
    }

    #[pyfunction]
    fn select_prepared_topic_link_indices(candidates: &Bound<'_, PyList>) -> Option<Vec<usize>> {
        crate::markdown_topic_links::select_indices(extract_topic_link_candidates(candidates)?)
    }

    type DropboxPreview = (bool, String, Option<String>);

    #[pyfunction]
    fn markdown_dropbox_preview(url: &Bound<'_, PyAny>) -> Option<(Option<DropboxPreview>,)> {
        let url = url.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let result = crate::markdown_preview_urls::dropbox_plan(url).ok()?;
        Some((result.map(|plan| (plan.is_album, plan.path, plan.raw_url)),))
    }

    #[pyfunction]
    #[pyo3(signature = (nodes, patterns, ancestors, guards, emoji_catalogs, emoticon_catalog=None, unicode_emoji_catalog=None, link_policy=None, channel_inputs=None, mention_inputs=None))]
    #[allow(clippy::too_many_arguments)]
    fn plan_markdown_native_inline(
        nodes: Vec<NativeInlineNode>,
        patterns: Vec<(u8, Vec<String>)>,
        ancestors: Vec<String>,
        guards: Vec<(Bound<'_, PyAny>, Option<Bound<'_, PyAny>>)>,
        emoji_catalogs: Vec<Option<NativeEmojiCatalog>>,
        emoticon_catalog: Option<NativeEmoticonCatalog>,
        unicode_emoji_catalog: Option<NativeUnicodeEmojiCatalog>,
        link_policy: Option<NativeLinkPolicy>,
        channel_inputs: Option<NativeChannelInputs>,
        mention_inputs: Option<NativeMentionInputs>,
    ) -> Option<NativeInlineResult> {
        plan_native_inline(
            nodes,
            patterns,
            ancestors,
            guards,
            emoji_catalogs,
            emoticon_catalog,
            unicode_emoji_catalog,
            link_policy,
            channel_inputs,
            mention_inputs,
            None,
            None,
            None,
        )
        .map(|(result, _, _, _)| result)
    }

    #[pyfunction]
    #[pyo3(signature = (nodes, patterns, ancestors, guards, emoji_catalogs, emoticon_catalog=None, unicode_emoji_catalog=None, link_policy=None, channel_inputs=None, mention_inputs=None, media_inputs=None))]
    #[allow(clippy::too_many_arguments)]
    fn plan_markdown_native_inline_media(
        nodes: Vec<NativeInlineNode>,
        patterns: Vec<(u8, Vec<String>)>,
        ancestors: Vec<String>,
        guards: Vec<(Bound<'_, PyAny>, Option<Bound<'_, PyAny>>)>,
        emoji_catalogs: Vec<Option<NativeEmojiCatalog>>,
        emoticon_catalog: Option<NativeEmoticonCatalog>,
        unicode_emoji_catalog: Option<NativeUnicodeEmojiCatalog>,
        link_policy: Option<NativeLinkPolicy>,
        channel_inputs: Option<NativeChannelInputs>,
        mention_inputs: Option<NativeMentionInputs>,
        media_inputs: Option<crate::python_media::MediaInputs>,
    ) -> Option<(NativeInlineResult, Vec<String>, bool)> {
        plan_native_inline(
            nodes,
            patterns,
            ancestors,
            guards,
            emoji_catalogs,
            emoticon_catalog,
            unicode_emoji_catalog,
            link_policy,
            channel_inputs,
            mention_inputs,
            media_inputs,
            None,
            None,
        )
        .map(|(plan, paths, image, _)| (plan, paths, image))
    }

    #[pyfunction]
    #[pyo3(signature = (nodes, patterns, ancestors, guards, emoji_catalogs, emoticon_catalog=None, unicode_emoji_catalog=None, link_policy=None, channel_inputs=None, mention_inputs=None, media_inputs=None, html_counter=None))]
    #[allow(clippy::too_many_arguments)]
    fn plan_markdown_native_inline_html(
        nodes: Vec<NativeInlineNode>,
        patterns: Vec<(u8, Vec<String>)>,
        ancestors: Vec<String>,
        guards: Vec<(Bound<'_, PyAny>, Option<Bound<'_, PyAny>>)>,
        emoji_catalogs: Vec<Option<NativeEmojiCatalog>>,
        emoticon_catalog: Option<NativeEmoticonCatalog>,
        unicode_emoji_catalog: Option<NativeUnicodeEmojiCatalog>,
        link_policy: Option<NativeLinkPolicy>,
        channel_inputs: Option<NativeChannelInputs>,
        mention_inputs: Option<NativeMentionInputs>,
        media_inputs: Option<crate::python_media::MediaInputs>,
        html_counter: Option<usize>,
    ) -> Option<(NativeInlineResult, Vec<String>, bool, Vec<String>)> {
        plan_native_inline(
            nodes,
            patterns,
            ancestors,
            guards,
            emoji_catalogs,
            emoticon_catalog,
            unicode_emoji_catalog,
            link_policy,
            channel_inputs,
            mention_inputs,
            media_inputs,
            html_counter,
            None,
        )
    }

    #[pyfunction]
    #[pyo3(signature = (nodes, patterns, ancestors, guards, emoji_catalogs, emoticon_catalog=None, unicode_emoji_catalog=None, link_policy=None, channel_inputs=None, mention_inputs=None, media_inputs=None, html_counter=None, autolink_spec=None))]
    #[allow(clippy::too_many_arguments)]
    fn plan_markdown_native_inline_autolinks(
        nodes: Vec<NativeInlineNode>,
        patterns: Vec<(u8, Vec<String>)>,
        ancestors: Vec<String>,
        guards: Vec<(Bound<'_, PyAny>, Option<Bound<'_, PyAny>>)>,
        emoji_catalogs: Vec<Option<NativeEmojiCatalog>>,
        emoticon_catalog: Option<NativeEmoticonCatalog>,
        unicode_emoji_catalog: Option<NativeUnicodeEmojiCatalog>,
        link_policy: Option<NativeLinkPolicy>,
        channel_inputs: Option<NativeChannelInputs>,
        mention_inputs: Option<NativeMentionInputs>,
        media_inputs: Option<crate::python_media::MediaInputs>,
        html_counter: Option<usize>,
        autolink_spec: Option<NativeAutolinkSpec>,
    ) -> Option<(NativeInlineResult, Vec<String>, bool, Vec<String>)> {
        plan_native_inline(
            nodes,
            patterns,
            ancestors,
            guards,
            emoji_catalogs,
            emoticon_catalog,
            unicode_emoji_catalog,
            link_policy,
            channel_inputs,
            mention_inputs,
            media_inputs,
            html_counter,
            autolink_spec,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_native_inline(
        nodes: Vec<NativeInlineNode>,
        patterns: Vec<(u8, Vec<String>)>,
        ancestors: Vec<String>,
        guards: Vec<(Bound<'_, PyAny>, Option<Bound<'_, PyAny>>)>,
        emoji_catalogs: Vec<Option<NativeEmojiCatalog>>,
        emoticon_catalog: Option<NativeEmoticonCatalog>,
        unicode_emoji_catalog: Option<NativeUnicodeEmojiCatalog>,
        link_policy: Option<NativeLinkPolicy>,
        channel_inputs: Option<NativeChannelInputs>,
        mention_inputs: Option<NativeMentionInputs>,
        media_inputs: Option<crate::python_media::MediaInputs>,
        html_counter: Option<usize>,
        autolink_spec: Option<NativeAutolinkSpec>,
    ) -> Option<(NativeInlineResult, Vec<String>, bool, Vec<String>)> {
        use markdown_native_inline::{Emoticons, NamedEmoji, Node, Pattern, Text};
        if (html_counter.is_none() && patterns.iter().any(|(kind, _)| *kind == 20))
            || (autolink_spec.is_none() && patterns.iter().any(|(kind, _)| *kind == 21))
            || patterns.len() != guards.len()
            || patterns.len() != emoji_catalogs.len()
        {
            return None;
        }
        let autolinks = match autolink_spec {
            None => None,
            Some((version, tlds, schemes, enable_file_links)) => {
                if version != crate::markdown_autolinks::UNICODE_VERSION {
                    return None;
                }
                Some(crate::markdown_autolinks::Matcher::cached(
                    crate::markdown_autolinks::Spec {
                        tlds,
                        schemes,
                        enable_file_links,
                    },
                )?)
            }
        };
        let text = |(value, atomic)| Text { value, atomic };
        let nodes = nodes
            .into_iter()
            .map(|(tag, lower_tag, content, tail, children)| Node {
                tag,
                lower_tag,
                text: content.map(text),
                tail: tail.map(text),
                children,
                attributes: Vec::new(),
            })
            .collect();
        let patterns = patterns
            .into_iter()
            .zip(emoji_catalogs)
            .map(|((kind, excludes), catalog)| Pattern {
                kind,
                excludes,
                emoji: catalog.map(|(unicode, realm)| NamedEmoji { unicode, realm }),
                emoticons: if kind == 9 {
                    emoticon_catalog
                        .as_ref()
                        .map(|(conversions, unicode)| Emoticons {
                            conversions: conversions.clone(),
                            unicode: unicode.clone(),
                        })
                } else {
                    None
                },
                unicode_emoji: if kind == 10 {
                    unicode_emoji_catalog
                        .as_ref()
                        .map(
                            |(regex_version, names)| crate::markdown_unicode_emoji::UnicodeEmoji {
                                regex_version: regex_version.clone(),
                                names: names.clone(),
                            },
                        )
                } else {
                    None
                },
                links: if matches!(kind, 11..=13 | 21) {
                    link_policy.as_ref().map(|(allowed, netloc, files, realm)| {
                        crate::markdown_links::Policy {
                            allowed_schemes: allowed.clone(),
                            netloc_schemes: netloc.clone(),
                            enable_file_links: *files,
                            realm_url: realm.clone(),
                        }
                    })
                } else {
                    None
                },
            })
            .collect::<Vec<_>>();
        let channels =
            channel_inputs.map(|(names, topic_with, empty_topic_name, unicode_decimal)| {
                markdown_native_inline::Channels {
                    names: names
                        .into_iter()
                        .map(|(name, (id, empty_topic_only))| {
                            (
                                name,
                                markdown_native_inline::Channel {
                                    id,
                                    empty_topic_only,
                                },
                            )
                        })
                        .collect(),
                    topic_with,
                    empty_topic_name,
                    unicode_decimal: unicode_decimal.into_iter().collect(),
                }
            });
        let mentions = mention_inputs.map(|(data, unicode_decimal, max_id_digits)| {
            let user = |(id, full_name, is_active)| markdown_native_inline::MentionUserSnapshot {
                id,
                full_name,
                is_active,
            };
            markdown_native_inline::Mentions {
                data: data.map(|(names, ids, groups)| markdown_native_inline::MentionData {
                    users_by_name: names
                        .into_iter()
                        .map(|(name, value)| (name, value.map(user)))
                        .collect(),
                    users_by_id: ids
                        .into_iter()
                        .map(|(id, value)| (id, user(value)))
                        .collect(),
                    groups_by_name: groups
                        .into_iter()
                        .map(|(name, value)| {
                            (
                                name,
                                value.map(|(id, display_name, deactivated)| {
                                    markdown_native_inline::MentionGroupSnapshot {
                                        id,
                                        display_name,
                                        deactivated,
                                    }
                                }),
                            )
                        })
                        .collect(),
                }),
                user_policy: markdown_inline_mentions::UserPolicy {
                    unicode_decimal,
                    max_id_digits,
                },
            }
        });
        let media = media_inputs.map(crate::python_media::into_media);
        let result = markdown_native_inline::run_with_inputs(
            nodes,
            &patterns,
            ancestors,
            markdown_native_inline::Inputs {
                media: media.as_ref(),
                channels: channels.as_ref(),
                mentions: mentions.as_ref(),
                html_counter,
                autolinks: autolinks.as_deref(),
            },
            |index, data| {
                let (compiled, text_presentation) = &guards[index];
                if let Some(text_presentation) = text_presentation {
                    for matched in compiled
                        .call_method1("finditer", (data,))
                        .ok()?
                        .try_iter()
                        .ok()?
                    {
                        let syntax = matched.ok()?.call_method1("group", ("syntax",)).ok()?;
                        if text_presentation
                            .call_method1("fullmatch", (syntax,))
                            .ok()?
                            .is_none()
                        {
                            return None;
                        }
                    }
                    Some(())
                } else {
                    compiled
                        .call_method1("search", (data,))
                        .ok()?
                        .is_none()
                        .then_some(())
                }
            },
        )?;
        Some(serialize_inline_plan(result))
    }

    #[pyfunction]
    fn scan_markdown_inline_stash(
        data: &Bound<'_, PyString>,
    ) -> Option<MarkdownInlineStashScanner> {
        Some(MarkdownInlineStashScanner {
            scanner: markdown_inline_stash::Scanner::new(data.to_str().ok()?.to_owned()),
        })
    }

    #[pyfunction]
    fn prettify_markdown_tree(nodes: &Bound<'_, PyAny>) -> Option<Vec<PrettifyChange>> {
        let nodes = nodes.extract::<Vec<PrettifyNode>>().ok()?;
        let nodes = nodes
            .into_iter()
            .map(
                |(tag, text, tail, block, children)| markdown_prettify::Node {
                    tag,
                    text,
                    tail,
                    block,
                    children,
                },
            )
            .collect();
        Some(
            markdown_prettify::prettify(nodes)?
                .into_iter()
                .map(|change| (change.node, change.text, change.atomic, change.value))
                .collect(),
        )
    }

    #[pyfunction]
    fn unescape_markdown_text<'py>(text: &Bound<'py, PyString>) -> Option<Bound<'py, PyString>> {
        let original = text.to_str().ok()?;
        let rendered = markdown_unescape::unescape(original)?;
        if text.is_exact_instance_of::<PyString>() && rendered == original {
            return Some(text.clone());
        }
        Some(PyString::new(text.py(), &rendered))
    }

    #[pyfunction]
    fn restore_markdown_html_stash(
        text: &Bound<'_, PyString>,
        stash: Vec<(Bound<'_, PyString>, bool)>,
    ) -> Option<String> {
        let stash = stash
            .iter()
            .map(|(html, block)| Some((html.to_str().ok()?, *block)))
            .collect::<Option<Vec<_>>>()?;
        markdown_postprocessing::restore_html(text.to_str().ok()?, &stash)
    }

    #[pyfunction]
    fn restore_markdown_ampersands<'py>(
        text: &Bound<'py, PyString>,
    ) -> Option<Bound<'py, PyString>> {
        let original = text.to_str().ok()?;
        let restored = markdown_postprocessing::restore_ampersands(original);
        if text.is_exact_instance_of::<PyString>() && restored == original {
            return Some(text.clone());
        }
        Some(PyString::new(text.py(), &restored))
    }

    #[pyfunction]
    fn serialize_markdown_html(
        nodes: &Bound<'_, PyAny>,
        empty_tags: Vec<String>,
    ) -> Option<String> {
        let nodes = nodes.extract::<Vec<SerializationNode>>().ok()?;
        let nodes = nodes
            .into_iter()
            .map(|(kind, tag, text, tail, attributes, children)| {
                Some(markdown_serialization::Node {
                    tag: match kind {
                        0 => markdown_serialization::Tag::Element(tag),
                        1 => markdown_serialization::Tag::Container,
                        2 => markdown_serialization::Tag::Comment,
                        3 => markdown_serialization::Tag::ProcessingInstruction,
                        _ => return None,
                    },
                    text,
                    tail,
                    attributes,
                    children,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        markdown_serialization::serialize(&nodes, &empty_tags)
    }

    #[pyfunction]
    fn decode_prepared_mirrored_mime_charset<'py>(
        payload: &Bound<'py, PyAny>,
        charset: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = payload.py();
        let fallback = PyString::new(py, "us-ascii").into_any();
        let charset = if charset.is_none() {
            &fallback
        } else {
            charset
        };
        let options = PyDict::new(py);
        options.set_item("errors", "ignore")?;
        match payload.call_method("decode", (charset,), Some(&options)) {
            Err(error) if error.is_instance_of::<pyo3::exceptions::PyLookupError>(py) => {
                payload.call_method("decode", (&fallback,), Some(&options))
            }
            result => result,
        }
    }

    #[pyfunction]
    fn select_prepared_mirrored_mime_part<'py>(
        message: &Bound<'py, PyAny>,
        content_type: &Bound<'py, PyAny>,
        decode: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        for part in message.call_method0("walk")?.try_iter()? {
            let part = part?;
            if part.call_method0("get_content_type")?.eq(content_type)? {
                // Decode before dropping the iterator, just like the Python loop.
                return Ok(Some(decode.call1((part,))?));
            }
        }
        Ok(None)
    }

    #[pyfunction]
    fn filter_prepared_mirrored_email_footer<'py>(
        text: &Bound<'py, PyString>,
        strip_footer: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Ok(body) = text.to_str() else {
            return Ok(None);
        };
        let mut footers = body
            .split('\n')
            .filter(|line| line.trim_matches(crate::draft_text::is_python_whitespace) == "--");
        if footers.next().is_some() && footers.next().is_none() {
            return Ok(Some(strip_footer.call1((text,))?));
        }
        Ok(Some(text.clone().into_any()))
    }

    #[pyfunction]
    fn select_prepared_mirrored_email_body<'py>(
        plain: &Bound<'py, PyAny>,
        html: &Bound<'py, PyAny>,
        prefer_text: bool,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        if plain.is_none() && html.is_none() {
            return Ok(None);
        }
        let (preferred, other) = if prefer_text {
            (plain, html)
        } else {
            (html, plain)
        };
        if preferred.is_truthy()? {
            return Ok(Some(preferred.clone()));
        }
        if other.is_truthy()? {
            return Ok(Some(other.clone()));
        }
        Ok(Some(PyString::new(plain.py(), "").into_any()))
    }

    #[pyfunction]
    fn select_prepared_description_elements<'py>(
        soup: &Bound<'py, PyAny>,
        tags: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let options = PyDict::new(soup.py());
        for class in ["admonition", "tabbed-section"] {
            options.set_item("class_", class)?;
            for element in soup
                .call_method("find_all", ("div",), Some(&options))?
                .try_iter()?
            {
                element?.call_method0("clear")?;
            }
        }
        soup.call_method1("find_all", (tags.call_method0("keys")?,))
    }

    #[pyfunction]
    fn prepared_epoch_to_datetime<'py>(
        timestamp: &Bound<'py, PyAny>,
        datetime: &Bound<'py, PyAny>,
        timezone: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = PyDict::new(timestamp.py());
        kwargs.set_item("tz", timezone)?;
        datetime.call_method("fromtimestamp", (timestamp,), Some(&kwargs))
    }

    #[pyfunction]
    fn prepared_datetime_to_epoch(dt: &Bound<'_, PyAny>) -> PyResult<Option<i64>> {
        // CPython resolves timezone offsets and its timestamp float rounding.
        let value: f64 = dt.call_method0("timestamp")?.extract()?;
        if value.is_finite() && value.abs() < 1e12 {
            return Ok(Some(value.trunc() as i64));
        }
        Ok(None)
    }

    #[pyfunction]
    fn prepared_presence_response<'py>(
        clock: &Bound<'py, PyAny>,
        fetch: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        build_presence_response(clock, fetch, true)
    }

    #[pyfunction]
    fn prepared_legacy_realm_presence_response<'py>(
        clock: &Bound<'py, PyAny>,
        fetch: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        build_presence_response(clock, fetch, false)
    }

    fn build_presence_response<'py>(
        clock: &Bound<'py, PyAny>,
        fetch: &Bound<'py, PyAny>,
        include_cursor: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let timestamp = clock.call0()?;
        let values = fetch.call0()?;
        let values = values.cast::<PyTuple>()?;
        let response = PyDict::new(clock.py());
        response.set_item("presences", values.get_item(0)?)?;
        response.set_item("server_timestamp", timestamp)?;
        if include_cursor {
            response.set_item("presence_last_update_id", values.get_item(1)?)?;
        }
        Ok(response)
    }

    #[pyfunction]
    fn prepared_presence_cursor<'py>(
        rows: &Bound<'py, PyList>,
        client_cursor: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        if rows.is_empty() {
            if client_cursor.is_none() {
                return Ok(Some((-1).into_bound_py_any(rows.py())?));
            }
            if !client_cursor.is_exact_instance_of::<PyInt>() {
                return Ok(None);
            }
            return Ok(Some(client_cursor.clone()));
        }

        let key = PyString::intern(rows.py(), "last_update_id");
        let mut largest: Option<Bound<'py, PyAny>> = None;
        for row in rows.iter() {
            if !row.is_exact_instance_of::<PyDict>() {
                return Ok(None);
            }
            let Some(value) = row.cast::<PyDict>()?.get_item(&key)? else {
                return Ok(None);
            };
            if !value.is_exact_instance_of::<PyInt>() {
                return Ok(None);
            }
            if let Some(previous) = &largest
                && !value.gt(previous)?
            {
                continue;
            }
            largest = Some(value);
        }
        Ok(largest)
    }

    #[pyfunction]
    fn possible_markdown_channel_references(
        content: &Bound<'_, PyString>,
    ) -> Option<markdown_channel_links::ChannelLinkReferences> {
        Some(markdown_channel_links::possible_references(
            content.to_str().ok()?,
        ))
    }

    fn normalize_fenced_default<'a>(
        language: Option<&'a Bound<'_, PyString>>,
    ) -> Option<Option<(&'a str, String)>> {
        let Some(language) = language else {
            return Some(None);
        };
        if !language.is_exact_instance_of::<PyString>() {
            return None;
        }
        let original = language.to_str().ok()?;
        let lowered = if original.is_ascii() {
            original.to_ascii_lowercase()
        } else {
            // Ask Python once for Unicode lowercasing, including expansion,
            // context-sensitive sigma and its runtime Unicode version.
            let lower = language.call_method0("lower").ok()?;
            lower.cast::<PyString>().ok()?.to_str().ok()?.to_owned()
        };
        Some(Some((original, lowered)))
    }

    #[pyfunction]
    #[pyo3(signature = (content, default_language=None))]
    fn close_unclosed_markdown_fences(
        content: &Bound<'_, PyString>,
        default_language: Option<&Bound<'_, PyString>>,
    ) -> Option<String> {
        let content = content.to_str().ok()?;
        if content.len() > 8 * 1024 * 1024 {
            return None;
        }
        let default_language = normalize_fenced_default(default_language)?;
        Some(markdown_blocks::close_unclosed_fences(
            content,
            default_language
                .as_ref()
                .map(|(original, lower)| (*original, lower.as_str())),
        ))
    }

    #[pyfunction]
    fn get_unused_markdown_fence(content: &Bound<'_, PyString>) -> Option<String> {
        let content = content.to_str().ok()?;
        if content.len() > 8 * 1024 * 1024 {
            return None;
        }
        Some("`".repeat(reminder_quote::unused_fence_length(content.as_bytes())))
    }

    #[pyfunction]
    fn choose_fenced_quote_delimiter(content: &Bound<'_, PyAny>) -> Option<String> {
        let content = content.cast_exact::<PyString>().ok()?;
        let content = python_string_bytes(content)?;
        Some("`".repeat(reminder_quote::unused_fence_length(&content)))
    }

    #[pyfunction]
    fn parse_markdown_fence(
        line: &Bound<'_, PyString>,
    ) -> Option<(Option<String>, Option<String>, Option<String>)> {
        let line = line.to_str().ok()?;
        let parsed = markdown_fences::parse_fence_line(line);
        Some(match parsed {
            Some(parsed) => (
                Some(parsed.fence.to_owned()),
                parsed.language.map(str::to_owned),
                parsed.header.map(str::to_owned),
            ),
            None => (None, None, None),
        })
    }

    #[pyfunction]
    fn markdown_list_separator_positions(lines: Vec<Bound<'_, PyString>>) -> Option<Vec<usize>> {
        let lines = lines
            .iter()
            .map(|line| line.to_str().ok())
            .collect::<Option<Vec<_>>>()?;
        markdown_lists::separator_positions(&lines)
    }

    #[pyfunction]
    fn markdown_list_indent_parent(
        block: &Bound<'_, PyString>,
        tight_list: bool,
        descendants: Vec<Bound<'_, PyString>>,
    ) -> Option<(usize, usize)> {
        let descendants = descendants
            .iter()
            .map(|tag| tag.to_str().ok())
            .collect::<Option<Vec<_>>>()?;
        Some(markdown_list_indent::indent_parent(
            block.to_str().ok()?,
            tight_list,
            &descendants,
        ))
    }

    #[pyfunction]
    fn plan_markdown_list_indentation(
        block: &Bound<'_, PyString>,
        tight_list: bool,
        nodes: Vec<(Bound<'_, PyString>, bool)>,
    ) -> Option<(usize, &'static str, bool, String)> {
        let nodes = nodes
            .iter()
            .map(|(tag, has_text)| Some((tag.to_str().ok()?, *has_text)))
            .collect::<Option<Vec<_>>>()?;
        markdown_list_indent_layout::plan_list_indentation(block.to_str().ok()?, tight_list, &nodes)
    }

    #[pyfunction]
    fn select_prepared_markdown_list_parent<'py>(
        block: &Bound<'py, PyString>,
        tight_list: bool,
        parent: &Bound<'py, PyAny>,
        element_type: &Bound<'py, PyAny>,
    ) -> PyResult<Option<(usize, Bound<'py, PyAny>)>> {
        let Ok(text) = block.to_str() else {
            return Ok(None);
        };
        let indentation = text.bytes().take_while(|&b| b == b' ').count() / 2;
        let mut level = usize::from(tight_list);
        let mut current = parent.clone();
        while indentation > level && current.len()? != 0 {
            let child = current.get_item(-1)?;
            if !child.get_type().is(element_type) {
                return Ok(None);
            }
            let tag = child.getattr("tag")?;
            if !tag.is_exact_instance_of::<PyString>() {
                return Ok(None);
            }
            let tag = tag.cast::<PyString>()?;
            let Ok(tag) = tag.to_str() else {
                return Ok(None);
            };
            match tag {
                "ul" | "ol" => level += 1,
                "li" => {}
                _ => break,
            }
            current = child;
        }
        Ok(Some((level, current)))
    }

    #[pyfunction]
    fn detab_markdown_list(
        block: &Bound<'_, PyString>,
        level: &Bound<'_, PyInt>,
    ) -> Option<String> {
        markdown_list_indent::loose_detab(block.to_str().ok()?, level.extract().ok()?)
    }

    #[pyfunction]
    fn starts_markdown_list(block: &Bound<'_, PyString>, ordered: bool) -> Option<bool> {
        markdown_list_blocks::starts_list(block.to_str().ok()?, ordered)
    }

    #[pyfunction]
    fn split_markdown_list_items(
        block: &Bound<'_, PyString>,
        ordered: bool,
    ) -> Option<(Vec<String>, Option<String>)> {
        markdown_list_blocks::split_items(block.to_str().ok()?, ordered)
    }

    #[pyfunction]
    fn split_markdown_blockquote(block: &Bound<'_, PyString>) -> Option<(bool, String, String)> {
        Some(
            match markdown_blockquotes::split_quote(block.to_str().ok()?) {
                Some((before, quote)) => (true, before.to_owned(), quote.to_owned()),
                None => (false, String::new(), String::new()),
            },
        )
    }

    #[pyfunction]
    fn strip_markdown_blockquote_marker(line: &Bound<'_, PyString>) -> Option<String> {
        Some(markdown_blockquotes::strip_quote_marker(line.to_str().ok()?).to_owned())
    }

    #[pyfunction]
    fn format_markdown_fenced_quote(text: &Bound<'_, PyString>) -> Option<String> {
        if !text.is_exact_instance_of::<PyString>() {
            return None;
        }
        markdown_blockquotes::format_fenced_quote(text.to_str().ok()?)
    }

    #[pyfunction]
    fn prefix_exact_fenced_quote_lines<'py>(
        text: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let text = text.cast_exact::<PyString>().ok()?;
        let bytes = python_string_bytes(text)?;
        let quoted = markdown_blockquotes::prefix_fenced_quote_lines(&bytes, isize::MAX as usize)?;
        python_string_from_bytes(text.py(), &quoted)
    }

    #[pyfunction]
    fn parse_markdown_heading(
        block: &Bound<'_, PyString>,
    ) -> Option<(Option<usize>, String, String, String)> {
        Some(
            match markdown_headings::parse_heading(block.to_str().ok()?) {
                Some(heading) => (
                    Some(heading.level),
                    heading.text.to_owned(),
                    heading.before.to_owned(),
                    heading.after.to_owned(),
                ),
                None => (None, String::new(), String::new(), String::new()),
            },
        )
    }

    #[pyfunction]
    fn parse_markdown_horizontal_rule(
        block: &Bound<'_, PyString>,
    ) -> Option<(bool, String, String)> {
        Some(
            match markdown_horizontal_rules::parse_horizontal_rule(block.to_str().ok()?) {
                Some(rule) => (true, rule.before.to_owned(), rule.after.to_owned()),
                None => (false, String::new(), String::new()),
            },
        )
    }

    #[pyfunction]
    fn split_markdown_table_row(row: &Bound<'_, PyString>, border: bool) -> Option<Vec<String>> {
        Some(markdown_tables::split_row(row.to_str().ok()?, border))
    }

    #[pyfunction]
    fn check_markdown_table(block: &Bound<'_, PyString>) -> Option<markdown_tables::TableCheck> {
        Some(markdown_tables::check_table(block.to_str().ok()?))
    }

    #[pyfunction]
    fn plan_markdown_table(
        block: &Bound<'_, PyString>,
        border: bool,
        separator: Vec<Bound<'_, PyString>>,
    ) -> Option<markdown_tables::TablePlan> {
        let separator = separator
            .iter()
            .map(|cell| cell.to_str().ok())
            .collect::<Option<Vec<_>>>()?;
        Some(markdown_tables::plan_table(
            block.to_str().ok()?,
            border,
            &separator,
        ))
    }

    #[pyfunction]
    fn plan_markdown_list(
        block: &Bound<'_, PyString>,
        ordered: bool,
        lazy: bool,
        parent_tag: &Bound<'_, PyString>,
        sibling_tag: Option<Bound<'_, PyString>>,
        previous_text: Option<Bound<'_, PyString>>,
        previous_tail: Option<Bound<'_, PyString>>,
    ) -> Option<markdown_list_layout::ListPlan> {
        markdown_list_layout::plan_list(
            block.to_str().ok()?,
            markdown_list_layout::ListContext {
                ordered,
                lazy,
                parent_tag: parent_tag.to_str().ok()?,
                sibling_tag: sibling_tag
                    .as_ref()
                    .map(|tag| tag.to_str())
                    .transpose()
                    .ok()?,
                previous_text: previous_text
                    .as_ref()
                    .map(|text| text.to_str())
                    .transpose()
                    .ok()?,
                previous_tail: previous_tail
                    .as_ref()
                    .map(|tail| tail.to_str())
                    .transpose()
                    .ok()?,
            },
        )
    }

    #[pyfunction]
    fn plan_markdown_code_block(
        block: &Bound<'_, PyString>,
        indentation: &Bound<'_, PyInt>,
        continuing: bool,
        previous_text: Option<Bound<'_, PyString>>,
    ) -> Option<(String, String)> {
        let previous_text = match previous_text.as_ref() {
            Some(text) => Some(text.to_str().ok()?),
            None => None,
        };
        Some(markdown_code_blocks::plan_code_block(
            block.to_str().ok()?,
            indentation.extract().ok()?,
            continuing,
            previous_text,
        ))
    }

    #[pyfunction]
    fn plan_markdown_empty_block(
        block: &Bound<'_, PyString>,
        continuing: bool,
        previous_text: Option<Bound<'_, PyString>>,
    ) -> Option<(Option<String>, String)> {
        let previous_text = match previous_text.as_ref() {
            Some(text) => Some(text.to_str().ok()?),
            None => None,
        };
        let (text, remainder) =
            markdown_code_blocks::plan_empty_block(block.to_str().ok()?, continuing, previous_text);
        Some((text, remainder.to_owned()))
    }

    #[pyfunction]
    fn find_markdown_inline_code(
        data: &Bound<'_, PyString>,
        position: &Bound<'_, PyInt>,
    ) -> Option<(Option<InlineCodeMatch>,)> {
        let data = data.to_str().ok()?;
        let position = position.extract::<isize>().ok()?.max(0) as usize;
        Some((
            markdown_code::find_inline_code(data, position).map(|matched| {
                (
                    matched.start,
                    matched.end,
                    matched.backslashes.map(str::to_owned),
                    matched.delimiter.map(str::to_owned),
                    matched.code.map(str::to_owned),
                    matched.rendered_text(),
                )
            }),
        ))
    }

    #[pyfunction]
    #[pyo3(signature = (channel_id, channel_name, topic_name, with_operand, message_id))]
    fn markdown_channel_link_fields(
        channel_id: &Bound<'_, PyInt>,
        channel_name: &Bound<'_, PyString>,
        topic_name: Option<Bound<'_, PyString>>,
        with_operand: Option<Bound<'_, PyInt>>,
        message_id: Option<Bound<'_, PyString>>,
    ) -> Option<ChannelLinkFields> {
        let topic_name = match topic_name.as_ref() {
            Some(topic) => Some(topic.to_str().ok()?),
            None => None,
        };
        let with_operand = match with_operand.as_ref() {
            Some(operand) => Some(operand.extract::<i64>().ok()?),
            None => None,
        };
        let message_id = match message_id.as_ref() {
            Some(id) => Some(id.to_str().ok()?),
            None => None,
        };
        let link = markdown_channel_spans::channel_link(
            channel_id.extract().ok()?,
            channel_name.to_str().ok()?,
            topic_name,
            with_operand,
            message_id,
        );
        Some((link.attributes, link.text, link.empty_topic, link.tail))
    }

    #[pyfunction]
    fn find_markdown_emphasis(
        data: &Bound<'_, PyString>,
        kind: &str,
    ) -> Option<(Option<EmphasisMatch>,)> {
        Some((
            markdown_emphasis::find_emphasis(data.to_str().ok()?, kind).map(|matched| {
                (
                    matched.before.to_owned(),
                    matched.marker,
                    matched.text.to_owned(),
                    matched.closing,
                    matched.after.to_owned(),
                )
            }),
        ))
    }

    #[pyfunction]
    fn plan_markdown_paragraph(
        block: &Bound<'_, PyString>,
        tight_list: bool,
        has_sibling: bool,
        previous_text: Option<Bound<'_, PyString>>,
    ) -> Option<(&'static str, String)> {
        let previous_text = match previous_text.as_ref() {
            Some(text) => Some(text.to_str().ok()?),
            None => None,
        };
        Some(markdown_paragraphs::plan_paragraph(
            block.to_str().ok()?,
            tight_list,
            has_sibling,
            previous_text,
        ))
    }

    #[pyfunction]
    fn normalize_markdown_whitespace<'py>(
        py: Python<'py>,
        lines: &Bound<'py, PyAny>,
        tab_length: i32,
    ) -> Option<Bound<'py, PyList>> {
        let lines = lines.cast_exact::<PyList>().ok()?;
        let strings = lines
            .iter()
            .map(|line| line.cast_into_exact::<PyString>().ok())
            .collect::<Option<Vec<_>>>()?;
        let encoded = strings
            .iter()
            .map(python_string_bytes)
            .collect::<Option<Vec<_>>>()?;
        let slices = encoded.iter().map(AsRef::as_ref).collect::<Vec<&[u8]>>();
        let joined = slices.join(&b'\n');
        let expanded = markdown_whitespace::normalize_joined_whitespace(&joined, tab_length);
        let result = markdown_whitespace::normalized_lines(&expanded)
            .map(|line| python_string_from_bytes(py, line))
            .collect::<Option<Vec<_>>>()?;
        PyList::new(py, result).ok()
    }

    #[pyfunction]
    #[pyo3(signature = (lines, default_language=None))]
    fn plan_markdown_blocks<'py>(
        py: Python<'py>,
        lines: Vec<Bound<'py, PyString>>,
        default_language: Option<Bound<'py, PyString>>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let Some(lines) = lines
            .iter()
            .map(|line| line.to_str().ok())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        let Some(default_language) = normalize_fenced_default(default_language.as_ref()) else {
            return Ok(None);
        };
        Ok(Some(PyList::new(
            py,
            markdown_blocks::plan_lines(
                &lines,
                default_language
                    .as_ref()
                    .map(|(original, lower)| (*original, lower.as_str())),
            ),
        )?))
    }

    #[pyfunction]
    fn replay_markdown_block_plan<'py>(
        processor: &Bound<'py, PyAny>,
        output: &Bound<'py, PyList>,
        lines: Vec<Bound<'py, PyAny>>,
        default_language: Option<Bound<'py, PyAny>>,
        context: &Bound<'py, PyDict>,
        list_handlers: &Bound<'py, PyTuple>,
    ) -> PyResult<bool> {
        // Decline unsupported inputs before invoking any replay callback.
        if !output.is_exact_instance_of::<PyList>() {
            return Ok(false);
        }
        let Some(lines) = lines
            .iter()
            .map(|line| line.cast_exact::<PyString>().ok()?.to_str().ok())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };
        let default_language = match default_language.as_ref() {
            Some(language) => match language.cast_exact::<PyString>() {
                Ok(language) => Some(language),
                Err(_) => return Ok(false),
            },
            None => None,
        };
        let Some(default_language) = normalize_fenced_default(default_language) else {
            return Ok(false);
        };
        let steps = markdown_blocks::plan_lines(
            &lines,
            default_language
                .as_ref()
                .map(|(original, lower)| (*original, lower.as_str())),
        );
        crate::python_highlight::apply_fenced_block_steps(
            processor,
            output,
            steps,
            context,
            list_handlers,
        )?;
        Ok(true)
    }

    #[pyfunction]
    fn possible_markdown_user_mentions(
        content: &Bound<'_, PyString>,
    ) -> Option<(HashSet<String>, bool, bool)> {
        Some(markdown_mentions::possible_user_mentions(
            content.to_str().ok()?,
        ))
    }

    #[pyfunction]
    fn scan_prepared_markdown_user_mentions<'py>(
        py: Python<'py>,
        content: &Bound<'py, PyAny>,
    ) -> PyResult<Option<(Bound<'py, pyo3::types::PySet>, bool, bool)>> {
        let Some(content) = content
            .cast_exact::<PyString>()
            .ok()
            .and_then(|text| text.to_str().ok())
        else {
            return Ok(None);
        };
        let (names, topic_wildcard, channel_wildcard) =
            markdown_mentions::ordered_possible_user_mentions(content);
        let texts = pyo3::types::PySet::empty(py)?;
        for name in names {
            texts.add(name)?;
        }
        Ok(Some((texts, topic_wildcard, channel_wildcard)))
    }

    #[pyfunction]
    fn possible_markdown_group_mentions(
        content: &Bound<'_, PyString>,
    ) -> Option<HashMap<String, &'static str>> {
        Some(markdown_mentions::possible_group_mentions(
            content.to_str().ok()?,
        ))
    }

    #[pyfunction]
    fn scan_prepared_markdown_group_mentions<'py>(
        py: Python<'py>,
        content: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Some(content) = content
            .cast_exact::<PyString>()
            .ok()
            .and_then(|text| text.to_str().ok())
        else {
            return Ok(None);
        };
        let result = PyDict::new(py);
        for (name, state) in markdown_mentions::ordered_possible_group_mentions(content) {
            result.set_item(name, state)?;
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn silence_prepared_markdown_quote_mentions<'py>(
        content: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let exact = content.cast_exact::<PyString>().ok()?;
        let (silenced, saw_match) =
            markdown_mentions::silence_quoted_mentions_with_matches(exact.to_str().ok()?);
        if saw_match {
            Some(PyString::new(content.py(), &silenced))
        } else {
            Some(exact.clone())
        }
    }

    #[pyfunction]
    fn silence_quoted_markdown_mentions(content: &Bound<'_, PyString>) -> Option<String> {
        Some(markdown_mentions::silence_quoted_mentions(
            content.to_str().ok()?,
        ))
    }

    #[pyfunction]
    fn user_markdown_mention_fields(
        name: &Bound<'_, PyString>,
        silent: bool,
        user: Option<(i32, Bound<'_, PyString>, bool)>,
    ) -> Option<MentionSpanFields> {
        let user = match user.as_ref() {
            Some((id, name, is_active)) => Some(markdown_inline_mentions::MentionUser {
                id: *id,
                full_name: name.to_str().ok()?,
                is_active: *is_active,
            }),
            None => None,
        };
        Some(mention_span_fields(
            markdown_inline_mentions::user_mention_span(name.to_str().ok()?, silent, user),
        ))
    }

    #[pyfunction]
    fn prepared_user_mention_fields(
        name: &Bound<'_, PyString>,
        silent: bool,
        stream_wildcard: bool,
        topic_wildcard: bool,
        user: Option<(i32, Bound<'_, PyString>, bool)>,
    ) -> Option<MentionSpanFields> {
        let user = match user.as_ref() {
            Some((id, name, is_active)) => Some(markdown_inline_mentions::MentionUser {
                id: *id,
                full_name: name.to_str().ok()?,
                is_active: *is_active,
            }),
            None => None,
        };
        Some(mention_span_fields(
            markdown_inline_mentions::prepared_user_mention_span(
                name.to_str().ok()?,
                silent,
                stream_wildcard,
                topic_wildcard,
                user,
            ),
        ))
    }

    #[pyfunction]
    fn group_markdown_mention_fields(
        group_id: i32,
        display_name: &Bound<'_, PyString>,
        silent: bool,
        deactivated: bool,
    ) -> Option<MentionSpanFields> {
        Some(mention_span_fields(Some(
            markdown_inline_mentions::group_mention_span(
                group_id,
                display_name.to_str().ok()?,
                silent,
                deactivated,
            ),
        )))
    }

    #[pyfunction]
    fn latest_markdown_topic_message(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        user_id: Option<i32>,
        recipient_id: i32,
        topic: &str,
        history_public_to_subscribers: bool,
    ) -> PyResult<Option<i64>> {
        if history_public_to_subscribers {
            cursor.call_method1(
                "execute",
                (
                    mention_data::PUBLIC_TOPIC_ANCHOR_SQL,
                    (realm_id, recipient_id, topic),
                ),
            )?;
        } else if let Some(user_id) = user_id {
            cursor.call_method1(
                "execute",
                (
                    mention_data::PROTECTED_TOPIC_ANCHOR_SQL,
                    (user_id, recipient_id, topic),
                ),
            )?;
        } else {
            return Ok(None);
        }
        let row: Option<(i64,)> = cursor.call_method0("fetchone")?.extract()?;
        Ok(row.map(|(id,)| id))
    }

    #[pyfunction]
    fn markdown_group_members(
        cursor: &Bound<'_, PyAny>,
        group_ids: Vec<i32>,
        realm_id: i32,
    ) -> PyResult<Vec<(i32, i32)>> {
        cursor.call_method1(
            "execute",
            (mention_data::GROUP_MEMBERS_SQL, (group_ids, realm_id)),
        )?;
        cursor.call_method0("fetchall")?.extract()
    }

    #[pyclass(frozen)]
    struct MarkdownAlertMatcher {
        matcher: markdown_alerts::AlertWordMatcher,
    }

    #[pymethods]
    impl MarkdownAlertMatcher {
        #[new]
        fn new(words_by_user: Vec<(i32, Vec<Vec<u8>>)>) -> PyResult<Self> {
            let matcher = markdown_alerts::AlertWordMatcher::new(words_by_user)
                .map_err(|error| PyValueError::new_err(error.to_string()))?;
            Ok(Self { matcher })
        }

        fn match_user_ids(&self, content: &[u8]) -> HashSet<i32> {
            self.matcher.match_user_ids(content)
        }
    }

    #[pyfunction]
    fn default_read_by_sender(client: &Bound<'_, PyString>, test_suite: bool) -> bool {
        client
            .to_str()
            .is_ok_and(|name| client_defaults::default_read_by_sender(name, test_suite))
    }

    #[pyfunction]
    fn parse_draft(value: &Bound<'_, PyString>) -> DraftParseResult<DraftInput> {
        draft_parse_result(value, draft_input::parse_draft)
    }

    #[pyfunction]
    fn parse_draft_batch(value: &Bound<'_, PyString>) -> DraftParseResult<Vec<DraftInput>> {
        draft_parse_result(value, draft_input::parse_draft_batch)
    }

    #[pyfunction]
    fn parse_prepared_django_draft<'py>(
        value: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Some(input) = value
            .cast_exact::<PyString>()
            .ok()
            .and_then(|text| text.to_str().ok())
        else {
            return Ok(None);
        };
        draft_input::parse_draft(input)
            .ok()
            .map(|draft| draft.into_model_dict(value.py(), false))
            .transpose()
    }

    #[pyfunction]
    fn parse_prepared_django_draft_batch<'py>(
        value: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Vec<Bound<'py, PyDict>>>> {
        let Some(input) = value
            .cast_exact::<PyString>()
            .ok()
            .and_then(|text| text.to_str().ok())
        else {
            return Ok(None);
        };
        draft_input::parse_draft_batch(input)
            .ok()
            .map(|drafts| {
                drafts
                    .into_iter()
                    .map(|draft| draft.into_model_dict(value.py(), false))
                    .collect()
            })
            .transpose()
    }

    #[pyfunction]
    fn build_prepared_draft_create_result<'py>(
        created: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let py = created.py();
        let ids = PyList::empty(py);
        let id = pyo3::intern!(py, "id");
        for draft in created.try_iter()? {
            ids.append(draft?.getattr(id)?)?;
        }
        let result = PyDict::new(py);
        result.set_item("ids", ids)?;
        Ok(result)
    }

    #[pyfunction]
    fn build_prepared_draft_event<'py>(
        source: &Bound<'py, PyAny>,
        multiple: bool,
        select_fields: &Bound<'py, PyAny>,
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = source.py();
        let kwargs = PyDict::new(py);
        if multiple {
            let drafts = PyList::empty(py);
            for draft in source.try_iter()? {
                drafts.append(select_fields.call1((draft?,))?)?;
            }
            kwargs.set_item("drafts", drafts)?;
        } else {
            kwargs.set_item("draft", select_fields.call1((source,))?)?;
        }
        event.call((), Some(&kwargs))
    }

    #[pyfunction]
    fn build_prepared_draft_remove_event<'py>(
        draft_id: &Bound<'py, PyAny>,
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = PyDict::new(draft_id.py());
        kwargs.set_item("draft_id", draft_id)?;
        event.call((), Some(&kwargs))
    }

    #[pyfunction]
    fn apply_prepared_draft_edit_fields(
        draft: &Bound<'_, PyAny>,
        validated: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for field in ["content", "topic", "recipient_id", "last_edit_time"] {
            draft.setattr(field, validated.getattr(field)?)?;
        }
        Ok(())
    }

    #[pyfunction]
    fn prepare_draft_create_models<'py>(
        drafts: &Bound<'py, PyAny>,
        user: &Bound<'py, PyAny>,
        validate: &Bound<'py, PyAny>,
        model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = drafts.py();
        let output = PyList::empty(py);
        for draft in drafts.try_iter()? {
            let prepared = validate.call1((draft?, user))?;
            let fields = PyDict::new(py);
            fields.set_item("user_profile", user)?;
            for key in ["recipient_id", "topic", "content", "last_edit_time"] {
                fields.set_item(key, prepared.getattr(key)?)?;
            }
            output.append(model.call((), Some(&fields))?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn draft_channel_recipient(
        cursor: &Bound<'_, PyAny>,
        stream_id: i64,
        realm_id: i32,
        user_id: i32,
        is_guest: bool,
    ) -> PyResult<Option<(Option<i32>,)>> {
        // Drafts require channel content access, even for realm administrators.
        cursor.call_method1(
            "execute",
            (
                crate::draft_recipients::CHANNEL_RECIPIENT_SQL,
                (user_id, stream_id, realm_id, is_guest),
            ),
        )?;
        cursor.call_method0("fetchone")?.extract()
    }

    #[pyfunction]
    fn prepared_bot_storage_delta(entries: &Bound<'_, PyAny>) -> PyResult<Option<i128>> {
        let Ok(entries) = entries.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let mut delta = 0i128;
        for entry in entries.iter() {
            let Ok(entry) = entry.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if entry.len() != 3 {
                return Ok(None);
            }
            let (key, value, previous) =
                (entry.get_item(0)?, entry.get_item(1)?, entry.get_item(2)?);
            let (Ok(key), Ok(value), Ok(previous)) = (
                key.cast_exact::<PyString>(),
                value.cast_exact::<PyString>(),
                previous.cast_exact::<PyInt>(),
            ) else {
                return Ok(None);
            };
            let Ok(previous) = previous.extract::<u64>() else {
                return Ok(None);
            };
            // Count Python code points directly, including any lone surrogate.
            let current = key.as_any().len()? as i128 + value.as_any().len()? as i128;
            let Some(updated) = delta.checked_add(current - i128::from(previous)) else {
                return Ok(None);
            };
            delta = updated;
        }
        Ok(Some(delta))
    }

    #[pyfunction]
    fn storage_size_difference(entries: Vec<(String, String, u64)>) -> i128 {
        bot_storage::storage_size_difference(&entries)
    }

    #[pyfunction]
    fn validate_draft_direct_recipients(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        realm_id: i32,
        email: &str,
        is_guest: bool,
        ids: Vec<i64>,
        cross_realm_bot_emails: HashSet<String>,
    ) -> PyResult<Option<(&'static str, String)>> {
        cursor.call_method1(
            "execute",
            (
                crate::draft_recipients::DIRECT_RECIPIENTS_SQL,
                (user_id, realm_id, is_guest, &ids),
            ),
        )?;
        type RecipientRow = (i32, i32, String, String, bool, bool);
        let rows: Vec<RecipientRow> = cursor.call_method0("fetchall")?.extract()?;
        let recipients: Vec<_> = rows
            .into_iter()
            .map(
                |(id, realm_id, delivery_email, email, deactivated, accessible)| DirectRecipient {
                    id,
                    realm_id,
                    delivery_email,
                    email,
                    deactivated,
                    accessible,
                },
            )
            .collect();
        Ok(validate_direct_recipients(
            user_id,
            realm_id,
            email,
            &ids,
            &cross_realm_bot_emails,
            &recipients,
        )
        .err()
        .map(|error| match error {
            DirectRecipientError::InvalidId(id) => ("invalid_id", id.to_string()),
            DirectRecipientError::Inaccessible => ("inaccessible", String::new()),
            DirectRecipientError::Deactivated(email) => ("deactivated", email.to_owned()),
            DirectRecipientError::CrossRealm => ("cross_realm", String::new()),
        }))
    }

    #[pyfunction]
    fn get_or_create_direct_message_group(
        cursor: &Bound<'_, PyAny>,
        member_ids: Vec<i32>,
        recipient_type: i16,
        default_color: &str,
    ) -> PyResult<(i64, Option<i32>)> {
        let member_hash = direct_message_group::member_hash(&member_ids);
        let group_size = i32::try_from(member_ids.len())
            .map_err(|_| PyValueError::new_err("Too many direct message group members"))?;
        let lookup = || -> PyResult<Option<(i64, Option<i32>)>> {
            cursor.call_method1(
                "execute",
                (
                    direct_message_group::FIND_GROUP_SQL,
                    (&member_hash, group_size),
                ),
            )?;
            cursor.call_method0("fetchone")?.extract()
        };
        if let Some(group) = lookup()? {
            return Ok(group);
        }

        cursor.call_method1(
            "execute",
            (
                direct_message_group::INSERT_GROUP_SQL,
                (&member_hash, group_size),
            ),
        )?;
        let inserted: Option<(i64,)> = cursor.call_method0("fetchone")?.extract()?;
        let Some((group_id,)) = inserted else {
            // PostgreSQL can observe the conflicting insert before it is
            // visible in this statement's snapshot. Read it in a new statement.
            return lookup()?
                .ok_or_else(|| PyValueError::new_err("Direct message group not found"));
        };

        cursor.call_method1(
            "execute",
            (
                direct_message_group::INITIALIZE_GROUP_SQL,
                (group_id, recipient_type, default_color, member_ids),
            ),
        )?;
        let (recipient_id,) = cursor.call_method0("fetchone")?.extract()?;
        Ok((group_id, Some(recipient_id)))
    }

    #[pyfunction]
    fn channel_permission_group_ids(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
    ) -> PyResult<HashSet<i32>> {
        cursor.call_method1(
            "execute",
            (send_permissions::RECURSIVE_GROUP_IDS_SQL, (user_id,)),
        )?;
        let rows: Vec<(i32,)> = cursor.call_method0("fetchall")?.extract()?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    #[pyfunction]
    fn restricted_channel_send_access(
        cursor: &Bound<'_, PyAny>,
        sender: (i32, Option<i32>, bool, bool),
        channel: (i64, i16, bool, i32, i32),
        cached_groups: Option<HashSet<i32>>,
    ) -> PyResult<(bool, bool, Option<HashSet<i32>>)> {
        let (sender_id, bot_owner_id, can_forge_sender, is_guest) = sender;
        let (channel_id, channel_type, public_history, subscribe_group, add_subscribers_group) =
            channel;
        let bot_owner_id = bot_owner_id.filter(|_| !can_forge_sender);
        cursor.call_method1(
            "execute",
            (
                send_permissions::CHANNEL_SEND_SUBSCRIPTIONS_SQL,
                (
                    channel_id,
                    channel_type,
                    sender_id,
                    bot_owner_id,
                    sender_id,
                    bot_owner_id,
                ),
            ),
        )?;
        let (is_subscribed, owner_is_subscribed): (bool, bool) =
            cursor.call_method0("fetchone")?.extract()?;
        if is_subscribed || can_forge_sender || owner_is_subscribed {
            return Ok((is_subscribed, true, None));
        }
        if !public_history || is_guest {
            return Ok((false, false, None));
        }

        let (groups, newly_loaded) = match cached_groups {
            Some(groups) => (groups, false),
            None => (channel_permission_group_ids(cursor, sender_id)?, true),
        };
        let allowed = groups.contains(&subscribe_group) || groups.contains(&add_subscribers_group);
        Ok((false, allowed, newly_loaded.then_some(groups)))
    }

    #[pyfunction]
    fn dm_group_has_active_member(
        cursor: &Bound<'_, PyAny>,
        group_id: i32,
        user_ids: Vec<i32>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                send_permissions::HAS_ACTIVE_MEMBER_SQL,
                (group_id, user_ids),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn dm_has_inaccessible_recipients(
        cursor: &Bound<'_, PyAny>,
        target_user_ids: Vec<i32>,
        sender_id: i32,
        dm_group_type: i16,
        stream_type: i16,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                send_permissions::HAS_INACCESSIBLE_RECIPIENTS_SQL,
                (target_user_ids, sender_id, dm_group_type, stream_type),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn refresh_attachment_realm_public(
        cursor: &Bound<'_, PyAny>,
        attachment_id: i64,
        realm_id: i32,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                attachment_access::REFRESH_REALM_PUBLIC_SQL,
                (realm_id, attachment_id),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn attachment_message_access(
        cursor: &Bound<'_, PyAny>,
        attachment_id: i64,
        user_id: i32,
        is_guest: bool,
        channel_type: i16,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                attachment_access::MESSAGE_ACCESS_SQL,
                (attachment_id, user_id, is_guest, channel_type),
            ),
        )?;
        let (allowed,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(allowed)
    }

    #[pyfunction]
    fn channel_has_active_subscribers(
        cursor: &Bound<'_, PyAny>,
        channel_id: i64,
        stream_type: i16,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                send_permissions::CHANNEL_HAS_ACTIVE_SUBSCRIBERS_SQL,
                (channel_id, stream_type),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn channel_topic_exists(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        recipient_id: i32,
        topic_name: &str,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                send_permissions::CHANNEL_TOPIC_EXISTS_SQL,
                (realm_id, recipient_id, topic_name),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn dm_conversation_exists(
        cursor: &Bound<'_, PyAny>,
        realm_id: i32,
        recipient_id: i32,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                send_permissions::CONVERSATION_EXISTS_SQL,
                (realm_id, recipient_id),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn normalize_draft_body(
        body: &str,
        max_length: usize,
    ) -> (Option<String>, Option<&'static str>) {
        match draft_text::normalize_body(body, max_length) {
            Ok(body) => (Some(body.into_owned()), None),
            Err(draft_text::BodyError::Empty) => (None, Some("empty")),
            Err(draft_text::BodyError::NullByte) => (None, Some("null_byte")),
        }
    }

    fn normalize_exact_body<'py>(
        body: &Bound<'py, PyAny>,
        limit: &Bound<'py, PyAny>,
    ) -> Option<(Option<Bound<'py, PyString>>, Option<&'static str>)> {
        let body = body.cast_exact::<PyString>().ok()?;
        let limit = limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        let bytes = python_string_bytes(body)?;
        Some(match draft_text::normalize_exact_body(&bytes, limit) {
            Ok(std::borrow::Cow::Borrowed(result)) if result.len() == bytes.len() => {
                (Some(body.clone()), None)
            }
            Ok(result) => (Some(python_string_from_bytes(body.py(), &result)?), None),
            Err(draft_text::BodyError::Empty) => (None, Some("empty")),
            Err(draft_text::BodyError::NullByte) => (None, Some("null_byte")),
        })
    }

    #[pyfunction]
    fn normalize_exact_draft_body<'py>(
        body: &Bound<'py, PyAny>,
        limit: &Bound<'py, PyAny>,
    ) -> Option<(Option<Bound<'py, PyString>>, Option<&'static str>)> {
        normalize_exact_body(body, limit)
    }

    #[pyfunction]
    fn normalize_exact_message_body<'py>(
        body: &Bound<'py, PyAny>,
        limit: &Bound<'py, PyAny>,
    ) -> Option<(Option<Bound<'py, PyString>>, Option<&'static str>)> {
        let exact = body.cast_exact::<PyString>().ok()?;
        let max_length = limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        if let (Ok(text), Ok(max_length)) = (exact.to_str(), usize::try_from(max_length)) {
            return Some(match draft_text::normalize_body(text, max_length) {
                Ok(std::borrow::Cow::Borrowed(result)) if result.len() == text.len() => {
                    (Some(exact.clone()), None)
                }
                Ok(result) => (Some(PyString::new(body.py(), &result)), None),
                Err(draft_text::BodyError::Empty) => (None, Some("empty")),
                Err(draft_text::BodyError::NullByte) => (None, Some("null_byte")),
            });
        }
        // Python permits both lone surrogates and negative slice endpoints.
        normalize_exact_body(body, limit)
    }

    #[pyfunction]
    fn normalize_message_body(
        body: &Bound<'_, PyString>,
        max_length: usize,
    ) -> Option<(Option<String>, Option<&'static str>)> {
        Some(normalize_draft_body(body.to_str().ok()?, max_length))
    }

    #[pyfunction]
    fn has_system_group_permission(role: i16, provisional_member: bool, group: &str) -> bool {
        role_permissions::has_system_group_permission(role, provisional_member, group)
    }

    #[pyfunction]
    fn channel_topic_policy_violation(
        channel_policy: i16,
        realm_policy: i16,
        empty_topic: bool,
    ) -> Option<i16> {
        message_topic::channel_topic_policy_violation(channel_policy, realm_policy, empty_topic)
    }

    #[pyfunction]
    fn normalize_exact_channel_message_topic<'py>(
        topic: &Bound<'py, PyAny>,
        fallback: &Bound<'py, PyAny>,
    ) -> Option<(Option<Bound<'py, PyString>>, Option<usize>)> {
        let topic = topic.cast_exact::<PyString>().ok()?;
        let original = topic.to_str().ok()?;
        let fallback = fallback.cast_exact::<PyString>().ok()?.to_str().ok()?;
        Some(
            match message_topic::normalize_channel_topic(original, fallback) {
                Ok(result) if result == original => (Some(topic.clone()), None),
                Ok(result) => (Some(PyString::new(topic.py(), result)), None),
                Err(position) => (None, Some(position)),
            },
        )
    }

    #[pyfunction]
    fn normalize_channel_message_topic(
        topic: &Bound<'_, PyString>,
        empty_topic_fallback: &str,
    ) -> Option<(Option<String>, Option<usize>)> {
        let topic = topic.to_str().ok()?;
        Some(
            match message_topic::normalize_channel_topic(topic, empty_topic_fallback) {
                Ok(topic) => (Some(topic.to_owned()), None),
                Err(index) => (None, Some(index)),
            },
        )
    }

    #[pyfunction]
    fn normalize_reminder_note<'py>(
        note: &'py Bound<'_, PyString>,
        max_length: usize,
    ) -> Option<(bool, &'py str)> {
        Some(
            match reminder_context::normalize_note(note.to_str().ok()?, max_length) {
                Some(note) => (true, note),
                None => (false, ""),
            },
        )
    }

    #[pyfunction]
    fn normalize_exact_reminder_note<'py>(
        note: &Bound<'py, PyAny>,
        max_length: &Bound<'py, PyAny>,
    ) -> Option<(bool, Bound<'py, PyString>)> {
        let note = note.cast_exact::<PyString>().ok()?;
        let max_length = max_length
            .cast_exact::<PyInt>()
            .ok()?
            .extract::<i64>()
            .ok()?;
        let bytes = python_string_bytes(note)?;
        match reminder_context::normalize_exact_note(&bytes, max_length) {
            Some(output) if output.len() == bytes.len() => Some((true, note.clone())),
            Some(output) => Some((true, python_string_from_bytes(note.py(), output)?)),
            None => Some((false, PyString::new(note.py(), ""))),
        }
    }

    #[pyfunction]
    fn reminder_widget_label(content_prefix: &Bound<'_, PyString>) -> Option<&'static str> {
        reminder_context::widget_label(content_prefix.to_str().ok()?)
    }

    #[pyfunction]
    fn reminder_channel_topic_link(
        channel: &Bound<'_, PyString>,
        topic: &Bound<'_, PyString>,
        url: &str,
    ) -> Option<String> {
        Some(reminder_context::channel_topic_link(
            channel.to_str().ok()?,
            topic.to_str().ok()?,
            url,
        ))
    }

    #[pyfunction]
    fn classify_prepared_desktop_client(
        name: &str,
        version: Option<&str>,
        minimum: &Bound<'_, PyAny>,
        warning: &Bound<'_, PyAny>,
    ) -> Option<(bool, bool, bool)> {
        let minimum = minimum.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let warning = warning.cast_exact::<PyString>().ok()?.to_str().ok()?;
        crate::global_compatibility::desktop_status(name, version, minimum, warning)
    }

    #[pyfunction]
    fn classify_desktop_user_agent(
        user_agent: &Bound<'_, PyAny>,
        minimum: &Bound<'_, PyAny>,
        warning: &Bound<'_, PyAny>,
    ) -> Option<(bool, bool, bool)> {
        let user_agent = user_agent.cast_exact::<PyString>().ok()?.to_str().ok()?;
        if !user_agent.is_ascii() || user_agent.bytes().any(|byte| byte.is_ascii_control()) {
            return None;
        }
        let parts = crate::user_agent::parse(user_agent)?;
        let version = parts.name("version").map(|part| part.as_str());
        if version.is_some_and(|version| version.len() > 128) {
            return None;
        }
        classify_prepared_desktop_client(&parts["name"], version, minimum, warning)
    }

    #[pyfunction]
    fn supports_pronouns_user_agent(
        user_agent: &Bound<'_, PyAny>,
        minimum_version: &str,
    ) -> Option<bool> {
        let user_agent = user_agent.cast_exact::<PyString>().ok()?.to_str().ok()?;
        if !user_agent.is_ascii() || user_agent.bytes().any(|byte| byte.is_ascii_control()) {
            return None;
        }
        let parts = crate::user_agent::parse(user_agent)?;
        if &parts["name"] != "ZulipMobile" {
            return Some(true);
        }
        let version = parts.name("version")?.as_str();
        if version.len() > 128 {
            return None;
        }
        crate::user_agent::numeric_version_lt(version, minimum_version).map(|older| !older)
    }

    #[pyfunction]
    fn rejects_mobile_user_agent(user_agent: &str) -> Option<bool> {
        // Preserve the Python parser/comparator for nonstandard inputs.
        if !user_agent.is_ascii() || user_agent.bytes().any(|byte| byte.is_ascii_control()) {
            return None;
        }
        let parts = crate::user_agent::parse(user_agent)?;
        let version = parts.name("version").map(|version| version.as_str());
        if version.is_some_and(|version| version.len() > 128) {
            return None;
        }
        crate::global_compatibility::rejects_client(user_agent, &parts["name"], version)
    }

    #[pyfunction]
    fn compare_numeric_client_versions(
        first: &Bound<'_, PyAny>,
        second: &Bound<'_, PyAny>,
    ) -> Option<bool> {
        let first = first.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let second = second.cast_exact::<PyString>().ok()?.to_str().ok()?;
        crate::user_agent::numeric_version_lt(first, second)
    }

    #[pyfunction]
    fn parse_exact_user_agent<'py>(
        py: Python<'py>,
        value: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Some(value) = value
            .cast_exact::<PyString>()
            .ok()
            .and_then(|value| value.to_str().ok())
        else {
            return Ok(None);
        };
        if value.contains(['\n', '\r']) {
            return Ok(None);
        }
        let Some(parts) = crate::user_agent::parse(value) else {
            return Ok(None);
        };
        let result = PyDict::new(py);
        result.set_item("name", &parts["name"])?;
        result.set_item("version", parts.name("version").map(|part| part.as_str()))?;
        Ok(Some(result))
    }

    #[pyfunction]
    fn exact_topic_link_has_breaking_syntax(word: &Bound<'_, PyAny>) -> Option<bool> {
        let word = word.cast_exact::<PyString>().ok()?;
        let bytes = python_string_bytes(word)?;
        Some(
            bytes
                .iter()
                .any(|b| matches!(b, b'`' | b'>' | b'*' | b'&' | b'[' | b']'))
                || bytes.windows(2).any(|w| w == b"$$"),
        )
    }

    #[pyfunction]
    fn render_prepared_topic_link_syntax<'py>(
        stream: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
        message_id: &Bound<'py, PyAny>,
        needs_fallback: &Bound<'py, PyAny>,
        fallback: &Bound<'py, PyAny>,
    ) -> PyResult<Option<(Bound<'py, PyAny>,)>> {
        // Delegate before callbacks for nonstandard values, including Python
        // subclasses, lone surrogates, and IDs outside the i64 contract.
        let Some(stream_text) = stream
            .cast_exact::<PyString>()
            .ok()
            .and_then(|text| text.to_str().ok())
        else {
            return Ok(None);
        };
        let topic_text = if topic.is_none() {
            None
        } else {
            let Some(topic_text) = topic
                .cast_exact::<PyString>()
                .ok()
                .and_then(|text| text.to_str().ok())
            else {
                return Ok(None);
            };
            Some(topic_text)
        };
        let id = if message_id.is_none() {
            None
        } else {
            if topic_text.is_none() {
                return Ok(None);
            }
            let Ok(message_id) = message_id.cast_exact::<PyInt>() else {
                return Ok(None);
            };
            let Ok(id) = message_id.extract::<i64>() else {
                return Ok(None);
            };
            Some(id)
        };

        if needs_fallback.call0()?.is_truthy()? {
            // A callback can return None, a subclass, or even a sentinel:
            // wrapping it prevents the caller from attempting the route again.
            return Ok(Some((fallback.call0()?,)));
        }
        let markdown = match (topic_text, id) {
            (Some(topic), Some(id)) => format!("#**{stream_text}>{topic}@{id}**"),
            (Some(topic), None) => format!("#**{stream_text}>{topic}**"),
            (None, None) => format!("#**{stream_text}**"),
            (None, Some(_)) => unreachable!(),
        };
        Ok(Some((PyString::new(stream.py(), &markdown).into_any(),)))
    }

    #[pyfunction]
    fn render_prepared_topic_link_label<'py>(
        stream: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
        message: &Bound<'py, PyAny>,
        escape: &Bound<'py, PyAny>,
        empty_topic_name: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = stream.py();
        let mut label =
            PyString::new(py, "#{0}").call_method1("format", (escape.call1((stream,))?,))?;
        if !topic.is_none() {
            let shown = if topic.eq("")? {
                empty_topic_name.call0()?
            } else {
                topic.clone()
            };
            label = PyString::new(py, "{0} > {1}")
                .call_method1("format", (label, escape.call1((shown,))?))?;
        }
        if !message.is_none() {
            label = PyString::new(py, "{0} @ 💬").call_method1("format", (label,))?;
        }
        Ok(label)
    }

    #[pyfunction]
    fn render_prepared_topic_markdown_fallback<'py>(
        values: &Bound<'py, PyTuple>,
        encode_channel: &Bound<'py, PyAny>,
        encode_hash: &Bound<'py, PyAny>,
        display_label: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = values.py();
        let (id, stream, topic, message, with) = (
            values.get_item(0)?,
            values.get_item(1)?,
            values.get_item(2)?,
            values.get_item(3)?,
            values.get_item(4)?,
        );
        let mut link = PyString::new(py, "#narrow/channel/{0}")
            .call_method1("format", (encode_channel.call1((id, &stream))?,))?;
        if !topic.is_none() {
            link = PyString::new(py, "{0}/topic/{1}")
                .call_method1("format", (link, encode_hash.call1((&topic,))?))?;
        }
        if !with.is_none() {
            link = PyString::new(py, "{0}/with/{1}").call_method1("format", (link, with))?;
        }
        if !message.is_none() {
            link = PyString::new(py, "{0}/near/{1}").call_method1("format", (link, &message))?;
        }
        let label = display_label.call1((stream, topic, message))?;
        PyString::new(py, "[{0}]({1})").call_method1("format", (label, link))
    }

    #[pyfunction]
    fn escape_exact_topic_link_label<'py>(
        py: Python<'py>,
        label: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let label = label.cast_exact::<PyString>().ok()?;
        let text = python_string_bytes(label)?;
        let mut escaped = Vec::with_capacity(text.len());
        reminder_context::append_topic_link_label(&mut escaped, &text);
        if escaped.as_slice() == text.as_ref() {
            return Some(label.clone());
        }
        python_string_from_bytes(py, &escaped)
    }

    #[pyfunction]
    fn render_exact_reminder_topic_caption<'py>(
        channel: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
        url: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let channel = channel.cast_exact::<PyString>().ok()?;
        let topic = topic.cast_exact::<PyString>().ok()?;
        let url = url.cast_exact::<PyString>().ok()?;
        let link = reminder_context::channel_topic_link_bytes(
            &python_string_bytes(channel)?,
            &python_string_bytes(topic)?,
            &python_string_bytes(url)?,
        );
        python_string_from_bytes(channel.py(), &link)
    }

    #[pyfunction]
    fn reminder_direct_recipient_mentions(
        sender_id: i32,
        recipients: Vec<(i32, Bound<'_, PyString>)>,
    ) -> Option<Vec<String>> {
        let recipients = recipients
            .iter()
            .map(|(id, name)| Some((*id, name.to_str().ok()?)))
            .collect::<Option<Vec<_>>>()?;
        Some(reminder_context::direct_recipient_mentions(
            sender_id, recipients,
        ))
    }

    #[pyfunction]
    fn exact_reminder_recipient_labels<'py>(
        sender: &Bound<'py, PyAny>,
        recipients: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyList>> {
        let signed =
            |value: &Bound<'py, PyAny>| value.cast_exact::<PyInt>().ok()?.extract::<i64>().ok();
        let sender = signed(sender)?;
        let recipients = recipients.cast_exact::<PyList>().ok()?;
        let mut labels = Vec::with_capacity(recipients.len());
        for recipient in recipients.iter() {
            let row = recipient.cast_exact::<PyDict>().ok()?;
            if row
                .iter()
                .any(|(key, _)| !key.is_exact_instance_of::<PyString>())
            {
                return None;
            }
            let id = signed(&row.get_item("id").ok()??)?;
            if id == sender {
                continue;
            }
            let name = row.get_item("full_name").ok()??;
            let name = python_string_bytes(name.cast_exact::<PyString>().ok()?)?;
            let mut label = b"@_**".to_vec();
            label.extend_from_slice(&name);
            label.push(b'|');
            label.extend_from_slice(id.to_string().as_bytes());
            label.extend_from_slice(b"**");
            labels.push(label);
        }
        // UTF-8 and surrogate-pass preserve code point order.
        labels.sort_unstable();
        let py = recipients.py();
        let output = labels
            .iter()
            .map(|label| python_string_from_bytes(py, label))
            .collect::<Option<Vec<_>>>()?;
        PyList::new(py, output).ok()
    }

    #[pyfunction]
    fn append_reminder_quote(
        prefix: &Bound<'_, PyString>,
        message: &Bound<'_, PyString>,
        max_length: usize,
    ) -> Option<String> {
        reminder_quote::append_quote(prefix.to_str().ok()?, message.to_str().ok()?, max_length)
    }

    #[pyfunction]
    fn measure_prepared_compose_quote<'py>(
        reply: &Bound<'py, PyAny>,
        quote: &Bound<'py, PyAny>,
        context: &Bound<'py, PyAny>,
        fence: &Bound<'py, PyAny>,
        quote_template: &Bound<'py, PyAny>,
        compose_template: &Bound<'py, PyAny>,
        measurements: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = reply.py();
        let measures = PyDict::new(py);
        measures.set_item("reply_content_length", reply.len()?)?;
        measures.set_item("quote_content_length", quote.len()?)?;
        let compose = compose_template.getattr("format")?;
        let quote_args = PyDict::new(py);
        quote_args.set_item("fence", fence)?;
        quote_args.set_item("content", "")?;
        let body = quote_template.call_method("format", (), Some(&quote_args))?;
        let compose_args = PyDict::new(py);
        compose_args.set_item("quote_context", context)?;
        compose_args.set_item("quote_body", body)?;
        compose_args.set_item("reply_content", "")?;
        let measured = compose.call((), Some(&compose_args))?.len()?;
        measures.set_item("template_syntax_length", measured)?;
        measurements.call((), Some(&measures))
    }

    #[pyfunction]
    fn format_prepared_compose_quote<'py>(
        inputs: &Bound<'py, PyTuple>,
        limits: &Bound<'py, PyAny>,
        quote_template: &Bound<'py, PyAny>,
        compose_template: &Bound<'py, PyAny>,
        truncate_quote: &Bound<'py, PyAny>,
        truncate_reply: &Bound<'py, PyAny>,
        truncation: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = inputs.py();
        let compose = compose_template.getattr("format")?;
        let compose_args = PyDict::new(py);
        compose_args.set_item("quote_context", inputs.get_item(2)?)?;
        let fill_quote = quote_template.getattr("format")?;
        let quote_args = PyDict::new(py);
        quote_args.set_item("fence", inputs.get_item(3)?)?;
        let quote =
            truncate_quote.call1((inputs.get_item(1)?, limits.getattr("quoted_content")?))?;
        quote_args.set_item("content", quote)?;
        compose_args.set_item("quote_body", fill_quote.call((), Some(&quote_args))?)?;
        let reply = truncate_reply.call1((
            inputs.get_item(0)?,
            limits.getattr("reply_content")?,
            truncation,
        ))?;
        compose_args.set_item("reply_content", reply)?;
        compose.call((), Some(&compose_args))
    }

    #[pyfunction]
    fn append_exact_reminder_quote<'py>(
        prefix: &Bound<'py, PyAny>,
        message: &Bound<'py, PyAny>,
        limit: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let prefix = prefix.cast_exact::<PyString>().ok()?;
        let message = message.cast_exact::<PyString>().ok()?;
        let limit = limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        let content = reminder_quote::append_exact_quote(
            &python_string_bytes(prefix)?,
            &python_string_bytes(message)?,
            limit,
        )?;
        python_string_from_bytes(prefix.py(), &content)
    }

    #[pyfunction]
    fn format_prepared_reminder_lead<'py>(
        note: &Bound<'py, PyAny>,
        plain_translation: &Bound<'py, PyAny>,
        note_translation: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        if note.is_truthy()? {
            let template = note_translation.call0()?;
            let values = PyDict::new(note.py());
            values.set_item("note", note)?;
            template.call_method("format", (), Some(&values))
        } else {
            plain_translation.call0()
        }
    }

    #[pyfunction]
    fn prepare_reminder_channel_context<'py>(
        sender: &Bound<'py, PyAny>,
        url: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let context = PyDict::new(sender.py());
        context.set_item("user_silent_mention", sender)?;
        context.set_item("conversation_url", url)?;
        context.set_item("topic_pretty_link", topic)?;
        Ok(context)
    }

    #[pyfunction]
    fn prepare_reminder_direct_context<'py>(
        sender: &Bound<'py, PyAny>,
        url: &Bound<'py, PyAny>,
        mentions: &Bound<'py, PyAny>,
        render_mentions: &Bound<'py, PyAny>,
    ) -> PyResult<(&'static str, Bound<'py, PyDict>)> {
        let context = PyDict::new(sender.py());
        if !mentions.is_truthy()? {
            context.set_item("conversation_url", url)?;
            return Ok(("note to self", context));
        }
        context.set_item("user_silent_mention", sender)?;
        context.set_item("conversation_url", url)?;
        context.set_item(
            "list_of_recipient_mentions",
            render_mentions.call1((mentions,))?,
        )?;
        Ok(("private", context))
    }

    #[pyfunction]
    fn format_prepared_reminder_caption<'py>(
        prepared_formats: &Bound<'py, PyAny>,
        recipient_type: &Bound<'py, PyAny>,
        context: &Bound<'py, PyAny>,
        widget: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let variant = if widget.is_none() {
            "text"
        } else {
            let values = PyDict::new(widget.py());
            values.set_item("widget", widget)?;
            context.call_method("update", (), Some(&values))?;
            "widget"
        };
        prepared_formats
            .get_item(recipient_type)?
            .get_item(variant)?
            .call_method1("format_map", (context,))
    }

    #[pyfunction]
    fn render_prepared_reminder_widget_or_quote<'py>(
        heading: &Bound<'py, PyAny>,
        caption: &Bound<'py, PyAny>,
        widget: &Bound<'py, PyAny>,
        exact_quote: bool,
        quote_fields: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyString>>> {
        let quote = if widget.is_none() {
            if !exact_quote {
                return Ok(None);
            }
            quote_fields.call0()?
        } else {
            heading.py().None().into_bound(heading.py())
        };
        Ok(format_prepared_reminder_body(heading, caption, &quote))
    }

    #[pyfunction]
    fn format_prepared_reminder_body<'py>(
        heading: &Bound<'py, PyAny>,
        caption: &Bound<'py, PyAny>,
        quote: &Bound<'py, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        let heading = heading.cast_exact::<PyString>().ok()?;
        let caption = caption.cast_exact::<PyString>().ok()?;
        let mut body = python_string_bytes(heading)?.into_owned();
        body.extend_from_slice(&python_string_bytes(caption)?);
        if quote.is_none() {
            return python_string_from_bytes(heading.py(), &body);
        }

        let quote = quote.cast_exact::<PyTuple>().ok()?;
        if quote.len() != 2 {
            return None;
        }
        let message = quote.get_item(0).ok()?.cast_into_exact::<PyString>().ok()?;
        let limit = quote
            .get_item(1)
            .ok()?
            .cast_into_exact::<PyInt>()
            .ok()?
            .extract::<i64>()
            .ok()?;
        body.push(b'\n');
        let output =
            reminder_quote::append_exact_quote(&body, &python_string_bytes(&message)?, limit)?;
        python_string_from_bytes(heading.py(), &output)
    }

    #[pyfunction]
    fn normalize_draft_topic(topic: &str, max_length: usize) -> Option<String> {
        draft_text::normalize_topic(topic, max_length).map(std::borrow::Cow::into_owned)
    }

    #[pyfunction]
    fn normalize_exact_draft_topic<'py>(
        topic: &Bound<'py, PyAny>,
        limit: &Bound<'py, PyAny>,
    ) -> Option<(bool, Bound<'py, PyString>)> {
        let topic = topic.cast_exact::<PyString>().ok()?;
        let limit = i128::from(limit.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?);
        let text = python_string_bytes(topic)?;
        let lead = |byte: u8| byte & 0xc0 != 0x80;
        let length = text.iter().filter(|&&byte| lead(byte)).count() as i128;
        let suffix = b"...";
        let truncated = length > limit;
        let kept = if truncated {
            let stop = limit - suffix.len() as i128;
            let end = (if stop < 0 { length + stop } else { stop }).clamp(0, length) as usize;
            let byte = text
                .iter()
                .enumerate()
                .filter(|(_, byte)| lead(**byte))
                .nth(end)
                .map_or(text.len(), |(index, _)| index);
            &text[..byte]
        } else {
            &text
        };
        if kept.contains(&0) {
            return Some((false, PyString::new(topic.py(), "")));
        }
        if !truncated {
            return Some((true, topic.clone()));
        }
        let mut result = kept.to_vec();
        result.extend_from_slice(suffix);
        Some((true, python_string_from_bytes(topic.py(), &result)?))
    }

    #[pyfunction]
    fn normalize_draft_timestamp(timestamp: f64) -> (Option<i64>, bool) {
        match draft_timestamp::unix_microseconds(timestamp) {
            Ok(micros) => (Some(micros), false),
            Err(draft_timestamp::TimestampError::Negative) => (None, true),
            Err(draft_timestamp::TimestampError::OutOfRange) => (None, false),
        }
    }

    #[pyfunction]
    fn serialize_prepared_draft_list_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let output = PyList::empty(py);
        let kwargs = PyDict::new(py);
        kwargs.set_item("rust_display_for_get", true)?;
        for row in rows.try_iter()? {
            output.append(row?.call_method("to_dict", (), Some(&kwargs))?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn build_prepared_draft_list_envelope<'py>(
        rows: &Bound<'py, PyAny>,
        count: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let envelope = PyDict::new(rows.py());
        envelope.set_item("count", count.call0()?)?;
        envelope.set_item("drafts", rows)?;
        Ok(envelope)
    }

    #[pyfunction(signature = (id, owner_id, channel_id, dm_members, topic, content, timestamp))]
    fn serialize_draft(
        id: i64,
        owner_id: i32,
        channel_id: Option<i32>,
        dm_members: Option<Vec<i32>>,
        topic: String,
        content: String,
        timestamp: i64,
    ) -> DraftFields {
        let recipients = match (channel_id, dm_members) {
            (Some(id), _) => Recipients::Channel(id),
            (None, Some(members)) => Recipients::Direct(members),
            (None, None) => Recipients::Unset,
        };
        DraftFields::new(id, owner_id, recipients, topic, content, timestamp)
    }

    #[pyfunction]
    fn insert_drafts(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        recipients: &Bound<'_, PyList>,
        topics: &Bound<'_, PyList>,
        contents: &Bound<'_, PyList>,
        edit_times: &Bound<'_, PyList>,
    ) -> PyResult<Vec<(i64,)>> {
        // Keep each ID paired with its input position regardless of RETURNING order.
        cursor.call_method1(
            "execute",
            (
                crate::draft_fields::INSERT_DRAFTS_SQL,
                (recipients, topics, contents, edit_times, user_id),
            ),
        )?;
        cursor.call_method0("fetchall")?.extract()
    }

    #[pyfunction]
    fn parse_scheduled_job_argument<'py>(
        py: Python<'py>,
        value: &Bound<'py, PyString>,
        kind: &str,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let kind = match kind {
            "integer" => ArgumentKind::Integer,
            "recipients" => ArgumentKind::Recipients,
            "boolean" => ArgumentKind::Boolean,
            _ => return Err(PyValueError::new_err("Unknown scheduled job argument kind")),
        };
        let Some(argument) = value
            .to_str()
            .ok()
            .and_then(|value| scheduled_input::parse(value, kind))
        else {
            return Ok(None);
        };
        let value = match argument {
            ScheduledArgument::Integer(value) => value.into_bound_py_any(py)?,
            ScheduledArgument::Recipients(value) => value.into_bound_py_any(py)?,
            ScheduledArgument::Boolean(value) => value.into_bound_py_any(py)?,
        };
        Ok(Some(value))
    }

    #[pyfunction]
    fn scheduled_delivery_time_is_future(timestamp: &Bound<'_, PyAny>, now: i64) -> Option<bool> {
        scheduled_validation::delivery_time_is_future(timestamp.extract::<i64>().ok()?, now)
    }

    #[pyfunction]
    fn classify_prepared_scheduled_patch(
        message_type: &Bound<'_, PyAny>,
        has_recipient: bool,
        has_topic: bool,
        has_content: bool,
        has_delivery_time: bool,
    ) -> Option<(Option<&'static str>, Option<&'static str>)> {
        use scheduled_validation::PatchHeaderError;

        let kind = if message_type.is_none() {
            None
        } else {
            Some(message_type.cast_exact::<PyString>().ok()?.to_str().ok()?)
        };
        Some(
            match scheduled_validation::classify_patch_header(
                kind,
                has_recipient,
                has_topic,
                has_content,
                has_delivery_time,
            )? {
                Ok(Some(RecipientKind::Channel)) => (Some("stream"), None),
                Ok(Some(RecipientKind::Direct)) => (Some("private"), None),
                Ok(None) => (None, None),
                Err(PatchHeaderError::NothingToChange) => (None, Some("nothing_to_change")),
                Err(PatchHeaderError::RecipientRequired) => (None, Some("recipient_required")),
                Err(PatchHeaderError::TopicRequired) => (None, Some("topic_required")),
            },
        )
    }

    #[pyfunction]
    fn classify_scheduled_message_recipient(
        message_type: &str,
        list_length: Option<usize>,
    ) -> (Option<&'static str>, Option<&'static str>) {
        match scheduled_validation::classify_recipient(message_type, list_length) {
            Ok(RecipientKind::Channel) => (Some("stream"), None),
            Ok(RecipientKind::Direct) => (Some("private"), None),
            Err(RecipientError::ChannelList) => (None, Some("channel_list")),
            Err(RecipientError::DirectInteger) => (None, Some("direct_integer")),
            Err(RecipientError::EmptyDirectList) => (None, Some("empty_direct_list")),
            Err(RecipientError::InvalidType) => (None, Some("invalid_type")),
        }
    }

    #[pyfunction]
    fn render_prepared_saved_snippet_get_rows<'py>(
        queryset: &Bound<'py, PyAny>,
        model: &Bound<'py, PyAny>,
        render: &Bound<'py, PyAny>,
        as_int: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        render_prepared_required_get_rows(
            queryset,
            model,
            render,
            &["id", "title", "content", "date_created"],
            |snippet| {
                PyTuple::new(
                    snippet.py(),
                    [
                        snippet.getattr("id")?,
                        snippet.getattr("title")?,
                        snippet.getattr("content")?,
                        as_int.call1((snippet
                            .getattr("date_created")?
                            .call_method0("timestamp")?,))?,
                    ],
                )
            },
            |snippet| snippet.call_method0("to_api_dict"),
        )
    }

    #[pyfunction]
    fn build_prepared_saved_snippet_create_result<'py>(
        id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(id, "saved_snippet_id")
    }

    #[pyfunction]
    fn build_prepared_alert_words_payload<'py>(
        words: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(words, "alert_words")
    }

    #[pyfunction]
    fn build_prepared_alert_words_event<'py>(
        words: &Bound<'py, PyAny>,
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let copy = words.py().get_type::<PyList>().call1((words,))?;
        event.call((), Some(&build_prepared_alert_words_payload(&copy)?))
    }

    #[pyfunction]
    fn build_prepared_navigation_audit<'py>(
        py: Python<'py>,
        fragment: &Bound<'py, PyString>,
        change: Option<&Bound<'py, PyTuple>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let result = PyDict::new(py);
        result.set_item("fragment", fragment)?;
        if let Some(change) = change {
            result.set_item(change.get_item(0)?, change.get_item(1)?)?;
            result.set_item(change.get_item(2)?, change.get_item(3)?)?;
            result.set_item("property", change.get_item(4)?)?;
        }
        Ok(result)
    }

    #[pyfunction]
    fn build_prepared_navigation_event<'py>(
        fragment: &Bound<'py, PyAny>,
        fields: &Bound<'py, PyAny>,
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = PyDict::new(fragment.py());
        if fragment.is_none() {
            kwargs.set_item("navigation_view", fields)?;
        } else {
            kwargs.set_item("fragment", fragment)?;
            if !fields.is_none() {
                kwargs.set_item("data", fields)?;
            }
        }
        event.call((), Some(&kwargs))
    }

    #[pyfunction]
    fn build_prepared_saved_snippet_audit<'py>(
        snippet_id: &Bound<'py, PyInt>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let data = PyDict::new(snippet_id.py());
        data.set_item("saved_snippet_id", snippet_id)?;
        Ok(data)
    }

    #[pyfunction]
    fn build_prepared_saved_snippet_event<'py>(
        value: &Bound<'py, PyAny>,
        removal: bool,
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = PyDict::new(value.py());
        let field = if removal {
            "saved_snippet_id"
        } else {
            "saved_snippet"
        };
        kwargs.set_item(field, value)?;
        event.call((), Some(&kwargs))
    }

    #[pyfunction]
    fn render_prepared_saved_snippet_get_envelope<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "saved_snippets")
    }

    #[pyfunction]
    fn render_prepared_navigation_get_rows<'py>(
        queryset: &Bound<'py, PyAny>,
        model: &Bound<'py, PyAny>,
        render: &Bound<'py, PyAny>,
        fallback_model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        render_prepared_required_get_rows(
            queryset,
            model,
            render,
            &["fragment", "is_pinned", "name"],
            |view| {
                PyTuple::new(
                    view.py(),
                    [
                        view.getattr("fragment")?,
                        view.getattr("is_pinned")?,
                        view.getattr("name")?,
                    ],
                )
            },
            |view| fallback_model.call1((view,)),
        )
    }

    #[pyfunction]
    fn render_prepared_navigation_get_envelope<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "navigation_views")
    }

    #[pyfunction]
    fn apply_prepared_unread_stream_arrival<'py>(
        state: &Bound<'py, PyAny>,
        id: &Bound<'py, PyAny>,
        stream_id: &Bound<'py, PyAny>,
        prepared_row: &Bound<'py, PyAny>,
        lookup_policy: &Bound<'py, PyAny>,
        muted: &Bound<'py, PyAny>,
        unmuted_values: &Bound<'py, PyAny>,
    ) -> PyResult<()> {
        state.get_item("stream_dict")?.set_item(id, prepared_row)?;
        let stream_muted = state.get_item("muted_stream_ids")?.contains(stream_id)?;
        let policy = lookup_policy.call0()?;
        if (!stream_muted && policy.ne(muted)?)
            || (stream_muted && unmuted_values.contains(&policy)?)
        {
            state
                .get_item("unmuted_stream_msgs")?
                .call_method1("add", (id,))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn format_prepared_channel_notice_text<'py>(
        py: Python<'py>,
        channels: &Bound<'py, PyAny>,
        single: &Bound<'py, PyAny>,
        multiple: &Bound<'py, PyAny>,
        user_mention: &Bound<'py, PyAny>,
        user: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};
        use pyo3::types::PySet;

        let Ok(channels) = channels.cast_exact::<PySet>() else {
            return Ok(None);
        };
        if !single.is_exact_instance_of::<PyString>()
            || !multiple.is_exact_instance_of::<PyString>()
        {
            return Ok(None);
        }
        let mut names = Vec::with_capacity(channels.len());
        for name in channels.iter() {
            let Ok(name) = name.cast_exact::<PyString>() else {
                return Ok(None);
            };
            let Some(bytes) = python_string_bytes(name) else {
                return Ok(None);
            };
            names.push(bytes.into_owned());
        }
        names.sort_unstable();

        let (template, channel, suffix) = if let [only] = names.as_slice() {
            let mut text = b"#**".to_vec();
            text.extend_from_slice(only);
            text.extend_from_slice(b"**");
            let Some(channel) = python_string_from_bytes(py, &text) else {
                return Ok(None);
            };
            (single, Some(channel), None)
        } else {
            let mut list = b"\n\n".to_vec();
            for name in names {
                list.extend_from_slice(b"* #**");
                list.extend_from_slice(&name);
                list.extend_from_slice(b"**\n");
            }
            let Some(list) = python_string_from_bytes(py, &list) else {
                return Ok(None);
            };
            (multiple, None, Some(list))
        };

        let args = PyDict::new(py);
        args.set_item("user_full_name", user_mention.call1((user,))?)?;
        if let Some(channel) = channel {
            args.set_item("channel_name", channel)?;
        }
        let formatted = template.call_method("format", (), Some(&args))?;
        if let Some(suffix) = suffix {
            return Ok(Some(formatted.call_method1("__add__", (suffix,))?));
        }
        Ok(Some(formatted))
    }

    #[pyfunction]
    fn format_prepared_channel_announcement<'py>(
        py: Python<'py>,
        template: &Bound<'py, PyAny>,
        channels: &Bound<'py, PyAny>,
        mention: &Bound<'py, PyAny>,
        actor: &Bound<'py, PyAny>,
        link: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Ok(channels) = channels.cast_exact::<PyList>() else {
            return Ok(None);
        };
        if !template.is_exact_instance_of::<PyString>() {
            return Ok(None);
        }
        let actor_name = mention.call1((actor,))?;
        let links = PyList::empty(py);
        for channel in channels.as_any().try_iter()? {
            links.append(link.call1((channel?,))?)?;
        }
        let links = PyString::new(py, ", ").call_method1("join", (links,))?;
        let kwargs = PyDict::new(py);
        kwargs.set_item("user_name", actor_name)?;
        kwargs.set_item("new_channels", links)?;
        Ok(Some(template.call_method("format", (), Some(&kwargs))?))
    }

    #[pyfunction]
    fn format_prepared_channel_intro_text<'py>(
        py: Python<'py>,
        template: &Bound<'py, PyAny>,
        description: &Bound<'py, PyAny>,
        mention: &Bound<'py, PyAny>,
        actor: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

        if !template.is_exact_instance_of::<PyString>() {
            return Ok(None);
        }
        let Ok(description) = description.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Some(bytes) = python_string_bytes(description) else {
            return Ok(None);
        };
        let mut suffix = b"\n```` quote\n".to_vec();
        suffix.extend_from_slice(&bytes);
        suffix.extend_from_slice(b"\n````");
        let Some(suffix) = python_string_from_bytes(py, &suffix) else {
            return Ok(None);
        };

        let kwargs = PyDict::new(py);
        kwargs.set_item("user_name", mention.call1((actor,))?)?;
        let header = template.call_method("format", (), Some(&kwargs))?;
        Ok(Some(header.call_method1("__add__", (suffix,))?))
    }

    #[pyfunction]
    fn assemble_prepared_invitation_list<'py>(
        py: Python<'py>,
        invitations: &Bound<'py, PyAny>,
        single_type: &Bound<'py, PyAny>,
        multi_type: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        use pyo3::types::PyBool;

        let Ok(invitations) = invitations.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let result = PyList::empty(py);
        for invite in invitations.iter() {
            let fields: &[&str] = if invite.get_type().is(single_type) {
                &[
                    "email",
                    "invited_by_user_id",
                    "invited",
                    "expiry_date",
                    "id",
                    "invited_as",
                    "is_multiuse",
                    "notify_referrer_on_join",
                ]
            } else if invite.get_type().is(multi_type) {
                &[
                    "invited_by_user_id",
                    "invited",
                    "expiry_date",
                    "id",
                    "link_url",
                    "invited_as",
                    "is_multiuse",
                ]
            } else {
                return Ok(None);
            };
            let row = PyDict::new(py);
            for &field in fields {
                let value = invite.getattr(field)?;
                let supported = match field {
                    "email" | "link_url" => value.is_exact_instance_of::<PyString>(),
                    "is_multiuse" | "notify_referrer_on_join" => {
                        value.is_exact_instance_of::<PyBool>()
                    }
                    "expiry_date" => value.is_none() || value.is_exact_instance_of::<PyInt>(),
                    _ => value.is_exact_instance_of::<PyInt>(),
                };
                if !supported {
                    return Ok(None);
                }
                row.set_item(field, value)?;
            }
            result.append(row)?;
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn collect_prepared_open_graph_metadata<'py>(
        tags: &Bound<'py, PyAny>,
        constructor: &Bound<'py, PyAny>,
        image_is_parseable: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let result = constructor.call0()?;
        for tag in tags.try_iter()? {
            let tag = tag?;
            if !tag.call_method1("has_attr", ("property",))?.is_truthy()?
                || !tag.call_method1("has_attr", ("content",))?.is_truthy()?
            {
                continue;
            }

            if tag.get_item("property")?.eq("og:title")? {
                result.setattr("title", tag.get_item("content")?)?;
            } else if tag.get_item("property")?.eq("og:description")? {
                result.setattr("description", tag.get_item("content")?)?;
            } else if tag.get_item("property")?.eq("og:image")?
                && image_is_parseable
                    .call1((tag.get_item("content")?,))?
                    .is_truthy()?
            {
                result.setattr("image", tag.get_item("content")?)?;
            }
        }
        Ok(result)
    }

    #[pyfunction]
    fn collect_prepared_generic_link_text<'py>(
        py: Python<'py>,
        soup: &Bound<'py, PyAny>,
        tag_type: &Bound<'py, PyAny>,
    ) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyAny>)> {
        let mut title = py.None().into_bound(py);
        for name in ["title", "h1"] {
            if soup.getattr(name)?.is_truthy()? && soup.getattr(name)?.getattr("text")?.ne("")? {
                title = soup.getattr(name)?.getattr("text")?;
                break;
            }
        }

        let attrs = PyDict::new(py);
        attrs.set_item("name", "description")?;
        let kwargs = PyDict::new(py);
        kwargs.set_item("attrs", attrs)?;
        let description = soup.call_method("find", ("meta",), Some(&kwargs))?;
        if description.is_instance(tag_type)?
            && description.call_method1("get", ("content", ""))?.ne("")?
        {
            let content = description.get_item("content")?;
            if !content.is_instance_of::<PyString>() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            return Ok((title, description.get_item("content")?));
        }

        let first_h1 = soup.call_method1("find", ("h1",))?;
        if first_h1.is_truthy()? {
            let first_p = first_h1.call_method1("find_next", ("p",))?;
            if first_p.is_truthy()? && first_p.getattr("text")?.ne("")? {
                return Ok((title, first_p.getattr("text")?));
            }
        }
        let first_p = soup.call_method1("find", ("p",))?;
        let description = if first_p.is_truthy()? && first_p.getattr("text")?.ne("")? {
            first_p.getattr("text")?
        } else {
            py.None().into_bound(py)
        };
        Ok((title, description))
    }

    #[pyfunction]
    fn project_prepared_summary_messages<'py>(
        py: Python<'py>,
        messages: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let Ok(messages) = messages.cast_exact::<PyList>() else {
            return Ok(None);
        };
        if messages
            .iter()
            .any(|message| !message.is_exact_instance_of::<PyDict>())
        {
            return Ok(None);
        }
        let output = PyList::empty(py);
        let name = pyo3::intern!(py, "sender_full_name");
        let content = pyo3::intern!(py, "content");
        let sender = pyo3::intern!(py, "sender");
        for message in messages.iter() {
            let row = PyDict::new(py);
            row.set_item(sender, message.get_item(name)?)?;
            row.set_item(content, message.get_item(content)?)?;
            output.append(row)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn project_prepared_summary_receipts<'py>(
        py: Python<'py>,
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<(Bound<'py, PyList>, Bound<'py, PyDict>)>> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let ids = PyList::empty(py);
        let flags = PyDict::new(py);
        for row in rows.iter() {
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.is_empty() {
                return Ok(None);
            }
            let id = row.get_item(0)?;
            if !id.is_exact_instance_of::<PyInt>() {
                return Ok(None);
            }
            ids.append(&id)?;
            flags.set_item(id, PyList::empty(py))?;
        }
        Ok(Some((ids, flags)))
    }

    #[pyfunction]
    fn apply_prepared_message_display_fields<'py>(
        message: &Bound<'py, PyDict>,
        flags: &Bound<'py, PyList>,
        search_fields: &Bound<'py, PyDict>,
        message_id: &Bound<'py, PyAny>,
    ) -> PyResult<()> {
        if flags.as_any().contains("stream_wildcard_mentioned")?
            || flags.as_any().contains("topic_wildcard_mentioned")?
        {
            flags.append("wildcard_mentioned")?;
        }
        message.set_item("flags", flags)?;
        if search_fields.contains(message_id)? {
            let fields = search_fields.as_any().get_item(message_id)?;
            message.call_method1("update", (fields,))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn apply_prepared_unread_mention_flags<'py>(
        state: &Bound<'py, PyAny>,
        id: &Bound<'py, PyAny>,
        flags: &Bound<'py, PyAny>,
    ) -> PyResult<()> {
        if flags.contains("mentioned")? {
            state.get_item("mentions")?.call_method1("add", (id,))?;
        }
        if (flags.contains("stream_wildcard_mentioned")?
            || flags.contains("topic_wildcard_mentioned")?)
            && state.get_item("unmuted_stream_msgs")?.contains(id)?
        {
            state.get_item("mentions")?.call_method1("add", (id,))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn record_prepared_private_unread_arrival<'py>(
        state: &Bound<'py, PyAny>,
        id: &Bound<'py, PyAny>,
        prepared_recipient: &Bound<'py, PyAny>,
        is_group: bool,
    ) -> PyResult<()> {
        let (bucket, field) = if is_group {
            ("huddle_dict", "user_ids_string")
        } else {
            ("pm_dict", "other_user_id")
        };
        let row = PyDict::new(state.py());
        row.set_item(field, prepared_recipient)?;
        state.get_item(bucket)?.set_item(id, row)?;
        Ok(())
    }

    #[pyfunction]
    fn build_prepared_channel_folder_data<'py>(
        folder: &Bound<'py, PyAny>,
        make_data: &Bound<'py, PyAny>,
        timestamp: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = folder.py();
        let date = timestamp.call1((folder.getattr("date_created")?,))?;
        let keys = PyDict::new(py);
        for name in ["id", "name", "description", "rendered_description", "order"] {
            keys.set_item(name, folder.getattr(name)?)?;
        }
        keys.set_item("date_created", date)?;
        keys.set_item("creator_id", folder.getattr("creator_id")?)?;
        keys.set_item("is_archived", folder.getattr("is_archived")?)?;
        make_data.call((), Some(&keys))
    }

    #[pyfunction]
    fn build_prepared_channel_folder_models<'py>(
        folders: &Bound<'py, PyAny>,
        model: &Bound<'py, PyAny>,
        make_data: &Bound<'py, PyAny>,
        timestamp: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let mut selected = Vec::new();
        for row in folders.try_iter()? {
            let row = row?;
            if !row.get_type().is(model) {
                return Ok(None);
            }
            selected.push(row);
        }
        let output = PyList::empty(folders.py());
        for row in selected {
            output.append(build_prepared_channel_folder_data(
                &row, make_data, timestamp,
            )?)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn channel_folder_create_envelope<'py>(id: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(id, "channel_folder_id")
    }

    #[pyfunction]
    fn channel_folder_get_envelope<'py>(rows: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "channel_folders")
    }

    #[pyfunction]
    fn validate_prepared_builtin_emoji(
        name: &Bound<'_, PyAny>,
        code: &Bound<'_, PyAny>,
        kind: &Bound<'_, PyAny>,
        codes: &Bound<'_, PyAny>,
        names: &Bound<'_, PyAny>,
    ) -> PyResult<Option<&'static str>> {
        if kind.eq("zulip_extra_emoji")? {
            if code.ne("zulip")? {
                return Ok(Some("Invalid emoji code."));
            }
            if name.ne(code)? {
                return Ok(Some("Invalid emoji name."));
            }
            return Ok(None);
        }
        if kind.eq("unicode_emoji")? {
            if !codes.contains(code)? {
                return Ok(Some("Invalid emoji code."));
            }
            if names.call_method1("get", (name,))?.ne(code)? {
                return Ok(Some("Invalid emoji name."));
            }
            return Ok(None);
        }
        Ok(Some("Invalid emoji type."))
    }

    #[pyfunction]
    fn validate_prepared_realm_emoji(
        row: &Bound<'_, PyAny>,
        name: &Bound<'_, PyAny>,
    ) -> PyResult<Option<&'static str>> {
        if row.is_none() {
            return Ok(Some("Invalid custom emoji."));
        }
        if row.get_item("name")?.ne(name)? {
            return Ok(Some("Invalid custom emoji name."));
        }
        if row.get_item("deactivated")?.is_truthy()? {
            return Ok(Some("This custom emoji has been deactivated."));
        }
        Ok(None)
    }

    #[pyfunction]
    fn build_prepared_profile_field_event<'py>(
        field_id: &Bound<'py, PyAny>,
        value: &Bound<'py, PyAny>,
        rendered: &Bound<'py, PyAny>,
        event_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(value.py());
        fields.set_item("id", field_id)?;
        fields.set_item("value", value)?;
        let field = event_type.call((), Some(&fields))?;
        if rendered.is_truthy()? {
            field.setattr("rendered_value", rendered)?;
        }
        Ok(field)
    }

    #[pyfunction]
    fn group_prepared_profile_field_values(
        rows: &Bound<'_, PyAny>,
        grouped: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for row in rows.try_iter()? {
            let row = row?.cast_into::<PyTuple>()?;
            let user_id = row.get_item(0)?;
            let field_key = row.get_item(1)?;
            let payload = PyDict::new(row.py());
            payload.set_item("value", row.get_item(2)?)?;
            if row.get_item(3)?.is_truthy()? {
                payload.set_item("rendered_value", row.get_item(4)?)?;
            }
            grouped.get_item(user_id)?.set_item(field_key, payload)?;
        }
        Ok(())
    }

    const CUSTOM_PROFILE_FIELD_COLUMNS: [(&str, &str); 8] = [
        ("id", "id"),
        ("name", "name"),
        ("type", "field_type"),
        ("hint", "hint"),
        ("field_data", "field_data"),
        ("order", "order"),
        ("required", "required"),
        ("editable_by_user", "editable_by_user"),
    ];
    const CUSTOM_PROFILE_OPTIONAL_FLAGS: [&str; 2] =
        ["display_in_profile_summary", "use_for_user_matching"];

    #[pyfunction]
    fn render_prepared_custom_profile_field<'py>(
        field: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let result = PyDict::new(field.py());
        for (key, attr) in CUSTOM_PROFILE_FIELD_COLUMNS {
            result.set_item(key, field.getattr(attr)?)?;
        }
        for key in CUSTOM_PROFILE_OPTIONAL_FLAGS {
            if field.getattr(key)?.is_truthy()? {
                result.set_item(key, true)?;
            }
        }
        Ok(result)
    }

    #[pyfunction]
    fn render_projected_custom_profile_field_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let result = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != CUSTOM_PROFILE_FIELD_COLUMNS.len() + CUSTOM_PROFILE_OPTIONAL_FLAGS.len()
            {
                return Ok(None);
            }
            let item = PyDict::new(rows.py());
            for (index, (key, _)) in CUSTOM_PROFILE_FIELD_COLUMNS.iter().enumerate() {
                item.set_item(key, row.get_item(index)?)?;
            }
            for (index, key) in CUSTOM_PROFILE_OPTIONAL_FLAGS.iter().enumerate() {
                if row
                    .get_item(CUSTOM_PROFILE_FIELD_COLUMNS.len() + index)?
                    .is_truthy()?
                {
                    item.set_item(key, true)?;
                }
            }
            result.append(item)?;
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn build_prepared_legacy_realm_setting_event<'py>(
        setting: &str,
        value: &Bound<'py, PyAny>,
        mandatory_topics: bool,
        event_data: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(value.py());
        match setting {
            "allow_message_editing" | "message_content_edit_limit_seconds" => {
                fields.set_item(setting, value)?;
            }
            "topics_policy" => {
                fields.set_item("topics_policy", value)?;
                fields.set_item("mandatory_topics", mandatory_topics)?;
            }
            _ => return Err(PyValueError::new_err("Unknown prepared realm setting")),
        }
        event_data.call((), Some(&fields))
    }

    #[pyfunction]
    fn display_prepared_realm_description<'py>(
        rendered: &Bound<'py, PyString>,
        default: &Bound<'py, PyString>,
    ) -> PyResult<Bound<'py, PyString>> {
        if rendered.as_any().is_truthy()? {
            Ok(rendered.clone())
        } else {
            Ok(default.clone())
        }
    }

    #[pyfunction]
    fn build_prepared_realm_description_event<'py>(
        description: &Bound<'py, PyAny>,
        rendered: &Bound<'py, PyAny>,
        event_data: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(event_data.py());
        fields.set_item("description", description)?;
        fields.set_item("rendered_description", rendered)?;
        event_data.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_send_event_frame<'py>(
        request: &Bound<'py, PyAny>,
        message_dict: &Bound<'py, PyAny>,
        idle_users: &Bound<'py, PyAny>,
        list_fields: &Bound<'py, PyTuple>,
        frame: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = request.py();
        let fields = PyDict::new(py);
        fields.set_item("message", request.getattr("message")?.getattr("id")?)?;
        fields.set_item("message_dict", message_dict)?;
        fields.set_item(
            "presence_idle_user_ids",
            idle_users.get_item(request.getattr("message")?.getattr("id")?)?,
        )?;
        for field in list_fields.iter() {
            let values = PyList::empty(py);
            for value in request.getattr(field.cast::<PyString>()?)?.try_iter()? {
                values.append(value?)?;
            }
            fields.set_item(field, values)?;
        }
        fields.set_item(
            "disable_external_notifications",
            request.getattr("disable_external_notifications")?,
        )?;
        fields.set_item("realm_host", request.getattr("realm")?.getattr("host")?)?;
        frame.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_send_event_users<'py>(
        selected_users: &Bound<'py, PyList>,
        user_flags: &Bound<'py, PyAny>,
        mentioned_groups: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = selected_users.py();
        let output = PyList::empty(py);
        let stream = pyo3::intern!(py, "stream_wildcard_mentioned");
        let topic = pyo3::intern!(py, "topic_wildcard_mentioned");
        let legacy = pyo3::intern!(py, "wildcard_mentioned");
        for id in selected_users.iter() {
            let flags = user_flags.call_method1("get", (&id, PyList::empty(py)))?;
            if flags.contains(stream)? || flags.contains(topic)? {
                flags.call_method1("append", (legacy,))?;
            }

            let row = PyDict::new(py);
            row.set_item("id", &id)?;
            row.set_item("flags", flags)?;
            row.set_item("mentioned_user_group_id", py.None())?;
            if mentioned_groups.contains(&id)? {
                row.set_item("mentioned_user_group_id", mentioned_groups.get_item(&id)?)?;
            }
            output.append(row)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn build_prepared_send_realm_batches<'py>(
        requests: &Bound<'py, PyList>,
        assemble: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let py = requests.py();
        let realm_batches = PyDict::new(py);
        for request in requests.iter() {
            let realm = request.getattr("message")?.getattr("realm_id")?;
            let message = request.getattr("message")?;
            if let Some(messages) = realm_batches.get_item(&realm)? {
                messages.cast::<PyList>()?.append(message)?;
            } else {
                let messages = PyList::empty(py);
                messages.append(message)?;
                realm_batches.set_item(&realm, messages)?;
            }
        }
        let dm_users = PyDict::new(py);
        for request in requests.iter() {
            if !request.getattr("dm_involved_user_ids")?.is_none() {
                dm_users.set_item(
                    request.getattr("message")?.getattr("recipient_id")?,
                    request.getattr("dm_involved_user_ids")?,
                )?;
            }
        }

        let output = PyDict::new(py);
        for (realm, messages) in realm_batches.iter() {
            let rows = assemble.call1((messages, realm, &dm_users))?;
            output.call_method1("update", (rows,))?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn build_prepared_raw_message_frames<'py>(
        rows: &Bound<'py, PyAny>,
        topic_key: &Bound<'py, PyAny>,
        stream_type: &Bound<'py, PyAny>,
        build: &Bound<'py, PyAny>,
        build_other: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let frames = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            if !row.is_exact_instance_of::<PyDict>() {
                frames.append(build_other.call1((&row,))?)?;
                continue;
            }

            let kwargs = PyDict::new(py);
            for (arg, field) in [
                ("message_id", "id"),
                ("last_edit_time", "last_edit_time"),
                ("edit_history_json", "edit_history"),
                ("content", "content"),
            ] {
                kwargs.set_item(arg, row.get_item(field)?)?;
            }
            if row.get_item("recipient__type")?.eq(stream_type)? {
                kwargs.set_item("topic_name", row.get_item(topic_key)?)?;
            } else {
                kwargs.set_item("topic_name", "")?;
            }
            for (arg, field) in [
                ("date_sent", "date_sent"),
                ("rendered_content", "rendered_content"),
                ("rendered_content_version", "rendered_content_version"),
                ("sender_id", "sender_id"),
                ("sender_realm_id", "sender__realm_id"),
                ("sending_client_name", "sending_client__name"),
            ] {
                kwargs.set_item(arg, row.get_item(field)?)?;
            }
            let realm = row.call_method1(
                "get",
                ("rendering_realm_id", row.get_item("sender__realm_id")?),
            )?;
            kwargs.set_item("rendering_realm_id", realm)?;
            for (arg, field) in [
                ("recipient_id", "recipient_id"),
                ("recipient_type", "recipient__type"),
                ("recipient_type_id", "recipient__type_id"),
                ("reactions", "reactions"),
                ("submessages", "submessages"),
            ] {
                kwargs.set_item(arg, row.get_item(field)?)?;
            }
            frames.append(build.call((), Some(&kwargs))?)?;
        }
        Ok(frames)
    }

    #[pyfunction]
    fn strip_prepared_message_internal_fields(
        row: &Bound<'_, PyAny>,
        keep_rendered_content: bool,
        internal_fields: &Bound<'_, PyTuple>,
    ) -> PyResult<bool> {
        let Ok(row) = row.cast_exact::<PyDict>() else {
            return Ok(false);
        };
        let py = row.py();
        if !keep_rendered_content {
            row.del_item(pyo3::intern!(py, "rendered_content"))?;
        }
        for field in internal_fields.iter() {
            row.del_item(field)?;
        }
        let access = pyo3::intern!(py, "can_access_sender");
        if row.contains(access)? {
            row.del_item(access)?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn build_prepared_message_cache_model_rows<'py>(
        messages: &Bound<'py, PyAny>,
        topic_key: &Bound<'py, PyAny>,
        rendering_realm_id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = messages.py();
        let rows = PyList::empty(py);
        for message in messages.try_iter()? {
            let message = message?;
            let row = PyDict::new(py);
            row.set_item("id", message.getattr("id")?)?;
            row.set_item(topic_key, message.call_method0("topic_name")?)?;
            for field in [
                "date_sent",
                "last_edit_time",
                "edit_history",
                "content",
                "rendered_content",
                "rendered_content_version",
            ] {
                row.set_item(field, message.getattr(field)?)?;
            }
            row.set_item("recipient_id", message.getattr("recipient")?.getattr("id")?)?;
            row.set_item(
                "recipient__type",
                message.getattr("recipient")?.getattr("type")?,
            )?;
            row.set_item(
                "recipient__type_id",
                message.getattr("recipient")?.getattr("type_id")?,
            )?;
            row.set_item("rendering_realm_id", rendering_realm_id.call1((&message,))?)?;
            row.set_item("sender_id", message.getattr("sender")?.getattr("id")?)?;
            row.set_item(
                "sending_client__name",
                message.getattr("sending_client")?.getattr("name")?,
            )?;
            row.set_item(
                "sender__realm_id",
                message.getattr("sender")?.getattr("realm_id")?,
            )?;
            rows.append(row)?;
        }
        Ok(rows)
    }

    #[pyfunction]
    fn finish_prepared_message_read_batch<'py>(
        rows: &Bound<'py, PyAny>,
        realm: &Bound<'py, PyAny>,
        common: &Bound<'py, PyDict>,
        plain_reply_links: &Bound<'py, PyAny>,
        callbacks: &Bound<'py, PyTuple>,
    ) -> PyResult<bool> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(false);
        };
        if rows.iter().any(|row| !row.is_exact_instance_of::<PyDict>()) {
            return Ok(false);
        }
        callbacks.get_item(0)?.call1((rows,))?;
        callbacks.get_item(1)?.call1((rows,))?;
        let finish = callbacks.get_item(2)?;
        let access_key = pyo3::intern!(rows.py(), "can_access_sender");
        for row in rows.iter() {
            let fields = common.copy()?;
            fields.set_item(access_key, row.call_method1("get", (access_key, true))?)?;
            fields.set_item(
                pyo3::intern!(rows.py(), "realm_host"),
                realm.getattr("host")?,
            )?;
            fields.set_item(
                pyo3::intern!(rows.py(), "plain_reply_links"),
                plain_reply_links,
            )?;
            finish.call((row,), Some(&fields))?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn build_prepared_wide_message_batch<'py>(
        encoded: &Bound<'py, PyAny>,
        dm_user_ids: &Bound<'py, PyAny>,
        decode: &Bound<'py, PyAny>,
        hydrate_senders: &Bound<'py, PyAny>,
        hydrate_recipients: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(encoded) = encoded.cast_exact::<PyDict>() else {
            return Ok(None);
        };
        let py = encoded.py();
        let rows = PyList::empty(py);
        for (_, raw) in encoded.iter() {
            rows.append(decode.call1((raw,))?)?;
        }
        hydrate_senders.call1((&rows,))?;
        hydrate_recipients.call1((&rows, dm_user_ids))?;
        let id_key = pyo3::intern!(py, "id");
        let result = PyDict::new(py);
        for row in rows.iter() {
            result.set_item(row.get_item(id_key)?, row)?;
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn hydrate_prepared_message_sender_batch<'py>(
        messages: &Bound<'py, PyAny>,
        fetch: &Bound<'py, PyAny>,
        fallback: &Bound<'py, PyAny>,
    ) -> PyResult<bool> {
        let Ok(rows) = messages.cast_exact::<PyList>() else {
            return Ok(false);
        };
        if rows.iter().any(|row| !row.is_exact_instance_of::<PyDict>()) {
            return Ok(false);
        }
        if rows.is_empty() {
            return Ok(true);
        }
        let py = rows.py();
        let key = pyo3::intern!(py, "sender_id");
        let ids = pyo3::types::PySet::empty(py)?;
        for row in rows.iter() {
            ids.add(row.get_item(key)?)?;
        }
        let ids = PyList::new(py, ids.iter())?;
        let source = fetch.call1((ids,))?;
        let senders = PyDict::new(py);
        let id_key = pyo3::intern!(py, "id");
        for row in source.try_iter()? {
            let row = row?;
            senders.set_item(row.get_item(id_key)?, row)?;
        }
        if !hydrate_prepared_message_senders(messages, senders.as_any())? {
            fallback.call1((messages, senders))?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn hydrate_prepared_message_recipient_batch<'py>(
        messages: &Bound<'py, PyAny>,
        dm_user_ids: &Bound<'py, PyAny>,
        fetch: &Bound<'py, PyAny>,
        fallback: &Bound<'py, PyAny>,
        stream_type: &Bound<'py, PyAny>,
        direct_type: &Bound<'py, PyAny>,
    ) -> PyResult<bool> {
        let Ok(rows) = messages.cast_exact::<PyList>() else {
            return Ok(false);
        };
        if rows.iter().any(|row| !row.is_exact_instance_of::<PyDict>()) {
            return Ok(false);
        }
        let py = rows.py();
        let recipient_id = pyo3::intern!(py, "recipient_id");
        let recipient_type = pyo3::intern!(py, "recipient_type");
        let recipient_type_id = pyo3::intern!(py, "recipient_type_id");
        let recipients = pyo3::types::PySet::empty(py)?;
        for row in rows.iter() {
            recipients.add(PyTuple::new(
                py,
                [
                    row.get_item(recipient_id)?,
                    row.get_item(recipient_type)?,
                    row.get_item(recipient_type_id)?,
                ],
            )?)?;
        }
        let displays = fetch.call1((recipients, dm_user_ids))?;
        for row in rows.iter() {
            let display = displays.get_item(row.get_item(recipient_id)?)?;
            if !hydrate_prepared_message_recipient(&row, &display, stream_type, direct_type)? {
                fallback.call1((row, display))?;
            }
        }
        Ok(true)
    }

    #[pyfunction]
    fn hydrate_prepared_message_recipient<'py>(
        message: &Bound<'py, PyAny>,
        existing: &Bound<'py, PyAny>,
        stream_type: &Bound<'py, PyAny>,
        direct_type: &Bound<'py, PyAny>,
    ) -> PyResult<bool> {
        let Ok(message) = message.cast_exact::<PyDict>() else {
            return Ok(false);
        };
        let row = message.as_any();
        let recipient_type = row.get_item("recipient_type")?;
        if !recipient_type.is_exact_instance_of::<PyInt>() {
            return Ok(false);
        }
        let recipient_type_id = row.get_item("recipient_type_id")?;
        let mirror = row.get_item("sender_is_mirror_dummy")?;
        let email = row.get_item("sender_email")?;
        let name = row.get_item("sender_full_name")?;
        let sender_id = row.get_item("sender_id")?;
        let py = row.py();
        let mut display = existing.clone();
        let display_type = if recipient_type.eq(stream_type)? {
            "stream"
        } else if recipient_type.eq(direct_type)? {
            let Ok(rows) = existing.cast_exact::<PyList>() else {
                return Ok(false);
            };
            if rows.len() == 1 {
                let other = rows.get_item(0)?;
                if !other.is_exact_instance_of::<PyDict>()
                    || !email.is_exact_instance_of::<PyString>()
                {
                    return Ok(false);
                }
                let other_email = other.get_item("email")?;
                if !other_email.is_exact_instance_of::<PyString>() {
                    return Ok(false);
                }
                let sender_first = email.lt(&other_email)?;
                if sender_first || email.gt(&other_email)? {
                    let sender = PyDict::new(py);
                    sender.set_item("email", email)?;
                    sender.set_item("full_name", name)?;
                    sender.set_item("id", sender_id)?;
                    sender.set_item("is_mirror_dummy", mirror)?;
                    let sender = sender.into_any();
                    display = if sender_first {
                        PyList::new(py, [sender, other])?.into_any()
                    } else {
                        PyList::new(py, [other, sender])?.into_any()
                    };
                }
            }
            "private"
        } else {
            return Ok(false);
        };
        message.set_item("display_recipient", display)?;
        message.set_item("type", display_type)?;
        if display_type == "stream" {
            message.set_item("stream_id", recipient_type_id)?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn hydrate_prepared_message_senders(
        rows: &Bound<'_, PyAny>,
        senders: &Bound<'_, PyAny>,
    ) -> PyResult<bool> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(false);
        };
        let Ok(senders) = senders.cast_exact::<PyDict>() else {
            return Ok(false);
        };
        if rows.iter().any(|row| !row.is_exact_instance_of::<PyDict>())
            || senders
                .iter()
                .any(|(_, row)| !row.is_exact_instance_of::<PyDict>())
        {
            return Ok(false);
        }
        let py = rows.py();
        let key = pyo3::intern!(py, "sender_id");
        let fields = [
            ("sender_full_name", "full_name"),
            ("sender_email", "email"),
            ("sender_delivery_email", "delivery_email"),
            ("sender_realm_str", "realm__string_id"),
            ("sender_avatar_source", "avatar_source"),
            ("sender_avatar_version", "avatar_version"),
            ("sender_is_mirror_dummy", "is_mirror_dummy"),
            (
                "sender_email_address_visibility",
                "email_address_visibility",
            ),
        ];
        for row in rows.iter() {
            let sender = senders.as_any().get_item(row.get_item(key)?)?;
            for (destination, source) in fields {
                row.set_item(destination, sender.get_item(source)?)?;
            }
        }
        Ok(true)
    }

    #[pyfunction]
    fn encode_prepared_message_cache_rows<'py>(
        rows: &Bound<'py, PyAny>,
        encode: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(None);
        };
        if rows.iter().any(|row| !row.is_exact_instance_of::<PyDict>()) {
            return Ok(None);
        }
        let py = rows.py();
        let output = PyDict::new(py);
        let id = pyo3::intern!(py, "id");
        for row in rows.iter() {
            let key = row.get_item(id)?;
            output.set_item(key, encode.call1((row,))?)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn index_prepared_message_cache_bytes<'py>(
        messages: &Bound<'py, PyAny>,
        cache_key: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(messages) = messages.cast_exact::<PyDict>() else {
            return Ok(None);
        };
        let output = PyDict::new(messages.py());
        for (message_id, encoded) in messages.iter() {
            output.set_item(cache_key.call1((message_id,))?, encoded)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn dump_prepared_widget_content<'py>(
        kind: &Bound<'py, PyAny>,
        data: &Bound<'py, PyAny>,
        dumps: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let payload = PyDict::new(kind.py());
        payload.set_item("widget_type", kind)?;
        payload.set_item("extra_data", data)?;
        dumps.call1((payload,))
    }

    /// Read the string tag in a stored widget object without changing lookup.
    #[pyfunction]
    fn read_prepared_widget_type(content: &Bound<'_, PyAny>) -> Option<String> {
        let content = content.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let data: serde_json::Value = serde_json::from_str(content).ok()?;
        Some(data.get("widget_type")?.as_str()?.to_owned())
    }

    #[pyfunction]
    fn build_prepared_widget_rows<'py>(saved: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
        let py = saved.py();
        let row = PyDict::new(py);
        for key in ["id", "message_id", "sender_id", "msg_type", "content"] {
            row.set_item(key, saved.getattr(key)?)?;
        }
        PyList::new(py, [row])
    }

    #[pyfunction]
    fn build_prepared_submessage_event<'py>(
        msg_type: &Bound<'py, PyAny>,
        message_id: &Bound<'py, PyAny>,
        submessage_id: &Bound<'py, PyAny>,
        sender_id: &Bound<'py, PyAny>,
        content: &Bound<'py, PyAny>,
        constructor: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = msg_type.py();
        let fields = PyDict::new(py);
        fields.set_item(pyo3::intern!(py, "msg_type"), msg_type)?;
        fields.set_item(pyo3::intern!(py, "message_id"), message_id)?;
        fields.set_item(pyo3::intern!(py, "submessage_id"), submessage_id)?;
        fields.set_item(pyo3::intern!(py, "sender_id"), sender_id)?;
        fields.set_item(pyo3::intern!(py, "content"), content)?;
        constructor.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_dm_pin_event<'py>(
        member_ids: &Bound<'py, PyAny>,
        own_id: &Bound<'py, PyAny>,
        pinned: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(member_ids) = member_ids.cast_exact::<pyo3::types::PySet>() else {
            return Ok(None);
        };
        if !own_id.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        let py = member_ids.py();
        let users = PyList::empty(py);
        for id in member_ids.iter() {
            if !id.is_exact_instance_of::<PyInt>() {
                return Ok(None);
            }
            if !id.eq(own_id)? {
                users.append(id)?;
            }
        }
        users.call_method0("sort")?;
        let event = PyDict::new(py);
        event.set_item(pyo3::intern!(py, "type"), "direct_message_conversation")?;
        event.set_item(pyo3::intern!(py, "user_ids"), users)?;
        event.set_item(pyo3::intern!(py, "pinned"), pinned)?;
        Ok(Some(event))
    }

    #[pyfunction]
    fn build_prepared_realm_emoji_event<'py>(
        value: &Bound<'py, PyAny>,
        realm_emoji: &Bound<'py, PyAny>,
        deactivate: bool,
        event_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = value.py();
        let fields = PyDict::new(py);
        if deactivate {
            fields.set_item(pyo3::intern!(py, "emoji_id"), value.str()?)?;
            let data = PyDict::new(py);
            data.set_item(pyo3::intern!(py, "deactivated"), true)?;
            fields.set_item(pyo3::intern!(py, "data"), data)?;
        } else {
            fields.set_item(pyo3::intern!(py, "emoji"), value)?;
        }
        fields.set_item(pyo3::intern!(py, "realm_emoji"), realm_emoji)?;
        event_type.call_method1("model_validate", (fields,))
    }

    #[pyfunction]
    fn build_prepared_realm_domain_event<'py>(
        domain: &Bound<'py, PyAny>,
        allow_subdomains: &Bound<'py, PyAny>,
        row_type: &Bound<'py, PyAny>,
        event_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = domain.py();
        let fields = PyDict::new(py);
        if allow_subdomains.is_none() {
            fields.set_item(pyo3::intern!(py, "domain"), domain)?;
        } else {
            let row_fields = PyDict::new(py);
            row_fields.set_item(pyo3::intern!(py, "domain"), domain)?;
            row_fields.set_item(pyo3::intern!(py, "allow_subdomains"), allow_subdomains)?;
            let row = row_type.call((), Some(&row_fields))?;
            fields.set_item(pyo3::intern!(py, "realm_domain"), row)?;
        }
        event_type.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_scheduled_remove_event<'py>(
        id: &Bound<'py, PyAny>,
        reminder: bool,
        scheduled_type: &Bound<'py, PyAny>,
        reminder_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (key, constructor) = if reminder {
            ("reminder_id", reminder_type)
        } else {
            ("scheduled_message_id", scheduled_type)
        };
        let fields = PyDict::new(id.py());
        fields.set_item(key, id)?;
        constructor.call((), Some(&fields))
    }

    type PreparedScheduledJob<'py> = (Bound<'py, PyAny>, Bound<'py, PyAny>);

    #[pyfunction]
    fn prepare_scheduled_job_models<'py>(
        requests: &Bound<'py, PyAny>,
        request_type: &Bound<'py, pyo3::types::PyType>,
        model: &Bound<'py, pyo3::types::PyType>,
        read_by_sender: bool,
        delivery_type: &Bound<'py, PyAny>,
        is_reminder: bool,
    ) -> PyResult<Option<Vec<PreparedScheduledJob<'py>>>> {
        let Ok(requests) = requests.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let requests: Vec<_> = requests.iter().collect();
        if requests
            .iter()
            .any(|request| !request.get_type().is(request_type))
        {
            return Ok(None);
        }

        let mut jobs = Vec::with_capacity(requests.len());
        for request in requests {
            let job = model.call0()?;
            let message = request.getattr("message")?;
            job.setattr("sender", message.getattr("sender")?)?;
            job.setattr("recipient", message.getattr("recipient")?)?;
            let topic = message.call_method0("topic_name")?;
            let kwargs = PyDict::new(request.py());
            kwargs.set_item("topic_name", topic)?;
            job.call_method("set_topic_name", (), Some(&kwargs))?;
            job.setattr("content", message.getattr("content")?)?;
            job.setattr(
                "rendered_content",
                request
                    .getattr("rendering_result")?
                    .getattr("rendered_content")?,
            )?;
            job.setattr("sending_client", message.getattr("sending_client")?)?;
            job.setattr("stream", request.getattr("stream")?)?;
            job.setattr("realm", request.getattr("realm")?)?;
            let delivery = request.getattr("deliver_at")?;
            if delivery.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            job.setattr("scheduled_timestamp", delivery)?;
            job.setattr("read_by_sender", read_by_sender)?;
            job.setattr("delivery_type", delivery_type)?;
            if is_reminder {
                job.setattr(
                    "reminder_target_message_id",
                    request.getattr("reminder_target_message_id")?,
                )?;
                job.setattr("reminder_note", request.getattr("reminder_note")?)?;
            }
            jobs.push((job, request));
        }
        Ok(Some(jobs))
    }

    #[pyfunction]
    fn build_prepared_scheduled_add_event<'py>(
        jobs: &Bound<'py, PyList>,
        reminder: bool,
        row_type: &Bound<'py, PyAny>,
        event_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = jobs.py();
        let (serializer, key) = if reminder {
            ("to_reminder_dict", "reminders")
        } else {
            ("to_dict", "scheduled_messages")
        };
        let rows = PyList::empty(py);
        for job in jobs.iter() {
            let values = job.call_method0(serializer)?.cast_into::<PyDict>()?;
            rows.append(row_type.call((), Some(&values))?)?;
        }
        let fields = PyDict::new(py);
        fields.set_item(key, rows)?;
        event_type.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_scheduled_update_event<'py>(
        job: &Bound<'py, PyAny>,
        row_type: &Bound<'py, PyAny>,
        event_type: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let values = job.call_method0("to_dict")?.cast_into::<PyDict>()?;
        let row = row_type.call((), Some(&values))?;
        let fields = PyDict::new(job.py());
        fields.set_item(pyo3::intern!(job.py(), "scheduled_message"), row)?;
        event_type.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_reaction_event<'py>(
        operator: &Bound<'py, PyAny>,
        profile: &Bound<'py, PyAny>,
        message: &Bound<'py, PyAny>,
        reaction: &Bound<'py, PyAny>,
        add: &Bound<'py, PyAny>,
        remove: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = operator.py();
        let reaction_type = reaction.getattr("reaction_type")?;
        let constructor = if operator.eq(pyo3::intern!(py, "add"))? {
            add
        } else {
            remove
        };
        let fields = PyDict::new(py);
        fields.set_item(pyo3::intern!(py, "user_id"), profile.getattr("id")?)?;
        fields.set_item(pyo3::intern!(py, "message_id"), message.getattr("id")?)?;
        fields.set_item(
            pyo3::intern!(py, "emoji_name"),
            reaction.getattr("emoji_name")?,
        )?;
        fields.set_item(
            pyo3::intern!(py, "emoji_code"),
            reaction.getattr("emoji_code")?,
        )?;
        fields.set_item(pyo3::intern!(py, "reaction_type"), reaction_type)?;
        constructor.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_compose_typing_event<'py>(
        operator: &Bound<'py, PyAny>,
        sender: &Bound<'py, PyAny>,
        recipients: &Bound<'py, PyAny>,
        stream: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
        constructors: &Bound<'py, PyTuple>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = operator.py();
        let person = constructors.get_item(0)?;
        let typing_person = |profile: &Bound<'py, PyAny>| -> PyResult<Bound<'py, PyAny>> {
            let fields = PyDict::new(py);
            fields.set_item(pyo3::intern!(py, "user_id"), profile.getattr("id")?)?;
            fields.set_item(pyo3::intern!(py, "email"), profile.getattr("email")?)?;
            person.call((), Some(&fields))
        };
        let fields = PyDict::new(py);
        let sender = typing_person(sender)?;
        if stream.is_none() {
            let list = PyList::empty(py);
            for profile in recipients.try_iter()? {
                list.append(typing_person(&profile?)?)?;
            }
            let index = if operator.eq(pyo3::intern!(py, "start"))? {
                1
            } else {
                2
            };
            fields.set_item(pyo3::intern!(py, "message_type"), "direct")?;
            fields.set_item(pyo3::intern!(py, "sender"), sender)?;
            fields.set_item(pyo3::intern!(py, "recipients"), list)?;
            constructors.get_item(index)?.call((), Some(&fields))
        } else {
            let index = if operator.eq(pyo3::intern!(py, "start"))? {
                1
            } else {
                2
            };
            fields.set_item(pyo3::intern!(py, "message_type"), "stream")?;
            fields.set_item(pyo3::intern!(py, "sender"), sender)?;
            fields.set_item(pyo3::intern!(py, "stream_id"), stream.getattr("id")?)?;
            fields.set_item(pyo3::intern!(py, "topic"), topic)?;
            constructors.get_item(index)?.call((), Some(&fields))
        }
    }

    #[pyfunction]
    fn build_prepared_edit_typing_event<'py>(
        operator: &Bound<'py, PyAny>,
        sender_id: &Bound<'py, PyAny>,
        message_id: &Bound<'py, PyAny>,
        recipient: &Bound<'py, PyAny>,
        start: &Bound<'py, PyAny>,
        stop: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = operator.py();
        let constructor = if operator.eq(pyo3::intern!(py, "start"))? {
            start
        } else {
            stop
        };
        let fields = PyDict::new(py);
        fields.set_item(pyo3::intern!(py, "sender_id"), sender_id)?;
        fields.set_item(pyo3::intern!(py, "message_id"), message_id)?;
        fields.set_item(pyo3::intern!(py, "recipient"), recipient)?;
        constructor.call((), Some(&fields))
    }

    #[pyfunction]
    fn render_prepared_export_consent_rows<'py>(
        rows: &Bound<'py, PyList>,
    ) -> PyResult<Bound<'py, PyList>> {
        render_projected_export_consent_rows(rows.as_any())
    }

    #[pyfunction]
    fn render_projected_export_consent_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let output = PyList::empty(py);
        let user_id = pyo3::intern!(py, "user_id");
        let consented = pyo3::intern!(py, "consented");
        let email_visibility = pyo3::intern!(py, "email_address_visibility");
        for values in rows.try_iter()? {
            let values = values?;
            let row = PyDict::new(py);
            row.set_item(user_id, values.get_item(0)?)?;
            row.set_item(consented, values.get_item(1)?)?;
            row.set_item(email_visibility, values.get_item(2)?)?;
            output.append(row)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_prepared_realm_export_rows<'py>(
        rows: &Bound<'py, PyList>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        render_projected_realm_export_rows(rows.as_any())
    }

    #[pyfunction]
    fn render_projected_realm_export_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        const KEYS: [&str; 9] = [
            "id",
            "export_time",
            "acting_user_id",
            "export_url",
            "deleted_timestamp",
            "failed_timestamp",
            "pending",
            "export_from_prior_server",
            "export_type",
        ];
        let mut ordered = std::collections::BTreeMap::new();
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != KEYS.len() {
                return Ok(None);
            }
            let id = row.get_item(0)?;
            let Ok(id) = id.cast_exact::<PyInt>() else {
                return Ok(None);
            };
            let Ok(id) = id.extract::<i64>() else {
                return Ok(None);
            };
            let data = PyDict::new(rows.py());
            for (key, value) in KEYS.into_iter().zip(row.iter()) {
                data.set_item(key, value)?;
            }
            ordered.insert(id, data);
        }
        PyList::new(rows.py(), ordered.into_values()).map(Some)
    }

    #[pyfunction]
    fn render_external_account_catalog<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let catalog = PyDict::new(rows.py());
        for row in rows.try_iter()? {
            let row = row?;
            let row = row.cast::<PyTuple>()?;
            let keys = ["text", "url_pattern", "name", "hint"];
            if row.len() != keys.len() + 1 {
                return Err(pyo3::exceptions::PyValueError::new_err(
                    "external account catalog rows require five fields",
                ));
            }
            let data = PyDict::new(rows.py());
            for (key, value) in keys.into_iter().zip(row.iter().skip(1)) {
                data.set_item(key, value)?;
            }
            catalog.set_item(row.get_item(0)?, data)?;
        }
        Ok(catalog)
    }

    #[pyfunction]
    fn build_prepared_realm_domain_list<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "domains")
    }

    #[pyfunction]
    fn build_prepared_realm_domain_result<'py>(
        id: &Bound<'py, PyAny>,
        domain: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let result = PyList::new(id.py(), [id, domain])?;
        prepared_get_envelope(result.as_any(), "new_domain")
    }

    #[pyfunction]
    fn render_prepared_realm_domain_row<'py>(
        domain: &Bound<'py, PyAny>,
        allow_subdomains: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let row = PyDict::new(domain.py());
        row.set_item("domain", domain)?;
        row.set_item("allow_subdomains", allow_subdomains)?;
        Ok(row)
    }

    #[pyfunction]
    fn render_prepared_realm_domain_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let result = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            let row = row?.cast_into::<PyTuple>()?;
            result.append(render_prepared_realm_domain_row(
                &row.get_item(0)?,
                &row.get_item(1)?,
            )?)?;
        }
        Ok(result)
    }

    #[pyfunction]
    fn populate_prepared_realm_icon_snapshot(
        state: &Bound<'_, PyDict>,
        realm: &Bound<'_, PyAny>,
        icon_url: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        state.set_item("realm_icon_url", icon_url.call1((realm,))?)?;
        state.set_item("realm_icon_source", realm.getattr("icon_source")?)?;
        Ok(())
    }

    #[pyfunction]
    fn build_prepared_realm_icon_event<'py>(
        source: &Bound<'py, PyAny>,
        url: &Bound<'py, PyAny>,
        event_data: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(event_data.py());
        fields.set_item("icon_source", source)?;
        fields.set_item("icon_url", url)?;
        event_data.call((), Some(&fields))
    }

    #[pyfunction]
    fn render_realm_asset_path(realm_id: &Bound<'_, PyAny>, asset: &str) -> Option<String> {
        let realm_id = realm_id.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        match asset {
            "icon" | "logo" | "night_logo" => Some(format!("{realm_id}/realm/{asset}.png")),
            _ => None,
        }
    }

    #[pyfunction]
    fn select_realm_icon_source<'py>(
        source: &Bound<'py, PyAny>,
        settings: &Bound<'py, PyAny>,
    ) -> PyResult<(&'static str, Option<Bound<'py, PyAny>>)> {
        if source.eq("U")? {
            return Ok(("uploaded", None));
        }
        if settings.getattr("ENABLE_GRAVATAR")?.is_truthy()? {
            return Ok(("gravatar", None));
        }
        let configured = settings.getattr("DEFAULT_AVATAR_URI")?;
        if configured.is_none() {
            return Ok(("static", None));
        }
        Ok(("configured", Some(configured)))
    }

    #[pyfunction]
    fn select_realm_logo_source<'py>(
        realm: &Bound<'py, PyAny>,
        night: bool,
        limited_plan: &Bound<'py, PyAny>,
        default_source: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        if realm.getattr("plan_type")?.eq(limited_plan)? {
            return Ok(default_source.clone());
        }
        realm.getattr(if night {
            "night_logo_source"
        } else {
            "logo_source"
        })
    }

    #[pyfunction]
    fn populate_prepared_realm_logo_snapshot(
        state: &Bound<'_, PyDict>,
        realm: &Bound<'_, PyAny>,
        logo_url: &Bound<'_, PyAny>,
        logo_source: &Bound<'_, PyAny>,
        size_limit: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let kwargs = PyDict::new(state.py());
        for (night, url_key, source_key) in [
            (false, "realm_logo_url", "realm_logo_source"),
            (true, "realm_night_logo_url", "realm_night_logo_source"),
        ] {
            kwargs.set_item("night", night)?;
            state.set_item(url_key, logo_url.call((realm,), Some(&kwargs))?)?;
            state.set_item(source_key, logo_source.call((realm,), Some(&kwargs))?)?;
        }
        state.set_item("max_logo_file_size_mib", size_limit.call0()?)?;
        Ok(())
    }

    #[pyfunction]
    fn build_prepared_realm_logo_event<'py>(
        night: bool,
        url: &Bound<'py, PyAny>,
        source: &Bound<'py, PyAny>,
        event_data: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(event_data.py());
        let (url_key, source_key) = if night {
            ("night_logo_url", "night_logo_source")
        } else {
            ("logo_url", "logo_source")
        };
        fields.set_item(url_key, url)?;
        fields.set_item(source_key, source)?;
        event_data.call((), Some(&fields))
    }

    #[pyfunction]
    fn render_prepared_default_stream_group_row<'py>(
        name: &Bound<'py, PyAny>,
        id: &Bound<'py, PyAny>,
        description: &Bound<'py, PyAny>,
        streams: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let output = PyDict::new(name.py());
        output.set_item("name", name)?;
        output.set_item("id", id)?;
        output.set_item("description", description)?;
        output.set_item("streams", streams)?;
        Ok(output)
    }

    #[pyfunction]
    fn render_projected_default_stream_groups<'py>(
        groups: &Bound<'py, PyAny>,
        group_type: &Bound<'py, pyo3::types::PyType>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = groups.py();
        let rows = PyList::empty(py);
        for group in groups.try_iter()? {
            let group = group?;
            if !group.get_type().is(group_type) {
                return Ok(None);
            }
            let streams = PyList::empty(py);
            for item in group.getattr("_display_streams")?.try_iter()? {
                streams.append(item?.getattr("id")?)?;
            }
            rows.append(render_prepared_default_stream_group_row(
                &group.getattr("name")?,
                &group.getattr("id")?,
                &group.getattr("description")?,
                streams.as_any(),
            )?)?;
        }
        sorted_prepared_name_rows(&rows)
    }

    #[pyfunction]
    fn build_prepared_default_stream_group_events<'py>(
        rows: &Bound<'py, PyList>,
        event_data: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let events = PyList::empty(rows.py());
        for row in rows.iter() {
            let row = row.cast_into::<PyDict>()?;
            events.append(event_data.call((), Some(&row))?)?;
        }
        Ok(events)
    }

    #[pyfunction]
    fn sort_prepared_default_stream_group_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(None);
        };
        sorted_prepared_name_rows(rows)
    }

    fn sorted_prepared_name_rows<'py>(
        rows: &Bound<'py, PyList>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let name_key = pyo3::intern!(rows.py(), "name");
        let mut keyed_rows = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let Some(fields) = crate::python_schedule_replay::fields(&row) else {
                return Ok(None);
            };
            let Some(name) = fields.get_item(name_key)? else {
                return Ok(None);
            };
            let Ok(name) = name.cast_exact::<PyString>() else {
                return Ok(None);
            };
            let Some(key) = python_string_bytes(name) else {
                return Ok(None);
            };
            keyed_rows.push((key.into_owned(), row));
        }
        // Surrogatepass UTF-8 preserves the order of Python code points.
        keyed_rows.sort_by(|left, right| left.0.cmp(&right.0));
        let ordered = PyList::new(rows.py(), keyed_rows.into_iter().map(|(_, row)| row))?;
        Ok(Some(ordered))
    }

    #[pyfunction]
    fn order_prepared_subscription_lists(
        active: &Bound<'_, PyAny>,
        former: &Bound<'_, PyAny>,
        never: &Bound<'_, PyAny>,
        order_active: bool,
    ) -> PyResult<bool> {
        let lists = if order_active {
            &[(active, true), (former, true), (never, true)]
        } else {
            &[(active, false), (former, true), (never, true)]
        };
        let mut pending = Vec::new();
        for (rows, required) in lists {
            if !required {
                continue;
            }
            let Ok(rows) = rows.cast_exact::<PyList>() else {
                return Ok(false);
            };
            let Some(ordered) = sorted_prepared_name_rows(rows)? else {
                return Ok(false);
            };
            pending.push((rows, ordered));
        }
        for (rows, ordered) in pending {
            rows.set_slice(0, rows.len(), ordered.as_any())?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn render_prepared_custom_profile_type_catalog<'py>(
        entries: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(entries) = entries.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let catalog = PyDict::new(entries.py());
        for entry in entries.iter() {
            let Ok(entry) = entry.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if entry.len() != 3 {
                return Ok(None);
            }
            let key = entry.get_item(0)?;
            let id = entry.get_item(1)?;
            let name = entry.get_item(2)?;
            if key.cast_exact::<PyString>().is_err()
                || id.cast_exact::<PyInt>().is_err()
                || name.cast_exact::<PyString>().is_err()
            {
                return Ok(None);
            }
            let item = PyDict::new(entries.py());
            item.set_item("id", id)?;
            item.set_item("name", name)?;
            catalog.set_item(key, item)?;
        }
        Ok(Some(catalog))
    }

    #[pyfunction]
    fn replace_prepared_custom_profile_field_type(
        fields: &Bound<'_, PyAny>,
        old_type: &Bound<'_, PyInt>,
        new_type: &Bound<'_, PyInt>,
    ) -> PyResult<bool> {
        let Ok(fields) = fields.cast_exact::<PyList>() else {
            return Ok(false);
        };
        let mut matching = Vec::new();
        for field in fields.iter() {
            let Ok(field) = field.cast_exact::<PyDict>() else {
                return Ok(false);
            };
            let Some(value) = field.get_item("type")? else {
                return Ok(false);
            };
            let Ok(value) = value.cast_exact::<PyInt>() else {
                return Ok(false);
            };
            if PyAnyMethods::eq(value.as_any(), old_type)? {
                matching.push(field.clone());
            }
        }
        for field in matching {
            field.set_item("type", new_type)?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn build_prepared_profile_field_create_response<'py>(
        id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(id, "id")
    }

    #[pyfunction]
    fn render_prepared_custom_profile_field_list<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let output = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            output.append(row?.call_method0("as_dict")?)?;
        }
        prepared_get_envelope(output.as_any(), "custom_fields")
    }

    #[pyfunction]
    fn render_prepared_realm_emoji_row<'py>(
        id: &Bound<'py, PyAny>,
        name: &Bound<'py, PyAny>,
        source_url: &Bound<'py, PyAny>,
        deactivated: &Bound<'py, PyAny>,
        author_id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let row = PyDict::new(id.py());
        for (key, value) in [
            ("id", id),
            ("name", name),
            ("source_url", source_url),
            ("deactivated", deactivated),
            ("author_id", author_id),
        ] {
            row.set_item(key, value)?;
        }
        row.set_item("still_url", id.py().None())?;
        Ok(row)
    }

    #[pyfunction]
    fn build_prepared_realm_emoji_list<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "emoji")
    }

    #[pyfunction]
    fn index_prepared_active_realm_emoji_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let output = PyDict::new(rows.py());
        for row in rows.try_iter()? {
            let row = row?;
            if !row.get_item("deactivated")?.is_truthy()? {
                output.set_item(row.get_item("name")?, &row)?;
            }
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_projected_realm_emoji_rows<'py>(
        rows: &Bound<'py, PyAny>,
        get_url: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let py = rows.py();
        let output = PyDict::new(py);
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != 7 {
                return Ok(None);
            }
            let id = row.get_item(0)?.str()?;
            let name = row.get_item(1)?;
            let filename = row.get_item(2)?;
            let realm = row.get_item(3)?;
            let animated = row.get_item(4)?.is_truthy()?;
            let deactivated = row.get_item(5)?;
            let author = row.get_item(6)?;
            let source = get_url.call1((&filename, &realm))?;
            let payload = render_prepared_realm_emoji_row(
                id.as_any(),
                &name,
                &source,
                &deactivated,
                &author,
            )?;
            if animated {
                let fields = PyDict::new(py);
                fields.set_item("still", true)?;
                payload.set_item(
                    "still_url",
                    get_url.call((&filename, &realm), Some(&fields))?,
                )?;
            }
            output.set_item(id, payload)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn index_prepared_realm_emoji_rows<'py>(
        rows: &Bound<'py, PyAny>,
        render_row: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let output = PyDict::new(rows.py());
        for item in rows.try_iter()? {
            let item = item?;
            let rendered = render_row.call1((&item,))?;
            output.set_item(item.getattr("id")?.str()?, rendered)?;
        }
        Ok(output)
    }

    #[pyfunction]
    #[allow(clippy::type_complexity)]
    fn build_prepared_subscription_channel_indexes<'py>(
        rows: &Bound<'py, PyList>,
    ) -> PyResult<Option<(Bound<'py, PyDict>, Bound<'py, PyDict>)>> {
        subscription_channel_indexes(rows.py(), rows.iter().map(Ok))
    }

    #[pyfunction]
    fn build_projected_subscription_channel_indexes<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<(Bound<'py, PyDict>, Bound<'py, PyDict>)>> {
        subscription_channel_indexes(rows.py(), rows.try_iter()?)
    }

    fn subscription_channel_indexes<'py>(
        py: Python<'py>,
        rows: impl Iterator<Item = PyResult<Bound<'py, PyAny>>>,
    ) -> PyResult<Option<(Bound<'py, PyDict>, Bound<'py, PyDict>)>> {
        let by_recipient = PyDict::new(py);
        let by_id = PyDict::new(py);
        let recipient_key = pyo3::intern!(py, "recipient_id");
        let id_key = pyo3::intern!(py, "id");
        for row in rows {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyDict>() else {
                return Ok(None);
            };
            if !row
                .iter()
                .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
            {
                return Ok(None);
            }
            let (Some(recipient), Some(id)) = (row.get_item(recipient_key)?, row.get_item(id_key)?)
            else {
                return Ok(None);
            };
            let (Ok(recipient), Ok(id)) =
                (recipient.cast_exact::<PyInt>(), id.cast_exact::<PyInt>())
            else {
                return Ok(None);
            };
            by_recipient.set_item(recipient, id)?;
            by_id.set_item(id, row)?;
        }
        Ok(Some((by_recipient, by_id)))
    }

    type ResolvedSubscriptionRows<'py> = (Bound<'py, PyList>, Bound<'py, PySet>, Bound<'py, PySet>);

    #[pyfunction]
    fn resolve_prepared_subscription_rows<'py>(
        rows: &Bound<'py, PyList>,
        recipients: &Bound<'py, PyDict>,
        collect_active: bool,
    ) -> PyResult<Option<ResolvedSubscriptionRows<'py>>> {
        resolve_subscription_rows(rows.py(), rows.iter().map(Ok), recipients, collect_active)
    }

    #[pyfunction]
    fn resolve_projected_subscription_rows<'py>(
        rows: &Bound<'py, PyAny>,
        recipients: &Bound<'py, PyDict>,
        collect_active: bool,
    ) -> PyResult<Option<ResolvedSubscriptionRows<'py>>> {
        resolve_subscription_rows(rows.py(), rows.try_iter()?, recipients, collect_active)
    }

    fn resolve_subscription_rows<'py>(
        py: Python<'py>,
        rows: impl Iterator<Item = PyResult<Bound<'py, PyAny>>>,
        recipients: &Bound<'py, PyDict>,
        collect_active: bool,
    ) -> PyResult<Option<ResolvedSubscriptionRows<'py>>> {
        if !recipients.iter().all(|(key, value)| {
            key.cast_exact::<PyInt>().is_ok() && value.cast_exact::<PyInt>().is_ok()
        }) {
            return Ok(None);
        }
        let recipient_key = pyo3::intern!(py, "recipient_id");
        let active_key = pyo3::intern!(py, "active");
        let selected = PyList::empty(py);
        let all_ids = PySet::empty(py)?;
        let active_ids = PySet::empty(py)?;
        for row in rows {
            let row = row?;
            let Some(data) = crate::python_schedule_replay::fields(&row) else {
                return Ok(None);
            };
            let Some(recipient) = data.get_item(recipient_key)? else {
                return Ok(None);
            };
            let Ok(recipient) = recipient.cast_exact::<PyInt>() else {
                return Ok(None);
            };
            let Some(stream) = recipients.get_item(recipient)? else {
                continue;
            };
            if !stream.is_truthy()? {
                continue;
            }
            if collect_active {
                let Some(active) = data.get_item(active_key)? else {
                    return Ok(None);
                };
                let Ok(active) = active.cast_exact::<PyBool>() else {
                    return Ok(None);
                };
                if active.is_true() {
                    active_ids.add(&stream)?;
                }
            }
            all_ids.add(&stream)?;
            selected.append(PyTuple::new(py, [&row, &stream])?)?;
        }
        Ok(Some((selected, all_ids, active_ids)))
    }

    #[pyfunction]
    fn group_prepared_subscriber_rows<'py>(
        rows: &Bound<'py, PyList>,
        recipients: &Bound<'py, PyDict>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if !recipients.iter().all(|(key, value)| {
            key.cast_exact::<PyInt>().is_ok() && value.cast_exact::<PyInt>().is_ok()
        }) {
            return Ok(None);
        }
        let grouped = PyDict::new(rows.py());
        let mut current: Option<(Bound<'py, PyInt>, Bound<'py, PyList>)> = None;
        for row in rows.iter() {
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != 2 {
                return Ok(None);
            }
            let recipient = row.get_item(0)?;
            let user = row.get_item(1)?;
            let (Ok(recipient), Ok(user)) = (
                recipient.cast_into_exact::<PyInt>(),
                user.cast_into_exact::<PyInt>(),
            ) else {
                return Ok(None);
            };
            if let Some((previous, users)) = &current
                && previous.as_any().eq(recipient.as_any())?
            {
                users.append(user)?;
                continue;
            }
            let Some(stream) = recipients.get_item(&recipient)? else {
                return Ok(None);
            };
            let users = PyList::empty(rows.py());
            users.append(user)?;
            grouped.set_item(stream, &users)?;
            current = Some((recipient, users));
        }
        Ok(Some(grouped))
    }

    #[pyfunction]
    fn attach_prepared_subscription_rosters<'py>(
        rows: &Bound<'py, PyList>,
        rosters: &Bound<'py, PyDict>,
        partial_ids: &Bound<'py, PyList>,
    ) -> PyResult<bool> {
        if !rosters
            .iter()
            .all(|(key, _)| key.cast_exact::<PyInt>().is_ok())
            || !partial_ids
                .iter()
                .all(|key| key.cast_exact::<PyInt>().is_ok())
        {
            return Ok(false);
        }

        // Resolve every key before mutating. Unusual inputs retain the original
        // Python behavior, including the point at which errors are raised.
        let indexed_partial_ids = if partial_ids.len() >= 16 {
            Some(pyo3::types::PySet::new(rows.py(), partial_ids.iter())?)
        } else {
            None
        };
        let id_key = pyo3::intern!(rows.py(), "stream_id");
        let partial_key = pyo3::intern!(rows.py(), "partial_subscribers");
        let full_key = pyo3::intern!(rows.py(), "subscribers");
        let mut prepared = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let Ok(row) = row.cast_into_exact::<PyDict>() else {
                return Ok(false);
            };
            if !row
                .iter()
                .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
            {
                return Ok(false);
            }
            let Some(id) = row.get_item(id_key)? else {
                return Ok(false);
            };
            let Ok(id) = id.cast_exact::<PyInt>() else {
                return Ok(false);
            };
            let Some(roster) = rosters.get_item(id)? else {
                return Ok(false);
            };
            let partial = match &indexed_partial_ids {
                Some(index) => index.contains(id)?,
                None => partial_ids.contains(id)?,
            };
            let field = if partial { partial_key } else { full_key };
            prepared.push((row, field, roster));
        }
        for (row, field, roster) in prepared {
            row.set_item(field, roster)?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn build_prepared_own_subscriptions_response<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "subscriptions")
    }

    #[pyfunction]
    fn build_prepared_topic_history_response<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "topics")
    }

    #[pyfunction]
    fn build_prepared_linkifier_list<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, "linkifiers")
    }

    #[pyfunction]
    fn build_prepared_linkifier_result<'py>(
        id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(id, "id")
    }

    #[pyfunction]
    fn render_prepared_linkifier_audit_row<'py>(
        pattern: &Bound<'py, PyAny>,
        url_template: &Bound<'py, PyAny>,
        example_input: &Bound<'py, PyAny>,
        reverse_template: &Bound<'py, PyAny>,
        alternatives: &Bound<'py, PyAny>,
        id: &Bound<'py, PyAny>,
        include_id: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let row = PyDict::new(pattern.py());
        row.set_item("pattern", pattern)?;
        row.set_item("url_template", url_template)?;
        if include_id {
            row.set_item("id", id)?;
        }
        row.set_item("example_input", example_input)?;
        row.set_item("reverse_template", reverse_template)?;
        row.set_item("alternative_url_templates", alternatives)?;
        Ok(row)
    }

    const LINKIFIER_COLUMNS: [&str; 6] = [
        "pattern",
        "url_template",
        "id",
        "example_input",
        "reverse_template",
        "alternative_url_templates",
    ];

    #[pyfunction]
    fn render_projected_realm_linkifier_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        render_projected_columns(rows, &LINKIFIER_COLUMNS)
    }

    fn render_projected_columns<'py>(
        rows: &Bound<'py, PyAny>,
        columns: &[&str],
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let output = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != columns.len() {
                return Ok(None);
            }
            let rendered = PyDict::new(rows.py());
            for (index, key) in columns.iter().copied().enumerate() {
                rendered.set_item(key, row.get_item(index)?)?;
            }
            output.append(rendered)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn render_prepared_realm_linkifier_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let output = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            let row = row?;
            let rendered = PyDict::new(rows.py());
            for key in LINKIFIER_COLUMNS {
                rendered.set_item(key, row.getattr(key)?)?;
            }
            output.append(rendered)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_prepared_realm_playground_row<'py>(
        row: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        render_prepared_playground_fields(row, true)
    }

    #[pyfunction]
    fn render_prepared_removed_playground<'py>(
        row: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        render_prepared_playground_fields(row, false)
    }

    fn render_prepared_playground_fields<'py>(
        row: &Bound<'py, PyAny>,
        include_id: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let output = PyDict::new(row.py());
        if include_id {
            output.set_item("id", row.getattr("id")?)?;
        }
        for key in ["name", "pygments_language", "url_template"] {
            output.set_item(key, row.getattr(key)?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn build_prepared_realm_playgrounds_event<'py>(
        rows: &Bound<'py, PyAny>,
        make_row: &Bound<'py, PyAny>,
        make_event: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        build_prepared_typed_rows_event(rows, make_row, make_event, "realm_playgrounds")
    }

    #[pyfunction]
    fn build_prepared_realm_linkifiers_event<'py>(
        rows: &Bound<'py, PyAny>,
        make_row: &Bound<'py, PyAny>,
        make_event: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        build_prepared_typed_rows_event(rows, make_row, make_event, "realm_linkifiers")
    }

    fn build_prepared_typed_rows_event<'py>(
        rows: &Bound<'py, PyAny>,
        make_row: &Bound<'py, PyAny>,
        make_event: &Bound<'py, PyAny>,
        field: &str,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Ok(rows) = rows.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let input = rows
            .iter()
            .map(|row| row.cast_into_exact::<PyDict>())
            .collect::<Result<Vec<_>, _>>();
        let Ok(input) = input else {
            return Ok(None);
        };
        let output = PyList::empty(rows.py());
        for row in input {
            output.append(make_row.call((), Some(&row))?)?;
        }
        let kwargs = prepared_get_envelope(output.as_any(), field)?;
        make_event.call((), Some(&kwargs)).map(Some)
    }

    #[pyfunction]
    fn build_prepared_playground_result<'py>(
        id: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(id, "id")
    }

    #[pyfunction]
    fn render_projected_realm_playground_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        render_projected_columns(rows, &["id", "name", "pygments_language", "url_template"])
    }

    #[pyfunction]
    fn render_prepared_realm_playground_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let output = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            output.append(render_prepared_realm_playground_row(&row?)?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn convert_prepared_html_markdown_document<'py>(
        document: &Bound<'py, PyAny>,
        converter: &Bound<'py, PyAny>,
        wrap_width: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let options = PyDict::new(document.py());
        options.set_item("heading_style", "ATX")?;
        options.set_item("escape_asterisks", false)?;
        options.set_item("escape_underscores", false)?;
        options.set_item("wrap", true)?;
        options.set_item("wrap_width", wrap_width)?;
        let rendered = converter
            .call((), Some(&options))?
            .call_method1("convert", (document,))?;
        if let Ok(exact) = rendered.cast_exact::<PyString>()
            && let Some(text) = python_string_bytes(exact)
        {
            let trimmed = trim_python_text(&text);
            // An already stripped exact string retains its original identity.
            if trimmed.len() == text.len() {
                return Ok(rendered);
            }
            if let Some(output) = python_string_from_bytes(document.py(), trimmed) {
                return Ok(output.into_any());
            }
        }
        rendered.call_method0("strip")
    }

    #[pyfunction]
    fn render_prepared_html_image_caption<'py>(
        url: &Bound<'py, PyAny>,
        alt: &Bound<'py, PyAny>,
        ancestors: &Bound<'py, PyAny>,
        split: &Bound<'py, PyAny>,
        basename: &Bound<'py, PyAny>,
        substitute: &Bound<'py, PyAny>,
        write_link: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let label = if alt.is_truthy()? {
            alt.clone()
        } else {
            basename.call1((split.call1((url,))?.getattr("path")?,))?
        };
        if !label.is_truthy()? {
            return Ok(url.clone());
        }
        if ancestors.contains("a")? {
            return substitute.call1((r"\[|\]", "", label));
        }
        write_link.call1((label, url))
    }

    #[pyfunction]
    fn flatten_prepared_html_layout_tables(soup: &Bound<'_, PyAny>) -> PyResult<()> {
        for table in soup.call_method1("find_all", ("table",))?.try_iter()? {
            let table = table?;
            if table.call_method1("find", ("table",))?.is_none() {
                continue;
            }
            let parts = PyList::new(soup.py(), ["thead", "tbody", "tfoot", "tr", "th", "td"])?;
            for part in table.call_method1("find_all", (parts,))?.try_iter()? {
                let part = part?;
                if part.call_method1("find_parent", ("table",))?.is(&table) {
                    part.setattr("name", "div")?;
                }
            }
            table.setattr("name", "div")?;
        }
        Ok(())
    }

    #[pyfunction]
    fn select_prepared_doc_nested_code<'py>(
        tags: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let selected = PyList::empty(tags.py());
        for block in tags.try_iter()? {
            let block = block?;
            let parent = block.getattr("family")?.getattr("parent")?;
            let grandparent = block.getattr("family")?.getattr("grandparent")?;
            if !parent.getattr("tag")?.eq("p")?
                || !grandparent.getattr("tag")?.eq("li")?
                || !parent.getattr("text")?.is_none()
                || parent.len()? != 1
            {
                continue;
            }
            let mut count = 0usize;
            for text in parent.call_method0("itertext")?.try_iter()? {
                text?;
                count += 1;
            }
            if count == 1 {
                selected.append(block)?;
            }
        }
        Ok(selected)
    }

    #[pyfunction]
    fn render_prepared_doc_nested_code(
        blocks: &Bound<'_, PyAny>,
        processor: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        for row in blocks.try_iter()? {
            let row = row?;
            let mut fields = row.getattr("result")?.try_iter()?;
            let _tag = fields.next().transpose()?.ok_or_else(|| {
                PyValueError::new_err("not enough values to unpack (expected 2, got 0)")
            })?;
            let text = fields.next().transpose()?.ok_or_else(|| {
                PyValueError::new_err("not enough values to unpack (expected 2, got 1)")
            })?;
            if fields.next().transpose()?.is_some() {
                return Err(PyValueError::new_err(
                    "too many values to unpack (expected 2)",
                ));
            }
            let replacement = processor.call_method1("get_codehilite_block", (text,))?;
            let replace = processor.getattr("replace_element")?;
            let grandparent = row.getattr("family")?.getattr("grandparent")?;
            let parent = row.getattr("family")?.getattr("parent")?;
            replace.call1((grandparent, replacement, parent))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn replace_prepared_doc_code_node(
        parent: &Bound<'_, PyAny>,
        replacement: &Bound<'_, PyAny>,
        target: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        if parent.is_none() {
            return Ok(());
        }
        for (index, child) in parent.try_iter()?.enumerate() {
            if child?.is(target) {
                parent.call_method1("insert", (index, replacement))?;
                parent.call_method1("remove", (target,))?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn rewrite_prepared_static_doc_images(
        root: &Bound<'_, PyAny>,
        storage: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let prefix = "/static/";
        for img in root.call_method1("iter", ("img",))?.try_iter()? {
            let img = img?;
            let url = img.call_method1("get", ("src",))?;
            if !url.is_none() && url.call_method1("startswith", (prefix,))?.is_truthy()? {
                let set = img.getattr("set")?;
                let storage_url = storage.getattr("url")?;
                let path = url.call_method1("removeprefix", (prefix,))?;
                set.call1(("src", storage_url.call1((path,))?))?;
            }
        }
        Ok(())
    }

    #[pyfunction]
    fn apply_prepared_markdown_code_plan<'py>(
        parent: &Bound<'py, PyAny>,
        blocks: &Bound<'py, PyAny>,
        code: &Bound<'py, PyAny>,
        text: &Bound<'py, PyAny>,
        remainder: &Bound<'py, PyAny>,
        make_child: &Bound<'py, PyAny>,
        make_atomic: &Bound<'py, PyAny>,
    ) -> PyResult<()> {
        blocks.call_method1("pop", (0,))?;
        let code = if code.is_none() {
            let pre = make_child.call1((parent, "pre"))?;
            make_child.call1((pre, "code"))?
        } else {
            code.clone()
        };
        code.setattr("text", make_atomic.call1((text,))?)?;
        if remainder.is_truthy()? {
            blocks.call_method1("insert", (0, remainder))?;
        }
        Ok(())
    }

    #[pyfunction]
    fn apply_prepared_markdown_empty_plan(
        blocks: &Bound<'_, PyAny>,
        code: &Bound<'_, PyAny>,
        text: &Bound<'_, PyAny>,
        remainder: &Bound<'_, PyAny>,
        make_atomic: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        blocks.call_method1("pop", (0,))?;
        if remainder.is_truthy()? {
            blocks.call_method1("insert", (0, remainder))?;
        }
        if !text.is_none() {
            if code.is_none() {
                return Err(pyo3::exceptions::PyAssertionError::new_err(()));
            }
            code.setattr("text", make_atomic.call1((text,))?)?;
        }
        Ok(())
    }

    #[pyfunction]
    fn build_prepared_muted_users_event<'py>(
        models: &Bound<'py, PyAny>,
        make_event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = prepared_get_envelope(models, "muted_users")?;
        make_event.call((), Some(&kwargs))
    }

    #[pyfunction]
    fn build_prepared_muted_user_audit<'py>(
        id: &Bound<'py, PyAny>,
        unmuting: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let field = if unmuting {
            "unmuted_user_id"
        } else {
            "muted_user_id"
        };
        prepared_get_envelope(id, field)
    }

    #[pyfunction]
    fn render_prepared_muted_users<'py>(
        rows: &Bound<'py, PyAny>,
        make_model: &Bound<'py, PyAny>,
        require_date: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let keys = PyDict::new(py);
            keys.set_item("id", row.get_item("muted_user_id")?)?;
            let date = require_date.call1((row.get_item("date_muted")?,))?;
            keys.set_item("timestamp", convert_date.call1((date,))?)?;
            output.append(make_model.call((), Some(&keys))?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_projected_muted_user_bootstrap<'py>(
        rows: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != 2 {
                return Ok(None);
            }
            let id = row.get_item(0)?;
            let date = row.get_item(1)?;
            if id.cast_exact::<PyInt>().is_err() || date.is_none() {
                return Ok(None);
            }
            let timestamp = convert_date.call1((date,))?;
            if timestamp.cast_exact::<PyInt>().is_err() {
                return Ok(None);
            }
            let item = PyDict::new(py);
            item.set_item("id", id)?;
            item.set_item("timestamp", timestamp)?;
            output.append(item)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn render_prepared_muted_user_bootstrap<'py>(
        models: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let output = PyList::empty(models.py());
        for model in models.try_iter()? {
            output.append(model?.call_method0("model_dump")?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_prepared_user_topic_rows<'py>(
        rows: &Bound<'py, PyAny>,
        include_name: &Bound<'py, PyAny>,
        timestamp: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let item = PyDict::new(py);
            for key in ["stream_id", "topic_name", "visibility_policy"] {
                item.set_item(key, row.get_item(key)?)?;
            }
            let updated = timestamp.call1((row.get_item("last_updated")?,))?;
            item.set_item("last_updated", updated)?;
            if include_name.is_truthy()? {
                item.set_item("stream__name", row.get_item("stream__name")?)?;
            }
            output.append(item)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn render_projected_user_topic_rows<'py>(
        rows: &Bound<'py, PyAny>,
        include_name: bool,
        timestamp: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != 4 + usize::from(include_name) {
                return Ok(None);
            }
            let item = PyDict::new(py);
            item.set_item("stream_id", row.get_item(0)?)?;
            item.set_item("topic_name", row.get_item(1)?)?;
            item.set_item("visibility_policy", row.get_item(3)?)?;
            item.set_item("last_updated", timestamp.call1((row.get_item(2)?,))?)?;
            if include_name {
                item.set_item("stream__name", row.get_item(4)?)?;
            }
            output.append(item)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn render_projected_muted_topic_rows<'py>(
        rows: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let Ok(row) = row.cast_exact::<PyTuple>() else {
                return Ok(None);
            };
            if row.len() != 3 {
                return Ok(None);
            }
            let converted = convert_date.call1((row.get_item(2)?,))?;
            output.append(PyList::new(
                py,
                [row.get_item(0)?, row.get_item(1)?, converted],
            )?)?;
        }
        Ok(Some(output))
    }

    #[pyfunction]
    fn render_prepared_muted_topic_rows<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = rows.py();
        let output = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            output.append(PyList::new(
                py,
                [
                    row.get_item("stream__name")?,
                    row.get_item("topic_name")?,
                    row.get_item("last_updated")?,
                ],
            )?)?;
        }
        Ok(output)
    }

    #[pyfunction]
    fn serialize_prepared_scheduled_rows<'py>(
        rows: &Bound<'py, PyAny>,
        serializer: &str,
    ) -> PyResult<Bound<'py, PyList>> {
        let result = PyList::empty(rows.py());
        for row in rows.try_iter()? {
            result.append(row?.call_method0(serializer)?)?;
        }
        Ok(result)
    }

    #[pyfunction]
    fn render_projected_reminder_rows<'py>(
        rows: &Bound<'py, PyAny>,
        resolve_recipient: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        render_projected_scheduled_list_rows(rows, resolve_recipient, convert_date, None)
    }

    #[pyfunction]
    fn render_projected_send_later_rows<'py>(
        rows: &Bound<'py, PyAny>,
        resolve_recipient: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
        dm_topic: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        render_projected_scheduled_list_rows(rows, resolve_recipient, convert_date, Some(dm_topic))
    }

    fn render_projected_scheduled_list_rows<'py>(
        rows: &Bound<'py, PyAny>,
        resolve_recipient: &Bound<'py, PyAny>,
        convert_date: &Bound<'py, PyAny>,
        dm_topic: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let py = rows.py();
        let result = PyList::empty(py);
        for row in rows.try_iter()? {
            let row = row?;
            let target = if dm_topic.is_none() {
                let target = row.getattr("reminder_target_message_id")?;
                if target.is_none() {
                    return Ok(None);
                }
                target
            } else {
                py.None().into_bound(py)
            };
            let recipient =
                resolve_recipient.call1((row.getattr("recipient")?, row.getattr("sender_id")?))?;
            let recipient = recipient.cast::<PyTuple>()?;
            let kind = recipient.get_item(1)?;
            let to = recipient.get_item(0)?;
            let (to, topic) = if kind.eq("private")? {
                if let Some(dm_topic) = dm_topic
                    && !row.getattr("subject")?.eq(dm_topic)?
                {
                    return Ok(None);
                }
                (to, py.None().into_bound(py))
            } else if dm_topic.is_some() && kind.eq("stream")? {
                let to = to.cast::<PyList>()?;
                if to.len() != 1 {
                    return Ok(None);
                }
                (to.get_item(0)?, row.getattr("subject")?)
            } else {
                return Ok(None);
            };
            let timestamp = convert_date.call1((row.getattr("scheduled_timestamp")?,))?;
            let fields = PyTuple::new(
                py,
                [
                    row.getattr("id")?,
                    to,
                    kind,
                    row.getattr("content")?,
                    row.getattr("rendered_content")?,
                    topic,
                    timestamp,
                    row.getattr("failed")?,
                    target,
                ],
            )?;
            let Some(payload) = format_prepared_scheduled_response(py, fields.as_any())? else {
                return Ok(None);
            };
            result.append(payload)?;
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn build_prepared_scheduled_list_envelope<'py>(
        field: &Bound<'py, PyAny>,
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(rows, field)
    }

    #[pyfunction]
    fn collect_prepared_scheduled_ids<'py>(
        jobs: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let py = jobs.py();
        let result = PyList::empty(py);
        let id = pyo3::intern!(py, "id");
        for row in jobs.try_iter()? {
            result.append(row?.get_item(0)?.getattr(id)?)?;
        }
        Ok(result)
    }

    #[pyfunction]
    fn build_prepared_scheduled_create_result<'py>(
        id: &Bound<'py, PyAny>,
        reminder: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let field = if reminder {
            "reminder_id"
        } else {
            "scheduled_message_id"
        };
        prepared_get_envelope(id, field)
    }

    #[pyfunction]
    fn format_prepared_scheduled_response<'py>(
        py: Python<'py>,
        fields: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        let Ok(fields) = fields.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if fields.len() != 9 {
            return Ok(None);
        }
        let id = fields.get_item(0)?;
        let to = fields.get_item(1)?;
        let kind = fields.get_item(2)?;
        let content = fields.get_item(3)?;
        let rendered = fields.get_item(4)?;
        let topic = fields.get_item(5)?;
        let timestamp = fields.get_item(6)?;
        let failed = fields.get_item(7)?;
        let target = fields.get_item(8)?;
        let Some(kind_text) = kind
            .cast_exact::<PyString>()
            .ok()
            .and_then(|kind| kind.to_str().ok())
        else {
            return Ok(None);
        };
        if !id.is_exact_instance_of::<PyInt>()
            || !timestamp.is_exact_instance_of::<PyInt>()
            || !failed.is_exact_instance_of::<pyo3::types::PyBool>()
            || !content.is_exact_instance_of::<PyString>()
            || !rendered.is_exact_instance_of::<PyString>()
        {
            return Ok(None);
        }
        match kind_text {
            "stream"
                if to.is_exact_instance_of::<PyInt>()
                    && topic.is_exact_instance_of::<PyString>()
                    && target.is_none() => {}
            "private"
                if topic.is_none()
                    && (target.is_none() || target.is_exact_instance_of::<PyInt>()) =>
            {
                let Ok(to) = to.cast_exact::<PyList>() else {
                    return Ok(None);
                };
                if !to.iter().all(|id| id.is_exact_instance_of::<PyInt>()) {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        let output = PyDict::new(py);
        let id_key = if target.is_none() {
            "scheduled_message_id"
        } else {
            "reminder_id"
        };
        output.set_item(id_key, id)?;
        output.set_item("to", to)?;
        output.set_item("type", &kind)?;
        output.set_item("content", content)?;
        output.set_item("rendered_content", rendered)?;
        if kind_text == "stream" {
            output.set_item("topic", topic)?;
        }
        output.set_item("scheduled_delivery_timestamp", timestamp)?;
        output.set_item("failed", failed)?;
        if !target.is_none() {
            output.set_item("reminder_target_message_id", target)?;
        }
        Ok(Some(output))
    }

    #[pyfunction(signature = (id, to, topic, content, timestamp, failed, reminder_target_message_id=None))]
    fn serialize_scheduled_job(
        id: i64,
        to: Vec<i32>,
        topic: Option<String>,
        content: (String, String),
        timestamp: i64,
        failed: bool,
        reminder_target_message_id: Option<i32>,
    ) -> PyResult<ScheduledJob> {
        let recipient = if let Some(topic) = topic {
            let [channel_id] = to.as_slice() else {
                return Err(PyValueError::new_err(
                    "Expected exactly one scheduled channel ID",
                ));
            };
            Recipient::Channel {
                to: *channel_id,
                topic,
            }
        } else {
            Recipient::Direct { to }
        };
        let fields = MessageFields {
            recipient,
            content: content.0,
            rendered_content: content.1,
            scheduled_delivery_timestamp: timestamp,
            failed,
        };
        Ok(match reminder_target_message_id {
            Some(reminder_target_message_id) => ScheduledJob::Reminder {
                reminder_id: id,
                fields,
                reminder_target_message_id,
            },
            None => ScheduledJob::Message {
                scheduled_message_id: id,
                fields,
            },
        })
    }

    #[pyfunction]
    fn encode_narrow_hash_component(value: &Bound<'_, PyString>) -> Option<String> {
        Some(url_fragments::encode_hash_component(value.to_str().ok()?))
    }

    #[pyfunction]
    fn encode_narrow_channel(
        channel_id: &Bound<'_, PyAny>,
        channel_name: &Bound<'_, PyAny>,
        with_operator: bool,
    ) -> Option<String> {
        let id = channel_id
            .cast_exact::<PyInt>()
            .ok()?
            .extract::<i64>()
            .ok()?;
        let name = channel_name.cast_exact::<PyString>().ok()?.to_str().ok()?;
        Some(url_fragments::encode_channel(id, name, with_operator))
    }

    #[pyfunction]
    fn parse_narrow_recipient_slug(value: &Bound<'_, PyAny>) -> Option<(Vec<i64>, String)> {
        let value = value.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let (ids, suffix) = url_fragments::parse_recipient_slug(value)?;
        Some((ids, suffix.to_owned()))
    }

    #[pyfunction]
    fn decode_narrow_hash_component(value: &Bound<'_, PyAny>) -> Option<String> {
        let value = value.cast_exact::<PyString>().ok()?.to_str().ok()?;
        url_fragments::decode_hash_component_valid_utf8(value)
    }

    #[pyfunction]
    fn parse_prepared_narrow_terms<'py>(
        fragment: &Bound<'py, PyAny>,
        aliases: &Bound<'py, PyDict>,
    ) -> Option<Bound<'py, PyList>> {
        let fragment = fragment.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let terms = PyList::empty(aliases.py());
        let mut parts = fragment.split('/').skip(1);
        let canonical_names = aliases.values();
        while let Some(raw_operator) = parts.next() {
            let raw_operator = url_fragments::decode_hash_component_valid_utf8(raw_operator)?;
            let raw_operator =
                std::str::from_utf8(trim_python_text(raw_operator.as_bytes())).ok()?;
            let negated = raw_operator.starts_with('-');
            let bare = raw_operator.strip_prefix('-').unwrap_or(raw_operator);
            if bare.is_empty() || !bare.is_ascii() {
                return None;
            }
            let bare = bare.to_ascii_lowercase();
            let operator = if !canonical_names.contains(&bare).ok()? {
                match aliases.get_item(&bare).ok()? {
                    Some(alias) => alias.extract::<String>().ok()?,
                    None => bare,
                }
            } else {
                bare
            };

            let raw_operand = parts.next().unwrap_or_default();
            match operator.as_str() {
                "dm-including" | "dm" | "mentions" | "sender" | "channel" => {
                    let (ids, _) = url_fragments::parse_recipient_slug(raw_operand)?;
                    if ids.len() == 1 {
                        terms.append((operator, ids[0], negated)).ok()?;
                    } else {
                        terms.append((operator, ids, negated)).ok()?;
                    }
                }
                "near" => {
                    if raw_operand.is_empty()
                        || raw_operand.len() > 19
                        || !raw_operand.bytes().all(|byte| byte.is_ascii_digit())
                    {
                        return None;
                    }
                    let message_id = raw_operand.parse::<i64>().ok()?;
                    terms.append((operator, message_id, negated)).ok()?;
                }
                _ => {
                    let decoded = url_fragments::decode_hash_component_valid_utf8(raw_operand)?;
                    let text = std::str::from_utf8(trim_python_text(decoded.as_bytes())).ok()?;
                    if text.is_empty() && operator != "topic" {
                        return None;
                    }
                    terms.append((operator, text, negated)).ok()?;
                }
            }
        }
        Some(terms)
    }

    #[pyfunction]
    fn encode_narrow_user_slug_ascii(
        full_name: &Bound<'_, PyAny>,
        user_id: &Bound<'_, PyAny>,
        with_operator: &Bound<'_, PyAny>,
    ) -> Option<String> {
        let name = full_name.cast_exact::<PyString>().ok()?.to_str().ok()?;
        let id = user_id.cast_exact::<PyInt>().ok()?.extract::<i64>().ok()?;
        let with_operator = with_operator
            .cast_exact::<pyo3::types::PyBool>()
            .ok()?
            .is_true();
        url_fragments::encode_user_slug_ascii(name, id, with_operator)
    }

    #[pyfunction]
    fn build_prepared_channel_topic_url<'py>(
        realm: &Bound<'py, PyAny>,
        stream: &Bound<'py, PyAny>,
        topic: &Bound<'py, PyAny>,
        encode_channel: &Bound<'py, PyAny>,
        encode_topic: &Bound<'py, PyAny>,
        include_topic: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = realm.py();
        let base = pyo3::types::PyString::new(py, "{}/#narrow/channel/")
            .call_method1("format", (realm.getattr("url")?,))?;
        let channel = encode_channel.call1((stream.getattr("id")?, stream.getattr("name")?))?;
        if !include_topic {
            return base.add(channel);
        }
        let topic = encode_topic.call1((topic,))?;
        pyo3::types::PyString::new(py, "{}{}/topic/{}")
            .call_method1("format", (base, channel, topic))
    }

    #[pyfunction]
    fn select_prepared_message_topic_field<'py>(
        message: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let field = if message.contains("topic")? {
            "topic"
        } else {
            "subject"
        };
        message.as_any().get_item(field)
    }

    #[pyfunction]
    fn route_prepared_message_link<'py>(
        message: &Bound<'py, PyAny>,
        stream_link: &Bound<'py, PyAny>,
        direct_link: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let callback = if message.get_item("type")?.eq("stream")? {
            stream_link
        } else {
            direct_link
        };
        callback.call0()
    }

    #[pyfunction]
    fn build_prepared_named_stream_message_url<'py>(
        realm: &Bound<'py, PyAny>,
        message: &Bound<'py, PyAny>,
        conversation_link: &Bound<'py, PyAny>,
        get_topic: &Bound<'py, PyAny>,
        encode_topic: &Bound<'py, PyAny>,
        encode_channel: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let relation = if conversation_link.is_truthy()? {
            "with"
        } else {
            "near"
        };
        let id = message.get_item("id")?.str()?;
        let stream_id = message.get_item("stream_id")?;
        let stream_name = message.get_item("display_recipient")?;
        let topic = encode_topic.call1((get_topic.call1((message,))?,))?;
        let channel = encode_channel.call1((stream_id, stream_name))?;
        let url = PyString::new(message.py(), "#narrow/channel/{}/topic/{}/{}/{}")
            .call_method1("format", (channel, topic, relation, id))?;
        if realm.is_none() {
            return Ok(url);
        }
        PyString::new(message.py(), "{}/{}").call_method1("format", (realm.getattr("url")?, url))
    }

    #[pyfunction]
    fn build_prepared_personal_narrow_url<'py>(
        realm: &Bound<'py, PyAny>,
        sender_id: &Bound<'py, PyAny>,
        sender_name: &Bound<'py, PyAny>,
        encode_user: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let base = PyString::new(realm.py(), "{}/#narrow/dm/")
            .call_method1("format", (realm.getattr("url")?,))?;
        let slug = encode_user.call1((sender_name, sender_id))?;
        base.add(slug)
    }

    #[pyfunction]
    fn build_prepared_small_dm_narrow_url<'py>(
        realm: &Bound<'py, PyAny>,
        current_user: &Bound<'py, PyAny>,
        recipients: &Bound<'py, PyList>,
        personal_url: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use pyo3::exceptions::{PyRuntimeError, PyStopIteration};

        if recipients.len() == 1 {
            return personal_url.call1((
                realm,
                current_user.getattr("id")?,
                current_user.getattr("full_name")?,
            ));
        }
        for row in recipients.iter() {
            let comparison = (|| row.get_item("id")?.ne(current_user.getattr("id")?))();
            let other = comparison.map_err(|error: PyErr| {
                let py = realm.py();
                // Match the Python generator expression passed to next().
                if error.is_instance_of::<PyStopIteration>(py) {
                    let raised = PyRuntimeError::new_err("generator raised StopIteration");
                    raised.set_cause(py, Some(error));
                    raised
                } else {
                    error
                }
            })?;
            if other {
                return personal_url.call1((
                    realm,
                    row.get_item("id")?,
                    row.get_item("full_name")?,
                ));
            }
        }
        Err(PyStopIteration::new_err(()))
    }

    #[pyfunction]
    fn build_prepared_group_narrow_url<'py>(
        realm: &Bound<'py, PyAny>,
        current_user: &Bound<'py, PyAny>,
        recipients: &Bound<'py, PyList>,
        encode_ids: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let ids = PyList::empty(realm.py());
        for recipient in recipients.as_any().try_iter()? {
            let recipient = recipient?;
            if recipient.get_item("id")?.ne(current_user.getattr("id")?)? {
                // Match the comprehension: read the included row's ID
                // after comparison, rather than caching the first lookup.
                ids.append(recipient.get_item("id")?)?;
            }
        }
        let mut slug = encode_ids.call1((&ids,))?;
        if ids.len() == 2 {
            slug = slug.add("-group")?;
        }
        let prefix = PyString::new(realm.py(), "{}/#narrow/dm/")
            .call_method1("format", (realm.getattr("url")?,))?;
        prefix.add(slug)
    }

    #[pyfunction]
    fn build_prepared_pm_message_url<'py>(
        realm: &Bound<'py, PyAny>,
        message: &Bound<'py, PyAny>,
        conversation_link: &Bound<'py, PyAny>,
        encode_ids: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let relation = if conversation_link.is_truthy()? {
            "with"
        } else {
            "near"
        };
        let id = message.get_item("id")?.str()?;
        let ids = pyo3::types::PyList::empty(message.py());
        for row in message.get_item("display_recipient")?.try_iter()? {
            ids.append(row?.get_item("id")?)?;
        }
        let slug = encode_ids.call1((ids,))?;
        let narrow = pyo3::types::PyString::new(message.py(), "#narrow/dm/{}/{}/{}")
            .call_method1("format", (slug, relation, id))?;
        if realm.is_none() {
            return Ok(narrow);
        }
        pyo3::types::PyString::new(message.py(), "{}/{}")
            .call_method1("format", (realm.getattr("url")?, narrow))
    }

    fn prepared_user_ids(user_ids: &Bound<'_, PyAny>) -> Option<Vec<i64>> {
        user_ids
            .cast_exact::<PyList>()
            .ok()?
            .iter()
            .map(|id| id.cast_exact::<PyInt>().ok()?.extract().ok())
            .collect()
    }

    #[pyfunction]
    fn encode_narrow_user_ids(user_ids: &Bound<'_, PyAny>, with_operator: bool) -> Option<String> {
        Some(url_fragments::encode_user_ids(
            prepared_user_ids(user_ids)?,
            with_operator,
        ))
    }

    #[pyfunction]
    fn format_prepared_group_dm_member_ids(user_ids: &Bound<'_, PyAny>) -> Option<String> {
        Some(url_fragments::format_sorted_user_ids(
            &mut prepared_user_ids(user_ids)?,
        ))
    }

    #[pyfunction]
    fn local_markdown_upload_path<'py>(
        url: &'py Bound<'_, PyString>,
        realm_host: Option<&str>,
    ) -> Option<&'py str> {
        markdown_upload::local_upload_path(url.to_str().ok()?, realm_host)
    }

    #[pyfunction]
    fn format_prepared_markdown_attachment_link<'py>(
        py: Python<'py>,
        label: &Bound<'_, PyAny>,
        url: &Bound<'_, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        format_markdown_attachment(py, label, url, false)
    }

    #[pyfunction]
    fn format_prepared_markdown_attachment_image<'py>(
        py: Python<'py>,
        label: &Bound<'_, PyAny>,
        url: &Bound<'_, PyAny>,
    ) -> Option<Bound<'py, PyString>> {
        format_markdown_attachment(py, label, url, true)
    }

    fn format_markdown_attachment<'py>(
        py: Python<'py>,
        label: &Bound<'_, PyAny>,
        url: &Bound<'_, PyAny>,
        image: bool,
    ) -> Option<Bound<'py, PyString>> {
        let label = python_string_bytes(label.cast_exact::<PyString>().ok()?)?;
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        let mut output = Vec::new();
        if image {
            output.push(b'!');
        }
        output.push(b'[');
        output.extend(
            label
                .iter()
                .copied()
                .filter(|byte| !matches!(byte, b'[' | b']')),
        );
        output.extend_from_slice(b"](");
        output.extend_from_slice(&url);
        output.push(b')');
        python_string_from_bytes(py, &output)
    }

    #[pyfunction]
    fn reminder_user_message_exists(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        message_id: i64,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                reminder_access::USER_MESSAGE_EXISTS_SQL,
                (user_id, message_id),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn reminder_restricted_channel_access(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        is_guest: bool,
        recipient_id: i32,
        can_subscribe_group_id: i32,
        can_add_subscribers_group_id: i32,
        required_message_id: Option<i64>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                reminder_access::RESTRICTED_CHANNEL_ACCESS_SQL,
                (
                    user_id,
                    is_guest,
                    required_message_id,
                    recipient_id,
                    can_subscribe_group_id,
                    can_add_subscribers_group_id,
                ),
            ),
        )?;
        let (exists,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(exists)
    }

    #[pyfunction]
    fn link_scheduled_attachment(
        cursor: &Bound<'_, PyAny>,
        attachment_id: i64,
        scheduled_message_id: i64,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                scheduled_attachments::LINK_SQL,
                (attachment_id, scheduled_message_id),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn claim_existing_scheduled_attachment(
        cursor: &Bound<'_, PyAny>,
        path_id: &str,
        scheduled_message_id: i64,
        actor: (i32, i32, bool, i16),
    ) -> PyResult<bool> {
        type Attachment = (i64, i32, i32, Option<bool>);

        let (user_id, realm_id, is_guest, channel_type) = actor;
        cursor.call_method1(
            "execute",
            (scheduled_attachments::LOOK_UP_ATTACHMENT_SQL, (path_id,)),
        )?;
        let row: Option<Attachment> = cursor.call_method0("fetchone")?.extract()?;
        let Some((id, mut owner, mut realm, mut public)) = row else {
            return Ok(false);
        };
        if public.is_none() {
            refresh_attachment_realm_public(cursor, id, realm_id)?;
            // Read in a new statement so a concurrent cache refill is visible.
            cursor.call_method1(
                "execute",
                (scheduled_attachments::RELOAD_ATTACHMENT_SQL, (id,)),
            )?;
            let row: Option<Attachment> = cursor.call_method0("fetchone")?.extract()?;
            let Some(reloaded) = row else {
                return Ok(false);
            };
            (_, owner, realm, public) = reloaded;
        }
        if owner != user_id
            && !(public == Some(true) && realm == realm_id && !is_guest)
            && !attachment_message_access(cursor, id, user_id, is_guest, channel_type)?
        {
            return Ok(false);
        }
        // The key-share lock protects the authorized row through the link write.
        cursor.call_method1(
            "execute",
            (
                scheduled_attachments::LINK_EXISTING_SQL,
                (id, scheduled_message_id),
            ),
        )?;
        let (linked,): (bool,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(linked)
    }

    #[pyfunction]
    fn unlink_scheduled_attachments(
        cursor: &Bound<'_, PyAny>,
        path_ids: Vec<String>,
        scheduled_message_id: i64,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                scheduled_attachments::UNLINK_SQL,
                (path_ids, scheduled_message_id),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn insert_scheduled_jobs(
        cursor: &Bound<'_, PyAny>,
        columns: &Bound<'_, PyDict>,
    ) -> PyResult<Vec<(i64,)>> {
        cursor.call_method1(
            "execute",
            (
                "WITH jobs AS MATERIALIZED (
                    SELECT nextval(pg_get_serial_sequence('zulip.zerver_scheduledmessage', 'id')) AS id,
                           job.*
                    FROM unnest(
                        %(sender_id)s::integer[], %(recipient_id)s::integer[],
                        %(subject)s::text[], %(content)s::text[], %(rendered_content)s::text[],
                        %(sending_client_id)s::integer[], %(stream_id)s::bigint[],
                        %(realm_id)s::integer[], %(scheduled_timestamp)s::timestamptz[],
                        %(read_by_sender)s::boolean[], %(request_timestamp)s::timestamptz[],
                        %(delivery_type)s::smallint[], %(reminder_target_message_id)s::integer[],
                        %(reminder_note)s::text[]
                    ) WITH ORDINALITY AS job(
                        sender_id, recipient_id, subject, content, rendered_content, sending_client_id,
                        stream_id, realm_id, scheduled_timestamp, read_by_sender, request_timestamp,
                        delivery_type, reminder_target_message_id, reminder_note, position
                    )
                    ORDER BY position
                ), inserted AS (
                    INSERT INTO zulip.zerver_scheduledmessage (
                        id, sender_id, recipient_id, subject, content, rendered_content, sending_client_id,
                        stream_id, realm_id, scheduled_timestamp, read_by_sender, request_timestamp,
                        delivery_type, reminder_target_message_id, reminder_note,
                        delivered, has_attachment, failed
                    )
                    SELECT id, sender_id, recipient_id, subject, content, rendered_content, sending_client_id,
                           stream_id, realm_id, scheduled_timestamp, read_by_sender, request_timestamp,
                           delivery_type, reminder_target_message_id, reminder_note, false, false, false
                    FROM jobs
                    RETURNING id
                )
                SELECT inserted.id FROM inserted JOIN jobs USING (id)
                ORDER BY jobs.position",
                columns,
            ),
        )?;
        cursor.call_method0("fetchall")?.extract()
    }

    #[pyfunction]
    fn update_scheduled_message(
        cursor: &Bound<'_, PyAny>,
        fields: &Bound<'_, PyDict>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_scheduledmessage
                 SET recipient_id = %(recipient_id)s, stream_id = %(stream_id)s,
                     subject = %(subject)s, content = %(content)s,
                     rendered_content = %(rendered_content)s, has_attachment = %(has_attachment)s,
                     scheduled_timestamp = %(scheduled_timestamp)s,
                     sending_client_id = %(sending_client_id)s,
                     failed = %(failed)s, failure_message = %(failure_message)s
                 WHERE id = %(id)s AND sender_id = %(sender_id)s
                       AND delivery_type = %(delivery_type)s AND NOT delivered",
                fields,
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn reschedule_existing_message(
        cursor: &Bound<'_, PyAny>,
        id: i64,
        sender_id: i32,
        delivery_type: i16,
        deliver_at: &Bound<'_, PyAny>,
        client_id: i32,
    ) -> PyResult<String> {
        cursor.call_method1(
            "execute",
            (
                crate::scheduled_writes::RESCHEDULE_SQL,
                (id, sender_id, delivery_type, deliver_at, client_id),
            ),
        )?;
        let (result,): (String,) = cursor.call_method0("fetchone")?.extract()?;
        Ok(result)
    }

    #[pyfunction]
    fn claim_due_scheduled_job_with_orm<'py>(
        manager: &Bound<'py, PyAny>,
        now: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let filter = PyDict::new(manager.py());
        filter.set_item("scheduled_timestamp__lte", now)?;
        filter.set_item("delivered", false)?;
        filter.set_item("failed", false)?;
        let locking = PyDict::new(manager.py());
        locking.set_item("no_key", true)?;
        manager
            .call_method("filter", (), Some(&filter))?
            .call_method("select_for_update", (), Some(&locking))?
            .call_method0("first")
    }

    fn save_scheduled_job_fields(job: &Bound<'_, PyAny>, fields: [&str; 2]) -> PyResult<()> {
        let kwargs = PyDict::new(job.py());
        kwargs.set_item("update_fields", fields.to_vec())?;
        job.call_method("save", (), Some(&kwargs))?;
        Ok(())
    }

    #[pyfunction]
    fn save_delivered_scheduled_job_with_orm(
        job: &Bound<'_, PyAny>,
        message_id: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        job.setattr("delivered_message_id", message_id)?;
        job.setattr("delivered", true)?;
        save_scheduled_job_fields(job, ["delivered", "delivered_message_id"])
    }

    #[pyfunction]
    fn save_failed_scheduled_job_with_orm(job: &Bound<'_, PyAny>) -> PyResult<()> {
        save_scheduled_job_fields(job, ["failed", "failure_message"])
    }

    #[pyfunction]
    fn lock_due_scheduled_job<'py>(
        queryset: &Bound<'py, PyAny>,
        now: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let rows = queryset.call_method1(
            "raw",
            (
                "SELECT * FROM zulip.zerver_scheduledmessage
                 WHERE scheduled_timestamp <= %s AND NOT delivered AND NOT failed
                 ORDER BY id LIMIT 1 FOR NO KEY UPDATE",
                (now,),
            ),
        )?;
        rows.try_iter()?.next().transpose()
    }

    #[pyfunction]
    fn mark_scheduled_job_delivered(
        cursor: &Bound<'_, PyAny>,
        id: i64,
        message_id: i32,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_scheduledmessage
                 SET delivered = true, delivered_message_id = %s WHERE id = %s",
                (message_id, id),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn mark_scheduled_job_failed(
        cursor: &Bound<'_, PyAny>,
        id: i64,
        failure_message: &str,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                "UPDATE zulip.zerver_scheduledmessage
                 SET failed = true, failure_message = %s WHERE id = %s",
                (failure_message, id),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn update_draft(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        draft_id: i64,
        recipient_id: Option<i32>,
        topic: &str,
        content: &str,
        last_edit_time: &Bound<'_, PyAny>,
    ) -> PyResult<bool> {
        cursor.call_method1(
            "execute",
            (
                crate::draft_fields::UPDATE_DRAFT_SQL,
                (
                    recipient_id,
                    topic,
                    content,
                    last_edit_time,
                    user_id,
                    draft_id,
                ),
            ),
        )?;
        Ok(cursor.getattr("rowcount")?.extract::<i64>()? == 1)
    }

    #[pyfunction]
    fn build_prepared_user_status_event<'py>(
        user_id: &Bound<'py, PyAny>,
        away: &Bound<'py, PyAny>,
        status_text: &Bound<'py, PyAny>,
        emoji_name: &Bound<'py, PyAny>,
        emoji_code: &Bound<'py, PyAny>,
        reaction_type: &Bound<'py, PyAny>,
        event_model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(event_model.py());
        fields.set_item("user_id", user_id)?;
        if !away.is_none() {
            fields.set_item("away", away)?;
        }
        if !status_text.is_none() {
            fields.set_item("status_text", status_text)?;
        }
        if !emoji_name.is_none() {
            fields.set_item("emoji_name", emoji_name)?;
            fields.set_item("emoji_code", emoji_code)?;
            fields.set_item("reaction_type", reaction_type)?;
        }
        event_model.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_muted_topics_event<'py>(
        rows: &Bound<'py, PyAny>,
        event_model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = prepared_get_envelope(rows, "muted_topics")?;
        event_model.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_user_topic_event<'py>(
        stream_id: &Bound<'py, PyAny>,
        topic_name: &Bound<'py, PyAny>,
        updated_timestamp: &Bound<'py, PyAny>,
        visibility_policy: &Bound<'py, PyAny>,
        event_model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let fields = PyDict::new(event_model.py());
        fields.set_item("stream_id", stream_id)?;
        fields.set_item("topic_name", topic_name)?;
        fields.set_item("last_updated", updated_timestamp)?;
        fields.set_item("visibility_policy", visibility_policy)?;
        event_model.call((), Some(&fields))
    }

    #[pyfunction]
    fn apply_prepared_legacy_message_topic<'py>(
        event: &Bound<'py, PyDict>,
        fallback: &Bound<'py, PyString>,
    ) -> PyResult<bool> {
        if !event
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(false);
        }
        let Some(subject) = event.get_item("subject")? else {
            return Ok(false);
        };
        let Ok(subject) = subject.cast_exact::<PyString>() else {
            return Ok(false);
        };
        if !subject.eq("") {
            return Ok(false);
        }
        event.set_item("subject", fallback)?;
        Ok(true)
    }

    #[pyfunction]
    fn build_prepared_single_message_deletion<'py>(
        event: &Bound<'py, PyDict>,
        message_id: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if !event
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }
        let result = event.copy()?;
        result.set_item("message_id", message_id)?;
        result.del_item("message_ids")?;
        Ok(Some(result))
    }

    #[pyfunction]
    fn prepare_message_notification_data<'py>(
        source: &Bound<'py, PyDict>,
        mentioned_group: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if !source
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }
        let internal = source.copy()?;
        internal.del_item("user_id")?;
        internal.set_item("mentioned_user_group_id", mentioned_group)?;
        Ok(Some(internal))
    }

    #[pyfunction]
    fn build_prepared_client_message_event<'py>(
        message: &Bound<'py, PyAny>,
        flags: &Bound<'py, PyAny>,
        extra: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if let Some(extra) = extra
            && !extra
                .iter()
                .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }
        let event = PyDict::new(message.py());
        event.set_item("type", "message")?;
        event.set_item("message", message)?;
        event.set_item("flags", flags)?;
        if let Some(extra) = extra {
            for (key, value) in extra.iter() {
                event.set_item(key, value)?;
            }
        }
        Ok(Some(event))
    }

    #[pyfunction]
    fn merge_prepared_message_update_fields<'py>(
        template: &Bound<'py, PyDict>,
        user: &Bound<'py, PyDict>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if !template
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }

        let merged = template.copy()?;
        for (key, value) in user.iter() {
            let Ok(key) = key.cast_exact::<PyString>() else {
                return Ok(None);
            };
            if !key.eq("id") {
                merged.set_item(key, value)?;
            }
        }
        Ok(Some(merged))
    }

    #[pyfunction]
    fn rewrite_prepared_message_update_topics<'py>(
        event: &Bound<'py, PyDict>,
        original_field: &str,
        updated_field: &str,
        fallback: &Bound<'py, PyString>,
    ) -> PyResult<bool> {
        if !event
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(false);
        }
        let fields = [original_field, updated_field];
        let mut rewrite = [false; 2];
        for (i, field) in fields.iter().enumerate() {
            if let Some(topic) = event.get_item(field)? {
                let Ok(topic) = topic.cast_exact::<PyString>() else {
                    return Ok(false);
                };
                rewrite[i] = topic.eq("");
            }
        }
        for (field, needs_fallback) in fields.into_iter().zip(rewrite) {
            if needs_fallback {
                event.set_item(field, fallback)?;
            }
        }
        Ok(true)
    }

    #[pyfunction]
    fn rewrite_prepared_unread_stream_topics<'py>(
        details: &Bound<'py, PyAny>,
        fallback: &Bound<'py, PyString>,
    ) -> PyResult<bool> {
        let Ok(details) = details.cast_exact::<PyDict>() else {
            return Ok(false);
        };
        let mut rewrite = Vec::new();
        // Preflight the complete prepared copy before modifying any row.
        for (message_id, detail) in details.iter() {
            if message_id.cast_exact::<PyString>().is_err() {
                return Ok(false);
            }
            let Ok(detail) = detail.cast_exact::<PyDict>() else {
                return Ok(false);
            };
            if !detail
                .iter()
                .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
            {
                return Ok(false);
            }
            let Some(message_type) = detail.get_item("type")? else {
                return Ok(false);
            };
            let Ok(message_type) = message_type.cast_exact::<PyString>() else {
                return Ok(false);
            };
            if message_type.eq("stream")
                && let Some(topic) = detail.get_item("topic")?
            {
                let Ok(topic) = topic.cast_exact::<PyString>() else {
                    return Ok(false);
                };
                if topic.eq("") {
                    rewrite.push(detail.clone());
                }
            }
        }
        for detail in rewrite {
            detail.set_item("topic", fallback)?;
        }
        Ok(true)
    }

    #[pyfunction]
    fn strip_client_realm_user_add_marker<'py>(
        event: &Bound<'py, PyDict>,
    ) -> PyResult<Option<(Bound<'py, PyDict>, bool)>> {
        if !event
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }
        strip_prepared_client_boolean_marker(event, "inaccessible_user")
    }

    #[pyfunction]
    fn strip_client_user_group_marker<'py>(
        event: &Bound<'py, PyDict>,
        field: &str,
    ) -> PyResult<Option<(Bound<'py, PyDict>, bool)>> {
        strip_prepared_client_boolean_marker(event, field)
    }

    #[pyfunction]
    fn strip_client_archived_channel_marker<'py>(
        event: &Bound<'py, PyDict>,
        field: &str,
    ) -> PyResult<Option<(Bound<'py, PyDict>, bool)>> {
        strip_prepared_client_boolean_marker(event, field)
    }

    fn strip_prepared_client_boolean_marker<'py>(
        event: &Bound<'py, PyDict>,
        field: &str,
    ) -> PyResult<Option<(Bound<'py, PyDict>, bool)>> {
        match event.get_item(field)? {
            Some(value) => {
                let Ok(flag) = value.cast_exact::<pyo3::types::PyBool>() else {
                    return Ok(None);
                };
                let result = event.copy()?;
                result.del_item(field)?;
                Ok(Some((result, flag.is_true())))
            }
            None => Ok(Some((event.copy()?, false))),
        }
    }

    #[pyfunction]
    fn build_client_empty_topic_fallback<'py>(
        event: &Bound<'py, PyDict>,
        field: &str,
        fallback: &Bound<'py, PyString>,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        if !event
            .iter()
            .all(|(key, _)| key.cast_exact::<PyString>().is_ok())
        {
            return Ok(None);
        }
        let Some(value) = event.get_item(field)? else {
            return Ok(None);
        };
        let Ok(topic) = value.cast_exact::<PyString>() else {
            return Ok(None);
        };
        if !topic.eq("") {
            return Ok(Some(event.clone()));
        }
        let result = event.copy()?;
        result.set_item(field, fallback)?;
        Ok(Some(result))
    }

    #[pyfunction]
    fn build_prepared_legacy_profile_fields_event<'py>(
        event: &Bound<'py, PyDict>,
        deepcopy: &Bound<'py, PyAny>,
        downgrade: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let fields = deepcopy.call1((event.as_any().get_item("fields")?,))?;
        downgrade.call1((&fields,))?;
        let result = PyDict::new(event.py());
        result.set_item("type", "custom_profile_fields")?;
        result.set_item("fields", fields)?;
        Ok(result)
    }

    #[pyfunction]
    fn build_prepared_client_realm_emoji_events<'py>(
        event: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyTuple>> {
        let new_event = event.copy()?;
        let full_emoji = new_event.call_method1("pop", ("realm_emoji",))?;
        let legacy_event = PyDict::new(event.py());
        legacy_event.set_item("type", "realm_emoji")?;
        legacy_event.set_item("op", "update")?;
        legacy_event.set_item("realm_emoji", full_emoji)?;
        PyTuple::new(event.py(), [new_event, legacy_event])
    }

    #[pyfunction]
    fn build_prepared_client_presence_events<'py>(
        event: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyTuple>> {
        let py = event.py();
        let slim = PyDict::new(py);
        slim.set_item("type", "presence")?;
        slim.set_item("user_id", event.get_item("user_id")?)?;
        slim.set_item("server_timestamp", event.get_item("server_timestamp")?)?;
        slim.set_item("presence", event.get_item("legacy_presence")?)?;
        let legacy = PyDict::new(py);
        legacy.set_item("type", "presence")?;
        legacy.set_item("user_id", event.get_item("user_id")?)?;
        legacy.set_item("email", event.get_item("email")?)?;
        legacy.set_item("server_timestamp", event.get_item("server_timestamp")?)?;
        legacy.set_item("presence", event.get_item("legacy_presence")?)?;
        let modern = PyDict::new(py);
        modern.set_item("type", "presence")?;
        let presences = PyDict::new(py);
        let user_key = event.get_item("user_id")?.str()?;
        presences.set_item(user_key, event.get_item("modern_presence")?)?;
        modern.set_item("presences", presences)?;
        PyTuple::new(py, [slim, legacy, modern])
    }

    #[pyfunction]
    fn build_prepared_internal_presence_event<'py>(
        email: &Bound<'py, PyAny>,
        user_id: &Bound<'py, PyAny>,
        server_timestamp: &Bound<'py, PyAny>,
        legacy_presence: &Bound<'py, PyAny>,
        modern_presence: &Bound<'py, PyAny>,
        event_model: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let legacy = PyDict::new(email.py());
        legacy.set_item(legacy_presence.getattr("client")?, legacy_presence)?;
        let fields = PyDict::new(email.py());
        fields.set_item("email", email)?;
        fields.set_item("user_id", user_id)?;
        fields.set_item("server_timestamp", server_timestamp)?;
        fields.set_item("legacy_presence", legacy)?;
        fields.set_item("modern_presence", modern_presence)?;
        event_model.call((), Some(&fields))
    }

    #[pyfunction]
    fn build_prepared_single_presence_response<'py>(
        presence: &Bound<'py, PyAny>,
        server_timestamp: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let response = prepared_get_envelope(presence, "presence")?;
        response.set_item("server_timestamp", server_timestamp)?;
        Ok(response)
    }

    #[pyfunction]
    fn build_prepared_user_status_response<'py>(
        status: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        prepared_get_envelope(status, "status")
    }

    #[pyfunction]
    fn format_user_status<'py>(
        py: Python<'py>,
        presence_enabled: bool,
        status_text: &str,
        emoji_name: &str,
        emoji_code: &str,
        reaction_type: &str,
    ) -> PyResult<Bound<'py, PyDict>> {
        let status = user_status::UserStatus::from_row(
            presence_enabled,
            status_text,
            emoji_name,
            emoji_code,
            reaction_type,
        );
        let result = PyDict::new(py);
        if status.away {
            result.set_item("away", true)?;
        }
        if let Some(text) = status.text {
            result.set_item("status_text", text)?;
        }
        if let Some(emoji) = status.emoji {
            result.set_item("emoji_name", emoji.name)?;
            result.set_item("emoji_code", emoji.code)?;
            result.set_item("reaction_type", emoji.reaction_type)?;
        }
        Ok(result)
    }

    #[pyfunction]
    #[pyo3(signature = (away, status_text, emoji_name, emoji_code, emoji_type))]
    fn prepare_status_update<'a>(
        away: Option<bool>,
        status_text: Option<&str>,
        emoji_name: Option<&str>,
        emoji_code: Option<&'a str>,
        emoji_type: Option<&'a str>,
    ) -> (Option<&'a str>, Option<&'a str>, Option<&'static str>) {
        match user_status::prepare_status_update(
            away,
            status_text,
            emoji_name,
            emoji_code,
            emoji_type,
        ) {
            Ok((code, kind)) => (code, kind, None),
            Err(user_status::StatusUpdateError::NoValues) => (None, None, Some("no_values")),
            Err(user_status::StatusUpdateError::MissingEmojiName) => {
                (None, None, Some("missing_emoji_name"))
            }
        }
    }

    #[pyfunction]
    fn prepare_compatible_user_status_update<'py>(
        py: Python<'py>,
        away: &Bound<'py, PyAny>,
        status_text: &Bound<'py, PyAny>,
        emoji_name: &Bound<'py, PyAny>,
        emoji_code: &Bound<'py, PyAny>,
        emoji_type: &Bound<'py, PyAny>,
    ) -> PyResult<Option<CompatibleStatusUpdate<'py>>> {
        if (!away.is_none() && !away.is_exact_instance_of::<pyo3::types::PyBool>())
            || [status_text, emoji_name, emoji_code, emoji_type]
                .iter()
                .any(|value| !value.is_none() && !value.is_exact_instance_of::<PyString>())
        {
            // A subclass may implement its own equality or truthiness.
            return Ok(None);
        }

        // Test exact Python strings without UTF-8 conversion and keep the original object.
        let emoji_name_empty = if emoji_name.is_none() {
            None
        } else {
            Some(!emoji_name.is_truthy()?)
        };
        let action = user_status::classify_status_update(
            !away.is_none(),
            !status_text.is_none(),
            emoji_name_empty,
            emoji_type.is_truthy()? || emoji_code.is_truthy()?,
        );
        let result = match action {
            Ok(user_status::StatusUpdateAction::ClearEmoji) => (
                PyString::new(py, "").into_any(),
                PyString::new(py, "unicode_emoji").into_any(),
                None,
            ),
            Ok(user_status::StatusUpdateAction::KeepValues) => {
                (emoji_code.clone(), emoji_type.clone(), None)
            }
            Err(error) => {
                let label = match error {
                    user_status::StatusUpdateError::NoValues => "no_values",
                    user_status::StatusUpdateError::MissingEmojiName => "missing_emoji_name",
                };
                (
                    py.None().into_bound(py),
                    py.None().into_bound(py),
                    Some(label),
                )
            }
        };
        Ok(Some(result))
    }

    #[pyfunction]
    fn clean_prepared_django_alert_words<'py>(
        words: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Bound<'py, PyList>>> {
        let Ok(words) = words.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let py = words.py();
        let result = PyList::empty(py);
        for word in words.iter() {
            let Ok(word) = word.cast_exact::<PyString>() else {
                return Ok(None);
            };
            let Ok(text) = word.to_str() else {
                // A lone surrogate is valid in Python; retain the original path.
                return Ok(None);
            };
            let stripped = alert_words::strip_alert_word(text);
            if stripped.is_empty() {
                continue;
            }
            if stripped.len() == text.len() {
                result.append(word)?;
            } else {
                result.append(PyString::new(py, stripped))?;
            }
        }
        Ok(Some(result))
    }

    #[pyfunction]
    fn clean_alert_words(words: Vec<String>) -> Vec<String> {
        alert_words::clean_alert_words(&words)
            .map(str::to_owned)
            .collect()
    }

    fn exact_alert_word_lower<'py>(
        word: Bound<'py, PyAny>,
    ) -> PyResult<Option<(String, Bound<'py, PyString>)>> {
        let Ok(word) = word.cast_into_exact::<PyString>() else {
            return Ok(None);
        };
        let lower = word.call_method0("lower")?.cast_into_exact::<PyString>()?;
        let Ok(text) = lower.to_str() else {
            return Ok(None);
        };
        Ok(Some((text.to_owned(), word)))
    }

    #[pyfunction]
    fn group_projected_realm_alert_words<'py>(
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let py = rows.py();
        let grouped = PyDict::new(py);
        for row in rows.try_iter()? {
            let row = row?;
            let (user_id, word): (Bound<'_, PyInt>, Bound<'_, PyString>) = row.extract()?;
            if let Some(words) = grouped.get_item(&user_id)? {
                words.cast::<PyList>()?.append(word)?;
            } else {
                grouped.set_item(user_id, PyList::new(py, [word])?)?;
            }
        }
        Ok(grouped)
    }

    #[pyfunction]
    fn select_prepared_alert_word_additions<'py>(
        existing: &Bound<'py, PyAny>,
        proposed: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Vec<Bound<'py, PyString>>>> {
        let Ok(existing) = existing.cast_exact::<PyList>() else {
            return Ok(None);
        };
        let proposed: Vec<_> = if let Ok(words) = proposed.cast_exact::<PyList>() {
            words.iter().collect()
        } else if let Ok(words) = proposed.cast_exact::<PyTuple>() {
            words.iter().collect()
        } else {
            return Ok(None);
        };
        let mut keys = HashSet::with_capacity(existing.len());
        for word in existing.iter() {
            let Some((key, _)) = exact_alert_word_lower(word)? else {
                return Ok(None);
            };
            keys.insert(key);
        }
        let mut prepared = Vec::with_capacity(proposed.len());
        for word in proposed {
            let Some(pair) = exact_alert_word_lower(word)? else {
                return Ok(None);
            };
            prepared.push(pair);
        }
        Ok(Some(alert_words::select_new_alert_words(&keys, prepared)))
    }

    #[pyfunction]
    fn prepare_alert_word_removal_keys<'py>(
        words: &Bound<'py, PyAny>,
    ) -> PyResult<Option<Vec<Bound<'py, PyString>>>> {
        let candidates: Vec<_> = if let Ok(words) = words.cast_exact::<PyList>() {
            words.iter().collect()
        } else if let Ok(words) = words.cast_exact::<PyTuple>() {
            words.iter().collect()
        } else {
            return Ok(None);
        };
        let mut keys = Vec::with_capacity(candidates.len());
        for word in candidates {
            let Ok(word) = word.cast_into_exact::<PyString>() else {
                return Ok(None);
            };
            if let Ok(text) = word.to_str()
                && text.is_ascii()
            {
                keys.push(PyString::new(word.py(), &text.to_ascii_lowercase()));
            } else {
                // Preserve CPython's contextual Unicode behavior and lone surrogates.
                keys.push(word.call_method0("lower")?.cast_into_exact::<PyString>()?);
            }
        }
        Ok(Some(keys))
    }

    #[pyfunction]
    fn select_new_alert_words<'py>(
        existing: Vec<Bound<'py, PyString>>,
        words: &Bound<'py, PyAny>,
    ) -> PyResult<Vec<Bound<'py, PyString>>> {
        // Use the running Python version's Unicode lowercase rules while Django
        // and Rust share this operation.
        let lowercase =
            |word: &Bound<'py, PyString>| word.call_method0("lower")?.extract::<String>();
        let existing = existing
            .iter()
            .map(lowercase)
            .collect::<PyResult<HashSet<_>>>()?;
        let words = words
            .try_iter()?
            .map(|word| {
                let word = word?.cast_into::<PyString>()?;
                Ok((lowercase(&word)?, word))
            })
            .collect::<PyResult<Vec<_>>>()?;
        Ok(alert_words::select_new_alert_words(&existing, words))
    }

    #[pyfunction]
    fn delete_alert_words(
        cursor: &Bound<'_, PyAny>,
        user_id: i32,
        lowercase_words: &Bound<'_, PyList>,
    ) -> PyResult<()> {
        cursor.call_method1(
            "execute",
            (
                "DELETE FROM zulip.zerver_alertword
                 WHERE user_profile_id = %s AND lower(word) = ANY(%s::text[])",
                (user_id, lowercase_words),
            ),
        )?;
        Ok(())
    }

    #[pyfunction]
    fn delete_memcached_keys(py: Python<'_>, address: &str, keys: Vec<String>) -> PyResult<()> {
        let address: SocketAddr = address
            .parse()
            .map_err(|_| PyValueError::new_err("Expected an IP address and Memcached port"))?;
        py.detach(|| memcached::delete_keys(address, &keys))
            .map_err(|error| match error.kind() {
                io::ErrorKind::InvalidInput => PyValueError::new_err(error.to_string()),
                _ => PyConnectionError::new_err(error.to_string()),
            })
    }

    #[pyfunction]
    fn pick_colors<'py>(
        py: Python<'py>,
        used_colors: HashSet<String>,
        color_map: HashMap<i64, String>,
        recipient_ids: Vec<i64>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let result = PyDict::new(py);
        for (recipient_id, color) in
            stream_color::pick_colors(&used_colors, &color_map, recipient_ids)
        {
            result.set_item(recipient_id, color)?;
        }
        Ok(result)
    }
}
