import copy
import unittest
from contextlib import nullcontext
from email.message import Message
from importlib.util import find_spec
from unittest.mock import Mock

from types import SimpleNamespace


@unittest.skipUnless(find_spec("getalmnc"), "almnc not installed")
class NativeRouting(unittest.TestCase):
    def test_only_model_routes_receive_the_local_startup_header(self):
        from startup.native_https import NativeRequest
        for path, local in [("/v1/messages?beta=true",True),("/v1/messages/count_tokens",True),("/other",False)]:
            with self.subTest(path=path):
                server = SimpleNamespace(almux=object(),proxy=object(),startup_token="session-token")
                headers = Message()
                headers["X-Almux-Startup"] = "old"
                headers["X-Almux-Key"] = "private"
                headers["anthropic-version"] = "client-version"
                handler = SimpleNamespace(command="POST", path=path, server=server, headers=headers,
                    _body=lambda: b"request", _pipe=Mock(), _drop=Mock())
                def send(body, identity):
                    self.assertEqual(body,b"request")
                    self.assertFalse(identity)
                    self.assertIs(handler.server.proxy, server.almux if local else server.proxy)
                    self.assertEqual(headers["X-Almux-Startup"],"session-token" if local else None)
                    self.assertIsNone(headers["X-Almux-Key"])
                    self.assertEqual(headers["anthropic-version"],"client-version")
                    return nullcontext("response")
                handler._send=send
                NativeRequest.forward(handler)
                handler._pipe.assert_called_once_with("response",tee=False)
                handler._drop.assert_called_once()
                self.assertIs(handler.server,server)