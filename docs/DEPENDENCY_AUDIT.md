# Dependency audit notes

## 2026-12-22

`cargo-audit 0.23.0` scanned the workspace `Cargo.lock` against the RustSec advisory database. It reported **no vulnerability advisories** and six allowed warnings. This is a lockfile-wide scan, not proof that the application or its dependencies are secure. The experimental plugin runtime remains disabled and still requires its separate security review.

| Package / advisory | Warning | Dependency path and follow-up |
| --- | --- | --- |
| `unsafe-libyaml 0.2.11` / RUSTSEC-2024-0449 | Unmaintained | Used through `serde_yaml_ng` by the desktop and Kubernetes/integration crates, including Windows. Evaluate a maintained replacement and YAML compatibility separately; no fixed upgrade was reported. |
| `paste 1.0.15` / RUSTSEC-2024-0436 | Unmaintained | A build-time proc macro through `image` → `ravif` → `rav1e` in Dioxus Desktop, including the Windows dependency tree. No fixed upgrade was reported. |
| `fxhash 0.2.1` / RUSTSEC-2025-0057 | Unmaintained | Through `wry`'s Linux-related `kuchikiki`/`selectors` path; not present in the inspected Windows target tree. No fixed upgrade was reported. |
| `proc-macro-error 1.0.4` / RUSTSEC-2024-0370 | Unmaintained | GTK/GLib proc macros in the Linux-related desktop dependency tree; not present in the inspected Windows target tree. No fixed upgrade was reported. |
| `glib 0.18.5` / RUSTSEC-2024-0429 | Unsound | Linux GTK/WebKit dependency; not present in the inspected Windows target tree. RustSec lists `>=0.20.0` as patched, but upgrading the dependent GUI stack needs compatibility work. |
| `rand 0.7.3` / RUSTSEC-2026-0097 | Unsound | A build dependency of `selectors` through the Linux-related `wry` path; not present in the inspected Windows target tree. The advisory lists newer patched versions; the upstream dependency chain controls this version. |

Do not force incompatible transitive upgrades or claim exploitability/non-exploitability solely from the lockfile. Re-run the audit on dependency and release changes, including target-specific analysis.
