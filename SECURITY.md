# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use **Report a
vulnerability** on the repository's **Security** tab to send a private report.

Include the Podscope version or commit, your Windows version, the steps to
reproduce, and what an attacker could gain. Remove kubeconfigs, tokens and
cluster names from anything you attach.

Podscope is pre-1.0. Fixes go to the latest version only.

## What to know before you use it

- **Cluster access.** Podscope acts with the permissions of the kubeconfig
  context you select. It can edit, scale, restart and delete resources, and open
  shells in pods, wherever that context allows it. Use a restricted context for
  clusters you only want to look at.
- **AI provider keys.** A key entered in the AI settings is stored in Windows
  Credential Manager, which encrypts it for your Windows account. Programs running
  as your user can still ask Windows for it. Uninstalling Podscope leaves it there;
  clear the field and save, or remove the "Podscope" entries in Credential Manager.
  Set the `PODSCOPE_AI_API_KEY` environment variable instead if you do not want it
  stored. Development builds before the first release kept keys unencrypted in
  `%APPDATA%\podscope\settings.json`; they are moved out of that file when Podscope
  starts.
- **AI requests.** When you use Ask AI, your messages and the results of cluster
  lookups go to the provider you configured. Those results can include manifests,
  events and pod logs. Use a local model if that data must not leave your machine.
  In Agent mode the assistant can also ask to search the web. If you allow it, the
  query goes to DuckDuckGo, and up to five pages from the results are fetched.
- **AI conversations** are stored unencrypted in `%APPDATA%\podscope\ai`, with
  the results of the cluster lookups they used. Clearing a conversation empties
  its file.
- **Pasted kubeconfigs** are stored unencrypted, with their credentials, in
  `%APPDATA%\podscope\kubeconfigs`.
- **Helm values** are passed to Helm in a file in your temporary folder, which is
  deleted when the operation is over.
- **Updates.** An installed copy asks GitHub for the newest version when it starts,
  unless you turn that off under the version at the bottom right. Podscope
  sends nothing about you or your clusters, but as with any download GitHub sees
  your IP address. An update is installed only when you say so, and only if
  its signature belongs to the public key in
  `crates/podscope-core/src/updates.rs`. The private key is a secret on GitHub
  that only the job that publishes a release can read, after a maintainer has
  approved it.
- **AI and MCP tools** are designed to be read-only. A way to change a cluster
  through them is a vulnerability; please report it.
- **Plugins.** The plugin runtime is experimental and not enabled in the desktop
  app. See [plugin security boundaries](docs/PLUGIN_MARKETPLACE_SECURITY.md).
