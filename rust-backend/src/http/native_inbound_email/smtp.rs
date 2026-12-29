//! Receive channel email over SMTP from a local mail relay.

use std::{
    fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mailin::{Action, Handler, Response, SessionBuilder, response};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};

use super::{Delivery, DeliveryError, Envelope, MAX_EMAIL_BYTES, RelayConfig, deliver, wire};
use crate::http::{ActivityConfig, ChannelEmailConfig, RateLimitConfig, ScheduledWriteConfig};

const MAX_CONNECTIONS: usize = 24;
const MAX_LINE: u64 = 4096;
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const SESSION_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    listen: SocketAddr,
    server_name: String,
    tls: Option<TlsPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsPolicy {
    certificate_pem: String,
    private_key_pem: String,
}

impl TlsPolicy {
    fn acceptor(&self) -> Result<tokio_native_tls::TlsAcceptor, DeliveryError> {
        let identity = native_tls::Identity::from_pkcs8(
            self.certificate_pem.as_bytes(),
            self.private_key_pem.as_bytes(),
        )?;
        let mut builder = native_tls::TlsAcceptor::builder(identity);
        builder.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
        Ok(tokio_native_tls::TlsAcceptor::from(builder.build()?))
    }
}

struct Runtime {
    database: String,
    scheduled: ScheduledWriteConfig,
    broker_url: String,
    shards: u32,
    routing: Option<PathBuf>,
    gateway: ChannelEmailConfig,
    redis_url: String,
    redis_key_prefix: String,
    rate_limit_rules: String,
    locale: Option<PathBuf>,
    attachment_storage: Option<PathBuf>,
}

impl Runtime {
    async fn receive(&self, message: Message) -> Response {
        // SMTP can repeat DATA if the relay did not receive the previous reply.
        let mut fingerprint = Sha256::new();
        fingerprint.update(message.sender.as_bytes());
        fingerprint.update([0]);
        fingerprint.update(&message.bytes);
        let delivery_id = format!("smtp-{}", URL_SAFE_NO_PAD.encode(fingerprint.finalize()));
        let envelope = Envelope {
            recipient: &message.recipient,
            delivery_id: &delivery_id,
        };
        let relay = RelayConfig {
            broker: ActivityConfig {
                url: &self.broker_url,
                shards: self.shards,
                tornado_routing_file: self.routing.as_deref(),
            },
            gateway: &self.gateway,
            rate_limit: RateLimitConfig {
                url: &self.redis_url,
                key_prefix: &self.redis_key_prefix,
                rules: &self.rate_limit_rules,
                client_ip_source: crate::http::ClientIpSource::Unspecified,
                debug_rate_limiting: false,
            },
            locale: self.locale.as_deref(),
            attachment_storage: self.attachment_storage.as_deref(),
        };
        match deliver(
            &self.database,
            &self.scheduled,
            relay,
            envelope,
            &message.bytes,
        )
        .await
        {
            Ok(Delivery::Accepted) => response::OK,
            Ok(Delivery::Rejected) => {
                Response::custom(550, "This message cannot be delivered".into())
            }
            Ok(Delivery::RateLimited) => Response::custom(451, "Delivery limit reached".into()),
            Err(error) => {
                eprintln!("SMTP channel email delivery failed: {error}");
                Response::custom(451, "Delivery temporarily unavailable".into())
            }
        }
    }
}

pub async fn watch(
    database: &str,
    scheduled: &ScheduledWriteConfig,
    relay: RelayConfig<'_>,
    policy: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), DeliveryError> {
    relay.gateway.validate()?;
    let policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
    if policy.server_name.is_empty()
        || policy.server_name.len() > 253
        || !policy
            .server_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-.".contains(&byte))
    {
        return Err("Invalid SMTP server name".into());
    }
    let tls = policy.tls.as_ref().map(TlsPolicy::acceptor).transpose()?;
    let listener = TcpListener::bind(policy.listen).await?;
    let mut builder = SessionBuilder::new(policy.server_name);
    if tls.is_some() {
        builder.enable_start_tls();
    }
    let runtime = Arc::new(Runtime {
        database: database.to_owned(),
        scheduled: scheduled.clone(),
        broker_url: relay.broker.url.to_owned(),
        shards: relay.broker.shards,
        routing: relay.broker.tornado_routing_file.map(Path::to_path_buf),
        gateway: relay.gateway.clone(),
        redis_url: relay.rate_limit.url.to_owned(),
        redis_key_prefix: relay.rate_limit.key_prefix.to_owned(),
        rate_limit_rules: relay.rate_limit.rules.to_owned(),
        locale: relay.locale.map(Path::to_path_buf),
        attachment_storage: relay.attachment_storage.map(Path::to_path_buf),
    });
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut sessions = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = sessions.join_next(), if !sessions.is_empty() => {},
            accepted = listener.accept() => {
                let (mut socket, remote) = accepted?;
                let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                    let _ = timeout(IO_TIMEOUT, socket.write_all(b"421 SMTP temporarily busy\r\n")).await;
                    continue;
                };
                let runtime = Arc::clone(&runtime);
                let builder = builder.clone();
                let tls = tls.clone();
                sessions.spawn(async move {
                    let _slot = slot;
                    let _ = timeout(
                        SESSION_TIMEOUT,
                        session(Box::new(socket), remote, builder, runtime, tls),
                    )
                    .await;
                });
            }
        }
    }
    sessions.shutdown().await;
    Ok(())
}

struct Message {
    sender: String,
    recipient: String,
    bytes: Vec<u8>,
}

enum Received {
    Message(Message),
    TooLarge,
}

struct RecipientHandler {
    pattern: String,
    has_recipient: bool,
    message: Option<Message>,
    complete: Arc<Mutex<Option<Received>>>,
}

impl Handler for RecipientHandler {
    fn mail(&mut self, _ip: std::net::IpAddr, _domain: &str, _from: &str) -> Response {
        self.has_recipient = false;
        self.message = None;
        response::OK
    }

    fn rcpt(&mut self, to: &str) -> Response {
        if to.len() > 254
            || (wire::channel_address(&self.pattern, to).is_none()
                && wire::missed_message_token(&self.pattern, to).is_none())
        {
            return Response::custom(550, "Unknown Zulip delivery address".into());
        }
        if self.has_recipient {
            return Response::custom(452, "Use a separate message for each recipient".into());
        }
        self.has_recipient = true;
        response::OK
    }

    fn data_start(&mut self, _domain: &str, from: &str, _is_8bit: bool, to: &[String]) -> Response {
        let [recipient] = to else {
            return Response::custom(554, "A single Zulip delivery address is required".into());
        };
        self.message = Some(Message {
            sender: from.to_owned(),
            recipient: recipient.clone(),
            bytes: Vec::new(),
        });
        response::OK
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(message) = self.message.as_mut() {
            if message.bytes.len() + bytes.len() <= MAX_EMAIL_BYTES {
                message.bytes.extend_from_slice(bytes);
            } else {
                self.message = None;
            }
        }
        Ok(())
    }

    fn data_end(&mut self) -> Response {
        let received = self
            .message
            .take()
            .map_or(Received::TooLarge, Received::Message);
        *self.complete.lock().expect("SMTP delivery slot") = Some(received);
        response::OK
    }
}

trait SmtpStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SmtpStream for T {}

async fn session(
    socket: Box<dyn SmtpStream>,
    remote: SocketAddr,
    builder: SessionBuilder,
    runtime: Arc<Runtime>,
    tls: Option<tokio_native_tls::TlsAcceptor>,
) -> io::Result<()> {
    let complete = Arc::new(Mutex::new(None));
    let mut session = builder.build(
        remote.ip(),
        RecipientHandler {
            pattern: runtime.gateway.pattern.clone(),
            has_recipient: false,
            message: None,
            complete: Arc::clone(&complete),
        },
    );
    let mut stream = BufReader::new(socket);
    reply(stream.get_mut(), &session.greeting()).await?;
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        let read = timeout(
            IO_TIMEOUT,
            (&mut stream)
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line),
        )
        .await??;
        if read == 0 {
            return Ok(());
        }
        if read as u64 > MAX_LINE {
            reply(
                stream.get_mut(),
                &Response::custom(500, "SMTP line is too long".into()),
            )
            .await?;
            return Ok(());
        }
        let response = session.process(&line);
        let delivery = complete.lock().expect("SMTP delivery slot").take();
        let response = match delivery {
            Some(Received::Message(message)) => runtime.receive(message).await,
            Some(Received::TooLarge) => response::NO_STORAGE,
            None => response,
        };
        if response.action != Action::NoReply {
            reply(stream.get_mut(), &response).await?;
        }
        match response.action {
            Action::UpgradeTls => {
                let Some(acceptor) = tls.as_ref() else {
                    return Ok(());
                };
                if !stream.buffer().is_empty() {
                    return Ok(());
                }
                let secured = timeout(IO_TIMEOUT, acceptor.accept(stream.into_inner()))
                    .await?
                    .map_err(io::Error::other)?;
                stream = BufReader::new(Box::new(secured));
                session.tls_active();
            }
            Action::Close => return Ok(()),
            Action::Reply | Action::NoReply => {}
        }
    }
}

async fn reply(stream: &mut Box<dyn SmtpStream>, response: &Response) -> io::Result<()> {
    let mut bytes = Vec::new();
    response.write_to(&mut bytes)?;
    timeout(IO_TIMEOUT, stream.write_all(&bytes)).await?
}
