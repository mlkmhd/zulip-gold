from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.gosquared import view as gosquared
from zerver.webhooks.zabbix import view as zabbix


class PreparedAlertsRustTest(TestCase):
    def assert_reference(
        self, view: object, attr: str, render: object, values: tuple[object, ...]
    ) -> None:
        assert callable(render)
        if callable(getattr(view, attr)) and not any(
            isinstance(value, str) and "\ud800" in value for value in values
        ):
            self.assertIsInstance(getattr(view, attr)(*values), str)
        with patch.object(view, attr, None):
            reference = render(*values)
        self.assertEqual(render(*values), reference)

    def test_zabbix(self) -> None:
        for value in ("", "آزمایش\nنمونه", "\ud800"):
            self.assert_reference(
                zabbix,
                "_render_prepared_zabbix",
                zabbix._render_alert,
                (value, "warning", "problem", "item", "trigger", "https://example.test"),
            )

    def test_gosquared_traffic(self) -> None:
        for value in (0, 2**100, -(2**100)):
            self.assert_reference(
                gosquared,
                "_render_prepared_gosquared_traffic",
                gosquared._render_traffic,
                ("آزمایش", "https://example.test", value),
            )

    def test_gosquared_chat(self) -> None:
        for value in ("", "a\nb\n", "\ud800"):
            self.assert_reference(
                gosquared,
                "_render_prepared_gosquared_chat",
                gosquared._render_chat,
                ("guest", "آزمایش", value),
            )
