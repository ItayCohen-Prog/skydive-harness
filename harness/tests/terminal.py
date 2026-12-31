"""Test a real controlling terminal separate from the JSON model pipe."""
from contextlib import chdir
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import subprocess
import sys
import tempfile
import termios
import time


def test(binary, work):
    Path("ask.json").write_text('{"default":"ask"}')
    master, slave = pty.openpty()

    def attach():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    def prompt(expected):
        data = b""
        deadline = time.monotonic() + 5
        while not data.endswith(b" > "):
            assert select.select([master], [], [], max(0, deadline - time.monotonic()))[0], data
            data += os.read(master, 8192)
        assert expected in data and b"\x1b" not in data, data

    args = [binary, "eval", "--case", "save", "--stdio", "--interactive",
            "--out", "traces", "--policy", "ask.json", "--seconds", "10"]
    try:
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              preexec_fn=attach, pass_fds=(slave,), text=True) as proc:
            turn = json.loads(proc.stdout.readline())
            title = turn["observation"]["nodes"][0]["id"]
            print(json.dumps(dict(tool="set_text", id=title, text="hello\x1b[2J")),
                  file=proc.stdin, flush=True)
            prompt(b"Title")
            os.write(master, b"approve\n")
            turn = json.loads(proc.stdout.readline())
            save = turn["observation"]["nodes"][1]["id"]
            print(json.dumps(dict(tool="invoke", id=save, action="click")),
                  file=proc.stdin, flush=True)
            prompt(b"Save")
            os.write(master, b"no\n")
            assert json.loads(proc.stdout.readline())["result"]["outcome"] == "denied"
            assert proc.wait(timeout=3) != 0
        events = [json.loads(row)["event"] for row in Path("traces/save.jsonl").read_text().splitlines()]
        assert [e["permitted"] for e in events if e["type"] == "gate"] == [True, False]
        assert sum(e["type"] == "applied" for e in events) == 1
    finally:
        os.close(master)
        os.close(slave)

    with subprocess.Popen([binary, "eval", "--stdio", "--out", "interrupted", "--seconds", "5"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        assert json.loads(proc.stdout.readline())["step"] == 1
        proc.send_signal(signal.SIGINT)
        assert json.loads(proc.stdout.readline())["result"]["outcome"] == "cancelled"
        assert proc.wait(timeout=3) != 0
    assert len(list((work / "interrupted").glob("*.jsonl"))) == 1
    print("PASS  separate terminal, escaped preview, one approval, one denial and Ctrl-C")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as scratch:
        with chdir(scratch):
            test(binary, Path(scratch))
