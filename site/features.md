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

## Read-only clusters

- Lock a cluster with the lock at the bottom left. Podscope then refuses every change to it, also with
  Helm, opens no shells and copies no files. Looking, logs and port forwards still work.
- Allow changes again for good, or only until Podscope closes.
- It protects from mistakes and is not access control: `kubectl` and other programs do not know of it.

## Overview

- CPU and memory over the last hour, 6 hours, day or week.
- What is in use, requested and limited of what the nodes offer, for all nodes or some of them.
- Current warnings. A click opens the object on its events.

## Resources

- Live lists and details of built-in kinds and any CRD.
- A summary made for each kind, with its state and the reason for it first.
- YAML with colors, to read and edit. Unknown and repeated fields are errors.
- A review before a change is saved: old and new side by side, as the cluster itself would store it. If
  somebody else changed the object meanwhile, Podscope says so.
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

What the cluster does not allow you to do is grey and says why, before you click it.

## Pods

- Logs as they come, with search, for each container.
- The logs of all Pods of a Deployment, StatefulSet, DaemonSet, ReplicaSet or Job in one view, with a
  color for each Pod. New Pods join by themselves.
- A terminal in a container.
- A debug container for Pods whose image has no shell. It ends with its terminal.
- Copy files and folders to and from a container.
- Port forwards, listed on a page and in the status bar.

## Helm

- Releases with their resources and the state of each.
- Values, history and notes. Values stay hidden until you ask, because they can hold passwords.
- Install, upgrade, roll back and uninstall, with the `helm` command.

![The details of a Helm release: its chart and version, and the state of its 14 resources](/img/helm.webp)

## Usage and cost

- Charts from metrics-server or Prometheus.
- Costs from OpenCost or Kubecost, or an estimate from Prometheus data and list prices you can change.

## The window

- Native, drawn with the graphics card. There is no browser inside.
- The earlier web view is deprecated. It still gets fixes, but no new features. To choose it, click the
  version at the bottom right. Podscope also opens it if the native window cannot start.

## Ask AI and MCP

A chat that can look things up in the cluster, and the same lookups for other AI programs.
See [Ask AI](./ask-ai).
