#!/usr/bin/env python3
"""Streamable HTTP MCP bridge for Cuerdas (`cuerdas --mcp`).

Exposes Cuerdas's built-in stdio MCP server over local Streamable HTTP
(http://127.0.0.1:8765/mcp by default).

Security defaults:
  - Requires Bearer / X-API-Key authentication on every MCP request. If
    `--token` / `CUERDAS_MCP_TOKEN` is omitted, a random token is generated
    and printed on startup. (Pass `--allow-unauthenticated` only if you
    explicitly want to disable auth on localhost.)
  - Validates `Origin` (rejects cross-site browser requests with 403) and
    `Host` (defends against DNS rebinding). Never emits wildcard CORS.
  - Isolates each `Mcp-Session-Id` with its own `cuerdas --mcp` subprocess
    so concurrent headless clients never interfere with each other's song.
    (When `Cuerdas.app` GUI is open, edits still route live via `live.sock`
    with full Cmd+Z undo support.)

Usage:
    python3 mcp_http_bridge.py
    python3 mcp_http_bridge.py --port 8765 --token mi-token-local
    python3 mcp_http_bridge.py --port 8765 --allowed-origin http://localhost:3000
"""

from __future__ import annotations

import argparse
import hmac
import ipaddress
import json
import os
import secrets
import signal
import socket
import subprocess
import sys
import threading
import uuid
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit


SCRIPT_DIR = Path(__file__).resolve().parent
APP_DIR = SCRIPT_DIR.parent


def find_cuerdas_binary(explicit: str | None = None) -> Path:
    """Locate the compiled Cuerdas executable."""
    override = explicit or os.environ.get("CUERDAS_BIN")
    if override:
        candidates = [Path(override).expanduser()]
    else:
        candidates = [
            APP_DIR / "MacOS" / "cuerdas",
            APP_DIR / "Cuerdas.app" / "Contents" / "MacOS" / "cuerdas",
            APP_DIR / "target" / "release" / "cuerdas",
            APP_DIR / "target" / "debug" / "cuerdas",
            Path("/Applications/Cuerdas.app/Contents/MacOS/cuerdas"),
        ]
    for path in candidates:
        if path.is_file() and os.access(path, os.X_OK):
            return path.resolve()
    searched = "\n  - ".join(str(p) for p in candidates)
    raise FileNotFoundError(
        f"No se encontró un ejecutable válido de Cuerdas.\nRutas buscadas:\n  - {searched}"
    )


def is_notification(msg: Any) -> bool:
    """Return True if a JSON-RPC message does not expect a response."""
    if not isinstance(msg, dict):
        return False
    method = msg.get("method")
    if "id" not in msg:
        return True
    if isinstance(method, str) and method.startswith("notifications/"):
        return True
    return False


def _extract_hostname(host_header: str) -> str:
    try:
        parsed = urlsplit("//" + host_header)
        # Reading port validates both the syntax and the permitted numeric range.
        _ = parsed.port
        if parsed.username is not None or parsed.path or parsed.query or parsed.fragment:
            return ""
        return parsed.hostname or ""
    except ValueError:
        return ""


def _normalize_origin(origin: str) -> str:
    try:
        parsed = urlsplit(origin.strip())
    except ValueError:
        return ""
    if (parsed.scheme not in ("http", "https") or not _extract_hostname(parsed.netloc)
            or parsed.path not in ("", "/") or parsed.query or parsed.fragment):
        return ""
    return f"{parsed.scheme}://{parsed.netloc}".lower()


class StdioMcpProcess:
    """Thread-safe wrapper around a persistent `cuerdas --mcp` child process."""

    def __init__(self, command: list[str]) -> None:
        self._command = command
        self._lock = threading.Lock()
        self._proc: subprocess.Popen[str] | None = None
        self._closed = False

    def _ensure_started(self) -> subprocess.Popen[str]:
        if self._closed:
            raise RuntimeError("La sesión MCP está cerrada.")
        if self._proc is None:
            self._proc = subprocess.Popen(
                self._command,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=sys.stderr,
                text=True,
                encoding="utf-8",
                bufsize=1,
            )
        return self._proc

    def send_notification(self, payload: dict[str, Any]) -> None:
        line = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        with self._lock:
            proc = self._ensure_started()
            assert proc.stdin is not None
            proc.stdin.write(line + "\n")
            proc.stdin.flush()

    def request(self, payload: dict[str, Any]) -> dict[str, Any]:
        line = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        with self._lock:
            proc = self._ensure_started()
            assert proc.stdin is not None and proc.stdout is not None
            proc.stdin.write(line + "\n")
            proc.stdin.flush()
            response = proc.stdout.readline()
            if not response:
                raise RuntimeError("El proceso MCP terminó sin confirmar la operación.")
            return json.loads(response)

    def close(self) -> None:
        with self._lock:
            self._closed = True
            if self._proc is not None:
                with self._proc as proc:
                    proc.terminate()
                    try:
                        proc.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        proc.kill()


class BridgeState:
    """Shared state for the Streamable HTTP server with per-session MCP isolation."""

    def __init__(
        self,
        command: list[str],
        token: str | None,
        *,
        allowed_origins: set[str] | None = None,
        allowed_hosts: set[str] | None = None,
        allow_unauthenticated: bool = False,
        max_sessions: int = 32,
    ) -> None:
        self.command = command
        self.token = token
        self.allow_unauthenticated = allow_unauthenticated
        self.allowed_origins = {o for o in (_normalize_origin(x) for x in (allowed_origins or set())) if o}
        self.allowed_hosts = {h.lower() for h in (allowed_hosts or {"127.0.0.1", "localhost", "::1"})}
        self.max_sessions = max_sessions
        self.sessions: dict[str, StdioMcpProcess] = {}
        self.sessions_lock = threading.Lock()

    def create_session(self) -> tuple[str, StdioMcpProcess]:
        with self.sessions_lock:
            if len(self.sessions) >= self.max_sessions:
                raise RuntimeError("Se alcanzó el límite máximo de sesiones MCP simultáneas.")
            sid = uuid.uuid4().hex
            proc = StdioMcpProcess(self.command)
            self.sessions[sid] = proc
            return sid, proc

    def get_session(self, sid: str) -> StdioMcpProcess | None:
        with self.sessions_lock:
            return self.sessions.get(sid)

    def delete_session(self, sid: str) -> bool:
        with self.sessions_lock:
            proc = self.sessions.pop(sid, None)
        if proc is not None:
            proc.close()
            return True
        return False

    def close_all(self) -> None:
        with self.sessions_lock:
            procs = list(self.sessions.values())
            self.sessions.clear()
        for proc in procs:
            proc.close()

    def check_host(self, headers: Any) -> bool:
        host = headers.get("Host", "")
        return _extract_hostname(host) in self.allowed_hosts

    def check_origin(self, headers: Any) -> tuple[bool, str | None]:
        raw_origin = headers.get("Origin")
        if raw_origin is None:
            return True, None
        norm = _normalize_origin(str(raw_origin))
        if norm and norm in self.allowed_origins:
            return True, norm
        return False, norm or str(raw_origin)

    def check_auth(self, headers: Any) -> bool:
        if not self.token:
            return self.allow_unauthenticated
        auth = headers.get("Authorization", "")
        if auth.lower().startswith("bearer "):
            provided = auth[7:].strip()
            if hmac.compare_digest(provided.encode(), self.token.encode()):
                return True
        api_key = headers.get("X-API-Key", "") or headers.get("x-api-key", "")
        if api_key and hmac.compare_digest(api_key.strip().encode(), self.token.encode()):
            return True
        return False


def make_handler(state: BridgeState) -> type[BaseHTTPRequestHandler]:
    class McpHttpHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt: str, *args: Any) -> None:
            sys.stderr.write(f"[cuerdas-mcp] {self.address_string()} - {fmt % args}\n")

        def _send_json(
            self,
            status: int,
            body: Any,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-cache")
            if status >= 400:
                self.close_connection = True
                self.send_header("Connection", "close")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            self.wfile.write(raw)

        def _send_empty(
            self,
            status: int,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Length", "0")
            self.send_header("Cache-Control", "no-cache")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()

        def _clean_path(self) -> str:
            return self.path.split("?", 1)[0].rstrip("/") or "/"

        def _validate_request_origin(self) -> dict[str, str] | None:
            if not state.check_host(self.headers):
                self._send_json(HTTPStatus.FORBIDDEN, {"error": "Forbidden host"})
                return None
            ok, origin = state.check_origin(self.headers)
            if not ok:
                self._send_json(
                    HTTPStatus.FORBIDDEN,
                    {"error": "Origin not allowed"},
                )
                return None
            if origin:
                return {
                    "Access-Control-Allow-Origin": origin,
                    "Access-Control-Expose-Headers": "Mcp-Session-Id, MCP-Protocol-Version",
                    "Vary": "Origin",
                }
            return {}

        def do_OPTIONS(self) -> None:
            cors = self._validate_request_origin()
            if cors is None:
                return
            headers = {
                "Allow": "POST, DELETE, OPTIONS",
                **cors,
            }
            if cors:
                headers["Access-Control-Allow-Methods"] = "POST, DELETE, OPTIONS"
                headers["Access-Control-Allow-Headers"] = (
                    "Content-Type, Accept, Authorization, X-API-Key, "
                    "Mcp-Session-Id, MCP-Protocol-Version"
                )
            self._send_empty(HTTPStatus.NO_CONTENT, headers)

        def do_GET(self) -> None:
            cors = self._validate_request_origin()
            if cors is None:
                return
            path = self._clean_path()
            if path == "/health":
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "ok": True,
                        "service": "cuerdas-mcp-bridge",
                        "transport": "streamable-http",
                        "auth_required": not state.allow_unauthenticated,
                        "command": state.command,
                    },
                    cors,
                )
                return

            if path in ("/mcp", "/"):
                if not state.check_auth(self.headers):
                    self._send_json(
                        HTTPStatus.UNAUTHORIZED,
                        {"error": "Unauthorized"},
                        {"WWW-Authenticate": 'Bearer realm="cuerdas-mcp"', **cors},
                    )
                    return
                # Per MCP Streamable HTTP spec, 405 indicates this server does not
                # offer a standalone GET SSE stream and handles requests via POST.
                self._send_empty(
                    HTTPStatus.METHOD_NOT_ALLOWED,
                    {"Allow": "POST, DELETE, OPTIONS", **cors},
                )
                return

            self._send_json(HTTPStatus.NOT_FOUND, {"error": "Not found"}, cors)

        def do_DELETE(self) -> None:
            cors = self._validate_request_origin()
            if cors is None:
                return
            path = self._clean_path()
            if path not in ("/mcp", "/"):
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "Not found"}, cors)
                return
            if not state.check_auth(self.headers):
                self._send_json(
                    HTTPStatus.UNAUTHORIZED,
                    {"error": "Unauthorized"},
                    {"WWW-Authenticate": 'Bearer realm="cuerdas-mcp"', **cors},
                )
                return
            sid = self.headers.get("Mcp-Session-Id")
            if not sid:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "Mcp-Session-Id required"}, cors)
            elif not state.delete_session(sid):
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "Session not found"}, cors)
            else:
                self._send_empty(HTTPStatus.NO_CONTENT, cors)

        def _read_request_body(self) -> bytes | None:
            max_bytes = 32 * 1024 * 1024
            te = self.headers.get("Transfer-Encoding", "").lower()
            if te and (te != "chunked" or "Content-Length" in self.headers):
                return None
            if te:
                chunks: list[bytes] = []
                total = 0
                while True:
                    size_line = self.rfile.readline(8192)
                    if not size_line.endswith(b"\r\n"):
                        return None
                    size_str = size_line.split(b";", 1)[0].strip()
                    if not size_str or any(c not in b"0123456789abcdefABCDEF" for c in size_str):
                        return None
                    chunk_size = int(size_str, 16)
                    if chunk_size == 0:
                        # Consume trailing CRLF / trailers
                        while True:
                            trailer = self.rfile.readline(8192)
                            if not trailer.endswith(b"\r\n"):
                                return None
                            if trailer == b"\r\n":
                                break
                        break
                    total += chunk_size
                    if total > max_bytes:
                        return None
                    data = self.rfile.read(chunk_size)
                    if len(data) != chunk_size:
                        return None
                    chunks.append(data)
                    if self.rfile.read(2) != b"\r\n":
                        return None
                return b"".join(chunks)

            try:
                content_length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                return None
            if content_length <= 0 or content_length > max_bytes:
                return None
            body = self.rfile.read(content_length)
            return body if len(body) == content_length else None

        def do_POST(self) -> None:
            cors = self._validate_request_origin()
            if cors is None:
                return
            path = self._clean_path()
            if path not in ("/mcp", "/"):
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "Not found"}, cors)
                return

            if not state.check_auth(self.headers):
                self._send_json(
                    HTTPStatus.UNAUTHORIZED,
                    {"error": "Unauthorized"},
                    {"WWW-Authenticate": 'Bearer realm="cuerdas-mcp"', **cors},
                )
                return

            raw_body = self._read_request_body()
            if raw_body is None or not raw_body:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "Invalid request body"}, cors)
                return
            try:
                parsed = json.loads(raw_body.decode("utf-8"))
            except Exception as exc:
                self._send_json(
                    HTTPStatus.BAD_REQUEST,
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32700, "message": f"Parse error: {exc}"},
                    },
                    cors,
                )
                return

            is_batch = isinstance(parsed, list)
            messages = parsed if is_batch else [parsed]
            if not messages or not all(isinstance(m, dict) for m in messages):
                self._send_json(
                    HTTPStatus.BAD_REQUEST,
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32600, "message": "Invalid JSON-RPC request"},
                    },
                    cors,
                )
                return

            session_id = self.headers.get("Mcp-Session-Id")
            has_init = any(m.get("method") == "initialize" for m in messages)
            if has_init and (session_id or len(messages) != 1 or messages[0].get("id") is None):
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "Initialize must start a new session on its own"}, cors)
                return
            if not session_id and not has_init:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "Initialize first and send Mcp-Session-Id"}, cors)
                return
            proc: StdioMcpProcess | None = None
            if session_id:
                proc = state.get_session(session_id)
                if proc is None:
                    self._send_json(
                        HTTPStatus.NOT_FOUND,
                        {
                            "jsonrpc": "2.0",
                            "id": messages[0].get("id") if len(messages) == 1 else None,
                            "error": {"code": -32001, "message": "Session not found"},
                        },
                        cors,
                    )
                    return
            else:
                try:
                    session_id, proc = state.create_session()
                except RuntimeError as exc:
                    self._send_json(
                        HTTPStatus.SERVICE_UNAVAILABLE,
                        {
                            "jsonrpc": "2.0",
                            "id": messages[0].get("id") if len(messages) == 1 else None,
                            "error": {"code": -32002, "message": str(exc)},
                        },
                        cors,
                    )
                    return

            extra_headers = {"Mcp-Session-Id": session_id, **cors}
            proto_ver = self.headers.get("MCP-Protocol-Version")
            if proto_ver:
                extra_headers["MCP-Protocol-Version"] = proto_ver

            responses: list[dict[str, Any]] = []
            try:
                for msg in messages:
                    if is_notification(msg):
                        proc.send_notification(msg)
                    else:
                        resp = proc.request(msg)
                        responses.append(resp)
            except Exception as exc:
                state.delete_session(session_id)
                self._send_json(
                    HTTPStatus.INTERNAL_SERVER_ERROR,
                    {
                        "jsonrpc": "2.0",
                        "id": messages[0].get("id") if len(messages) == 1 else None,
                        "error": {"code": -32603, "message": f"Sesión cerrada. Comprueba la partitura antes de repetir la operación. {exc}"},
                    },
                    cors,
                )
                return

            if not responses:
                self._send_empty(HTTPStatus.ACCEPTED, extra_headers)
                return

            if is_batch:
                self._send_json(HTTPStatus.OK, responses, extra_headers)
            else:
                self._send_json(HTTPStatus.OK, responses[0], extra_headers)

    return McpHttpHandler


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Puente Streamable HTTP para el servidor MCP local de Cuerdas."
    )
    parser.add_argument(
        "--host",
        default=os.environ.get("CUERDAS_MCP_HOST", "127.0.0.1"),
        help="Interfaz de escucha (por defecto 127.0.0.1).",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=int(os.environ.get("CUERDAS_MCP_PORT", "8765")),
        help="Puerto HTTP local (por defecto 8765).",
    )
    parser.add_argument(
        "--bin",
        dest="binary",
        default=None,
        help="Ruta opcional al ejecutable `cuerdas`.",
    )
    parser.add_argument(
        "--token",
        default=os.environ.get("CUERDAS_MCP_TOKEN", ""),
        help="Token Bearer / X-API-Key. Si se omite, se genera uno aleatorio al iniciar.",
    )
    parser.add_argument(
        "--allow-unauthenticated",
        action="store_true",
        help="Desactiva la autenticación (solo para pruebas locales aisladas).",
    )
    parser.add_argument(
        "--allowed-origin",
        action="append",
        default=[],
        help="Origen web permitido (repetible). También acepta CUERDAS_MCP_ALLOWED_ORIGINS separado por comas.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    try:
        bind_ip = ipaddress.ip_address(args.host)
    except ValueError:
        bind_ip = None
    if args.allow_unauthenticated:
        if args.host.lower() != "localhost" and not (bind_ip and bind_ip.is_loopback):
            sys.stderr.write("El modo sin autenticación requiere una dirección de loopback.\n")
            return 2
        if args.token.strip():
            sys.stderr.write("Elige autenticación con token o modo local sin autenticación.\n")
            return 2
    try:
        binary = find_cuerdas_binary(args.binary)
    except FileNotFoundError as exc:
        sys.stderr.write(f"Error: {exc}\n")
        return 1

    command = [str(binary), "--mcp"]
    token: str | None = args.token.strip() or None
    generated = False
    if not token and not args.allow_unauthenticated:
        token = secrets.token_urlsafe(32)
        generated = True

    allowed_origins: set[str] = set()
    env_origins = os.environ.get("CUERDAS_MCP_ALLOWED_ORIGINS", "")
    for item in env_origins.split(","):
        if item.strip():
            allowed_origins.add(item.strip())
    for item in args.allowed_origin:
        if item.strip():
            allowed_origins.add(item.strip())

    allowed_hosts = {"127.0.0.1", "localhost", "::1", args.host.lower()}
    state = BridgeState(
        command,
        token,
        allowed_origins=allowed_origins,
        allowed_hosts=allowed_hosts,
        allow_unauthenticated=args.allow_unauthenticated,
    )

    if bind_ip and bind_ip.version == 6:
        class Ipv6Server(ThreadingHTTPServer):
            address_family = socket.AF_INET6
        server_type = Ipv6Server
    else:
        server_type = ThreadingHTTPServer
    server = server_type((args.host, args.port), make_handler(state))
    state.allowed_origins.update(f"http://{host}:{server.server_port}" for host in ("127.0.0.1", "localhost", "[::1]"))
    server.daemon_threads = True

    def _shutdown(signum: int, _frame: Any) -> None:
        sys.stderr.write("\n[cuerdas-mcp] Deteniendo servidor...\n")
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGINT, _shutdown)
    signal.signal(signal.SIGTERM, _shutdown)

    url_host = f"[{args.host}]" if bind_ip and bind_ip.version == 6 else args.host
    base_url = f"http://{url_host}:{server.server_port}"
    print("Cuerdas MCP (Streamable HTTP) listo:")
    print(f"  URL          : {base_url}/mcp")
    print(f"  Salud        : {base_url}/health")
    print(f"  Ejecutable   : {' '.join(command)}")
    if args.allow_unauthenticated:
        print("  Auth         : DESACTIVADA (--allow-unauthenticated)")
    elif generated:
        print(f"  Token (auto) : {token}")
    else:
        print("  Auth         : activa (Bearer / X-API-Key)")
    print(f"  Orígenes OK  : {', '.join(sorted(state.allowed_origins))}")
    print("  Sesiones     : aisladas por Mcp-Session-Id")
    print("  Pulsa Ctrl+C para detenerlo.")
    sys.stdout.flush()

    try:
        server.serve_forever()
    finally:
        server.server_close()
        state.close_all()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
