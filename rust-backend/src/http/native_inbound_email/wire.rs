//! Decode the envelope address and prepare the supported MIME message body.

mod html;

use std::{fmt::Write, sync::LazyLock};

use mailparse::{DispositionType, MailHeaderMap, ParsedMail, parse_mail};
use regex::Regex;

use crate::draft_text::{is_python_whitespace, normalize_topic};

const MAX_TOPIC_LENGTH: usize = 60;
const MAX_ATTACHMENTS: usize = 64;
const TRUNCATED: &str = "\n[message truncated]";

static REPLY_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)([\[\(] *)?\b(RE|AW|SV|FWD?) *(\[\d+\])?([-:;)\]][ :;\])-]*|$)|\]+ *$")
        .expect("valid reply prefix")
});
static FORWARD_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([\[\(] *)?\bFWD? *([-:;)\]][ :;\])-]*|$)").expect("valid forward prefix")
});

#[derive(Default)]
pub(super) struct AddressOptions {
    show_sender: bool,
    include_quotes: bool,
    include_footer: bool,
    prefer_html: bool,
}

pub(super) fn channel_address<'a>(
    pattern: &str,
    address: &'a str,
) -> Option<(&'a str, AddressOptions)> {
    let local = gateway_payload(pattern, address)?;
    let mut options = AddressOptions::default();
    let mut labels = local.split(['.', '+']).filter(|part| {
        match *part {
            "show-sender" => options.show_sender = true,
            "include-quotes" => options.include_quotes = true,
            "include-footer" => options.include_footer = true,
            "prefer-text" => options.prefer_html = false,
            "prefer-html" => options.prefer_html = true,
            _ => return true,
        }
        false
    });
    let first = labels.next()?;
    let token = labels.next().unwrap_or(first);
    if labels.next().is_some() || !valid_token(token) {
        return None;
    }
    Some((token, options))
}

fn gateway_payload<'a>(pattern: &str, address: &'a str) -> Option<&'a str> {
    if address.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return None;
    }
    let (pattern, expected_domain) = pattern.rsplit_once('@')?;
    let (local, domain) = address.rsplit_once('@')?;
    if local.contains('@') || !domain.eq_ignore_ascii_case(expected_domain) {
        return None;
    }
    let (prefix, suffix) = pattern.split_once("%s")?;
    local.strip_prefix(prefix)?.strip_suffix(suffix)
}

pub(super) fn missed_message_token<'a>(pattern: &str, address: &'a str) -> Option<&'a str> {
    let token = gateway_payload(pattern, address)?;
    valid_token(token.strip_prefix("mm")?).then_some(token)
}

fn valid_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InvalidMessage {
    Malformed,
    MissingBody,
    UnsupportedMime,
    TooLong,
}

pub(super) struct Attachment {
    pub filename: String,
    pub mime: String,
    pub data: Vec<u8>,
}

pub(super) struct Email<'a> {
    mail: ParsedMail<'a>,
    options: AddressOptions,
}

impl<'a> Email<'a> {
    pub(super) fn parse(raw: &'a [u8], options: AddressOptions) -> Result<Self, InvalidMessage> {
        let mail = parse_mail(raw).map_err(|_| InvalidMessage::Malformed)?;
        Ok(Self { mail, options })
    }

    pub(super) fn auto_submitted(&self) -> bool {
        self.mail
            .headers
            .get_first_value("Auto-Submitted")
            .is_some_and(|value| matches!(value.trim(), "auto-replied" | "auto-generated"))
    }

    pub(super) fn prepare_reply(
        &self,
        limit: usize,
        attachments: &str,
    ) -> Result<String, InvalidMessage> {
        let body = self.body(false, !attachments.is_empty())?;
        rendered_body("", without_footer(&body), attachments, limit)
    }

    pub(super) fn attachments(&self) -> Result<Vec<Attachment>, InvalidMessage> {
        let mut attachments = Vec::new();
        for part in self.mail.parts() {
            let disposition = part.get_content_disposition();
            let filename = disposition
                .params
                .get("filename")
                .or_else(|| part.ctype.params.get("name"));
            if let Some(filename) = filename {
                if !part.subparts.is_empty() || attachments.len() == MAX_ATTACHMENTS {
                    return Err(InvalidMessage::UnsupportedMime);
                }
                let data = part.get_body_raw().map_err(|_| InvalidMessage::Malformed)?;
                attachments.push(Attachment {
                    filename: filename.clone(),
                    mime: part.ctype.mimetype.clone(),
                    data,
                });
            } else if disposition.disposition == DispositionType::Attachment {
                return Err(InvalidMessage::UnsupportedMime);
            }
        }
        Ok(attachments)
    }

    pub(super) fn prepare(
        &self,
        empty_topic: bool,
        default_topic: &str,
        attachments: &str,
        limit: usize,
    ) -> Result<(String, String), InvalidMessage> {
        let header = self
            .mail
            .headers
            .get_first_value("Subject")
            .unwrap_or_default();
        let stripped = REPLY_PREFIX.replace_all(&header, "");
        let subject: String = stripped
            .trim_matches(is_python_whitespace)
            .chars()
            .filter(|ch| {
                let codepoint = *ch as u32;
                !ch.is_control()
                    && !(0xfdd0..=0xfdef).contains(&codepoint)
                    && (codepoint & 0xffff) < 0xfffe
            })
            .collect();
        let topic = if empty_topic {
            ""
        } else if subject.is_empty() {
            default_topic
        } else {
            &subject
        };
        let topic = normalize_topic(topic, MAX_TOPIC_LENGTH)
            .ok_or(InvalidMessage::Malformed)?
            .into_owned();

        let include_quotes = self.options.include_quotes || FORWARD_PREFIX.is_match(&header);
        let body = self.body(include_quotes, !attachments.is_empty())?;
        let body = if self.options.include_footer {
            body.as_str()
        } else {
            without_footer(&body)
        };
        let mut content = String::new();
        if self.options.show_sender {
            let from = self
                .mail
                .headers
                .get_first_value("From")
                .unwrap_or_default();
            let from = from.replace(['\r', '\n', '\0'], "");
            writeln!(content, "**From:** {from}").expect("writing to String");
        }
        if empty_topic || subject.chars().count() > MAX_TOPIC_LENGTH {
            writeln!(content, "**Subject:** {subject}").expect("writing to String");
        }
        if !content.is_empty() {
            content.push('\n');
        }
        rendered_body(&content, body, attachments, limit).map(|content| (topic, content))
    }

    fn body(&self, include_quotes: bool, with_attachments: bool) -> Result<String, InvalidMessage> {
        let mut plain = None;
        let mut html_part = None;
        for part in self.mail.parts() {
            let disposition = part.get_content_disposition();
            if disposition.disposition == DispositionType::Attachment
                || disposition.params.contains_key("filename")
                || part.ctype.params.contains_key("name")
            {
                if with_attachments {
                    continue;
                }
                return Err(InvalidMessage::UnsupportedMime);
            }
            match part.ctype.mimetype.as_str() {
                "text/plain" => {
                    plain.get_or_insert(part);
                }
                "text/html" => {
                    html_part.get_or_insert(part);
                }
                "multipart/alternative" | "multipart/mixed" | "multipart/related" => {}
                _ => return Err(InvalidMessage::UnsupportedMime),
            }
        }
        let mut parts = [plain, html_part];
        if self.options.prefer_html {
            parts.swap(0, 1);
        }
        for part in parts.into_iter().flatten() {
            let decoded = decode_body(part)?
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\0', "");
            let body = if part.ctype.mimetype == "text/html" {
                html::markdown(&decoded, include_quotes).ok_or(InvalidMessage::UnsupportedMime)?
            } else if include_quotes {
                decoded
            } else {
                without_trailing_quotes(&decoded).to_owned()
            };
            if !body.is_empty() {
                return Ok(body);
            }
        }
        if with_attachments {
            Ok(String::new())
        } else {
            Err(InvalidMessage::MissingBody)
        }
    }
}

fn rendered_body(
    preamble: &str,
    body: &str,
    attachments: &str,
    limit: usize,
) -> Result<String, InvalidMessage> {
    let body = if body.trim_matches(is_python_whitespace).is_empty() {
        "(No email body)"
    } else {
        body
    };
    let mut content = preamble.to_owned();
    let remaining = limit
        .checked_sub(content.chars().count() + attachments.chars().count())
        .ok_or(InvalidMessage::TooLong)?;
    if body.chars().count() > remaining {
        let keep = remaining
            .checked_sub(TRUNCATED.chars().count())
            .ok_or(InvalidMessage::TooLong)?;
        content.extend(body.chars().take(keep));
        content.push_str(TRUNCATED);
    } else {
        content.push_str(body);
    }
    content.push_str(attachments);
    if content.trim_matches(is_python_whitespace).is_empty() {
        return Err(InvalidMessage::MissingBody);
    }
    Ok(content)
}

fn decode_body(part: &ParsedMail<'_>) -> Result<String, InvalidMessage> {
    let bytes = part.get_body_raw().map_err(|_| InvalidMessage::Malformed)?;
    match part
        .ctype
        .params
        .get("charset")
        .map(|charset| charset.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("us-ascii" | "ascii") => Ok(bytes
            .into_iter()
            .filter(u8::is_ascii)
            .map(char::from)
            .collect()),
        Some("utf-8" | "utf8") => Ok(bytes.utf8_chunks().map(|chunk| chunk.valid()).collect()),
        Some("iso-8859-1" | "latin-1" | "latin1") => {
            Ok(bytes.into_iter().map(char::from).collect())
        }
        _ => Err(InvalidMessage::UnsupportedMime),
    }
}

fn without_trailing_quotes(body: &str) -> &str {
    let mut start = body.len();
    let mut quote = false;
    while let Some((before, line)) = body[..start].rsplit_once('\n') {
        let line = line.trim_matches(is_python_whitespace);
        if line.starts_with('>') {
            quote = true;
        } else if !line.is_empty() {
            if quote && line.starts_with("On ") && line.ends_with(" wrote:") {
                start = before.len();
            }
            break;
        }
        start = before.len();
    }
    if quote { &body[..start] } else { body }
}

fn without_footer(body: &str) -> &str {
    let mut offset = 0;
    let mut markers = body.split_inclusive('\n').filter_map(|line| {
        let index = offset;
        offset += line.len();
        (line.trim_matches(is_python_whitespace) == "--").then_some(index)
    });
    if let Some(start) = markers.next()
        && markers.next().is_none()
    {
        return body[..start].trim_matches(is_python_whitespace);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_notification_tokens_and_suppresses_automatic_replies() {
        let pattern = "inbound-%s@inbox.example.test";
        let token = "mm0123456789abcdef0123456789abcdef";
        let address = format!("inbound-{token}@inbox.example.test");
        assert_eq!(missed_message_token(pattern, &address), Some(token));
        assert!(channel_address(pattern, &address).is_none());
        assert!(
            missed_message_token(
                pattern,
                &format!("inbound-{token}.show-sender@inbox.example.test")
            )
            .is_none()
        );
        let automatic = Email::parse(
            b"Auto-Submitted: auto-replied\nSubject: Out of office\n\nReturning tomorrow",
            AddressOptions::default(),
        )
        .ok()
        .unwrap();
        assert!(automatic.auto_submitted());
        let reply = Email::parse(
            b"Subject: Re: A message\n\nResponding now\n\n> An older message",
            AddressOptions::default(),
        )
        .ok()
        .unwrap();
        assert!(!reply.auto_submitted());
        assert_eq!(
            reply.prepare_reply(10_000, "").unwrap().trim(),
            "Responding now"
        );
    }

    #[test]
    fn envelope_preserves_the_token_and_options() {
        let token = "0123456789abcdef0123456789abcdef";
        let pattern = "channel-%s@inbox.example.test";
        let address =
            format!("channel-ops.{token}+show-sender.prefer-html+prefer-text@INBOX.EXAMPLE.TEST");
        let (decoded, options) = channel_address(pattern, &address).unwrap();
        assert_eq!(decoded, token);
        assert!(options.show_sender);
        assert!(!options.prefer_html);
        assert!(channel_address(pattern, &format!("channel-{token}@other.example.test")).is_none());
        assert!(
            channel_address(
                pattern,
                &format!("channel-ops.{token}.unknown@inbox.example.test")
            )
            .is_none()
        );
    }

    #[test]
    fn decodes_utf8_subject_and_strips_trailing_reply_and_signature() {
        let raw = b"From: Meeting Robot <robot@example.test>\r\n\
            Subject: =?UTF-8?Q?Re=3A_=43=61=66=C3=A9?=\r\n\
            Content-Type: text/plain; charset=UTF-8\r\n\
            Content-Transfer-Encoding: quoted-printable\r\n\r\n\
            The =63=61=66=C3=A9 is open.\r\n-- \r\nA signature\r\n\r\nOn Monday someone wrote:\r\n> An older email";
        let email = Email::parse(
            raw,
            AddressOptions {
                show_sender: true,
                ..Default::default()
            },
        )
        .ok()
        .unwrap();
        let (topic, content) = email
            .prepare(false, "Email with no subject", "", 10_000)
            .unwrap();
        assert_eq!(topic, "Café");
        assert_eq!(
            content,
            "**From:** Meeting Robot <robot@example.test>\n\nThe café is open."
        );
        let (topic, content) = email
            .prepare(true, "Email with no subject", "", 10_000)
            .unwrap();
        assert_eq!(topic, "");
        assert!(content.contains("**Subject:** Café"));
    }

    #[test]
    fn converts_html_mail_and_skips_quoted_or_hidden_elements() {
        let raw = b"Subject: A reply\nContent-Type: text/html; charset=UTF-8\n\n\
            <p>New <strong>reply</strong>. <a href='https://example.test/notes'>Notes</a></p>\
            <script>hidden source</script><div class='gmail_quote'>Older email</div>\
            <p><a href='javascript:alert(1)'>Unlinked</a></p>";
        let email = Email::parse(raw, AddressOptions::default()).ok().unwrap();
        let (_, content) = email
            .prepare(false, "Email with no subject", "", 10_000)
            .unwrap();
        assert_eq!(
            content,
            "New **reply**. [Notes](https://example.test/notes)\n\nUnlinked"
        );

        let email = Email::parse(
            raw,
            AddressOptions {
                include_quotes: true,
                ..Default::default()
            },
        )
        .ok()
        .unwrap();
        let (_, content) = email
            .prepare(false, "Email with no subject", "", 10_000)
            .unwrap();
        assert!(content.contains("Older email"));
    }

    #[test]
    fn selects_the_preferred_multipart_alternative() {
        let raw = b"Subject: Two alternatives\nContent-Type: multipart/alternative; boundary=alternative\n\n\
            --alternative\nContent-Type: text/plain\n\nPlain alternative\n\
            --alternative\nContent-Type: text/html\n\n<p><strong>HTML alternative</strong></p>\n\
            --alternative--\n";
        let plain = Email::parse(raw, AddressOptions::default()).ok().unwrap();
        let html = Email::parse(
            raw,
            AddressOptions {
                prefer_html: true,
                ..Default::default()
            },
        )
        .ok()
        .unwrap();
        assert_eq!(
            plain
                .prepare(false, "Email with no subject", "", 10_000)
                .unwrap()
                .1
                .trim(),
            "Plain alternative",
        );
        assert_eq!(
            html.prepare(false, "Email with no subject", "", 10_000)
                .unwrap()
                .1,
            "**HTML alternative**",
        );
    }

    #[test]
    fn notification_replies_currently_require_plain_or_html_body_parts() {
        let raw = b"Subject: An attachment\nContent-Type: text/plain; name=file.txt\n\nHello";
        let email = Email::parse(raw, AddressOptions::default()).ok().unwrap();
        assert_eq!(
            email.prepare_reply(10_000, ""),
            Err(InvalidMessage::UnsupportedMime)
        );
    }

    #[test]
    fn decodes_an_attachment_and_reserves_room_for_its_link() {
        let raw = b"Subject: Document\nContent-Type: multipart/mixed; boundary=file\n\n\
            --file\nContent-Type: text/plain\n\nThis is a long enough body to be truncated.\n\
            --file\nContent-Type: text/plain; name=report.txt\n\
            Content-Disposition: attachment; filename=report.txt\n\
            Content-Transfer-Encoding: base64\n\nRmlsZSBieXRlcy4K\n--file--\n";
        let email = Email::parse(raw, AddressOptions::default()).ok().unwrap();
        let files = email.attachments().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "report.txt");
        assert_eq!(files[0].mime, "text/plain");
        assert_eq!(files[0].data, b"File bytes.\n");
        let links = "\n\n[report.txt](/user_uploads/1/42/file/report.txt)";
        let (topic, content) = email
            .prepare(false, "Email with no subject", links, 70)
            .unwrap();
        assert_eq!(topic, "Document");
        assert!(content.contains(TRUNCATED));
        assert!(content.ends_with(links));
        assert_eq!(content.chars().count(), 70);
        assert!(email.prepare_reply(70, links).unwrap().ends_with(links));
    }
}
