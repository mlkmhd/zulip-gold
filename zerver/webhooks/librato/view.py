from collections.abc import Callable, Mapping
from typing import Any

import orjson
from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _
from pydantic import Json

from zerver.decorator import webhook_view
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.timestamp import format_utc_global_time_from_timestamp
from zerver.lib.typed_endpoint import typed_endpoint
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ALERT_CLEAR = "clear"
ALERT_VIOLATION = "violations"
SNAPSHOT = "image_url"


_librato_display = load_native_contract("ZULIP_RUST_LIBRATO_DISPLAY", "LIBRATO_DISPLAY_API")
_render_prepared_librato = getattr(_librato_display, "render_prepared_librato", None)
_render_violation_header = getattr(
    _librato_display, "render_prepared_librato_violation_header", None
)
_render_violation_row = getattr(_librato_display, "render_prepared_librato_violation_row", None)


def render_violation_header(alert_url: str, runbook: str | None) -> str:
    if callable(_render_violation_header):
        rendered = _render_violation_header(alert_url, runbook)
        if isinstance(rendered, str):
            return rendered
    content = f"Alert [alert_name]({alert_url}) has triggered! "
    if runbook is not None:
        content += f"[Reaction steps]({runbook}):"
    return content


def render_violation_row(
    metric: str, summary: str, condition: str, threshold: str, recorded: str, duration: str | None
) -> str:
    if callable(_render_violation_row):
        rendered = _render_violation_row(metric, summary, condition, threshold, recorded, duration)
        if isinstance(rendered, str):
            return rendered
    content = f"\n * Metric `{metric}`, {summary} was {condition} {threshold}"
    if duration is not None:
        content += f" by {duration}s"
    return content + f", recorded at {recorded}."


def _render_clear(alert_url: str, trigger_time: str) -> str:
    if callable(_render_prepared_librato):
        rendered = _render_prepared_librato("clear", alert_url, trigger_time, "")
        if isinstance(rendered, str):
            return rendered
    return f"Alert [alert_name]({alert_url}) has cleared at {trigger_time}!"


def _render_snapshot(author_name: str, image_url: str, title: str) -> str:
    if callable(_render_prepared_librato):
        rendered = _render_prepared_librato("snapshot", author_name, image_url, title)
        if isinstance(rendered, str):
            return rendered
    return f"**{author_name}** sent a [snapshot]({image_url}) of [metric]({title})."


class LibratoWebhookParser:
    ALERT_URL_TEMPLATE = "https://metrics.librato.com/alerts#/{alert_id}"

    def __init__(self, payload: Mapping[str, Any], attachments: list[dict[str, Any]]) -> None:
        self.payload = payload
        self.attachments = attachments

    def generate_alert_url(self, alert_id: int) -> str:
        return self.ALERT_URL_TEMPLATE.format(alert_id=alert_id)

    def parse_alert(self) -> tuple[int, str, str, str]:
        alert = self.payload["alert"]
        alert_id = alert["id"]
        return alert_id, alert["name"], self.generate_alert_url(alert_id), alert["runbook_url"]

    def parse_condition(self, condition: dict[str, Any]) -> tuple[str, str, str, str]:
        summary_function = condition["summary_function"]
        threshold = condition.get("threshold", "")
        condition_type = condition["type"]
        duration = condition.get("duration", "")
        return summary_function, threshold, condition_type, duration

    def parse_violation(self, violation: dict[str, Any]) -> tuple[str, str]:
        metric_name = violation["metric"]
        recorded_at = format_utc_global_time_from_timestamp(violation["recorded_at"])
        return metric_name, recorded_at

    def parse_conditions(self) -> list[dict[str, Any]]:
        conditions = self.payload["conditions"]
        return conditions

    def parse_violations(self) -> list[dict[str, Any]]:
        violations = self.payload["violations"]["test-source"]
        return violations

    def parse_snapshot(self, snapshot: dict[str, Any]) -> tuple[str, str, str]:
        author_name, image_url, title = (
            snapshot["author_name"],
            snapshot["image_url"],
            snapshot["title"],
        )
        return author_name, image_url, title


class LibratoWebhookHandler(LibratoWebhookParser):
    def __init__(self, payload: Mapping[str, Any], attachments: list[dict[str, Any]]) -> None:
        super().__init__(payload, attachments)
        self.payload_available_types = {
            ALERT_CLEAR: self.handle_alert_clear_message,
            ALERT_VIOLATION: self.handle_alert_violation_message,
        }

        self.attachments_available_types = {
            SNAPSHOT: self.handle_snapshots,
        }

    def find_handle_method(self) -> Callable[[], str]:
        for available_type in self.payload_available_types:
            if self.payload.get(available_type):
                return self.payload_available_types[available_type]
        for available_type in self.attachments_available_types:
            if len(self.attachments) > 0 and self.attachments[0].get(available_type):
                return self.attachments_available_types[available_type]
        raise Exception("Unexpected message type")

    def handle(self) -> str:
        return self.find_handle_method()()

    def generate_topic(self) -> str:
        if self.attachments:
            return "Snapshots"
        topic_template = "Alert {alert_name}"
        _alert_id, alert_name, _alert_url, _alert_runbook_url = self.parse_alert()
        return topic_template.format(alert_name=alert_name)

    def handle_alert_clear_message(self) -> str:
        trigger_time = format_utc_global_time_from_timestamp(self.payload["trigger_time"])
        _alert_id, _alert_name, alert_url, _alert_runbook_url = self.parse_alert()
        return _render_clear(alert_url, trigger_time)

    def handle_snapshots(self) -> str:
        content = ""
        for attachment in self.attachments:
            content += self.handle_snapshot(attachment)
        return content

    def handle_snapshot(self, snapshot: dict[str, Any]) -> str:
        author_name, image_url, title = self.parse_snapshot(snapshot)
        return _render_snapshot(author_name, image_url, title)

    def handle_alert_violation_message(self) -> str:
        _alert_id, _alert_name, alert_url, alert_runbook_url = self.parse_alert()
        content = render_violation_header(
            alert_url, f"{alert_runbook_url}" if alert_runbook_url else None
        )
        return content + self.generate_conditions_and_violations()

    def generate_conditions_and_violations(self) -> str:
        conditions = self.parse_conditions()
        violations = self.parse_violations()
        content = ""
        for condition, violation in zip(conditions, violations, strict=False):
            content += self.generate_violated_metric_condition(violation, condition)
        return content

    def generate_violated_metric_condition(
        self, violation: dict[str, Any], condition: dict[str, Any]
    ) -> str:
        summary_function, threshold, condition_type, duration = self.parse_condition(condition)
        metric_name, recorded_at = self.parse_violation(violation)
        return render_violation_row(
            f"{metric_name}",
            f"{summary_function}",
            f"{condition_type}",
            f"{threshold}",
            recorded_at,
            f"{duration}" if duration else None,
        )


@webhook_view("Librato")
@typed_endpoint
def api_librato_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: Json[Mapping[str, Any]] = {},  # noqa: B006 # Mapping is indeed immutable, but Json's type annotation drops that information
) -> HttpResponse:
    try:
        attachments = orjson.loads(request.body).get("attachments", [])
    except orjson.JSONDecodeError:
        attachments = []

    if not attachments and not payload:
        raise JsonableError(_("Malformed JSON input"))

    message_handler = LibratoWebhookHandler(payload, attachments)
    topic_name = message_handler.generate_topic()

    try:
        content = message_handler.handle()
    except Exception as e:
        raise JsonableError(str(e))

    check_send_webhook_message(request, user_profile, topic_name, content)
    return json_success(request)
