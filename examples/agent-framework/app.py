"""A Microsoft Agent Framework agent, unmodified: an `Agent` with one tool,
using whatever OpenAI-compatible model `OPENAI_BASE_URL` points at, through
the Chat Completions client.

    python app.py                    # do the task to its end
    python app.py --stop-after 3     # the framework's own stop: cancel the run after 3 s

Each step's tool starts a helper process and returns, as a tool that starts
a build, a test run or a server does. Every helper writes ticks to the
progress file for a few seconds after its tool has returned. So the
progress file shows both what the agent does and what it started.

Nothing here knows about VioletFish: the same file runs with or without it.
"""

import argparse
import asyncio
import os
import subprocess
import time

from agent_framework import Agent, tool
from agent_framework.openai import OpenAIChatCompletionClient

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


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--stop-after", type=float, help="cancel the run after this many seconds")
    args = parser.parse_args()

    # The key and the base URL come from OPENAI_API_KEY and OPENAI_BASE_URL.
    agent = Agent(
        client=OpenAIChatCompletionClient(model="stub-model"),
        instructions="Carry out every step of the task, one at a time.",
        tools=work_step,
    )
    note("agent started")
    # The tool loop's default limit is 40 rounds; the task has 30 steps.
    run = asyncio.create_task(agent.run("Do the task."))
    if args.stop_after:
        await asyncio.sleep(args.stop_after)
        if not run.done():
            note("cancel requested")
            run.cancel()
    try:
        result = await run
        note(f"agent finished: {result.text}")
    except asyncio.CancelledError:
        note("agent cancelled")


if __name__ == "__main__":
    asyncio.run(main())
