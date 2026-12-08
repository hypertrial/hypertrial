"""Local HTTP fake of the Notion page-markdown endpoints that claims_notion uses."""

import argparse
import contextlib
import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

import pytest

from mentat import claims_notion

VERSION = "2026-03-11"
_ROUTE = re.compile(r"/v1/pages/([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})/markdown")


class FakeNotion:
    def __init__(self, pages: dict[str, str] | None = None):
        self.pages = dict(pages or {})
        self.requests: list[dict] = []
        self.next_reply: tuple[int, bytes, list[tuple[str, str]]] | None = None
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self.api = f"http://127.0.0.1:{self._server.server_port}/v1"
        threading.Thread(target=self._server.serve_forever, daemon=True).start()

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()

    def reply_next(self, status: int, body: bytes = b"", headers=()) -> None:
        """Answer the next request with a scripted reply instead of the endpoint."""
        self.next_reply = (status, body, list(headers))

    def _handler(self):
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, status, body: bytes, headers=()):
                self.send_response(status)
                for name, value in headers:
                    self.send_header(name, value)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                # The client stops reading an oversized reply early.
                with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                    self.wfile.write(body)

            def _json(self, status, payload):
                self._send(status, json.dumps(payload).encode())

            def _handle(self):
                length = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(length)) if length else None
                fake.requests.append(
                    {
                        "method": self.command,
                        "path": self.path,
                        "authorization": self.headers.get("Authorization"),
                        "notionVersion": self.headers.get("Notion-Version"),
                        "body": body,
                    }
                )
                if fake.next_reply is not None:
                    status, reply, headers = fake.next_reply
                    fake.next_reply = None
                    return self._send(status, reply, headers)
                if self.headers.get("Notion-Version") != VERSION:
                    return self._json(400, {"object": "error", "code": "validation_error"})
                match = _ROUTE.fullmatch(urlsplit(self.path).path)
                if match is None or match[1] not in fake.pages:
                    return self._json(404, {"object": "error", "code": "object_not_found"})
                page = match[1]
                markdown = fake.pages[page]
                if self.command == "PATCH":
                    for edit in body["update_content"]["content_updates"]:
                        if markdown.count(edit["old_str"]) != 1:
                            return self._json(400, {"object": "error", "code": "validation_error"})
                        markdown = markdown.replace(edit["old_str"], edit["new_str"], 1)
                    fake.pages[page] = markdown
                elif self.command != "GET":
                    return self._json(405, {"object": "error", "code": "method_not_allowed"})
                return self._json(
                    200,
                    {
                        "object": "page_markdown",
                        "id": page,
                        "markdown": markdown,
                        "truncated": False,
                    },
                )

            do_GET = do_PATCH = _handle

        return Handler


@pytest.fixture
def fake_notion(monkeypatch):
    fake = FakeNotion()
    monkeypatch.setattr(claims_notion, "API", fake.api)
    yield fake
    fake.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Run the fake Notion API on 127.0.0.1.")
    parser.add_argument("--seed", required=True, help="JSON object of page UUID to markdown")
    args = parser.parse_args()
    with open(args.seed, encoding="utf-8") as seed:
        server = FakeNotion(json.load(seed))
    print(server._server.server_port, flush=True)
    threading.Event().wait()
