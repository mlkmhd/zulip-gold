import operator

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_bool, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ANSIBLETOWER_DEFAULT_MESSAGE_TEMPLATE = "{friendly_name}: [#{id} {name}]({url}) {status}."


ANSIBLETOWER_JOB_MESSAGE_TEMPLATE = """
{friendly_name}: [#{id} {name}]({url}) {status}:
{hosts_final_data}
""".strip()

ANSIBLETOWER_JOB_HOST_ROW_TEMPLATE = "* {hostname}: {status}\n"


_ansible_display = load_native_contract(
    "ZULIP_RUST_ANSIBLE_TOWER_DISPLAY", "ANSIBLE_TOWER_DISPLAY_API"
)
_render_prepared_ansible_tower = getattr(_ansible_display, "render_prepared_ansible_tower", None)
_render_prepared_ansible_hosts = getattr(_ansible_display, "render_prepared_ansible_hosts", None)


def _render_notice(data: dict[str, int | str], is_job: bool) -> str:
    if _render_prepared_ansible_tower is not None:
        rendered = _render_prepared_ansible_tower(data, is_job)
        if isinstance(rendered, str):
            return rendered
    template = (
        ANSIBLETOWER_JOB_MESSAGE_TEMPLATE if is_job else ANSIBLETOWER_DEFAULT_MESSAGE_TEMPLATE
    )
    return template.format(**data)


@webhook_view("AnsibleTower")
@typed_endpoint
def api_ansibletower_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    body = get_body(payload)
    topic_name = payload["name"].tame(check_string)

    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)


def extract_friendly_name(payload: WildValue) -> str:
    tentative_job_name = payload.get("friendly_name", "").tame(check_string)
    if not tentative_job_name:
        url = payload["url"].tame(check_string)
        segments = url.split("/")
        tentative_job_name = segments[-3]
        if tentative_job_name == "jobs":
            tentative_job_name = "Job"
    return tentative_job_name


def get_body(payload: WildValue) -> str:
    friendly_name = extract_friendly_name(payload)
    if friendly_name == "Job":
        hosts_data = []
        for host, host_data in payload["hosts"].items():
            if host_data["failed"].tame(check_bool):
                hoststatus = "Failed"
            else:
                hoststatus = "Success"
            hosts_data.append(
                {
                    "hostname": host,
                    "status": hoststatus,
                }
            )

        if payload["status"].tame(check_string) == "successful":
            status = "was successful"
        else:
            status = "failed"

        return _render_notice(
            {
                "name": payload["name"].tame(check_string),
                "friendly_name": friendly_name,
                "id": payload["id"].tame(check_int),
                "url": payload["url"].tame(check_string),
                "status": status,
                "hosts_final_data": get_hosts_content(hosts_data),
            },
            is_job=True,
        )

    else:
        if payload["status"].tame(check_string) == "successful":
            status = "was successful"
        else:
            status = "failed"

        data: dict[str, int | str] = {
            "name": payload["name"].tame(check_string),
            "friendly_name": friendly_name,
            "id": payload["id"].tame(check_int),
            "url": payload["url"].tame(check_string),
            "status": status,
        }

        return _render_notice(data, is_job=False)


def get_hosts_content(hosts_data: list[dict[str, str]]) -> str:
    if _render_prepared_ansible_hosts is not None:
        rendered = _render_prepared_ansible_hosts(hosts_data)
        if isinstance(rendered, str):
            return rendered
    hosts_data = sorted(hosts_data, key=operator.itemgetter("hostname"))
    hosts_content = ""
    for host in hosts_data:
        hosts_content += ANSIBLETOWER_JOB_HOST_ROW_TEMPLATE.format(
            hostname=host["hostname"],
            status=host["status"],
        )
    return hosts_content
