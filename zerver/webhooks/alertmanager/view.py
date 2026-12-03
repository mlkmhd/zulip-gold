# Webhooks for external integrations.

from typing import Annotated, cast

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import ApiParamConfig, JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

AlertRow = tuple[str, str, str]
_alertmanager_backend = load_native_contract(
    "ZULIP_RUST_ALERTMANAGER_DISPLAY", "ALERTMANAGER_DISPLAY_API"
)
_render_prepared_alertmanager_groups = getattr(
    _alertmanager_backend, "render_prepared_alertmanager_groups", None
)


def _render_alerts(rows: list[AlertRow]) -> list[tuple[str, str]]:
    if _render_prepared_alertmanager_groups is not None:
        native = cast("list[tuple[str, str]] | None", _render_prepared_alertmanager_groups(rows))
        if native is not None:
            return native

    topics: dict[str, dict[str, list[str]]] = {}
    for name, status, body in rows:
        if name not in topics:
            topics[name] = {"firing": [], "resolved": []}
        topics[name][status].append(body)

    batches = []
    for topic_name, statuses in topics.items():
        for status, messages in statuses.items():
            if len(messages) == 0:
                continue

            if status == "firing":
                icon = ":alert:"
                title = "FIRING"
            else:
                title = "Resolved"
                icon = ":squared_ok:"

            if len(messages) == 1:
                body = f"{icon} **{title}** {messages[0]}"
            else:
                message_list = "\n".join(f"* {m}" for m in messages)
                body = f"{icon} **{title}**\n{message_list}"

            batches.append((topic_name, body))

    return batches


@webhook_view("Alertmanager")
@typed_endpoint
def api_alertmanager_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
    name_field: Annotated[str, ApiParamConfig("name")] = "instance",
    desc_field: Annotated[str, ApiParamConfig("desc")] = "alertname",
) -> HttpResponse:
    rows: list[AlertRow] = []

    for alert in payload["alerts"]:
        labels = alert.get("labels", {})
        annotations = alert.get("annotations", {})

        name = labels.get(name_field, annotations.get(name_field, "(unknown)")).tame(check_string)
        desc = labels.get(
            desc_field, annotations.get(desc_field, f"<missing field: {desc_field}>")
        ).tame(check_string)

        if "generatorURL" in alert:
            url = alert["generatorURL"].tame(check_string).replace("tab=1", "tab=0")
            body = f"{desc} ([source]({url}))"
        else:
            body = desc
        status = alert["status"].tame(check_string)
        if status not in ("firing", "resolved"):
            raise KeyError(status)
        rows.append((name, status, body))

    for topic_name, body in _render_alerts(rows):
        check_send_webhook_message(request, user_profile, topic_name, body)

    return json_success(request)
