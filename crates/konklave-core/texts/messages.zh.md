# 简体中文消息

Konklave 向用户显示的文本，不含界面的固定文本（`ui/lang/`）。每节一条，`{name}` 由程序填入。各语言的键和变量一致。

## agent.bad_name
名称只能包含 a–z、0–9 和 -，最多 24 个字符。

## agent.reserved
名称 {name} 已被保留。

## agent.exists
{name} 已存在。

## agent.unknown
{name} 不存在。

## agent.down
{name} 未运行。请重新启动该代理。

## agent.leaving
{name} 正在离开房间。

## agent.not_created
无法创建该代理。

## agent.lost
运行程序已退出。

## turn.removed
代理已移除

## turn.restarted
已重新启动

## writer.read_only
{name} 只有读取权限。请先更改其权限。

## writer.busy
{name} 正在使用写入权工作。请等待或停止 {name}。

## session.fresh
新会话：{name} 不再记得之前的对话。

## input.empty
消息为空。

## waiting.gone
这条消息已不在等待。

## waiting.halted
一切已停止。请先选择“继续”。

## waiting.approval
{name} 正在等待批准。请先处理该请求。

## waiting.withdrawn
回合中的最后一条消息未送达 {name}，且已被你删除。

## round.nobody
请至少选择一个模型。

## settings.replies
模型之间最多可以相互回应 {max} 次。

## approval.closing
{name} 正在关闭，无需再批准。

## approval.closed
此批准请求已失效。

## choice.rejected
未应用所选内容：{reason}

## limit.reached
配额已用尽。等待中的消息会保留，直到你点击“继续”。

## budget.spent
已停止：自你上次输入以来，模型已互相唤醒 {limit} 次。点击“继续”可给予新的额度。

## request.cancelled
{name} 已取消第 {id} 号。

## provider.bad_id
提供商标识只能包含 a–z、0–9 和 -。

## server.bad_name
MCP 服务器名称只能包含 a–z、0–9 和 -，且不能为 konklave。

## server.no_target
MCP 服务器需要命令或地址之一。

## server.secret
{name} 只需填写名称。Konklave 会从环境中读取其值。

## server.from_environment
{name}，取自你的环境

## server.token
令牌取自 {name}

## server.users
适用于：{names}

## server.everyone
所有模型

## server.unknown
该服务器不存在。

## address.credentials
地址中不得包含登录凭据。

## address.invalid
“{url}”不是以 http:// 或 https:// 开头的地址。

## key.invalid
密钥不能包含空格或 ASCII 以外的字符。

## endpoint.not_saved
地址和密钥未能保存：{error}

## variable.invalid
请填写环境变量的名称，例如 DEEPSEEK_API_KEY，而不是密钥本身。只能使用字母、数字和下划线（_），且不能以数字开头。

## relations.both
{agent} 不能同时是 {other} 的协作代理和子代理。

## relations.everyone
所有模型

## relations.cycle
任务会形成循环：{cycle}。

## image.missing
图片 {id} 不存在。

## image.no_image
这不是 PNG、JPEG、WebP 或 GIF 格式的图片。

## image.too_big
图片大于 {size} MB。

## image.not_saved
无法保存图片。

## image.damaged
图片数据已损坏。

## file.missing
“{file}”不存在。

## file.unreadable
无法读取“{file}”。

## file.outside
“{file}”既不在项目中，也不在共享文件夹中。如果你指的是上一个工具返回的图片，请使用“last”。否则请先将其放入 {shared}。

## settings.wakes
唤醒次数必须在 1 到 500 之间。

## settings.not_saved
未保存：{error}

## harness.unknown
未知的运行程序“{name}”。可选：{known}。

## harness.no_endpoint
{name} 无法使用自定义端点。

## effort.fixed
{model} 的思考强度不可选择。

## effort.unknown
{model} 不支持“{effort}”，仅支持 {known}。

## effort.invalid
思考强度“{effort}”不适用于此模型。

## effort.abacus
Abacus.AI 没有单独的思考强度。请改选名称中带有“High”或“XHigh”的模型。

## model.unknown
{program} 不认识模型“{model}”。

## model.gone
该模型不存在。

## hub.closing
中枢正在关闭。

## hub.bad_command
无法理解的命令：{error}

## program.missing
找不到“{program}”。是否已安装？

## program.not_started
无法启动“{program}”。是否已安装？

## program.exited
{program} 已退出（{reason}）

## program.silent
程序没有响应。

## program.no_models
查询模型时没有得到回应

## program.start_timeout
{program} 启动时没有响应

## program.closed_output
输出已关闭

## program.unknown_error
未知错误

## program.resume_failed
无法继续之前的会话

## program.no_thread
{program} 未提供线程编号

## program.no_approvals
Codex 不允许由用户决定批准事项，因此 Konklave 不会启动它。

## codex.network
网络：{host}（{protocol}）

## codex.until_turn_end
有效期至本回合结束。

## codex.form_declined
某个 MCP 服务器要求填写信息，Konklave 已拒绝。{question}

## codex.without_turn
没有正在进行的回合，已拒绝：{title}。{detail}

## codex.rerouted
OpenAI 已将本回合从 {from} 转到 {to}。

## codex.retry
Codex 正在重试：{reason}

## codex.trouble
故障

## codex.answer_next
请用你的下一条消息回答。

## action.server
MCP 服务器

## label.folder
文件夹：{value}

## label.address
地址：{value}

## label.real_path
实际位置：{value}

## label.protected
受保护的文件：{value}

## endpoint.silent
{url} 没有响应。该服务是否正在运行？

## endpoint.denied
{url} 拒绝访问。密钥是否正确？

## endpoint.no_models
{url} 未列出任何模型：{reason}

## endpoint.no_list
列表为空。

## template.claude
Anthropic，使用你的 Claude 账户

## template.codex
OpenAI，使用你的 ChatGPT 账户

## template.abacus
Gemini、Kimi、Grok、Qwen、DeepSeek 等，使用点数付费

## template.deepseek
直接连接 DeepSeek，使用你自己的 API 密钥

## template.openrouter
一个 API 密钥连接多家提供商

## template.strata
家庭网络中的自有服务器。闲置后需要先加载模型

## template.local
本地模型，免费

## template.custom.label
自定义端点

## template.custom
任何兼容 OpenAI 接口的服务

## template.sim.label
模拟

## template.sim
用于试用，不使用 AI，也不产生费用

## template.needs_abacus
需要 Abacus CLI：缺少“{program}”。

## template.not_installed
未安装：缺少“{program}”。

## template.blender
Blender 必须正在运行，且已连接“MCP for Blender”插件

## template.blender.missing
缺少“uvx”。请安装 uv 或“mcp-for-blender”。

## template.browser
Playwright：打开、操作网页并截图

## template.browser.missing
缺少“npx”。请安装 Node.js。

## template.server.label
自定义服务器

## template.server
自行填写命令或地址

## sim.model
虚构模型，无配额限制

## sim.unknown
模拟程序不认识“{model}”。

## sim.echo
你说：{text}

## sim.addendum
收到补充：{text}

## sim.allowed
已允许并执行。

## sim.denied
已拒绝，未执行任何操作。

## sim.view
这是视图。

## sim.writes
我可以写入。

## sim.reads
我只能读取。

## sim.sentence
{n}. 句子

## sim.crash
故意崩溃

## start.running
Konklave 正在运行：{url}

## start.stop_hint
按 Ctrl+C 结束。该地址包含访问权限，请勿转发。

## start.stopping
正在停止模型……

## start.no_browser
未找到浏览器。请自行打开上方地址。

## start.no_project
找不到项目文件夹 {path}

## start.no_folder
{path} 不是文件夹

## start.port_taken
端口已被占用

## start.no_home
找不到用户文件夹

## start.room_taken
Konklave 已在为 {path} 运行

## update.loading
正在下载新版本 {tag} …

## update.done
已更新到 {tag}。

## update.failed
无法更新，将启动当前版本：{error}

## update.checksum
校验和不匹配。

## update.no_start
新程序无法在此运行。

## chat.in_use
{name} 正在使用此对话。在该栏菜单中选择“新会话”即可释放。

## chat.unknown
此对话已不存在。

## chat.imported
导入的对话“{title}”，{program}

## room.unknown
此房间已不存在。

## room.current
此窗口正在显示该房间。请从另一个房间中删除它。

## room.running
该房间正在运行。请打开它并在那里删除对话。

## room.not_created
无法创建文件夹 {path}：{reason}

## room.no_path
请输入文件夹的完整路径，例如 ~/projects/new。

## chat.timeout
程序没有列出其对话。

## tree.old_git
需要 Git 2.40 或更高版本，当前为：{version}

## tree.no_repository
项目文件夹不属于任何 Git 仓库。

## tree.not_collected
无法读取单独副本中的修改：{reason}

## changes.settled
这些修改已经处理过。

## changes.busy
{name} 正在项目中写入。请稍后再应用修改。

## changes.conflict
未应用任何内容：项目中的相同位置在此期间已被修改，涉及 {files}。

## changes.failed
未应用任何内容：{reason}

## changes.no_diff
差异文件已不存在。

## program.shell_open
即使没有写入权，你的 Claude Code 设置所允许的 Shell 命令也会直接运行，不再询问：{reason}

## start.reopened
此项目的 Konklave 已在运行，窗口已重新打开。

## start.background
Konklave 在后台继续运行。再次启动会打开窗口，“konklave --stop”可将其结束。

## start.background_failed
无法在后台启动 Konklave。详情见 {log}

## start.not_running
此项目没有正在运行的 Konklave。

## tray.open
打开窗口

## tray.center
将窗口移到屏幕中央

## tray.folder
打开项目文件夹

## tray.autostart
登录时启动

## tray.check_update
检查更新

## tray.install
更新到 {tag} 并重新启动

## tray.restart
重新启动

## update.checking
正在查找新版本……

## update.current
Konklave 已是最新（版本 {version}）。

## update.newer
有新版本 {tag}。

## update.unnumbered
最新版本是 {tag}。此程序为自行构建，不知道自己的编号，因此保持不变。

## update.check_failed
无法查询最新版本：{error}

## tray.quit
退出 Konklave

## start.stopped
Konklave 已结束。

## start.no_answer
正在运行的 Konklave 没有应答。

## autostart.failed
无法更改开机启动：{reason}

## autostart.bad_path
路径中含有开机启动项不支持的字符。

## template.antigravity
Google，使用你的 Google 账户：Gemini 等

## template.opencode
你在 opencode 中配置的内容：自有端点、免费模型等

## program.refused
{program} 拒绝回答。

## account.failed
登录未完成：{reason}

## account.closed
窗口已关闭，仍未登录。

## account.terminal
此登录需要终端。请在终端中运行：{command}

## account.timeout
登录耗时过长，请重试。

## account.unclear
无法确定是否已登录：{reason}

## sim.written
已写入：{path}
