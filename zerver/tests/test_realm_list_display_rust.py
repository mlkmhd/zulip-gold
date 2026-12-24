from contextlib import redirect_stdout
from io import StringIO
from types import SimpleNamespace
from unittest import TestCase
from unittest.mock import Mock, patch

from django.core.management import call_command
from typing_extensions import override

from zerver.management.commands import list_realms
from zerver.models import Realm


class RealmListDisplayTest(TestCase):
    def _output(self, *, all_fields: bool, colors: bool) -> tuple[str, int | None]:
        class SyntheticRealm(SimpleNamespace):
            def authentication_methods_dict(self) -> dict[str, bool]:
                return {"Email": True}

        def realm(realm_id: int, name: str, string_id: str, *, deactivated: bool) -> SyntheticRealm:
            return SyntheticRealm(
                _state=object(),
                id=realm_id,
                name=name,
                string_id=string_id,
                url=f"https://{string_id or 'root'}.example.test",
                deactivated=deactivated,
                zeta=["🐚", None],
                alpha={"کلید": 0},
            )

        rows = [
            realm(3, "ایران🙂 e\N{COMBINING ACUTE ACCENT}", "", deactivated=False),
            realm(123456, "長" * 36, "نام", deactivated=True),
        ]

        output = StringIO()
        exit_code = None
        with patch.object(Realm.objects, "all", return_value=rows) as select:
            with redirect_stdout(output):
                try:
                    call_command(
                        "list_realms", all=all_fields, force_color=colors, no_color=not colors
                    )
                except SystemExit as exc:
                    assert isinstance(exc.code, int)
                    exit_code = exc.code
            select.assert_called_once_with()
        return output.getvalue(), exit_code

    def test_command_output_and_native_selection(self) -> None:
        summary = list_realms._rust_format_summary
        setting = list_realms._rust_format_setting
        for all_fields in (False, True):
            for colors in (False, True):
                with self.subTest(all_fields=all_fields, colors=colors):
                    with (
                        patch.object(list_realms, "_rust_format_summary", None),
                        patch.object(list_realms, "_rust_format_setting", None),
                    ):
                        expected = self._output(all_fields=all_fields, colors=colors)
                    summary_spy = Mock(wraps=summary) if summary is not None else None
                    setting_spy = Mock(wraps=setting) if setting is not None else None
                    with (
                        patch.object(list_realms, "_rust_format_summary", summary_spy),
                        patch.object(list_realms, "_rust_format_setting", setting_spy),
                    ):
                        actual = self._output(all_fields=all_fields, colors=colors)
                    self.assertEqual(actual, expected)
                    output, exit_code = actual
                    self.assertEqual("\x1b[" in output, colors)
                    self.assertEqual(exit_code, None if all_fields else 0)
                    self.assertIn("長" * 36, output)
                    if all_fields:
                        self.assertNotIn("_state", output)
                        self.assertIn("Red is used to highlight deactivated realms.", output)
                        self.assertIn("{'Email': True}", output)
                        self.assertLess(output.index("alpha"), output.index("zeta"))
                        if setting_spy is not None:
                            self.assertGreater(setting_spy.call_count, 2)
                    else:
                        self.assertIn("''", output)
                        self.assertIn("Red rows represent deactivated realms.", output)
                        if summary_spy is not None:
                            self.assertEqual(summary_spy.call_count, 4)

    def test_exact_width_and_surrogate_fallback(self) -> None:
        strings = ["x" * 55, "e\N{COMBINING ACUTE ACCENT}", "🌱", "ی", "\ud800"]
        for value in strings:
            with self.subTest(value=ascii(value)):
                self.assertEqual(
                    list_realms._format_summary(18, value, value, value),
                    f"{18:<5} {value:<20} {value!s:<30} {value:<50}",
                )
                self.assertEqual(list_realms._format_setting(value, value), f"{value:<40} {value}")

    def test_setting_preserves_python_format_hooks(self) -> None:
        class Custom:
            @override
            def __format__(self, spec: str) -> str:
                return f"hook({spec})"

        self.assertEqual(list_realms._format_setting("custom", Custom()), f"{'custom':<40} hook()")
