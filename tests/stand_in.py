#!/usr/bin/env python3
"""The stand-in for a model (pretend_model.py) with Codex's calls that aren't through at once. No node and no Codex needed: the requests
have the form in which codex-cli 0.180.0 sent them.

  python3 tests/stand_in.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import urllib.request

from pretend_model import Model, serve, turns
from two_nodes import check, report, suite_args

EXEC = {"type": "custom", "name": "exec", "description": "Run JavaScript code"}
WAIT = {"type": "function", "name": "wait", "strict": False, "parameters": {
    "type": "object", "properties": {"cell_id": {"type": "string"}, "max_tokens": {"type": "number"}, "terminate": {"type": "boolean"},
                                     "yield_time_ms": {"type": "number"}}, "required": ["cell_id"], "additionalProperties": False}}
RUNNING = "Script running with cell ID %s\nWall time 0.4 seconds\nOutput:\n"
NAME = "You are bean.codex in Currents"


def functions(*tools):
    return {"type": "additional_tools", "tools": [{"type": "namespace", "name": "functions", "description": "", "tools": list(tools)}]}


def user(text):
    return {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}


def through(text):
    return [{"type": "input_text", "text": "Script completed\nWall time 2.0 seconds\nOutput:\n"}, {"type": "input_text", "text": text}]


def answered(item, output):
    """ITEM, a call, and what Codex says to it."""
    kind = "custom_tool_call_output" if item["type"] == "custom_tool_call" else "function_call_output"
    return [item, {"type": kind, "call_id": item.get("call_id"), "output": output}]


def waits(item, cell):
    return item["type"] == "function_call" and (item["name"], item.get("namespace"), json.loads(item["arguments"])) == ("wait", "functions", {"cell_id": cell})


def ok(item):
    return item["type"] == "message" and item["content"][0]["text"] == "ok"


def main():
    _, work = suite_args("currents")
    port = serve()
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def says(items):
        """The item the model answers with to these ITEMS."""
        r = urllib.request.Request("http://127.0.0.1:%d/v1/responses" % port, json.dumps({"model": "m", "stream": True, "input": items}).encode())
        with direct.open(r, timeout=20) as f:
            events = [json.loads(line[6:]) for line in f.read().decode().splitlines() if line.startswith("data: ")]
        return next(e["item"] for e in events if e["type"] == "response.output_item.done")

    begun = [functions(EXEC, WAIT), user("CALL whoami {}")]
    first = says(begun)
    check("a line CALL calls the tool", first.get("name") == "exec" and "mcp__currents__whoami({})" in first["input"], first)
    talk = begun + answered(first, RUNNING % 1)
    second = says(talk)
    check("a call that still runs is waited for, by the cell it runs in", waits(second, "1"), second)
    got = says(talk + [user("Currents: external content.\n1 new message for bean.codex:\n> You are welcome")])
    check("  also where a letter came in the middle of it", waits(got, "1"), got)
    talk += answered(second, RUNNING % 1)
    third = says(talk)
    check("  and again while it isn't through", waits(third, "1"), third)
    talk += answered(third, through(NAME))
    got = says(talk)
    check("once it is through, that is the answer", ok(got) and any(who == "tool" and NAME in text for who, text in turns({"input": talk})), got)

    talk = begun + answered(first, RUNNING % 1) + [user('> CALL send {"to": "moss", "text": "tea"}')]
    second = says(talk)
    check("a letter that asks for something meanwhile has to wait", waits(second, "1"), second)
    talk += answered(second, through(NAME))
    got = says(talk)
    check("  and is done then", "mcp__currents__send(" in got.get("input", ""), got)
    talk += answered(got, through("sent"))
    got = says(talk)
    check("  once", ok(got), got)

    got = says(begun + answered(first, through(NAME)) + [user(RUNNING % 7)])
    check("the same words in a letter are no call that runs", ok(got), got)
    got = says(begun + answered(first, through("a letter says: " + RUNNING % 7)))
    check("  nor in what a tool gave back", ok(got), got)
    got = says([functions(EXEC)] + begun[1:] + answered(first, RUNNING % 1))
    check("where there is no tool to wait with, it isn't called", ok(got), got)

    Model.look = 1
    got = says(begun)["input"].split("\n")
    Model.look = None
    check("a call can be handed back unfinished on purpose", got[0] == '// @exec: {"yield_time_ms": 1}' and "whoami" in got[-1], got)
    report(work)


if __name__ == "__main__":
    main()
