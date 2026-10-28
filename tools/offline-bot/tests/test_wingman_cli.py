"""The Wingman CLI finds the dashboard and condenses observation fields."""
import json
import unittest

from bsgo_offline.wingman import _value, dashboard_url
from test_trace import scratch_directory


class WingmanCliTests(unittest.TestCase):
    def test_url_comes_from_the_launcher_record_else_the_default_port(self):
        with scratch_directory() as directory:
            listener = directory / "listener.json"
            self.assertEqual(dashboard_url(listener=listener), "http://127.0.0.1:8765")
            listener.write_text(json.dumps({"url": "http://127.0.0.1:8770/"}), encoding="utf-8")
            self.assertEqual(dashboard_url(listener=listener), "http://127.0.0.1:8770")
            self.assertEqual(dashboard_url(9000, listener=listener), "http://127.0.0.1:9000")

    def test_fields_show_the_value_or_why_it_is_invalid(self):
        self.assertEqual(_value({"value": 2363, "valid": True, "reason": None}), 2363)
        self.assertEqual(_value({"value": None, "valid": False, "reason": "asteroid_title_not_verified"}),
                         {"invalid": "asteroid_title_not_verified"})


if __name__ == "__main__":
    unittest.main()
