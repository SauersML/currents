"""Answers Claude Code like its API: the first time in a session with the command in C:\\hunt\\do.txt for its shell, then with a word."""
import http.server, json, sys
LOG = r"C:\hunt\asked.jsonl"
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_HEAD(self): self.send_response(200); self.send_header("Content-Length", "0"); self.end_headers()
    do_GET = do_HEAD
    def do_POST(self):
        q = json.loads(self.rfile.read(int(self.headers["Content-Length"])) or b"{}")
        with open(LOG, "a", encoding="utf-8") as f: f.write(json.dumps({"path": self.path, "model": q.get("model"), "messages": q.get("messages"), "tools": [t.get("name") for t in q.get("tools") or []]}) + "\n")
        if "count_tokens" in self.path: return self.whole({"input_tokens": 10})
        last = json.dumps((q.get("messages") or [{}])[-1]); names = [t.get("name") for t in q.get("tools") or []]
        try: want = json.load(open(r"C:\hunt\do.txt", encoding="utf-8"))
        except OSError: want = None
        if want and want["tool"] in names and "tool_result" not in last: block = {"type": "tool_use", "id": "toolu_01", "name": want["tool"], "input": want["input"]}
        else: block = {"type": "text", "text": "fine"}
        msg = {"id": "msg_01", "type": "message", "role": "assistant", "model": q.get("model"), "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 1}}
        stop = "tool_use" if block["type"] == "tool_use" else "end_turn"
        if not q.get("stream"): return self.whole(dict(msg, content=[block], stop_reason=stop))
        d = {"type": "input_json_delta", "partial_json": json.dumps(block["input"])} if stop == "tool_use" else {"type": "text_delta", "text": block["text"]}
        ev = [("message_start", {"message": msg}), ("content_block_start", {"index": 0, "content_block": dict(block, **({"input": {}} if stop == "tool_use" else {"text": ""}))}), ("content_block_delta", {"index": 0, "delta": d}),
              ("content_block_stop", {"index": 0}), ("message_delta", {"delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 5}}), ("message_stop", {})]
        self.whole("".join("event: %s\ndata: %s\n\n" % (n, json.dumps(dict(v, type=n))) for n, v in ev).encode(), "text/event-stream")
    def whole(self, v, kind="application/json"):
        b = v if isinstance(v, bytes) else json.dumps(v).encode()
        self.send_response(200); self.send_header("Content-Type", kind); self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
http.server.ThreadingHTTPServer(("127.0.0.1", 8899), H).serve_forever()
