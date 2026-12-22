"""Deterministic app-server peer. No credentials, model, or network access."""
import json
import sys
import os
import time

initialized = False
turn = 0
pending = None
active = False

def send(value):
    print(json.dumps(value), flush=True)

def reply(request, result):
    send({"id": request["id"], "result": result})

def notify(method, params):
    send({"method": method, "params": {"threadId": "thread-42", **params}})

def finish(status="completed"):
    global active
    active = False
    notify("turn/completed", {"turn": {"id": str(turn), "status": status}})

def answer(text):
    notify("item/completed", {"item": {"id": "message-" + str(turn), "type": "agentMessage", "text": text}})
    finish()

for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    with open("requests.jsonl", "a") as log:
        log.write(line)
    if method == "initialize":
        reply(request, {"userAgent": "test"})
    elif method == "initialized":
        initialized = True
    elif method in ("thread/start", "thread/resume"):
        assert initialized
        if request["params"].get("threadId") == "bad-thread":
            send({"id": request["id"], "error": {"code": -32000, "message": "Thread not found"}})
        else:
            reply(request, {"thread": {"id": "thread-42"}})
    elif method == "turn/start":
        assert request["params"]["threadId"] == "thread-42"
        turn += 1
        text = request["params"]["input"][0]["text"]
        if text == "fail":
            send({"id": request["id"], "error": {"code": -32000, "message": "Please sign in"}})
            continue
        reply(request, {"turn": {"id": str(turn)}})
        active = True
        notify("turn/started", {"turn": {"id": str(turn)}})
        notify("item/completed", {"item": {"id": "user-" + str(turn), "type": "userMessage", "content": [{"type": "text", "text": text}]}})
        if text == "wait":
            continue
        if text == "stream-command":
            notify("item/started", {"item": {"id": "command-1", "type": "commandExecution", "command": "example", "cwd": "/tmp", "status": "inProgress"}})
            notify("item/commandExecution/outputDelta", {"itemId": "command-1", "delta": "first line\n"})
            notify("item/commandExecution/outputDelta", {"itemId": "command-1", "delta": "second line\n"})
            continue
        if text == "disconnect":
            sys.exit(2)
        if text in ("ask-message-async", "replay-message-async", "ask-message-working"):
            notify("item/completed", {"item": {"id": "async-message", "type": "agentMessage", "delivery": "async", "text": "Three questions for you", "questions": [
                {"title": "Which device?", "options": ["iPhone", "Desktop"]},
                {"title": "Project name?", "options": None},
                {"title": "How many?", "options": None},
            ]}})
            if text != "ask-message-working":
                finish()
            continue
        if text in ("approve", "ask", "ask-async", "ask-replay", "permissions", "unsupported"):
            pending = "ask" if text in ("ask-async", "ask-replay") else text
            method = {"approve": "item/commandExecution/requestApproval", "ask": "item/tool/requestUserInput", "permissions": "item/permissions/requestApproval", "unsupported": "future/unsupported"}[pending]
            pending_request = {"id": "approval-7", "method": method, "params": {"threadId": "thread-42", "turnId": str(turn), "itemId": "tool-7", "command": "echo example", "cwd": "/tmp", "reason": "Test approval", "permissions": {"network": {"enabled": True}}, "questions": [{"id": "choice", "question": "Which option?", "header": "Choice", "options": [{"label": "A", "description": "First"}]}]}}
            send(pending_request)
            if text == "ask-replay":
                notify("serverRequest/resolved", {"requestId": "approval-7"})
                send(pending_request)
                answer("Answered in terminal")
            if text == "ask-async":
                finish()
        else:
            notify("item/agentMessage/delta", {"itemId": "message-" + str(turn), "delta": "Hel"})
            notify("item/agentMessage/delta", {"itemId": "message-" + str(turn), "delta": "lo"})
            answer("Hello")
    elif method == "turn/steer":
        assert request["params"]["threadId"] == "thread-42"
        assert request["params"]["expectedTurnId"] == str(turn)
        text = request["params"]["input"][0]["text"]
        if text == "finish-race":
            finish()
        if not active or text == "reject-steer":
            send({"id": request["id"], "error": {"code": -32600, "message": "No active turn" if not active else "Steering unavailable"}})
            continue
        if text == "lose-reply":
            sys.exit(2)
        if text == "hold-ack":
            while not os.path.exists("accept-follow-up"):
                time.sleep(0.01)
        reply(request, {"turnId": "wrong-turn" if text == "wrong-ack" else str(turn)})
        notify("item/completed", {"item": {"id": "steer-" + str(request["id"]), "type": "userMessage", "content": [{"type": "text", "text": text}]}})
        if text == "finish-follow-ups":
            answer("Follow-ups received")
    elif method == "turn/interrupt":
        reply(request, {})
        finish("interrupted")
    elif request.get("id") == "approval-7":
        if pending == "approve":
            answer(request["result"]["decision"])
        elif pending == "ask":
            notify("serverRequest/resolved", {"requestId": "approval-7"})
            send(pending_request)
            answer(request["result"]["answers"]["choice"]["answers"][0])
        elif pending == "permissions":
            assert request["result"]["scope"] == "turn"
            answer("permissions resolved")
        else:
            assert request["error"]["code"] == -32601
            answer("unsupported request declined")
