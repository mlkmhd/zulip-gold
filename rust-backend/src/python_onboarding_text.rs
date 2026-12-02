//! Format prepared onboarding text and calculate welcome email offsets.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple, PyType};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

fn starts_list_line(line: &[u8]) -> bool {
    if line.starts_with(b"- ") || line.starts_with(b"* ") {
        return true;
    }
    let digits = line.iter().take_while(|byte| byte.is_ascii_digit()).count();
    digits != 0 && line[digits..].starts_with(b". ")
}

#[pyfunction]
pub(crate) fn flatten_prepared_onboarding_newlines<'py>(
    content: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let content = content.cast_exact::<PyString>().ok()?;
    let text = python_string_bytes(content)?;
    let start = text.iter().take_while(|byte| **byte == b'\n').count();
    let end = text
        .iter()
        .rposition(|byte| *byte != b'\n')
        .map_or(start, |position| position + 1);
    let bytes = &text[start..end];
    let mut output = None::<Vec<u8>>;
    let mut written = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'\n' || (index > 0 && bytes[index - 1] == b'\n') {
            continue;
        }
        let next = &bytes[index + 1..];
        if next.first() == Some(&b'\n') || starts_list_line(next) {
            continue;
        }
        // Inspect original byte neighbors like the Python lookarounds.
        // Scanning only LF and ASCII spaces keeps every slice on a UTF-8 boundary.
        let rendered = output.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
        rendered.extend_from_slice(&bytes[written..index]);
        rendered.push(b' ');
        written = index + 1 + next.iter().take_while(|byte| **byte == b' ').count();
    }
    if let Some(mut rendered) = output {
        rendered.extend_from_slice(&bytes[written..]);
        return python_string_from_bytes(content.py(), &rendered);
    }
    if bytes.len() == text.len() {
        Some(content.clone())
    } else {
        python_string_from_bytes(content.py(), bytes)
    }
}

#[pyfunction]
pub(crate) fn wrap_prepared_welcome_quote<'py>(
    py: Python<'py>,
    introduction: &Bound<'py, PyAny>,
    fence: &Bound<'py, PyAny>,
    body: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let introduction = python_string_bytes(introduction.cast_exact::<PyString>().ok()?)?;
    let fence = python_string_bytes(fence.cast_exact::<PyString>().ok()?)?;
    let body = python_string_bytes(body.cast_exact::<PyString>().ok()?)?;
    let mut output = Vec::new();
    for part in [
        &b"\n"[..],
        &introduction,
        b"\n",
        &fence,
        b"quote\n",
        &body,
        b"\n",
        &fence,
        b"\n",
    ] {
        output.extend_from_slice(part);
    }
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn prepared_onboarding_email_delay_days(weekday: u8) -> Option<(u8, u8, u8)> {
    // Topics, guide, then bringing the team to Zulip. Weekend sends are
    // skipped and successive emails have at least one weekday between them.
    match weekday {
        1 | 7 => Some((2, 4, 8)),
        2 | 3 => Some((2, 6, 8)),
        4 => Some((4, 6, 8)),
        5 => Some((4, 6, 10)),
        6 => Some((2, 4, 6)),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn classify_prepared_welcome_bot_reply(
    value: &Bound<'_, PyAny>,
) -> Option<&'static str> {
    let value = value.cast_exact::<PyString>().ok()?.to_str().ok()?;
    Some(match value {
        "app" | "apps" => "apps",
        "profile" => "profile",
        "theme" => "theme",
        "stream" | "streams" | "channel" | "channels" => "channels",
        "topic" | "topics" => "topics",
        "keyboard" | "shortcuts" | "keyboard shortcuts" => "keyboard",
        "formatting" | "message formatting" => "formatting",
        "help" | "?" => "help",
        _ => "unknown",
    })
}

#[pyfunction]
pub(crate) fn select_prepared_organization_guide<'py>(
    realm: &Bound<'py, PyAny>,
    catalog: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyTuple>>> {
    for entry in catalog.call_method0("items")?.try_iter()? {
        let entry = entry?;
        let (kind, details): (Bound<'_, PyAny>, Bound<'_, PyAny>) = entry.extract()?;
        if details.get_item("id")?.eq(realm.getattr("org_type")?)? {
            let label = if kind.eq("education_nonprofit")? {
                PyString::new(realm.py(), "education").into_any()
            } else {
                kind
            };
            let url = details.get_item("onboarding_zulip_guide_url")?;
            return PyTuple::new(realm.py(), [url, label]).map(Some);
        }
    }
    Ok(None)
}

#[pyfunction]
pub(crate) fn select_prepared_welcome_sender<'py>(
    settings: &Bound<'py, PyAny>,
    addresses: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyTuple>> {
    let py = settings.py();
    let fields = if settings.getattr("WELCOME_EMAIL_SENDER")?.is_none() {
        [
            py.None().into_bound(py),
            addresses.getattr("support_placeholder")?,
        ]
    } else {
        let name = settings.getattr("WELCOME_EMAIL_SENDER")?.get_item("name")?;
        let address = settings
            .getattr("WELCOME_EMAIL_SENDER")?
            .get_item("email")?;
        [name, address]
    };
    PyTuple::new(py, fields)
}

/// Render the already selected command names in the welcome bot's help text.
#[pyfunction]
pub(crate) fn format_prepared_welcome_bot_commands<'py>(
    commands: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let commands = commands.cast_exact::<PyList>().ok()?;
    let mut rendered = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let command = python_string_bytes(command.cast_exact::<PyString>().ok()?)?;
        if index > 0 {
            rendered.extend_from_slice(b", ");
        }
        rendered.push(0x60);
        rendered.extend_from_slice(&command);
        rendered.push(0x60);
    }
    rendered.push(b'.');
    python_string_from_bytes(commands.py(), &rendered)
}

#[pyfunction]
pub(crate) fn select_unseen_onboarding_steps(
    ordered_names: &Bound<'_, PyAny>,
    seen_names: &Bound<'_, PyAny>,
) -> Option<Vec<usize>> {
    let ordered_names = ordered_names.cast_exact::<PyList>().ok()?;
    let seen_names = seen_names.cast_exact::<PyList>().ok()?;
    let mut seen = std::collections::HashSet::with_capacity(seen_names.len());
    for name in seen_names.iter() {
        seen.insert(python_string_bytes(name.cast_exact::<PyString>().ok()?)?.into_owned());
    }
    let mut remaining = Vec::new();
    for (index, name) in ordered_names.iter().enumerate() {
        let bytes = python_string_bytes(name.cast_exact::<PyString>().ok()?)?;
        if !seen.contains(bytes.as_ref()) {
            remaining.push(index);
        }
    }
    Some(remaining)
}

#[pyfunction]
pub(crate) fn render_unseen_onboarding_step_rows<'py>(
    ordered_steps: &Bound<'py, PyAny>,
    seen_names: &Bound<'py, PyAny>,
    notice_type: &Bound<'py, PyType>,
    action_type: &Bound<'py, PyType>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let (Ok(steps), Ok(seen_names)) = (
        ordered_steps.cast_exact::<PyList>(),
        seen_names.cast_exact::<PyList>(),
    ) else {
        return Ok(None);
    };
    let mut seen = std::collections::HashSet::with_capacity(seen_names.len());
    for name in seen_names.iter() {
        let Ok(name) = name.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Some(name) = python_string_bytes(name) else {
            return Ok(None);
        };
        seen.insert(name.into_owned());
    }
    let rows = PyList::empty(steps.py());
    for step in steps.iter() {
        let step_type = step.get_type();
        let kind = if step_type.is(notice_type) {
            "one_time_notice"
        } else if step_type.is(action_type) {
            "one_time_action"
        } else {
            return Ok(None);
        };
        let name = step.getattr("name")?;
        let Ok(text) = name.cast_exact::<PyString>() else {
            return Ok(None);
        };
        let Some(text) = python_string_bytes(text) else {
            return Ok(None);
        };
        if !seen.contains(text.as_ref()) {
            let row = PyDict::new(steps.py());
            row.set_item("type", kind)?;
            row.set_item("name", name)?;
            rows.append(row)?;
        }
    }
    Ok(Some(rows))
}

#[pyfunction]
pub(crate) fn render_prepared_onboarding_step_rows<'py>(
    steps: &Bound<'py, PyAny>,
    step_type: &Bound<'py, PyType>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let Ok(steps) = steps.cast_exact::<PyList>() else {
        return Ok(None);
    };
    let rows = PyList::empty(steps.py());
    for step in steps.iter() {
        if !step.get_type().is(step_type) {
            return Ok(None);
        }
        let kind = step.getattr("type")?;
        let name = step.getattr("name")?;
        if kind.cast_exact::<PyString>().is_err() || name.cast_exact::<PyString>().is_err() {
            return Ok(None);
        }
        let row = PyDict::new(steps.py());
        row.set_item("type", kind)?;
        row.set_item("name", name)?;
        rows.append(row)?;
    }
    Ok(Some(rows))
}

/// Build context links without normalizing the prepared realm URL.
#[pyfunction]
pub(crate) fn build_prepared_welcome_email_links<'py>(
    realm_url: &Bound<'py, PyAny>,
    links: Vec<(String, String)>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let py = realm_url.py();
    let Ok(realm_url) = realm_url.cast_exact::<PyString>() else {
        return Ok(None);
    };
    let Some(base) = python_string_bytes(realm_url) else {
        return Ok(None);
    };
    let context = PyDict::new(py);
    let mut buffer = base.to_vec();
    for (field, path) in links {
        buffer.truncate(base.len());
        buffer.extend_from_slice(path.as_bytes());
        let Some(url) = python_string_from_bytes(py, &buffer) else {
            return Ok(None);
        };
        context.set_item(field, url)?;
    }
    Ok(Some(context))
}
