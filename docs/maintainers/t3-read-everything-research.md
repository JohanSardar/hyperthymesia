# Reading evidence and operating a home

Checked 2026-12-23, including a search for changes since the July MCP release.
See also [the transport and phone research](agent-access-research.md).

* Anthropic's [writing tools](https://www.anthropic.com/engineering/writing-tools-for-agents)
  (2025-09-11), [advanced tool use](https://www.anthropic.com/engineering/advanced-tool-use)
  (2025-11-24) and [production guide](https://claude.com/blog/building-agents-that-reach-production-systems-with-mcp)
  (2026-04-22) favor answers computed for a task, examples of ambiguous inputs and
  measuring real tool choices. Cloudflare fits thousands of endpoints behind
  discovery and execution. Keep ten common tools visible and add list_actions
  and run_action. A name and JSON arguments suffice here. Running agent-supplied
  programs would require a sandbox and another language.
* AWS [design tradeoffs](https://aws.amazon.com/blogs/machine-learning/mcp-tool-design-practical-approaches-and-tradeoffs/)
  (2026-07-09), [runtime discovery](https://aws.amazon.com/blogs/machine-learning/discover-tools-at-runtime-with-aws-agent-registry/)
  (2026-10-20) and [Claude tool search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool)
  (accessed December) support discovery as inventories grow. Use a local catalog
  with exact parameter shapes. An external registry and client-specific deferred
  loading add dependencies for a single home.
* [CLI guidelines](https://clig.dev) (accessed December), [Chow](https://trevinsays.com/p/10-principles-for-agent-native-clis)
  (2026-05-01), [Poehnelt](https://justin.poehnelt.com/posts/rewrite-your-cli-for-ai-agents/)
  (2026-03-04) and [Scale Labs](https://labs.scale.com/blog/mcp-vs-cli)
  (2026-07-08) informed schema introspection, JSON on stdout and noninteractive
  errors. Test each interface alone so client preference can't mask a broken path.
  Omit interactive confirmations per owner instruction.

## Failure cases to reproduce

All project links below were checked 2026-12-23.

| Prior art | Design consequence |
| --- | --- |
| Momentum [38](https://github.com/the-momentum/apple-health-mcp-server/issues/38), [21](https://github.com/the-momentum/apple-health-mcp-server/issues/21), [22](https://github.com/the-momentum/apple-health-mcp-server/issues/22) | Return newest workouts with active seconds. Use [HealthKit hourly statistics](https://developer.apple.com/documentation/healthkit/hkstatisticscollectionquery) without separating sources. Raw watch and phone samples stay readable but cannot establish an additive total. |
| neiltron [8](https://github.com/neiltron/apple-health-mcp/issues/8), [48](https://github.com/neiltron/apple-health-mcp/issues/48) | Aggregate before paging, disclose missing days and divide only by observed days. |
| [Health Export](https://github.com/PhilipAD/health-export-mcp), [Vaultbeat](https://github.com/Fino-wind/vaultbeat-apple-health) | Keep units and coverage. Discover measures through one call instead of loading dozens of specialized definitions. |
| Screenpipe [8039](https://github.com/screenpipe/screenpipe/issues/8039), [7255](https://github.com/screenpipe/screenpipe/issues/7255) | Page through both ends of a long record. Label recorded content as evidence without filtering it. |
| [ActivityWatch](https://github.com/ActivityWatch/aw-mcp) | Distinguish missing intervals from inactivity. A missing write-up says nothing about activity. |

Test plain names in a multi-tool client and try summary rows with drill-down
before adding a format flag. Enumerate stable choices and discover data-dependent
ones from the home. These are hypotheses until real clients try them.
