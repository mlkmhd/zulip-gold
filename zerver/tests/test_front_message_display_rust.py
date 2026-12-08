from unittest import TestCase

from zerver.webhooks.front import view


class FrontMessageDisplayRustTest(TestCase):
    def test_prepared_notices_preserve_headers_and_quote(self) -> None:
        link = "https://app.frontapp.com/open/جعبه"
        sender = "رضا@example.test"
        recipient = "public+team@example.test"
        cases = (
            ("Inbound message", "سلام\nدو خط **bold**"),
            ("Outbound message", ""),
            ("Outbound reply", None),
        )
        for label, header_text in cases:
            with self.subTest(label=label, header_text=header_text):
                first_line = f"[{label}]({link}) from **{sender}** to **{recipient}**"
                if header_text is None:
                    expected = f"{first_line}."
                else:
                    expected = f"{first_line}:\n```quote\n*Subject*: {header_text}\n```"
                self.assertEqual(
                    view._render_message_notice(label, link, sender, recipient, header_text),
                    expected,
                )
                if view._render_prepared_front_message is not None:
                    self.assertEqual(
                        view._render_prepared_front_message(
                            label, link, sender, recipient, header_text
                        ),
                        expected,
                    )

    def test_unsupported_text_preserves_reference(self) -> None:
        args = ("Outbound reply", "https://app.frontapp.com/open/msg", "\ud800", "A", None)
        self.assertEqual(
            view._render_message_notice(*args),
            "[Outbound reply](https://app.frontapp.com/open/msg) from **\ud800** to **A**.",
        )
        if view._render_prepared_front_message is not None:
            self.assertIsNone(view._render_prepared_front_message(*args))
