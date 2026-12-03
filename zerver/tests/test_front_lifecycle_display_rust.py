from itertools import product
from unittest import TestCase

from zerver.webhooks.front import view


class FrontLifecycleDisplayRustTest(TestCase):
    def test_prepared_actions_preserve_actor_labels(self) -> None:
        actions = ("Unassigned", "Archived", "Reopened", "Deleted", "Restored")
        names = ("", "(gmail)", "'Office hours' rule", "مهدی 🙂\n**second line**")
        for action, name in product(actions, names):
            with self.subTest(action=action, name=name):
                expected = f"{action} by **{name}**."
                self.assertEqual(view._render_sender_action(action, name), expected)
                if view._render_prepared_front_lifecycle is not None:
                    self.assertEqual(view._render_prepared_front_lifecycle(action, name), expected)

    def test_unsupported_text_preserves_reference(self) -> None:
        name = "\ud800"
        self.assertEqual(view._render_sender_action("Archived", name), f"Archived by **{name}**.")
        if view._render_prepared_front_lifecycle is not None:
            self.assertIsNone(view._render_prepared_front_lifecycle("Archived", name))
            self.assertIsNone(view._render_prepared_front_lifecycle("Miscellaneous", "Alice"))
