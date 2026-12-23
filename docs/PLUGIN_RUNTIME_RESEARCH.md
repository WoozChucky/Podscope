# Experimental plugin runtime notes

This is implementation research, not a security approval. Third-party plugin execution is not enabled in the desktop.

## Candidate

Wasmtime's component model is a candidate for the worker. Its official [plugin example](https://docs.wasmtime.dev/wasip2-plugins.html) illustrates a WIT-defined component with explicitly linked imports. The Rust [wasm32-wasip2 target documentation](https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip2.html) describes component output and its platform requirements. The experimental worker's ordinary tests use small component fixtures instead of requiring a guest toolchain; its Rust SDK integration test is opt-in.

The prototype uses Wasmtime 52.0.0 and requires Rust 1.98 or newer according to `cargo info wasmtime@52.0.0`. A Rust `wasm32-wasip2` guest built successfully but imported WASI interfaces and was correctly rejected by the no-import worker. A release-mode `wasm32-unknown-unknown` core module wrapped as a component rendered successfully in the no-import worker; see `examples/plugins/hello/README.md`. Do not broaden the linker merely to make other samples run. Keep the dependency locked and review current security advisories before distribution and updates. For example, [RUSTSEC-2026-0639](https://rustsec.org/advisories/RUSTSEC-2026-0639.html) lists 51.0.1 and later as patched for that particular issue; [RUSTSEC-2026-0363](https://rustsec.org/advisories/RUSTSEC-2026-0363.html) describes a separate component resource exhaustion issue and its patched versions. Those two fixes are not evidence that a release is free of other vulnerabilities.

## Prototype boundaries and limitations

- The experimental worker accepts one bounded component and only links an empty host. It exposes no WASI, filesystem, environment, process, network or Kubernetes functions to the guest.
- Guest execution is metered with fuel and configured store limits. The output is accepted only as a bounded declarative UI document. These controls do not by themselves bound compilation time, all native allocations, runtime bugs or OS-level effects.
- An experimental parent runs a fresh worker with inherited pipes, an empty environment, bounded frames, a wall-clock deadline, revocation notification and response validation. On Windows it attaches a job object before sending the component, limits process memory and child processes, and terminates the job on handle close; other platforms fail closed until equivalent controls exist. Tests exercise a real child process, timeout, revocation, crashes, malformed frames and environment isolation. The trusted caller still has to select and bind the actual worker and connection identity; those pipes and job limits are not a complete authentication or sandbox design.
- The worker is **not wired to the desktop**, is not a public plugin interface and must not be used as evidence that untrusted execution is production-ready.
- Before enabling it, implement and validate identity binding, platform-specific filesystem/network sandboxing and process-resource limits, per-request capability authorization, response filtering, packaging and threat testing. Confirm process termination and cancellation under adversarial conditions and review the runtime's current advisories independently.
- The component output and all plugin-supplied strings remain untrusted. Render only validated declarative components; never interpret them as HTML or commands.

The [Wasmtime security documentation](https://docs.wasmtime.dev/security.html) explains its import-based model and explicitly describes defense-in-depth because implementation bugs can occur. Its [configuration documentation](https://docs.wasmtime.dev/api/wasmtime/struct.Config.html) also describes limitations of interruption mechanisms. Reassess these assumptions against the exact runtime release being shipped.
