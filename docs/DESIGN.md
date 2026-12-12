# Design System — Senvakara

**Status:** describes the native Slint interface in `apps/senvakara/ui` as restyled on 2026-11-23 after a static analysis of Termius's shipped dark theme (ADR-023). It replaces the earlier proposal written for the Tauri + React UI. The tokens below are read from `apps/senvakara/ui/theme.slint`; when they disagree, the file wins and this document is out of date.

Direction, pinned by the owner: close to Termius (layout, type scale, surfaces and metrics were measured from its shipped stylesheets), with Senvakara's own accent; dark only; no emoji or glyph characters as icons; clean, light, professional, easy to understand. The surface contract is in `.impeccable/surfaces/apps-senvakara-ui-main-slint.md`.

## 1. Principles

- **Always show the machine.** Every device, session and confirmation names the host and route it uses. The route trail ("RAFGT > USB") and the host's colour carry this.
- **Sessions are tabs; the inventory is Home.** Terminals, files, screens, logs, remote desktops, workspaces and runs live as tabs and keep running when the user looks elsewhere.
- **Details and forms in the inspector, not in modals.** A modal appears only when the user must decide before anything happens: confirmations, trusting a host key, pairing a phone.
- **Honest state.** State is a word plus a shape; colour only reinforces it. A disabled control says why.
- **Quiet chrome.** One small type scale, hairlines instead of boxes, no shadows except under overlays.

## 2. Structure

```text
+--------------------------------------------------------------------------+
| native Windows title bar                                                 |
+--------------------------------------------------------------------------+
| [Home] [session tab] [session tab] ... [+][v]                 tab strip  |
+-----------+------------------------------------------+-------------------+
| Senvakara | [New host] [search ..............]    (R)| inspector         |
| Hosts     |------------------------------------------| (selected item:   |
| Devices   | Hosts   1 of 2 hosts reachable           |  header, state,   |
| Keychain  | [card] [card] [card]                     |  actions, Health  |
| Workspaces| Group name                               |  and Details      |
| Workflows | [card] [card]                            |  cards, forms)    |
| Settings  | Activity (transfers, installs)           |                   |
+-----------+------------------------------------------+-------------------+
```

- **Tab strip (46 px, `shell`):** pinned Home and SFTP (as in Termius: SFTP shows the SFTP pane, opening one if none is open; that pane is not repeated in line), then one 32 px pill tab per session. A session tab starts with a 22 px tile filled with the hue of the machine it runs on and the icon of its kind (terminal, screen, logcat, files, desktop, workspace, run); the active tab is filled `surface-hover`, the others carry a faint white wash. Tabs that do not fit scroll sideways with the mouse wheel, and the active one is scrolled into view. Closing a running session asks first. "+" opens the New Tab page (search over recent connections, hosts, local shells, phones and SFTP; the pick takes the page's place in the strip); the chevron next to it is a menu of local shells, then hosts, then phones, whose first nine entries answer to Ctrl+Shift+1 to 9.
- **Sidebar (196 px, `surface`):** the product name, then Hosts, Devices, Keychain, Workspaces, Workflows; Settings at the bottom (Workflows replaced Automations, WF-IMPL-01). Workflows is a canvas between a module palette (left) and the inspector (right): cards carry a hue tile, title, category · machine and a state word with its shape; "runs on" links are dashed, order links solid, "uses the service of" links in `info`. Zoom scales positions and sizes in Rust (the software renderer cannot scale, ADR-028). Outline shows the same nodes as a keyboard list; the inspector's "Connect to" does what dragging a handle does. Items are 36 px, radius 10, 14 px medium labels with a count on the right.
- **Pages:** `PageToolbar` is a single row in the same order on every page: the page's own actions on the left, starting with its filled `ToolButton` (`+ New host`, `+ Add over Wi-Fi`, `+ New key`, `+ New workspace`, `+ New recipe`), then the compact search / SSH quick-connect field (Hosts, Devices), and Refresh on the far right; then a hairline, the page title (`SectionHeader`) and content with 24 px side padding. The add button is always there, also when the list is empty; the empty state (Workspaces, Hosts, Devices, Keychain) carries no button of its own and names the toolbar's in its sentence. The accent fill is kept for the one action that completes a form or triggers quick connect (Connect, Save, Build and deploy). Hosts and Devices are separate pages.
- **Inspector (352 px, `ground`):** opens for the selected host or device: a header with the hue tile, then state, actions and titled cards (Health, Details, Network paths). A form that has been typed into is never discarded without asking.
- **Command palette:** Ctrl+Shift+K. Window shortcuts use Ctrl+Shift (T New Tab page, 1 to 9 the nth entry of the "+" menu, W close tab, C copy, V paste) so plain Ctrl keys reach the shell.

## 3. Tokens

| Role | Token | Value |
|---|---|---|
| Tab strip, terminal background | `shell`, `term-ground` | `#141729` |
| Work area, inspector, fields inside cards | `ground`, `field` | `#1d2033` |
| Sidebar, cards, menus, dialogs | `surface` | `#282b3d` |
| Hover | `surface-hover` | `#32364a` |
| Selected | `surface-selected` | `#3e4257` |
| Hairline | `hairline` | `#31344a` |
| Control border | `hairline-strong` | `#43475c` |
| Text | `text` | `#f5f6fa` |
| Secondary text | `text-muted` | `#a1a5b8` |
| Hints, disabled | `text-faint` | `#868b9f` |
| Primary action, selection, focus | `accent` / `accent-hover` / `accent-ink` | `#5bc4ae` / `#7dd3c1` / `#062520` |
| State | `success`, `warning`, `danger`, `info` | `#5fcf8f`, `#f8aa4b`, `#f4676a`, `#58adf8` |

**Host hues** (one per host, by position in the host list): `#5bc4ae`, `#6fa8f5`, `#a58bf0`, `#e487b8`, `#ee9a62`, `#d9be5a`, `#86ce77`, `#5cc3dc`. Icon tiles are filled with the hue and carry a dark glyph (`tile-ink`, `#141729`), as Termius's OS tiles do.

**Type:** Inter 4.1 (Regular, Medium, SemiBold), bundled in `ui/fonts` under the SIL Open Font License; Termius's own face (CircularXX) is commercial. Sizes 12 (`text-small`), 14 (`text-body`, the base), 18 (`text-title`) and 22 (`text-display`); weights 400, 500 (`weight-medium`: names, labels, buttons, tabs, sidebar) and 600 (`weight-strong`: headings, primary buttons). Hierarchy comes first from tone (`text` against `text-muted`), then size, then weight. Cascadia Mono only for terminals, paths, serials, fingerprints and logs. (Before 2026-11-23 the family was given as "Segoe UI Variable", a name Windows does not register, so a fallback face was drawn; that was the "too thin" text.)

**Metrics:** 36 px rows, fields and buttons (30 px small), radius 10 (6 small, 14 for cards, 18 for dialogs), spacing 4 / 8 / 12 / 16 / 20 / 24 / 32, host cards 64 px high and at least 300 px wide with a 40 px tile, 2 px accent border on the selected card, 150 ms state transitions, menus with a 30 px soft shadow.

**Terminal palette:** 16 ANSI colours tuned to the theme in `apps/senvakara/src/term/palette.rs` (background `#141729`); the 256-colour cube and true colour are passed through.

## 4. Components

All in `apps/senvakara/ui/components`. Every interactive one reacts to hover, press and keyboard focus (1 px accent border) and exposes an accessible role and label.

- **Controls** (`controls.slint`; `widgets.slint`, which re-exports the files in `widgets/`): `Button` (primary, secondary, danger, ghost), `IconButton` (icon only; every one shows a tip after a short rest, as `tooltip` is on by default: the name, the shortcut where a real one exists and, when disabled, why; the tip stays inside the window, opens below a button at the top edge, and a button whose parent clips sets `tooltip: false`), `TextField` (with error text and a masked variant), `BoundField`, `Select` (a themed field with a pop-up list; Up and Down change the pick), `CheckBox`, `Segmented`, `SearchField`, `ProgressBar`.
- **Status and text:** `StatusMark` (live = filled dot, idle = ring, busy = half-filled ring, attention = filled square, each with a word), `Notice` (danger, warning, info, success), `Reason` (why a control is unavailable), `DetailRow`, `MeterRow`, `GroupTitle`, `PageTitle`, `Hint`.
- **Forms** (`widgets/form.slint`): `IconField` (a field with a leading icon and an optional icon button at its end), `TextArea`, `Chip` and `ChipRows` (lines packed in Rust), `MenuRow` for pop-up lists, `LinkRow`, `ToolButton`. The host form and the key form group their fields in `Card`s. A pop-up list (`PopupWindow`) is used for the key menu of the host form, the "New key" chevron and the menu next to "+" in the tab strip.
- **Lists:** `ItemCard` (filled hue tile, name, route or address, state in a fixed right-hand cell, context menu), `SidebarItem`, `ActionList`, `JobList`.
- **Page layout** (`widgets/layout.slint`): `SectionHeader` (page title and state line), `EmptyState` (icon, title, sentence; no button), `PageToolbar`, `Card`, `CardGrid`, `GroupTitle`, `PageTitle`.
- **Overlays:** `DialogFrame`, `ConfirmDialog` (lists exactly what is affected), `WirelessDialog`, `PaletteOverlay`. `RdpDialogHost` (`rdp-dialog.slint`, ADR-041, proof of concept) holds the questions of the embedded Remote Desktop client: trust a certificate (fingerprint in groups of four hex digits, monospace; subject, issuer, expiry, security), a changed certificate (trusted and presented fingerprint side by side, a danger notice, the keyboard starts on Cancel), the password (masked, "Remember for this host" off by default) and the wait of "Check certificate".
- **New Tab page** (`new-tab.slint`): `NewTabView` draws the `Launcher` global (search field, sections of 40 px rows with a `LaunchIcon` tile in the host's colour); it is hosted by `PanelHost` as kind `new-tab`.
- **Session views:** `TermView`, `MirrorView`, `LogcatView`, `FilesView`, `DesktopView`, `RunView`, `WorkspaceView`, hosted by `PanelHost` so the same view works as a tab or as a workspace panel. `DesktopView` also shows a Remote Desktop host opened with "Open here" or added as a workspace panel (the picker lists such hosts under "RDP"): the picture is scaled to fit, the session is not resized with the window, and an ended session offers "Reconnect" and "Open in Remote Desktop Connection".
- **Icons:** monochrome 16 px stroke SVGs in `ui/icons`, tinted from `Theme` with `colorize`. No emoji or glyph characters.

## 5. Behaviour rules

- A control that cannot be used stays visible with a sentence explaining why.
- Every action that changes a phone shows the phone, the host and route, the serial and what will happen, and is bound to the serial the user saw.
- Destructive actions and anything that ends a running session ask first. Escape or a click outside cancels a dialog.
- Errors are sentences that name the problem and, where there is one, the way out. The raw backend code stays in the log.
- Heavy streams (screen, desktop, logs, metrics) run only while something shows them.

### 5a. Workflows canvas (ADR-039, plan phase 11)

- **Pointer.** A drag on empty canvas draws a selection rectangle; it never pans. Pan is Space held while dragging, the middle button, the wheel, or the Hand tool (H, a left drag pans). Ctrl and the wheel zoom. A hint ("Drag to select · Space+drag or middle button to pan") shows centred above the canvas tools until the first press in the session. The canvas tools (Hand tool, Undo, Redo, Auto layout, then Zoom out, the zoom percent, Zoom in and Zoom to fit) are buttons in a bar at the bottom centre of the canvas; each one's tip names the action, its shortcut and, when it cannot be used, why. The percent is a small text button that resets to 100 %. Shift+1 zooms to fit all nodes and frames (never past 100 %), Shift+2 to the selection; both centre the content and the view is saved with the workflow. The Outline has no canvas and no zoom.
- **Selection.** Click selects one card; Ctrl-click or Shift-click toggles; a drag selects what the rectangle touches; Ctrl+A selects all and Esc clears. A selection of several cards moves together by one delta, snapped to 16 units (Alt skips the snap). Edges can be selected and deleted. Every edit, the layout included, goes through one Undo/Redo stack (Ctrl+Z, Ctrl+Y); the earlier layout-only undo is gone, and Undo and Redo say why they are unavailable. A pending save is written when the window closes.
- **Keys and menus.** Each shortcut is declared once and calls one `command(id)`. Right click opens one styled pop-up with items for a node, a multi-selection, an edge, a frame or the empty canvas (a native menu would sit outside the theme). The Outline offers the same operations from the keyboard.
- **Frames.** A titled, coloured rectangle (Ctrl+G groups the selection, Ctrl+Shift+G ungroups). Membership is geometric: a node belongs to the smallest frame that holds its centre, decided when a gesture starts. A frame has eight colours (Teal, Blue, Violet, Pink, Orange, Yellow, Green, Grey; `Theme.frame-hues`), shown as a low-alpha fill with an edge in the hue; the title is always text, at the top left inside the frame in body size, so colour never names a frame alone. The Outline lists frames as headings.
- **One accent action.** The workflow's Run is the only accent-filled button on the page. Check only, the workflow menu, Undo and the rest are secondary.
- **Per-node actions.** A card offers the one action that fits its state (Install, Start, Restart) as a small outlined pill, shown from 80 % zoom and hidden while a run goes. It acts on that node only, and its accessible label and confirmation end in "(this node only)". Stop and Restart ask first and name the host and the risk.
- **Status on a card.** One word with its shape, from the first source that has something to say: the live run (Waiting, Running since, Done in, Failed with its kind, Skipped with its reason), a dry run's verdict, "Review script" or "Needs setup", the node's state on its host (Not installed, Running, Degraded, Stopped, Failed, Needs apply, Unknown, Not supported on <system>), how the step ended in the last run, the card's own state. A service's one-line summary sits under it. The run bar under the canvas shows mode, state, steps done of all, Cancel, Open log and Retry failed; starting a run keeps the canvas in front.
- **Icons.** Every module has one of Senvakara's own drawings (`apps/senvakara/ui/icons`, `own/`); a module without an `icon` key falls back to its category's icon. No third-party logo ships. Of the brands of the bundled modules that were read, none clearly allows a recoloured, small logo inside another tool (the policies forbid colour changes, ask for permission, or could not be found), and the owner's rule when in doubt is not to bundle. Each brand, its terms and the deciding sentence are in `apps/senvakara/resources/BRAND_GLYPHS.md`. A glyph could be added later only after that review (`BRANDS` in `workflows/icons.rs` is empty).
- **Width.** The Workflows toolbar is one row that gives up pieces in a fixed order as the page narrows (save chip text, view tab width, the words of "New workflow"); it fits from about 694 px. Zoom is not in it: the controls are in the canvas tool bar. It never widens the page and pushes a panel off screen; at 1280 px Run and the whole inspector are visible.
- **Side panels.** The left panel and the settings panel ("Settings") each start with a header: the title and a button that collapses the panel. The left panel has two tabs under its header, "Nodes" (the node list) and "Layers"; its title is the tab's name and the chosen tab lasts for the session. A collapsed panel leaves a small bar with the same title and button over the canvas corner it came from (top left, top right), so one click brings it back; the toolbar holds no panel buttons. Each panel's inner edge is a grip: a drag changes the width (node list 200 to 400 px, settings 336 to 560 px, `Theme.palette-*` and `Theme.inspector-*`), a double click or Enter restores the default, Left and Right step it. The canvas keeps at least 320 px (`Theme.canvas-min`); when the page is too narrow the node list gives way first. Both minimums plus the canvas set the floor of 868 px of page width (`Theme.workflows-room`). The widths last for the session.
- **Layers.** The "Layers" tab lists what is on the canvas as a tree (`layers.slint`, rows built by `workflows/layer_tree.rs`): a frame holds the frames that lie wholly inside it and the nodes whose centre it contains (ADR-040), nodes in no frame are at the top level, and each level is ordered by canvas position, top to bottom and then left to right. A row is 30 px: an indent per level, a chevron on a frame that holds something, an icon (the frame icon in the frame's colour, or the node's own picture) and the title, cut with an ellipsis. A click selects the node or frame on the canvas and pans it to the middle at the current zoom when it is not all on screen; Ctrl+click toggles a node and Shift+click adds it, as in the Outline; a frame is selected alone. A selected row has the selection fill, an accent bar on its left and a heavier title, and follows a selection made on the canvas. The list is one Tab stop: Up and Down move the keyboard's row (accent outline), Left folds a frame or steps to the frame around, Right unfolds it or steps into it, Home and End jump, Enter or Space selects. Folded frames last for the session. An empty workflow shows the line "Nothing on the canvas yet". The rows are not rebuilt while a drag is going, nor while the tab is hidden.

### 5b. Monitoring section (plan phase 13)

Built from the lanes' code; none of it has been seen in the running app (TESTING.md section 11.5).

- **Structure.** The Monitoring section (`apps/senvakara/src/monitoring`, `ui/screens/monitoring`) draws view models built in Rust. Its left list holds "All apps", "Hosts", "Connections", "Hub" and the apps; an app page has the tabs Overview, Metrics, Uptime, Logs, Errors, Access, Security, Deploys and Alerts (a tab shows only for an app whose components can fill it). A tab is one variant in `monitoring/tabs.rs`, one `.slint` file, its properties in the `Monitoring` global and one Rust module; a column value of All apps is filled in `monitoring/table.rs::cell`.
- **Reading.** Hosts are read only while the section is on screen: `monitoring_sync` (called on a section change, a tab change, a minimise and on exit) tells the scheduler and holds one watch for all apps, plus one per SSH host while the Hosts page is open. A watch's sink only queues the event; the UI thread drains it. Logs, Access, Security, Deploys and Alerts read on demand only (opening the tab, a range change, an explicit button), one read at a time, with a request counter that drops stale answers; nothing is read on a timer.
- **Live window.** Live values are kept in a ring per component and per app (60 minutes, at most 1,800 samples), never written to disk and dropped when the section closes. The Metrics tab shows one component at a time and feeds one `ChartGroup` from those rings; Logs and Access each own a `ChartGroup` with refresh off. The section's only timer moves the charts with the clock; it reads no host, but when the range then shown reaches beyond the history already held, it can start one read of the agent's history (one at a time; see History).
- **History.** When the host of the charted component has an agent, the Metrics presets beyond the live window can be picked and the part before the live window is read from the agent (`monitoring/history.rs`, at most 1,500 points per line, a request counter drops stale answers); without an agent those presets are locked and the tab says why. The clock tick above can start such a read, so "nothing is read on a timer" holds for Logs, Access, Security, Deploys and Alerts only.
- **Missing values.** A value that could not be read shows its reason sentence ("needs the agent", "needs alert rules", a provider's limit), never 0. A missing hub value shows its reason sentence, never 0.
- **Text from outside.** Every string from a host or a provider goes through `wording::plain` with a cap; log lines are cut at 600 characters in the list and 4,000 in the detail view, build logs at 2,000 lines of 400 characters.
- **Hub.** Hub secrets (heartbeat token, source-map upload token) are shown once in a dialog with a copy button per line; they are never kept in a property after the dialog closes. Text from the hub is always cut plain text, never a link. The Uptime and Errors panels are one component each, drawn on the Hub page and on the app tab.
- **Tokens.** A provider token is held in Rust in a buffer that is zero-filled when dropped; the field is emptied before the provider is asked, and saving needs an accepted check.
- **Alerts.** The alert sink runs off the UI thread; it sets a flag and wakes the UI thread, which re-reads the counts. App rows show open alerts, the navigation entry shows unread alerts, and viewing the Alerts tab marks them seen. "Jump to the cause" maps a chart to Metrics with the alert's range, a log line to its tab, a deployment or repository alert to Deploys; an error issue says it needs the errors hub.
- **Width.** Tables and the Overview scroll sideways; the window's minimum width in Monitoring is `monitoring-room` (1040 px) plus the sidebar.
- **Theme.** Added tokens: `monitoring-*`, `log-line`, `log-*-column`, `log-detail`, `bar-row`, `bar-track`, `bar-gap`, `sec-mark-column`, `sec-detail-column`. New shared components under `ui/components/monitoring`: chart, stat, state bar, time range, table, bar list. The column widths are first guesses.
- **Host card.** The host card on Home still uses its own 5 s timer (ADR-056).

## 6. Accessibility

Keyboard reachable throughout, visible focus, text contrast of at least 4.5:1 on its surface for normal text, state never by colour alone, accessible labels on icon-only buttons. Not yet audited with a screen reader (QA-05).

## 7. Known gaps

- No light theme (owner decision).
- The title bar follows the Windows theme rather than being forced dark.
- Minimum window size 900 x 560 has not been checked on every screen.
- The monospace face is the system's Cascadia Mono, not a bundled font.
- Workflows canvas: window widths below 1280 px, every node icon at 16 px in the Outline, the low-zoom look of frames and the pan gestures other than the wheel were not checked in the running app; the list is in TESTING.md section 10.
- Monitoring section: nothing was checked in the running app (layout, keyboard, screen reader, widths); a certificate date and the state of a rule (pending, no data) are not shown yet; the list is in TESTING.md section 11.5.
