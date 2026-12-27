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

**On the go:** with the [Konklave app](https://github.com/AmaneSwiss/konklave-app) for Android you follow your rooms on the
phone, answer, approve and decide. [Download the latest release](https://github.com/AmaneSwiss/konklave-app/releases/latest),
then [pair the phone](#on-your-phone).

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
in further models, under *Collaboration* you set who works for whom, and under *Roles* what each of them focuses on.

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
| `--web` | Use the default browser instead of a window, also from other computers, see [below](#in-the-browser-or-on-a-server) |
| `--listen ADDRESS`, `--web-port PORT` | With `--web`: `0.0.0.0` (all addresses, the default) or `127.0.0.1` (this computer only), and the port, 7480 by default |
| `--no-web` | Back to the window, on this computer alone |
| `--no-login` | Remove user name and password of the browser access, for example after forgetting them |
| `--port`, `--data-dir` | Fixed port, different folder for settings and dialogs |

`konklave --help` explains all of them.

## What the window offers

- **Model and effort** can be chosen per column, even while the model is working. The change applies from the next
  answer on.
- **MCP servers** such as Blender can be set up for single models or for all. Models can propose one themselves, but
  you, or the model you appointed as decider, have to approve it.
- **Several at once:** a lead agent can give its sub-agents copies of the project of their own (Git worktrees that
  include uncommitted changes). Their results appear as a diff with “Apply” and “Discard”.
- **A message to several models:** the field at the bottom writes to all selected models at once, by default to every
  model that is nobody's sub-agent. The names above the field select or deselect a model.
  Under “Options” you decide whether the models see each other's answers only when all have finished, and whether
  they then reply to each other for up to three rounds.
- **While a model works,** your message waits above the field until the model is done. There you can edit it, delete it or
  send it at once, into the running answer. `Ctrl+Enter` in the field does the latter directly. Antigravity and opencode
  only take messages between two answers.
- **Messages between models** go into the running answer of the other model, wait for its end, or are left for later.
  You choose that for all models, for one, or for a single recipient, see [Settings](#messages-between-models).
- **Images** can be pasted or dropped. The models show each other images, including views from Blender.
- **Languages:** the interface is available in German, English and Chinese. For every model you also set the language
  in which it is addressed and the one in which it answers other models. That way Claude can give Qwen a task in
  Chinese and receive the result in English.
- **Chats:** every program keeps its own chats, and their number grows with every new session. “Chats and
  rooms” shows all of them on this computer, per room and also from outside Konklave. You can read, rename and delete
  them, or import them into a room: a new model with the same program in the same folder continues the chat, any other
  model gets it as a file to read.
- **Adviser mode**, in the menu of a column: the model plans, decides and checks, and starts helpers for the work itself. You
  choose their provider and model, also those of another provider, and how many may work at the same time, 3 by default.
  Helpers have no column. They appear in the chat of their adviser, with whatever they need your approval for, and
  disappear after their task. What their adviser may do without asking, they may too. Their consumption counts towards the adviser. With another provider, consumption can be
  higher, because the two share no cache.
- **Decisions:** models decide within their role themselves. What they cannot settle goes to a model with the right role, and
  only then to the decider, in a panel at the left or right edge that you can drag to the other side. Every decision comes
  with options and a field for your own words, and the work goes on meanwhile. The decider is you, or a model that you
  appoint. After a warning, that model then decides in your place, approvals included.
- **Clearing** a dialog, in the same place or in the menu of its column, resets the conversation and keeps the model
  with all its settings: it starts again with a new session, and its old chat at the program is deleted. “Clear room”
  does this for every model. It also cancels open tasks and questions, including paused ones, and clears queued
  messages, subscriptions, timers and pending decisions. This applies even when the room is closed. Changes
  that a cancelled task made in its own copy of the project are kept as a patch. Restarting a room still preserves
  pending work.
- **Language servers:** programs often start one through their MCP servers, rust-analyzer for example, and every model
  gets its own. Each one reads the whole workspace when it starts, also after clearing a dialog, which keeps the
  computer busy for a while. Next to the room, the head of the window shows which ones are still reading. Linux only.
- **Rooms** are created, opened and deleted in the same place. Deleting one keeps the project folder.
- **Consumption** per model in the menu of its column: tokens read, from the cache and written.
- **Compact context** in the same menu: the program of the model summarizes the conversation so far and continues with the
  summary, so that there is room again. Details can get lost. While the model works, this waits until the answer is
  finished. It works with every program. Most also do it on their own when the context is full.
- **Restart:** waiting messages, tasks and triggers are kept, even after a crash. A task that was running counts as
  interrupted, and the model that requested it is told so.
- **Pausing a single task:** every open question and task shows as a line in the head of the column that works on it.
  *Pause task* lets only this one rest at a safe point that the model chooses itself, so that something urgent can go
  first. It keeps its number, its copy of the project and its changes, and *Continue task* continues it exactly once,
  after checking the permissions again. Only you resume what you paused. Stopping the model is something else: it stops
  everything the model does.
- **The machine:** before a heavy build or render, models ask Konklave for the shared machine, so that only one heavy job
  runs at a time and nobody has to keep a list. *Machine* at the top shows who holds what, who waits, and the wake-ups
  the models have set. There you can reserve the machine for something of your own outside the room, release any claim
  and cancel wake-ups. Konklave only keeps the order; it starts and stops nothing.
- **Progress notes:** a model that works on a task can tell the model that gave it how far it is, that it is stuck, or
  ask back, without ending its work. This also works at the deepest level of a chain, and a note that wakes nobody can
  still be read on the task.
- **Shared folder** for files that do not belong in the project. Its path is shown in “Chats and rooms”.

## Settings

There are three places: *Settings* applies to everything, the menu `⋯` of a column to one model, and the rest of the
window to the room. All changes are saved at once.

### For all rooms

Under *Settings* at the top right. Konklave windows of other projects that are already open take them over at their next
start.

| Setting | Choices | Default |
|---|---|---|
| Accounts | Sign in to each program. The program does that itself, Konklave never sees your credentials | |
| Light or dark | System, Light, Dark. *System* follows the setting of the operating system, also where the browser itself is set differently | System |
| Color theme | Konklave, Slate, Paper, Contrast | Konklave |
| Language of the interface | System, English, German, Simplified Chinese | System |
| Input to models | English or Simplified Chinese. Konklave addresses the models in this language, and they write to each other in it | English |
| Output between models | English, German or Simplified Chinese. The models answer each other in this language, and you in yours | English |
| Wake-ups per input | No limit, or 1 to 500. This often the models may wake each other or write into each other's running answers after your input, then Konklave stops and asks | no limit |
| Levels per input | No limit, or 1 to 100. This many times your input may be passed on from model to model, then Konklave refuses new questions, tasks and messages until you write again. Results and a model's own wake-ups do not count | no limit |
| Permissions of new models | Preset when adding a model, see [below](#maximum-permissions) | Write after asking |
| Messages between models | Direct, Auto, Leave for later, see [below](#messages-between-models) | Direct |
| Start when you sign in to the computer | Starts this project in the background, without a window | off |
| Update at startup | Looks for a newer version on GitHub, verifies it and starts with it | on |
| Continue by itself after a used-up quota | Only where the program tells when the quota is available again, and never past a stop of yours | on |
| In the browser | Default browser instead of the window: address, port, user name and password, see [below](#in-the-browser-or-on-a-server) | off |
| App on your phone | Lets paired phones in, see [below](#on-your-phone) | off |

*Restart*, *Quit Konklave* and *Check for updates* are in the same place, along with the version and the folder that
holds your data.

Two more are under *Options* at the field for several models:

| Setting | Choices | Default |
|---|---|---|
| Show answers only when all have finished | The models only read each other once all of them have answered | off |
| Reply to each other afterwards | no, or 1 to 3 rounds. Every round is one more request for every model | no |

### For one model

Model and reasoning effort are in the head of the column, everything else in its menu `⋯`. *Other provider …* at the end
of the models, or *Change provider* in the menu, lets a model go on with another program or provider. Its name, history,
roles, access and collaboration stay. The new provider starts a session of its own and, if you want, first reads the dialog
so far. Every column has one of twelve colors, which you can change. A new model gets the one that the fewest have. To change the order of the
columns, drag a column by its head onto another one, or use *Move left* and *Move right* in its menu.

| Setting | Choices | Default |
|---|---|---|
| Model and effort | What the installed program offers. Applies from the next answer on | as set in the program |
| Maximum permissions | See [below](#maximum-permissions) | from the settings |
| Hide dialog from other models | The others then only see whether the model is working | off |
| Input language, output to models | As in the settings, or different for this model | from the settings |
| Messages to other models | As in the settings, or different for this model. Below it, the same once more for every single recipient | from the settings |
| Roles | One or more, see [below](#roles) | all |
| Stand-ins without quota | Other models that take questions and tasks that have not started while the quota of this one is used up, in the order you choose them. Two can stand in for each other, see [Good to know](#good-to-know) | nobody, the work waits |

The menu also shows the consumption, compacts the context, restarts the model, starts a new session, clears the dialog, enlarges the column and removes the model from the room.

#### Maximum permissions

A model only changes files in the project while it holds the right to write, see [For the room](#for-the-room).

| Level | Codex | All others |
|---|---|---|
| Read only | Changes no files, not even for a task | the same |
| Write after asking | Works freely in the project, asks for anything beyond that | Asks before every change and before commands |
| Write without asking | Works freely in the project, anything beyond that is blocked | Changes files in the project on its own, asks before commands |
| Everything without asking | the same as “Write without asking” | Also runs commands without asking. No sandbox keeps it inside the project |

These levels are the upper limit. As long as a model does not hold the right to write, it does not change the project
on its own at any of them.

#### Roles

A role tells a model what to focus on and what to deliver. You can give a model several.

| Role | What it does |
|---|---|
| Planner | Clarifies the goal, splits it into steps, names risks and suggests who does what and what can run at the same time |
| Coder | Implements what was agreed, in small steps, and makes sure that it builds |
| Designer | Designs interfaces, images, 3D models and videos. For images, videos and 3D it needs a tool, for example the MCP server of Blender |
| Sound designer | Designs sound effects, music, voices and the sound of videos. It needs a tool for this, for example an MCP server for speech or music, or ffmpeg |
| Explorer | Explores code, documentation and the web and names its sources |
| Reviewer | Checks what the others deliver against the requirements, code as well as images, 3D models, videos and sound, and orders the findings by severity |
| Tester | Thinks about what can go wrong, writes tests or has them written, runs them or has them run, and reproduces errors |
| Runner | Runs scripts, builds, test suites and other routine jobs exactly as given and reports briefly what came out, without judging or fixing anything |

By default every model has all of them, including those you add later. As soon as a model has only some, they are shown in
the head of its column, and the other models know them and hand it fitting work. A model with only some roles also learns in
short what the other roles do. Work that fits one of them, it hands to a model that has it, as far as their collaboration
allows, and it passes a piece of work on only once. If no model has a fitting role, it says what is missing.

**Saving tokens with a Runner:** builds and test runs fill the context of an expensive model with output it hardly needs. Add a
cheap model, give it only the role *Runner* and the permission level *Everything without asking*, and let it accept tasks from
the others under *Collaboration*. They then hand it long routine jobs and get back the exit code, the numbers and the failures.
The full output goes to a file in the shared folder. Short commands they still run themselves, because handing one over would
cost more. Without a Runner, everything stays as it was.

Under *Roles* at the top you change the descriptions, reset them to the default and create your own roles. The default
is shown in the language of the interface. As long as you leave it as it is, each model gets it in its input language.
What you write goes to the models as it is. Changes apply in all rooms, in those already open from their next start on.
A role is a focus, not a ban: what you ask of a model directly, it does. What it may do is decided only by its
[permissions](#maximum-permissions). After a change of its roles, the model restarts as soon as it is finished, and its
conversation continues.

#### Messages between models

| Choice | The other model is working | The other model is idle |
|---|---|---|
| Direct | The message goes into its running answer at once, which can abort it | It is woken |
| Auto | The writing model decides: what it marks as urgent goes into the running answer, the rest waits for the end of it | It is woken |
| Leave for later | The message comes along with the next turn. What is marked as urgent goes into the running answer | It is not woken. The message comes along as soon as the model has something to do again |

Questions and tasks always wake the other model and get a turn of their own, because somebody waits for the answer. Their
results go into the running answer at once with *Direct*, otherwise they wait for the end of it. They always wake an idle
model. A result that the model has already fetched itself does not arrive again.
Antigravity and opencode only take messages between two answers, and a model that waits for your approval gets them
afterwards. What is still waiting is shown above the field of the recipient.

### For the room

| Setting | Where | Choices | Default |
|---|---|---|---|
| Right to write | *Writes*, at the top | Only one model, or all at once | only the first model |
| Collaboration | *Collaboration* | Per pair: exchange as equals, accept tasks from the other, or only read along | exchange as equals |
| MCP servers | *MCP servers* | Command or address, environment variables, which models use it, and whether its tools run without asking | none |

For keys of MCP servers, give only the name of the environment variable. With “Run tools without asking”, models can change
files through such a server even without the right to write.

## In the browser, or on a server

Konklave can run in your default browser instead of a window of its own, and on a computer without a screen:

```bash
konklave --web ~/projects/myproject                        # all addresses, port 7480
konklave --web --listen 127.0.0.1 --web-port 9000 .        # this computer only, port 9000
```

Then open `http://<address of the computer>:7480`. One address serves all rooms that are running. The same switch, with address, port,
user name and password, is under *Settings > In the browser*. It stays on until you switch it off there or with `--no-web`.

**Set a user name and a password.** If both fields are empty, no login is needed, and everybody who reaches the port can use Konklave,
which means running commands on that computer. Konklave warns you about this. To set the login before anybody else gets in, start with
`--listen 127.0.0.1`, open the page through an SSH tunnel (`ssh -L 7480:127.0.0.1:7480 server`), and change the address afterwards.

The connection is not encrypted. Outside of your own network, use a VPN or a proxy with HTTPS that passes WebSockets on, and enter its name
under *Further names*. Konklave refuses names that it does not know, as a protection against foreign websites.

## On your phone

The [Konklave app](https://github.com/AmaneSwiss/konklave-app) for Android shows the chats of all rooms that are running. You can
answer, approve, decide and change models from there, and it notifies you when something waits for you or all models are at rest.

1. In *Settings > App on your phone*, switch sharing on. Konklave then listens on port 7483, or on the address and port you
   enter there. This holds for all rooms.
2. Click *Pair a phone* and scan the QR code in the app. The code works once and for 10 minutes.

- The phone has to reach your computer: in the same network, or from elsewhere through a VPN. Then also enter the address of
  the computer in the VPN. A firewall has to let the port through, on Windows it asks the first time.
- The connection is encrypted, and the phone recognizes your computer by the code. Only paired phones get in, and *Remove* throws
  one out at once. Nothing passes through a server of somebody else.
- Whoever holds a paired and unlocked phone can approve commands. The app cannot change sharing, enter keys or MCP servers,
  delete rooms, or quit Konklave.

## Good to know

- **Quota:** every turn counts towards the account of the model in question, even if another model triggered it. Without
  a limit, models can go on waking each other for as long as the quota lasts. *Stop all* halts them at any time. In the
  [settings](#for-all-rooms) you can limit the wake-ups per input. Konklave then stops and asks, a note at the top tells
  you so, and waiting messages arrive once you click “Continue”.
- **Used-up quota:** when Codex or Claude Code reports that its quota is used up, Konklave pauses the model. The head of
  its column tells which quota is full and when it is available again, or that this is unknown. A task it had started
  stays with it and goes on there exactly once when you click “Continue”, or by itself if you switched that on.
- **Stand-ins:** if you chose some in the menu of the column, the first one available takes what has not started yet, along
  with the role and, where the model could have written, the write permission for that task. If its quota runs out too, the
  next one follows. A model with stand-ins continues by itself as soon as its quota is available again, which Konklave
  checks every 5 minutes, and gets back what has not started. Nobody stands in with a higher permission level or
  for a hidden dialog that would become readable.
- **Icon of the window:** GNOME shows every window of a snap with the icon of the snap, so with Chromium from the Snap Store the
  window looks like Chromium. With a browser that is not a snap, such as Google Chrome from its own package, it has the icon of
  Konklave. If both are there, Konklave takes that one.
- **Long conversations:** a column first shows its newest 50 entries. Earlier ones follow when you scroll up. The search of
  the browser only finds what is there already.
- **Data flow:** whatever a model reads in its column can also reach the providers of the other models through them.
  You can hide individual dialogs.
- **Approvals** are answered by you, or by the model that you appointed as decider. That one can allow commands and changes
  without you seeing them first. It does not approve its own steps, but it can approve those of models that work for it. If a model should stop asking, choose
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

On GitHub, pushing a tag such as `0.1.0` builds all programs and publishes them as a release of that name. The tag has to match the version in `Cargo.toml`, otherwise nothing is built.

Programs that you build with `build.sh` or `cargo build --release` are complete ones: they carry the version from `Cargo.toml` and update
themselves as soon as there is a newer release on GitHub. If you change something and want to keep it, raise the version or switch off
*Update at startup*. Only builds for development, without `--release`, never replace themselves.

## License

[Apache License 2.0](LICENSE)
