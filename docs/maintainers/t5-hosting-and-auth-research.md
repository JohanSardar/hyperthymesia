# A private home with a public sign-in
Reviewed 2026-12-23. The dated [MCP authorization spec](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
matched the [latest version](https://modelcontextprotocol.io/specification/latest/basic/authorization) on this date.

* [MCP security guide](https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices)
  and [Anthropic](https://claude.com/blog/building-agents-that-reach-production-systems-with-mcp)
  inform the client choice. Use CIMD over pinned public HTTPS with no redirects, exact callbacks,
  a visible client and destination at login, resource-bound S256 codes, issuer identification,
  one revocable grant per login and stateless MCP. Never forward upstream credentials.
  The owner asked for one full-access scope. A stolen login therefore exposes the entire home.
* [Claude](https://support.claude.com/en/articles/11175166-getting-started-with-custom-connectors-using-remote-mcp)
  offers CIMD and dynamic registration. [ChatGPT](https://developers.openai.com/apps-sdk/build/auth)
  supports public clients through the plural metadata field, even when the singular preference
  is private_key_jwt. Its stable and callback-specific IDs differ. Use what the document lists.
* [Supabase OAuth server](https://supabase.com/docs/guides/auth/oauth-server) and
  [MCP](https://supabase.com/docs/guides/auth/oauth-server/mcp-authentication)
  support discovery and DCR. Keep Supabase as the account authority and issue local grants
  because a project-wide access token alone cannot identify the target home or revoke one agent.
* [OpenAI Secure MCP Tunnel](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels)
  can forward HTTP over an outbound connection. Organization/workspace association is still needed.
  Avoid a generic stdio launcher and keep authentication at the home.
* [Apple APNs](https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns)
  requires the developer signature. Reuse the existing rotating provider token only on the relay.
  A wakeup reveals the destination, source network, version and timing even with no activity payload.
* [Syncky](https://github.com/syncky/syncky-open) seals health data to the recipient through a relay
  or allows direct delivery. A wakeup needs no health data at all.
  [Vaultbeat](https://github.com/Fino-wind/vaultbeat-apple-health) encrypts on the phone and
  decrypts at a paired local MCP server. That keeps the cloud blind but requires an online trusted
  client. [health-export-mcp](https://github.com/PhilipAD/health-export-mcp) runs its own
  optional OAuth layer over local storage. Reuse that separation and leave its read-only default out.

## What the owner decides
A separate encrypted filesystem per home covers both SQLite files, journals, media, backups
and scratch files with one key. SQLCipher alone would miss external files. Keep the key
outside the disk, ideally wrapped by a separate KMS. Losing that key loses the home.
An operator with access to a running, unlocked server can still read it. So can the owner's
connected agents, and whatever they send goes to their model providers. A confidential VM
with attested key release reduces trust in host operators, at a cost in deployment and recovery.
Only client-side decryption keeps the hosted service blind, and then an online client must
answer the agent. Choose this trust boundary before opening registration. Pricing, storage,
AI billing, and post-departure retention remain open.
