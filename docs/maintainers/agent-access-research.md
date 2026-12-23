# How the agent tools were designed

`/mcp` is the address AI agents such as Claude Code and Codex connect to. Agents are
its users, so the tools follow published advice on writing tools for agents and were
then changed by watching real agents use them. This note says what each source
advised, what was used and what was left out.

On 2026-12-23 I searched for “Model Context Protocol tool specification changes
after 2026-12-22 server tools latest Streamable HTTP Claude Code Codex structured
output schema pagination MCP 2026-07-28”. The [specification changelog](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/changelog.mdx)
and [schema reference](https://modelcontextprotocol.io/specification/2026-07-28/schema)
still pointed to July 28. I found no later official change to these contracts.

## Sources

| Source and date | Used | Left out, and why |
| --- | --- | --- |
| [MCP specification, tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) and its changelog, 2026-07-28 | Structured answers with an output schema. Mistakes in input come back as tool errors the agent can read and correct. Tool lists are marked private and are never cached, because they name the owner's phones. No session state, which this version dropped. | The Tasks extension: no question here runs long. The origin check: every request needs a login in a header, which a web page cannot know. |
| Anthropic, [Writing effective tools for agents](https://www.anthropic.com/engineering/writing-tools-for-agents), 2025-09-11 | Few tools that match what people ask. Answers already added up. Readable names beside IDs. Errors that say what to do next. Improve the tools by reading transcripts. | A `response_format` switch between short and long answers: the answers are already short, and a switch is one more thing to get wrong. |
| Anthropic, [Tool evaluation](https://platform.claude.com/cookbook/tool-evaluation-tool-evaluation), 2025-09-10 | Real questions with known answers, run again after every change to the tools. | An automatic grader. Seven questions can be checked by hand against the database. |
| Anthropic, [Building agents that reach production systems with MCP](https://claude.com/blog/building-agents-that-reach-production-systems-with-mcp), 2026-04-22 | One remote server for every client. Tools grouped by intent, not by table or endpoint. | A tool that runs the agent's own code. It suits hundreds of operations, not a handful. |
| OpenAI, [Define tools](https://developers.openai.com/plugins/plan/tools), read 2026-12-22 | Honest hints about what a tool changes. Titles in plain words. Descriptions that state limits. | |
| [Claude Code](https://code.claude.com/docs/en/mcp) and [Codex](https://developers.openai.com/codex/mcp) MCP documentation, read 2026-12-22 | Claude Code cuts an answer at 25,000 tokens and Codex reads the first 512 characters of the server's instructions on their own. Count the serialized answer against Claude Code’s 50,000-character file threshold and keep essential instructions first. A cursor continues at the first remaining usage row and coverage interval. When a long history has more gaps than usage rows, the final pages can contain only coverage. A single row stays intact even when the client must save it to a file. | |
| AWS, [MCP tool design](https://aws.amazon.com/blogs/machine-learning/mcp-tool-design-practical-approaches-and-tradeoffs/), 2026-07-09 | Fixed choices and good defaults in the schema. Error messages that say what to change. | Its limit of about eight inputs. `get_screen_time` has ten, all optional, so that one call can answer a question. |
| sunpeak, [Designing Claude connector tools](https://sunpeak.ai/blogs/claude-connector-tool-design/), 2026-11-30 | Short names of action and object. An output schema with an object at the top. | App screens inside the chat. |
| DEV Community, [Claude still rejects the tool](https://dev.to/martinhavel/your-mcp-server-passes-every-test-and-claude-still-rejects-the-tool-2oaa), 2026-06-10 | No `null` types and no `const` in schemas. One team saw a whole tool dropped over them. Leaving them out costs nothing. | |

The advice agrees on the main points. The searches for newer advice found nothing
official after the 2026-07-28 specification that changes them.

## What similar tools do

| Tool | Right | Wrong or missing, and what this does |
| --- | --- | --- |
| [Syncky](https://github.com/syncky/syncky-open), 2026-12-08 | An agent's write to the iPhone stays waiting until the phone itself acknowledges it. | Its answers come from a local inbox the agent sorts through. Here one question gets one worked-out answer. |
| [Libre Screen Time](https://github.com/bevry-vibes/libre-screen-time), 2026-12-22 | Says plainly which figures Apple does not provide. | Reads only, and the Mac side needs access to macOS's own Screen Time folders. Here the phone sends its own figures. |
| [An Opal add-on](https://glama.ai/mcp/servers/fz3buer84b), read 2026-12-22 | An agent can start a block in plain words. | Needs Full Disk Access and a hand-made Shortcut and Focus, and cannot tell whether the phone obeyed. Reading here needs neither. |
| apple-health-mcp [issue 48](https://github.com/neiltron/apple-health-mcp/issues/48), 2026-12-16 | | Summaries hide missing days, so agents read them as zero. Here every answer says which days it rests on. |
| apple-health-mcp [issue 40](https://github.com/neiltron/apple-health-mcp/issues/40), 2026-09-20 | | Times lost their time zone. Here every day and hour is the phone's own, and the answer names the zone. |

No code was taken from any of them.

## Delivering a change

| Source, checked 2026-12-22 | Decision | Alternative left out |
| --- | --- | --- |
| [rmcp 3.17.0](https://docs.rs/crate/rmcp/3.17.0) | Use the SDK's Streamable HTTP transport, structured results and tool annotations. | A separate agent protocol would require client code. |
| Apple's [notification service extension](https://developer.apple.com/documentation/usernotifications/unnotificationserviceextension) and [background pushes](https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app) | Send a mutable alert with a version. The extension fetches the current list, applies it, reports what it reads back and names the agent in the alert. Normal sync also reconciles missed changes. | Silent pushes can be throttled or discarded. APNs acceptance alone proves neither delivery nor enforcement. |
| Apple's [blocked applications](https://developer.apple.com/documentation/managedsettings/applicationsettings/blockedapplications-swift.property) | Use the existing named Managed Settings store and bundle IDs. Explain Apple's 50-app limit before changing the list. | A shield leaves the icon visible. Reading back the setting cannot establish that the app was installed. |

## Tool contracts

All four use the same agent login. MCP supplies a title, object input and output
schemas and a read-only hint. Following AWS and Anthropic, each description leads
with the intent, gives the agent the relevant choices and explains the next step.
The device choices come from paired phones. Unknown or ambiguous phones return
the available names. Invalid arguments return a structured tool error with a code
and correction. An ambiguous app name can be replaced by a bundle ID.

| Tool and description | Inputs | Result and errors | How the guidance applies |
| --- | --- | --- | --- |
| `get_screen_time` reads Apple usage, pickups and notifications. | `device`, inclusive `start_date` and `end_date`, local `start_hour` and exclusive `end_hour`, `apps`, `group_by`, `sort_by`, `limit`, `cursor`. Defaults to all recorded days through today and all apps. | Device, zone, local time, filters, coverage, totals when available, rows, count and next cursor. Explains invalid ranges, cursors, app names and figures Apple lacks. | Read-only. Examples cover midnight and rankings. Server aggregation saves calls. Coverage uses actual reported hours, including offsets to distinguish repeated hours when clocks move back. Unrecorded hours are unknown. Pagination preserves access to every row within client message sizes. |
| `block_apps` hides apps until unblocked, preserving their data. | `device` when several phones are paired, plus `apps` by bundle ID or known name. | Change result below. Missing apps, an unregistered phone or a total over Apple's 50 return a correction. Unrecognized IDs can still be sent. | A repeatable write. The agent chooses which apps fit a category. Only the phone can confirm. |
| `unblock_apps` restores selected apps or every blocked app. | Same device choice, plus either `apps` or `all: true`. | Change result below. An invalid combination returns the current wanted list. An unregistered phone needs to check in. | A repeatable write with an explicit inverse. A retry includes blocks the phone still reports. The owner can also unblock on the phone. |
| `get_action` checks a change or lists the last reported blocks. | `change_id` from a write, or `device` for the current state. | Same result, immediately. An unknown change ID gets a correction. | Read-only. A plain ID works in both clients without the optional MCP Tasks extension. |

Writes wait up to 30 seconds for a phone report after APNs accepts the push,
within Codex's 60-second tool timeout. The result names the device and includes
`status`, `message`, `blocked_now`, `phone_last_reported` and, when applicable,
`change_id`, `apps` and `note`. Only `confirmed` means the phone reported the
requested setting. `waiting_for_phone` leaves the change pending, `failed` explains
a phone problem and `replaced` means a later request superseded it. As in Syncky,
a reconnect fetches the latest state so it cannot replay an obsolete block.
