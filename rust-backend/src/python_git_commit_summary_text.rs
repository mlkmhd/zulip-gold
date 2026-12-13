//! Finish prepared display text without inspecting its rows.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyList, PySlice, PyString, PyTuple};

use crate::python_text_bytes::{python_string_bytes, python_string_from_bytes};

fn py_space(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}'..='\u{d}' | '\u{1c}'..='\u{20}' | '\u{85}' | '\u{a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}'
            | '\u{3000}'
    )
}

fn trim_python_whitespace(bytes: &[u8]) -> &[u8] {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.trim_end_matches(py_space).as_bytes();
    }

    let mut end = bytes.len();
    while end > 0 {
        let mut start = end - 1;
        while start > 0 && bytes[start] & 0xc0 == 0x80 {
            start -= 1;
        }
        // Surrogate-pass bytes have valid code point boundaries. A single
        // UTF-8 decoding failure at this boundary is a surrogate, not space.
        if !std::str::from_utf8(&bytes[start..end])
            .ok()
            .and_then(|point| point.chars().next())
            .is_some_and(py_space)
        {
            break;
        }
        end = start;
    }
    &bytes[..end]
}

#[pyfunction]
pub(crate) fn finish_git_commit_summary_text<'py>(
    py: Python<'py>,
    rows: &Bound<'py, PyAny>,
    omission: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let rows = rows.cast_exact::<PyString>().ok()?;
    let text = python_string_bytes(rows)?;
    if omission.is_none() {
        let trimmed = trim_python_whitespace(&text);
        return if trimmed.len() == text.len() {
            Some(rows.clone())
        } else {
            python_string_from_bytes(py, trimmed)
        };
    }

    let count = omission.cast_exact::<PyInt>().ok()?.extract::<u64>().ok()?;
    let suffix = if count == 0 {
        "[and more commit(s)]".to_owned()
    } else {
        format!("[and {count} more commit(s)]")
    };
    let mut result = text.into_owned();
    result.extend_from_slice(suffix.as_bytes());
    python_string_from_bytes(py, &result)
}

#[pyfunction]
pub(crate) fn render_prepared_git_commit_rows<'py>(
    commits: &Bound<'py, PyAny>,
    limit: &Bound<'py, PyAny>,
    template: &Bound<'py, PyAny>,
    short_sha: &Bound<'py, PyAny>,
    first_line: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = commits.py();
    let selected = commits.get_item(py.get_type::<PySlice>().call1((py.None(), limit))?)?;
    let mut rendered = PyString::new(py, "").into_any();
    let add = py.import("operator")?.getattr("iadd")?;
    for commit in selected.try_iter()? {
        let commit = commit?;
        let render_row = template.getattr("format")?;
        let fields = PyDict::new(py);
        fields.set_item(
            "commit_short_sha",
            short_sha.call1((commit.get_item("sha")?,))?,
        )?;
        fields.set_item("commit_url", commit.call_method1("get", ("url",))?)?;
        fields.set_item(
            "commit_msg",
            first_line.call1((commit.get_item("message")?,))?,
        )?;
        rendered = add.call1((rendered, render_row.call((), Some(&fields))?))?;
    }
    Ok(rendered)
}

#[pyfunction]
pub(crate) fn format_prepared_tag_event<'py>(
    user: &Bound<'py, PyAny>,
    tag: &Bound<'py, PyAny>,
    url: &Bound<'py, PyAny>,
    action: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let name = python_string_bytes(user.cast_exact::<PyString>().ok()?)?;
    let tag = python_string_bytes(tag.cast_exact::<PyString>().ok()?)?;
    let action = python_string_bytes(action.cast_exact::<PyString>().ok()?)?;
    let last = *tag.last()?;
    let url = if url.is_none() {
        None
    } else {
        Some(python_string_bytes(url.cast_exact::<PyString>().ok()?)?)
    };

    let mut result = Vec::new();
    result.extend_from_slice(&name);
    result.push(b' ');
    result.extend_from_slice(&action);
    result.extend_from_slice(b" tag ");
    if let Some(url) = url.filter(|url| !url.is_empty()) {
        result.push(b'[');
        result.extend_from_slice(&tag);
        result.extend_from_slice(b"](");
        result.extend_from_slice(&url);
        result.push(b')');
    } else {
        result.extend_from_slice(&tag);
    }
    if !last.is_ascii_punctuation() {
        result.push(b'.');
    }
    python_string_from_bytes(user.py(), &result)
}

#[pyfunction]
pub(crate) fn build_prepared_git_comment_message<'py>(
    data: &Bound<'py, PyTuple>,
    header_template: &Bound<'py, PyAny>,
    quote_template: &Bound<'py, PyAny>,
    short_sha: &Bound<'py, PyAny>,
    fence: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = data.py();
    let header = header_template.getattr("format")?;
    let fields = PyDict::new(py);
    fields.set_item("user_name", data.get_item(0)?)?;
    fields.set_item("action", data.get_item(1)?)?;
    fields.set_item("sha", short_sha.call1((data.get_item(3)?,))?)?;
    fields.set_item("url", data.get_item(2)?)?;
    let header = header.call((), Some(&fields))?;
    let message = data.get_item(4)?;
    let punctuation = if message.is_truthy()? { ":" } else { "." };
    let content = PyString::new(py, "{}{}").call_method1("format", (header, punctuation))?;
    if !message.is_truthy()? {
        return Ok(content);
    }

    let render_quote = quote_template.getattr("format")?;
    let fields = PyDict::new(py);
    fields.set_item("message", &message)?;
    fields.set_item("fence", fence.call1((message,))?)?;
    let quote = render_quote.call((), Some(&fields))?;
    py.import("operator")?
        .call_method1("iadd", (content, quote))
}

#[pyfunction]
pub(crate) fn build_prepared_pr_event_body<'py>(
    header: Bound<'py, PyAny>,
    options: &Bound<'py, PyTuple>,
    templates: &Bound<'py, PyTuple>,
    format_assignees: &Bound<'py, PyAny>,
    choose_fence: &Bound<'py, PyAny>,
    punctuation: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = header.py();
    let target = options.get_item(0)?;
    let base = options.get_item(1)?;
    let message = options.get_item(2)?;
    let assignee = options.get_item(3)?;
    let assignees = options.get_item(4)?;
    let reviewer = options.get_item(5)?;
    let title = options.get_item(6)?;
    let suffix = options.get_item(7)?;
    let emoji = options.get_item(8)?;
    let mut body = header;
    let spaced = PyString::new(py, "{} {}");
    let with_branches = target.is_truthy()? && base.is_truthy()?;
    if with_branches {
        let values = PyDict::new(py);
        values.set_item("target", target)?;
        values.set_item("base", base)?;
        let branch = templates
            .get_item(0)?
            .call_method("format", (), Some(&values))?;
        body = spaced.call_method1("format", (body, branch))?;
    }

    let multiple = assignees.is_truthy()?;
    let individual = assignee.is_truthy()?;
    if multiple || individual || reviewer.is_truthy()? {
        let values = PyDict::new(py);
        let template = if multiple || individual {
            let name = if multiple {
                format_assignees.call1((&assignees,))?
            } else {
                assignee
            };
            values.set_item("assignee", name)?;
            templates.get_item(1)?
        } else {
            values.set_item("reviewer", &reviewer)?;
            templates.get_item(2)?
        };
        let info = template.call_method("format", (), Some(&values))?;
        // get_assignee_string may observe or modify the selected list.
        if assignees.is_truthy()? || individual || reviewer.is_truthy()? {
            body = spaced.call_method1("format", (body, info))?;
        }
    }
    if suffix.is_truthy()? {
        body = spaced.call_method1("format", (body, suffix))?;
    }
    let has_message = message.is_truthy()?;
    if assignees.is_truthy()?
        || individual
        || with_branches
        || title.is_none()
        || !punctuation.contains(title.get_item(-1)?)?
    {
        let suffix = if has_message { ":" } else { "." };
        body = body.add(suffix)?;
    }
    if emoji.is_truthy()? {
        body = spaced.call_method1("format", (emoji, body))?;
    }
    if has_message {
        let marker = choose_fence.call1((&message,))?;
        let fields = PyDict::new(py);
        fields.set_item("message", message)?;
        fields.set_item("fence", marker)?;
        let quote = templates
            .get_item(3)?
            .call_method("format", (), Some(&fields))?;
        body = body.add("\n")?.add(quote)?;
    }
    body.call_method0("rstrip")
}

#[pyfunction]
pub(crate) fn render_prepared_issue_taxonomy<'py>(
    input: &Bound<'py, PyTuple>,
    milestone: bool,
    plain: &Bound<'py, PyAny>,
    titled: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let fields = PyDict::new(input.py());
    let action = input.get_item(1)?;
    let title = input.get_item(6)?;
    fields.set_item("user_name", input.get_item(0)?)?;
    fields.set_item("action", &action)?;
    fields.set_item("url", input.get_item(2)?)?;
    fields.set_item("id", input.get_item(3)?)?;
    if milestone {
        fields.set_item("milestone_name", input.get_item(4)?)?;
        fields.set_item("milestone_url", input.get_item(7)?)?;
    } else {
        fields.set_item("label_name", input.get_item(4)?)?;
    }
    fields.set_item("user_url", input.get_item(5)?)?;
    fields.set_item("title", &title)?;
    fields.set_item(
        "preposition",
        if action.eq("added")? { "to" } else { "from" },
    )?;
    let template = if title.is_none() { plain } else { titled };
    template.call_method("format", (), Some(&fields))
}

#[pyfunction]
pub(crate) fn render_prepared_git_branch_notice<'py>(
    author: &Bound<'py, PyAny>,
    branch: &Bound<'_, PyAny>,
    url: Option<&Bound<'_, PyAny>>,
    created: bool,
) -> Option<Bound<'py, PyString>> {
    let author = author.cast_exact::<PyString>().ok()?;
    let branch = python_string_bytes(branch.cast_exact::<PyString>().ok()?)?;
    let mut output = python_string_bytes(author)?.into_owned();
    if created {
        output.extend_from_slice(b" created ");
        if let Some(url) = url {
            output.extend_from_slice(b"[");
            output.extend_from_slice(&branch);
            output.extend_from_slice(b"](");
            output.extend_from_slice(&python_string_bytes(url.cast_exact::<PyString>().ok()?)?);
            output.extend_from_slice(b")");
        } else {
            output.extend_from_slice(&branch);
        }
        output.extend_from_slice(b" branch.");
    } else {
        if url.is_some() {
            return None;
        }
        output.extend_from_slice(b" deleted branch ");
        output.extend_from_slice(&branch);
        output.extend_from_slice(b".");
    }
    python_string_from_bytes(author.py(), &output)
}

#[pyfunction]
pub(crate) fn render_prepared_git_release_notice<'py>(
    author: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    tag: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let author = author.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(author)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(name.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(tag.cast_exact::<PyString>().ok()?)?,
    ];
    let [author_bytes, action, name, url, tag] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        author_bytes,
        b" ",
        action,
        b" release [",
        name,
        b"](",
        url,
        b") for tag ",
        tag,
        b".",
    ]
    .concat();
    python_string_from_bytes(author.py(), &output)
}

#[pyfunction]
pub(crate) fn render_prepared_gitlab_release_notice<'py>(
    action: &Bound<'py, PyAny>,
    tag: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
    url: Option<&Bound<'_, PyAny>>,
) -> Option<Bound<'py, PyString>> {
    let action = action.cast_exact::<PyString>().ok()?;
    let tag = python_string_bytes(tag.cast_exact::<PyString>().ok()?)?;
    let name = python_string_bytes(name.cast_exact::<PyString>().ok()?)?;
    let mut output = b"Release ".to_vec();
    if let Some(url) = url {
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        output.extend_from_slice(b"[");
        output.extend_from_slice(&name);
        output.extend_from_slice(b"](");
        output.extend_from_slice(&url);
        output.extend_from_slice(b")");
    } else {
        output.extend_from_slice(&name);
    }
    output.extend_from_slice(b" for tag ");
    output.extend_from_slice(&tag);
    output.extend_from_slice(b" was ");
    output.extend_from_slice(&python_string_bytes(action)?);
    output.extend_from_slice(b".");
    python_string_from_bytes(action.py(), &output)
}

#[pyfunction]
pub(crate) fn render_gitlab_job<'py>(
    name: &Bound<'py, PyAny>,
    stage: &Bound<'_, PyAny>,
    action: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let name = name.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(name)?,
        python_string_bytes(stage.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
    ];
    let [name_bytes, stage, action] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"Build ".as_slice(),
        name_bytes,
        b" from ",
        stage,
        b" stage ",
        action,
        b".",
    ]
    .concat();
    python_string_from_bytes(name.py(), &output)
}

#[pyfunction]
pub(crate) fn render_gitlab_pipeline_build<'py>(
    name: &Bound<'py, PyAny>,
    url: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
    artifact_filename: Option<&Bound<'_, PyAny>>,
) -> Option<Bound<'py, PyString>> {
    let name = name.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(name)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(status.cast_exact::<PyString>().ok()?)?,
    ];
    let [name_bytes, url, status] = fields.each_ref().map(|bytes| bytes.as_ref());
    let mut output = [
        b"* [".as_slice(),
        name_bytes,
        b"](",
        url,
        b") - ",
        status,
        b"\n",
    ]
    .concat();
    if let Some(filename) = artifact_filename {
        let filename = python_string_bytes(filename.cast_exact::<PyString>().ok()?)?;
        for part in [
            b"  * built artifact: *".as_slice(),
            filename.as_ref(),
            b"* [[Browse](",
            url,
            b"/artifacts/browse)|[Download](",
            url,
            b"/artifacts/download)]\n",
        ] {
            output.extend_from_slice(part);
        }
    }
    python_string_from_bytes(name.py(), &output)
}

#[pyfunction]
pub(crate) fn finish_gitlab_pipeline<'py>(
    number: &Bound<'py, PyAny>,
    url: &Bound<'_, PyAny>,
    action: &Bound<'_, PyAny>,
    builds: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let number = number.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(number)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(builds.cast_exact::<PyString>().ok()?)?,
    ];
    let [number_bytes, url, action, builds] = fields.each_ref().map(|bytes| bytes.as_ref());
    let lines = if builds.is_empty() {
        builds
    } else {
        builds.strip_suffix(b"\n")?
    };
    let output = [
        b"[Pipeline (".as_slice(),
        number_bytes,
        b")](",
        url,
        b") ",
        action,
        b" with build(s):\n",
        lines,
        b".",
    ]
    .concat();
    python_string_from_bytes(number.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_pages_build<'py>(
    pusher: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let pusher = pusher.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(pusher)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
    ];
    let [pusher_bytes, action] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"GitHub Pages build, triggered by ".as_slice(),
        pusher_bytes,
        b", ",
        action,
        b".",
    ]
    .concat();
    python_string_from_bytes(pusher.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_commit_status<'py>(
    emoji: &Bound<'py, PyAny>,
    commit: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let emoji = emoji.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(emoji)?,
        python_string_bytes(commit.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(status.cast_exact::<PyString>().ok()?)?,
    ];
    let [emoji_bytes, commit, url, status] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        emoji_bytes,
        b" [",
        commit,
        b"](",
        url,
        b") changed its status to ",
        status,
        b".",
    ]
    .concat();
    python_string_from_bytes(emoji.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_deployment<'py>(
    sender: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let text = python_string_bytes(sender)?;
    let output = [text.as_ref(), b" created new deployment."].concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_deployment_status<'py>(
    emoji: &Bound<'py, PyAny>,
    state: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let emoji = emoji.cast_exact::<PyString>().ok()?;
    let state = python_string_bytes(state.cast_exact::<PyString>().ok()?)?;
    let output = [
        python_string_bytes(emoji)?.as_ref(),
        b" Deployment changed status to ",
        state.as_ref(),
        b".",
    ]
    .concat();
    python_string_from_bytes(emoji.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_fork<'py>(
    sender: &Bound<'py, PyAny>,
    repository: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(repository.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, repository, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [sender_bytes, b" forked [", repository, b"](", url, b")."].concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_ref_event<'py>(
    sender: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    ref_type: &Bound<'_, PyAny>,
    reference: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(ref_type.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(reference.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, action, ref_type, reference] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        sender_bytes,
        b" ",
        action,
        b" ",
        ref_type,
        b" ",
        reference,
        b".",
    ]
    .concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_wiki_row<'py>(
    action: &Bound<'py, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let action = action.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(action)?,
        python_string_bytes(title.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [action_bytes, title, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"* ".as_slice(),
        action_bytes,
        b" [",
        title,
        b"](",
        url,
        b")\n",
    ]
    .concat();
    python_string_from_bytes(action.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_wiki_notice<'py>(
    sender: &Bound<'py, PyAny>,
    rows: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = python_string_bytes(sender.cast_exact::<PyString>().ok()?)?;
    let rows = rows.cast_exact::<PyList>().ok()?;
    let mut output = [sender.as_ref(), b":\n"].concat();
    for (index, row) in rows.iter().enumerate() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        if row.len() != 3 {
            return None;
        }
        let action = row.get_item(0).ok()?;
        let title = row.get_item(1).ok()?;
        let url = row.get_item(2).ok()?;
        let action = python_string_bytes(action.cast_exact::<PyString>().ok()?)?;
        let title = python_string_bytes(title.cast_exact::<PyString>().ok()?)?;
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        if index != 0 {
            output.push(b'\n');
        }
        for part in [
            b"* ".as_slice(),
            action.as_ref(),
            b" [",
            title.as_ref(),
            b"](",
            url.as_ref(),
            b")",
        ] {
            output.extend_from_slice(part);
        }
    }
    python_string_from_bytes(py, &output)
}

fn render_gitlab_display_parts<'py>(
    first: &Bound<'py, PyAny>,
    remaining: [&Bound<'_, PyAny>; 3],
    after_fields: [&[u8]; 4],
) -> Option<Bound<'py, PyString>> {
    let py = first.py();
    let mut output = python_string_bytes(first.cast_exact::<PyString>().ok()?)?.into_owned();
    output.extend_from_slice(after_fields[0]);
    for (field, after) in remaining.into_iter().zip(after_fields.into_iter().skip(1)) {
        let field = python_string_bytes(field.cast_exact::<PyString>().ok()?)?;
        output.extend_from_slice(&field);
        output.extend_from_slice(after);
    }
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn render_gitlab_feature_flag<'py>(
    user: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    render_gitlab_display_parts(
        user,
        [action, name, url],
        [b" ", b" the feature flag [", b"](", b")."],
    )
}

#[pyfunction]
pub(crate) fn render_gitlab_emoji<'py>(
    user: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    emoji: &Bound<'_, PyAny>,
    suffix: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    render_gitlab_display_parts(
        user,
        [action, emoji, suffix],
        [b" ", b" the emoji :", b":", b"."],
    )
}

#[pyfunction]
pub(crate) fn render_gitlab_design_comment<'py>(
    user: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    include_title: bool,
    design_name: &Bound<'_, PyAny>,
    design_url: &Bound<'_, PyAny>,
    content_message: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = user.py();
    let mut output = python_string_bytes(user.cast_exact::<PyString>().ok()?)?.into_owned();
    output.extend_from_slice(b" ");
    output.extend_from_slice(&python_string_bytes(action.cast_exact::<PyString>().ok()?)?);
    if include_title {
        output.extend_from_slice(b" on design [");
        output.extend_from_slice(&python_string_bytes(
            design_name.cast_exact::<PyString>().ok()?,
        )?);
        output.extend_from_slice(b"](");
        output.extend_from_slice(&python_string_bytes(
            design_url.cast_exact::<PyString>().ok()?,
        )?);
        output.extend_from_slice(b")");
    }
    output.extend_from_slice(b":\n");
    output.extend_from_slice(&python_string_bytes(
        content_message.cast_exact::<PyString>().ok()?,
    )?);
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn render_gitlab_deployment_decision<'py>(
    approver: &Bound<'py, PyAny>,
    decision: &Bound<'_, PyAny>,
    deployment: &Bound<'_, PyAny>,
    quote: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    render_gitlab_display_parts(
        approver,
        [decision, deployment, quote],
        [b" ", b" the ", b".", b""],
    )
}

#[pyfunction]
pub(crate) fn render_gitlab_deployment_status<'py>(
    status: &Bound<'py, PyAny>,
    deployment: &Bound<'_, PyAny>,
    user: &Bound<'_, PyAny>,
    commit_sha: &Bound<'_, PyAny>,
    commit_url: &Bound<'_, PyAny>,
    commit_title: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = status.py();
    let status = python_string_bytes(status.cast_exact::<PyString>().ok()?)?;
    let deployment = python_string_bytes(deployment.cast_exact::<PyString>().ok()?)?;
    if status.as_ref() == b"running" {
        let user = python_string_bytes(user.cast_exact::<PyString>().ok()?)?;
        let sha = python_string_bytes(commit_sha.cast_exact::<PyString>().ok()?)?;
        let url = python_string_bytes(commit_url.cast_exact::<PyString>().ok()?)?;
        let title = python_string_bytes(commit_title.cast_exact::<PyString>().ok()?)?;
        let parts: [&[u8]; 9] = [
            &user,
            b" started a new ",
            &deployment,
            b":\n> [",
            &sha,
            b"](",
            &url,
            b") ",
            &title,
        ];
        return python_string_from_bytes(py, &parts.concat());
    }
    let ending: &[u8] = match status.as_ref() {
        b"success" => b" was successful.",
        b"failed" => b" failed.",
        b"canceled" => b" was canceled.",
        b"blocked" => b" is blocked and awaiting manual action.",
        _ => return None,
    };
    python_string_from_bytes(py, &[b"The ".as_slice(), &deployment, ending].concat())
}

#[pyfunction]
pub(crate) fn render_gitlab_wiki_notice<'py>(
    actor: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let actor = actor.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(actor)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(title.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [actor_bytes, action, title, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        actor_bytes,
        b" ",
        action,
        br#" [wiki page ""#,
        title,
        br#""]("#,
        url,
        b").",
    ]
    .concat();
    python_string_from_bytes(actor.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_check_run<'py>(
    name: &Bound<'py, PyAny>,
    html_url: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
    short_hash: &Bound<'_, PyAny>,
    commit_url: &Bound<'_, PyAny>,
    conclusion: &Bound<'_, PyAny>,
    emoji: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let name = name.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(name)?,
        python_string_bytes(html_url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(status.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(short_hash.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(commit_url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(conclusion.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(emoji.cast_exact::<PyString>().ok()?)?,
    ];
    let [
        name_bytes,
        html_url,
        status,
        short_hash,
        commit_url,
        conclusion,
        emoji,
    ] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        emoji,
        b" Check [",
        name_bytes,
        b"](",
        html_url,
        b") ",
        status,
        b" (",
        conclusion,
        b"). ([",
        short_hash,
        b"](",
        commit_url,
        b"))",
    ]
    .concat();
    python_string_from_bytes(name.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_star<'py>(
    user: &Bound<'py, PyAny>,
    user_url: &Bound<'_, PyAny>,
    action: &Bound<'_, PyAny>,
    repo: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let user = user.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(user)?,
        python_string_bytes(user_url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(repo.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [user_bytes, user_url, action, repo, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"[".as_slice(),
        user_bytes,
        b"](",
        user_url,
        b") ",
        action,
        b" the repository [",
        repo,
        b"](",
        url,
        b").",
    ]
    .concat();
    python_string_from_bytes(user.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_repository_event<'py>(
    sender: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    repo: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(action.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(repo.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, action, repo, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        sender_bytes,
        b" ",
        action,
        b" the repository [",
        repo,
        b"](",
        url,
        b").",
    ]
    .concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_public<'py>(
    sender: &Bound<'py, PyAny>,
    repo: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(repo.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, repo, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        sender_bytes,
        b" made the repository [",
        repo,
        b"](",
        url,
        b") public.",
    ]
    .concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_team_description<'py>(
    actor: &Bound<'py, PyAny>,
    fence: &Bound<'_, PyAny>,
    description: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let actor = actor.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(actor)?,
        python_string_bytes(fence.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(description.cast_exact::<PyString>().ok()?)?,
    ];
    let [data_actor, data_fence, data_description] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        data_actor,
        b" changed the team description to:\n\n",
        data_fence,
        b" quote\n",
        data_description,
        b"\n",
        data_fence,
    ]
    .concat();
    python_string_from_bytes(actor.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_team_name<'py>(
    old_name: &Bound<'py, PyAny>,
    new_name: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let old_name = old_name.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(old_name)?,
        python_string_bytes(new_name.cast_exact::<PyString>().ok()?)?,
    ];
    let [data_old_name, data_new_name] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"Team `".as_slice(),
        data_old_name,
        b"` was renamed to `",
        data_new_name,
        b"`.",
    ]
    .concat();
    python_string_from_bytes(old_name.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_team_visibility<'py>(
    visibility: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let visibility = visibility.cast_exact::<PyString>().ok()?;
    let fields = [python_string_bytes(visibility)?];
    let [data_visibility] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"Team visibility changed to `".as_slice(),
        data_visibility,
        b"`",
    ]
    .concat();
    python_string_from_bytes(visibility.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_team_repository<'py>(
    repo: &Bound<'py, PyAny>,
    url: &Bound<'_, PyAny>,
    team: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let repo = repo.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(repo)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
        python_string_bytes(team.cast_exact::<PyString>().ok()?)?,
    ];
    let [data_repo, data_url, data_team] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"The repository [".as_slice(),
        data_repo,
        b"](",
        data_url,
        b") was added to team ",
        data_team,
        b".",
    ]
    .concat();
    python_string_from_bytes(repo.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_pr_lock<'py>(
    sender: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    reason: &Bound<'_, PyAny>,
    unlocked: bool,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(&number)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, number, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let action: &[u8] = if unlocked {
        b" has unlocked [PR #"
    } else {
        b" has locked [PR #"
    };
    let mut output = [sender_bytes, action, number, b"](", url, b")"].concat();
    if unlocked {
        output.extend_from_slice(b".");
    } else {
        output.extend_from_slice(b" as ");
        if reason.is_none() {
            output.extend_from_slice(b"None");
        } else {
            output.extend_from_slice(
                python_string_bytes(reason.cast_exact::<PyString>().ok()?)?.as_ref(),
            );
        }
        output.extend_from_slice(b" and limited conversation to collaborators.");
    }
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_pr_state<'py>(
    sender: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    state: &str,
) -> Option<Bound<'py, PyString>> {
    let sender = sender.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let fields = [
        python_string_bytes(sender)?,
        python_string_bytes(&number)?,
        python_string_bytes(url.cast_exact::<PyString>().ok()?)?,
    ];
    let [sender_bytes, number, url] = fields.each_ref().map(|bytes| bytes.as_ref());
    let (middle, ending): (&[u8], &[u8]) = match state {
        "enabled" => (b" has enabled auto merge for [PR #", b")."),
        "disabled" => (b" has disabled auto merge for [PR #", b")."),
        "ready" => (b" has marked [PR #", b") as ready for review."),
        _ => return None,
    };
    let output = [sender_bytes, middle, number, b"](", url, ending].concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_issue_transfer_out<'py>(
    sender: &Bound<'py, PyAny>,
    old_issue_number: &Bound<'_, PyAny>,
    old_issue_url: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    new_repo_full_name: &Bound<'_, PyAny>,
    new_issue_number: &Bound<'_, PyAny>,
    new_issue_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let value_sender = sender.cast_exact::<PyString>().ok()?;
    let value_old_issue_number = old_issue_number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let value_old_issue_url = old_issue_url.cast_exact::<PyString>().ok()?;
    let value_title = title.cast_exact::<PyString>().ok()?;
    let value_new_repo_full_name = new_repo_full_name.cast_exact::<PyString>().ok()?;
    let value_new_issue_number = new_issue_number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let value_new_issue_url = new_issue_url.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(value_sender)?,
        python_string_bytes(&value_old_issue_number)?,
        python_string_bytes(value_old_issue_url)?,
        python_string_bytes(value_title)?,
        python_string_bytes(value_new_repo_full_name)?,
        python_string_bytes(&value_new_issue_number)?,
        python_string_bytes(value_new_issue_url)?,
    ];
    let [
        data_sender,
        data_old_issue_number,
        data_old_issue_url,
        data_title,
        data_new_repo_full_name,
        data_new_issue_number,
        data_new_issue_url,
    ] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        data_sender,
        b" transferred [issue #",
        data_old_issue_number,
        b" ",
        data_title,
        b"](",
        data_old_issue_url,
        b") to [",
        data_new_repo_full_name,
        b"/#",
        data_new_issue_number,
        b"](",
        data_new_issue_url,
        b").",
    ]
    .concat();
    python_string_from_bytes(sender.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_issue_transfer_in<'py>(
    new_issue_number: &Bound<'py, PyAny>,
    new_issue_url: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    old_repo_full_name: &Bound<'_, PyAny>,
    old_issue_number: &Bound<'_, PyAny>,
    old_issue_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let value_new_issue_number = new_issue_number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let value_new_issue_url = new_issue_url.cast_exact::<PyString>().ok()?;
    let value_title = title.cast_exact::<PyString>().ok()?;
    let value_old_repo_full_name = old_repo_full_name.cast_exact::<PyString>().ok()?;
    let value_old_issue_number = old_issue_number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let value_old_issue_url = old_issue_url.cast_exact::<PyString>().ok()?;
    let fields = [
        python_string_bytes(&value_new_issue_number)?,
        python_string_bytes(value_new_issue_url)?,
        python_string_bytes(value_title)?,
        python_string_bytes(value_old_repo_full_name)?,
        python_string_bytes(&value_old_issue_number)?,
        python_string_bytes(value_old_issue_url)?,
    ];
    let [
        data_new_issue_number,
        data_new_issue_url,
        data_title,
        data_old_repo_full_name,
        data_old_issue_number,
        data_old_issue_url,
    ] = fields.each_ref().map(|bytes| bytes.as_ref());
    let output = [
        b"[Issue #".as_slice(),
        data_new_issue_number,
        b" ",
        data_title,
        b"](",
        data_new_issue_url,
        b") was transferred from [",
        data_old_repo_full_name,
        b"#",
        data_old_issue_number,
        b"](",
        data_old_issue_url,
        b").",
    ]
    .concat();
    python_string_from_bytes(new_issue_number.py(), &output)
}

#[pyfunction]
pub(crate) fn render_github_sponsor_notice<'py>(
    action: &str,
    values: &Bound<'py, PyTuple>,
) -> Option<Bound<'py, PyString>> {
    if values.len() > 4 {
        return None;
    }
    let fields = values
        .iter()
        .map(|value| {
            let value = value.cast_exact::<PyString>().ok()?;
            python_string_bytes(value).map(|bytes| bytes.into_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    let fields = fields.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let output = match (action, fields.as_slice()) {
        ("cancelled", [user, tier]) => {
            [*user, b" cancelled their ", *tier, b" subscription."].concat()
        }
        ("created", [user, tier]) => [*user, b" subscribed for ", *tier, b"."].concat(),
        ("edited", [user, old, new]) => [
            *user,
            b" changed who can see their sponsorship from ",
            *old,
            b" to ",
            *new,
            b".",
        ]
        .concat(),
        ("pending_cancellation", [user, tier, date]) => [
            *user,
            b"'s ",
            *tier,
            b" subscription will be cancelled on ",
            *date,
            b".",
        ]
        .concat(),
        ("pending_tier_change", [user, old, new, date]) => [
            *user,
            b"'s subscription will change from ",
            *old,
            b" to ",
            *new,
            b" on ",
            *date,
            b".",
        ]
        .concat(),
        ("tier_changed", [user, old, new]) => [
            *user,
            b" changed their subscription from ",
            *old,
            b" to ",
            *new,
            b".",
        ]
        .concat(),
        _ => return None,
    };
    python_string_from_bytes(values.py(), trim_python_whitespace(&output))
}

#[pyfunction]
pub(crate) fn render_github_pr_review_request<'py>(
    sender: &Bound<'py, PyAny>,
    reviewer: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    requested: bool,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let reviewer = reviewer.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let reviewer = python_string_bytes(reviewer)?;
    let number = python_string_bytes(&number)?;
    let url = python_string_bytes(url)?;
    let title = if title.is_none() {
        None
    } else {
        Some(python_string_bytes(title.cast_exact::<PyString>().ok()?)?)
    };
    let (before_reviewer, after_reviewer): (&[u8], &[u8]) = if requested {
        (b" requested ", b" for a review on [PR #")
    } else {
        (b" removed the review request for ", b" from [PR #")
    };
    let (title_separator, title) = match title.as_deref() {
        Some(title) => (b" ".as_slice(), title),
        None => (b"".as_slice(), b"".as_slice()),
    };
    let text = [
        sender.as_ref(),
        before_reviewer,
        reviewer.as_ref(),
        after_reviewer,
        number.as_ref(),
        title_separator,
        title,
        b"](",
        url.as_ref(),
        b").",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_pr_label<'py>(
    sender: &Bound<'py, PyAny>,
    label: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    added: bool,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let label = label.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let label = python_string_bytes(label)?;
    let number = python_string_bytes(&number)?;
    let url = python_string_bytes(url)?;
    let (before_label, after_label): (&[u8], &[u8]) = if added {
        (b" added the label `", b"` on [PR #")
    } else {
        (b" removed the label `", b"` from [PR #")
    };
    let text = [
        sender.as_ref(),
        before_label,
        label.as_ref(),
        after_label,
        number.as_ref(),
        b"](",
        url.as_ref(),
        b").",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_team_membership<'py>(
    sender: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    user: &Bound<'_, PyAny>,
    user_url: &Bound<'_, PyAny>,
    team: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let action = action.cast_exact::<PyString>().ok()?;
    let user = user.cast_exact::<PyString>().ok()?;
    let user_url = user_url.cast_exact::<PyString>().ok()?;
    let team = team.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let action = python_string_bytes(action)?;
    let user = python_string_bytes(user)?;
    let user_url = python_string_bytes(user_url)?;
    let team = python_string_bytes(team)?;
    let preposition: &[u8] = if action.as_ref() == b"removed" {
        b" from the "
    } else {
        b" to the "
    };
    let text = [
        sender.as_ref(),
        b" ",
        action.as_ref(),
        b" [",
        user.as_ref(),
        b"](",
        user_url.as_ref(),
        b")",
        preposition,
        team.as_ref(),
        b" team.",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_repository_member<'py>(
    sender: &Bound<'py, PyAny>,
    action: &Bound<'_, PyAny>,
    user: &Bound<'_, PyAny>,
    user_url: &Bound<'_, PyAny>,
    repo: &Bound<'_, PyAny>,
    repo_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let action = action.cast_exact::<PyString>().ok()?;
    let user = user.cast_exact::<PyString>().ok()?;
    let user_url = user_url.cast_exact::<PyString>().ok()?;
    let repo = repo.cast_exact::<PyString>().ok()?;
    let repo_url = repo_url.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let action = python_string_bytes(action)?;
    let user = python_string_bytes(user)?;
    let user_url = python_string_bytes(user_url)?;
    let repo = python_string_bytes(repo)?;
    let repo_url = python_string_bytes(repo_url)?;
    let text = [
        sender.as_ref(),
        b" ",
        action.as_ref(),
        b" [",
        user.as_ref(),
        b"](",
        user_url.as_ref(),
        b") to [",
        repo.as_ref(),
        b"](",
        repo_url.as_ref(),
        b").",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_comment_action<'py>(
    action: &Bound<'py, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = action.py();
    let action = action.cast_exact::<PyString>().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let action = python_string_bytes(action)?;
    let url = python_string_bytes(url)?;
    let text = if action.as_ref() == b"created" {
        [b"[commented](".as_slice(), url.as_ref(), b") on"].concat()
    } else {
        [action.as_ref(), b" a [comment](", url.as_ref(), b") on"].concat()
    };
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_review_title<'py>(
    number: &Bound<'py, PyAny>,
    title: &Bound<'_, PyAny>,
    is_comment: bool,
) -> Option<Bound<'py, PyString>> {
    let py = number.py();
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title)?;
    let prefix: &[u8] = if is_comment { b"on #" } else { b"for #" };
    let text = [prefix, number.as_ref(), b" ", title.as_ref()].concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_label<'py>(
    sender: &Bound<'py, PyAny>,
    label: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    added: bool,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let label = label.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let label = python_string_bytes(label)?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title)?;
    let url = python_string_bytes(url)?;
    let (verb, preposition): (&[u8], &[u8]) = if added {
        (b" added the ", b" label to [discussion #")
    } else {
        (b" removed the ", b" label from [discussion #")
    };
    let text = [
        sender.as_ref(),
        verb,
        label.as_ref(),
        preposition,
        number.as_ref(),
        title.as_ref(),
        b"](",
        url.as_ref(),
        b").",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_category<'py>(
    sender: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    old_category: &Bound<'_, PyAny>,
    new_category: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let old_category = old_category.cast_exact::<PyString>().ok()?;
    let new_category = new_category.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title)?;
    let url = python_string_bytes(url)?;
    let old_category = python_string_bytes(old_category)?;
    let new_category = python_string_bytes(new_category)?;
    let text = [
        sender.as_ref(),
        b" changed the category of [discussion #",
        number.as_ref(),
        title.as_ref(),
        b"](",
        url.as_ref(),
        b") from ",
        old_category.as_ref(),
        b" to ",
        new_category.as_ref(),
        b".",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_state<'py>(
    sender: &Bound<'py, PyAny>,
    verb: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    reason: &Bound<'_, PyAny>,
    closed: bool,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let verb = verb.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    let url = url.cast_exact::<PyString>().ok()?;
    let reason = reason.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let verb = python_string_bytes(verb)?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title)?;
    let url = python_string_bytes(url)?;
    let reason = python_string_bytes(reason)?;
    let separator: &[u8] = if closed { b" as " } else { b"" };
    let text = [
        sender.as_ref(),
        b" ",
        verb.as_ref(),
        b" [discussion #",
        number.as_ref(),
        title.as_ref(),
        b"](",
        url.as_ref(),
        b")",
        separator,
        reason.as_ref(),
        b".",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_simple<'py>(
    sender: &Bound<'py, PyAny>,
    verb: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = sender.cast_exact::<PyString>().ok()?;
    let verb = verb.cast_exact::<PyString>().ok()?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let title = title.cast_exact::<PyString>().ok()?;
    let sender = python_string_bytes(sender)?;
    let verb = python_string_bytes(verb)?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title)?;
    let text = if url.is_none() {
        [
            sender.as_ref(),
            b" ",
            verb.as_ref(),
            b" discussion #",
            number.as_ref(),
            title.as_ref(),
            b".",
        ]
        .concat()
    } else {
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        [
            sender.as_ref(),
            b" ",
            verb.as_ref(),
            b" [discussion #",
            number.as_ref(),
            title.as_ref(),
            b"](",
            url.as_ref(),
            b").",
        ]
        .concat()
    };
    python_string_from_bytes(py, &text)
}

#[pyfunction]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_github_discussion_transfer<'py>(
    sender: &Bound<'py, PyAny>,
    verb: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    old_repo: &Bound<'_, PyAny>,
    new_repo: &Bound<'_, PyAny>,
    new_number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = python_string_bytes(sender.cast_exact::<PyString>().ok()?)?;
    let verb = python_string_bytes(verb.cast_exact::<PyString>().ok()?)?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = python_string_bytes(&number)?;
    let title = python_string_bytes(title.cast_exact::<PyString>().ok()?)?;
    let old_repo = python_string_bytes(old_repo.cast_exact::<PyString>().ok()?)?;
    let new_repo = python_string_bytes(new_repo.cast_exact::<PyString>().ok()?)?;
    let new_number = new_number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let new_number = python_string_bytes(&new_number)?;
    let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
    let text = [
        sender.as_ref(),
        b" ",
        verb.as_ref(),
        b" discussion #",
        number.as_ref(),
        title.as_ref(),
        b" from ",
        old_repo.as_ref(),
        b" to ",
        new_repo.as_ref(),
        b" as [discussion #",
        new_number.as_ref(),
        b"](",
        url.as_ref(),
        b").",
    ]
    .concat();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_answer<'py>(
    sender: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    opening_fence: &Bound<'_, PyAny>,
    body: &Bound<'_, PyAny>,
    closing_fence: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = python_string_bytes(sender.cast_exact::<PyString>().ok()?)?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = python_string_bytes(&number)?;
    let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
    let prefix = [
        sender.as_ref(),
        b" marked [comment #",
        number.as_ref(),
        b"](",
        url.as_ref(),
        b")",
    ];
    if opening_fence.is_none() && body.is_none() && closing_fence.is_none() {
        let suffix: &[&[u8]] = &[b" as not the answer."];
        let text: Vec<u8> = prefix
            .into_iter()
            .chain(suffix.iter().copied())
            .flatten()
            .copied()
            .collect();
        return python_string_from_bytes(py, &text);
    }
    let opening_fence = python_string_bytes(opening_fence.cast_exact::<PyString>().ok()?)?;
    let closing_fence = python_string_bytes(closing_fence.cast_exact::<PyString>().ok()?)?;
    let body = python_string_bytes(body.cast_exact::<PyString>().ok()?)?;
    let suffix: &[&[u8]] = &[
        b" as the answer:\n\n",
        opening_fence.as_ref(),
        b" quote\n",
        body.as_ref(),
        b"\n",
        closing_fence.as_ref(),
    ];
    let text: Vec<u8> = prefix
        .into_iter()
        .chain(suffix.iter().copied())
        .flatten()
        .copied()
        .collect();
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_github_discussion_content<'py>(
    action: &str,
    fields: &Bound<'py, PyDict>,
) -> Option<Bound<'py, PyString>> {
    let py = fields.py();
    let get = |key| {
        python_string_bytes(fields.get_item(key).ok()??.cast_exact::<PyString>().ok()?)
            .map(std::borrow::Cow::into_owned)
    };
    let number = fields.get_item("discussion_number").ok()??;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = python_string_bytes(&number)?;
    let sender = get("sender")?;
    let url = get("url")?;
    let text = match action {
        "created" => {
            let category = get("category")?;
            let opening = get("body_fence")?;
            let title = get("title")?;
            let body = get("body")?;
            let closing = get("closing_fence")?;
            [
                sender.as_slice(),
                b" created [discussion #",
                number.as_ref(),
                b"](",
                url.as_ref(),
                b") in ",
                category.as_ref(),
                b":\n\n",
                opening.as_ref(),
                b" quote\n### ",
                title.as_ref(),
                b"\n",
                body.as_ref(),
                b"\n",
                closing.as_ref(),
            ]
            .concat()
        }
        "edited_title" => {
            let configured_title = get("configured_title")?;
            let title = get("title")?;
            [
                sender.as_slice(),
                b" edited the title of [discussion #",
                number.as_ref(),
                configured_title.as_ref(),
                b"](",
                url.as_ref(),
                b"):\n\n``` quote\n### ",
                title.as_ref(),
                b"\n```",
            ]
            .concat()
        }
        "edited_body" => {
            let configured_title = get("configured_title")?;
            let opening = get("body_fence")?;
            let body = get("body")?;
            let closing = get("closing_fence")?;
            [
                sender.as_slice(),
                b" edited [discussion #",
                number.as_ref(),
                configured_title.as_ref(),
                b"](",
                url.as_ref(),
                b"):\n\n",
                opening.as_ref(),
                b" quote\n",
                body.as_ref(),
                b"\n",
                closing.as_ref(),
            ]
            .concat()
        }
        _ => return None,
    };
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_prepared_pr_event_header<'py>(
    sender: &Bound<'py, PyAny>,
    verb: &Bound<'_, PyAny>,
    reference: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = sender.py();
    let sender = python_string_bytes(sender.cast_exact::<PyString>().ok()?)?;
    let verb = python_string_bytes(verb.cast_exact::<PyString>().ok()?)?;
    let mut text = [sender.as_ref(), b" ", verb.as_ref()].concat();
    if !reference.is_none() {
        let reference = reference.cast_exact::<PyTuple>().ok()?;
        if reference.len() != 5 {
            return None;
        }
        let assignee = reference.get_item(0).ok()?;
        let kind = reference.get_item(1).ok()?;
        let number = reference.get_item(2).ok()?;
        let title = reference.get_item(3).ok()?;
        let url = reference.get_item(4).ok()?;
        let assignee = python_string_bytes(assignee.cast_exact::<PyString>().ok()?)?;
        let kind = python_string_bytes(kind.cast_exact::<PyString>().ok()?)?;
        let number = python_string_bytes(number.cast_exact::<PyString>().ok()?)?;
        let title = python_string_bytes(title.cast_exact::<PyString>().ok()?)?;
        let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
        for part in [
            assignee.as_ref(),
            b" [",
            kind.as_ref(),
            number.as_ref(),
            title.as_ref(),
            b"](",
            url.as_ref(),
            b")",
        ] {
            text.extend_from_slice(part);
        }
    }
    python_string_from_bytes(py, &text)
}

#[pyfunction]
pub(crate) fn render_bitbucket_fork<'py>(
    actor: &Bound<'py, PyAny>,
    fork_name: &Bound<'_, PyAny>,
    fork_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = actor.py();
    let actor = python_string_bytes(actor.cast_exact::<PyString>().ok()?)?;
    let fork_name = python_string_bytes(fork_name.cast_exact::<PyString>().ok()?)?;
    let fork_url = python_string_bytes(fork_url.cast_exact::<PyString>().ok()?)?;
    let parts: [&[u8]; 6] = [
        &actor,
        b" forked the repository into [",
        &fork_name,
        b"](",
        &fork_url,
        b").",
    ];
    python_string_from_bytes(py, &parts.concat())
}

#[pyfunction]
pub(crate) fn render_bitbucket_commit_status<'py>(
    key: &Bound<'py, PyAny>,
    system_url: &Bound<'_, PyAny>,
    commit_info: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = key.py();
    let key = python_string_bytes(key.cast_exact::<PyString>().ok()?)?;
    let url = python_string_bytes(system_url.cast_exact::<PyString>().ok()?)?;
    let commit = python_string_bytes(commit_info.cast_exact::<PyString>().ok()?)?;
    let status = python_string_bytes(status.cast_exact::<PyString>().ok()?)?;
    let parts: [&[u8]; 9] = [
        b"[System ",
        &key,
        b"](",
        &url,
        b") changed status of ",
        &commit,
        b" to ",
        &status,
        b".",
    ];
    python_string_from_bytes(py, &parts.concat())
}

fn render_bitbucket_repo_field(
    actor: &[u8],
    change: &[u8],
    repo: &[u8],
    new: &[u8],
    old: Option<&[u8]>,
    newline: bool,
) -> Option<Vec<u8>> {
    let ending = if new.last()?.is_ascii_punctuation() {
        b"**".as_slice()
    } else {
        b"**.".as_slice()
    };
    let mut parts = vec![
        actor,
        b" changed the ",
        change,
        b" of the **",
        repo,
        b"** repo",
    ];
    if let Some(old) = old {
        parts.extend([b" from **".as_slice(), old, b"**"]);
    }
    parts.extend([b" to **".as_slice(), new, ending]);
    if newline {
        parts.push(b"\n");
    }
    Some(parts.concat())
}

#[pyfunction]
pub(crate) fn render_bitbucket_repo_update<'py>(
    actor: &Bound<'py, PyAny>,
    change: &Bound<'_, PyAny>,
    repo_name: &Bound<'_, PyAny>,
    new: &Bound<'_, PyAny>,
    old: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = actor.py();
    let actor = python_string_bytes(actor.cast_exact::<PyString>().ok()?)?;
    let change = python_string_bytes(change.cast_exact::<PyString>().ok()?)?;
    let repo = python_string_bytes(repo_name.cast_exact::<PyString>().ok()?)?;
    let new = python_string_bytes(new.cast_exact::<PyString>().ok()?)?;
    let old = if old.is_none() {
        None
    } else {
        Some(python_string_bytes(old.cast_exact::<PyString>().ok()?)?)
    };
    python_string_from_bytes(
        py,
        &render_bitbucket_repo_field(&actor, &change, &repo, &new, old.as_deref(), true)?,
    )
}

#[pyfunction]
pub(crate) fn render_datacenter_rename<'py>(
    actor: &Bound<'py, PyAny>,
    original: &Bound<'_, PyAny>,
    old: &Bound<'_, PyAny>,
    new: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = actor.py();
    let actor = python_string_bytes(actor.cast_exact::<PyString>().ok()?)?;
    let repo = python_string_bytes(original.cast_exact::<PyString>().ok()?)?;
    let old = python_string_bytes(old.cast_exact::<PyString>().ok()?)?;
    let new = python_string_bytes(new.cast_exact::<PyString>().ok()?)?;
    python_string_from_bytes(
        py,
        &render_bitbucket_repo_field(&actor, b"name", &repo, &new, Some(&old), false)?,
    )
}

#[pyfunction]
pub(crate) fn render_datacenter_pr_review<'py>(
    kind: u8,
    user: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    title: &Bound<'_, PyAny>,
    assignees: &Bound<'_, PyAny>,
    punctuation: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = user.py();
    let user = python_string_bytes(user.cast_exact::<PyString>().ok()?)?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = python_string_bytes(&number)?;
    let url = python_string_bytes(url.cast_exact::<PyString>().ok()?)?;
    let punctuation = python_string_bytes(punctuation.cast_exact::<PyString>().ok()?)?;
    let mut result = user.into_owned();
    result.extend_from_slice(match kind {
        0 => b" marked [PR #",
        1 => b" reassigned [PR #",
        2 => b" removed all reviewers from [PR #",
        _ => return None,
    });
    result.extend_from_slice(&number);
    if !title.is_none() {
        let title = python_string_bytes(title.cast_exact::<PyString>().ok()?)?;
        result.push(b' ');
        result.extend_from_slice(&title);
    }
    result.extend_from_slice(b"](");
    result.extend_from_slice(&url);
    result.push(b')');
    match kind {
        0 => result.extend_from_slice(b" as \"needs work\"."),
        1 => {
            let assignees = python_string_bytes(assignees.cast_exact::<PyString>().ok()?)?;
            result.extend_from_slice(b" to ");
            result.extend_from_slice(&assignees);
            result.push(b'.');
        }
        2 if title.is_none() => result.push(b'.'),
        _ => {}
    }
    result.extend_from_slice(&punctuation);
    python_string_from_bytes(py, &result)
}

#[pyfunction]
pub(crate) fn render_datacenter_fork<'py>(
    display: &Bound<'py, PyAny>,
    username: &Bound<'_, PyAny>,
    fork_name: &Bound<'_, PyAny>,
    fork_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = display.py();
    let display = python_string_bytes(display.cast_exact::<PyString>().ok()?)?;
    let username = python_string_bytes(username.cast_exact::<PyString>().ok()?)?;
    let fork_name = python_string_bytes(fork_name.cast_exact::<PyString>().ok()?)?;
    let url = python_string_bytes(fork_url.cast_exact::<PyString>().ok()?)?;
    let parts: [&[u8]; 9] = [
        b"User ",
        &display,
        b"(login: ",
        &username,
        b") forked the repository into [",
        &fork_name,
        b"](",
        &url,
        b").",
    ];
    python_string_from_bytes(py, &parts.concat())
}

#[pyfunction]
pub(crate) fn render_datacenter_branch_update<'py>(
    user: &Bound<'py, PyAny>,
    branch: &Bound<'_, PyAny>,
    head: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = user.py();
    let user = python_string_bytes(user.cast_exact::<PyString>().ok()?)?;
    let branch = python_string_bytes(branch.cast_exact::<PyString>().ok()?)?;
    let head = python_string_bytes(head.cast_exact::<PyString>().ok()?)?;
    let parts: [&[u8]; 6] = [
        &user,
        b" pushed to branch ",
        &branch,
        b". Head is now ",
        &head,
        b".",
    ];
    python_string_from_bytes(py, &parts.concat())
}

#[pyfunction]
pub(crate) fn render_gogs_comment_action<'py>(
    action: &Bound<'py, PyAny>,
    comment_url: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = action.py();
    let action = python_string_bytes(action.cast_exact::<PyString>().ok()?)?;
    let url = python_string_bytes(comment_url.cast_exact::<PyString>().ok()?)?;
    let mut result = if action.as_ref() == b"created" {
        b"[commented](".to_vec()
    } else {
        let mut result = action.into_owned();
        result.extend_from_slice(b" a [comment](");
        result
    };
    result.extend_from_slice(&url);
    result.extend_from_slice(b") on");
    python_string_from_bytes(py, &result)
}

#[pyfunction]
pub(crate) fn render_gogs_item_url<'py>(
    repo_url: &Bound<'py, PyAny>,
    number: &Bound<'_, PyAny>,
    pull_request: bool,
) -> Option<Bound<'py, PyString>> {
    let py = repo_url.py();
    let repo = python_string_bytes(repo_url.cast_exact::<PyString>().ok()?)?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = python_string_bytes(&number)?;
    let segment = if pull_request {
        b"/pulls/".as_slice()
    } else {
        b"/issues/".as_slice()
    };
    python_string_from_bytes(py, &[&repo, segment, &number].concat())
}

#[pyfunction]
pub(crate) fn format_gogs_push_branch<'py>(
    branch: &Bound<'py, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = branch.py();
    let branch = python_string_bytes(branch.cast_exact::<PyString>().ok()?)?;
    let marker = b"refs/heads/";
    let mut remaining = branch.as_ref();
    let mut output = Vec::with_capacity(remaining.len());
    while let Some(index) = remaining
        .windows(marker.len())
        .position(|part| part == marker)
    {
        output.extend_from_slice(&remaining[..index]);
        remaining = &remaining[index + marker.len()..];
    }
    output.extend_from_slice(remaining);
    python_string_from_bytes(py, &output)
}

#[pyfunction]
pub(crate) fn render_gogs_branch_url<'py>(
    repo_url: &Bound<'py, PyAny>,
    branch: &Bound<'_, PyAny>,
) -> Option<Bound<'py, PyString>> {
    let py = repo_url.py();
    let repo = python_string_bytes(repo_url.cast_exact::<PyString>().ok()?)?;
    let branch = python_string_bytes(branch.cast_exact::<PyString>().ok()?)?;
    python_string_from_bytes(py, &[&repo, b"/src/".as_slice(), &branch].concat())
}

#[pyfunction]
pub(crate) fn format_gogs_author_word(name: &Bound<'_, PyAny>) -> Option<String> {
    let name = name.cast_exact::<PyString>().ok()?.to_str().ok()?;
    name.split(py_space)
        .find(|word| !word.is_empty())
        .map(str::to_owned)
}
