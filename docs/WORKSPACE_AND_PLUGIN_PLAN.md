# Workspace and plugin platform plan

Status: implementation in progress. The workspace skeleton and settings crate are in place. Kubernetes connection, kubeconfig and discovery services are in `podscope-kube`; discovery and the desktop view cache are now scoped to individual connections. Metrics, cost and Prometheus services are in `podscope-observability`, AI provider, prompt and CLI code is in `podscope-ai`, and Helm/Flux/ESO services are in `podscope-integrations`. Resource identities, row services, watches and mutations are separated from desktop pages; non-resource pages are rejected rather than mapped to Pods. Read-only tool dispatch and MCP are in `podscope-tools`, with provider-independent tool specs/results and search separately dispatched only after chat confirmation. The cost briefing is now owned by the tools crate without a dependency on AI provider code; moving the web-search implementation out of the tools crate remains open. An internal navigation registry is exercised by the native Metrics and Cost entries. A draft, data-only plugin manifest and declarative UI contract now has validation tests; it is not stable. A separate host library implements preliminary per-session grant checks and revocation tests. A no-import WebAssembly worker, parent supervision prototype (including Windows job limits) and draft Rust SDK have been tested end-to-end, but are not connected to the desktop; see [runtime research](PLUGIN_RUNTIME_RESEARCH.md). Host-side scoped identity projection is implemented without API access. No IPC identity binding, approval UI, OS sandbox or cluster broker is wired up. A bounded catalog parser exists but treats all entries as unverified and cannot download or install packages; see [marketplace security](PLUGIN_MARKETPLACE_SECURITY.md). Commands, resource details and external plugin loading are not implemented. Flux/ESO version caches are also scoped to individual connections. Pod and node Prometheus history services are separated from desktop chart rendering; discovery and integration isolation changes still need desktop verification. The release desktop executable and MSI have built; WiX reports the existing ICE91 per-user-directory warning. Desktop restart, interactive checks and an actual installer run remain outstanding.

Verification so far: the workspace test suite passes, and the opt-in discovery and Prometheus history tests have passed read-only against a live cluster. Cross-cluster conflicts are covered by offline mock tests, not a live two-cluster test.

The release executable and MSI build. WiX reports an ICE91 warning about the per-user install directory. Interactive desktop checks and an installer run after the refactor remain outstanding.

## Goals and decisions

- Restructure Podscope's single Rust package into a workspace of focused crates, without changing user-visible behavior as a side effect of moving code.
- Build a stable, documented third-party plugin platform, followed by an optional marketplace. This is a Podscope-specific API; compatibility with other products' extensions is not a goal.
- Keep the existing root desktop package and `podscope` executable. The window is drawn by one of two interface crates on top of `podscope-core`, see [Two interfaces](TWO_INTERFACES.md).
- Third-party plugins will use a versioned WebAssembly interface and declarative Podscope UI components. A separate worker process and a host-side permission broker provide isolation and controlled access. Rust is the first SDK; other languages can follow.
- Existing native features remain native until there is a specific reason to migrate them. The marketplace is not required for local plugin development or ordinary offline use.
- Deliver small, reviewable slices and commit completed slices periodically. Do not mix unrelated feature work or dependency upgrades into a structural change.

## Non-negotiable compatibility and safety

1. Preserve the executable name, `cargo run` workflow, desktop appearance and behavior, embedded assets, Windows resources, release output and installer expectations. Validate them instead of assuming workspace conversion preserves them.
2. Preserve `%APPDATA%\podscope`, legacy settings-directory migration, settings JSON keys/defaults, AI profiles and conversation files. In particular retain panel widths, active cluster and per-cluster navigator expansion. Do not change kubeconfig's current context when restoring Podscope's selected cluster.
3. Preserve per-connection cache identity, bounds, stale-while-refresh behavior and exclusion of Secret data; preserve live watch, log, terminal, port-forward and detached-window lifetimes.
4. Keep `podscope mcp-server` and its current-context, read-only behavior. Internet search remains chat-only, user-confirmed, bounded and labeled untrusted. Do not expand MCP or AI permissions while reorganizing code.
5. Never exercise mutations on a production cluster for verification. Live tests are explicit, opt-in and read-only; use isolated mocks and disposable fixtures for mutation tests.
6. A crate or process boundary alone is not a security guarantee. Third-party plugins must be untrusted by default and must not obtain ambient host, Kubernetes or network access.

## Target workspace

Names and internal module layouts may be adjusted for implementation needs without expanding public interfaces prematurely. Each crate manifest must include a concise description of its responsibilities.

| Package | Responsibility | Main starting points |
| --- | --- | --- |
| `podscope` (root binary) | Desktop startup and choice of the interface | `src/main.rs` |
| `podscope-core` | Pages, tabs, tables, dialogs, commands and view cache, without a UI toolkit | `src/app.rs`, `src/view_cache.rs`, logic from `src/ui/` |
| `podscope-ui-dioxus`, `podscope-ui-gpui` | The web view and the native interface | drawing code from `src/ui/` |
| `podscope-settings` | Settings models and persistence | `src/settings.rs`; serializable AI config types |
| `podscope-kube` | Connections, kubeconfig, discovery, resource reads/watches/actions and common resource data | `src/k8s.rs`, `discovery.rs`, `rows.rs`, `watch.rs`, `actions.rs`, `manifest.rs`, `portforward.rs`, status helpers |
| `podscope-integrations` | Helm, Flux and External Secrets services | `src/helm*.rs`, `flux.rs`, `eso.rs` |
| `podscope-observability` | Current metrics, shared Prometheus access, history and cost services | `src/metrics.rs`, `cost.rs`, `cost_estimate.rs`; non-UI history logic |
| `podscope-tools` | Read-only Kubernetes/cost tools and MCP transport | read-only parts of `src/ai_tools.rs`, `src/mcp_server.rs` |
| `podscope-ai` | Provider clients, prompt construction, run management and chat-only search | `src/ai.rs`, `ai_prompts.rs`, `ai_cli.rs`; AI-specific tool code |
| `podscope-plugin-api` | Versioned plugin contracts, manifest and capability types | New; contains no desktop or Kubernetes implementation types |
| `podscope-plugin-host` | Plugin lifecycle, host integration and runtime coordination | New |
| `podscope-plugin-sdk` | Developer-facing Rust helpers generated from or aligned with the contract | New |
| `podscope-marketplace` | Catalog, package metadata and installation | New; introduce only when needed |
| Plugin worker executable | Hosts the WebAssembly runtime outside the desktop process | New; packaging design required before release |

Dependency direction: desktop composes the services; integrations and observability use Kubernetes services; tools use the relevant read-only services; AI uses configuration and service interfaces as needed. Kubernetes, settings and integrations must not depend on Dioxus, desktop navigation, AI or the plugin host. The plugin API must not expose internal Rust, Dioxus or kube types. Avoid a catch-all `core` crate unless a concrete shared contract warrants one.

### Known seams to resolve

- `Page` in `app.rs` is used by rows, watches, actions and tools. Introduce a resource-oriented service input and map desktop pages at the boundary; non-resource pages must not silently map to a real Kubernetes kind.
- `ClusterConn` currently owns a cache containing UI snapshot and row types. Move view-cache ownership into a desktop/session layer while preserving connection identity and reconnect behavior.
- `settings.rs` and `ai.rs` depend on each other. Put the serializable configuration types with settings and inject the settings needed by the AI service.
- `cost.rs` and `cost_estimate.rs` are mutually related; move them together initially and expose reusable Prometheus access without making history depend on the cost UI.
- `ai_tools.rs` mixes read-only cluster tools, AI wire types and confirmed web search. Separate tool contracts and read-only dispatch from AI adapters and search dispatch. Enforce MCP restrictions at dispatch, not just tool-list presentation.
- Discovery is currently process-wide and last-writer-wins across clusters. Flux and ESO also have process-wide version caches. Evaluate and test per-connection scoping as a separately reviewable behavior change; do not conceal it in file moves.
- `app.rs` and `ui/resource_list.rs` remain large even after extraction. Decompose them into modules after the service boundaries settle; crates are not a substitute for internal organization.

## Milestones

Each milestone ends with its relevant checks, an updated progress note and a small commit. If a move reveals a behavior change, isolate it in a separate slice and regression test it. Do not start the next milestone on a failing baseline without documenting the blocker.

### 0. Baseline and characterization

- Record the current test/build results and exact package/installer commands. The last reported baseline was 131 passing tests and two ignored live tests; rerun rather than assuming it still holds.
- Inventory settings and conversation serialization, startup and MCP behavior, cache/lifecycle behavior, and existing ignored/live tests.
- Add focused offline regression tests where needed, using isolated fixture directories and fake services. Never point tests at a user's real settings for writes.
- Record any pre-existing formatting or lint failures rather than reformatting unrelated files.

**Gate:** reproducible baseline; identified gaps and no accidental changes to user data.

### 1. Workspace skeleton

- Add a Cargo workspace while retaining the root desktop package, root lockfile, release profile, assets, `Dioxus.toml`, `build.rs` and `podscope` binary.
- Make workspace membership and default-member behavior explicit. Preserve the WiX executable path and example build workflow.
- Initially avoid moving runtime behavior.

**Gate:** root `cargo run`/build and workspace checks work; release executable and installer input path are validated.

### 2. Settings extraction

- Move settings and AI configuration types to `podscope-settings`; break the circular dependency without changing serialized formats.
- Centralize writes to the existing settings file; pass configuration into services rather than giving every crate an independent settings writer.
- Test legacy/default settings, independent updates, cluster/navigation/panel restoration and AI profile/conversation compatibility.

**Gate:** existing user settings round-trip without loss and the desktop still restores the same state.

### 3. Resource and session boundaries

- Introduce resource-specific identities and conversions at the desktop boundary; retain exact discovered plurals and scopes.
- Decouple view cache from the Kubernetes connection while retaining per-connection isolation, Secret exclusion and bounded eviction.
- Cover empty/split/detached view groups, reconnects, watch fallback, cancellation and navigation.

**Gate:** no backend dependence on desktop `Page`; no stale or cross-connection cache reuse in tests.

### 4. Kubernetes services

- Extract connectivity, discovery, rows, watches, actions and supporting resource logic into `podscope-kube`; keep related pieces together where premature splitting would create cycles.
- Preserve read versus mutation distinctions and existing confirmation at the UI boundary.
- Separately design and test connection-scoped discovery and integration version caches, including two clusters with conflicting definitions. Treat changes to current global-cache behavior as explicit fixes.

**Gate:** package tests pass without Dioxus; generic discovery, watches and mutations have fixture-based coverage and no cross-cluster lookup leakage in the new design.

### 5. Integrations and observability

- Extract Helm/Flux/ESO and metrics/Prometheus/cost services. Keep CLI mutations separate from read-only consumers at the API boundary.
- Share Prometheus discovery and query code; keep chart rendering in the desktop. Preserve N/A and independently loaded error states.
- Preserve Helm executable discovery and argument handling, and cost provider/settings behavior.

**Gate:** package tests and desktop smoke tests pass; existing opt-in read-only live tests can still be run explicitly.

### 6. Tools, MCP and AI

- Define tool schemas/results independent of provider wire messages. Extract read-only dispatch and MCP adapter; keep web search and approval in the AI path.
- Test that MCP rejects unknown, mutation and internet-search calls even if dispatch is called directly; verify protocol output remains clean and invocation stays compatible.
- Preserve AI provider settings, streaming, cancellation, prompts, conversation persistence and explicit search/CLI confirmation.

**Gate:** offline MCP and AI safety/compatibility tests pass, plus a desktop approval-flow smoke test.

### 7. Internal extension registry and UI decomposition

- Define internal contribution registration for pages, navigator entries, commands and resource details, with stable internal IDs and explicit ownership/lifecycle.
- Exercise it with selected native features before exposing it as a third-party contract. No native feature needs to become a plugin at this stage.
- Split `app.rs` and resource-list UI by responsibility as practical, keeping external behavior unchanged.

**Gate:** existing navigation, tabs, split/detached views and command palette behave as before; contributions can be registered and removed without ID collisions or stale UI state.

### 8. Versioned plugin contract and developer experience

- Specify manifest identity, publisher, version, minimum/maximum supported host API, requested permissions, contributions and entry point. Reject malformed, duplicate or incompatible manifests clearly.
- Define a language-neutral, versioned WebAssembly component contract, lifecycle, errors, cancellation, limits and declarative UI/event schema. Evaluate concrete runtime/toolchain compatibility on supported platforms before freezing v1.
- Provide a Rust SDK, local developer mode, example read-only plugin, API documentation and a contract conformance test suite. Development plugins are explicitly loaded and visibly marked unverified.
- Keep the state of plugin pages in `podscope-core`, and draw every component of the UI schema in both interfaces.
- Start with pages, navigator entries, commands, detail panels and scoped read-only resource access. No arbitrary JavaScript/HTML, shell, terminal, Secrets, cluster mutations, unrestricted network or AI/MCP tool registration in v1.

**Gate:** a developer can build, load, use and remove the sample without internal Podscope APIs; incompatible versions fail safely, the sample looks and works the same in both interfaces, and docs reproduce the workflow.

### 9. Worker, permissions and local installation

- Run WebAssembly in a separate managed worker with no ambient filesystem, environment, process, network or Kubernetes access granted to the guest. The worker must not be handed kubeconfig credentials. Configure explicit runtime resource limits and process lifecycle controls.
- Use bounded, framed IPC over an inherited/private channel; bind requests to the actual worker/plugin identity, validate all inputs and outputs, and handle malformed messages, crashes and cancellation. Do not trust a plugin-supplied identity.
- Broker every cluster operation against the installed plugin, grant, selected cluster, resource kind, namespace, operation and current user authorization; Kubernetes RBAC still applies. Filter API responses to the granted scope. No implicit access to Secrets or unrelated clusters.
- Display requested permissions before enablement; default deny. Support revocation, disablement, uninstall and cancellation of outstanding work. A changed permission request requires renewed consent.
- Add local package validation, safe extraction, bounded per-plugin storage and installation/update rollback. Treat plugin text and UI data as untrusted; render through the approved component schema only.
- Threat-model and test isolation on each supported platform. A separate process and sandbox reduce risk but do not protect against every runtime or host vulnerability; assess OS-level hardening separately before release.

**Gate:** adversarial tests cover denied/ungranted access, forged identity, malformed IPC/UI, timeouts, memory/output bounds, crashes, revocation, cross-cluster and cross-plugin isolation; desktop survives worker failure. Security review precedes enabling third-party plugins by default.

### 10. Marketplace and publishing

- Build an optional catalog for browsing, searching, publisher/package details, permissions, installation and updates. Offline Podscope and locally installed plugins remain usable without an account.
- Define package format, integrity and publisher verification, trust roots, revocation, safe archive handling, version compatibility and rollback protection. Evaluate established, maintained distribution/update tooling rather than inventing a security protocol. A verified publisher does not mean code is safe.
- Establish publisher onboarding, review/moderation, incident response, key rotation/revocation, hosting and operational ownership before public submissions. Do not imply that Podscope operates such a service until it exists.
- Updates with expanded permissions require renewed consent; failed updates preserve the prior working installation.

**Gate:** end-to-end catalog/install/update/uninstall tests, tampered and revoked package rejection, offline and failure recovery, documented publishing and incident procedures.

## Verification matrix

For each applicable slice:

- Run `cargo test --workspace` and relevant package tests; run `cargo check --workspace`, `git diff --check`, and applicable formatting/lint checks against the established baseline. Include examples/all targets when the workspace layout supports them.
- Check the Windows desktop launch and release executable at major milestones; verify WiX/installer input and packaging once the worker is introduced. Test worker discovery and shutdown for both development and installed builds.
- Desktop smoke checks: cluster selection/restart restoration, navigator state, panel widths, tabs/splits/detached windows, resource lists/details, caches, watches, logs, terminal, port forwards and metrics.
- Safety smoke checks: settings compatibility, MCP read-only dispatch and stdout, AI search confirmation and limits, local plugin consent and isolation.
- Keep live cluster tests opt-in and read-only; clearly report when they or desktop/installer checks could not be run. Mock mutation and permission-denial paths without contacting production.

## Open design work before plugin v1

- Select the exact WebAssembly runtime, component-interface/toolchain versions and supported platforms after a compatibility and maintenance evaluation.
- Define API evolution, deprecation and host/plugin version negotiation; do not promise ABI stability before the v1 contract and conformance suite are reviewed.
- Specify permission granularity, allowed resource response fields, quotas, storage limits and all UI schema constraints with testable defaults.
- Decide publisher identity, catalog hosting, governance and revocation ownership before a public marketplace launch.
- Decide whether any future write/network/background capabilities merit a separate security design and user approval; they are outside initial plugin v1.
