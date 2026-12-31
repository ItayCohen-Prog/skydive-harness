"""Test a real controlling terminal separate from the JSON model pipe."""
from contextlib import chdir
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import subprocess
import sys
import tempfile
import termios
import time


def stalled_output(binary, cancel):
    out = "cancelled" if cancel else "timed_out"
    with subprocess.Popen([binary, "eval", "--case", "draft", "--stdio", "--out", out,
                           "--seconds", "10" if cancel else "1"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            capacity = fcntl.fcntl(proc.stdout, fcntl.F_SETPIPE_SZ, 4096)
            # Make the next turn's history exceed one pipe page, including
            # on 64 KiB page systems. JSON escapes each control as six bytes.
            for _ in range((capacity - 1) // (4096 * 6) + 1):
                turn = json.loads(proc.stdout.readline())
                target = turn["observation"]["nodes"][0]["id"]
                edit = dict(tool="set_text", id=target, text="\x01" * 4096)
                proc.stdin.write(json.dumps(edit).encode() + b"\n")
                proc.stdin.flush()
            assert select.select([proc.stdout], [], [], 2)[0]
            if cancel:
                proc.send_signal(signal.SIGINT)
            assert proc.wait(timeout=3) != 0
        finally:
            if proc.poll() is None:
                proc.kill()
    last = Path(out, "draft.jsonl").read_text().splitlines()[-1]
    assert json.loads(last)["event"] == {"type": "end", "outcome": out}


def interrupt_between_cases(binary):
    # Hold the completed case's report behind a full pipe. Interrupt before
    # draining it, after the first trace has been closed.
    read_fd, write_fd = os.pipe()
    try:
        size = fcntl.fcntl(write_fd, fcntl.F_SETPIPE_SZ, 4096)
        with subprocess.Popen([binary, "eval", "--stdio", "--out", "between", "--seconds", "5"],
                              stdin=subprocess.PIPE, stdout=write_fd) as proc:
            try:
                assert json.loads(os.read(read_fd, size))["step"] == 1
                assert os.write(write_fd, b"x" * size) == size
                proc.stdin.write(b'{"tool":"finish","summary":"Done"}\n')
                proc.stdin.flush()
                trace = Path("between/draft.jsonl")
                deadline = time.monotonic() + 2
                while b'"type":"end"' not in trace.read_bytes():
                    assert time.monotonic() < deadline
                    time.sleep(.005)
                proc.send_signal(signal.SIGINT)
                time.sleep(.06)
                assert os.read(read_fd, size) == b"x" * size
                assert proc.wait(timeout=2) == 1
                assert json.loads(os.read(read_fd, size))["case"] == "draft"
                assert list(trace.parent.iterdir()) == [trace]
                replay = subprocess.check_output([binary, "replay", trace, "--json"], env={})
                assert json.loads(replay.splitlines()[-1])["replay"]["outcome"] == "finished"
            finally:
                if proc.poll() is None:
                    proc.kill()
    finally:
        os.close(write_fd)
        os.close(read_fd)
    print("PASS  Ctrl-C while reporting preserves the completed trace and stops the suite")


def model_errors(binary):
    # The valid suffix of one oversized line must never act on another case.
    suffix = b'{"tool":"set_text","id":1000,"text":"Hello draft"}\n'
    proc = subprocess.run([binary, "eval", "--stdio", "--out", "oversize"],
                          input=b" " * 65536 + suffix, capture_output=True, timeout=3)
    assert proc.returncode == 1
    assert [p.name for p in Path("oversize").iterdir()] == ["draft.jsonl"]
    assert json.loads(proc.stdout.splitlines()[-1]) == {"passed": 0, "total": 4}

    with tempfile.TemporaryFile() as model:
        model.write(json.dumps({"tool": "a" * 60000}).encode() + b"\n")
        model.seek(0)
        read_fd, write_fd = os.pipe()
        try:
            size = fcntl.fcntl(write_fd, fcntl.F_SETPIPE_SZ, 4096)
            os.write(write_fd, b"x" * size)  # Fill even before the first diagnostic.
            proc = subprocess.run([binary, "eval", "--case", "draft", "--stdio",
                                   "--seconds", "1", "--out", "blocked-errors"],
                                  stdin=model, stdout=subprocess.PIPE, stderr=write_fd, timeout=3)
            assert proc.returncode == 1
            assert json.loads(proc.stdout.splitlines()[-1]) == {"passed": 0, "total": 1}
            last = Path("blocked-errors/draft.jsonl").read_text().splitlines()[-1]
            assert json.loads(last)["event"] == {"type": "end", "outcome": "error"}
        finally:
            os.close(write_fd)
            os.close(read_fd)
    print("PASS  lost framing stops the suite and unread diagnostics cannot block exit")


def test(binary, work):
    model_errors(binary)
    interrupt_between_cases(binary)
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
        match = re.search(rb"Type (approve [0-9]+-[0-9a-f]{6}) to allow this one action > $", data)
        assert match, data
        return match[1] + b"\n"

    args = [binary, "eval", "--case", "save", "--stdio", "--interactive",
            "--out", "traces", "--policy", "ask.json", "--seconds", "10"]
    try:
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              preexec_fn=attach, pass_fds=(slave,), text=True) as proc:
            turn = json.loads(proc.stdout.readline())
            title = turn["observation"]["nodes"][0]["id"]
            print(json.dumps(dict(tool="set_text", id=title, text="hello\x1b[2J")),
                  file=proc.stdin, flush=True)
            approval = prompt(b"Title")
            # A doubled paste must not grant the subsequent Save.
            os.write(master, approval + approval)
            turn = json.loads(proc.stdout.readline())
            save = turn["observation"]["nodes"][1]["id"]
            print(json.dumps(dict(tool="invoke", id=save, action="click")),
                  file=proc.stdin, flush=True)
            assert prompt(b"Save") != approval
            assert json.loads(proc.stdout.readline())["result"]["outcome"] == "denied"
            assert proc.wait(timeout=3) != 0
        events = [json.loads(row)["event"] for row in Path("traces/save.jsonl").read_text().splitlines()]
        assert [e["permitted"] for e in events if e["type"] == "gate"] == [True, False]
        assert sum(e["type"] == "applied" for e in events) == 1
        assert approval.strip() not in Path("traces/save.jsonl").read_bytes()
    finally:
        os.close(master)
        os.close(slave)

    # Signal as soon as a complete line arrives. Its writer may have
    # finished before the executor has seen the completion notification.
    for i in range(16):
        interrupted = work / f"interrupted-{i}"
        with subprocess.Popen([binary, "eval", "--stdio", "--out", interrupted, "--seconds", "5"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                              text=True) as proc:
            assert json.loads(proc.stdout.readline())["step"] == 1
            proc.send_signal(signal.SIGINT)
            assert json.loads(proc.stdout.readline())["result"]["outcome"] == "cancelled"
            assert proc.wait(timeout=3) != 0
        assert len(list(interrupted.glob("*.jsonl"))) == 1
    stalled_output(binary, cancel=False)
    stalled_output(binary, cancel=True)
    print("PASS  deadline and Ctrl-C exit with a full model output pipe")
    print("PASS  separate terminal, escaped preview, one approval, one denial and Ctrl-C")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as scratch:
        with chdir(scratch):
            test(binary, Path(scratch))
