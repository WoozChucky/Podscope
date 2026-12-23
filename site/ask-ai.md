---
title: Ask AI
---

# Ask AI

Ask about the cluster in your own words. The assistant looks up manifests, events and logs to answer. Its
lookups are read-only: it cannot change the cluster.

It is off until you set it up. Use your own key for Anthropic or for any OpenAI-compatible provider, or a
model on your own machine.

## Set it up

Click **Ask AI** at the top of the window and open its settings. Choose a provider and enter the key. The
key is kept in Windows Credential Manager.

These environment variables override the settings:

| Variable | Purpose |
|---|---|
| `PODSCOPE_AI_API_KEY` | API key for the selected provider |
| `PODSCOPE_AI_MODEL` | Model to use. For OpenAI-compatible providers, only when no model IDs are saved |
| `PODSCOPE_AI_BASE_URL` | Base URL of an OpenAI-compatible provider |
| `PODSCOPE_AI_ANTHROPIC_BASE_URL` | Base URL for the Anthropic API |
| `PODSCOPE_AI_SYSTEM_PROMPT` | Extra instructions for the assistant |

## What leaves your machine

Your messages, and what the assistant looks up to answer them, go to the provider you chose. That can
include manifests, events and logs. For a cluster whose data must stay with you, use a local model.

The [security notes](https://github.com/WoozChucky/Podscope/blob/main/SECURITY.md) say what is stored and
where.

## Use the lookups from other AI programs

Podscope is also an [MCP](https://modelcontextprotocol.io) server with the same read-only tools. Point a
client at the installed program:

```json
{
  "mcpServers": {
    "podscope": {
      "command": "C:\\Users\\you\\AppData\\Local\\Podscope\\podscope.exe",
      "args": ["mcp-server"]
    }
  }
}
```

It uses the kubeconfig of the program that starts it.
