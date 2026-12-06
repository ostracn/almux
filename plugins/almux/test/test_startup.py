import copy
import unittest
from contextlib import nullcontext
from email.message import Message
from importlib.util import find_spec
from unittest.mock import Mock

from startup.layers import AGENT_MARK, DEFER_MARK, ToolsLayer, _collapse_names, AgentsLayer, ForceAgentsLayer, parse_listing
from types import SimpleNamespace


class StartupListings(unittest.TestCase):
    def setUp(self):
        self.listing = AGENT_MARK + "\n- reviewer: " + "Review a change for correctness. " * 16
        self.context = SimpleNamespace(cfg={"startup":{"agent_chars":15},"skills":{"max_full":2}},
                                       stats={}, state=None, thread="main")

    def test_ordinary_user_and_assistant_text_survive(self):
        for role in ("user", "assistant"):
            with self.subTest(role=role):
                body = {"messages":[{"role":role,"content":[{"type":"text","text":"Explain this listing:\n"+self.listing}]}]}
                original = copy.deepcopy(body)
                AgentsLayer().transform(body, self.context)
                self.assertEqual(body,original)
                self.assertEqual(ForceAgentsLayer._allowed(body,{},{}),[])

    def test_shortening_preserves_reminder_boundary(self):
        text = "<system-reminder>\n"+self.listing.rstrip()+"\n</system-reminder>"
        end = parse_listing(text,AGENT_MARK)[1]
        self.assertEqual(text[end:],"\n</system-reminder>")
        block = {"type":"text","text":text}
        body = {"messages":[{"role":"user","content":[block,{"type":"text","text":"hello"}]}]}
        AgentsLayer().transform(body,self.context)
        self.assertNotEqual(block["text"], text)
        self.assertTrue(block["text"].endswith("\n</system-reminder>"))
        self.assertEqual(ForceAgentsLayer._allowed(body,{},{}),["reviewer"])

    def test_deferred_tool_updates_keep_user_text_and_close_the_reminder(self):
        listing = DEFER_MARK + ":\n" + "\n".join(f"mcp__demo__tool{i}" for i in range(8))
        user = {"type":"text","text":"Discuss this example:\n"+listing}
        reminder = {"type":"text","text":"<system-reminder>\n"+listing+"\n</system-reminder>"}
        messages = [{"role":"user","content":[user,reminder]}]
        _collapse_names(messages)
        ToolsLayer._announce(messages,[0],["Artifact"])
        self.assertEqual(user["text"],"Discuss this example:\n"+listing)
        self.assertIn("mcp__demo__* (8 tools",reminder["text"])
        self.assertTrue(reminder["text"].endswith("Artifact\n</system-reminder>"))


@unittest.skipUnless(find_spec("getalmnc"), "requires the optional almnc HTTPS integration")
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
