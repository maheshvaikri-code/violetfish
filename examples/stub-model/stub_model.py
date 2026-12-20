"""A stand-in for an OpenAI-compatible model, for the framework examples.

It needs no key from any provider and no network: it listens on loopback,
and the examples reach it through VioletFish's model proxy. It speaks the
Chat Completions API, plain and streamed, as far as an agent needs:

- each call is answered with a call to the agent's first tool, `{"step": n}`,
  until the conversation holds STEPS tool results, then with a final answer;
- it checks the bearer key against STUB_MODEL_KEY, so a call made with
  VioletFish's placeholder instead of the held key is refused with 401;
- each answer reports token usage, so the proxy can count it.

    STUB_MODEL_KEY=<random> python3 stub_model.py --port 0 --port-file <file> [--steps 30]

Standard library only.
"""

import argparse
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

USAGE = {"prompt_tokens": 20, "completion_tokens": 8, "total_tokens": 28}


def answer_for(request, steps):
    """The assistant message for this conversation: the next tool call, or
    the final answer once enough tool results are in."""
    messages = request.get("messages") or []
    done = sum(1 for m in messages if m.get("role") == "tool")
    tools = request.get("tools") or []
    if done < steps and tools:
        name = tools[0].get("function", {}).get("name", "tool")
        call = {
            "id": f"call_{done + 1}",
            "type": "function",
            "function": {"name": name, "arguments": json.dumps({"step": done + 1})},
        }
        return {"role": "assistant", "content": None, "tool_calls": [call]}, "tool_calls"
    return {"role": "assistant", "content": f"All {done} steps are done."}, "stop"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    steps = 30
    key = ""

    def log_message(self, fmt, *args):
        sys.stderr.write("stub-model: " + (fmt % args) + "\n")

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authorised(self):
        return self.headers.get("authorization", "") == f"Bearer {self.key}"

    def do_GET(self):
        if not self.authorised():
            return self.reply(401, {"error": {"message": "invalid key"}})
        if self.path.rstrip("/").endswith("/models"):
            return self.reply(200, {"object": "list", "data": [{"id": "stub-model", "object": "model"}]})
        return self.reply(404, {"error": {"message": "not found"}})

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length)
        if not self.authorised():
            return self.reply(401, {"error": {"message": "invalid key"}})
        if not self.path.rstrip("/").endswith("/chat/completions"):
            return self.reply(404, {"error": {"message": "only chat completions"}})
        try:
            request = json.loads(body)
        except ValueError:
            return self.reply(400, {"error": {"message": "not JSON"}})
        message, finish = answer_for(request, self.steps)
        model = request.get("model") or "stub-model"
        created = int(time.time())
        if not request.get("stream"):
            return self.reply(200, {
                "id": "chatcmpl-stub", "object": "chat.completion", "created": created,
                "model": model,
                "choices": [{"index": 0, "message": message, "finish_reason": finish}],
                "usage": USAGE,
            })
        # Streamed: one chunk with the whole message, then the finish, then
        # usage if asked for, then [DONE].
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()

        def send(event):
            data = f"data: {event}\n\n".encode()
            self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
            self.wfile.flush()

        base = {"id": "chatcmpl-stub", "object": "chat.completion.chunk", "created": created, "model": model}
        delta = dict(message)
        if "tool_calls" in delta:
            delta["tool_calls"] = [dict(c, index=i) for i, c in enumerate(delta["tool_calls"])]
        send(json.dumps(dict(base, choices=[{"index": 0, "delta": delta, "finish_reason": None}])))
        send(json.dumps(dict(base, choices=[{"index": 0, "delta": {}, "finish_reason": finish}])))
        if (request.get("stream_options") or {}).get("include_usage"):
            send(json.dumps(dict(base, choices=[], usage=USAGE)))
        send("[DONE]")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--port-file", required=True)
    parser.add_argument("--steps", type=int, default=30)
    args = parser.parse_args()
    key = os.environ.get("STUB_MODEL_KEY", "")
    if not key:
        sys.exit("stub-model: STUB_MODEL_KEY is not set")
    Handler.steps = args.steps
    Handler.key = key
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    with open(args.port_file + ".partial", "w") as f:
        f.write(f"{server.server_address[1]}\n")
    os.replace(args.port_file + ".partial", args.port_file)
    server.serve_forever()


if __name__ == "__main__":
    main()
