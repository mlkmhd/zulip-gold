use std::error::Error as _;
use std::time::Duration;

use lettre::Address;
use lettre::address::Envelope;
use pyo3::exceptions::{PyOSError, PyTimeoutError};
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use tokio::time;

use crate::smtp_delivery::{DeliveryError, SmtpSettings, send};

impl DeliveryError {
    fn into_python(self, py: Python<'_>) -> PyErr {
        let error = match self {
            Self::Smtp(error) => error,
            Self::Timeout => return PyTimeoutError::new_err("SMTP operation timed out"),
            Self::Authentication => return PyOSError::new_err("SMTP authentication failed"),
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
            let delivery = send(settings, timeout, envelope, message, None);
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
