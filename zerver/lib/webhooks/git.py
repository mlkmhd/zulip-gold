import builtins
import string
from collections import defaultdict
from typing import Any

from zerver.lib.markdown.fenced_code import get_unused_fence
from zerver.lib.native_backend import load_native_contract
from zerver.lib.validator import WildValue

try:
    _rust_commit_display = load_native_contract("ZULIP_RUST_COMMIT_DISPLAY", "COMMIT_DISPLAY_API")
except ImportError:
    _rust_commit_display = None

_rust_project_commit_display_row = getattr(_rust_commit_display, "project_commit_display_row", None)
_rust_rank_commit_display_names = getattr(_rust_commit_display, "rank_commit_display_names", None)

try:
    _rust_git_display_people = load_native_contract(
        "ZULIP_RUST_GIT_DISPLAY_PEOPLE", "GIT_DISPLAY_PEOPLE_API"
    )
except ImportError:
    _rust_git_display_people = None

_rust_join_git_display_assignees = getattr(
    _rust_git_display_people, "join_git_display_assignees", None
)
_rust_format_git_display_committers = getattr(
    _rust_git_display_people, "format_git_display_committers", None
)

try:
    _rust_git_commit_summary = load_native_contract(
        "ZULIP_RUST_GIT_COMMIT_SUMMARY_TEXT", "GIT_COMMIT_SUMMARY_API"
    )
except ImportError:
    _rust_git_commit_summary = None

_rust_finish_git_commit_summary_text = getattr(
    _rust_git_commit_summary, "finish_git_commit_summary_text", None
)

_rust_render_prepared_git_commit_rows = getattr(
    _rust_git_commit_summary, "render_prepared_git_commit_rows", None
)

_rust_build_prepared_git_comment_message = getattr(
    _rust_git_commit_summary, "build_prepared_git_comment_message", None
)

_rust_build_prepared_pr_event_body = getattr(
    _rust_git_commit_summary, "build_prepared_pr_event_body", None
)

_rust_render_prepared_pr_event_header = getattr(
    _rust_git_commit_summary, "render_prepared_pr_event_header", None
)

_rust_render_prepared_issue_taxonomy = getattr(
    _rust_git_commit_summary, "render_prepared_issue_taxonomy", None
)

_rust_render_prepared_git_branch_notice = getattr(
    _rust_git_commit_summary, "render_prepared_git_branch_notice", None
)

_rust_render_prepared_git_release_notice = getattr(
    _rust_git_commit_summary, "render_prepared_git_release_notice", None
)

_rust_render_prepared_gitlab_release_notice = getattr(
    _rust_git_commit_summary, "render_prepared_gitlab_release_notice", None
)

_rust_render_github_wiki_notice = getattr(
    _rust_git_commit_summary, "render_github_wiki_notice", None
)
_rust_render_github_wiki_row = getattr(_rust_git_commit_summary, "render_github_wiki_row", None)
_rust_render_gitlab_wiki_notice = getattr(
    _rust_git_commit_summary, "render_gitlab_wiki_notice", None
)

TOPIC_WITH_BRANCH_TEMPLATE = "{repo} / {branch}"
TOPIC_WITH_PR_OR_ISSUE_INFO_TEMPLATE = "{repo} / {type} #{id} {title}"
TOPIC_WITH_RELEASE_TEMPLATE = "{repo} / {tag} {title}"

EMPTY_SHA = "0000000000000000000000000000000000000000"

COMMITS_LIMIT = 20
COMMIT_ROW_TEMPLATE = "* {commit_msg} ([{commit_short_sha}]({commit_url}))\n"
COMMITS_MORE_THAN_LIMIT_TEMPLATE = "[and {commits_number} more commit(s)]"
_python_commits_more_than_limit_template = COMMITS_MORE_THAN_LIMIT_TEMPLATE
COMMIT_OR_COMMITS = "commit{}"

PUSH_PUSHED_TEXT_WITH_URL = "[{push_type}]({compare_url}) {number_of_commits} {commit_or_commits}"
PUSH_PUSHED_TEXT_WITHOUT_URL = "{push_type} {number_of_commits} {commit_or_commits}"

PUSH_COMMITS_BASE = "{user_name} {pushed_text} to branch {branch_name}."
PUSH_COMMITS_BASE_WITH_REPOSITORY_NAME = (
    "{user_name} {pushed_text} to branch {branch_name} of [{repository_name}]({repository_url})."
)
PUSH_COMMITS_MESSAGE_TEMPLATE_WITH_COMMITTERS = """{base_message} {committers_details}.

{commits_data}
"""
PUSH_COMMITS_MESSAGE_TEMPLATE_WITHOUT_COMMITTERS = """{base_message}

{commits_data}
"""
PUSH_DELETE_BRANCH_MESSAGE_TEMPLATE = (
    "{user_name} [deleted]({compare_url}) the branch {branch_name}."
)
PUSH_LOCAL_BRANCH_WITHOUT_COMMITS_MESSAGE_TEMPLATE = (
    "{user_name} [{push_type}]({compare_url}) the branch {branch_name}."
)
PUSH_LOCAL_BRANCH_WITHOUT_COMMITS_MESSAGE_WITHOUT_URL_TEMPLATE = (
    "{user_name} {push_type} the branch {branch_name}."
)
PUSH_COMMITS_MESSAGE_EXTENSION = "Commits by {}"
_python_push_commits_message_extension = PUSH_COMMITS_MESSAGE_EXTENSION
PUSH_COMMITTERS_LIMIT_INFO = 3

FORCE_PUSH_COMMITS_MESSAGE_TEMPLATE = (
    "{user_name} [force pushed]({url}) to branch {branch_name}. Head is now {head}."
)
CREATE_BRANCH_MESSAGE_TEMPLATE = "{user_name} created [{branch_name}]({url}) branch."
CREATE_BRANCH_WITHOUT_URL_MESSAGE_TEMPLATE = "{user_name} created {branch_name} branch."
REMOVE_BRANCH_MESSAGE_TEMPLATE = "{user_name} deleted branch {branch_name}."
_python_create_branch_message_template = CREATE_BRANCH_MESSAGE_TEMPLATE
_python_create_branch_without_url_message_template = CREATE_BRANCH_WITHOUT_URL_MESSAGE_TEMPLATE
_python_remove_branch_message_template = REMOVE_BRANCH_MESSAGE_TEMPLATE

ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE = (
    "[{user_name}]({user_url}) {action} the {label_name} label {preposition} [Issue #{id}]({url})."
)
ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE_WITH_TITLE = "[{user_name}]({user_url}) {action} the {label_name} label {preposition} [Issue #{id} {title}]({url})."

ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE = "[{user_name}]({user_url}) {action} milestone [{milestone_name}]({milestone_url}) {preposition} [issue #{id}]({url})."
ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE_WITH_TITLE = "[{user_name}]({user_url}) {action} milestone [{milestone_name}]({milestone_url}) {preposition} [issue #{id} {title}]({url})."

PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE = "{user_name} {action}{assignee} [{type}{id}{title}]({url})"
PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE_WITHOUT_REFERENCE = "{user_name} {action}"
_python_pr_event_reference_template = PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE
_python_pr_event_plain_template = PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE_WITHOUT_REFERENCE
PULL_REQUEST_OR_ISSUE_ASSIGNEE_INFO_TEMPLATE = "(assigned to {assignee})"
PULL_REQUEST_REVIEWER_INFO_TEMPLATE = "(assigned reviewers: {reviewer})"
PULL_REQUEST_BRANCH_INFO_TEMPLATE = "from `{target}` to `{base}`"

CONTENT_MESSAGE_TEMPLATE = "\n{fence} quote\n{message}\n{fence}"

COMMITS_COMMENT_MESSAGE_TEMPLATE = "{user_name} {action} on [{sha}]({url})"

PUSH_TAGS_MESSAGE_TEMPLATE = """{user_name} {action} tag {tag}"""
TAG_WITH_URL_TEMPLATE = "[{tag_name}]({tag_url})"
TAG_WITHOUT_URL_TEMPLATE = "{tag_name}"
_python_push_tags_template = PUSH_TAGS_MESSAGE_TEMPLATE
_python_tag_with_url_template = TAG_WITH_URL_TEMPLATE
_python_tag_without_url_template = TAG_WITHOUT_URL_TEMPLATE
_python_tag_event_punctuation = string.punctuation
_rust_format_prepared_tag_event = getattr(
    _rust_git_commit_summary, "format_prepared_tag_event", None
)

RELEASE_MESSAGE_TEMPLATE = "{user_name} {action} release [{release_name}]({url}) for tag {tagname}."
_python_release_message_template = RELEASE_MESSAGE_TEMPLATE
RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME = (
    "Release [{release_name}]({url}) for tag {tagname} was {action}."
)
RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME_WITHOUT_URL = (
    "Release {release_name} for tag {tagname} was {action}."
)

_python_gitlab_release_link_template = RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME
_python_gitlab_release_plain_template = RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME_WITHOUT_URL


def get_assignee_string(assignees: list[dict[str, Any]]) -> str:
    assignees_string = ""
    if len(assignees) == 1:
        assignees_string = "{username}".format(**assignees[0])
    else:
        usernames = [a["username"] for a in assignees]
        if _rust_join_git_display_assignees is not None and len(usernames) > 1:
            native = _rust_join_git_display_assignees(usernames)
            if native is not None:
                return native

        assignees_string = ", ".join(usernames[:-1]) + " and " + usernames[-1]
    return assignees_string


def get_push_commits_event_message(
    user_name: str,
    compare_url: str | None,
    branch_name: str,
    commits_data: list[dict[str, Any]],
    is_truncated: bool = False,
    deleted: bool = False,
    force_push: bool | None = False,
    repository_name: str | None = None,
    repository_url: str | None = None,
) -> str:
    if not commits_data and deleted:
        return PUSH_DELETE_BRANCH_MESSAGE_TEMPLATE.format(
            user_name=user_name,
            compare_url=compare_url,
            branch_name=branch_name,
        )

    push_type = "force pushed" if force_push else "pushed"
    if not commits_data and not deleted:
        if compare_url:
            return PUSH_LOCAL_BRANCH_WITHOUT_COMMITS_MESSAGE_TEMPLATE.format(
                push_type=push_type,
                user_name=user_name,
                compare_url=compare_url,
                branch_name=branch_name,
            )
        return PUSH_LOCAL_BRANCH_WITHOUT_COMMITS_MESSAGE_WITHOUT_URL_TEMPLATE.format(
            push_type=push_type,
            user_name=user_name,
            branch_name=branch_name,
        )

    pushed_message_template = (
        PUSH_PUSHED_TEXT_WITH_URL if compare_url else PUSH_PUSHED_TEXT_WITHOUT_URL
    )

    pushed_text_message = pushed_message_template.format(
        push_type=push_type,
        compare_url=compare_url,
        number_of_commits=len(commits_data),
        commit_or_commits=COMMIT_OR_COMMITS.format("s" if len(commits_data) > 1 else ""),
    )

    base_message_template = (
        PUSH_COMMITS_BASE_WITH_REPOSITORY_NAME
        if repository_name and repository_url
        else PUSH_COMMITS_BASE
    )
    base_message = base_message_template.format(
        user_name=user_name,
        pushed_text=pushed_text_message,
        branch_name=branch_name,
        repository_name=repository_name,
        repository_url=repository_url,
    )

    committers_items: list[tuple[str, int]] = get_all_committers(commits_data)
    if len(committers_items) == 1 and user_name == committers_items[0][0]:
        return PUSH_COMMITS_MESSAGE_TEMPLATE_WITHOUT_COMMITTERS.format(
            base_message=base_message,
            commits_data=get_commits_content(commits_data, is_truncated),
        ).rstrip()
    else:
        native_details = (
            _rust_format_git_display_committers(committers_items)
            if _rust_format_git_display_committers is not None
            and PUSH_COMMITS_MESSAGE_EXTENSION is _python_push_commits_message_extension
            else None
        )
        if native_details is None:
            committers_details = "{} ({})".format(*committers_items[0])

            for name, number_of_commits in committers_items[1:-1]:
                committers_details = f"{committers_details}, {name} ({number_of_commits})"

            if len(committers_items) > 1:
                committers_details = "{} and {} ({})".format(
                    committers_details, *committers_items[-1]
                )

        return PUSH_COMMITS_MESSAGE_TEMPLATE_WITH_COMMITTERS.format(
            base_message=base_message,
            committers_details=(
                PUSH_COMMITS_MESSAGE_EXTENSION.format(committers_details)
                if native_details is None
                else native_details
            ),
            commits_data=get_commits_content(commits_data, is_truncated),
        ).rstrip()


def get_force_push_commits_event_message(
    user_name: str, url: str, branch_name: str, head: str
) -> str:
    return FORCE_PUSH_COMMITS_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        url=url,
        branch_name=branch_name,
        head=head,
    )


def get_create_branch_event_message(user_name: str, url: str | None, branch_name: str) -> str:
    uses_default_template = (
        CREATE_BRANCH_WITHOUT_URL_MESSAGE_TEMPLATE
        is _python_create_branch_without_url_message_template
        if url is None
        else CREATE_BRANCH_MESSAGE_TEMPLATE is _python_create_branch_message_template
    )
    if uses_default_template and _rust_render_prepared_git_branch_notice is not None:
        rendered = _rust_render_prepared_git_branch_notice(user_name, branch_name, url, True)
        if isinstance(rendered, str):
            return rendered
    if url is None:
        return CREATE_BRANCH_WITHOUT_URL_MESSAGE_TEMPLATE.format(
            user_name=user_name,
            branch_name=branch_name,
        )
    return CREATE_BRANCH_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        url=url,
        branch_name=branch_name,
    )


def get_remove_branch_event_message(user_name: str, branch_name: str) -> str:
    if (
        REMOVE_BRANCH_MESSAGE_TEMPLATE is _python_remove_branch_message_template
        and _rust_render_prepared_git_branch_notice is not None
    ):
        rendered = _rust_render_prepared_git_branch_notice(user_name, branch_name, None, False)
        if isinstance(rendered, str):
            return rendered
    return REMOVE_BRANCH_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        branch_name=branch_name,
    )


def get_pull_request_event_message(
    *,
    user_name: str,
    action: str,
    url: str,
    number: int | None = None,
    target_branch: str | None = None,
    base_branch: str | None = None,
    message: str | None = None,
    assignee: str | None = None,
    assignees: list[dict[str, Any]] | None = None,
    assignee_updated: str | None = None,
    reviewer: str | None = None,
    type: str = "PR",
    title: str | None = None,
    suffix: str | None = None,
    include_topic_reference: bool = True,
    emoji: str | None = None,
) -> str:
    action_messages = {
        "approval": "added their approval for",
        "unapproval": "removed their approval for",
        "enqueued": "added",
        "dequeued": "removed",
        "milestoned": "linked",
        "demilestoned": "unlinked",
    }

    kwargs = {
        "user_name": user_name,
        "action": action_messages.get(action, action),
        "type": type,
        "url": url,
        "id": f" #{number}" if number is not None else "",
        "title": f" {title}" if title is not None else "",
        "assignee": {
            "assigned": f" {assignee_updated} to",
            "unassigned": f" {assignee_updated} from",
        }.get(action, ""),
    }

    message_template = (
        PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE
        if include_topic_reference
        else PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE_WITHOUT_REFERENCE
    )
    native_template = (
        _python_pr_event_reference_template
        if include_topic_reference
        else _python_pr_event_plain_template
    )
    rendered_header = None
    if _rust_render_prepared_pr_event_header is not None and message_template is native_template:
        rendered_header = _rust_render_prepared_pr_event_header(
            kwargs["user_name"],
            kwargs["action"],
            (kwargs["assignee"], kwargs["type"], kwargs["id"], kwargs["title"], kwargs["url"])
            if include_topic_reference
            else None,
        )
    main_message = (
        rendered_header if isinstance(rendered_header, str) else message_template.format(**kwargs)
    )
    if _rust_build_prepared_pr_event_body is not None and builtins.type(main_message) is str:
        plain_options = (
            target_branch,
            base_branch,
            message,
            assignee,
            reviewer,
            title,
            suffix,
            emoji,
        )
        templates = (
            PULL_REQUEST_BRANCH_INFO_TEMPLATE,
            PULL_REQUEST_OR_ISSUE_ASSIGNEE_INFO_TEMPLATE,
            PULL_REQUEST_REVIEWER_INFO_TEMPLATE,
            CONTENT_MESSAGE_TEMPLATE,
        )
        if (
            all(value is None or builtins.type(value) is str for value in plain_options)
            and (assignees is None or builtins.type(assignees) is list)
            and all(builtins.type(template) is str for template in templates)
        ):
            return _rust_build_prepared_pr_event_body(
                main_message,
                (
                    target_branch,
                    base_branch,
                    message,
                    assignee,
                    assignees,
                    reviewer,
                    title,
                    suffix,
                    emoji,
                ),
                templates,
                get_assignee_string,
                get_unused_fence,
                string.punctuation,
            )

    if target_branch and base_branch:
        branch_info = PULL_REQUEST_BRANCH_INFO_TEMPLATE.format(
            target=target_branch,
            base=base_branch,
        )
        main_message = f"{main_message} {branch_info}"

    if assignees:
        assignee_string = get_assignee_string(assignees)
        assignee_info = PULL_REQUEST_OR_ISSUE_ASSIGNEE_INFO_TEMPLATE.format(
            assignee=assignee_string
        )

    elif assignee:
        assignee_info = PULL_REQUEST_OR_ISSUE_ASSIGNEE_INFO_TEMPLATE.format(assignee=assignee)

    elif reviewer:
        assignee_info = PULL_REQUEST_REVIEWER_INFO_TEMPLATE.format(reviewer=reviewer)

    if assignees or assignee or reviewer:
        main_message = f"{main_message} {assignee_info}"

    if suffix:
        main_message = f"{main_message} {suffix}"

    punctuation = ":" if message else "."
    if (
        assignees
        or assignee
        or (target_branch and base_branch)
        or title is None
        # Once we get here, we know that the message ends with a title
        # which could already have punctuation at the end
        or title[-1] not in string.punctuation
    ):
        main_message = f"{main_message}{punctuation}"

    if emoji:
        main_message = f"{emoji} {main_message}"

    if message:
        fence = get_unused_fence(message)
        main_message += "\n" + CONTENT_MESSAGE_TEMPLATE.format(message=message, fence=fence)
    return main_message.rstrip()


def get_issue_event_message(
    *,
    user_name: str,
    action: str,
    url: str,
    number: int | None = None,
    message: str | None = None,
    assignee: str | None = None,
    assignees: list[dict[str, Any]] | None = None,
    assignee_updated: str | None = None,
    title: str | None = None,
) -> str:
    return get_pull_request_event_message(
        user_name=user_name,
        action=action,
        url=url,
        number=number,
        message=message,
        assignee=assignee,
        assignees=assignees,
        assignee_updated=assignee_updated,
        type="issue",
        title=title,
    )


def get_issue_labeled_or_unlabeled_event_message(
    user_name: str,
    action: str,
    url: str,
    number: int,
    label_name: str,
    user_url: str,
    title: str | None = None,
) -> str:
    if _rust_render_prepared_issue_taxonomy is not None:
        return _rust_render_prepared_issue_taxonomy(
            (user_name, action, url, number, label_name, user_url, title),
            False,
            ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE,
            ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE_WITH_TITLE,
        )
    args = {
        "user_name": user_name,
        "action": action,
        "url": url,
        "id": number,
        "label_name": label_name,
        "user_url": user_url,
        "title": title,
        "preposition": "to" if action == "added" else "from",
    }
    if title is not None:
        return ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE_WITH_TITLE.format(**args)
    return ISSUE_LABELED_OR_UNLABELED_MESSAGE_TEMPLATE.format(**args)


def get_issue_milestoned_or_demilestoned_event_message(
    user_name: str,
    action: str,
    url: str,
    number: int,
    milestone_name: str,
    milestone_url: str,
    user_url: str,
    title: str | None = None,
) -> str:
    if _rust_render_prepared_issue_taxonomy is not None:
        return _rust_render_prepared_issue_taxonomy(
            (user_name, action, url, number, milestone_name, user_url, title, milestone_url),
            True,
            ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE,
            ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE_WITH_TITLE,
        )
    args = {
        "user_name": user_name,
        "action": action,
        "url": url,
        "id": number,
        "milestone_name": milestone_name,
        "milestone_url": milestone_url,
        "user_url": user_url,
        "title": title,
        "preposition": "to" if action == "added" else "from",
    }
    if title is not None:
        return ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE_WITH_TITLE.format(**args)
    return ISSUE_MILESTONED_OR_DEMILESTONED_MESSAGE_TEMPLATE.format(**args)


def get_push_tag_event_message(
    user_name: str, tag_name: str, tag_url: str | None = None, action: str = "pushed"
) -> str:
    if (
        _rust_format_prepared_tag_event is not None
        and PUSH_TAGS_MESSAGE_TEMPLATE is _python_push_tags_template
        and TAG_WITH_URL_TEMPLATE is _python_tag_with_url_template
        and TAG_WITHOUT_URL_TEMPLATE is _python_tag_without_url_template
        and string.punctuation is _python_tag_event_punctuation
    ):
        rendered = _rust_format_prepared_tag_event(user_name, tag_name, tag_url, action)
        if type(rendered) is str:
            return rendered

    if tag_url:
        tag_part = TAG_WITH_URL_TEMPLATE.format(tag_name=tag_name, tag_url=tag_url)
    else:
        tag_part = TAG_WITHOUT_URL_TEMPLATE.format(tag_name=tag_name)

    message = PUSH_TAGS_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        action=action,
        tag=tag_part,
    )

    if tag_name[-1] not in string.punctuation:
        message = f"{message}."

    return message


def get_commits_comment_action_message(
    user_name: str, action: str, commit_url: str, sha: str, message: str | None = None
) -> str:
    if _rust_build_prepared_git_comment_message is not None:
        return _rust_build_prepared_git_comment_message(
            (user_name, action, commit_url, sha, message),
            COMMITS_COMMENT_MESSAGE_TEMPLATE,
            CONTENT_MESSAGE_TEMPLATE,
            get_short_sha,
            get_unused_fence,
        )
    content = COMMITS_COMMENT_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        action=action,
        sha=get_short_sha(sha),
        url=commit_url,
    )
    punctuation = ":" if message else "."
    content = f"{content}{punctuation}"
    if message:
        content += CONTENT_MESSAGE_TEMPLATE.format(
            message=message,
            fence=get_unused_fence(message),
        )

    return content


def _try_finish_git_commit_summary_text(rows: str, omission: int | None) -> str | None:
    finish = _rust_finish_git_commit_summary_text
    if not callable(finish) or (
        COMMITS_MORE_THAN_LIMIT_TEMPLATE is not _python_commits_more_than_limit_template
    ):
        return None
    result = finish(rows, omission)
    if type(result) is str:
        return result
    return None


def get_commits_content(commits_data: list[dict[str, Any]], is_truncated: bool = False) -> str:
    if _rust_render_prepared_git_commit_rows is not None:
        commits_content = _rust_render_prepared_git_commit_rows(
            commits_data,
            COMMITS_LIMIT,
            COMMIT_ROW_TEMPLATE,
            _commit_row_short_sha,
            _commit_row_first_lf_line,
        )
    else:
        commits_content = ""
        for commit in commits_data[:COMMITS_LIMIT]:
            commits_content += COMMIT_ROW_TEMPLATE.format(
                commit_short_sha=_commit_row_short_sha(commit["sha"]),
                commit_url=commit.get("url"),
                commit_msg=_commit_row_first_lf_line(commit["message"]),
            )

    if len(commits_data) > COMMITS_LIMIT:
        suffix_template = COMMITS_MORE_THAN_LIMIT_TEMPLATE
        format_suffix = suffix_template.format
        omitted = len(commits_data) - COMMITS_LIMIT
        if (
            suffix_template is _python_commits_more_than_limit_template
            and type(omitted) is int
            and omitted > 0
        ):
            native = _try_finish_git_commit_summary_text(commits_content, omitted)
            if native is not None:
                return native
        commits_content += format_suffix(commits_number=omitted)
    elif is_truncated:
        native = _try_finish_git_commit_summary_text(commits_content, 0)
        if native is not None:
            return native
        commits_content += COMMITS_MORE_THAN_LIMIT_TEMPLATE.format(
            commits_number="",
        ).replace("  ", " ")
    else:
        native = _try_finish_git_commit_summary_text(commits_content, None)
        if native is not None:
            return native
    return commits_content.rstrip()


def get_release_event_message(
    user_name: str, action: str, tagname: str, release_name: str, url: str
) -> str:
    if (
        RELEASE_MESSAGE_TEMPLATE is _python_release_message_template
        and _rust_render_prepared_git_release_notice is not None
    ):
        rendered = _rust_render_prepared_git_release_notice(
            user_name, action, tagname, release_name, url
        )
        if isinstance(rendered, str):
            return rendered
    return RELEASE_MESSAGE_TEMPLATE.format(
        user_name=user_name,
        action=action,
        tagname=tagname,
        release_name=release_name,
        url=url,
    )


def render_gitlab_release_notice(
    action: str,
    tagname: str,
    release_name: str,
    template: str,
    *,
    url: str | None = None,
) -> str:
    uses_default_template = template is (
        _python_gitlab_release_plain_template
        if url is None
        else _python_gitlab_release_link_template
    )
    if uses_default_template and _rust_render_prepared_gitlab_release_notice is not None:
        rendered = _rust_render_prepared_gitlab_release_notice(action, tagname, release_name, url)
        if isinstance(rendered, str):
            return rendered
    if url is None:
        return template.format(release_name=release_name, tagname=tagname, action=action)
    return template.format(release_name=release_name, url=url, tagname=tagname, action=action)


def render_github_wiki_row(action: str, title: str, url: str) -> str:
    if _rust_render_github_wiki_row is not None:
        rendered = _rust_render_github_wiki_row(action, title, url)
        if isinstance(rendered, str):
            return rendered
    return f"* {action} [{title}]({url})\n"


def render_github_wiki_notice(sender: str, rows: list[tuple[str, str, str]]) -> str:
    if _rust_render_github_wiki_notice is not None:
        rendered = _rust_render_github_wiki_notice(sender, rows)
        if isinstance(rendered, str):
            return rendered
    wiki_info = "".join(render_github_wiki_row(action, title, url) for action, title, url in rows)
    return f"{sender}:\n{wiki_info.rstrip()}"


def render_gitlab_wiki_notice(actor: str, action: str, title: str, url: str) -> str:
    if _rust_render_gitlab_wiki_notice is not None:
        rendered = _rust_render_gitlab_wiki_notice(actor, action, title, url)
        if isinstance(rendered, str):
            return rendered
    return f'{actor} {action} [wiki page "{title}"]({url}).'


def get_short_sha(sha: str) -> str:
    return sha[:11]


_python_get_short_sha = get_short_sha


def _commit_row_short_sha(sha: str) -> str:
    if _rust_project_commit_display_row is not None and get_short_sha is _python_get_short_sha:
        native = _rust_project_commit_display_row(sha, "")
        if native is not None:
            return native[0]
    return get_short_sha(sha)


def _commit_row_first_lf_line(message: str) -> str:
    if _rust_project_commit_display_row is not None:
        native = _rust_project_commit_display_row("", message)
        if native is not None:
            return native[1]
    return message.partition("\n")[0]


def get_all_committers(commits_data: list[dict[str, Any]]) -> list[tuple[str, int]]:
    committers: dict[str, int] = defaultdict(int)
    names: list[str] | None = [] if _rust_rank_commit_display_names is not None else None

    for commit in commits_data:
        name = commit["name"]
        committers[name] += 1
        if names is not None:
            names.append(name)

    if names is not None:
        assert _rust_rank_commit_display_names is not None
        native = _rust_rank_commit_display_names(names, PUSH_COMMITTERS_LIMIT_INFO)
        if native is not None:
            if len(committers) > PUSH_COMMITTERS_LIMIT_INFO:
                # Retain the original Python literal object on the summary row.
                native[-1] = ("others", native[-1][1])
            return native

    # Sort by commit count, breaking ties alphabetically.
    committers_items: list[tuple[str, int]] = sorted(
        committers.items(),
        key=lambda item: (-item[1], item[0]),
    )
    committers_values: list[int] = [c_i[1] for c_i in committers_items]

    if len(committers) > PUSH_COMMITTERS_LIMIT_INFO:
        others_number_of_commits = sum(committers_values[PUSH_COMMITTERS_LIMIT_INFO:])
        committers_items = committers_items[:PUSH_COMMITTERS_LIMIT_INFO]
        committers_items.append(("others", others_number_of_commits))

    return committers_items


def is_branch_name_notifiable(branch: str, branches: str | None) -> bool:
    """
    Check if the branch name is in the list of branches to notify.
    This helper function is used in all Git-related integrations that
    support branch filtering.
    """
    return branches is None or branch in {
        branch_name.strip() for branch_name in branches.split(",")
    }


def is_pull_request_comment_event(payload: WildValue) -> bool:
    # The "issue_comment" event is delivered for comments on both
    # issues and pull requests. GitHub omits payload.issue.pull_request
    # for comments on issues, while Gogs and Gitea include the key and
    # set it to null.
    return bool(payload["issue"].get("pull_request"))
