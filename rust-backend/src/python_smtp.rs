use std::error::Error as _;
use std::time::Duration;

use lettre::Address;
use lettre::address::Envelope;
use lettre::transport::smtp::Error;
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters, TlsVersion};
use lettre::transport::smtp::extension::{ClientId, Extension};
use pyo3::exceptions::{PyOSError, PyTimeoutError};
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use tokio::time::{self, error::Elapsed};

#[derive(FromPyObject)]
#[pyo3(from_item_all)]
pub(super) struct SmtpSettings {
    host: String,
    port: u16,
    hello_name: String,
    timeout: f64,
    starttls: bool,
    implicit_tls: bool,
}

enum DeliveryError {
    Smtp(Error),
    Timeout,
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

impl DeliveryError {
    fn into_python(self, py: Python<'_>) -> PyErr {
        let Self::Smtp(error) = self else {
            return PyTimeoutError::new_err("SMTP operation timed out");
        };
        if error.is_timeout() {
            return PyTimeoutError::new_err("SMTP operation timed out");
        }
        if let Some(code) = error.status() {
            let reply = error
                .source()
                .map_or_else(|| error.to_string(), ToString::to_string);
            return match py
                .import("smtplib")
                .and_then(|module| module.getattr("SMTPResponseException"))
                .and_then(|class| {
                    class.call1((u16::from(code), PyBytes::new(py, reply.as_bytes())))
                }) {
                Ok(instance) => PyErr::from_value(instance),
                Err(error) => error,
            };
        }
        if error.is_client() || error.is_response() {
            return match py
                .import("smtplib")
                .and_then(|module| module.getattr("SMTPException"))
                .and_then(|class| class.call1((error.to_string(),)))
            {
                Ok(instance) => PyErr::from_value(instance),
                Err(error) => error,
            };
        }
        PyOSError::new_err(error.to_string())
    }
}

async fn send(
    settings: SmtpSettings,
    timeout: Duration,
    envelope: Envelope,
    message: &[u8],
) -> Result<Option<AsyncSmtpConnection>, DeliveryError> {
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

#[pyfunction]
pub(super) fn deliver_smtp(
    py: Python<'_>,
    settings: SmtpSettings,
    sender: &str,
    recipient: &str,
    message: Py<PyBytes>,
) -> PyResult<Option<u8>> {
    let Ok(timeout) = Duration::try_from_secs_f64(settings.timeout) else {
        return Ok(None);
    };
    if timeout.is_zero()
        || !sender.is_ascii()
        || !recipient.is_ascii()
        || (settings.starttls && settings.implicit_tls)
        || settings.hello_name.is_empty()
        || settings
            .hello_name
            .bytes()
            .any(|byte| !byte.is_ascii_graphic())
    {
        return Ok(None);
    }
    let (Ok(sender), Ok(recipient)) = (sender.parse::<Address>(), recipient.parse::<Address>())
    else {
        return Ok(None);
    };
    let Ok(envelope) = Envelope::new(Some(sender), vec![recipient]) else {
        return Ok(None);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let message = message.as_bytes(py);
    py.detach(|| {
        runtime.block_on(async {
            let delivery = send(settings, timeout, envelope, message);
            tokio::pin!(delivery);
            let mut signals = time::interval(Duration::from_millis(100));
            let result = loop {
                tokio::select! {
                    biased;
                    result = &mut delivery => break result,
                    _ = signals.tick() => Python::attach(|py| py.check_signals())?,
                }
            };
            if let Some(mut connection) =
                result.map_err(|error| Python::attach(|py| error.into_python(py)))?
            {
                // Acknowledged DATA is already delivered even if the server drops QUIT.
                let _ = time::timeout(timeout.min(Duration::from_secs(1)), connection.quit()).await;
                Ok(Some(1))
            } else {
                Ok(None)
            }
        })
    })
}
