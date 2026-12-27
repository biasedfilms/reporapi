# reporapi

Manage your GitHub repositories from one terminal.

Browse repositories, compare activity and audit committed snapshots. Preview topic, metadata and README edits before deciding whether to apply them.

## Usage

```sh
reporapi auth login
reporapi auth status
reporapi list
reporapi
```

Sign in with GitHub CLI, or supply an existing token through `GH_TOKEN` or `GITHUB_TOKEN`. Running `reporapi` in an interactive terminal opens the keyboard workspace. Use `reporapi --help` for the full command list.

## Repositories

The default scope is your public, active, non-fork repositories.

```sh
reporapi list --missing-description --sort stars
reporapi list --language Rust --min-stars 5
reporapi summary
reporapi inspect OWNER/REPO
```

## Reviewing changes

```sh
reporapi topics add rust cli --repo OWNER/REPO --save-plan topics.reporapi-plan.json
reporapi plan show topics.reporapi-plan.json
reporapi plan check topics.reporapi-plan.json --online
reporapi apply topics.reporapi-plan.json
reporapi history list
```

Keep the same account and scope when you apply a plan. Inspect the target, old value and proposed value before confirming.

For README edits, preview with `reporapi readme update OWNER/REPO --file README.md --message "Update README" --save-plan readme.reporapi-plan.json` and supply the same file with `reporapi apply readme.reporapi-plan.json --source README.md`. Branch rules and GitHub permissions still apply.

If an apply is interrupted, review the run with `reporapi history show RUN_ID` and check GitHub before taking further action.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `j` / `k` or arrows | Move |
| Enter | Inspect repository |
| Space | Mark repository |
| `b` | Review marks |
| `/` and `f` | Search and filter |
| `t` and `e` | Preview topic or metadata edits |
| `?` | Show keys |
| Esc | Cancel or return |

## Privacy

reporapi contacts GitHub.com and collects no telemetry. Offline browsing uses local public metadata snapshots. Use `reporapi cache clear` to remove them. Plans, history and exports can contain repository metadata. Keep those files private.

Use `reporapi doctor --offline` to check local setup, or `reporapi list --offline --account LOGIN` to browse a previously cached public scope.

## Upgrading from repoctl

Quit repoctl before launching reporapi. If only the legacy `biasedfilms-repoctl` data directory exists, reporapi moves it to `reporapi`, preserving history and configuration. The old cache stays in a sibling `biasedfilms-repoctl-cache-backup` directory. Refresh online to create a new public cache. If both data directories exist, reporapi stops so you can back up and reconcile their histories.

| Platform | Data directory |
| --- | --- |
| macOS | `~/Library/Application Support/reporapi` |
| Linux | `$XDG_CONFIG_HOME/reporapi` or `~/.config/reporapi` |
| Windows | `%LOCALAPPDATA%\reporapi` |

## License

[MIT](LICENSE). Made by Mikael Kalesaran.
