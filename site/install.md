---
title: Install
---

# Install Podscope

You need 64-bit Windows 10 or 11, and a kubeconfig for at least one cluster.

1. Download [Podscope-Setup.msi](https://github.com/WoozChucky/Podscope/releases/latest/download/Podscope-Setup.msi).
   [All releases](https://github.com/WoozChucky/Podscope/releases) are on GitHub, with notes.
2. Run it. It installs for your user only and needs no administrator rights.
3. Start Podscope from the Start menu. It lists the contexts of your kubeconfig; click one to connect.

Podscope is early: settings and saved data may change before 1.0.

## If Windows warns you

The installer is not code-signed yet, so Windows may show "Windows protected your PC". Choose **More
info**, then **Run anyway**.

To check first that the file was built from the public source, use the
[GitHub CLI](https://cli.github.com):

```powershell
gh attestation verify Podscope-Setup.msi --repo WoozChucky/Podscope
```

Or compare its SHA-256 with `Podscope-Setup.msi.sha256` from the same release:

```powershell
Get-FileHash Podscope-Setup.msi
```

## Update

Podscope looks for a newer version when it starts. If there is one, you can install it, leave it for the
day, or skip that version. Your settings are kept.

To look for updates yourself, or to turn this off, click the version at the bottom right of the window.

## Useful to have

- The [`helm`](https://helm.sh/docs/intro/install/) command on your `PATH`, to change Helm releases.
  Looking at them works without it.
- metrics-server or Prometheus in the cluster, for usage and cost.
- On Windows 10, the [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/), if you
  want to use the deprecated web view. Podscope also opens that if its own window cannot start.

## Something wrong?

Click the version at the bottom right of the window, then **Report a problem** or **Suggest a feature**.
Both open a form on GitHub, where you need an account. You can also go there directly:
[report a problem](https://github.com/WoozChucky/Podscope/issues/new?template=bug_report.yml) or
[suggest a feature](https://github.com/WoozChucky/Podscope/issues/new?template=feature_request.yml).

## Uninstall

Use **Settings > Apps > Installed apps** in Windows. Your settings stay in `%APPDATA%\podscope`, and AI
provider keys in Windows Credential Manager; delete them there if you no longer want them.

## Build from source

See the [README](https://github.com/WoozChucky/Podscope#build-from-source).
