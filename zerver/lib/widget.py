import json
import os
import re
from dataclasses import asdict, dataclass
from importlib import import_module
from typing import Any, cast

from zerver.lib.message import SendMessageRequest
from zerver.lib.native_backend import load_native_contract, supports_default_rust_backend
from zerver.models import Message, SubMessage

_scoped_rust_widgets = supports_default_rust_backend()
_widget_text_requested = os.environ.get("ZULIP_RUST_WIDGET_TEXT") == "1"
_widget_shorthand_requested = os.environ.get("ZULIP_RUST_WIDGET_SHORTHAND") == "1"
try:
    _rust_widgets = (
        import_module("_zulip_backend")
        if _scoped_rust_widgets or _widget_text_requested or _widget_shorthand_requested
        else None
    )
except ImportError:
    _rust_widgets = None

# Only a wheel with the complete string and subclass contract can enable both paths.
_default_rust_widgets = (
    _scoped_rust_widgets and getattr(_rust_widgets, "WIDGET_PARSER_API", None) == 1
)
_rust_widget_text = _rust_widgets if _default_rust_widgets or _widget_text_requested else None
_rust_widget_shorthand = (
    _rust_widgets if _default_rust_widgets or _widget_shorthand_requested else None
)

_extract_poll_widget_text = getattr(_rust_widget_text, "extract_poll_widget_text", None)
_extract_todo_widget_text = getattr(_rust_widget_text, "extract_todo_widget_text", None)
_parse_widget_shorthand = getattr(_rust_widget_shorthand, "parse_widget_shorthand", None)
_classify_widget_subclass = getattr(_rust_widget_shorthand, "classify_widget_subclass", None)


_rust_widget_persistence = load_native_contract(
    "ZULIP_RUST_PREPARED_WIDGET_PERSISTENCE", "PREPARED_WIDGET_PERSISTENCE_API"
)
_dump_prepared_widget_content = getattr(
    _rust_widget_persistence, "dump_prepared_widget_content", None
)
_build_prepared_widget_rows = getattr(_rust_widget_persistence, "build_prepared_widget_rows", None)
_read_prepared_widget_type = getattr(_rust_widget_persistence, "read_prepared_widget_type", None)
_reference_widget_json_loads = json.loads


@dataclass
class PollData:
    question: str
    options: list[str]


@dataclass
class TodoTaskData:
    task: str
    desc: str


@dataclass
class TodoData:
    task_list_title: str
    tasks: list[TodoTaskData]


def _widget_payload(content: str, widget_type: str) -> tuple[str, dict[str, Any]]:
    remaining_content = content.replace(f"/{widget_type}", "", 1)
    extra_data = get_extra_data_from_widget_type(remaining_content, widget_type)
    return widget_type, asdict(extra_data)


def get_widget_data(content: str) -> tuple[str | None, Any]:
    if _parse_widget_shorthand is not None:
        native = _parse_widget_shorthand(content)
        if native is not None:
            return native
        if _classify_widget_subclass is not None:
            classification = _classify_widget_subclass(content)
            if classification is not None:
                (widget_type,) = classification
                if widget_type is None:
                    return None, None
                return _widget_payload(content, widget_type)

    valid_widget_types = ["poll", "todo"]
    tokens = re.split(r"\s+|\n+", content)

    # tokens[0] will always exist
    if tokens[0].startswith("/"):
        widget_type = tokens[0].removeprefix("/")
        if widget_type in valid_widget_types:
            return _widget_payload(content, widget_type)

    return None, None


def parse_poll_extra_data(content: str) -> PollData:
    if _extract_poll_widget_text is not None:
        native = _extract_poll_widget_text(content)
        if native is not None:
            question, options = native
            return PollData(question=question, options=options)

    # This is used to extract the question from the poll command.
    # The command '/poll question' will pre-set the question in the poll
    lines = content.splitlines()
    question = ""
    options = []
    if lines and lines[0]:
        question = lines.pop(0).strip()
    for line in lines:
        # If someone is using the list syntax, we remove it
        # before adding an option.
        option = re.sub(r"(\s*[-*]?\s*)", "", line.strip(), count=1)
        if len(option) > 0:
            options.append(option)
    return PollData(question=question, options=options)


def parse_todo_extra_data(content: str) -> TodoData:
    if _extract_todo_widget_text is not None:
        native = _extract_todo_widget_text(content)
        if native is not None:
            task_list_title, native_tasks = native
            return TodoData(
                task_list_title=task_list_title,
                tasks=[TodoTaskData(task=task, desc=desc) for task, desc in native_tasks],
            )

    # This is used to extract the task list title from the todo command.
    # The command '/todo Title' will pre-set the task list title
    lines = content.splitlines()
    task_list_title = ""
    if lines and lines[0]:
        task_list_title = lines.pop(0).strip()
    tasks = []
    for line in lines:
        # If someone is using the list syntax, we remove it
        # before adding a task.
        task_data = re.sub(r"(\s*[-*]?\s*)", "", line.strip(), count=1)
        if len(task_data) > 0:
            # a task and its description (optional) are separated
            # by the (first) `: ` substring
            task_data_array = task_data.split(": ", 1)
            tasks.append(
                TodoTaskData(
                    task=task_data_array[0].strip(),
                    desc=task_data_array[1].strip() if len(task_data_array) > 1 else "",
                )
            )
    return TodoData(task_list_title=task_list_title, tasks=tasks)


def get_extra_data_from_widget_type(content: str, widget_type: str | None) -> PollData | TodoData:
    if widget_type == "poll":
        return parse_poll_extra_data(content)
    else:
        return parse_todo_extra_data(content)


def _dump_widget_content(widget_type: str, extra_data: Any) -> str:
    native = _dump_prepared_widget_content
    if native is not None:
        return cast(str, native(widget_type, extra_data, json.dumps))
    return json.dumps({"widget_type": widget_type, "extra_data": extra_data})


def _saved_widget_rows(saved: SubMessage) -> list[dict[str, Any]]:
    native = _build_prepared_widget_rows
    if native is not None:
        return cast(list[dict[str, Any]], native(saved))
    return [
        {
            "id": saved.id,
            "message_id": saved.message_id,
            "sender_id": saved.sender_id,
            "msg_type": saved.msg_type,
            "content": saved.content,
        }
    ]


def do_widget_post_save_actions(send_request: SendMessageRequest) -> None:
    """
    This code works with the web app; mobile and other
    clients should also start supporting this soon.
    """
    message_content = send_request.message.content
    sender_id = send_request.message.sender_id
    message_id = send_request.message.id

    widget_type = None
    extra_data = None

    widget_type, extra_data = get_widget_data(message_content)
    widget_content = send_request.widget_content
    if widget_content is not None:
        # Note that we validate this data in check_message,
        # so we can trust it here.
        widget_type = widget_content["widget_type"]
        extra_data = widget_content["extra_data"]

    if widget_type:
        submessage = SubMessage(
            sender_id=sender_id,
            message_id=message_id,
            msg_type="widget",
            content=_dump_widget_content(widget_type, extra_data),
        )
        submessage.save()
        # A newly sent message has no previous widget rows. Preserve the
        # field order of SubMessage.get_raw_db_rows without rereading this insert.
        send_request.submessages = _saved_widget_rows(submessage)


def get_widget_type(*, message_id: int) -> str | None:
    submessage = (
        SubMessage.objects.filter(
            message_id=message_id,
            msg_type="widget",
        )
        .only("content")
        .first()
    )

    if submessage is None:
        return None

    native = _read_prepared_widget_type
    if native is not None and json.loads is _reference_widget_json_loads:
        kind = cast("str | None", native(submessage.content))
        if kind is not None:
            return kind

    try:
        data = json.loads(submessage.content)
    except Exception:
        return None

    try:
        return data["widget_type"]
    except Exception:
        return None


def is_widget_message(message: Message) -> bool:
    # Right now all messages that are widgetized use submessage, and vice versa.
    return message.submessage_set.exists()
