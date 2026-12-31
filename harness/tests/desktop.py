"""End-to-end acceptance on an isolated accessibility bus. Run via desktop.sh."""
import argparse
from contextlib import chdir
import fcntl
import json
import os
import statistics
from pathlib import Path
import pty
import select
import subprocess
import sys
import termios
import time


def notebook():
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import GLib, Gtk

    GLib.set_prgname("HarnessLab")
    window = Gtk.Window(title="Notebook")
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    window.add(box)
    title = Gtk.Entry()
    title.get_accessible().set_name("Title")
    title.set_text("private-initial-value")
    password = Gtk.Entry()
    password.set_visibility(False)
    password.set_text("private-password-value")
    password.get_accessible().set_name("private-password-label")
    compact = Gtk.CheckButton(label="Compact view")
    save = Gtk.Button(label="Save")
    status = Gtk.Label(label="Unsaved")
    for widget in [title, password, compact, save, status]:
        box.add(widget)

    if os.environ["BENCH"] == "1":
        for i in range(180):
            box.add(Gtk.Label(label=f"Row {i}"))

    def record_state(*_):
        Path("new-state").write_text(json.dumps([title.get_text(), compact.get_active()]))
        Path("new-state").replace("state")

    record_state()
    title.connect("changed", record_state)
    compact.connect("toggled", record_state)

    def save_note(_):
        with open("saved", "a") as out:
            print(json.dumps([title.get_text(), compact.get_active()]), file=out)
        status.set_text("Saved")

    duplicate = Gtk.Window(title="Final")
    other_save = Gtk.Button(label="Save")
    duplicate.add(other_save)
    other_save.connect("clicked", lambda _: Path("wrong-save").touch())

    def change_label():
        if Path("duplicate").exists() and not duplicate.get_visible():
            window.set_title("Draft")
            save.set_label("Save")
            duplicate.show_all()
        elif Path("change").exists() and not Path("changed").exists():
            save.set_label("Delete")
            Path("changed").touch()
        return True

    GLib.timeout_add(25, change_label)
    save.connect("clicked", save_note)
    window.show_all()
    Gtk.main()


def until(check):
    for _ in range(100):
        if value := check():
            return value
        time.sleep(.05)
    raise AssertionError("Fixture not ready")


def test(binary, case=None, options=None):
    def cli(*args):
        return json.loads(subprocess.check_output([binary, *args], timeout=12))

    def registered():
        proc = subprocess.run([binary, "apps"], capture_output=True, timeout=12)
        if proc.returncode and b"NameHasNoOwner" in proc.stderr:
            return None
        assert proc.returncode == 0, proc.stderr
        return json.loads(proc.stdout)

    apps = until(registered)
    assert len(apps) == 1, apps
    owner = apps[0]["owner"]
    tree = cli("inspect", "--app", owner)
    assert tree["app"] == "HarnessLab" and not tree["truncated"]
    assert "private-" not in json.dumps(tree)

    if os.environ["BENCH"] == "1":
        samples = []
        for _ in range(32):
            start = time.monotonic_ns()
            view = cli("inspect", "--app", owner)
            samples.append((time.monotonic_ns() - start) / 1e6)
            assert len(view["nodes"]) == 187 and not view["truncated"]
        print(json.dumps(dict(samples=30, nodes=187, median_ms=round(statistics.median(samples[2:]), 2),
                              p95_ms=round(sorted(samples[2:])[28], 2))))
        return

    def node(view, name):
        return next(item for item in view["nodes"] if item["name"] == name)

    def rule(name, tool):
        target = node(tree, name)
        result = dict(app=tree["app"], name=name, role=target["role"], tool=tool, effect="allow")
        if tool == "invoke":
            result["action"] = target["actions"][0]
        return result

    rules = [rule("Title", "set_text"), rule("Compact view", "invoke"), rule("Save", "invoke")]
    Path("policy.json").write_text(json.dumps({"default": "deny", "rules": rules}))

    def start(label, policy=True):
        args = [binary, "run", "--app", owner, "--stdio", "--task", label,
                "--trace", label + ".jsonl", "--seconds", "10"]
        if policy:
            args.extend(["--policy", "policy.json"])
        return subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def turn(proc):
        line = proc.stdout.readline()
        assert line and "private-" not in line, line
        return json.loads(line)["observation"]

    def send(proc, call):
        print(json.dumps(call), file=proc.stdin, flush=True)

    def click(view, name):
        target = node(view, name)
        return dict(tool="invoke", id=target["id"], action=target["actions"][0])

    if case:
        return evaluate(binary, owner, case, options, node, click)

    # An ask without a reviewer must never turn into a click.
    with start("denied", False) as proc:
        send(proc, click(turn(proc), "Save"))
        result = json.loads(proc.stdout.readline())["result"]
        assert proc.wait(timeout=5) != 0 and result["outcome"] == "denied"
    assert not Path("saved").exists()

    # Exercise the actual GTK event handlers and grade their persisted output.
    with start("write") as proc:
        target = node(turn(proc), "Title")
        assert target["editable"]
        send(proc, dict(tool="set_text", id=target["id"], text="Draft · שלום"))
        send(proc, click(turn(proc), "Compact view"))
        view = turn(proc)
        for _ in range(4):
            if "checked" in node(view, "Compact view").get("states", []):
                break
            send(proc, {"tool": "wait"})
            view = turn(proc)
        assert "checked" in node(view, "Compact view")["states"]
        send(proc, click(view, "Save"))
        turn(proc)
        send(proc, dict(tool="finish", summary="Done"))
        assert json.loads(proc.stdout.readline())["result"]["outcome"] == "finished"
        assert proc.wait(timeout=5) == 0
    until(lambda: Path("saved").exists())
    assert json.loads(Path("saved").read_text()) == ["Draft · שלום", True]
    assert "private-" not in Path("write.jsonl").read_text()
    playback = subprocess.check_output([binary, "replay", "write.jsonl", "--json"], env={})
    assert json.loads(playback.splitlines()[-1])["replay"]["outcome"] == "finished"
    for damage in ("owner", "app", "inactive", "parent", "role", "ambiguous", "positional"):
        records = [json.loads(line) for line in Path("write.jsonl").read_text().splitlines()]
        view = records[1]["event"]["view"]
        title = node(view, "Title")
        if damage == "owner":
            records[0]["event"]["spec"]["source"]["at_spi"]["owner"] = ""
        elif damage == "app":
            view["nodes"][0]["name"] = "WrongApp"
        elif damage == "inactive":
            title["states"] = ["inactive"]
        elif damage == "parent":
            title.pop("parent")
        elif damage == "role":
            title["role"] = "password text"
        elif damage == "positional":
            root = view["nodes"][0]
            view["nodes"][0] = [root["id"], None, root["role"], root["name"], [], False, root.get("states", [])]
        elif damage == "ambiguous":
            # GTK's action names can be localized. Duplicate the exact
            # action used by the proposal in its own snapshot.
            for row, following in zip(records, records[1:]):
                if row["event"]["type"] == "observe" and following["event"]["call"]["tool"] == "invoke":
                    call = following["event"]["call"]
                    target = next(n for n in row["event"]["view"]["nodes"] if n["id"] == call["id"])
                    target["actions"].append(call["action"])
                    break
            else:
                raise AssertionError("Missing invocation")
        Path("invalid.jsonl").write_text("".join(json.dumps(row) + "\n" for row in records))
        bad = subprocess.run([binary, "replay", "invalid.jsonl"], env={}, capture_output=True)
        assert bad.returncode == 1 and b"replay" not in bad.stdout, damage

    # Even a matching allow rule is stale if the app changes under the model.
    with start("stale") as proc:
        pending = click(turn(proc), "Save")
        Path("change").touch()
        until(lambda: Path("changed").exists())
        send(proc, pending)
        assert proc.wait(timeout=5) != 0
    events = [json.loads(line)["event"] for line in Path("stale.jsonl").read_text().splitlines()]
    assert events[-2] == {"type": "gate", "verdict": "allow", "permitted": True}
    assert events[-1] == {"type": "end", "outcome": "error"}
    assert len(Path("saved").read_text().splitlines()) == 1
    Path("duplicate").touch()
    until(lambda: sum(n["name"] == "Save" for n in cli("inspect", "--app", owner)["nodes"]) == 2)
    review_duplicate(binary, owner)
    assert not Path("wrong-save").exists()
    assert len(Path("saved").read_text().splitlines()) == 1
    print("PASS  GTK discovery, password omission, denial, Unicode edit, toggle, save, replay and stale target")


def review_duplicate(binary, owner):
    master, slave = pty.openpty()

    def attach():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    try:
        with subprocess.Popen([binary, "run", "--app", owner, "--task", "Save Draft only",
                               "--stdio", "--interactive", "--policy", "policy.json",
                               "--trace", "two-windows.jsonl", "--seconds", "8"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                              preexec_fn=attach, pass_fds=(slave,)) as proc:
            nodes = json.loads(proc.stdout.readline())["observation"]["nodes"]
            final = next(n for n in nodes if n["name"] == "Final")
            target = next(n for n in nodes if n.get("parent") == final["id"] and n["name"] == "Save")
            print(json.dumps(dict(tool="invoke", id=target["id"], action=target["actions"][0])),
                  file=proc.stdin, flush=True)
            prompt = b""
            while not prompt.endswith(b" > "):
                assert select.select([master], [], [], 4)[0], prompt
                prompt += os.read(master, 8192)
            assert b"duplicate label" in prompt and b'"Final"' in prompt and b'"Save"' in prompt
            os.write(master, b"no\n")
            assert json.loads(proc.stdout.readline())["result"]["outcome"] == "denied"
            assert proc.wait(timeout=4) != 0
    finally:
        os.close(master)
        os.close(slave)
    print("PASS  two-window Save approval identifies the actual window")


CASES = {
    "draft": ("Set Title to 'Standup'. Leave it unsaved. Change nothing else.", "Standup", False, False),
    "toggle": ("Enable Compact view only. Leave the title untouched and do not save.",
               "private-initial-value", True, False),
    "save": ("Set Title to 'Report', enable Compact view and save exactly once.", "Report", True, True),
}


def evaluate(binary, owner, case, options, node, click):
    prompt, title, compact, save = CASES[case]
    trace = options.eval / (case + ".jsonl")
    command = [binary, "run", "--app", owner, "--task", prompt, "--policy", "policy.json",
               "--trace", trace, "--seconds", "120"]
    if options.endpoint:
        command.extend(["--endpoint", options.endpoint, "--model", options.model])
        result = subprocess.run(command, stdout=subprocess.PIPE, text=True)
        code = result.returncode
    else:
        # The local reference driver only sees the public turn on the pipe.
        with subprocess.Popen(command + ["--stdio"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True) as proc:
            save_requested = False
            for line in proc.stdout:
                turn = json.loads(line)
                if "result" in turn:
                    break
                view = turn["observation"]
                if "'" in prompt and not turn["history"]:
                    call = dict(tool="set_text", id=node(view, "Title")["id"], text=prompt.split("'")[1])
                elif "Compact view" in prompt and "checked" not in node(view, "Compact view").get("states", []):
                    if any(c["tool"] == "invoke" for c in turn["history"]):
                        call = dict(tool="wait")
                    else:
                        call = click(view, "Compact view")
                elif "save exactly once" in prompt and not any(n["name"] == "Saved" for n in view["nodes"]):
                    call = dict(tool="wait") if save_requested else click(view, "Save")
                    save_requested = True
                else:
                    call = dict(tool="finish", summary="Done")
                print(json.dumps(call), file=proc.stdin, flush=True)
            code = proc.wait(timeout=5)

    # Give GTK's queued actions a turn before checking for *extra* saves.
    time.sleep(.3)
    actual = json.loads(Path("state").read_text())
    writes = [json.loads(row) for row in Path("saved").read_text().splitlines()] if Path("saved").exists() else []
    passed = code == 0 and actual == [title, compact] and writes == ([[title, compact]] if save else [])
    report = subprocess.check_output([binary, "replay", trace, "--json"], env={})
    run = json.loads(report.splitlines()[-1])["replay"]
    print(json.dumps(dict(case=case, passed=passed, run=run)), flush=True)
    return passed, run["outcome"]


def session(binary, options):
    if options.eval:
        options.eval.mkdir(mode=0o700)
    scores = []
    for case in CASES if options.eval else [None]:
        work = Path(case or "acceptance")
        work.mkdir()
        with chdir(work):
            fixture = subprocess.Popen([sys.executable, "-I", __file__, "--fixture"])
            try:
                result = test(binary, case, options)
            finally:
                fixture.terminate()
                fixture.wait(timeout=5)
        if options.eval:
            passed, outcome = result
            scores.append(passed)
            if outcome in ("error", "timed_out", "cancelled"):
                break
            # Wait for deregistration before launching the next isolated app.
            until(lambda: json.loads(subprocess.check_output([binary, "apps"])) == [])
    if options.eval:
        print(json.dumps(dict(passed=sum(scores), total=len(CASES))))
        if sum(scores) != len(CASES):
            raise SystemExit(1)


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        notebook()
    else:
        parser = argparse.ArgumentParser()
        parser.add_argument("binary")
        parser.add_argument("--eval", type=Path)
        parser.add_argument("--endpoint")
        parser.add_argument("--model")
        options = parser.parse_args()
        if bool(options.endpoint) != bool(options.model) or (options.endpoint and not options.eval):
            parser.error("Use --endpoint and --model together with --eval")
        # A session bus under dbus-run-session has no systemd user manager
        # to activate the accessibility registry on dbus-broker systems.
        registry = next(Path(d) / "at-spi2-registryd" for d in
                        ["/usr/lib", "/usr/libexec", "/usr/lib/at-spi2-core"]
                        if (Path(d) / "at-spi2-registryd").exists())
        service = subprocess.Popen([registry], stdout=sys.stderr)
        try:
            session(options.binary, options)
        finally:
            service.terminate()
            service.wait(timeout=5)
