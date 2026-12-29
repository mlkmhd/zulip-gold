//! Poll a TLS IMAP mailbox for channel email and notification replies.

use std::{fs, io, path::Path, time::Duration};

use async_imap::{Client, Session};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_lite::{StreamExt, pin};
use mailparse::{MailAddr, MailHeaderMap, addrparse_header};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{net::TcpStream, time::timeout};

use crate::{http::ScheduledWriteConfig, postgres_connection};

use super::{Delivery, DeliveryError, Envelope, MAX_EMAIL_BYTES, RelayConfig, deliver, wire};

const MAX_MESSAGES: usize = 64;
const SEARCH_WINDOW: usize = 256;
const IMAP_TIMEOUT: Duration = Duration::from_secs(120);
const RECIPIENT_HEADERS: &[&str] = &[
    "X-Gm-Original-To",
    "Delivered-To",
    "Envelope-To",
    "Resent-To",
    "Resent-CC",
    "To",
    "CC",
];

type Mailbox = Session<tokio_native_tls::TlsStream<TcpStream>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    server: String,
    port: u16,
    username: String,
    password: String,
    folder: String,
    certificate_authority_pem: Option<String>,
}

impl Policy {
    fn read(path: &Path) -> Result<Self, DeliveryError> {
        let policy: Self = serde_json::from_slice(&fs::read(path)?)?;
        if policy.port == 0
            || [
                &policy.server,
                &policy.username,
                &policy.password,
                &policy.folder,
            ]
            .iter()
            .any(|value| value.is_empty() || value.chars().any(char::is_control))
            || policy.server.bytes().any(|byte| byte.is_ascii_whitespace())
        {
            return Err("Invalid channel email IMAP configuration".into());
        }
        Ok(policy)
    }

    fn mailbox_key(&self) -> String {
        let mut identity = Sha256::new();
        identity.update(self.server.to_ascii_lowercase());
        identity.update(self.port.to_be_bytes());
        for value in [&self.username, &self.folder] {
            identity.update([0]);
            identity.update(value.as_bytes());
        }
        URL_SAFE_NO_PAD.encode(identity.finalize())
    }

    async fn connect(&self) -> Result<Mailbox, DeliveryError> {
        let mut tls = native_tls::TlsConnector::builder();
        tls.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
        if let Some(pem) = self.certificate_authority_pem.as_ref() {
            tls.add_root_certificate(native_tls::Certificate::from_pem(pem.as_bytes())?);
        }
        let stream = TcpStream::connect((self.server.as_str(), self.port)).await?;
        let stream = tokio_native_tls::TlsConnector::from(tls.build()?)
            .connect(&self.server, stream)
            .await?;
        let mut client = Client::new(stream);
        if client.read_response().await?.is_none() {
            return Err("Could not read the channel email IMAP greeting".into());
        }
        client
            .login(&self.username, &self.password)
            .await
            .map_err(|_| {
                io::Error::other("Could not authenticate to the channel email IMAP server").into()
            })
    }
}

pub async fn poll(
    database: &str,
    scheduled: &ScheduledWriteConfig,
    relay: RelayConfig<'_>,
    policy: &Path,
) -> Result<usize, DeliveryError> {
    relay.gateway.validate().map_err(io::Error::other)?;
    let policy = Policy::read(policy)?;
    let mailbox_key = policy.mailbox_key();
    let database_config = postgres_connection::local_config(database, "native channel email IMAP")
        .map_err(|error| error.to_string())?;
    let lock_connection = postgres_connection::open(&database_config, false).await?;
    let lease: bool = lock_connection
        .query_one(
            "SELECT pg_try_advisory_lock(hashtextextended($1,42017))",
            &[&mailbox_key],
        )
        .await?
        .try_get(0)?;
    if !lease {
        return Ok(0);
    }
    timeout(
        IMAP_TIMEOUT,
        poll_mailbox(database, scheduled, relay, policy, &mailbox_key),
    )
    .await?
}

async fn poll_mailbox(
    database: &str,
    scheduled: &ScheduledWriteConfig,
    relay: RelayConfig<'_>,
    policy: Policy,
    mailbox_key: &str,
) -> Result<usize, DeliveryError> {
    let mut mailbox = policy.connect().await?;
    let capabilities = mailbox.capabilities().await?;
    if !capabilities.has_str("UIDPLUS") && !capabilities.has_str("IMAP4rev2") {
        return Err("Channel email IMAP requires UID EXPUNGE support".into());
    }
    let selected = mailbox.select(&policy.folder).await?;
    let validity = selected
        .uid_validity
        .ok_or("Channel email IMAP mailbox has no UID validity")?;
    let mut pending = Vec::new();
    for start in (1..=selected.exists).step_by(SEARCH_WINDOW) {
        let end = start
            .saturating_add(SEARCH_WINDOW as u32 - 1)
            .min(selected.exists);
        let mut messages: Vec<_> = mailbox
            .uid_search(format!("{start}:{end} UNDELETED"))
            .await?
            .into_iter()
            .collect();
        messages.sort_unstable();
        pending.extend(messages.into_iter().take(MAX_MESSAGES - pending.len()));
        if pending.len() == MAX_MESSAGES {
            break;
        }
    }
    let mut delivered = 0;
    for uid in pending {
        if let Some(raw) = fetch_message(&mut mailbox, uid).await?
            && let Some(recipient) = recipient(&relay.gateway.pattern, &raw)
        {
            let delivery_id = format!("imap-{mailbox_key}-{validity}-{uid}");
            let envelope = Envelope {
                recipient: &recipient,
                delivery_id: &delivery_id,
            };
            match deliver(database, scheduled, relay, envelope, &raw).await? {
                Delivery::Accepted => delivered += 1,
                Delivery::Rejected => {}
                Delivery::RateLimited => return Err("Channel email delivery limit reached".into()),
            }
        }
        delete_message(&mut mailbox, uid).await?;
    }
    mailbox.logout().await?;
    Ok(delivered)
}

async fn delete_message(mailbox: &mut Mailbox, uid: u32) -> Result<(), DeliveryError> {
    let uid = uid.to_string();
    {
        let result = mailbox.uid_store(&uid, "+FLAGS.SILENT (\\Deleted)").await?;
        pin!(result);
        while let Some(result) = result.next().await {
            result?;
        }
    }
    let result = mailbox.uid_expunge(&uid).await?;
    pin!(result);
    while let Some(result) = result.next().await {
        result?;
    }
    Ok(())
}

async fn fetch_message(mailbox: &mut Mailbox, uid: u32) -> Result<Option<Vec<u8>>, DeliveryError> {
    let result = mailbox
        .uid_fetch(
            uid.to_string(),
            format!("(UID RFC822.SIZE BODY.PEEK[]<0.{}>)", MAX_EMAIL_BYTES + 1),
        )
        .await?;
    pin!(result);
    let mut message = None;
    while let Some(response) = result.next().await {
        let response = response?;
        if response.uid == Some(uid) {
            let body = response
                .body()
                .ok_or("Channel email IMAP response has no message body")?;
            let size = response
                .size
                .ok_or("Channel email IMAP response has no message size")?;
            if size as usize <= MAX_EMAIL_BYTES {
                if body.len() != size as usize {
                    return Err("Incomplete channel email IMAP message".into());
                }
                message = Some(body.to_vec());
            }
        }
    }
    Ok(message)
}

fn recipient(pattern: &str, raw: &[u8]) -> Option<String> {
    let (headers, _) = mailparse::parse_headers(raw).ok()?;
    let matches = |address: &str| {
        address.len() <= 254
            && (wire::channel_address(pattern, address).is_some()
                || wire::missed_message_token(pattern, address).is_some())
    };
    for header in RECIPIENT_HEADERS {
        for value in headers.get_all_headers(header) {
            if let Ok(addresses) = addrparse_header(value) {
                for address in addresses.iter() {
                    match address {
                        MailAddr::Single(address) if matches(&address.addr) => {
                            return Some(address.addr.clone());
                        }
                        MailAddr::Group(group) => {
                            if let Some(address) =
                                group.addrs.iter().find(|address| matches(&address.addr))
                            {
                                return Some(address.addr.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    None
}
