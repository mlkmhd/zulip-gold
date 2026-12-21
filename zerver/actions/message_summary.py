import time
from typing import Any, Literal, cast

import orjson
from django.conf import settings
from django.utils.timezone import now as timezone_now
from openai.types.chat import ChatCompletionMessageParam

from analytics.lib.counts import COUNT_STATS, do_increment_logging_stat
from zerver.lib.markdown import markdown_convert
from zerver.lib.message import messages_for_ids
from zerver.lib.narrow import (
    LARGER_THAN_MAX_MESSAGE_ID,
    AnchorInfo,
    NarrowParameter,
    clean_narrow_for_message_fetch,
    fetch_messages,
)
from zerver.lib.native_backend import load_native_contract
from zerver.lib.summary_provider import (
    native_summary_credits,
    native_summary_messages,
    summary_provider_client,
)
from zerver.models import UserProfile
from zerver.models.realms import MessageEditHistoryVisibilityPolicyEnum

# Maximum number of messages that can be summarized in a single request.
MAX_MESSAGES_SUMMARIZED = 100

ai_time_start = 0.0
ai_total_time = 0.0
ai_total_requests = 0


def get_ai_time() -> float:
    return ai_total_time


def ai_stats_start() -> None:
    global ai_time_start
    ai_time_start = time.time()


def get_ai_requests() -> int:
    return ai_total_requests


def ai_stats_finish() -> None:
    global ai_total_time, ai_total_requests
    ai_total_requests += 1
    ai_total_time += time.time() - ai_time_start


_summary_messages_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUMMARY_MESSAGES", "PREPARED_SUMMARY_MESSAGES_API"
)
_project_prepared_summary_messages = getattr(
    _summary_messages_backend, "project_prepared_summary_messages", None
)


def format_zulip_messages_for_model(zulip_messages: list[dict[str, Any]]) -> str:
    # Format the Zulip messages for processing by the model.
    #
    # - We don't need to encode the recipient, since that's the same for
    #   every message in the conversation.
    # - We use full names to reference senders, since we want the
    #   model to refer to users by name. We may want to experiment
    #   with using silent-mention syntax for users if we move to
    #   Markdown-rendering what the model returns.
    # - We don't include timestamps, since experiments with current models
    #   suggest they do not make relevant use of them.
    # - We haven't figured out a useful way to include reaction metadata (either
    #   the emoji themselves or just the counter).
    # - Polls/TODO widgets are currently sent to the model as empty messages,
    #   since this logic doesn't inspect SubMessage objects.
    native = _project_prepared_summary_messages
    if native is not None:
        projected = native(zulip_messages)
        if projected is not None:
            return orjson.dumps(projected).decode()

    zulip_messages_list = [
        {"sender": message["sender_full_name"], "content": message["content"]}
        for message in zulip_messages
    ]
    return orjson.dumps(zulip_messages_list).decode()


def make_message(
    content: str, role: Literal["user", "system"] = "user"
) -> ChatCompletionMessageParam:
    if role == "system":
        return {"content": content, "role": "system"}
    return {"content": content, "role": "user"}


def get_max_summary_length(conversation_length: int) -> int:
    # Longer summaries work better for longer conversation.
    # TODO: Test more with message content length.
    return min(6, 4 + int((conversation_length - 10) / 10))


def build_summary_messages(
    conversation: str, message_count: int, channel: str | None, topic: str | None
) -> list[ChatCompletionMessageParam]:
    if native_summary_messages is not None:
        return cast(
            list[ChatCompletionMessageParam],
            native_summary_messages(conversation, message_count, channel, topic),
        )

    intro = "The following is a chat conversation in the Zulip team chat app."
    if channel:
        intro += f" channel: {channel}"
    if topic:
        intro += f", topic: {topic}"

    prompt = (
        f"Succinctly summarize this conversation based only on the information provided, "
        f"in up to {get_max_summary_length(message_count)} sentences, for someone who is familiar with the context. "
        f"Mention key conclusions and actions, if any. Refer to specific people as appropriate. "
        f"Don't use an intro phrase. You can use Zulip's CommonMark based formatting."
    )
    return [make_message(intro, "system"), make_message(conversation), make_message(prompt)]


def calculate_summary_credits(prompt_tokens: int, completion_tokens: int) -> int:
    input_cost = settings.INPUT_COST_PER_GIGATOKEN
    output_cost = settings.OUTPUT_COST_PER_GIGATOKEN
    if native_summary_credits is not None:
        prepared = native_summary_credits(prompt_tokens, completion_tokens, input_cost, output_cost)
        if prepared is not None:
            return cast(int, prepared)
    return completion_tokens * output_cost + prompt_tokens * input_cost


_summary_receipts_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUMMARY_RECEIPTS", "PREPARED_SUMMARY_RECEIPTS_API"
)
_project_prepared_summary_receipts = getattr(
    _summary_receipts_backend, "project_prepared_summary_receipts", None
)


def _prepare_summary_receipts(
    rows: list[tuple[Any, ...]],
) -> tuple[list[int], dict[int, list[str]]]:
    native = _project_prepared_summary_receipts
    if native is not None:
        result = cast("tuple[list[int], dict[int, list[str]]] | None", native(rows))
        if result is not None:
            return result
    ordered_ids: list[int] = []
    user_message_flags: dict[int, list[str]] = {}
    for row in rows:
        message_id = row[0]
        ordered_ids.append(message_id)
        # We skip populating flags, since they would be ignored below anyway.
        user_message_flags[message_id] = []
    return ordered_ids, user_message_flags


def do_summarize_narrow(
    user_profile: UserProfile,
    narrow: list[NarrowParameter] | None,
) -> str | None:
    model = settings.TOPIC_SUMMARIZATION_MODEL
    if model is None:  # nocoverage
        return None

    # TODO: This implementation does not attempt to make use of
    # caching previous summaries of the same conversation or rolling
    # summaries. Doing so correctly will require careful work around
    # invalidation of caches when messages are edited, moved, or sent.
    narrow = clean_narrow_for_message_fetch(narrow, user_profile.realm, user_profile)
    query_info = fetch_messages(
        narrow=narrow,
        user_profile=user_profile,
        realm=user_profile.realm,
        is_web_public_query=False,
        anchor_info=AnchorInfo(type="message_id", value=LARGER_THAN_MAX_MESSAGE_ID),
        include_anchor=True,
        num_before=MAX_MESSAGES_SUMMARIZED,
        num_after=0,
    )

    if len(query_info.rows) == 0:  # nocoverage
        return None

    result_message_ids, user_message_flags = _prepare_summary_receipts(query_info.rows)

    message_list = messages_for_ids(
        message_ids=result_message_ids,
        user_message_flags=user_message_flags,
        search_fields={},
        # We currently prefer the plain-text content of messages to
        apply_markdown=False,
        # Avoid wasting resources computing gravatars.
        client_gravatar=True,
        allow_empty_topic_name=False,
        # Avoid fetching edit history, which won't be passed to the model.
        message_edit_history_visibility_policy=MessageEditHistoryVisibilityPolicyEnum.none.value,
        user_profile=user_profile,
        realm=user_profile.realm,
    )

    # IDEA: We could consider translating input and output text to
    # English to improve results when using a summarization model that
    # is primarily trained on English.
    topic: str | None = None
    channel: str | None = None
    if narrow and len(narrow) == 2:
        for term in narrow:
            assert not term.negated
            if term.operator == "channel":
                channel = term.operand
            if term.operator == "topic":
                topic = term.operand
    messages = build_summary_messages(
        format_zulip_messages_for_model(message_list),
        len(message_list),
        str(channel) if channel else None,
        str(topic) if topic else None,
    )

    # Stats for database queries are tracked separately.
    ai_stats_start()

    # TODO when implementing user plans:
    # - Before querying the model, check whether we've enough tokens left using
    # an estimated token count.
    # - Then increase the `LoggingCountStat` using the estimated token count.
    # (These first two steps should be a short database transaction that
    # locks the `LoggingCountStat` row).
    # - Then query the model.
    # - Then adjust the `LoggingCountStat` by `(actual - estimated)`,
    # being careful to avoid doing this to the next day if the query
    # happened milliseconds before midnight; changing the
    # `LoggingCountStat` we added the estimate to.
    # That way, you can't easily get extra tokens by sending
    # 25 requests all at once when you're just below the limit.

    with summary_provider_client() as client:
        response = client.chat.completions.create(
            model=model,
            messages=messages,
            **settings.TOPIC_SUMMARIZATION_PARAMETERS,
        )
    assert response.usage is not None
    input_tokens = response.usage.prompt_tokens
    output_tokens = response.usage.completion_tokens

    # Divide by 1 billion to get actual cost in USD.
    credits_used = calculate_summary_credits(input_tokens, output_tokens)
    ai_stats_finish()

    do_increment_logging_stat(
        user_profile, COUNT_STATS["ai_credit_usage::day"], None, timezone_now(), credits_used
    )

    summary = response.choices[0].message.content
    assert summary is not None
    # TODO: This may want to fetch `MentionData`, in order to be able
    # to process channel or user mentions that might be in the
    # content. Requires a prompt that supports it.
    rendered_summary = markdown_convert(summary, message_realm=user_profile.realm).rendered_content
    return rendered_summary
