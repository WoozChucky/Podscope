import { defineConfig } from 'vitepress'

const repo = 'https://github.com/WoozChucky/Podscope'
// The path GitHub Pages serves the site under: the name of the repository.
const base = '/Podscope/'

export default defineConfig({
  title: 'Podscope',
  description: 'A free, open-source desktop app for Kubernetes. See what is wrong in a cluster, find out why, and fix it in the same window.',
  lang: 'en-GB',
  base,
  cleanUrls: true,
  lastUpdated: true,
  // The site's own README is for the repository, not a page.
  srcExclude: ['README.md'],
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: `${base}logo.svg` }],
    ['meta', { property: 'og:title', content: 'Podscope: find out why the pod won’t start' }],
    ['meta', { property: 'og:description', content: 'A free, open-source desktop app for Kubernetes on Windows.' }],
    ['meta', { property: 'og:image', content: `https://woozchucky.github.io${base}img/social.png` }],
    ['meta', { name: 'twitter:card', content: 'summary_large_image' }]
  ],

  themeConfig: {
    logo: { src: '/logo.svg', alt: '' },
    nav: [
      { text: 'Install', link: '/install' },
      { text: 'Features', link: '/features' },
      { text: 'Ask AI', link: '/ask-ai' },
      { text: 'Roadmap', link: `${repo}/blob/main/ROADMAP.md` }
    ],
    outline: { level: [2, 3] },
    search: { provider: 'local' },
    editLink: {
      pattern: `${repo}/edit/main/site/:path`,
      text: 'Edit this page on GitHub'
    },
    socialLinks: [{ icon: 'github', link: repo }],
    footer: {
      message: `<a href="${repo}/issues/new/choose">Report a problem or suggest a feature</a>`,
      copyright: 'Released under the MIT License.'
    }
  }
})
