---
title: Features
---

# Features

What works today. The [roadmap](https://github.com/WoozChucky/Podscope/blob/main/ROADMAP.md) has what may
come next.

## Clusters

- Reads your kubeconfig, and extra kubeconfig files you add or paste.
- Several clusters at once, each in a tab.
- Pages open in tabs too. Put two side by side, or move them to a window of their own.
- Pin pages to the hotbar, or find anything with <kbd>Ctrl</kbd> + <kbd>`</kbd>.

## Two interfaces

- The web view, or a native interface that starts no browser and needs less memory. Both have the same
  features. The native one is new and marked as a preview.
- To change it, click the version at the bottom right, choose one and restart.

## Overview

- CPU and memory over the last hour, 6 hours, day or week.
- What is in use, requested and limited of what the nodes offer, for all nodes or some of them.
- Current warnings. A click opens the object on its events.

## Resources

- Live lists and details of built-in kinds and any CRD.
- A summary made for each kind, with its state and the reason for it first.
- YAML with colors, to read and edit. Unknown and repeated fields are errors.
- Links between related objects, such as a pod, its node and its Deployment.

## Actions

Right-click an object, or use the buttons in its details.

| Object | Among others |
|---|---|
| Deployments, StatefulSets, DaemonSets | Restart, scale, pause, roll back |
| Pods | Logs, terminal, port forward, evict |
| Jobs, CronJobs | Run now, run again, suspend |
| Nodes | Cordon, drain |
| Services, Ingresses | Port forward, open in the browser |
| Secrets, ConfigMaps | View and copy values |
| Flux, External Secrets | Reconcile, suspend, resume, refresh |

Deleting says what else goes with the object. If the object was replaced after you opened the menu,
Podscope refuses to act on the new one.

## Pods

- Logs as they come, with search, for each container.
- A terminal in a container.
- Port forwards, listed on a page and in the status bar.

## Helm

- Releases with their resources and the state of each.
- Values, history and notes. Values stay hidden until you ask, because they can hold passwords.
- Install, upgrade, roll back and uninstall, with the `helm` command.

![The details of a Helm release: its chart and version, and the state of its 14 resources](/img/helm.webp)

## Usage and cost

- Charts from metrics-server or Prometheus.
- Costs from OpenCost or Kubecost, or an estimate from Prometheus data and list prices you can change.

## Ask AI and MCP

A chat that can look things up in the cluster, and the same lookups for other AI programs.
See [Ask AI](./ask-ai).
