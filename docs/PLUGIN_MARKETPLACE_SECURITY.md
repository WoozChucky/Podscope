# Plugin marketplace security boundaries

Status: design and unverified catalog parser only. No public catalog, package download, installation, update service or third-party plugin execution is enabled.

## Trust model

Catalog JSON, publisher text, artifact URLs, package files and plugin-rendered content are untrusted. A SHA-256 digest appearing in the same unverified catalog as an artifact is only metadata; it is **not** a signature, publisher verification or a basis for installation. The draft catalog parser always reports `Unverified` and performs no network or file operations.

Before marketplace installation or automatic updates are implemented:

1. Select an established, maintained signed-update framework and specify trusted roots, publisher identities, metadata expiry, key rotation/revocation, rollback and freeze protections, offline behavior and incident response. Review the exact implementation and its dependencies; do not design a custom signature or trust protocol.
2. Define hosting, review, publisher onboarding and ownership. Do not present an unauthenticated or hypothetical service as verified.
3. Verify signed metadata and package digests before extraction or execution. Treat all archive entries as hostile: reject absolute paths, traversal, symlinks/hardlinks, unexpected entries and excessive compressed or expanded sizes. Never overwrite user-selected files or follow untrusted links.
4. Restrict downloads to approved HTTPS destinations; validate actual DNS resolutions and connection addresses and check every redirect to prevent access to private/local services and DNS rebinding. Enforce time, byte and redirect limits. Catalog metadata validation alone does not provide these protections.
5. Show the publisher, trust state, exact plugin version, permissions, cluster/namespace scope and risk before installation and enablement. Default to disabled; require renewed approval if an update changes permissions. Preserve a working previous version on failure, subject to the signed-update framework's rollback policy.
6. Bind the launched worker to the approved package and host-created session. Check authorization at each brokered operation, apply current Kubernetes RBAC, redact/project responses, and cancel outstanding calls on disable/revoke. Never expose the user's kubeconfig or allow the plugin to select another session.
7. Complete the independent sandbox/threat review described in [runtime research](PLUGIN_RUNTIME_RESEARCH.md) before allowing third-party execution. A successful signature establishes provenance, not safety.

`tough` is one candidate TUF client, but its [0.24.1 documentation](https://docs.rs/tough/0.24.1/tough/) says delegated roles are not yet supported. That limitation matters if individual publishers need delegated signing authority; evaluate current library support and the publisher model before selecting it. No client has been integrated and no trust root has been chosen.

Browsing an optional marketplace must not require an account or interrupt normal offline Podscope usage. Decisions about analytics, reviews, hosting, identity and governance remain separate from the local application and require explicit product design.
