import json
from dataclasses import dataclass
from pathlib import Path


@dataclass
class URLRedirect:
    old_url: str
    new_url: str


_documentation_redirects = json.loads(
    Path(__file__).with_name("documentation_redirects.json").read_text(encoding="utf-8")
)


def _get_documentation_redirects(category: str) -> list[URLRedirect]:
    return [
        URLRedirect(old_url, new_url)
        for old_url, new_url in _documentation_redirects[category].items()
    ]


API_DOCUMENTATION_REDIRECTS = _get_documentation_redirects("api")
POLICY_DOCUMENTATION_REDIRECTS = _get_documentation_redirects("policies")
# Help center destinations are tested separately from the API and policies.
REDIRECTED_TO_HELP_DOCUMENTATION = _get_documentation_redirects("help")

LANDING_PAGE_REDIRECTS = _get_documentation_redirects("corporate_landing")
SELF_HOSTED_LANDING_PAGE_REDIRECTS = _get_documentation_redirects("self_hosted_landing")

DOCUMENTATION_REDIRECTS = (
    API_DOCUMENTATION_REDIRECTS + POLICY_DOCUMENTATION_REDIRECTS + REDIRECTED_TO_HELP_DOCUMENTATION
)

# List of category slugs at the time of changing the URL scheme to have
# `/category` be appended before the category slug. This list does not
# need to change with changing categories.
INTEGRATION_CATEGORY_SLUGS: list[str] = _documentation_redirects["integration_categories"]


def get_integration_category_redirects() -> list[URLRedirect]:
    return [
        URLRedirect(
            f"/integrations/{slug}",
            f"/integrations/category/{slug}",
        )
        for slug in INTEGRATION_CATEGORY_SLUGS
    ]
