import io
import os
import sys
import unittest
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'scripts'))
sys.path.insert(0, os.path.join(os.getcwd(), 'scripts'))
import categoriser_bench as cb


class StrictJsonOverflow(unittest.TestCase):
    def test_overflowing_number_rejected(self):
        with self.assertRaises(ValueError):
            cb.strict_json('{"x": 1e400}')

    def test_overflowing_usage_does_not_abort_run(self):
        answer = {axis: labels[0] for axis, labels in cb.AXES.items()}
        content = cb.json.dumps(answer)

        def fake_call(endpoint, request, timeout):
            usage = cb.strict_json('{"prompt_tokens": 1e400}')
            return content, usage

        endpoint = cb.validate_endpoint('http://127.0.0.1:9/v1')
        records = [{'record_id': 'r1', 'packet': {'name': 'x'}, 'human_labels': []}]
        details = io.StringIO()
        with mock.patch.object(cb, 'call_endpoint', side_effect=fake_call):
            summary, rows = cb.run(records, endpoint, 'm', 'classify', 1.0, 0.0, details=details)
        self.assertEqual(len(rows), 1)


if __name__ == '__main__':
    unittest.main()
