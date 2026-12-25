# Contributing to Podscope

Bug reports, fixes and focused features are welcome. For anything large, open an
issue first so the approach can be agreed before you spend time on it.

## Setup

See [Build from source](README.md#build-from-source). For a local cluster, use
[kind](https://kind.sigs.k8s.io/):

```powershell
kind create cluster --config scripts/kind-config.yaml
```

`scripts/mock-ai.ps1` starts a fake AI provider on `127.0.0.1:8787`, so you can
work on Ask AI without a key.

## Before you open a pull request

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

- Add a test for behavior you change.
- After changing dependencies, check their licenses and update the notices that
  ship with the installer. This needs
  `cargo install --locked cargo-deny` and
  `cargo install --locked cargo-about@0.9.3 --features cli`:

  ```powershell
  cargo deny --locked check
  cargo about generate --locked --fail about.hbs -o THIRD_PARTY_NOTICES.txt
  ```

- Tests marked `#[ignore]` need a live cluster or a built plugin component. They
  are opt-in and read-only. Never point them at a cluster you cannot afford to
  disturb.
- Keep kubeconfigs, tokens, internal hostnames and cluster names out of commits,
  screenshots and test data.

## Repository layout

| Path | Contents |
|---|---|
| `src/` | Starts the app with the chosen interface |
| `crates/podscope-core` | What the app does, without drawing: pages, tabs, tables, dialogs |
| `crates/podscope-ui-dioxus` | The web view |
| `crates/podscope-ui-gpui` | The native interface |
| `crates/podscope-kube` | Connections, discovery and resource operations |
| `crates/podscope-observability` | Metrics, Prometheus queries and cost |
| `crates/podscope-integrations` | Helm, Flux and External Secrets Operator |
| `crates/podscope-ai` | AI provider clients and prompts |
| `crates/podscope-tools` | Read-only cluster tools and the MCP server |
| `crates/podscope-settings` | Saved settings |
| `crates/podscope-plugin-*`, `crates/podscope-marketplace` | Experimental plugin work |
| `installer/` | WiX project for the MSI |
| `site/` | The website |

### Two interfaces, one core

Loading, sorting, commands and texts belong in `podscope-core`, where a test needs no
window. The two interface crates only draw its state and send it messages. New
features go into the native one. The web view is deprecated and only gets fixes, but
it has to keep working, so try a change to shared code in both. See
[Two interfaces](docs/TWO_INTERFACES.md) for how they are built.

```powershell
cargo run -- --interface native
cargo run -- --interface web
```

## Releasing

For maintainers. The version is in one place, `Cargo.toml`.

1. Raise `version` there, run `cargo check` to update `Cargo.lock`, and merge that.
2. Push a tag with the same version, such as `v0.2.0`. The Release workflow tests
   and builds it, and attaches the installer to a draft release.
3. Install the MSI from the draft, over the previous version, and try it.
4. Edit the notes of the draft. Installed copies show them with the update.
5. Approve the waiting job of the Release workflow. It signs the installer, adds
   `latest.json`, which installed copies read to find the update, and publishes.

If only the last job failed, run the Release workflow by hand with the version.

The key that signs updates cannot be replaced: installed copies accept no other. To
try updates without a release, set `PODSCOPE_UPDATE_URL` and `PODSCOPE_UPDATE_KEY`
when you build, and see the parameters of the script.

## Original work only

Contribute only work you have the right to license under MIT. Do not submit code,
text, prompts, icons or theme values taken from another product, and do not
decompile or unpack proprietary software to work out how a feature is built.
Describing publicly documented behavior is fine. If you adapt open-source code,
say where it came from and keep its license notice.

By contributing, you agree that your work is licensed under the
[MIT License](LICENSE).
