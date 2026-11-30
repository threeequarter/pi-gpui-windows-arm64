# Pi GPUI

This is a personal fork of [bytesbay/pi-gpui](https://github.com/bytesbay/pi-gpui), diverged at upstream 0.2.5. It does not maintain compatibility with the original: features are added and removed freely, and upstream changes are not tracked. Windows ARM64 is the primary target; macOS and Linux are not verified here. The install and release links below point to the original project — this fork is built from source.

A native GUI for the [pi](https://github.com/earendil-works/pi) coding agent, written in Rust with [GPUI](https://www.gpui.rs), the UI framework behind Zed. No Electron, no webview. It runs the pi you already have over RPC, with the same models, extensions, skills and sessions you use in the terminal. For Windows, macOS and Linux.

The app is 16 MB, its window is up in about 0.4 s, and it uses about 75 MB of memory at idle. Electron clients for pi take 0.5 to 1.1 s and 190 to 430 MB. Measured on an M1 Pro with no projects open, counting each app's own processes ([method and script](docs/BENCHMARKS.md)).

[![MIT](https://img.shields.io/badge/license-MIT-111)](LICENSE)

[Download](https://github.com/bytesbay/pi-gpui/releases/latest) · [中文](docs/README.zh-CN.md)

## Fork changes

Since diverging from upstream 0.2.4 (upstream 0.2.5 was merged once, before the fork moved on):

**Added**

- Windows support: native window frame, hidden console windows, embedded app icon. ARM64 is the verified target.
- A git client in the Changes panel: staging, commit/amend, stash/unstash, branch switching and deletion, fetch/pull/push with rebase-before-push, per-file discard, diff views, and a file tree from git status. Projects may hold nested git repositories.
- Commit message generation with a choice of model (`commit_message_model`), and a `pin_panel_sizes` setting.
- File viewer: windowed and movable, image preview, Mermaid diagrams (in the viewer, in Markdown and in PDF export), Markdown-to-PDF export, cross-line selection, reload on disk change, File/Inline/Split diff modes.
- Files panel operations: create, rename, cut/copy/paste, delete to Trash, open with the default app, multi-select with batch operations, drag-and-drop within the tree and from the system file manager.
- `@` file completion in the composer; message editing.
- Extension widgets and displayed messages in the transcript; memory bootstrap cards.
- MCP server status with reconnect in the sidebar footer.
- A project watcher: Files and Changes refresh on disk changes and follow the selected project, not the active session.
- Workspace favorites, UI scaling, window state persistence, a chat scrollbar.
- Zed's Ayu light/dark theme pair with raised light-theme contrast; a flat, square look (no rounded corners).
- pi detection without a version gate.

**Removed**

- The plugin system (app plugins, their settings, tool views and prompts) and the website source.
- The session token totals chip in the composer footer.
- "Add to message" in the Files panel.
- The close button on the Settings page (the settings shortcut toggles it instead).

## License

MIT, see [LICENSE](LICENSE).
