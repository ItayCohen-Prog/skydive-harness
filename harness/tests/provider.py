"""Exercise the private GTK runner over real loopback HTTP, without credentials."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


class Provider(BaseHTTPRequestHandler):
    def do_POST(self):
        self.server.requests += 1
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.server.mode == "unavailable":
            self.send_error(503)
            return

        turn = json.loads(request["messages"][1]["content"])
        title = next(n for n in turn["observation"]["nodes"] if n["name"] == "Title")
        if not turn["history"]:
            name, args = "set_text", {"id": title["id"], "text": "Standup"}
        else:
            name, args = "finish", {"summary": "Done"}
        function = {"name": name, "arguments": json.dumps(args)}
        legacy = {"name": "wait", "arguments": "{}"} if self.server.mode == "conflict" else None
        message = {"role": "assistant", "function_call": legacy,
                   "tool_calls": [{"type": "function", "function": function}]}
        body = json.dumps({"choices": [{"finish_reason": "tool_calls", "message": message}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def run(binary, root, server, mode):
    server.requests = 0
    server.mode = mode
    directory = root / mode
    endpoint = f"http://127.0.0.1:{server.server_port}/v1/chat/completions"
    result = subprocess.run([Path(__file__).with_name("desktop.sh"), binary, "--eval", directory,
                             "--endpoint", endpoint, "--model", "local-test"],
                            stdout=subprocess.PIPE, timeout=40)
    assert result.returncode == 1  # Even the healthy model solves only the draft.
    *cases, score = [json.loads(line) for line in result.stdout.splitlines()]
    assert score["total"] == 3
    if mode == "draft-only":
        assert [row["passed"] for row in cases] == [True, False, False]
        assert score["passed"] == 1 and all(row["run"]["outcome"] == "finished" for row in cases)
        return
    assert server.requests == 1 and score["passed"] == 0
    assert len(cases) == 1 and cases[0]["run"]["outcome"] == "error"
    trace = directory / "draft.jsonl"
    assert list(directory.iterdir()) == [trace]
    events = [json.loads(line)["event"]["type"] for line in trace.read_text().splitlines()]
    assert events == ["start", "observe", "end"]
    subprocess.run([binary, "replay", trace], env={}, check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as scratch, HTTPServer(("127.0.0.1", 0), Provider) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for mode in ("unavailable", "conflict", "draft-only"):
                run(Path(sys.argv[1]).resolve(strict=True), Path(scratch), server, mode)
        finally:
            server.shutdown()
            thread.join()
    print("PASS  private GTK HTTP grades, JSONL output and one request on provider failure")
