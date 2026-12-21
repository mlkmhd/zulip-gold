use std::time::{Duration, Instant};

use pyo3::{
    exceptions::{PyConnectionError, PyTimeoutError, PyValueError},
    prelude::*,
    types::PyBytes,
};

#[cfg(feature = "summary-provider")]
use crate::outbound_post::SUMMARY_MAX_RESPONSE_BYTES;
use crate::outbound_post::{PostOptions, Response, post};

type Headers = Vec<(Py<PyBytes>, Py<PyBytes>)>;

fn validate_request(url: &str, headers: &[(String, String)]) -> PyResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(PyValueError::new_err("Invalid outgoing POST URL scheme"));
    }
    if headers.iter().any(|(name, value)| {
        name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&byte))
            || value
                .bytes()
                .any(|byte| byte.is_ascii_control() && byte != b'\t')
    }) {
        return Err(PyValueError::new_err(
            "Invalid outgoing POST request header",
        ));
    }
    Ok(())
}

fn connection_error(error: curl::Error) -> PyErr {
    if error.is_operation_timedout() {
        PyTimeoutError::new_err("Outgoing HTTP request timed out")
    } else {
        PyConnectionError::new_err("Outgoing HTTP request failed")
    }
}

fn interruptible_post(
    py: Python<'_>,
    url: &str,
    body: &[u8],
    headers: Vec<(String, String)>,
    options: PostOptions<'_>,
) -> PyResult<Response> {
    let mut signal_error = None;
    let mut last_check = Instant::now();
    let response = py.detach(|| {
        post(url, body, headers, options, || {
            if last_check.elapsed() < Duration::from_millis(50) {
                return true;
            }
            last_check = Instant::now();
            signal_error = Python::attach(|py| py.check_signals()).err();
            signal_error.is_none()
        })
    });
    if let Some(error) = signal_error {
        return Err(error);
    }
    response.map_err(connection_error)
}

fn python_headers(py: Python<'_>, response: &Response) -> Headers {
    response
        .headers
        .iter()
        .map(|(key, value)| {
            (
                PyBytes::new(py, key).unbind(),
                PyBytes::new(py, value).unbind(),
            )
        })
        .collect()
}

#[cfg(feature = "summary-provider")]
#[pyfunction]
pub(crate) fn post_summary_request(
    py: Python<'_>,
    url: &str,
    body: &[u8],
    headers: Vec<(String, String)>,
    ca_bundle: &str,
    connect_timeout: Option<f64>,
    timeout: Option<f64>,
) -> PyResult<(u32, Headers, Py<PyBytes>)> {
    validate_request(url, &headers)?;
    let seconds = |value: Option<f64>| {
        value
            .map(Duration::try_from_secs_f64)
            .transpose()
            .map_err(|_| PyValueError::new_err("Invalid summary provider timeout"))
    };
    let options = PostOptions {
        decode_compression: false,
        ca_bundle,
        proxy: None,
        connect_timeout: seconds(connect_timeout)?,
        deadline: seconds(timeout)?,
        idle_timeout: None,
        response_limit: Some(SUMMARY_MAX_RESPONSE_BYTES),
    };
    let response = interruptible_post(py, url, body, headers, options)?;
    Ok((
        response.status,
        python_headers(py, &response),
        PyBytes::new(py, &response.body).unbind(),
    ))
}

#[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
type ProxiedResponse = (u32, Py<PyBytes>, Headers, Py<PyBytes>);

#[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
fn post_proxied_request(
    py: Python<'_>,
    url: &str,
    proxy: (&str, &'static str),
    body: &[u8],
    headers: Vec<(String, String)>,
    ca_bundle: &str,
    timeout: u32,
) -> PyResult<ProxiedResponse> {
    validate_request(url, &headers)?;
    if !proxy.0.starts_with("http://") || proxy.0.len() == "http://".len() || timeout == 0 {
        return Err(PyValueError::new_err(
            "Invalid Smokescreen proxy or timeout",
        ));
    }
    let timeout = Duration::from_secs(u64::from(timeout));
    let options = PostOptions {
        decode_compression: false,
        ca_bundle,
        proxy: Some(proxy),
        connect_timeout: Some(timeout),
        deadline: None,
        idle_timeout: Some(timeout),
        response_limit: None,
    };
    let response = interruptible_post(py, url, body, headers, options)?;
    Ok((
        response.status,
        PyBytes::new(py, &response.reason).unbind(),
        python_headers(py, &response),
        PyBytes::new(py, &response.body).unbind(),
    ))
}

#[cfg(feature = "outgoing-webhook")]
#[pyfunction]
pub(crate) fn post_webhook_request(
    py: Python<'_>,
    url: &str,
    proxy: &str,
    body: &[u8],
    headers: Vec<(String, String)>,
    ca_bundle: &str,
    timeout: u32,
) -> PyResult<ProxiedResponse> {
    post_proxied_request(
        py,
        url,
        (proxy, "webhook"),
        body,
        headers,
        ca_bundle,
        timeout,
    )
}

#[cfg(feature = "push-bouncer-transport")]
#[pyfunction]
pub(crate) fn post_push_bouncer_request(
    py: Python<'_>,
    url: &str,
    proxy: &str,
    body: &[u8],
    headers: Vec<(String, String)>,
    ca_bundle: &str,
    timeout: u32,
) -> PyResult<ProxiedResponse> {
    post_proxied_request(
        py,
        url,
        (proxy, "push_bouncer"),
        body,
        headers,
        ca_bundle,
        timeout,
    )
}
