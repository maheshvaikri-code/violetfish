# Microsoft Agent Framework under VioletFish

An unmodified Microsoft Agent Framework agent, run under `vf killhook run`, then held, reset and killed. Beside it, the same agent stopped by the framework's own mechanism, to show the difference.

| | |
| --- | --- |
| Versions (pinned in `requirements.txt`) | `agent-framework-core` 1.29.0, `agent-framework-openai` 1.19.1 |
| Checked | 20 December 2026 |
| Model | `../stub-model/stub_model.py`, a stand-in for an OpenAI-compatible model. No provider's key is used |

## The agent

`app.py` is an `Agent` with one tool, `work_step`. Its client is `OpenAIChatCompletionClient`, which takes its key and base URL from `OPENAI_API_KEY` and `OPENAI_BASE_URL`. It is the Chat Completions client: `OpenAIChatClient` uses the Responses API instead. `ChatAgent` was renamed `Agent` in the current releases.

The stub model asks for 30 steps. Each step's tool starts a helper process and returns after half a second, as a tool that starts a build, a test run or a server does. Each helper writes ten ticks to the progress file over 3 seconds. Nothing in `app.py` knows about VioletFish.

## How the framework stops a run

Read on 20 December 2026, from learn.microsoft.com and the repository at `4374a948` (the Python docs on Learn do not cover stopping a run):

| Mechanism | What it stops | Source |
| --- | --- | --- |
| Cancelling the asyncio task that runs `agent.run()` | The run, from outside: `CancelledError` goes into the awaited model call or async tool. A sync tool runs in a worker thread and is not interrupted. `Agent.run` takes no cancellation token and no timeout. Cancelling "can leave the session or the service conversation in a failed state" | Sample `python/samples/02-agents/chat_client/chat_response_cancellation.py`; `MiddlewareTermination` docstring in `python/packages/core/agent_framework/_middleware.py` |
| `MiddlewareTermination` / `MiddlewareFailure` from middleware | The run, at a middleware checkpoint. "a synchronous tool body already executing in a worker thread cannot be interrupted" | [Middleware](https://learn.microsoft.com/en-us/agent-framework/concepts/agents/middleware/); `_middleware.py` |
| `function_invocation_configuration` limits (`max_iterations`, `max_function_calls`, `max_duration_seconds`) | The tool loop, "checked after each model-requested batch of tool calls" | [Function tools](https://learn.microsoft.com/en-us/agent-framework/agents/tools/function-tools) |
| Tool approval (`approval_mode="always_require"`) | A tool, before it runs | [Tool approval](https://learn.microsoft.com/en-us/agent-framework/agents/tools/tool-approval) |
| Workflows: cancelling the task that runs `workflow.run()`, `max_iterations`, orchestration termination conditions | The workflow, in flight or between steps | Sample `python/samples/03-workflows/control-flow/workflow_cancellation.py`; [Group chat](https://learn.microsoft.com/en-us/agent-framework/workflows/orchestrations/group-chat) |

Each of these runs inside the process it stops, and acts on the agent's loop. None of them reaches a process the agent's tools started.

## What the demo shows

`sh ../demo.sh .` runs it twice. CI runs the same, in `.github/workflows/examples.yml`.

1. **Cancelling the run**, with `app.py --stop-after 3` and no VioletFish. The task is cancelled and the app exits. **The helpers its tools started go on writing for up to 3 seconds after the app has exited:** the framework stopped its loop, not what the loop had started.
2. **Under VioletFish**, `vf killhook run` with the model key held by the proxy (`--key-env OPENAI_API_KEY`), so that the agent has only a placeholder:
   - **hold:** no line is written for 2 seconds, by the agent or by any helper. Every process of the run is stopped at once;
   - **reset:** it goes on where it was;
   - **kill:** no line is written after it. The agent and every helper are gone, and the run's name is latched as killed, so the run cannot be reset (D-23: killing a run does not block a new run of the same agent; killing the agent's name does);
   - **report:** `vf killhook report` shows the kill, as observed by the supervisor.

The demo fails if any of this does not happen, and if the model key appears in the output.

## Run it yourself

On Linux with Landlock (kernel 6.12 or later), with `vf` built from this repository:

```sh
cd examples/agent-framework
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt
sh ../demo.sh .
```
