"""A stand-in for the kinds of AI provider, for the UI tests and the
tutorial screenshots. It runs on this computer and answers from a script, so
no test needs an account, a key or a network.

    fake = FakeModel()
    fake.script = [{"text": "Hello."}, {"text": "Fixing it.", "tools": [("edit_file", {...})]}]
    fake.url          # http://127.0.0.1:<port>
    fake.requests     # what the server sent: [(path, headers, body)]
"""
import json, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODELS = ["example-large", "example-small", "example-coder"]


class FakeModel:
    def __init__(self):
        fake = self
        self.script, self.requests, self.delay = [], [], 0.0
        self.decision = ("exact", 0.9)

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def reply(self, code, body, kind="application/json"):
                data = body if isinstance(body, bytes) else json.dumps(body).encode()
                self.send_response(code)
                self.send_header("content-type", kind)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                fake.requests.append((self.path, dict(self.headers), None))
                if self.path == "/api/tags":
                    self.reply(200, {"models": [{"name": m} for m in MODELS]})
                elif self.path.startswith("/v1/models"):
                    self.reply(200, {"data": [{"id": m} for m in MODELS], "models": [{"name": m} for m in MODELS], "has_more": False})
                else:
                    self.reply(404, {"error": "not found"})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                fake.requests.append((self.path, dict(self.headers), body))
                if self.path == "/v1/systemone":     # Jev: always the same option, as sure as told
                    options = list(body["questions"]["backend"]["criteria"])
                    pick = fake.decision[0] if fake.decision[0] in options else options[0]
                    return self.reply(200, {"model": body["model"], "answers": {"backend": {"type": "choice", "choice": pick, "confidence": fake.decision[1],
                                            "probabilities": {o: fake.decision[1] if o == pick else 0.0 for o in options}}}})
                step = fake.script.pop(0) if fake.script else {"text": "Nothing else to say."}
                if "status" in step:
                    return self.reply(step["status"], {"error": step["error"]})
                self.send_response(200)
                self.end_headers()
                try:
                    for line in fake.lines(self.path, step):
                        self.wfile.write(line.encode() + b"\n")
                        self.wfile.flush()
                        time.sleep(fake.delay)
                except OSError:
                    fake.hung_up = True      # the user pressed Stop

        self.hung_up = False
        self.http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.http.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.http.server_port}"
        threading.Thread(target=self.http.serve_forever, daemon=True).start()

    def lines(self, path, step):
        words = [w + " " for w in step.get("text", "").split(" ")] if step.get("text") else []
        tools = step.get("tools", [])
        sse = lambda v: "data: " + json.dumps(v) + "\n"
        if path == "/api/chat":
            for w in words:
                yield json.dumps({"message": {"role": "assistant", "content": w}, "done": False})
            if tools:
                yield json.dumps({"message": {"content": "", "tool_calls": [{"function": {"name": n, "arguments": a}} for n, a in tools]}, "done": False})
            yield json.dumps({"message": {"content": ""}, "done": True, "done_reason": "stop"})
        elif path == "/v1/chat/completions":
            for w in words:
                yield sse({"choices": [{"delta": {"content": w}}]})
            for i, (n, a) in enumerate(tools):
                yield sse({"choices": [{"delta": {"tool_calls": [{"index": i, "id": f"c{i}", "function": {"name": n, "arguments": json.dumps(a)}}]}}]})
            yield sse({"choices": [{"delta": {}, "finish_reason": "tool_calls" if tools else "stop"}]})
            yield "data: [DONE]\n"
        elif path == "/v1/messages":
            yield sse({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
            for w in words:
                yield sse({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": w}})
            for i, (n, a) in enumerate(tools, 1):
                yield sse({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": f"toolu_{i}", "name": n, "input": {}}})
                yield sse({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json.dumps(a)}})
            yield sse({"type": "message_delta", "delta": {"stop_reason": "tool_use" if tools else "end_turn"}})
            yield sse({"type": "message_stop"})

    def close(self):
        self.http.shutdown()
        self.http.server_close()
