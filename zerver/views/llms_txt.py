import json
from pathlib import Path
from string import Template
from urllib.parse import urlencode

from django.http import HttpRequest, HttpResponse

from zerver.context_processors import get_valid_realm_from_request
from zerver.lib.streams import get_web_public_streams_queryset

LLMS_TXT_TEMPLATE = Template(
    (Path(__file__).parent.parent / "lib" / "llms_txt.template").read_text(encoding="utf-8")
)


def llms_txt(request: HttpRequest) -> HttpResponse:
    """Serve /llms.txt so that LLMs can discover how to read web-public
    channel messages via the Zulip API without authentication.

    Returns 404 if the realm has no web-public streams.

    See https://llmstxt.org/ for the llms.txt specification.
    """
    realm = get_valid_realm_from_request(request)

    # web_public_streams_enabled() is a cheap in-memory check; skip the
    # DB query entirely for realms that clearly have no web-public access.
    if not realm.web_public_streams_enabled():
        return HttpResponse(status=404)

    streams = list(
        get_web_public_streams_queryset(realm).order_by("name").values_list("id", "name")
    )

    # Return 404 if the feature is enabled at the realm level but no
    # web-public channels actually exist yet.
    if not streams:
        return HttpResponse(status=404)

    server_url = realm.url
    example_channel_id = streams[0][0]
    example_narrow = json.dumps(
        [
            {"operator": "channels", "operand": "web-public"},
            {"operator": "channel", "operand": example_channel_id},
            {"operator": "topic", "operand": "TOPIC_NAME"},
        ],
        separators=(",", ":"),
    )
    example_url = f"{server_url}/json/messages?" + urlencode(
        {"anchor": "oldest", "num_before": 0, "num_after": 100, "narrow": example_narrow}
    )
    channel_list = "\n".join(f"- {name} ({channel_id})" for channel_id, name in streams)

    content = LLMS_TXT_TEMPLATE.substitute(
        realm_name=realm.name,
        server_url=server_url,
        example_url=example_url,
        channel_list=channel_list,
    )

    return HttpResponse(content + "\n", content_type="text/plain; charset=utf-8")
