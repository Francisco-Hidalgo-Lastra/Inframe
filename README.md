# Inframe

A desktop viewer for your whole Warframe inventory, written in Rust with egui. It reads the session of the running game, downloads the inventory from Warframe's servers, and shows every item in one searchable, sortable table.

## How it reads the inventory

Warframe has no public inventory API. The game client itself fetches `GET https://api.warframe.com/api/inventory.php?accountId=<id>&nonce=<nonce>`, which returns the full inventory as JSON (about 1.3 MB). Inframe reuses that request:

1. It finds the game process (`Warframe.x64.exe`, which the kernel truncates to `Warframe.x64.ex` under Proton).
2. It reads the process memory read-only through `/proc/<pid>/mem`, in 32 MB chunks. It looks for the login response, which holds `"id":"<24 hex>"` and `"Nonce":<digits>`. It also accepts the older `accountId=<id>&nonce=<digits>` request strings.
3. It tries each candidate against `api.warframe.com`, then `mobile.warframe.com`, and keeps the first one that returns JSON. It keeps that session until the game process changes, so a refresh skips the scan.
4. It saves the response to `~/.local/share/inframe/inventory.json`. The next start shows that copy, so you can browse without the game running.

Nothing is written to the game's memory and nothing is injected. The scan takes about 3 seconds.

Item names come from [warframe-public-export-plus](https://github.com/calamity-inc/warframe-public-export-plus), cached in `~/.cache/inframe/export/`. Press "Update item data" after a game update.

### Tradability

The "Tradable only" filter uses these rules:

- Blueprints, mods and weapons use the `tradable` flag from the export.
- Relics, arcanes, prime parts and Ayatan sculptures are always tradable.
- Riven mods are tradable.
- Gear that has gained affinity is never tradable.

### Permissions

Reading another process's memory needs ptrace permission. Wine marks its processes as readable by the same user, so this works under Proton with the default `kernel.yama.ptrace_scope = 1`. If the scan fails with a permission error, give the binary the capability:

```sh
sudo setcap cap_sys_ptrace=eip target/release/inframe
```

## Use

```sh
cargo run --release
```

Log in to Warframe fully, then press "Refresh from game" (or F5). Ctrl+F focuses the search box. Search terms match item names, and every word has to match. Click a column header to sort.

To download the inventory without the window:

```sh
inframe --dump inventory.json
```

## Risk

Digital Extremes does not document `inventory.php` for third parties. Their third-party software policy says such tools are used at your own risk. Inframe only sends the same read request the game sends.
