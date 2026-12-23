# The Podscope website

The source of https://woozchucky.github.io/Podscope/, built with [VitePress](https://vitepress.dev/). The
front page is `.vitepress/theme/Home.vue`; the others are the Markdown files here.

Node.js is needed only for the site: VitePress 2 needs 22.12 or later. To preview it, from this directory:

```sh
npm ci && npm run docs:dev
```

`npm run docs:build` fails on a broken link between pages. The [site workflow](../.github/workflows/site.yml)
builds the site for pull requests that touch it, and publishes it to GitHub Pages from `main`.

Take screenshots of a test cluster, never of a real one.
