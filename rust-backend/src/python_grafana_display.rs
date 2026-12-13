//! Render the existing Grafana 7 notification after Django has parsed it.

use std::fmt::Write as _;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyList, PyString, PyTuple};

use crate::draft_text::is_python_whitespace;

fn text<'a>(value: &'a Bound<'_, PyAny>) -> Option<&'a str> {
    value.cast_exact::<PyString>().ok()?.to_str().ok()
}

#[pyfunction]
pub(crate) fn render_prepared_grafana_legacy(
    fields: &Bound<'_, PyTuple>,
    matches: &Bound<'_, PyList>,
) -> Option<String> {
    let [state, rule, url, message, image] = fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let state = text(&state)?;
    let icon = match state {
        "alerting" => ":alert:",
        "ok" => ":squared_ok:",
        "no_data" | "paused" | "pending" | "unknown" => ":info:",
        _ => return None,
    };
    let rule = text(&rule)?;
    let url = text(&url)?;
    let mut body = format!(
        "{icon} **{}**\n\n[{rule}]({url})\n\n",
        state.to_ascii_uppercase()
    );
    if !message.is_none() {
        write!(body, "{}\n\n", text(&message)?).ok()?;
    }
    for value in matches.iter() {
        let row = value.cast_exact::<PyTuple>().ok()?;
        if row.len() != 2 {
            return None;
        }
        let metric = row.get_item(0).ok()?;
        let measured = row.get_item(1).ok()?;
        writeln!(body, "**{}:** {}", text(&metric)?, text(&measured)?).ok()?;
    }
    if !image.is_none() {
        write!(body, "\n[Click to view visualization]({})", text(&image)?).ok()?;
    }
    let trimmed = body.trim_matches(is_python_whitespace);
    Some(trimmed.to_owned())
}

fn append_rows(body: &mut String, rows: &Bound<'_, PyList>) -> Option<()> {
    for value in rows.iter() {
        let row = value.cast_exact::<PyTuple>().ok()?;
        if row.len() != 2 {
            return None;
        }
        let key = row.get_item(0).ok()?;
        let value = row.get_item(1).ok()?;
        writeln!(body, "- {}: {}", text(&key)?, text(&value)?).ok()?;
    }
    Some(())
}

#[pyfunction]
pub(crate) fn render_prepared_grafana_current(
    alert: &Bound<'_, PyAny>,
) -> Option<(String, String)> {
    let status_obj = alert.getattr("status").ok()?;
    let status = text(&status_obj)?;
    let icon = match status {
        "firing" => ":alert:",
        "resolved" => ":checkbox:",
        _ => return None,
    };
    let title = alert.getattr("topic_label").ok()?;
    let title = text(&title)?;
    let mut body = format!("{icon} **{}**\n\n", status.to_ascii_uppercase());
    if alert.getattr("has_name").ok()?.is_truthy().ok()? {
        write!(body, "**{title}**\n\n").ok()?;
    }
    let start = alert.getattr("start").ok()?;
    write!(body, "This alert was fired at {}.", text(&start)?).ok()?;
    let end = alert.getattr("end").ok()?;
    if !end.is_none() {
        write!(body, "\n\nThis alert was resolved at {}.", text(&end)?).ok()?;
    }
    let labels = alert.getattr("labels").ok()?;
    let labels = labels.cast_exact::<PyList>().ok()?;
    if !labels.is_empty() {
        body.push_str("\n\nLabels:\n");
        append_rows(&mut body, labels)?;
        body.push('\n');
    }
    let values = alert.getattr("values").ok()?;
    let values = values.cast_exact::<PyList>().ok()?;
    if !values.is_empty() {
        body.push_str("Values:\n");
        append_rows(&mut body, values)?;
        body.push('\n');
    } else {
        let value_string = alert.getattr("value_string").ok()?;
        if !value_string.is_none() {
            write!(body, "Values:\n{}\n\n", text(&value_string)?).ok()?;
        }
    }
    let annotations = alert.getattr("annotations").ok()?;
    let annotations = annotations.cast_exact::<PyList>().ok()?;
    if !annotations.is_empty() {
        body.push_str("Annotations:\n");
        append_rows(&mut body, annotations)?;
    }
    for (field, label) in [
        ("generator", "Generator"),
        ("silence", "Silence"),
        ("image", "Image"),
    ] {
        let link = alert.getattr(field).ok()?;
        if !link.is_none() {
            write!(body, "\n[{label}]({})", text(&link)?).ok()?;
        }
    }
    body.push('\n');
    Some((format!("[{title}]"), body))
}

/// Preserve topic encounter order and firing-before-resolved within each topic.
#[pyfunction]
pub(crate) fn render_prepared_alertmanager_groups(
    alerts: &Bound<'_, PyList>,
) -> Option<Vec<(String, String)>> {
    struct Topic {
        name: String,
        firing: Vec<String>,
        resolved: Vec<String>,
    }
    let mut positions = std::collections::HashMap::<String, usize>::new();
    let mut topics = Vec::<Topic>::new();
    for row in alerts.iter() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        if row.len() != 3 {
            return None;
        }
        let name = row.get_item(0).ok()?;
        let status = row.get_item(1).ok()?;
        let message = row.get_item(2).ok()?;
        let name = text(&name)?;
        let status = text(&status)?;
        let message = text(&message)?.to_owned();
        let topic = *positions.entry(name.to_owned()).or_insert_with(|| {
            let index = topics.len();
            topics.push(Topic {
                name: name.to_owned(),
                firing: Vec::new(),
                resolved: Vec::new(),
            });
            index
        });
        match status {
            "firing" => topics[topic].firing.push(message),
            "resolved" => topics[topic].resolved.push(message),
            _ => return None,
        }
    }

    let mut batches = Vec::new();
    for topic in topics {
        for (prefix, messages) in [
            (":alert: **FIRING**", &topic.firing),
            (":squared_ok: **Resolved**", &topic.resolved),
        ] {
            match messages.as_slice() {
                [] => (),
                [message] => batches.push((topic.name.clone(), format!("{prefix} {message}"))),
                messages => {
                    let mut body = prefix.to_owned();
                    for message in messages {
                        write!(body, "\n* {message}").ok()?;
                    }
                    batches.push((topic.name.clone(), body));
                }
            }
        }
    }
    Some(batches)
}

#[pyfunction]
pub(crate) fn render_prepared_pingdom_status(fields: &Bound<'_, PyTuple>) -> Option<String> {
    let [service, check_type, previous, current, detail] =
        fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let service = text(&service)?;
    let check_type = text(&check_type)?;
    let previous = text(&previous)?;
    let current = text(&current)?;
    let mut body =
        format!("Service {service} changed its {check_type} status from {previous} to {current}");
    if detail.is_none() {
        body.push('.');
    } else {
        write!(body, ":\n\n``` quote\n{}\n```", text(&detail)?).ok()?;
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_statuspage_update(
    fields: &Bound<'_, PyTuple>,
) -> Option<(String, String)> {
    let [event, name, description, status, detail] =
        fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let name = text(&name)?;
    let description = text(&description)?;
    let status = text(&status)?;
    let detail = text(&detail)?;
    let body = match text(&event)? {
        "incident" => format!("**{name}**:\n* State: **{status}**\n* Description: {detail}"),
        "component" => format!("**{name}** has changed status from **{status}** to **{detail}**."),
        _ => return None,
    };
    Some((format!("{name}: {description}"), body))
}

#[pyfunction]
pub(crate) fn render_prepared_uptimerobot_transition(
    fields: &Bound<'_, PyTuple>,
) -> Option<String> {
    let [name, url, details, duration] = fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let name = text(&name)?;
    let url = text(&url)?;
    let details = text(&details)?;
    if duration.is_none() {
        Some(format!("{name} ({url}) is DOWN ({details})."))
    } else {
        let duration = text(&duration)?;
        Some(format!(
            "{name} ({url}) is back UP ({details}).\nIt was down for {duration}."
        ))
    }
}

#[pyfunction]
pub(crate) fn render_prepared_freshstatus_services(
    names: &Bound<'_, PyList>,
    remaining: usize,
) -> Option<String> {
    let mut body = String::new();
    for name in names.iter() {
        writeln!(body, "* {}", text(&name)?).ok()?;
    }
    if remaining != 0 {
        write!(body, "[and {remaining} more service(s)]").ok()?;
    }
    body.truncate(body.trim_end_matches(is_python_whitespace).len());
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_freshstatus(
    kind: &Bound<'_, PyString>,
    fields: &Bound<'_, PyDict>,
) -> Option<String> {
    let field = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let kind = kind.to_str().ok()?;
    if kind == "unsupported" {
        return Some(format!(
            "The event ({}) is not supported yet.",
            field("event_type")?
        ));
    }
    let title = field("title")?;
    let body = match kind {
        "incident_open" => format!(
            "The following incident has been opened: **{title}**\n**Description:** {}\n\
             **Start Time:** {}\n**Affected Services:**\n{}",
            field("description")?,
            field("start_time")?,
            field("affected_services")?
        ),
        "maintenance_planned" => format!(
            "The following scheduled maintenance has been opened: **{title}**\n**Description:** {}\n\
             **Scheduled Start Time:** {}\n**Scheduled End Time:** {}\n**Affected Services:**\n{}",
            field("description")?,
            field("scheduled_start_time")?,
            field("scheduled_end_time")?,
            field("affected_services")?
        ),
        "incident_closed" | "maintenance_closed" | "incident_note" | "maintenance_note" => {
            let prefix = match kind {
                "incident_closed" => "The following incident has been closed",
                "maintenance_closed" => "The following scheduled maintenance has been closed",
                "incident_note" => "The following note has been added to the incident",
                _ => "The following note has been added to the scheduled maintenance",
            };
            format!("{prefix}: **{title}**\n**Note:** {}", field("message")?)
        }
        _ => return None,
    };
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_circleci_commit_details(
    kind: u8,
    description: &Bound<'_, PyAny>,
    link: &Bound<'_, PyAny>,
    branch: &Bound<'_, PyAny>,
    author: &Bound<'_, PyAny>,
) -> Option<String> {
    let description = text(description)?;
    let link = text(link)?;
    let branch = if branch.is_none() {
        "None"
    } else {
        text(branch)?
    };
    match kind {
        0 => Some(format!(
            "\nTriggered on [\x60{description}\x60]({link}) on branch \x60{branch}\x60 by {}.\n",
            text(author)?
        )),
        1 => Some(format!(
            "\nTriggered on \x60{branch}\x60's HEAD on [{description}]({link}).\n"
        )),
        2 => Some(format!(
            "\nTriggered on the latest tag on [{description}]({link}).\n"
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_circleci_result(fields: &Bound<'_, PyTuple>) -> Option<String> {
    let [name, url, number, outcome, details] =
        fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let name = text(&name)?;
    let number = text(&number)?;
    let details = text(&details)?;
    let outcome = match text(&outcome)? {
        "success" => "has succeeded",
        "failed" => "has failed",
        "canceled" => "was canceled",
        "unauthorized" => "was unauthorized",
        "error" => "had an error",
        _ => "None",
    };
    let label = if url.is_none() {
        format!("Job \x60{name}\x60")
    } else {
        format!("Workflow [\x60{name}\x60]({})", text(&url)?)
    };
    Some(format!(
        "\n{label} within Pipeline #{number} {outcome}.\n{details}\n"
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_buildbot(fields: &Bound<'_, PyTuple>) -> Option<String> {
    let [id, name, url, status] = fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let id = text(&id)?;
    let name = text(&name)?;
    let url = text(&url)?;
    if status.is_none() {
        Some(format!("Build [#{id}]({url}) for **{name}** started."))
    } else {
        let status = text(&status)?;
        Some(format!(
            "Build [#{id}]({url}) (result: {status}) for **{name}** finished."
        ))
    }
}

#[pyfunction]
pub(crate) fn render_prepared_teamcity(fields: &Bound<'_, PyTuple>) -> Option<String> {
    let [name, url, changes_url, number, result, delta, status] =
        fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let name = text(&name)?;
    let url = text(&url)?;
    let changes_url = text(&changes_url)?;
    let number = text(&number)?;
    let result = text(&result)?;
    let delta = text(&delta)?;
    let status = match (result, delta) {
        ("success", "fixed") => "has been fixed! :thumbs_up:".to_owned(),
        ("success", _) => "was successful! :thumbs_up:".to_owned(),
        ("failure", "broken") => format!("is broken with status {}! :thumbs_down:", text(&status)?),
        ("failure", _) => format!(
            "is still broken with status {}! :thumbs_down:",
            text(&status)?
        ),
        ("running", _) => "has started.".to_owned(),
        _ => return None,
    };
    Some(format!(
        "{name} build {number} {status} See [changes]({changes_url}) and [build log]({url})."
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_appveyor(fields: &Bound<'_, PyDict>) -> Option<String> {
    let field = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    Some(format!(
        "[Build {} {} {}]({}):\n\
         * **Commit**: [{}: {}]({}) by {}\n\
         * **Started**: {}\n* **Finished**: {}",
        field("project_name")?,
        field("build_version")?,
        field("status")?,
        field("build_url")?,
        field("commit_id")?,
        field("commit_message")?,
        field("commit_url")?,
        field("committer_name")?,
        field("started")?,
        field("finished")?
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_travis(fields: &Bound<'_, PyTuple>) -> Option<String> {
    let [number, url, status, emoji, message, compare, author, event] =
        fields.iter().collect::<Vec<_>>().try_into().ok()?;
    let number = text(&number)?;
    let url = text(&url)?;
    let status = text(&status)?;
    let emoji = text(&emoji)?;
    let message = text(&message)?;
    let compare = text(&compare)?;
    let author = text(&author)?;
    let event = text(&event)?;
    let mut body = format!(
        "{emoji} Build [#{number}]({url}) **{status}** for commit [{message}]({compare}) by {author}"
    );
    if matches!(event, "api" | "cron") {
        write!(body, " (triggered by {event})").ok()?;
    }
    body.push('.');
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_semaphore(
    kind: &Bound<'_, PyString>,
    fields: &Bound<'_, PyDict>,
) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let kind = kind.to_str().ok()?;
    if matches!(kind, "build" | "deploy") {
        let build_number = get("build_number")?;
        let build_url = get("build_url")?;
        let status = get("status")?;
        let mut body = if kind == "build" {
            format!("[Build {build_number}]({build_url}) {status}:")
        } else {
            format!(
                "[Deploy {}]({}) of [build {build_number}]({build_url}) {status}:",
                get("deploy_number")?,
                get("deploy_url")?
            )
        };
        write!(
            body,
            "\n* **Commit**: [{}: {}]({})\n* **Author**: {}",
            get("commit_hash")?,
            get("commit_message")?,
            get("commit_url")?,
            get("email")?
        )
        .ok()?;
        if kind == "deploy" {
            write!(body, "\n* **Server**: {}", get("server_name")?).ok()?;
        }
        return Some(body);
    }

    let mut body = format!(
        "[{}]({}) pipeline **{}**",
        get("pipeline_name")?,
        get("workflow_url")?,
        get("pipeline_result")?
    );
    let detail = match kind {
        "gh_push" => format!(
            "**Commit**: [({})]({}) {}",
            get("commit_hash")?,
            get("commit_url")?,
            get("commit_message")?
        ),
        "push" => format!(
            "**Commit**: ({}) {}",
            get("commit_hash")?,
            get("commit_message")?
        ),
        "gh_pull_request" => format!(
            "**Pull request**: [{}]({})",
            get("pull_request_title")?,
            get("pull_request_url")?
        ),
        "pull_request" => format!(
            "**Pull request**: {} (#{})",
            get("pull_request_title")?,
            get("pull_request_number")?
        ),
        "gh_tag" => format!("**Tag**: [{}]({})", get("tag_name")?, get("tag_url")?),
        "tag" => format!("**Tag**: {}", get("tag_name")?),
        "default" => {
            write!(body, " for {} event", get("event_name")?).ok()?;
            return Some(body);
        }
        _ => return None,
    };
    write!(body, ":\n* {detail}").ok()?;
    if !matches!(kind, "tag" | "gh_tag") {
        write!(body, "\n* **Branch**: {}", get("branch_name")?).ok()?;
    }
    let author = get("author_name")?;
    if kind.starts_with("gh_") {
        write!(body, "\n* **Author**: [{author}]({})", get("author_url")?).ok()?;
    } else {
        write!(body, "\n* **Author**: {author}").ok()?;
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_gocd(fields: &Bound<'_, PyDict>, completed: bool) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let status = get("status")?;
    let pipeline = get("pipeline")?;
    let stage = get("stage")?;
    let commit = get("commit_details")?;
    let start = get("start_time")?;
    if completed {
        Some(format!(
            "\n{} **Build {status}**: {pipeline} / {stage}\n- **Commit**: {commit}\n\
             - **Started**: <time:{start}>\n- **Finished**: <time:{}>\n",
            get("emoji")?,
            get("end_time")?
        ))
    } else {
        Some(format!(
            "\n**Pipeline {status}**: {pipeline} / {stage}\n- **Commit**: {commit}\n\
             - **Started**: <time:{start}>\n"
        ))
    }
}

#[pyfunction]
pub(crate) fn group_prepared_gocd_jobs(jobs: &Bound<'_, PyList>) -> Option<String> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut indices = std::collections::HashMap::new();
    for row in jobs.iter() {
        let row = row.cast_exact::<PyTuple>().ok()?;
        let [result, name] = row.iter().collect::<Vec<_>>().try_into().ok()?;
        let result = text(&result)?;
        let name = text(&name)?;
        let index = *indices.entry(result.to_owned()).or_insert_with(|| {
            let i = groups.len();
            groups.push((result.to_owned(), Vec::new()));
            i
        });
        groups[index].1.push(format!("\x60{name}\x60"));
    }
    let mut body = String::new();
    for (result, names) in groups {
        writeln!(body, "- **{result}**: {}", names.join(", ")).ok()?;
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_codeship(
    build_url: &Bound<'_, PyAny>,
    committer: &Bound<'_, PyAny>,
    branch: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
) -> Option<String> {
    let build_url = text(build_url)?;
    let committer = text(committer)?;
    let branch = text(branch)?;
    let status = match text(status)? {
        "testing" => "started".to_owned(),
        "error" => "failed".to_owned(),
        "success" => "succeeded".to_owned(),
        status => format!("has {status} status"),
    };
    Some(format!(
        "[Build]({build_url}) triggered by {committer} on {branch} branch {status}."
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_sentry_traceback(lines: &Bound<'_, PyList>) -> Option<String> {
    let mut body = String::new();
    for line in lines.iter() {
        let line = text(&line)?;
        if !line.is_empty() {
            body.push_str("     ");
            body.push_str(line);
        }
        body.push('\n');
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_sentry_issue(
    action: &Bound<'_, PyAny>,
    fields: &Bound<'_, PyDict>,
) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let title = get("title")?;
    match text(action)? {
        "created" => {
            let emoji = get("severity_emoji")?;
            let prefix = if emoji.is_empty() {
                String::new()
            } else {
                format!("{emoji} ")
            };
            let level = get("level")?;
            let time = get("global_time")?;
            let assignee = get("assignee")?;
            Some(format!(
                "{prefix}**New issue created:** {title}\n\x60\x60\x60quote\n\
                 **level:** {level}\n**timestamp:** {time}\n**assignee:** {assignee}\n\x60\x60\x60"
            ))
        }
        "resolved" => Some(format!(
            "\nIssue **{title}** was marked as resolved by **{}**.\n",
            get("actor")?
        )),
        "assigned" => Some(format!(
            "\nIssue **{title}** has now been assigned to **{}** by **{}**.\n",
            get("assignee")?,
            get("actor")?
        )),
        "ignored" => Some(format!(
            "\nIssue **{title}** was ignored by **{}**.\n",
            get("actor")?
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_rundeck(
    fields: &Bound<'_, PyDict>,
    status: &Bound<'_, PyAny>,
    running_long: bool,
) -> Option<String> {
    let (label, emoji) = match text(status)? {
        "failed" => ("has failed", "cross_mark"),
        "succeeded" => ("has succeeded", "check"),
        "running" if running_long => ("is running long", "time_ticking"),
        "running" | "scheduled" => ("has started", "running"),
        _ => return None,
    };
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let execution_id = fields.get_item("execution_id").ok()??;
    let execution_id = execution_id.cast_exact::<PyInt>().ok()?.str().ok()?;
    let execution_id = execution_id.to_str().ok()?;
    Some(format!(
        "[{}]({}) execution [#{execution_id}]({}) for {} {label}. :{emoji}:",
        get("job_name")?,
        get("job_link")?,
        get("execution_link")?,
        get("project_name")?
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_ansible_tower(
    fields: &Bound<'_, PyDict>,
    is_job: bool,
) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    let id = fields.get_item("id").ok()??;
    let id = id.cast_exact::<PyInt>().ok()?.str().ok()?;
    let id = id.to_str().ok()?;
    let mut body = format!(
        "{}: [#{id} {}]({}) {}",
        get("friendly_name")?,
        get("name")?,
        get("url")?,
        get("status")?
    );
    if is_job {
        write!(body, ":\n{}", get("hosts_final_data")?).ok()?;
    } else {
        body.push('.');
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_ansible_hosts(rows: &Bound<'_, PyList>) -> Option<String> {
    let mut hosts = Vec::new();
    for row in rows.iter() {
        let row = row.cast_exact::<PyDict>().ok()?;
        let get = |key| Some(text(&row.get_item(key).ok()??)?.to_owned());
        hosts.push((get("hostname")?, get("status")?));
    }
    hosts.sort_by(|left, right| left.0.cmp(&right.0));
    let mut body = String::new();
    for (hostname, status) in hosts {
        writeln!(body, "* {hostname}: {status}").ok()?;
    }
    Some(body)
}

#[pyfunction]
pub(crate) fn render_prepared_dbt(
    fields: &Bound<'_, PyDict>,
    emoji: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
    run_text: &Bound<'_, PyAny>,
    job_text: &Bound<'_, PyAny>,
) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    Some(format!(
        "\n{} {} {} {} in **{}**.\n\n{} was {} at <time:{}>.\n",
        text(emoji)?,
        get("job_name")?,
        text(run_text)?,
        text(status)?,
        get("environment")?,
        text(job_text)?,
        get("run_reason")?,
        get("start_time")?
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_front_interaction(
    variant: &Bound<'_, PyAny>,
    actor: &Bound<'_, PyAny>,
    value: &Bound<'_, PyAny>,
) -> Option<String> {
    let actor = text(actor)?;
    let value = text(value)?;
    match text(variant)? {
        "comment" => Some(format!(
            "**{actor}** left a comment:\n```quote\n{value}\n```"
        )),
        "assign" if actor == value => Some(format!("**{actor}** assigned themselves.")),
        "assign" => Some(format!("**{actor}** assigned **{value}**.")),
        "tag" => Some(format!("**{actor}** added tag **{value}**.")),
        "untag" => Some(format!("**{actor}** removed tag **{value}**.")),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_front_message(
    label: &Bound<'_, PyAny>,
    link: &Bound<'_, PyAny>,
    sender: &Bound<'_, PyAny>,
    recipient: &Bound<'_, PyAny>,
    subject: &Bound<'_, PyAny>,
) -> Option<String> {
    let label = text(label)?;
    let link = text(link)?;
    let sender = text(sender)?;
    let recipient = text(recipient)?;
    let line = format!("[{label}]({link}) from **{sender}** to **{recipient}**");
    match label {
        "Outbound reply" if subject.is_none() => Some(format!("{line}.")),
        "Inbound message" | "Outbound message" => Some(format!(
            "{line}:\n```quote\n*Subject*: {}\n```",
            text(subject)?
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_front_lifecycle(
    action: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
) -> Option<String> {
    let action = text(action)?;
    match action {
        "Unassigned" | "Archived" | "Reopened" | "Deleted" | "Restored" => {
            Some(format!("{action} by **{}**.", text(name)?))
        }
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_delighted(
    email: &Bound<'_, PyAny>,
    score: &Bound<'_, PyAny>,
    comment: &Bound<'_, PyAny>,
    promoter: bool,
) -> Option<String> {
    let prefix = if promoter {
        "Kudos! You have a new promoter."
    } else {
        "Great! You have new feedback."
    };
    Some(format!(
        "{prefix} Score of {}/10 from {}:\n\n``` quote\n{}\n```",
        text(score)?,
        text(email)?,
        text(comment)?,
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_freshping(
    request_url: &Bound<'_, PyAny>,
    http_status_code: &Bound<'_, PyAny>,
) -> Option<String> {
    let request_url = text(request_url)?;
    if http_status_code.is_none() {
        return Some(format!(
            "{request_url} is back up and no longer unreachable."
        ));
    }
    let code = http_status_code.cast_exact::<PyInt>().ok()?.str().ok()?;
    let code = code.to_str().ok()?;
    Some(format!(
        "{request_url} has just become unreachable.\nError code: {code}."
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_airbrake(fields: &Bound<'_, PyDict>) -> Option<String> {
    let get = |key| Some(text(&fields.get_item(key).ok()??)?.to_owned());
    Some(format!(
        "[{}]({}): \"{}\" occurred.",
        get("error_class")?,
        get("error_url")?,
        get("error_message")?
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_raygun(
    kind: &Bound<'_, PyAny>,
    fields: &Bound<'_, PyTuple>,
) -> Option<String> {
    let get = |index| Some(text(&fields.get_item(index).ok()?)?.to_owned());
    let integer = |index| {
        let field = fields.get_item(index).ok()?;
        let field = field.cast_exact::<PyInt>().ok()?.str().ok()?;
        Some(field.to_str().ok()?.to_owned())
    };
    match (text(kind)?, fields.len()) {
        ("stats", 2) => Some(format!(
            "* {} users affected with {} total occurrences\n",
            integer(0)?,
            integer(1)?
        )),
        ("time", 2) => Some(format!(
            "* **First occurred**: {}\n* **Last occurred**: {}\n",
            get(0)?,
            get(1)?
        )),
        ("message", 1) => {
            let message = get(0)?;
            if message.is_empty() {
                Some(message)
            } else {
                Some(format!("* **Message**: {message}\n"))
            }
        }
        ("app", 2) => Some(format!(
            "* **Application details**: [{}]({})\n",
            get(0)?,
            get(1)?
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_crashlytics(
    kind: &Bound<'_, PyAny>,
    number: &Bound<'_, PyAny>,
    value: &Bound<'_, PyAny>,
) -> Option<String> {
    let kind = text(kind)?;
    let value = text(value)?;
    let number = number.cast_exact::<PyInt>().ok()?.str().ok()?;
    let number = number.to_str().ok()?;
    match kind {
        "topic" => Some(format!("{number}: {value}")),
        "body" => Some(format!(
            "[Issue]({value}) impacts at least {number} device(s)."
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_zabbix(
    hostname: &Bound<'_, PyAny>,
    severity: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
    item: &Bound<'_, PyAny>,
    trigger: &Bound<'_, PyAny>,
    link: &Bound<'_, PyAny>,
) -> Option<String> {
    let (hostname, severity, status, item, trigger, link) = (
        text(hostname)?,
        text(severity)?,
        text(status)?,
        text(item)?,
        text(trigger)?,
        text(link)?,
    );
    Some(format!(
        "{status} ({severity}) alert on [{hostname}]({link}):\n* {trigger}\n* {item}"
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_gosquared_traffic(
    domain: &Bound<'_, PyAny>,
    url: &Bound<'_, PyAny>,
    visitors: &Bound<'_, PyAny>,
) -> Option<String> {
    let (domain, url) = (text(domain)?, text(url)?);
    let visitors = visitors.cast_exact::<PyInt>().ok()?.str().ok()?;
    let visitors = visitors.to_str().ok()?;
    Some(format!("[{domain}]({url}) has {visitors} visitors online."))
}

#[pyfunction]
pub(crate) fn render_prepared_gosquared_chat(
    status: &Bound<'_, PyAny>,
    name: &Bound<'_, PyAny>,
    content: &Bound<'_, PyAny>,
) -> Option<String> {
    let (status, name, content) = (text(status)?, text(name)?, text(content)?);
    Some(format!(
        "The {status} **{name}** messaged:\n\n{fence} quote\n{content}\n{fence}",
        fence = "\x60\x60\x60"
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_splunk(
    search: &Bound<'_, PyAny>,
    link: &Bound<'_, PyAny>,
    host: &Bound<'_, PyAny>,
    source: &Bound<'_, PyAny>,
    raw: &Bound<'_, PyAny>,
) -> Option<String> {
    let (search, link, host, source, raw) = (
        text(search)?,
        text(link)?,
        text(host)?,
        text(source)?,
        text(raw)?,
    );
    Some(format!(
        "Splunk alert from saved search:\n* **Search**: [{search}]({link})\n* **Host**: {host}\n* **Source**: {tick}{source}{tick}\n* **Raw**: {tick}{raw}{tick}",
        tick = '\x60'
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_opsgenie(
    integration_name: &Bound<'_, PyAny>,
    url_region: &Bound<'_, PyAny>,
    alert_id: &Bound<'_, PyAny>,
    alert_type: &Bound<'_, PyAny>,
    additional_info: &Bound<'_, PyAny>,
) -> Option<String> {
    let (integration_name, url_region, alert_id, alert_type, additional_info) = (
        text(integration_name)?,
        text(url_region)?,
        text(alert_id)?,
        text(alert_type)?,
        text(additional_info)?,
    );
    Some(format!(
        "[Opsgenie alert for {integration_name}](https://app.{url_region}opsgenie.com/alert/V2#/show/{alert_id}):\n* **Type**: {alert_type}\n{additional_info}"
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_papertrail(
    kind: &Bound<'_, PyAny>,
    first: &Bound<'_, PyAny>,
    second: &Bound<'_, PyAny>,
    third: &Bound<'_, PyAny>,
    fourth: &Bound<'_, PyAny>,
) -> Option<String> {
    let (kind, first, second, third, fourth) = (
        text(kind)?,
        text(first)?,
        text(second)?,
        text(third)?,
        text(fourth)?,
    );
    match kind {
        "matches" => Some(format!(
            "[Search for \"{first}\"]({second}) found **{third}** matches:\n"
        )),
        "event" => Some(format!(
            "{first} - {second} - {third}:\n{fence} quote\n{fourth}\n{fence}",
            fence = "\x60\x60\x60"
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_librato(
    kind: &Bound<'_, PyAny>,
    first: &Bound<'_, PyAny>,
    second: &Bound<'_, PyAny>,
    third: &Bound<'_, PyAny>,
) -> Option<String> {
    let (kind, first, second, third) = (text(kind)?, text(first)?, text(second)?, text(third)?);
    match kind {
        "clear" => Some(format!(
            "Alert [alert_name]({first}) has cleared at {second}!"
        )),
        "snapshot" => Some(format!(
            "**{first}** sent a [snapshot]({second}) of [metric]({third})."
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_pagerduty(
    variant: &Bound<'_, PyAny>,
    values: &Bound<'_, PyAny>,
) -> Option<String> {
    let values = values.cast_exact::<pyo3::types::PyDict>().ok()?;
    let field = |key| -> Option<String> {
        let value = values.get_item(key).ok()??;
        Some(text(&value)?.to_owned())
    };
    let title = field("incident_num_title")?;
    let url = field("incident_url")?;
    let detail = match text(variant)? {
        "service" => format!(
            "{} by [{}]({}) (assigned to {})",
            field("action")?,
            field("service_name")?,
            field("service_url")?,
            field("assignee_info")?
        ),
        "resolved_agent" => format!("resolved by {}", field("agent_info")?),
        "resolved" => "resolved".to_owned(),
        "assigned" => format!("{} to {}", field("action")?, field("assignee_info")?),
        "assignee" => format!("{} by {}", field("action")?, field("assignee_info")?),
        _ => return None,
    };
    Some(format!("Incident [{title}]({url}) {detail}."))
}

#[pyfunction]
pub(crate) fn render_prepared_heroku(
    action: &Bound<'_, PyAny>,
    entity: &Bound<'_, PyAny>,
    actor: &Bound<'_, PyAny>,
    status: &Bound<'_, PyAny>,
    status_emoji: &Bound<'_, PyAny>,
) -> Option<String> {
    let (action, entity, actor, status, status_emoji) = (
        text(action)?,
        text(entity)?,
        text(actor)?,
        text(status)?,
        text(status_emoji)?,
    );
    if action == "update" {
        Some(format!(
            "{status_emoji}The {entity} triggered by {actor} **{status}**."
        ))
    } else {
        Some(format!("{status_emoji}{actor} triggered a {entity}."))
    }
}

#[pyfunction]
pub(crate) fn render_prepared_beeminder(
    goal_name: &Bound<'_, PyAny>,
    time: &Bound<'_, PyAny>,
    limsum: &Bound<'_, PyAny>,
    pledge: &Bound<'_, PyAny>,
    expression: &Bound<'_, PyAny>,
) -> Option<String> {
    let (goal_name, time, limsum, pledge, expression) = (
        text(goal_name)?,
        text(time)?,
        text(limsum)?,
        text(pledge)?,
        text(expression)?,
    );
    Some(format!(
        "You are going to derail from goal **{goal_name}** in **{time} hours**. You need **{limsum}** to avoid derailing.\n* Pledge: **\x24{pledge}** {expression}\n"
    ))
}

#[pyfunction]
pub(crate) fn render_prepared_basecamp(
    variant: &Bound<'_, PyAny>,
    period: bool,
    values: &Bound<'_, PyAny>,
) -> Option<String> {
    let values = values.cast_exact::<pyo3::types::PyDict>().ok()?;
    let field = |key| -> Option<String> {
        let value = values.get_item(key).ok()??;
        Some(text(&value)?.to_owned())
    };
    let variant = text(variant)?;
    let creator = field("user_name")?;
    let verb = field("verb")?;
    let target = match variant {
        "document" | "question" | "message" | "todo list" | "todo task" => {
            format!("{variant} [{}]({})", field("title")?, field("url")?)
        }
        "answer" => format!(
            "[answer]({}) of the question [{}]({})",
            field("answer_url")?,
            field("question_title")?,
            field("question_url")?
        ),
        "comment" => format!(
            "[comment]({}) of the task [{}]({})",
            field("answer_url")?,
            field("task_title")?,
            field("task_url")?
        ),
        _ => return None,
    };
    let end = if period { "." } else { "" };
    Some(format!("{creator} {verb} the {target}{end}"))
}

#[pyfunction]
pub(crate) fn render_prepared_freshdesk(
    variant: &Bound<'_, PyAny>,
    values: &Bound<'_, PyAny>,
) -> Option<String> {
    let values = values.cast_exact::<pyo3::types::PyDict>().ok()?;
    let field = |key| -> Option<String> {
        let value = values.get_item(key).ok()??;
        Some(text(&value)?.to_owned())
    };
    let name = field("name")?;
    let email = field("email")?;
    let ticket_id = field("ticket_id")?;
    let ticket_url = field("ticket_url")?;
    let actor = format!("{name} <{email}>");
    let ticket = format!("[ticket #{ticket_id}]({ticket_url})");
    match text(variant)? {
        "note" => Some(format!(
            "{actor} added a {} note to {ticket}.",
            field("note_type")?
        )),
        "property" => Some(format!(
            "{actor} updated {ticket}:\n\n* **{}**: {} -> {}",
            field("property_name")?,
            field("old")?,
            field("new")?,
        )),
        "created" => Some(format!(
            "{actor} created {ticket}:\n\n``` quote\n{}\n```\n\n* **Type**: {}\n* **Priority**: {}\n* **Status**: {}",
            field("description")?,
            field("type")?,
            field("priority")?,
            field("status")?,
        )),
        _ => None,
    }
}

#[pyfunction]
pub(crate) fn render_prepared_groove(
    variant: &Bound<'_, PyAny>,
    values: &Bound<'_, PyAny>,
) -> Option<String> {
    let values = values.cast_exact::<pyo3::types::PyDict>().ok()?;
    let field = |key| -> Option<String> {
        let value = values.get_item(key).ok()??;
        Some(text(&value)?.to_owned())
    };
    let number_field = values.get_item("number").ok()??;
    let number = if let Some(value) = text(&number_field) {
        value.to_owned()
    } else {
        number_field
            .cast_exact::<pyo3::types::PyInt>()
            .ok()?
            .str()
            .ok()?
            .to_str()
            .ok()?
            .to_owned()
    };
    match text(variant)? {
        "started" => Some(format!(
            "{} submitted new ticket [#{number}: {}]({}):\n\n``` quote\n{}\n```",
            field("customer_name")?,
            field("title")?,
            field("app_url")?,
            field("summary")?,
        )),
        "assigned" => Some(format!(
            "[#{number}: {}]({}) ({}) assigned to {}.",
            field("title")?,
            field("app_url")?,
            field("state")?,
            field("assignee_info")?,
        )),
        "replied" => Some(format!(
            "{} {} [ticket #{number}]({}):\n\n``` quote\n{}\n```",
            field("actor")?,
            field("action")?,
            field("app_ticket_url")?,
            field("plain_text_body")?,
        )),
        _ => None,
    }
}
