from dataclasses import dataclass
from datetime import datetime
from typing import cast

from django.core.exceptions import ValidationError
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import AnomalousWebhookPayloadError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.timestamp import datetime_to_global_time
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import (
    WildValue,
    check_anything,
    check_float,
    check_int,
    check_none_or,
    check_string,
    check_string_in,
    check_union,
)
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

OLD_TOPIC_TEMPLATE = "{alert_title}"

ALERT_STATUS_TEMPLATE = "{alert_icon} **{alert_state}**\n\n"

OLD_MESSAGE_TEMPLATE = "{alert_status}[{rule_name}]({rule_url})\n\n{alert_message}{eval_matches}"

NEW_TOPIC_TEMPLATE = "[{alertname}]"

START_TIME_TEMPLATE = "This alert was fired at {start_time}."

END_TIME_TEMPLATE = "\n\nThis alert was resolved at {end_time}."

MESSAGE_LABELS_TEMPLATE = "\n\nLabels:\n{label_information}\n"

MESSAGE_VALUES_TEMPLATE = "Values:\n{value_information}\n"

MESSAGE_ANNOTATIONS_TEMPLATE = "Annotations:\n{annotation_information}"

MESSAGE_GENERATOR_TEMPLATE = "\n[Generator]({generator_url})"

MESSAGE_SILENCE_TEMPLATE = "\n[Silence]({silence_url})"

MESSAGE_IMAGE_TEMPLATE = "\n[Image]({image_url})"

LEGACY_EVENT_TYPES = ["ok", "pending", "alerting", "paused"]

NEW_EVENT_TYPES = ["firing", "resolved"]

ALL_EVENT_TYPES = LEGACY_EVENT_TYPES + NEW_EVENT_TYPES


def get_global_time(dt_str: str) -> str:
    dt = datetime.fromisoformat(dt_str)
    return datetime_to_global_time(dt)


# The fields that this webhook needs from a Grafana 7.0 alert payload.
@dataclass
class GrafanaLegacyAlert:
    title: str
    state: str
    rule_name: str
    rule_url: str


def parse_legacy_alert(payload: WildValue) -> GrafanaLegacyAlert:
    """Parses the fields that this webhook needs from a Grafana 7.0
    alert payload, raising ValidationError if any is missing or is
    not the type that we expect.
    """
    title = payload["title"].tame(check_string)
    state = payload["state"].tame(
        check_string_in(["no_data", "paused", "alerting", "ok", "pending", "unknown"])
    )
    rule_name = payload["ruleName"].tame(check_string)
    rule_url = payload["ruleUrl"].tame(check_string)
    return GrafanaLegacyAlert(title, state, rule_name, rule_url)


_grafana_legacy_backend = load_native_contract(
    "ZULIP_RUST_GRAFANA_LEGACY_DISPLAY", "GRAFANA_LEGACY_DISPLAY_API"
)
_render_prepared_grafana_legacy = getattr(
    _grafana_legacy_backend, "render_prepared_grafana_legacy", None
)


def _render_legacy_alert_body(
    alert: GrafanaLegacyAlert,
    matches: list[tuple[str, str]],
    message: str | None,
    image: str | None,
) -> str:
    state = alert.state
    if _render_prepared_grafana_legacy is not None:
        result = _render_prepared_grafana_legacy(
            (state, alert.rule_name, alert.rule_url, message, image), matches
        )
        if isinstance(result, str):
            return result

    if state == "alerting":
        icon = ":alert:"
    elif state == "ok":
        icon = ":squared_ok:"
    else:
        icon = ":info:"

    body = OLD_MESSAGE_TEMPLATE.format(
        alert_message="" if message is None else message + "\n\n",
        alert_status=ALERT_STATUS_TEMPLATE.format(alert_icon=icon, alert_state=state.upper()),
        rule_name=alert.rule_name,
        rule_url=alert.rule_url,
        eval_matches="".join(f"**{metric}:** {value}\n" for metric, value in matches),
    )
    if image is not None:
        body += f"\n[Click to view visualization]({image})"
    return body.strip()


@dataclass
class PreparedCurrentGrafanaAlert:
    status: str
    topic_label: str
    has_name: bool
    start: str
    end: str | None
    labels: list[tuple[str, str]]
    values: list[tuple[str, str]]
    value_string: str | None
    annotations: list[tuple[str, str]]
    generator: str | None
    silence: str | None
    image: str | None


_grafana_current_backend = load_native_contract(
    "ZULIP_RUST_GRAFANA_CURRENT_DISPLAY", "GRAFANA_CURRENT_DISPLAY_API"
)
_render_prepared_grafana_current = getattr(
    _grafana_current_backend, "render_prepared_grafana_current", None
)


def _prepare_current_alert(alert: WildValue) -> PreparedCurrentGrafanaAlert:
    status = alert["status"].tame(check_string_in(["firing", "resolved"]))
    if "alertname" in alert["labels"] and alert["labels"]["alertname"]:
        topic_label = alert["labels"]["alertname"].tame(check_string)
        has_name = True
    else:
        topic_label = alert["fingerprint"].tame(check_string)
        has_name = False

    start = get_global_time(alert["startsAt"].tame(check_string))
    raw_end = alert["endsAt"].tame(check_string)
    end = None if raw_end == "0001-01-01T00:00:00Z" else get_global_time(raw_end)
    labels = []
    if alert["labels"]:
        labels = [(key, value.tame(check_string)) for key, value in alert["labels"].items()]

    values = []
    value_string = None
    if alert.get("values"):
        values = [(key, str(value.tame(check_anything))) for key, value in alert["values"].items()]
    elif alert.get("valueString"):
        value_string = alert["valueString"].tame(check_string)

    annotations = []
    if alert.get("annotations"):
        annotations = [
            (key, value.tame(check_string)) for key, value in alert["annotations"].items()
        ]

    generator = alert["generatorURL"].tame(check_string) if alert.get("generatorURL") else None
    silence = alert["silenceURL"].tame(check_string) if alert.get("silenceURL") else None
    image = alert["imageURL"].tame(check_string) if alert.get("imageURL") else None
    return PreparedCurrentGrafanaAlert(
        status,
        topic_label,
        has_name,
        start,
        end,
        labels,
        values,
        value_string,
        annotations,
        generator,
        silence,
        image,
    )


def _render_current_alert(alert: PreparedCurrentGrafanaAlert) -> tuple[str, str]:
    if _render_prepared_grafana_current is not None:
        native = cast("tuple[str, str] | None", _render_prepared_grafana_current(alert))
        if native is not None:
            return native

    body = ALERT_STATUS_TEMPLATE.format(
        alert_icon=":alert:" if alert.status == "firing" else ":checkbox:",
        alert_state=alert.status.upper(),
    )
    if alert.has_name:
        body += "**" + alert.topic_label + "**\n\n"
    body += START_TIME_TEMPLATE.format(start_time=alert.start)
    if alert.end is not None:
        body += END_TIME_TEMPLATE.format(end_time=alert.end)

    if alert.labels:
        body += MESSAGE_LABELS_TEMPLATE.format(
            label_information="".join(f"- {key}: {value}\n" for key, value in alert.labels)
        )
    if alert.values:
        body += MESSAGE_VALUES_TEMPLATE.format(
            value_information="".join(f"- {key}: {value}\n" for key, value in alert.values)
        )
    elif alert.value_string is not None:
        body += MESSAGE_VALUES_TEMPLATE.format(value_information=alert.value_string) + "\n"
    if alert.annotations:
        body += MESSAGE_ANNOTATIONS_TEMPLATE.format(
            annotation_information="".join(
                f"- {key}: {value}\n" for key, value in alert.annotations
            )
        )
    if alert.generator is not None:
        body += MESSAGE_GENERATOR_TEMPLATE.format(generator_url=alert.generator)
    if alert.silence is not None:
        body += MESSAGE_SILENCE_TEMPLATE.format(silence_url=alert.silence)
    if alert.image is not None:
        body += MESSAGE_IMAGE_TEMPLATE.format(image_url=alert.image)
    return NEW_TOPIC_TEMPLATE.format(alertname=alert.topic_label), body + "\n"


@webhook_view("Grafana", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_grafana_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    # Grafana alerting system.
    if "alerts" in payload:
        # Grafana 8.0 and above alerting; works for:
        # - https://grafana.com/docs/grafana/v8.0/alerting/unified-alerting/message-templating/template-data/
        # - https://grafana.com/docs/grafana/v9.0/alerting/contact-points/notifiers/webhook-notifier/
        # - https://grafana.com/docs/grafana/v10.0/alerting/alerting-rules/manage-contact-points/webhook-notifier/
        # - https://grafana.com/docs/grafana/v11.0/alerting/configure-notifications/manage-contact-points/integrations/webhook-notifier/
        for alert in payload["alerts"]:
            prepared = _prepare_current_alert(alert)
            topic_name, body = _render_current_alert(prepared)
            check_send_webhook_message(request, user_profile, topic_name, body, prepared.status)

        return json_success(request)

    try:
        # Grafana 7.0 alerts:
        # https://grafana.com/docs/grafana/v7.0/alerting/notifications/#webhook
        legacy_alert = parse_legacy_alert(payload)
    except ValidationError:
        # The payload did not include the expected fields for either
        # current or legacy Grafana webhooks.
        raise AnomalousWebhookPayloadError

    topic_name = OLD_TOPIC_TEMPLATE.format(alert_title=legacy_alert.title)

    matches = []
    if "evalMatches" in payload:
        for match in payload["evalMatches"]:
            metric = match["metric"].tame(check_string)
            value = match["value"].tame(check_none_or(check_union([check_int, check_float])))
            matches.append((metric, format(value)))

    message = payload["message"].tame(check_string) if "message" in payload else None
    image = payload["imageUrl"].tame(check_string) if "imageUrl" in payload else None
    state = legacy_alert.state
    body = _render_legacy_alert_body(legacy_alert, matches, message, image)
    check_send_webhook_message(request, user_profile, topic_name, body, state)
    return json_success(request)
