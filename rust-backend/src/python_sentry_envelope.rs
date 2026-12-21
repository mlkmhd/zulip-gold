use pyo3::{
    prelude::*,
    types::{PyBytes, PyDict, PyString},
};

const MAX_ENVELOPE_BYTES: usize = 1024 * 1024;
const MAX_ITEMS: usize = 128;

pub(crate) fn rewrite<'py>(
    py: Python<'py>,
    header: &[u8],
    mut items: &[u8],
    remote_address: Option<&str>,
    loads: &Bound<'py, PyAny>,
    dumps: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyBytes>>> {
    let size = header.len().saturating_add(items.len()).saturating_add(1);
    if size > MAX_ENVELOPE_BYTES {
        return Ok(None);
    }
    let mut output = Vec::with_capacity(size);
    output.extend_from_slice(header);
    output.push(b'\n');

    for _ in 0..MAX_ITEMS {
        if items.is_empty() {
            break;
        }
        let Some((item_header, rest)) = split_line(items) else {
            return Ok(None);
        };
        let fields = loads.call1((PyBytes::new(py, item_header),))?;
        let Ok(fields) = fields.cast::<PyDict>() else {
            return Ok(None);
        };
        if fields
            .get_item("length")?
            .is_some_and(|length| !length.is_none())
        {
            return Ok(None);
        }
        let (body, remaining) = split_line(rest).unwrap_or((rest, &[]));
        let item_type = fields.get_item("type")?;
        let item_type = item_type
            .as_ref()
            .and_then(|value| value.cast::<PyString>().ok())
            .and_then(|value| value.to_str().ok());
        let updated = if matches!(item_type, Some("event" | "transaction")) {
            let payload = loads.call1((PyBytes::new(py, body),))?;
            let Ok(payload) = payload.cast::<PyDict>() else {
                return Ok(None);
            };
            if let Some(user) = payload.get_item("user")? {
                let Ok(user) = user.cast::<PyDict>() else {
                    return Ok(None);
                };
                user.set_item("ip_address", remote_address)?;
                Some(dumps.call1((payload,))?.cast_into::<PyBytes>()?)
            } else {
                None
            }
        } else {
            None
        };
        output.extend_from_slice(item_header);
        output.push(b'\n');
        output.extend_from_slice(updated.as_ref().map_or(body, |value| value.as_bytes()));
        output.push(b'\n');
        items = remaining;
    }
    Ok(items.is_empty().then(|| PyBytes::new(py, &output)))
}

fn split_line(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let newline = raw.iter().position(|byte| *byte == b'\n')?;
    Some((&raw[..newline], &raw[newline + 1..]))
}
