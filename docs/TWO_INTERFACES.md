# Two interfaces

Podscope draws its window in one of two ways, and the user chooses which:

- **Web view** (`podscope-ui-dioxus`), drawn with Dioxus in WebView2. It is the default.
- **Native** (`podscope-ui-gpui`), drawn with GPUI. It starts no browser. It is marked as a preview.

Both have the same features, texts, colors and shortcuts, and use the same settings. Fonts, scroll
bars and small distances may differ.

## Structure

| Crate | Contents |
|---|---|
| `podscope-core` | Pages, tabs, tables, dialogs, commands and texts. No UI toolkit |
| `podscope-ui-dioxus`, `podscope-ui-gpui` | Draw the core's state and pass on what the user does |
| `podscope` | Starts the chosen interface, or the MCP server |

`src/architecture_tests.rs` checks that nothing but the two interface crates needs a UI toolkit, and
that neither of them needs the toolkit of the other.

A part of the window, such as a resource table, is a `Model` in the core:

- It is a plain struct. `update` is the only way to change it, with a message such as "the filter was
  typed" or "rows arrived". It does no input or output, so its tests need no window and no cluster.
- What it wants done comes back as requests. The core does the work on Tokio and sends the results
  back as messages.
- What to draw, such as the visible rows in order, comes from the model too. An interface does not
  filter, sort or format.

Pages, tabs, commands and dialogs are enums that both interfaces match without a catch-all. Something
new does not compile until both handle it.

The colors are one table in the core. A test fails if `main.css` differs from it.

GPUI comes through `gpui-kit`, pinned to an exact version, because its API still changes.

## Choosing and starting

The choice is in the About window and in the command palette, and is saved as `interface`. It takes a
restart. `--interface web` or `native` applies to one start.

Podscope notes on disk that an interface is starting, and removes the note once something was drawn. If
the chosen interface did not come up twice in a row, the next start uses the other one and says why.

## Plugins

Plugins are experimental and not part of the app. They do not draw: they return a `UiDocument` with
texts, states, buttons and tables, which the app checks. No plugin has to know which interface runs.

When plugins are enabled, the state of a plugin's page belongs in `podscope-core` like any other, and
both interfaces have to draw every `UiComponent`.
