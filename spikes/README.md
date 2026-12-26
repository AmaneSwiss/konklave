# Feasibility tests

Throwaway code from phase 0. It proves what [docs/02](../docs/02-harness-anbindung.md) (in German) claims about the
harnesses. Every run uses a little quota of the accounts involved. Today `tests/e2e_real.mjs` checks the real thing.

Results from 2026-12-16 with Claude Code 2.1.337 and Codex CLI 0.177.4.

## `bridge_spike.py CASE`

A small MCP server and both harnesses, Python standard library only.

| Case | Question | Result |
|---|---|---|
| `claude-asks-codex` | Can Claude get an answer from Codex over MCP? | yes |
| `codex-asks-claude` | And the other way round? | yes |
| `blocking` | Do MCP calls survive 90 s of waiting? | yes, with both |
| `approval` | Do approvals from Claude reach the hub? | yes, both denying and allowing |
| `codex-approval` | Do approvals from Codex reach the hub? | yes. Nothing was written after the denial |
| `steer` | Does Codex accept a message in the middle of a turn? | yes |
| `claude-midturn` | And Claude? | yes, there is still one combined result |
| `claude-interrupt` | Is the session still usable after stopping? | yes |
| `cycle` | What happens if both wait for each other? | Deadlock, no answer even after 45 s. The hub has to prevent this |
| `live` | Can Claude read along while Codex is writing, and step in? | yes. Codex stopped mid-sentence and followed the message |
| `wake` | Can the hub wake an idle model? | yes. Claude corrected the result from Codex and woke it |

## `claude_permission_rules.py`

Does Claude ask the hub if the user has already allowed `Write`?

| Start | Hub asked | Written |
|---|---|---|
| without a rule | yes | no |
| `allow` in the settings | **no** | **yes** |
| `--allowedTools Write` | **no** | **yes** |
| `--allowedTools Write` and an `ask` rule | yes | no |

That is why Konklave passes the `ask` rule at startup.
