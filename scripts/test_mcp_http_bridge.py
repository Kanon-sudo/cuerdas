import http.client
import json
import os
import runpy
import shutil
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

import mcp_http_bridge as bridge


class BridgeTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.temp_dir = Path(directory.name)
        binary = bridge.find_cuerdas_binary()
        # Route MCP calls to an isolated headless score even if the editor is open.
        env = patch.dict(os.environ, CUERDAS_SOCKET=str(self.temp_dir / "unused.sock"))
        env.start()
        self.addCleanup(env.stop)
        self.origin = "http://localhost:3000"
        self.token = "local-test"
        self.state = bridge.BridgeState([str(binary), "--mcp"], self.token, allowed_origins={self.origin})
        self.addCleanup(self.state.close_all)
        server = bridge.ThreadingHTTPServer(("127.0.0.1", 0), bridge.make_handler(self.state))
        self.addCleanup(server.server_close)
        self.port = server.server_port
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)

    def send(self, method, body=None, session=None):
        headers = {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json", "Origin": self.origin}
        if session:
            headers["Mcp-Session-Id"] = session
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request(method, "/mcp", body=json.dumps(body) if body is not None else None, headers=headers)
            response = conn.getresponse()
            raw = response.read()
            return response.status, response.headers, json.loads(raw) if raw else None
        finally:
            conn.close()

    def initialize(self):
        status, headers, result = self.send("POST", {"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}})
        self.assertEqual(status, 200)
        self.assertEqual(result["result"]["serverInfo"]["name"], "cuerdas")
        self.assertIn("Mcp-Session-Id", headers["Access-Control-Expose-Headers"])
        return headers["Mcp-Session-Id"]

    def test_two_clients_keep_their_scores(self):
        a = self.initialize()
        b = self.initialize()
        self.assertNotEqual(a, b)
        for session, title in [(a, "Guitarra"), (b, "Mandolina")]:
            status, _, response = self.send("POST", {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "new_song", "arguments": {"title": title}}}, session)
            self.assertEqual(status, 200)
            self.assertFalse(response["result"]["isError"])
        query = {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "get_song_overview"}}
        self.assertEqual(self.send("POST", query)[0], 400)
        self.assertEqual(len(self.state.sessions), 2)
        for session, title in [(a, "Guitarra"), (b, "Mandolina")]:
            status, _, response = self.send("POST", query, session)
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(response["result"]["content"][0]["text"])["title"], title)
        self.assertEqual(self.send("DELETE", session=a)[0], 204)
        self.assertEqual(self.send("POST", query, a)[0], 404)
        self.assertEqual(self.send("POST", query, b)[0], 200)

    def test_worker_exit_does_not_replay_request(self):
        marker = self.temp_dir / "calls"
        worker = (
            "import sys\n"
            "sys.stdin.readline()\n"
            "with open(sys.argv[1], 'a') as calls:\n"
            "    print('called', file=calls)\n"
        )
        self.state.command = [sys.executable, "-c", worker, str(marker)]
        status, _, _ = self.send("POST", {"jsonrpc": "2.0", "id": 1, "method": "initialize"})
        self.assertEqual(status, 500)
        self.assertEqual(marker.read_text().splitlines(), ["called"])
        self.assertFalse(self.state.sessions)

    def test_relocated_bundle_uses_its_own_binary(self):
        contents = self.temp_dir / "Otra carpeta" / "Cuerdas.app" / "Contents"
        resources = contents / "Resources"
        resources.mkdir(parents=True)
        binary = contents / "MacOS" / "cuerdas"
        binary.parent.mkdir()
        binary.touch(mode=0o755)
        script = shutil.copy(bridge.__file__, resources)
        with patch.dict(os.environ, CUERDAS_BIN=""):
            lookup = runpy.run_path(script)["find_cuerdas_binary"]
            self.assertEqual(lookup(), binary.resolve())
            with self.assertRaises(FileNotFoundError):
                lookup(str(self.temp_dir / "missing"))
