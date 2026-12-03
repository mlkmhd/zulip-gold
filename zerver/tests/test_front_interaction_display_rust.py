from unittest import TestCase

from zerver.webhooks.front import view


class FrontInteractionDisplayRustTest(TestCase):
    def test_prepared_actions_preserve_actor_and_values(self) -> None:
        cases = (
            (
                "comment",
                "رضا 🙂",
                "line 1\nline 2",
                "**رضا 🙂** left a comment:\n```quote\nline 1\nline 2\n```",
            ),
            ("assign", "Ali", "Ali", "**Ali** assigned themselves."),
            ("assign", "Ali", "ALI", "**Ali** assigned **ALI**."),
            ("tag", "(gmail)", "", "**(gmail)** added tag ****."),
            (
                "untag",
                "'Office' rule",
                "{important}",
                "**'Office' rule** removed tag **{important}**.",
            ),
        )
        for variant, actor, value, expected in cases:
            with self.subTest(variant=variant, actor=actor):
                self.assertEqual(view._render_interaction(variant, actor, value), expected)
                if view._render_prepared_front_interaction is not None:
                    self.assertEqual(
                        view._render_prepared_front_interaction(variant, actor, value), expected
                    )

    def test_unrepresentable_actor_preserves_reference(self) -> None:
        args = ("assign", "\ud800", "\ud800")
        self.assertEqual(view._render_interaction(*args), "**\ud800** assigned themselves.")
        if view._render_prepared_front_interaction is not None:
            self.assertIsNone(view._render_prepared_front_interaction(*args))
