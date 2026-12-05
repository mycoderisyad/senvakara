# Privacy

Last updated: 2026-12-05. Applies to the Senvakara desktop application as published in this repository.

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

## Summary

Senvakara is a local application. It has no account, no server of its own, no telemetry, no analytics, no crash reporting and no update check. The project does not receive any data from your copy of the app, so there is nothing for us to store, share or sell.

## What stays on your PC

| Data | Where |
|---|---|
| Hosts, devices, workspaces, workflows, run history | SQLite database, `%APPDATA%\dev.senvakara.desktop\senvakara.db` |
| Passwords, key passphrases, private keys, GitHub tokens | Windows Credential Manager, never the database or a log |
| Application log (redacted, rotated at 5 MB) | `%LOCALAPPDATA%\dev.senvakara.desktop\logs\` |

Terminal output and file contents are not written to the application log. The sudo password of a workflow host is kept in memory only. Workflow run history is pruned by the app (a run is kept while it is among the newest 200 of its workflow or younger than 90 days).

To remove everything: uninstall the app, delete the two folders above and remove the Senvakara entries from Windows Credential Manager.

## Connections the app makes

Only these, and only after you ask for them:

- **Hosts and devices you add**: SSH and SFTP to your Linux hosts, VNC through an SSH tunnel, and ADB to your Android devices, directly or through one of your hosts.
- **GitHub** (`github.com`, `api.github.com`): only when you sign in to GitHub or use a GitHub step in a workflow. What GitHub does with that data is covered by the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement). You can revoke the authorization at any time in your GitHub settings.

A workflow step runs on the host you chose. That host may download packages or container images from its own package repositories and from the upstream sources the module names; those requests come from the host, not from your PC.

## Things outside the app

- Downloading a release, opening an issue or browsing this repository happens on GitHub and falls under GitHub's privacy statement.
- Your own tools that Senvakara starts or talks to (`adb`, the SSH server, tmux, x11vnc) follow their own behavior.

## Changes

Changes to this statement are made in this file; its history is the Git history of the repository. If a future version adds any network feature that is on by default, it will be listed here and in the [changelog](docs/CHANGELOG.md) before it ships.

## Contact

Questions about privacy: open an [issue](https://github.com/mycoderisyad/senvakara/issues).
