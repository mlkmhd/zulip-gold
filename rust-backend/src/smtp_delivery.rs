use std::time::Duration;

use lettre::address::Envelope;
use lettre::transport::smtp::Error;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters, TlsVersion};
use lettre::transport::smtp::extension::{ClientId, Extension};
use tokio::time::{self, error::Elapsed};

#[derive(Clone)]
#[cfg_attr(feature = "native-email-worker", derive(serde::Deserialize))]
#[cfg_attr(feature = "native-email-worker", serde(deny_unknown_fields))]
#[cfg_attr(feature = "smtp-transport", derive(pyo3::FromPyObject))]
#[cfg_attr(feature = "smtp-transport", pyo3(from_item_all))]
pub(crate) struct SmtpSettings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) hello_name: String,
    pub(crate) timeout: f64,
    pub(crate) starttls: bool,
    pub(crate) implicit_tls: bool,
}

pub(crate) enum DeliveryError {
    Smtp(Error),
    Timeout,
    Authentication,
}

impl From<Error> for DeliveryError {
    fn from(error: Error) -> Self {
        Self::Smtp(error)
    }
}

impl From<Elapsed> for DeliveryError {
    fn from(_: Elapsed) -> Self {
        Self::Timeout
    }
}

pub(crate) async fn send(
    settings: SmtpSettings,
    timeout: Duration,
    envelope: Envelope,
    message: &[u8],
    credentials: Option<&Credentials>,
) -> Result<Option<AsyncSmtpConnection>, DeliveryError> {
    if credentials.is_some() && !settings.starttls && !settings.implicit_tls {
        return Err(DeliveryError::Authentication);
    }
    let hello_name = ClientId::Domain(settings.hello_name);
    let tls = if settings.starttls || settings.implicit_tls {
        Some(
            TlsParameters::builder(settings.host.clone())
                .set_min_tls_version(TlsVersion::Tlsv12)
                .build_native()?,
        )
    } else {
        None
    };
    let (wrapped_tls, starttls) = if settings.implicit_tls {
        (tls, None)
    } else {
        (None, tls)
    };
    let connection = time::timeout(
        timeout,
        AsyncSmtpConnection::connect_tokio1(
            (settings.host.as_str(), settings.port),
            Some(timeout),
            &hello_name,
            wrapped_tls,
            None,
        ),
    )
    .await?;
    let mut connection = match connection {
        Ok(connection) => connection,
        // Django also supports legacy servers which reject EHLO and accept HELO.
        Err(error) if matches!(error.status().map(u16::from), Some(500 | 502)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if let Some(tls) = starttls {
        time::timeout(timeout, connection.starttls(tls, &hello_name)).await??;
    }
    if let Some(credentials) = credentials {
        let response = time::timeout(
            timeout,
            connection.auth(&[Mechanism::Plain, Mechanism::Login], credentials),
        )
        .await?;
        if !response.is_ok_and(|response| response.has_code(235)) {
            return Err(DeliveryError::Authentication);
        }
    }
    if !message.is_ascii()
        && !connection
            .server_info()
            .supports_feature(Extension::EightBitMime)
    {
        return Ok(None);
    }

    time::timeout(timeout, connection.send(&envelope, message)).await??;
    Ok(Some(connection))
}
