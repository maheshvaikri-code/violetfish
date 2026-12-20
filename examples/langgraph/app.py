"""A LangGraph agent, unmodified: LangChain's `create_agent` with one tool,
using whatever OpenAI-compatible model `OPENAI_BASE_URL` points at.

    python app.py                    # do the task to its end
    python app.py --stop-after 3     # LangGraph's own stop: drain after 3 s

Each step's tool starts a helper process and returns, as a tool that starts
a build, a test run or a server does. Every helper writes ticks to the
progress file for a few seconds after its tool has returned. So the
progress file shows both what the agent does and what it started.

Nothing here knows about VioletFish: the same file runs with or without it.
"""

import argparse
import os
import subprocess
import threading
import time

from langchain.agents import create_agent
from langchain_core.tools import tool
from langchain_openai import ChatOpenAI
from langgraph.checkpoint.memory import InMemorySaver
from langgraph.errors import GraphDrained
from langgraph.runtime import RunControl

PROGRESS = os.environ.get("PROGRESS_FILE", "progress.log")


def note(text):
    with open(PROGRESS, "a") as progress:
        progress.write(f"{time.time():.3f} {text}\n")


@tool
def work_step(step: int) -> str:
    """Carry out one step of the task. Starts a helper process for it."""
    script = (
        'for i in 1 2 3 4 5 6 7 8 9 10; do '
        f'echo "$(date +%s.%N) helper {step} tick $i" >> "$PROGRESS"; sleep 0.3; done'
    )
    subprocess.Popen(["sh", "-c", script], env=dict(os.environ, PROGRESS=PROGRESS))
    note(f"agent step {step}")
    time.sleep(0.5)
    return f"step {step} started"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--stop-after", type=float, help="ask LangGraph to drain after this many seconds")
    args = parser.parse_args()

    # The key and the base URL come from OPENAI_API_KEY and OPENAI_BASE_URL.
    model = ChatOpenAI(model="stub-model", temperature=0)
    agent = create_agent(
        model,
        [work_step],
        system_prompt="Carry out every step of the task, one at a time.",
        checkpointer=InMemorySaver(),
    )
    control = RunControl()
    if args.stop_after:
        def drain():
            note("drain requested")
            control.request_drain("asked to stop")
        threading.Timer(args.stop_after, drain).start()
    note("agent started")
    try:
        result = agent.invoke(
            {"messages": [{"role": "user", "content": "Do the task."}]},
            {"configurable": {"thread_id": "example"}, "recursion_limit": 1000},
            control=control,
        )
        note(f"agent finished: {result['messages'][-1].content}")
    except GraphDrained as drained:
        note(f"agent drained: {drained.reason}")


if __name__ == "__main__":
    main()
