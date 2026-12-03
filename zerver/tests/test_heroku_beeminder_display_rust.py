from unittest import TestCase

from zerver.webhooks.beeminder import view as beeminder
from zerver.webhooks.heroku import view as heroku


class PreparedDeploymentAndGoalNoticesRustTest(TestCase):
    def test_heroku_body(self) -> None:
        for actor in ("آزمایش", "", "\ud800"):
            for action, template in (
                ("create", heroku.ENTITY_CREATED_MESSAGE),
                ("update", heroku.ENTITY_UPDATED_MESSAGE),
            ):
                entity = "[release](https://example.test)(v42): change"
                values = (action, entity, actor, "succeeded", ":check: ")
                reference = template.format(
                    entity=entity, actor=actor, status="succeeded", status_emoji=":check: "
                )
                with self.subTest(actor=actor, action=action):
                    if callable(heroku._render_prepared_heroku) and actor != "\ud800":
                        self.assertEqual(heroku._render_prepared_heroku(*values), reference)
                    self.assertEqual(heroku._render_notice(*values), reference)

    def test_beeminder_body_preserves_python_number_formatting(self) -> None:
        for goal in ("آزمایش", "", "\ud800"):
            for hours, pledge in ((-0.0, 0), (1.25, 2**100), (1.35, 1e-8), (-1.25, -2.0)):
                reference = beeminder.MESSAGE_TEMPLATE.format(
                    goal_name=goal, time=hours, limsum="42", pledge=pledge, expression=":relieved:"
                )
                with self.subTest(goal=goal, hours=hours, pledge=pledge):
                    if callable(beeminder._render_prepared_beeminder) and goal != "\ud800":
                        self.assertEqual(
                            beeminder._render_prepared_beeminder(
                                goal, f"{hours:0.1f}", "42", f"{pledge}", ":relieved:"
                            ),
                            reference,
                        )
                    self.assertEqual(
                        beeminder._render_notice(goal, hours, "42", pledge, ":relieved:"), reference
                    )
