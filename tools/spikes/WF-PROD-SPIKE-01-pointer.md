# WF-PROD-SPIKE-01 — Pointer buttons, modifiers and context menus on the canvas

Date: 2026-12-03. Slint `=1.19.0`. Method: reading the pinned crate sources in the cargo registry (`i-slint-core-1.19.0`, `i-slint-common-1.19.0`) and the 1.19.0 docs. Nothing was run; the runtime check on Windows with the software renderer belongs to the tasks that build each gesture.

Question: can the canvas tell mouse buttons and modifier keys apart without a new dependency, and does a right-click reach a context menu when a `TouchArea` covers the card?

**Result: go.** Every gesture in ADR-039 has a documented or source-backed mechanism.

## Findings

1. **`PointerEvent` carries the button and the modifiers.** Fields: `button`, `kind`, `modifiers` (`KeyboardModifiers`), `touch_finger_id` (`i-slint-common-1.19.0/builtin_structs.rs:79-88`). Ctrl-click and Shift-click can be read in `pointer-event`.
2. **A `TouchArea` grabs on any button.** A press with any button sets its grab, fires `pointer-event` with `kind: down` and that button, and returns `GrabMouse`; `moved()` fires while the grab is held, and the release fires `pointer-event` with `kind: up` (`i-slint-core-1.19.0/items/input_items.rs:124-197`). `pressed`, `pressed-x/y` and `clicked` are left-button only. So a middle-button pan is: remember the start in `pointer-event` (down, middle), follow `moved()` with `mouse-x/y`, stop on up.
3. **Move events carry `button: other`.** The button of a drag has to be remembered from the down event (same source lines).
4. **`ContextMenuArea` takes the right press before its children.** Its `input_event_filter_before_children` intercepts a right-button press when it is enabled and no nested enabled `ContextMenuArea` lies under the pointer (`i-slint-core-1.19.0/items.rs`, `impl Item for ContextMenu`). A card's `TouchArea` therefore does not swallow the right-click, and a `ContextMenuArea` per card inside one for the canvas resolves to the innermost. The Menu key and Shift+F10 on Windows open it too, and `show(Point)` opens it from code.
5. **Shortcuts.** `KeyBinding { keys: @keys(Control + Z); activated => {} }` inside a `FocusScope` is documented for 1.19.0 (Key Handling Overview). Two bindings with the same keys are undefined, so each shortcut is declared once.

## Not checked here

- How the native context menu looks on Windows next to the app's own popups (it is already used in `ui/components/widgets/rows.slint` and `ui/components/files-view/table.slint`).
- Space-held tracking through `key-pressed`/`key-released` when focus leaves the canvas mid-gesture.
- The resize cursor names for frame handles.
- Whether a `Menu` inside `ContextMenuArea` accepts `for`/`if` children for per-target items.
