use pyo3::{
    prelude::*,
    types::{PyDict, PyInt, PyList, PyString},
};

#[pyfunction]
pub(crate) fn build_summary_request_messages<'py>(
    conversation: &Bound<'py, PyString>,
    message_count: i64,
    channel: Option<&str>,
    topic: Option<&str>,
) -> PyResult<Bound<'py, PyList>> {
    let (intro, prompt) = crate::summary_request::prompt(message_count, channel, topic);
    let py = conversation.py();
    let system = PyDict::new(py);
    system.set_item("content", intro)?;
    system.set_item("role", "system")?;
    let messages = PyDict::new(py);
    messages.set_item("content", conversation)?;
    messages.set_item("role", "user")?;
    let instructions = PyDict::new(py);
    instructions.set_item("content", prompt)?;
    instructions.set_item("role", "user")?;
    PyList::new(py, [system, messages, instructions])
}

#[pyfunction]
pub(crate) fn calculate_summary_credits(
    prompt_tokens: &Bound<'_, PyAny>,
    completion_tokens: &Bound<'_, PyAny>,
    input_cost: &Bound<'_, PyAny>,
    output_cost: &Bound<'_, PyAny>,
) -> Option<i64> {
    let integer =
        |value: &Bound<'_, PyAny>| value.cast_exact::<PyInt>().ok()?.extract::<i64>().ok();
    crate::summary_request::credits(
        integer(prompt_tokens)?,
        integer(completion_tokens)?,
        integer(input_cost)?,
        integer(output_cost)?,
    )
}
