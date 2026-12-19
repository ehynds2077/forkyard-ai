"""Local Responses fixture for the opt-in, installed-Codex integration test.

No credentials or external API calls. Alternates a native question and a final
message, preserving incoming requests for assertions about the user's reply.
"""
import json
import pathlib
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

root = pathlib.Path(sys.argv[1])
count = 0


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        global count
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        last = request.get("input", [{}])[-1]
        is_user = last.get("role") == "user"
        ask = is_user and any(
            part.get("text") in ("Ask a question.", "Ask another question.", "Ask on launch.", "Ask async questions.")
            for part in last.get("content", [])
        )
        ask_async = ask and any(part.get("text") == "Ask async questions." for part in last.get("content", []))
        reply = last.get("type") == "function_call_output" and last.get("call_id", "").startswith("call_")
        test_answer = is_user and any(part.get("text", "").startswith("User answer to question ") for part in last.get("content", []))
        if ask or reply or test_answer:
            with (root / "model-requests.jsonl").open("a") as log:
                log.write(json.dumps(request) + "\n")
        count += 1
        if ask:
            item = {
                "type": "function_call", "id": "fc_" + str(count),
                "call_id": "call_" + str(count), "name": "request_user_input",
                "arguments": json.dumps({"questions": [{
                    "id": "choice", "header": "Pick", "question": "Which option?",
                    "options": [{"label": "A", "description": "First choice"},
                                {"label": "B", "description": "Second choice"}],
                }]}),
            }
            if ask_async:
                item["name"] = "request_user_input_async"
                item["arguments"] = json.dumps({"questions": [
                    {"title": "Where are you answering?", "options": ["iPhone", "Desktop", "Terminal"]},
                    {"title": "Name a project."},
                    {"title": "How many questions?"},
                ]})
        else:
            item = {
                "type": "message", "id": "msg_" + str(count), "role": "assistant",
                "status": "completed", "content": [{"type": "output_text", "text": "Answer received."}],
            }
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in [
            {"type": "response.created", "response": {"id": "resp_" + str(count)}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": {
                "id": "resp_" + str(count), "status": "completed", "output": [item],
                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2},
            }},
        ]:
            self.wfile.write(("event: " + event["type"] + "\ndata: " + json.dumps(event) + "\n\n").encode())
        self.wfile.flush()


server = HTTPServer(("127.0.0.1", 0), Model)
print(server.server_port, flush=True)
server.serve_forever()
