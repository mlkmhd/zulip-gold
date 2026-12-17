use std::time::SystemTime;

use tokio_postgres::{Error, Transaction};

use super::{dm_recipient::group_recipient, form::Form, scheduled_attachments, scheduled_messages};
use crate::{
    client_defaults::default_read_by_sender,
    draft_text::normalize_body,
    markdown_emphasis::find_emphasis,
    markdown_upload::local_upload_path,
    scheduled_fields::ScheduledJob,
    scheduled_input::{self, ArgumentKind, ScheduledArgument},
};

// A paragraph with no links, HTML, emoji, mentions, attachments or block syntax.
// Only interpolate text that cannot introduce HTML or additional inline syntax.
fn plain(text: &str) -> bool {
    text.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, ' ' | ',' | '!' | '?' | '\'' | '،' | '؟' | '\u{200c}')
            || (('\u{0600}'..='\u{06ff}').contains(&ch) && ch.is_alphabetic())
    })
}

fn render(content: &str) -> Option<String> {
    let (body, punctuation) = content
        .strip_suffix('.')
        .map_or((content, ""), |s| (s, "."));
    if body.is_empty() || body.starts_with(' ') {
        return None;
    }
    if plain(body) {
        return Some(format!("<p>{content}</p>"));
    }
    for tag in ["strong", "em", "del"] {
        let Some(span) = find_emphasis(body, tag) else {
            continue;
        };
        if plain(span.before)
            && plain(span.text)
            && plain(span.after)
            && !span.text.starts_with(' ')
            && !span.text.ends_with(' ')
            && (span.before.is_empty() || span.before.ends_with(' '))
            && (span.after.is_empty() || span.after.starts_with(' '))
        {
            return Some(format!(
                "<p>{}<{tag}>{}</{tag}>{}{punctuation}</p>",
                span.before, span.text, span.after
            ));
        }
    }
    None
}

struct Body {
    content: String,
    html: String,
    upload: Option<String>,
}

impl Body {
    fn parse(raw: &str, max_length: usize) -> Option<Self> {
        let content = normalize_body(raw, max_length).ok()?.into_owned();
        if let Some(html) = render(&content) {
            return Some(Self {
                content,
                html,
                upload: None,
            });
        }
        let (label, url) = content
            .strip_prefix('[')?
            .strip_suffix(')')?
            .split_once("](")?;
        // Restrict uploads to simple, local document links without previews.
        let path = local_upload_path(url, None)?;
        if url.strip_prefix("/user_uploads/") != Some(path)
            || !path.is_ascii()
            || path.contains('%')
            || !(path.ends_with(".txt") || path.ends_with(".pdf"))
            || label.trim().is_empty()
            || label.trim() != label
            || !label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'-'))
        {
            return None;
        }
        let html = format!("<p><a href=\"{url}\">{label}</a></p>");
        let upload = Some(path.to_owned());
        Some(Self {
            content,
            html,
            upload,
        })
    }
}

pub(super) struct DirectWrite {
    pub id: Option<i64>,
    pub timestamp: Option<i64>,
    recipients: Option<Vec<i32>>,
    read_by_sender: Option<bool>,
    body: Option<Body>,
    max_length: usize,
}

impl DirectWrite {
    pub fn from_form(form: &Form, id: Option<i64>, max_length: usize) -> Option<Self> {
        if !form
            .ignored_parameters(&[
                "content",
                "to",
                "type",
                "scheduled_delivery_timestamp",
                "client",
                "read_by_sender",
            ])
            .is_empty()
            || (id.is_some()
                && (form.value("read_by_sender").is_some() || form.post_value("client").is_some()))
        {
            return None;
        }
        let timestamp = match form.value("scheduled_delivery_timestamp") {
            Some(_) => Some(scheduled_messages::timestamp(form)?),
            None if id.is_some() => None,
            None => return None,
        };
        let recipients = match (form.value("type"), form.value("to")) {
            (None, None) if id.is_some() => None,
            (Some("direct" | "private"), Some(raw)) | (None, Some(raw)) => {
                if id.is_none() && form.value("type").is_none() {
                    return None;
                }
                let ScheduledArgument::Recipients(ids) =
                    scheduled_input::parse(raw, ArgumentKind::Recipients)?
                else {
                    return None;
                };
                if ids.is_empty() {
                    return None;
                }
                Some(
                    ids.into_iter()
                        .map(i32::try_from)
                        .collect::<Result<Vec<_>, _>>()
                        .ok()?,
                )
            }
            _ => return None,
        };
        let read_by_sender = match form.value("read_by_sender") {
            Some(raw) => {
                let ScheduledArgument::Boolean(value) =
                    scheduled_input::parse(raw, ArgumentKind::Boolean)?
                else {
                    return None;
                };
                Some(value)
            }
            None => None,
        };
        let body = match form.value("content") {
            Some(content) => Some(Body::parse(content, max_length)?),
            None if id.is_some() && recipients.is_some() => None,
            None => return None,
        };
        Some(Self {
            id,
            timestamp,
            recipients,
            read_by_sender,
            body,
            max_length,
        })
    }

    // Before charging quota or publishing activity, decide whether the complete
    // request can be handled here. Hold an edit lock through validation and save.
    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        sender: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let mut members = self.recipients.clone().unwrap_or_default();
        if let Some(id) = self.id {
            let Some(job) = transaction
                .query_opt(
                    "SELECT m.failed, m.delivered, m.content, m.recipient_id, r.type
                 FROM zulip.zerver_scheduledmessage m
                 JOIN zulip.zerver_recipient r ON r.id = m.recipient_id
                 WHERE m.id = $1 AND m.sender_id = $2 AND m.realm_id = $3 AND m.delivery_type = 1
                 FOR NO KEY UPDATE OF m",
                    &[&id, &sender, &realm],
                )
                .await?
            else {
                return Ok(None);
            };
            if job.try_get::<_, i16>("type")? != 3
                || job.try_get::<_, bool>("delivered")?
                || (job.try_get::<_, bool>("failed")? && self.timestamp.is_none())
            {
                return Ok(None);
            }
            if self.body.is_none() {
                let previous: &str = job.try_get("content")?;
                if Body::parse(previous, self.max_length).is_none() {
                    return Ok(None);
                }
            }
            if self.recipients.is_none() {
                let recipient: i32 = job.try_get("recipient_id")?;
                members = transaction.query(
                    "SELECT user_profile_id FROM zulip.zerver_subscription WHERE recipient_id = $1",
                    &[&recipient],
                ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, _>>()?;
                if !members.contains(&sender) {
                    return Ok(None);
                }
            }
        }
        members.push(sender);
        members.sort_unstable();
        members.dedup();

        // Other policies require the complete guest visibility, group and
        // existing-conversation checks. Never infer a grant from a group name alone.
        let allowed = transaction
            .query_opt(
                "SELECT 1 FROM zulip.zerver_realm r
             JOIN zulip.zerver_userprofile u ON u.realm_id = r.id AND u.id = $1
             JOIN zulip.zerver_namedusergroup permission
               ON permission.usergroup_ptr_id = r.direct_message_permission_group_id
             JOIN zulip.zerver_namedusergroup initiator
               ON initiator.usergroup_ptr_id = r.direct_message_initiator_group_id
             WHERE r.id = $2 AND NOT r.deactivated AND u.role <> 600 AND NOT u.is_bot
               AND permission.is_system_group AND permission.realm_id = r.id
               AND permission.name = 'role:everyone'
               AND initiator.is_system_group AND initiator.realm_id = r.id
               AND initiator.name = 'role:everyone'
               AND NOT EXISTS (SELECT 1 FROM zulip.zerver_realmfilter WHERE realm_id = r.id)
               AND cardinality($3::int[]) = (
                   SELECT count(*) FROM zulip.zerver_userprofile
                   WHERE id = ANY($3) AND realm_id = r.id AND is_active AND NOT is_bot
               )",
                &[&sender, &realm, &members],
            )
            .await?
            .is_some();
        if !allowed {
            return Ok(None);
        }
        Ok(Some(Prepared {
            transaction,
            members,
            sender,
            realm,
        }))
    }
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    members: Vec<i32>,
    sender: i32,
    realm: i32,
}

impl Prepared<'_> {
    pub async fn save(
        self,
        request: &DirectWrite,
        client: i32,
        delivery: Option<SystemTime>,
    ) -> Result<Option<(i64, ScheduledJob)>, Error> {
        let tx = self.transaction;
        let Some(recipient) = group_recipient(&tx, &self.members).await? else {
            return Ok(None);
        };
        let id = if let Some(id) = request.id {
            let (content, rendered) = request
                .body
                .as_ref()
                .map(|body| (Some(&body.content), Some(&body.html)))
                .unwrap_or_default();
            tx.query_one(
                "UPDATE zulip.zerver_scheduledmessage
                 SET recipient_id = $1, sending_client_id = $2,
                     content = COALESCE($3, content), rendered_content = COALESCE($4, rendered_content),
                     scheduled_timestamp = COALESCE($5, scheduled_timestamp),
                     failure_message = CASE WHEN failed THEN NULL ELSE failure_message END,
                     failed = false
                 WHERE id = $6 AND sender_id = $7 AND delivery_type = 1 AND NOT delivered
                 RETURNING id",
                &[&recipient, &client, &content, &rendered, &delivery, &id, &self.sender],
            ).await?;
            id
        } else {
            let body = request.body.as_ref().expect("creation requires content");
            let read = match request.read_by_sender {
                Some(value) => value,
                None if self.members.len() == 1 => false,
                None => {
                    let row = tx
                        .query_one(
                            "SELECT name FROM zulip.zerver_client WHERE id = $1",
                            &[&client],
                        )
                        .await?;
                    default_read_by_sender(&row.try_get::<_, &str>(0)?.to_lowercase(), false)
                }
            };
            tx.query_one(
                "INSERT INTO zulip.zerver_scheduledmessage
                 (sender_id, recipient_id, realm_id, sending_client_id, subject, content, rendered_content,
                  scheduled_timestamp, request_timestamp, read_by_sender, delivery_type,
                  delivered, failed, has_attachment)
                 VALUES ($1, $2, $3, $4, chr(7), $5, $6, $7, clock_timestamp(), $8, 1, false, false, false)
                 RETURNING id",
                &[&self.sender, &recipient, &self.realm, &client, &body.content, &body.html, &delivery, &read],
            ).await?.try_get(0)?
        };
        if let Some(body) = &request.body
            && (request.id.is_some() || body.upload.is_some())
        {
            scheduled_attachments::sync(&tx, id, self.sender, self.realm, body.upload.as_deref())
                .await?;
        }
        let job = scheduled_messages::read_message(&tx, self.sender, id).await?;
        tx.commit().await?;
        Ok(Some((id, job)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_embeds_safe_local_document_urls() {
        let valid = Body::parse("[report](/user_uploads/1/a/report.pdf)", 500).unwrap();
        assert_eq!(valid.upload.as_deref(), Some("1/a/report.pdf"));
        for content in [
            "[doc](/user_uploads/a.txt?download=a.txt)",
            "[doc](/user_uploads/a.txt#\"onclick=\"a.txt)",
            "[doc](/user_uploads/../a.txt)",
            "[doc](/user_uploads/a%22.txt)",
            "[doc](/user_uploads/image.png)",
            "[<b>](/user_uploads/a.txt)",
            "[doc](https://example.com/user_uploads/a.txt)",
        ] {
            assert!(Body::parse(content, 500).is_none(), "{content}");
        }
    }

    #[test]
    fn only_renders_unambiguous_paragraphs() {
        assert_eq!(
            render("سلام **دنیا**."),
            Some("<p>سلام <strong>دنیا</strong>.</p>".into())
        );
        assert_eq!(render("An *edit*"), Some("<p>An <em>edit</em></p>".into()));
        assert_eq!(render("~~later~~"), Some("<p><del>later</del></p>".into()));
        for text in [
            "<script>",
            "a.b",
            "# heading",
            "* item",
            "[file](/user_uploads/x)",
            "a\nb",
            "a & b",
            "@**Me**",
            "**a *b***",
            ":smile:",
            "😀",
        ] {
            assert!(render(text).is_none(), "{text}");
        }
    }
}
