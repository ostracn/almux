"""Launch one native Claude client using almnc's existing session-scoped HTTPS transport."""
import copy
import http.client
import os
import subprocess
import sys
import threading
from types import SimpleNamespace

from getalmnc import config, launcher, proxy, tls


class NativeRequest(proxy.Tunneled):
    def forward(self):
        for key in list(self.headers):
            if key.lower().startswith("x-almux-"):
                del self.headers[key]
        local = self.command == "POST" and self.path.partition("?")[0] in proxy.ROUTES
        original = self.server
        try:
            body = self._body()
            if local:
                self.server = copy.copy(original)
                self.server.proxy = original.almux
                self.headers["x-almux-startup"] = original.startup_token
            elif self.headers.get("upgrade"):
                return self._upgrade(body)
            with self._send(body, identity=False) as response:
                self._pipe(response, tee=False)
        finally:
            self._drop()
            self.server = original

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_HEAD = do_OPTIONS = forward


class ConnectOnly(proxy.Handler):
    def reject(self):
        self.close_connection = True
        self._reply(405, {"error":"CONNECT required"})

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_HEAD = do_OPTIONS = reject


def main():
    port = int(os.environ.pop("ALMUX_NATIVE_PORT"))
    token = os.environ.pop("ALMUX_NATIVE_TOKEN")
    cfg = config.load()
    cfg["upstream"] = "https://api.anthropic.com"
    outer = proxy.Proxy(cfg)
    # Handler._connect creates this class for authenticated TLS requests in this helper process.
    proxy.Tunneled = NativeRequest
    outer.tls = tls.Session("api.anthropic.com",extra_ca=os.environ.get("NODE_EXTRA_CA_CERTS"))
    try:
        with proxy.Server(("127.0.0.1",0),ConnectOnly) as server:
            server.proxy = outer
            server.startup_token = token
            server.almux = SimpleNamespace(base="",netloc=f"127.0.0.1:{port}",
                connect=lambda: http.client.HTTPConnection("127.0.0.1",port,timeout=960))
            threading.Thread(target=server.serve_forever,daemon=True).start()
            try:
                env = launcher.https_env(outer.tls,server.server_port,cfg={"code_mode":os.environ.pop("ALMUX_NATIVE_CODE_MODE")=="1"})
                env.pop("ALMNC_PROXY",None)
                return subprocess.call([env.get("ALMUX_CLAUDE") or launcher.find_claude() or "claude", *sys.argv[1:]],env=env)
            finally:
                server.shutdown()
    finally:
        outer.tls.close()


if __name__ == "__main__":
    sys.exit(main())
