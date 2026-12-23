# Podscope

A desktop app for browsing and operating Kubernetes clusters, written in Rust
with [Dioxus](https://dioxuslabs.com) and [kube-rs](https://kube.rs).

**[Website](https://woozchucky.github.io/Podscope/)** ·
[Install](https://woozchucky.github.io/Podscope/install) ·
[Features](https://woozchucky.github.io/Podscope/features)

> **Status:** early, pre-1.0. Windows is the only supported platform today.
> Settings and saved data may change between versions.

![A tour: from a warning on the Overview to the events, state and YAML of the pod, then the actions of a Deployment and the details of a Helm release](docs/images/tour.gif)

## Download

**[Download Podscope for Windows](https://github.com/WoozChucky/Podscope/releases/latest/download/Podscope-Setup.msi)**
(64-bit) or see [all releases](https://github.com/WoozChucky/Podscope/releases).

- It installs for your user only and needs no administrator rights.
- The installer is not code-signed yet. If Windows shows "Windows protected your
  PC", choose **More info**, then **Run anyway**. To check first that the file was
  built from this repository, use the [GitHub CLI](https://cli.github.com):

  ```powershell
  gh attestation verify Podscope-Setup.msi --repo WoozChucky/Podscope
  ```

- Podscope looks for a newer version when it starts, and installs it only if you
  say so. You can leave out a day or a version, or turn this off: click the version
  at the bottom right. Your settings are kept.
- To remove it, use **Settings > Apps > Installed apps** in Windows. Your settings
  stay in `%APPDATA%\podscope`.

You need Windows 11, or Windows 10 with the
[WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/), and a
kubeconfig for at least one cluster. These are optional:

- the `helm` CLI on `PATH`, to change Helm releases
- metrics-server or Prometheus in the cluster, for usage and cost data

## Screenshots

| | |
|---|---|
| ![Usage over time, and how much of the capacity is in use, requested and limited](docs/images/overview.png) **Overview** of a cluster | ![The details of a Deployment beside the list](docs/images/details.png) **Details** and actions of an object |
| ![The details of a Helm release with its resources and their state](docs/images/helm.png) **Helm** releases and their resources | ![The context menu of a pod](docs/images/pod-menu.png) **What fits a pod**, in the light theme |

## Features

- **Clusters:** reads your kubeconfig, opens several clusters in tabs, imports
  extra kubeconfig files
- **Overview:** CPU and memory over time, what is in use, requested and limited of
  what the nodes offer, and current warnings
- **Resources:** live lists and details for built-in kinds and any CRD, with YAML
  editing. Right-click an object to scale, restart, roll back, suspend, run or
  drain it, whichever fits its kind, or to go to related objects
- **Pods:** streaming logs with search, a terminal, and port forwarding
- **Helm:** browse releases; install, upgrade, roll back and uninstall
- **Flux and External Secrets Operator:** dedicated pages when they are installed
- **Metrics and cost:** metrics-server and Prometheus charts, plus costs from
  OpenCost, Kubecost or a Prometheus-based estimate
- **Ask AI:** a chat with read-only access to the cluster, using your own
  Anthropic or OpenAI-compatible provider, including local models
- **MCP server:** the same read-only tools for other AI clients

The plugin system in this repository is experimental and is not enabled in the
app.

## Build from source

Install a current stable [Rust toolchain](https://rustup.rs) with the MSVC build
tools, then:

```powershell
cargo run --release
```

To build the per-user installer you also need the .NET SDK:

```powershell
cargo build --release -p podscope
dotnet build installer/wix/Podscope.wixproj -c Release
```

The MSI is written under `installer/wix/bin/`.

## Ask AI

Open the AI settings and choose a provider. Environment variables override the
saved settings, except where noted:

| Variable | Purpose |
|---|---|
| `PODSCOPE_AI_API_KEY` | API key for the selected provider |
| `PODSCOPE_AI_MODEL` | Model to use. For OpenAI-compatible providers, only applies when no model IDs are saved |
| `PODSCOPE_AI_BASE_URL` | Base URL of an OpenAI-compatible provider |
| `PODSCOPE_AI_ANTHROPIC_BASE_URL` | Base URL for the Anthropic API |
| `PODSCOPE_AI_SYSTEM_PROMPT` | Extra instructions for the assistant |

Cluster data the assistant looks up, including logs, is sent to that provider.
Keys saved in the app are kept in Windows Credential Manager. Read
[SECURITY.md](SECURITY.md) before using it with a sensitive cluster.

## MCP server

Point an MCP client at the executable with the `mcp-server` argument:

```json
{
  "mcpServers": {
    "podscope": {
      "command": "C:\\path\\to\\podscope.exe",
      "args": ["mcp-server"]
    }
  }
}
```

It uses the kubeconfig available to the client process.

## Repository layout

| Path | Contents |
|---|---|
| `src/` | Desktop app and UI |
| `crates/podscope-kube` | Connections, discovery and resource operations |
| `crates/podscope-observability` | Metrics, Prometheus queries and cost |
| `crates/podscope-integrations` | Helm, Flux and External Secrets Operator |
| `crates/podscope-ai` | AI provider clients and prompts |
| `crates/podscope-tools` | Read-only cluster tools and the MCP server |
| `crates/podscope-settings` | Saved settings |
| `crates/podscope-plugin-*`, `crates/podscope-marketplace` | Experimental plugin work |
| `installer/` | WiX project for the MSI |
| `site/` | The website |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately, as
described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE). Licenses of the included third-party software are in
[THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
