# Examples

Unmodified agents built with common frameworks, run under VioletFish. Each one is shown beside the framework's own way of stopping a run, so the difference can be seen:

| Example | Framework | Its own stop, in the demo |
| --- | --- | --- |
| [`langgraph/`](langgraph/) | LangGraph 1.3.5 with LangChain's `create_agent` | Graceful drain (`RunControl.request_drain()`) |
| [`agent-framework/`](agent-framework/) | Microsoft Agent Framework 1.29.0 | Cancelling the task that runs `agent.run()` |

Each framework's own stop acts inside the agent's process, on the agent's loop. In both demos the processes the agent's tools started go on after it. VioletFish acts from outside, on every process of the run:
- a hold stops them all at once, and a reset lets them go on;
- a kill ends them all and latches the run's name;
- each order is reported as observed.

| File | What it is |
| --- | --- |
| `stub-model/stub_model.py` | An OpenAI-compatible model stand-in, standard library only. It asks the agent's tool for 30 steps, then answers. It checks its own random key, so a call made with VioletFish's placeholder is refused |
| `demo.sh <example>` | Runs an example both ways and fails if either does not behave as its README says. CI runs it for each example (`.github/workflows/examples.yml`) |

The framework versions are pinned in each `requirements.txt`, with the date they were checked in the README. A new version is taken only by changing the pin, and CI then runs the example against it.

Not here: Temporal and A2A, which need grants and remote kill hooks; and a tool that honours the commit check.
