# Messages in English

What Konklave says to the human, except for the fixed texts of the window (`ui/lang/`). One section per
text, `{name}` is filled in by the program. Keys and variables are the same in all languages.

## agent.bad_name
The name may only contain a–z, 0–9 and -, at most 24 characters.

## agent.reserved
The name {name} is reserved.

## agent.exists
{name} already exists.

## agent.unknown
{name} does not exist.

## agent.down
{name} is not running. Restart the agent.

## agent.leaving
{name} is leaving the room.

## agent.not_created
The agent could not be created.

## agent.lost
The harness has exited.

## turn.removed
Agent removed

## turn.restarted
Restarted

## writer.read_only
{name} may only read. Change its permissions first.

## writer.busy
{name} is working with the right to write. Wait or stop {name}.

## advisor.nested
{name} works for {lead} itself and therefore cannot be an adviser as well.

## advisor.count
An adviser has 1 to {max} helpers.

## session.fresh
New session: {name} no longer knows the previous conversation.

## program.switched
Provider changed: {name} now runs with {program}, in a new session.

## color.unknown
There is no such color.

## input.empty
The message is empty.

## waiting.gone
This message is no longer waiting.

## waiting.halted
Everything is stopped. Choose “Continue” first.

## waiting.approval
{name} is waiting for an approval. Answer that one first.

## waiting.withdrawn
The last message during the turn did not reach {name}, and you deleted it.

## round.nobody
Select at least one model.

## roles.too_many
There can be at most {max} roles of your own.

## roles.bad_name
A role needs a name of at most {max} characters, without brackets, commas and colons.

## roles.bad_text
A role needs a description of at most {max} characters.

## roles.twice
The role “{name}” already exists.

## settings.replies
Models can reply to each other {max} times at most.

## approval.closing
{name} is shutting down. The approval is no longer needed.

## approval.closed
This approval is no longer open.

## choice.rejected
Selection not applied: {reason}

## limit.reached
The quota is used up. Waiting messages stay queued until you click “Continue”.

## budget.spent
Stopped: on this task the models have woken each other or written into running answers {limit} times without any input from you. “Continue” gives them a new budget.

## request.cancelled
{name} has cancelled no. {id}.

## provider.bad_id
The provider ID may only contain a–z, 0–9 and -.

## server.bad_name
The name of the MCP server may only contain a–z, 0–9 and -, and must not be konklave.

## server.no_target
An MCP server needs either a command or an address.

## server.secret
Give only the name for {name}. Konklave reads the value from the environment.

## server.from_environment
{name} from your environment

## server.token
Token from {name}

## server.users
For: {names}

## server.everyone
all models

## server.unknown
This server does not exist.

## address.credentials
The address must not contain credentials.

## address.invalid
“{url}” is not an address with http:// or https://.

## key.invalid
The key must not contain spaces or characters outside of ASCII.

## endpoint.not_saved
Address and key were not saved: {error}

## variable.invalid
Give the name of an environment variable, for example DEEPSEEK_API_KEY, not the key itself. Letters, digits and underscores (_) are allowed, but no digit at the beginning.

## relations.both
{agent} cannot be co-agent and sub-agent of {other} at the same time.

## relations.everyone
everyone

## relations.cycle
Tasks would run in a circle: {cycle}.

## image.missing
The image {id} does not exist.

## image.no_image
This is not an image in PNG, JPEG, WebP or GIF format.

## image.too_big
The image is larger than {size} MB.

## image.not_saved
The image could not be saved.

## image.damaged
The image data is damaged.

## file.missing
“{file}” does not exist.

## file.unreadable
“{file}” cannot be read.

## file.outside
“{file}” is neither in the project nor in the shared folder. If you mean the image from your last tool, use “last”. Otherwise put it into {shared} first.

## settings.wakes
The number of wake-ups must be between 1 and 500.

## settings.depth
The number of levels must be between 1 and 100.

## settings.not_saved
Not saved: {error}

## harness.unknown
Unknown harness “{name}”. Possible: {known}.

## harness.no_endpoint
{name} cannot use a custom endpoint.

## effort.fixed
The reasoning effort of {model} cannot be chosen.

## effort.unknown
{model} does not know “{effort}”, only {known}.

## effort.invalid
The reasoning effort “{effort}” does not apply to this model.

## effort.abacus
Abacus.AI has no separate reasoning effort. Choose a model with “High” or “XHigh” in its name instead.

## model.unknown
{program} does not know the model “{model}”.

## model.gone
The model does not exist.

## hub.closing
The hub is shutting down.

## hub.bad_command
Command not understood: {error}

## program.missing
“{program}” was not found. Is it installed?

## program.not_started
“{program}” could not be started. Is it installed?

## program.exited
{program} has exited ({reason})

## program.silent
The program does not answer.

## program.no_models
No answer to the question about models

## program.start_timeout
{program} does not answer at startup

## program.closed_output
output closed

## program.unknown_error
Unknown error

## program.resume_failed
The previous session cannot be continued

## program.no_thread
{program} did not name a thread ID

## program.no_approvals
Codex does not let the human decide on approvals. Konklave does not start it like this.

## codex.network
Network: {host} ({protocol})

## codex.until_turn_end
Valid until the end of this turn.

## codex.form_declined
An MCP server asks for details, Konklave has declined. {question}

## codex.without_turn
Denied, because no turn is running: {title}. {detail}

## codex.rerouted
OpenAI has rerouted this turn from {from} to {to}.

## codex.retry
Codex is trying again: {reason}

## codex.trouble
Disruption

## codex.answer_next
Answer with your next message.

## action.server
MCP server

## label.folder
Folder: {value}

## label.address
Address: {value}

## label.real_path
Actual location: {value}

## label.protected
Protected file: {value}

## endpoint.silent
{url} does not answer. Is the service running there?

## endpoint.denied
{url} denies access. Is the key correct?

## endpoint.no_models
{url} does not list any models: {reason}

## endpoint.no_list
The list is empty.

## template.claude
Anthropic, through your Claude account

## template.codex
OpenAI, through your ChatGPT account

## template.abacus
Gemini, Kimi, Grok, Qwen, DeepSeek and more, paid with credits

## template.deepseek
Directly at DeepSeek, with your own API key

## template.openrouter
Many providers through one API key

## template.strata
Your own server in the home network. After a break it first has to load the model

## template.local
Local models, free of charge

## template.custom.label
Custom endpoint

## template.custom
Anything that speaks the OpenAI interface

## template.sim.label
Simulation

## template.sim
For trying things out, without AI and without cost

## template.needs_abacus
This needs the Abacus CLI: “{program}” is missing.

## template.not_installed
Not installed: “{program}” is missing.

## template.blender
Blender must be running and the add-on “MCP for Blender” connected

## template.blender.missing
“uvx” is missing. Install uv or “mcp-for-blender”.

## template.browser
Playwright: open, operate and photograph pages

## template.browser.missing
“npx” is missing. Install Node.js.

## template.server.label
Custom server

## template.server
Enter a command or address yourself

## sim.model
Invented model without a quota

## sim.unknown
The simulation does not know “{model}”.

## sim.echo
You said: {text}

## sim.addendum
Addendum received: {text}

## sim.allowed
Allowed, done.

## sim.denied
Denied, nothing done.

## sim.view
Here is the view.

## sim.server
A language server reads for {seconds} seconds.

## sim.writes
I may write.

## sim.reads
I may only read.

## sim.sentence
{n}. sentence

## sim.crash
crashed on purpose

## sim.limit
Quota used up (simulated), available again in {seconds} s

## start.running
Konklave is running: {url}

## start.stop_hint
Stop with Ctrl+C. The address contains your access, do not share it.

## start.stopping
Stopping the models …

## start.no_browser
No browser found. Open the address above yourself.

## start.no_project
Project folder {path} not found

## start.no_folder
{path} is not a folder

## start.port_taken
Port already in use

## start.no_home
No home folder found

## start.room_taken
Konklave is already running for {path}

## update.loading
Downloading the new version {tag} …

## update.done
Updated to {tag}.

## update.failed
The update is not possible, the current version starts: {error}

## update.checksum
The checksum does not match.

## update.no_start
The new program does not start here.

## chat.in_use
{name} is working with this chat. “New session” in the menu of the column releases it.

## chat.unknown
This chat no longer exists.

## chat.imported
Imported chat “{title}”, {program}

## room.unknown
This room no longer exists.

## room.current
This window is showing this room. Delete it from another room.

## room.running
This room is running. Open it and delete the chat there.

## room.running_clear
This room is running. Open it and clear it there.

## room.not_created
The folder {path} could not be created: {reason}

## room.no_path
Enter the full path of the folder, for example ~/projects/new.

## chat.timeout
The program does not list its chats.

## tree.old_git
Git 2.40 or newer is needed, found: {version}

## tree.no_repository
The project folder does not belong to a Git repository.

## tree.not_collected
The changes in the own copy could not be read: {reason}

## changes.settled
These changes have already been decided on.

## changes.busy
{name} is writing in the project right now. Apply the changes afterwards.

## changes.conflict
Nothing applied: the same places were changed in the project in the meantime, in {files}.

## changes.failed
Nothing applied: {reason}

## changes.no_diff
The diff no longer exists.

## program.shell_open
Shell commands that your Claude Code settings allow run without asking, even without the right to write: {reason}

## start.reopened
Konklave already runs for this project. Its window is open again.

## start.background
Konklave keeps running in the background. Starting it again opens the window, “konklave --stop” ends it.

## start.background_failed
Konklave could not start in the background. See {log}

## start.not_running
No Konklave runs for this project.

## tray.open
Open window

## tray.center
Bring window to the middle of the screen

## tray.folder
Open project folder

## tray.autostart
Start at sign-in

## tray.check_update
Check for updates

## tray.install
Update to {tag} and restart

## tray.restart
Restart

## update.checking
Looking for a newer version …

## update.current
Konklave is up to date (version {version}).

## update.newer
The newer version {tag} is available.

## update.unnumbered
The newest version is {tag}. This program is a build for development, so it stays as it is. build.sh or cargo build --release makes one that updates itself.

## update.check_failed
Could not ask for the newest version: {error}

## tray.quit
Quit Konklave

## start.stopped
Konklave has stopped.

## start.no_answer
The running Konklave does not answer.

## autostart.failed
The autostart could not be changed: {reason}

## autostart.bad_path
The path contains characters that do not work in an autostart entry.

## template.antigravity
Google, through your Google account: Gemini and more

## template.opencode
What you set up in opencode: your own endpoints, free models and more

## program.refused
{program} refused to answer.

## account.failed
Sign-in not completed: {reason}

## account.closed
The window was closed, and nobody is signed in.

## account.terminal
This sign-in needs a terminal. Run there: {command}

## account.timeout
Signing in took too long. Please try again.

## account.unclear
Unclear whether somebody is signed in: {reason}

## sim.written
Written: {path}

## pause.closed
No. {id} is already closed.

## pause.already
No. {id} is already paused.

## pause.unreachable
{name} cannot read a notice in its running turn right now, for example because it waits for your approval. Try again in a moment, or stop the model.

## pause.spent
{name} was not asked: the wake-ups are used up.

## pause.asked
{name} was asked to stop no. {id} at a safe point.

## pause.resting
No. {id} rests.

## pause.missed
The pause of no. {id} came too late: the turn was already ending. Its answer counts as the result.

## pause.rests
No. {id} rests at a safe point. It keeps its number, its files and its progress, and goes on when it is continued.

## pause.waits
No. {id} is not finished: the model waits for a wake-up or a decision it asked for and goes on then.

## pause.starved
No. {id} rests because the quota ran out in the middle of it. It stays with this model and goes on there once the quota is available again.

## resume.down
{name} is not running, so the task cannot go on there.

## resume.no_relation
{name} no longer takes tasks from {client}.

## resume.read_only
{name} may no longer change files, and this task needs that.

## resume.writer
No. {id} had borrowed the write permission, which is with somebody else now. Hand it back first, or have the task cancelled.

## resume.not_paused
No. {id} is not paused.

## resume.by_human
You have paused no. {id}. Only you continue it.

## resume.pausing
The model is still on its way to a safe point with no. {id}. Continue it once it rests.

## resume.waits
The pause of no. {id} is lifted. The model still waits for a wake-up it asked for.

## resume.done
No. {id} goes on.

## resource.bad_name
A resource is named with a–z, 0–9 and -, at most 32 characters.

## resource.unknown
This claim no longer exists.

## resource.taken
You have ended claim no. {id}.

## resource.expired
Claim no. {id} on “{resource}” ran out of time and counts as abandoned.

## wake.unknown
This wake-up no longer exists.

## wake.cancelled
You have cancelled wake-up no. {id}.

## limit.reached_auto
The quota is used up. Waiting messages stay queued. Konklave continues by itself once the quota is available again.

## limit.resumed
The quota is available again. Continuing.

## fallback.itself
{name} cannot stand in for itself.

## fallback.moved
The quota is used up. No. {id} had not started and went to {name}, as you have set.

## fallback.back
{name} has quota again. No. {id} had not started and went back.

## decision.closed
This decision is no longer open.

## decision.choose
Choose an option or write an answer of your own.

## decider.helper
{name} is a helper and cannot decide.

## browser.bad_names
Names or addresses only, separated by spaces, for example konklave.example.org.

## browser.login_half
A login needs a user name and a password. Leave both fields empty if none should be needed.

## browser.login_long
User name and password may have at most {max} characters.

## browser.unknown_name
Konklave does not know itself by the name “{name}”. Open it through the IP address and enter the name in the settings under “In the browser”.

## browser.no_room
This room is not running. Start it on the computer that has Konklave.

## start.browser
In the browser: {urls}

## start.browser_open
Warning: without a login, everybody who reaches this computer in the network can use Konklave and run commands here. Set a user name and a password in the settings under “In the browser”. With --listen 127.0.0.1, only this computer gets in.

## remote.bad_address
That is no IP address. 0.0.0.0 stands for all addresses of this computer.

## remote.bad_port
The port has to be between 1024 and 65535.

## remote.bad_public
Please enter only a name or an address, with a port if needed, for example home.example.org:7483.

## remote.off
Sharing with the app is switched off.

## remote.not_listening
Address or port cannot be used: {reason}

## remote.not_allowed
This is only possible at the computer.
