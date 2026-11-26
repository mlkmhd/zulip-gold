import re
from unittest import TestCase
from unittest.mock import patch

from zerver.lib import topic_link_util as app


class TopicLinkRecognitionRustTest(TestCase):
    def test_complete_breaker_set_and_single_dollar(self) -> None:
        for word in ("", "$", "#", "plain", "ش\ud800", "\n"):
            self.assertFalse(app.will_produce_broken_stream_topic_link(word))
        for breaker in ("`", ">", "*", "&", "[", "]", "$$"):
            self.assertTrue(app.will_produce_broken_stream_topic_link("🙂" + breaker + "ش"))

    def test_custom_regex_keeps_original_matching(self) -> None:
        with patch.object(app, "invalid_stream_topic_regex", re.compile(r"only$")):
            self.assertTrue(app.will_produce_broken_stream_topic_link("only"))
            self.assertFalse(app.will_produce_broken_stream_topic_link("x>y"))
