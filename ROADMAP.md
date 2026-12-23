# Roadmap

Podscope is pre-1.0. This page lists where it is heading; it is not a promise of
dates. Open an issue to discuss anything here before starting on it.

## Working today

See the feature list in the [README](README.md#features).

## Next

- Signed installers
- Linux and macOS support. The code is Windows-first: settings, window chrome and
  the installer all need work on other platforms

## Under consideration

- Cloud provider sign-in and cluster discovery for EKS, AKS and GKE
- Richer detail views for common custom resources
- AI tools that can navigate the app, if they can be made safe

## Experimental: plugins

The repository contains a WebAssembly plugin runtime, SDK and marketplace catalog
format. None of it is enabled in the app yet. Design notes:

- [Workspace and plugin plan](docs/WORKSPACE_AND_PLUGIN_PLAN.md)
- [Plugin security boundaries](docs/PLUGIN_MARKETPLACE_SECURITY.md)
- [Runtime research](docs/PLUGIN_RUNTIME_RESEARCH.md)

## Not planned

- Accounts, license checks, paid tiers or telemetry
- AI or MCP tools that change a cluster
