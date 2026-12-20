import io
import os
import sys
import types
import unittest
import http.client

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'python'))
sys.path.insert(0, os.path.join(os.getcwd(), 'python'))

from loomward.server import Handler


class FakeApp:
    def post(self, path, body):
        # An existing endpoint whose input processing hits a missing key
        return body['volumes']


class KeyErrorStatusTest(unittest.TestCase):
    def test_missing_key_on_valid_endpoint_is_not_404(self):
        token = 'tok'
        payload = b'{}'
        server = types.SimpleNamespace(origin='http://127.0.0.1:8000', server_port=8000, token=token, app=FakeApp())
        raw_headers = ('Host: 127.0.0.1:8000\r\nX-Loomward-Token: %s\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n' % (token, len(payload))).encode()
        h = Handler.__new__(Handler)
        h.server = server
        h.headers = http.client.parse_headers(io.BytesIO(raw_headers))
        h.rfile = io.BytesIO(payload)
        h.wfile = io.BytesIO()
        h.command = 'POST'
        h.path = '/api/plan'
        h.request_version = 'HTTP/1.1'
        h.requestline = 'POST /api/plan HTTP/1.1'
        h.client_address = ('127.0.0.1', 1)
        h.close_connection = True
        h.do_POST()
        status_line = h.wfile.getvalue().split(b'\r\n', 1)[0]
        self.assertNotIn(b' 404 ', status_line + b' ')
        self.assertIn(b' 400', status_line)


if __name__ == '__main__':
    unittest.main()
