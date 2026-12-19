# Konklave

[![Release](https://img.shields.io/github/v/release/AmaneSwiss/konklave?logo=github&style=for-the-badge)](https://github.com/AmaneSwiss/konklave/releases/latest)
[![Build Status](https://img.shields.io/github/actions/workflow/status/AmaneSwiss/konklave/build-and-release.yml?logo=github&style=for-the-badge)](https://github.com/AmaneSwiss/konklave/actions/workflows/build-and-release.yml)
[![License](https://img.shields.io/github/license/AmaneSwiss/konklave?logo=apache&style=for-the-badge)](LICENSE)

Several AI models in one window that see, ask, task and wake each other.

Every model has its own chat column and can read the dialogs of the others, even while they are still writing. You
decide who works as an equal and who works for whom, who may write in your project, and what needs your approval.

Konklave uses the programs you already have, with your own sign-in: **Claude Code**, **Codex**, **Antigravity**,
**opencode** and **Abacus.AI**. Through the Abacus CLI you can also connect any OpenAI-compatible endpoint, such as
DeepSeek, OpenRouter, Strata, Ollama or LM Studio.

```text
┌────────────── Window ──────────────┐
│  claude        │  codex            │
│  Chat          │  Chat             │
└───────┬────────┴────────┬──────────┘
        └────── Hub ──────┘
    starts, wakes, stops, stores
         │                │
    Claude Code         Codex      unmodified programs,
         │                │        their own sign-in
         └── MCP server ──┘
     read, watch, ask, delegate
```

![Konklave room in dark mode showing two models claude and codex](konklave.png)

## Requirements

- Linux, Windows or macOS 12 and newer, each on amd64 or arm64. On macOS, Konklave has not been tested with real models
  yet
- At least one of the programs you want to use:

| For | You need |
|---|---|
| Claude Code, Codex | `claude` or `codex`. Their extensions for VS Code are enough |
| Antigravity | its CLI `agy`. The desktop app alone is not enough |
| opencode | `opencode`, with the models you set up there |
| Abacus.AI and your own endpoints | the Abacus CLI `abacusai`. On Windows, the one inside AbacusAI Desktop is enough |

- Recommended: Chromium, Chrome, Brave or Edge. Konklave then gets a window of its own, otherwise it opens in your
  default browser
- Optional: Git 2.40 or newer, if several models should work on copies of the project at the same time

## Installation

Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/linux.sh | bash
```

macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/darwin.sh | bash
```

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/windows.ps1 | iex
```

The command downloads the latest release and verifies its checksum. No administrator rights are needed. To update by hand,
run it again.

| System | Program | Available as `konklave` through | Settings and dialogs |
|---|---|---|---|
| Linux | `~/.local/konklave/` | link in `~/.local/bin` | `~/.local/share/konklave/` |
| macOS | `~/Library/Application Support/konklave/` | link in `~/.local/bin` | `~/.local/share/konklave/` |
| Windows | `%APPDATA%\konklave\` | entry in the user's `PATH` | `%LOCALAPPDATA%\konklave\` |

## Getting started

Start Konklave with the folder of your project:

```bash
konklave ~/projects/myproject
```

The window opens, and the terminal is free again. The first start creates `claude` and `codex` as equals, and only
`claude` may write. If a program is not signed in yet, do that under *Settings > Accounts*. With *Add model* you bring
in further models, and under *Roles* you set who works for whom.

**Closing the window does not stop Konklave.** To open it again, use the icon in the notification area (Linux and
Windows) or run the same command once more. To stop it, choose *Quit Konklave* in the menu of the icon or in the settings,
or run `konklave --stop ~/projects/myproject`.

Konklave remembers models, roles and dialogs per project folder and continues there at the next start. Without a folder,
`konklave` opens the room you used last, and the very first time the current folder. For the current folder, run `konklave .`.

To look around without using any quota, start it with simulated models:

```bash
konklave /tmp --agent a=sim --agent b=sim
```

### Options

| Option | Effect |
|---|---|
| `--stop` | Stop the Konklave that runs this project |
| `--no-open` | Start without opening the window |
| `--no-update` | Do not look for a newer version at this start |
| `--no-daemon` | Stay in the terminal and show address and messages there. Ctrl+C stops it |
| `--agent NAME=PROGRAM[:MODEL][@EFFORT]` | Other models for a new project, can be repeated, for example `--agent reviewer=codex:gpt-6-luna@low` |
| `--port`, `--data-dir` | Fixed port, different folder for settings and dialogs |

`konklave --help` explains all of them.

## What the window offers

- **Model and effort** can be chosen per column, even while the model is working. The change applies from the next
  answer on.
- **MCP servers** such as Blender can be set up for single models or for all. Models can propose one themselves, but
  you have to approve it.
- **Several at once:** a lead agent can give its sub-agents copies of the project of their own (Git worktrees that
  include uncommitted changes). Their results appear as a diff with “Apply” and “Discard”.
- **A message to several models:** the field at the bottom writes to all selected models at once, by default to every
  model that is nobody's sub-agent. The names above the field select or deselect a model.
  Under “Options” you decide whether the models see each other's answers only when all have finished, and whether
  they then reply to each other for up to three rounds.
- **While a model works,** your message waits above the field until the model is done. There you can edit it, delete it or
  send it at once, into the running answer. `Ctrl+Enter` in the field does the latter directly. Antigravity and opencode
  only take messages between two answers.
- **Images** can be pasted or dropped. The models show each other images, including views from Blender.
- **Languages:** the interface is available in German, English and Chinese. For every model you also set the language
  in which it is addressed and the one in which it answers other models. That way Claude can give Qwen a task in
  Chinese and receive the result in English.
- **Settings:** light, dark or like the system, four color themes, wake-ups per input, access level of new models.
- **Chats:** every program keeps its own chats, and their number grows with every new session. “Chats and
  rooms” shows all of them on this computer, per room and also from outside Konklave. You can read, rename and delete
  them, or import them into a room: a new model with the same program in the same folder continues the chat, any other
  model gets it as a file to read.
- **Rooms** are created, opened and deleted in the same place. Deleting one keeps the project folder.
- **Consumption** per model in the menu of its column: tokens read, from the cache and written.
- **Restart:** waiting messages, tasks and triggers are kept, even after a crash. A task that was running counts as
  interrupted, and the model that requested it is told so.
- **Shared folder** for files that do not belong in the project. Its path is shown in “Chats and rooms”.

## Good to know

- **Quota:** every turn counts towards the account of the model in question, even if another model triggered it. After
  30 wake-ups per input Konklave stops and asks. You can change the number.
- **Data flow:** whatever a model reads in its column can also reach the providers of the other models through them.
  You can hide individual dialogs.
- **Approvals** are only ever answered by you, never by another model. If a model should stop asking, choose
  “Everything without asking” under “Maximum permissions” in the menu of its column. While it holds the right to write,
  it then also runs commands unseen. Codex stays in its sandbox, but nothing confines the others to the project.
- **API keys:** for your own endpoints, Konklave remembers address and key when you add the model. They are in
  `endpoints.json` next to the settings, unencrypted and readable only by your user. *Reset to default* in the form
  deletes them. The key is only sent to the address you entered it for. A model that runs on this endpoint and may
  execute commands could read it, though.
- **Updates:** at every start, Konklave looks for a newer version on GitHub, verifies its checksum and continues with it.
  If that fails, for example without a network, the current version starts. You can turn this off in the settings.

### If something does not work

Konklave writes its messages to the log of the operating system:

| System | Where |
|---|---|
| Linux | `journalctl -t konklave` |
| macOS | `log show --last 1h --predicate 'process BEGINSWITH "konklave"'` |
| Windows | Event Viewer, *Windows Logs > Application*, source `konklave` |

With `--no-daemon` they appear in the terminal instead. On a Linux without systemd they are in `background.log`, in the
folder of the project under `~/.local/share/konklave/rooms/`.

## Uninstalling

Stop Konklave first.

Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/linux.sh | bash -s -- --uninstall
```

macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/darwin.sh | bash -s -- --uninstall
```

Windows, in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/windows.ps1))) --uninstall
```

This removes the program and its link or `PATH` entry. The script then asks whether to delete your settings, stored API
keys and dialogs as well. They are kept unless you answer with yes.

## Development

Konklave is written in Rust, 1.89 or newer. To run it from source:

```bash
cargo build
./target/debug/konklave ~/projects/myproject
```

`build.sh` builds the programs for release into `dist/`. It needs `rustup` and Python 3 with `venv`, and downloads Zig,
which compiles for the other systems, to `target/tools/`:

```bash
./build.sh                 # all six: linux, darwin, windows, each for amd64 and arm64
./build.sh linux-amd64     # just one
```

The version is set in `Cargo.toml` and nowhere else. `build.sh` updates `Cargo.lock` to match, commit both together.

On GitHub, pushing a tag such as `0.1.0` builds all programs and publishes them as a release of that name. The tag has to match the version in `Cargo.toml`, otherwise nothing is built. Programs you built yourself never update themselves.

## License

[Apache License 2.0](LICENSE)
