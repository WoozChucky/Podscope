<div align="center">

<img src="site/public/logo.svg" width="96" height="96" alt="">

# Podscope

**A desktop app for Kubernetes on Windows.**<br>
See what is wrong in a cluster, find out why, and fix it in the same window.

[![CI](https://github.com/WoozChucky/Podscope/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/WoozChucky/Podscope/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/WoozChucky/Podscope?label=release&color=0b6f66)](https://github.com/WoozChucky/Podscope/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/WoozChucky/Podscope/total?label=downloads&color=0b6f66)](https://github.com/WoozChucky/Podscope/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-0b6f66)](LICENSE)

[Download](#download) · [Features](#features) · [Ask AI](#ask-ai) · [Build it](#build-from-source) · [Contributing](CONTRIBUTING.md) · [Website](https://woozchucky.github.io/Podscope/)

![A tour: from a warning on the Overview to the events, state and YAML of the pod, then the actions of a Deployment and the details of a Helm release](docs/images/tour.gif)

</div>

## Download

**[Download the installer](https://github.com/WoozChucky/Podscope/releases/latest/download/Podscope-Setup.msi)** for 64-bit
Windows 10 and 11, or see [all releases](https://github.com/WoozChucky/Podscope/releases).

- It installs for your user only and needs no administrator rights.
- It finds the clusters in your kubeconfig by itself.
- When there is a newer version, Podscope tells you and installs it if you say so.
- It is early: settings and saved data may change before 1.0.

**"Windows protected your PC"?** The installer is not code-signed yet. Choose **More
info**, then **Run anyway**. To check first that the file was built from this
repository, use the [GitHub CLI](https://cli.github.com):

```powershell
gh attestation verify Podscope-Setup.msi --repo WoozChucky/Podscope
```

Windows 10 may need the
[WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/). To change
Helm releases you need the `helm` command on your `PATH`; usage and cost need
metrics-server or Prometheus in the cluster. The [install page](https://woozchucky.github.io/Podscope/install)
has more, including how to turn off the update check and how to uninstall.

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
- **Two interfaces:** the web view, or a native one that needs less memory. See
  [below](#two-interfaces)

The plugin system in this repository is experimental and is not enabled in the
app.

## Two interfaces

Podscope can draw its window in two ways, with the same features, clusters and
settings:

- **Web view**, the default, uses the WebView2 runtime of Windows.
- **Native** draws with the graphics card and starts no browser, so it needs less
  memory. It is new and marked as a preview.

Podscope asks once whether you want to try the native one. To change it at any time,
click the version at the bottom right, choose one and restart. If the
native interface does not start twice in a row, Podscope opens the web view and
says why. `podscope.exe --interface web` or `native` chooses one for a single start.

## Build from source

Podscope is written in Rust with [kube-rs](https://kube.rs),
[Dioxus](https://dioxuslabs.com) for the web view and
[GPUI](https://github.com/zed-industries/gpui) for the native interface. Install a current stable
[Rust toolchain](https://rustup.rs) with the MSVC build tools and the Windows SDK,
then:

```powershell
cargo run --release
```

Add `--no-default-features` to leave out the native interface and build faster.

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

## Help and feedback

- [Report a problem](https://github.com/WoozChucky/Podscope/issues/new?template=bug_report.yml)
- [Suggest a feature](https://github.com/WoozChucky/Podscope/issues/new?template=feature_request.yml)

In Podscope, click the version at the bottom right for the same links.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately, as
described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE). Licenses of the included third-party software are in
[THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
