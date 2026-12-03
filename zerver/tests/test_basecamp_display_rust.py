from unittest import TestCase

from zerver.webhooks.basecamp import view


class BasecampDisplayRustTest(TestCase):
    def test_all_body_forms_match_python(self) -> None:
        for actor in ("آزمایش", "", "\ud800"):
            for title in ("sample!", "نمونه؟", "sample"):
                fields = {
                    "user_name": actor,
                    "verb": "changed status of",
                    "title": title,
                    "url": "https://example.test/a",
                    "answer_url": "https://example.test/b",
                    "question_title": title,
                    "question_url": "https://example.test/c",
                    "task_title": title,
                    "task_url": "https://example.test/d",
                }
                for template, variant in view._BODY_VARIANTS.items():
                    formatted = view.add_punctuation_if_necessary(template, title)
                    reference = formatted.format(**fields)
                    with self.subTest(actor=actor, title=title, variant=variant):
                        if callable(view._render_prepared_basecamp) and actor != "\ud800":
                            self.assertEqual(
                                view._render_prepared_basecamp(
                                    variant, formatted.endswith("."), fields
                                ),
                                reference,
                            )
                        self.assertEqual(view._render_notice(formatted, **fields), reference)

    def test_unknown_template_keeps_python_format_semantics(self) -> None:
        self.assertEqual(view._render_notice("Hello {title}.", title="sample"), "Hello sample.")
