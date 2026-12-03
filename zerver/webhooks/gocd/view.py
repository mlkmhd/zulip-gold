# Webhooks for external integrations.

from collections import defaultdict

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.lib.webhooks.git import get_short_sha
from zerver.models import UserProfile

COMMIT_INFO_TEMPLATE = """[`{commit_details}`]({commit_link}) on branch `{branch_name}`"""
TOPIC_TEMPLATE = "{pipeline} / {stage}"

SCHEDULED_BODY_TEMPLATE = """
**Pipeline {status}**: {pipeline} / {stage}
- **Commit**: {commit_details}
- **Started**: <time:{start_time}>
"""

COMPLETED_BODY_TEMPLATE = """
{emoji} **Build {status}**: {pipeline} / {stage}
- **Commit**: {commit_details}
- **Started**: <time:{start_time}>
- **Finished**: <time:{end_time}>
"""


_gocd_display = load_native_contract("ZULIP_RUST_GOCD_DISPLAY", "GOCD_DISPLAY_API")
_render_prepared_gocd = getattr(_gocd_display, "render_prepared_gocd", None)
_group_prepared_gocd_jobs = getattr(_gocd_display, "group_prepared_gocd_jobs", None)


def _render_pipeline(body_details: dict[str, str], completed: bool) -> str:
    if _render_prepared_gocd is not None:
        rendered = _render_prepared_gocd(body_details, completed)
        if isinstance(rendered, str):
            return rendered
    template = COMPLETED_BODY_TEMPLATE if completed else SCHEDULED_BODY_TEMPLATE
    return template.format(**body_details)


def _format_jobs(jobs: list[tuple[str, str]]) -> str:
    if _group_prepared_gocd_jobs is not None:
        rendered = _group_prepared_gocd_jobs(jobs)
        if isinstance(rendered, str):
            return rendered

    formatted_job_dict = defaultdict(list)
    for job_result, job_name in jobs:
        formatted_job_dict[job_result].append(f"`{job_name}`")
    return "".join(
        f"- **{result}**: {', '.join(names)}\n" for result, names in formatted_job_dict.items()
    )


@webhook_view("Gocd")
@typed_endpoint
def api_gocd_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    type = payload["type"].tame(check_string)
    if type == "stage":
        body = get_body(payload)
        topic_name = get_topic(payload)
        check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)


def get_topic(payload: WildValue) -> str:
    return TOPIC_TEMPLATE.format(
        pipeline=payload["data"]["pipeline"]["name"].tame(check_string),
        stage=payload["data"]["pipeline"]["stage"]["name"].tame(check_string),
    )


def get_commit_details(payload: WildValue) -> str:
    build = payload["data"]["pipeline"]["build-cause"][0]
    material = build["material"]
    url_base = material["git-configuration"]["url"].tame(check_string)
    revision = build["modifications"][0]["revision"].tame(check_string)
    commit_sha = get_short_sha(revision)
    url = f"{url_base}/commit/{commit_sha}"
    branch = material["git-configuration"]["branch"].tame(check_string)
    return COMMIT_INFO_TEMPLATE.format(
        commit_details=commit_sha,
        commit_link=url,
        branch_name=branch,
    )


def get_jobs_details(pipeline_data: WildValue) -> str:
    jobs = []
    for job in pipeline_data["stage"]["jobs"]:
        job_name = job["name"].tame(check_string)
        job_result = job["result"].tame(check_string)
        jobs.append((job_result, job_name))
    return _format_jobs(jobs)


def get_body(payload: WildValue) -> str:
    pipeline_data = payload["data"]["pipeline"]
    body_details = {
        "commit_details": get_commit_details(payload),
        "status": pipeline_data["stage"]["state"].tame(check_string).lower(),
        "pipeline": pipeline_data["name"].tame(check_string),
        "stage": pipeline_data["stage"]["name"].tame(check_string),
        "start_time": pipeline_data["stage"]["create-time"].tame(check_string),
    }

    if body_details["status"] == "building":
        return _render_pipeline(body_details, completed=False)

    result = pipeline_data["stage"]["result"].tame(check_string)
    body_details.update(
        {
            "result": result,
            "emoji": ":green_circle:" if result == "Passed" else ":red_circle:",
            "end_time": pipeline_data["stage"]["last-transition-time"].tame(check_string),
        }
    )
    body = _render_pipeline(body_details, completed=True)

    body += get_jobs_details(pipeline_data)
    return body
