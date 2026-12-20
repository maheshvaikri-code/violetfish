# LangGraph under VioletFish

An unmodified LangGraph agent, run under `vf killhook run`, then held, reset and killed. Beside it, the same agent stopped by LangGraph's own mechanism, to show the difference.

| | |
| --- | --- |
| Versions (pinned in `requirements.txt`) | `langgraph` 1.3.5, `langchain` 1.7.0 (for `create_agent`), `langchain-core` 1.9.5, `langchain-openai` 1.8.11 |
| Checked | 20 December 2026 |
| Model | `../stub-model/stub_model.py`, a stand-in for an OpenAI-compatible model. No provider's key is used |

## The agent

`app.py` is LangChain's `create_agent` with one tool, `work_step`. LangGraph v1 deprecates `create_react_agent` in favour of `create_agent`. The model is `ChatOpenAI`, which takes its key and base URL from `OPENAI_API_KEY` and `OPENAI_BASE_URL`.

The stub model asks for 30 steps. Each step's tool starts a helper process and returns after half a second, as a tool that starts a build, a test run or a server does. Each helper writes ten ticks to the progress file over 3 seconds. Nothing in `app.py` knows about VioletFish.

## How LangGraph stops a run

Read on 20 December 2026, from docs.langchain.com and the API reference:

| Mechanism | What it stops | Source |
| --- | --- | --- |
| Graceful drain: `RunControl().request_drain()`, with `control=` on `invoke` (langgraph ≥ 1.2) | The run, at the next step boundary, with a checkpoint saved. "Drain is cooperative and operates between supersteps, never preempting work that is already running." "`request_drain()` does not cancel running asyncio tasks or kill threads." | [Fault tolerance: graceful shutdown](https://docs.langchain.com/oss/python/langgraph/fault-tolerance#graceful-shutdown) |
| `interrupt()`, `interrupt_before` / `interrupt_after` | A pause at a point the node's own code chooses, or at node boundaries. Needs a checkpointer | [Interrupts](https://docs.langchain.com/oss/python/langgraph/interrupts) |
| `recursion_limit` | The run, after that many steps, with `GraphRecursionError` | [Graph API: recursion limit](https://docs.langchain.com/oss/python/langgraph/graph-api) |
| Node `timeout=` / `TimeoutPolicy`, and `step_timeout` | An async node in flight. A sync node is not stopped: "sync Python execution cannot be safely canceled in-process" | [Fault tolerance: timeouts](https://docs.langchain.com/oss/python/langgraph/fault-tolerance#timeouts); [`Pregel.step_timeout`](https://reference.langchain.com/python/langgraph/pregel/main/Pregel/step_timeout) |
| Call-limit middleware (`ModelCallLimitMiddleware`, `ToolCallLimitMiddleware`) | The agent, between calls | [Built-in middleware](https://docs.langchain.com/oss/python/langchain/middleware/built-in) |
| Agent Server: `runs.cancel(..., action="interrupt" or "rollback")` | "stops the worker executing the run". The docs do not say what happens to a model or tool call already in flight | [Cancel a run](https://docs.langchain.com/langsmith/cancel-run) |

Each of these runs inside the process it stops, and acts on the graph. None of them reaches a process the agent's tools started.

## What the demo shows

`sh ../demo.sh .` runs it twice. CI runs the same, in `.github/workflows/examples.yml`.

1. **LangGraph's drain**, with `app.py --stop-after 3` and no VioletFish. The graph stops at the next step boundary, within about 50 ms here, and the app exits. **The helpers its tools started go on writing for up to 3 seconds after the app has exited:** LangGraph stopped the graph, not what the graph had started.
2. **Under VioletFish**, `vf killhook run` with the model key held by the proxy (`--key-env OPENAI_API_KEY`), so that the agent has only a placeholder:
   - **hold:** no line is written for 2 seconds, by the agent or by any helper. Every process of the run is stopped at once;
   - **reset:** it goes on where it was;
   - **kill:** no line is written after it. The agent and every helper are gone, and the run's name is latched as killed, so the run cannot be reset (D-23: killing a run does not block a new run of the same agent; killing the agent's name does);
   - **report:** `vf killhook report` shows the kill, as observed by the supervisor.

The demo fails if any of this does not happen, and if the model key appears in the output.

## Run it yourself

On Linux with Landlock (kernel 6.12 or later), with `vf` built from this repository:

```sh
cd examples/langgraph
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt
sh ../demo.sh .
```
