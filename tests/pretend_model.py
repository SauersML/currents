#!/usr/bin/env python3
"""A pretend model for tests against real agent programs: one server that speaks the four ways they ask a model (Anthropic's
Messages, OpenAI's Responses and chat completions, Google's generateContent), with or without streaming. No key, no account.

To a user's text, a letter or a notice with a line `CALL TOOL {JSON}` it calls that tool of Currents once; to anything else it
says ok. Where Codex says that the call still runs, it calls `wait` until that is through, as a model does. Every request is kept:
Model.asked, a list of {"api", "text": all words the program sent, "tools": names}.

  python3 tests/pretend_model.py PORT LOGFILE     by itself: each request as a JSON line in LOGFILE
"""
import json
import re
import sys
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CALL = re.compile(r"(?:^|\n)(?:> )?CALL (\w+) (\{.*\})")
# What Codex says of a call that isn't through. In `turns` the call's ID stands before it.
RUNS = re.compile(r"(?:call_\w+\n)?Script running with cell ID (\S+)")


def words(x):
    """All text in X, however deep."""
    if isinstance(x, str):
        return x
    if isinstance(x, list):
        return "\n".join(filter(None, map(words, x)))
    if isinstance(x, dict):
        return "\n".join(filter(None, (words(v) for k, v in x.items() if k not in ("type", "role", "id", "name", "signature"))))
    return ""


def offered(q):
    """The tools as the request has them; Codex puts them among the turns."""
    items = q["input"] if isinstance(q.get("input"), list) else []
    return (q.get("tools") or []) + [t for i in items if isinstance(i, dict) and i.get("type") == "additional_tools" for t in i.get("tools") or []]


def tool_names(q):
    """Every tool the request offers: [(name to call it by, its schema)]."""
    out = []
    for t in offered(q):
        for f in (t.get("functionDeclarations") or t.get("function_declarations") or []) + (t.get("tools") or []) or [t.get("function") or t]:
            if isinstance(f, dict) and f.get("name"):
                out.append((f["name"], f.get("parameters") or f.get("parametersJsonSchema") or f.get("input_schema") or {}))
    return out


def tool_places(q):
    """The tools of Codex as [(the namespace it stands in or None, its name)]."""
    return [(None, t.get("name")) for t in offered(q) if t.get("type") != "namespace"] + [
        (t.get("name"), u.get("name")) for t in offered(q) if t.get("type") == "namespace" for u in t.get("tools") or []]


def turns(q):
    """The conversation as [(who, text)], who: user, tool (a tool's answer), or model."""
    out = []
    for m in q.get("messages") or q.get("contents") or (q["input"] if isinstance(q.get("input"), list) else []):
        role, parts = m.get("role"), m.get("content") if "content" in m else m.get("parts")
        if role == "model" and any("functionResponse" in p for p in parts if isinstance(p, dict)):  # so says Antigravity
            out.append(("tool", words(parts)))
        elif role in ("assistant", "model"):
            out.append(("model", words(parts)))
        elif role == "tool" or str(m.get("type", "")).endswith("call_output"):
            out.append(("tool", words(m)))
        elif role in ("user", "system", "developer"):
            for p in parts if isinstance(parts, list) else [parts]:
                answer = isinstance(p, dict) and (p.get("type") == "tool_result" or "functionResponse" in p)
                out.append(("tool" if answer else "user", words(p)))
    return out


def outputs(q):
    """What the tools gave back, in the way Codex asks: [(text, whether the tool `wait` gave it)]."""
    items = [i for i in q["input"] if isinstance(i, dict)] if isinstance(q.get("input"), list) else []
    waits = {i.get("call_id") for i in items if i.get("type") == "function_call" and i.get("name") == "wait"}
    return [(words(i.get("output")), i.get("call_id") in waits) for i in items if str(i.get("type", "")).endswith("call_output")]


def running(q):
    """The cell of the script that Codex's newest tool output says is still running, or None. Codex hands a call back before its end when
    it takes long, and at once when a letter comes in the middle of it; the letter then stands after that output."""
    got = outputs(q)
    m = RUNS.match(got[-1][0]) if got else None
    return m and m[1]


def wanted(q):
    """The tool the newest line CALL asks for, while no tool has answered since: (name, arguments) or None."""
    call, given = None, iter(outputs(q))
    for who, text in turns(q):
        if who == "tool" and not next(given, ("", False))[1]:  # what `wait` gives belongs to an earlier call
            call = None
        for m in CALL.finditer(text) if who == "user" else ():
            try:
                call = m[1], json.loads(m[2])
            except ValueError:
                pass
    return call


def by_name(call, tools):
    """The call as this program wants it: its own name for our tool, or its tool that calls the tools of MCP servers."""
    name, args = call
    names = [n for n, _ in tools]
    for n in names:
        if n == name or n.endswith(("currents__" + name, "currents_" + name)):  # not current_send for send
            return n, args
    for n, schema in tools:
        if n == "call_mcp_tool":
            given = {}
            for k in (schema.get("properties") or {}):
                low = k.lower()
                given[k] = "currents" if "server" in low else name if "tool" in low and "name" in low else args if "arg" in low else None
            return n, {k: v for k, v in given.items() if v is not None}
    return None


def made_up(schema):
    """Something that fits SCHEMA, for a program that wants its answer as JSON."""
    kind = str(schema.get("type") or "object").lower()
    if schema.get("enum"):
        return schema["enum"][0]
    if kind == "object":
        return {k: made_up(v) for k, v in (schema.get("properties") or {}).items()}
    return {"array": [], "boolean": False, "integer": 50, "number": 50}.get(kind, "ok")


class Model(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    asked, log, answer = [], None, None  # answer: a function(request) -> (tool, arguments), text or None, asked first
    look = None  # so many milliseconds Codex waits for a call before it hands it back unfinished; None: as long as it does by itself

    def log_message(self, *a):
        pass

    def out(self, body, kind="application/json"):
        body = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def events(self, *events):
        self.out("".join(("event: %s\n" % n if n else "") + "data: %s\n\n" % (d if isinstance(d, str) else json.dumps(d)) for n, d in events).encode(),
                 "text/event-stream")

    def do_HEAD(self):
        self.send_response(200)
        self.send_header("content-length", "0")
        self.end_headers()

    def do_GET(self):
        self.note("GET", {})
        self.out({"object": "list", "data": [], "models": []})

    def note(self, api, q):
        a = {"api": api, "path": self.path, "text": words(q), "tools": [n for n, _ in tool_names(q)], "turns": turns(q),
             "thread": self.headers.get("thread-id")}
        Model.asked.append(a)
        if Model.log:
            with open(Model.log, "a", encoding="utf-8") as f:
                f.write(json.dumps(dict(a, whole=q)) + "\n")

    def do_POST(self):
        q = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        path = self.path.split("?")[0]
        tools = tool_names(q)
        # Noted before it is answered: an answer can take its time (agent_programs.py, HOLD), and who waits for the question sees it at once.
        if not path.endswith(("count_tokens", ":countTokens")):
            self.note("messages" if path.endswith("/messages") else "responses" if path.endswith("/responses") else "chat" if path.endswith("/chat/completions")
                      else "google" if path.endswith((":generateContent", ":streamGenerateContent")) else "other", q)
        cell, wait = running(q), [place for place, name in tool_places(q) if name == "wait"]
        if path.endswith("/responses") and cell and wait:
            item = {"type": "function_call", "name": "wait", "arguments": json.dumps({"cell_id": cell})}
            return self.say_item(dict(item, namespace=wait[0]) if wait[0] else item, uuid.uuid4().hex)
        call = wanted(q)
        call = by_name(call, tools) if call else None
        say = "ok"
        own = Model.answer(q) if Model.answer else None
        if isinstance(own, tuple):
            call = own
        elif own:
            call, say = None, own
        new = uuid.uuid4().hex
        if path.endswith("count_tokens"):
            return self.out({"input_tokens": 10})
        if path.endswith(":countTokens"):
            return self.out({"totalTokens": 10})
        if path.endswith("/messages"):
            return self.say_messages(q, call, say, new)
        if path.endswith("/responses"):
            return self.say_responses(q, wanted(q) if not own else call, say, new)
        if path.endswith("/chat/completions"):
            return self.say_chat(q, call, say, new)
        if path.endswith((":generateContent", ":streamGenerateContent")):
            schema = (q.get("generationConfig") or {}).get("responseJsonSchema") or (q.get("generationConfig") or {}).get("responseSchema")
            return self.say_google(q, path, call, json.dumps(made_up(schema)) if schema else say)
        self.out({})

    def say_messages(self, q, call, say, new):
        block = {"type": "tool_use", "id": "toolu_" + new[:24], "name": call[0], "input": call[1]} if call else {"type": "text", "text": say}
        stop, use = "tool_use" if call else "end_turn", {"input_tokens": 1, "output_tokens": 1}
        whole = {"id": "msg_" + new, "type": "message", "role": "assistant", "model": q.get("model") or "pretend", "content": [block],
                 "stop_reason": stop, "stop_sequence": None, "usage": use}
        if not q.get("stream"):
            return self.out(whole)
        empty = dict(block, input={}) if call else dict(block, text="")
        delta = {"type": "input_json_delta", "partial_json": json.dumps(call[1])} if call else {"type": "text_delta", "text": say}
        parts = [("message_start", {"message": dict(whole, content=[], stop_reason=None)}),
                 ("content_block_start", {"index": 0, "content_block": empty}), ("content_block_delta", {"index": 0, "delta": delta}),
                 ("content_block_stop", {"index": 0}), ("message_delta", {"delta": {"stop_reason": stop, "stop_sequence": None}, "usage": use}),
                 ("message_stop", {})]
        self.events(*((n, dict(d, type=n)) for n, d in parts))

    def say_responses(self, q, call, say, new):
        item = {"type": "message", "id": "msg_" + new, "role": "assistant", "content": [{"type": "output_text", "text": say}]}
        tools = offered(q)
        flat = tools + [u for t in tools for u in t.get("tools") or []]
        if call and any(t.get("type") == "custom" and t.get("name") == "exec" for t in flat):  # Codex: tools are called from JavaScript
            item = {"type": "custom_tool_call", "id": "ctc_" + new, "call_id": "call_" + new, "name": "exec", "namespace": "functions",
                    "input": ("" if Model.look is None else '// @exec: {"yield_time_ms": %d}\n' % Model.look) +
                    "const r = await tools.mcp__currents__%s(%s); text(r.content.map(c => c.text).join('\\n'))" % (call[0], json.dumps(call[1]))}
        elif call and flat:
            item = {"type": "function_call", "name": "mcp__currents__" + call[0], "arguments": json.dumps(call[1])}
            for t in tools:
                if "currents" in t.get("name", "") and any(u.get("name") == call[0] for u in t.get("tools") or []):
                    item.update(name=call[0], namespace=t["name"])
        self.say_item(item, new)

    def say_item(self, item, new):
        if item["type"] == "function_call":
            item = dict(item, id="fc_" + new, call_id="call_" + new)
        use = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        parts = [("response.created", {"response": {"id": "resp_" + new}}), ("response.output_item.done", {"output_index": 0, "item": item}),
                 ("response.completed", {"response": {"id": "resp_" + new, "usage": use}})]
        self.events(*((n, dict(d, type=n)) for n, d in parts))

    def say_chat(self, q, call, say, new):
        msg = {"role": "assistant", "content": None if call else say}
        if call:
            msg["tool_calls"] = [{"index": 0, "id": "call_" + new[:20], "type": "function",
                                  "function": {"name": call[0], "arguments": json.dumps(call[1])}}]
        base = {"id": "chatcmpl-" + new, "created": 1, "model": q.get("model") or "pretend"}
        end, use = "tool_calls" if call else "stop", {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        if not q.get("stream"):
            return self.out(dict(base, object="chat.completion", choices=[{"index": 0, "message": msg, "finish_reason": end}], usage=use))
        piece = dict(base, object="chat.completion.chunk")
        self.events((None, dict(piece, choices=[{"index": 0, "delta": msg, "finish_reason": None}])),
                    (None, dict(piece, choices=[{"index": 0, "delta": {}, "finish_reason": end}], usage=use)), (None, "[DONE]"))

    def say_google(self, q, path, call, say):
        part = {"functionCall": {"name": call[0], "args": call[1]}} if call else {"text": say}
        whole = {"candidates": [{"index": 0, "content": {"role": "model", "parts": [part]}, "finishReason": "STOP"}],
                 "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 1, "totalTokenCount": 2}, "modelVersion": "pretend"}
        if path.endswith(":streamGenerateContent"):
            return self.events((None, whole))
        self.out(whole)


def serve(port=0, log=None):
    """Starts it in the background; returns its port."""
    Model.log = log
    s = ThreadingHTTPServer(("127.0.0.1", port), Model)
    s.handle_error = lambda *_: None  # a program that was closed in the middle of its question
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s.server_port


if __name__ == "__main__":
    serve(int(sys.argv[1]), sys.argv[2])
    threading.Event().wait()
