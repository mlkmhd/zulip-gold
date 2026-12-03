from itertools import product
from unittest import TestCase

from zerver.webhooks.delighted import view


class DelightedDisplayRustTest(TestCase):
    def test_survey_notice_preserves_threshold_and_prepared_text(self) -> None:
        email = "مهدی+survey@example.test"
        for score, comment in product((False, -3, 0, 6, 7, 9, 2**80), ("", "Nice\nرضایت 🙂 {ok}")):
            with self.subTest(score=score, comment=comment):
                expected = view.body_template(score).format(
                    email=email, score=score, comment=comment
                )
                self.assertEqual(view.render_survey_response(email, score, comment), expected)
                if view._render_prepared_delighted is not None:
                    self.assertEqual(
                        view._render_prepared_delighted(email, str(score), comment, score >= 7),
                        expected,
                    )

    def test_reference_format_handles_strings_outside_utf8(self) -> None:
        email = "survey@example.test"
        comment = "\ud800"
        expected = view.PROMOTER.format(email=email, score=7, comment=comment)
        self.assertEqual(view.render_survey_response(email, 7, comment), expected)
        if view._render_prepared_delighted is not None:
            self.assertIsNone(view._render_prepared_delighted(email, "7", comment, True))
