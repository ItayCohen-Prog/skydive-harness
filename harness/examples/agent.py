#!/usr/bin/env python3
"""A minimal external model adapter. This example never opens a desktop."""
import json
import subprocess


def decide(turn):
    """Replace with your model call. Return a single tool object."""
    if turn["history"]:
        return {"tool": "finish", "summary": "Replaced the draft title"}
    title = next(node for node in turn["observation"]["nodes"]
                 if node["name"] == "Title" and node.get("editable"))
    return {"tool": "set_text", "id": title["id"], "text": "Monday notes"}


with subprocess.Popen(["skydive-harness", "eval", "--case", "draft", "--stdio"],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as agent:
    for line in agent.stdout:
        message = json.loads(line)
        if "observation" in message:
            print(json.dumps(decide(message)), file=agent.stdin, flush=True)
        else:
            print(message)
    raise SystemExit(agent.wait())
