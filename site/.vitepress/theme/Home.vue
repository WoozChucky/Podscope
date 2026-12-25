<script setup lang="ts">
import { withBase } from 'vitepress'

const repo = 'https://github.com/WoozChucky/Podscope'
const download = `${repo}/releases/latest/download/Podscope-Setup.msi`
const img = (name: string) => withBase(`/img/${name}.webp`)

const steps = [
  {
    image: 'step-events',
    title: 'What happened',
    text: 'The pod opens on its events, with the whole message and how often it came.',
    alt: 'Events of the pod: Back-off restarting failed container, and how often'
  },
  {
    image: 'step-summary',
    title: 'What state it is in',
    text: 'It ends with exit code 1, again and again. The state comes first, then the details.',
    alt: 'Summary of the pod: Error, container worker, exit code 1'
  },
  {
    image: 'step-yaml',
    title: 'Why',
    text: 'There it is: the command ends with exit 1. Change it in the Deployment, and see old and new side by side before you save.',
    alt: 'YAML of the pod, with the command: echo starting; sleep 5; exit 1'
  }
]

const more = [
  ['Helm', 'Releases with the health of everything they installed. Install, upgrade, roll back.'],
  ['Flux and External Secrets', 'Pages of their own when the cluster has them. Reconcile, suspend, resume, refresh.'],
  ['Logs, shells and files', 'The logs of all pods of a workload in one view. A shell for any container, also when its image has none. Files to and from it.'],
  ['Port forwards', 'Start one from a pod or a Service, open it in the browser, stop it from the status bar.'],
  ['Usage and cost', 'Charts from Prometheus or metrics-server. Costs from OpenCost, Kubecost or an estimate.'],
  ['Any resource', 'Live lists of built-in kinds and of every CRD, with YAML editing that rejects misspelt fields.']
]
</script>

<template>
  <div class="home">
    <header class="hero">
      <h1>Find out why the pod won’t start.</h1>
      <p class="lead">
        Podscope is a desktop app for Kubernetes. It shows what is wrong in a cluster, takes you to the
        reason, and lets you fix it in the same window.
      </p>
      <div class="actions">
        <a class="button main" :href="download">Download for Windows</a>
        <a class="button" :href="withBase('/features')">See all features</a>
      </div>
      <p class="fine">Free and open source. Windows 10 and 11, 64-bit. Early: expect changes before 1.0.</p>
      <div class="shot">
        <img class="on-dark" :src="img('overview-dark')" width="1360" height="860"
          alt="The Overview of a cluster: CPU and memory over the last hour, and how much of the nodes is in use, requested and limited" />
        <img class="on-light" :src="img('overview-light')" width="1360" height="860"
          alt="The Overview of a cluster: CPU and memory over the last hour, and how much of the nodes is in use, requested and limited" />
      </div>
    </header>

    <section class="trail">
      <h2>One click on the warning</h2>
      <p class="lead">A container in <code>shop</code> keeps crashing. The Overview has it among its warnings.</p>
      <img class="frame" :src="img('step-warning')" width="1110" height="228" loading="lazy"
        alt="Warnings on the Overview: Back-off restarting failed container worker" />
      <ol class="steps">
        <li v-for="step in steps" :key="step.image">
          <h3>{{ step.title }}</h3>
          <p>{{ step.text }}</p>
          <img class="frame" :src="img(step.image)" width="520" height="560" loading="lazy" :alt="step.alt" />
        </li>
      </ol>
    </section>

    <section class="act">
      <div>
        <h2>Then do something about it</h2>
        <p>
          Right-click offers what fits the object. A Deployment can be scaled, restarted, paused or rolled
          back. A CronJob can run now. A node can be drained.
        </p>
        <p>
          Podscope says what else a deletion takes with it. If someone replaced the object while you were
          looking at it, it refuses to touch the new one.
        </p>
        <p>
          Lock a cluster, and Podscope changes nothing in it until you unlock it. What you are not allowed to do
          is grey and says why.
        </p>
      </div>
      <img class="frame" :src="img('menu')" width="800" height="640" loading="lazy"
        alt="The context menu of a Deployment: logs of all pods, restart, scale, pause rollouts, roll back, show pods" />
    </section>

    <section class="more">
      <h2>The rest of the cluster</h2>
      <dl>
        <div v-for="[name, text] in more" :key="name">
          <dt>{{ name }}</dt>
          <dd>{{ text }}</dd>
        </div>
      </dl>
    </section>

    <section class="quiet">
      <h2>It keeps to itself</h2>
      <ul>
        <li>No account and no telemetry.</li>
        <li>It connects with your kubeconfig, and can do only what that allows.</li>
        <li>
          <a :href="withBase('/ask-ai')">Ask AI</a> is off until you choose a provider, a local model if you
          like. It can look things up in the cluster and change nothing.
        </li>
        <li>At the start it asks GitHub whether there is a newer version. You can turn that off.</li>
      </ul>
    </section>

    <section class="get">
      <h2>Have a look at your cluster</h2>
      <div class="actions">
        <a class="button main" :href="download">Download for Windows</a>
        <a class="button" :href="repo">Read the source</a>
      </div>
      <p class="fine">
        It installs for your user only, without administrator rights. The installer is not code-signed yet, so
        Windows may ask first: <a :href="withBase('/install')">what to do then</a>.
      </p>
    </section>
  </div>
</template>

<style scoped>
.home {
  max-width: 1160px;
  margin: 0 auto;
  padding: 0 24px 96px;
  color: var(--vp-c-text-1);
}

h1,
h2,
h3 {
  font-stretch: 122%;
  color: var(--vp-c-text-1);
  text-wrap: balance;
}

h1 {
  max-width: 13em;
  font-size: clamp(2.4rem, 6.4vw, 5rem);
  font-weight: 760;
  line-height: 1.02;
  letter-spacing: -0.03em;
}

h2 {
  font-size: clamp(1.6rem, 3.2vw, 2.4rem);
  font-weight: 700;
  line-height: 1.12;
  letter-spacing: -0.02em;
}

h3 {
  font-size: 1.1rem;
  font-weight: 680;
  line-height: 1.3;
}

p,
li,
dd {
  line-height: 1.6;
  color: var(--vp-c-text-2);
}

code {
  font-family: var(--vp-font-family-mono);
  font-size: 0.9em;
  color: var(--alarm);
}

section {
  margin-top: clamp(72px, 11vw, 136px);
}

.hero {
  padding-top: clamp(48px, 8vw, 96px);
}

.lead {
  max-width: 38em;
  margin-top: 20px;
  font-size: 1.15rem;
}

.trail .lead {
  margin: 12px 0 28px;
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  margin-top: 28px;
}

.button {
  padding: 11px 20px;
  border: 1px solid var(--vp-c-divider);
  border-radius: 4px;
  font-weight: 620;
  color: var(--vp-c-text-1);
  transition: border-color 0.15s, background-color 0.15s;
}

.button:hover {
  border-color: var(--vp-c-brand-1);
}

.button.main {
  border-color: var(--vp-c-brand-1);
  background: var(--vp-c-brand-1);
  color: var(--vp-c-bg);
}

.button.main:hover {
  background: var(--vp-c-brand-2);
}

.button:focus-visible,
a:focus-visible {
  outline: 2px solid var(--vp-c-brand-1);
  outline-offset: 3px;
}

.fine {
  max-width: 44em;
  margin-top: 16px;
  font-size: 0.92rem;
}

.fine a,
.quiet a {
  color: var(--vp-c-brand-1);
  text-decoration: underline;
  text-underline-offset: 3px;
}

img {
  display: block;
  width: 100%;
  height: auto;
}

.shot,
.frame {
  overflow: hidden;
  border: 1px solid var(--vp-c-divider);
  border-radius: 6px;
}

.shot {
  margin-top: clamp(36px, 6vw, 64px);
  box-shadow: 0 24px 64px rgb(8 14 22 / 22%);
}

.dark .on-light,
html:not(.dark) .on-dark {
  display: none;
}

/* The warning, and the line that runs from it to the reason. */
.steps {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 24px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.steps li {
  position: relative;
  display: flex;
  flex-direction: column;
  padding-top: 40px;
}

.steps li::before {
  content: '';
  position: absolute;
  top: 0;
  left: 20px;
  width: 2px;
  height: 30px;
  background: var(--alarm);
}

.steps li:last-child::before {
  background: var(--vp-c-brand-1);
}

.steps p {
  flex: 1;
  margin: 6px 0 16px;
}

.act {
  display: grid;
  grid-template-columns: 5fr 8fr;
  gap: clamp(28px, 5vw, 64px);
  align-items: center;
}

.act p {
  margin-top: 16px;
}

.more dl {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 0 32px;
  margin-top: 28px;
}

.more dl div {
  padding: 18px 0 24px;
  border-top: 1px solid var(--vp-c-divider);
}

.more dt {
  font-stretch: 112%;
  font-weight: 680;
}

.more dd {
  margin: 6px 0 0;
}

.quiet {
  display: grid;
  grid-template-columns: 5fr 8fr;
  gap: clamp(28px, 5vw, 64px);
}

.quiet ul {
  margin: 0;
  padding: 0;
  list-style: none;
}

.quiet li + li {
  margin-top: 14px;
}

@media (max-width: 860px) {
  .steps,
  .act,
  .quiet,
  .more dl {
    grid-template-columns: 1fr;
  }

  .quiet {
    gap: 20px;
  }
}
</style>
