# Inframe

A desktop viewer for your whole Warframe inventory, written in Rust with egui. It reads the session of the running game, downloads the inventory from Warframe's servers, and prices your tradable items and relics with warframe.market data.

It has seven tabs:

- **Inventory** lists every item with its quantity, price and stack value, and a category sidebar. "Only tradable items" hides the rest. "Only spare mods" leaves out one copy of each mod, taken from the highest ranked stack, and enough copies of each arcane to make one at max rank (21 for a rank 5 arcane, counting ranked copies by the copies that went into them), so what remains is what you can sell without losing anything. The detail panel shows the price, the three cheapest sellers online now, and a link to warframe.market.
- **Relics** lists your relics grouped across refinements, with the value of one run and what an intact copy sells for on warframe.market. "Sets" is the expected platinum per run from parts your prime sets are missing: the sum of drop chance times part price, for the best refinement you own. Sort by it to see which relics to crack to finish your sets. "Drops parts my sets need" hides the relics that can't help. For the selected relic it shows a card per refinement with how many you own, the run value and the value toward your sets. Click a card to see its drop chances. Below the cards it splits the set value into parts for incomplete sets and parts for one more copy of a set you have completed. Then it lists each drop with its rarity, chance, price, how many you own, and which of your sets need it.
- **Prime sets** lists every prime set you hold at least one part of, complete or not. For the selected set it shows a picture of the item, the set price, what the missing parts cost, and each part with how many you own out of how many the set needs, its price and the relics that drop it. Below the parts it shows the 5 best sell orders and the 5 best buy orders for the set from players online on warframe.market. "Copy WTS message" copies your complete sets with prices as a trade chat message, such as `WTS [Chroma Prime] 120p [Valkyr Prime] 85p`, warframes first, then everything else, each group from the highest price down. Each price is the set price times the multiplier next to the button, rounded to the nearest 5p. The menu after the multiplier switches the first word between "WTS" and "Vendo". Warframe cuts chat messages at 180 characters, so the message holds only the sets that fit.
- **World** shows what is live in the game right now, from the same world state feed the game client reads. It works without the game. The main list holds the open void fissures, split into normal, Steel Path and Railjack void storms, with the relic tier, mission, node, faction, enemy levels and time left. Steel Path levels include its 100 extra levels. The tier buttons filter by Lith, Meso, Neo, Axi, Requiem or Omnia. With an inventory loaded, hovering a tier shows how many relics you own for it, and "Only tiers I have relics for" hides the rest. The side panel shows day and night on the Plains of Eidolon, Cambion Drift and Orb Vallis, the sortie and the archon hunt with their missions, Baro Ki'Teer's relay and his items with ducat and credit prices, and the running invasions with each side's progress and reward. The tab downloads the world state when you open it and every two minutes while it stays open. Node, mission and faction names come from the public export; a node newer than the export shows its game id, such as `TauNode155`.
- **Market** gives an overview of warframe.market over the last 14 days, for every tradable item, owned or not. It works without the game. Five cards list what stands out:
  - "Sets against parts" compares each prime set with the sum of its parts, and says which side to buy.
  - "Rising" and "Falling" compare the average sale price of the last 3 days with the same 3 days a week earlier. Items under 5p are left out.
  - "Your items on the move" ranks your tradable items by how much the value of your stack changed in that week.
  - "Sales surges" lists items that sold at least 10 copies yesterday and at least twice their daily average, which catches new prime releases.

  The search box, the category menu and the minimum sales per day filter every card. Click a row to see its price and sales for each of the 14 days, with a readout on hover, the parts of a set, and the live orders from players online. Above the live orders it says whether the highest bid tops the lowest listing right now.
- **Weapons** lists every weapon in the game with its base damage per shot, fire rate (attack speed for melee), critical chance and multiplier, status chance, multishot, magazine, reload, mastery rank, max rank and Incarnon form. It works without the game. "DPS" estimates damage per second before mods. It starts from the burst DPS: damage per shot times multishot times fire rate, times the average crit bonus of 1 + crit chance × (crit multiplier − 1). Then it spreads that over a full cycle of emptying the magazine and reloading: burst DPS × t / (t + reload time), where t = magazine ÷ fire rate. Weapons with no magazine, like melee, keep the burst number. The details panel shows the burst DPS too. It leaves out status effects and damage that the export doesn't count, such as explosions. A weapon with no fire rate has no DPS. "Max rank" is 40 for Kuva, Tenet, Coda and the other weapons that level past 30. "Incarnon" says "Built in" for weapons like Laetum and Felarx, and "Genesis" for weapons an Incarnon Genesis fits: the base weapon and its Prime, Prisma, Wraith, Vandal, MK1 and other variants, but not akimbo versions. Click a row to see a picture of the weapon, the damage split by type and the rest of the stats. The numbers come from the same public export as the item names, so "Update item names" refreshes them too.
- **Stats** shows your platinum, credits, endo, aya, mastery rank and trades left today, plus totals for tradable items, relics and prime sets.

When you crack a relic in a mission, a banner opens at the top of the Inframe window, over any tab. It shows each choice on the reward screen with its price, its ducat value, how many you own and which of your incomplete sets miss it, and marks the most valuable one. It closes with the reward screen, or with "Dismiss".

## How it reads the inventory

Warframe has no public inventory API. The game client itself fetches `GET https://api.warframe.com/api/inventory.php?accountId=<id>&nonce=<nonce>`, which returns the full inventory as JSON (about 1.3 MB). Inframe reuses that request:

1. It finds the game process (`Warframe.x64.exe`, which the kernel truncates to `Warframe.x64.ex` under Proton).
2. It reads the process memory read-only through `/proc/<pid>/mem`, in 32 MB chunks. It looks for the login response, which holds `"id":"<24 hex>"` and `"Nonce":<digits>`. It also accepts the older `accountId=<id>&nonce=<digits>` request strings.
3. It tries each candidate against `api.warframe.com`, then `mobile.warframe.com`, and keeps the first one that returns JSON. It keeps that session until the game process changes, so a refresh skips the scan.
4. It saves the response to `~/.local/share/inframe/inventory.json`. The next start shows that copy, so you can browse without the game running.

Nothing is written to the game's memory and nothing is injected. The scan takes about 3 seconds.

Item names come from [warframe-public-export-plus](https://github.com/calamity-inc/warframe-public-export-plus), cached in `~/.cache/inframe/export/`. After a game update, use "⋯" then "Update item names".

Item pictures come from [browse.wf](https://browse.wf), which serves the game's icons by their path in that export. Inframe downloads a picture the first time a detail panel shows it and keeps it in `~/.cache/inframe/icons/`.

## How it reads the relic reward screen

Inframe follows `EE.log`, which the game writes to its Proton prefix. The log says when the reward screen opens (`Relic rewards initialized`), when the choices arrive (`Got rewards`) and when it closes, but it never names the choices.

The game writes each choice's English name into a reused text buffer of the reward card, which still holds the rest of the card's HTML template: `Braton Prime Barrel\0ont face="Roboto Condensed" ...>NAME</font></p>`. Inframe reads the game memory, again read-only, 2.5, 5 and 8 seconds after `Got rewards`. It finds every relic reward name followed by that template. Cards left over from earlier screens can still be in memory, so it drops the ones that were already there when the screen opened. One scan takes about 3 seconds.

To check the detection, `inframe --probe` saves every relic reward name in memory around each reward screen to `~/.local/share/inframe/probe/`.

## Prices

Prices come from warframe.market, through two sources:

- **Table prices** come from [relics.run](https://relics.run), which publishes warframe.market's statistics for every item once a day as one file. The price of an item is the median of yesterday's completed sales. When nothing sold yesterday, it is the median of the last day with sales in the past 14 days, and the detail panel says how many days ago that was. An item with no sales in 14 days has no price. Listings and bids are never used: the file counts orders from players who are offline, and those make up most of them. Only the live orders in detail panels show listings and bids, and those come from players online now. Mod and arcane prices use the rank you own: unranked, or maxed. Partly ranked copies are priced as unranked. The 14 days are cached with the price history below, and "Refresh from game" checks for a newer day.
- **Price history** for the Market tab comes from the same relics.run files, one per day for the last 14 days. Inframe keeps the sale median and sales of each item, about 0.6 MB per day, in `~/.cache/inframe/market/history/`. The first start downloads the 14 files, about 4 MB each. After that it downloads one a day.
- **Live orders** come from the warframe.market API, for the selected item only: the online sellers in the Inventory detail panel, and the sell and buy orders for the selected prime set. The request goes out after the selection stays on one item for 350 ms, to stay under the API's rate limit. "Refresh from game" drops the orders already fetched, so the selected item's orders load again.

## Relic drop chances

Each relic has 3 common, 2 uncommon and 1 rare reward, read from the public export. A run's chance of each rarity depends on the refinement:

| Refinement  | Common | Uncommon | Rare |
|-------------|--------|----------|------|
| Intact      | 76%    | 22%      | 2%   |
| Exceptional | 70%    | 26%      | 4%   |
| Flawless    | 60%    | 34%      | 6%   |
| Radiant     | 50%    | 40%      | 10%  |

That chance is split evenly between the rewards of the same rarity, so one common reward from an intact relic is 25.3%. The run value of a relic is the sum of chance times price over its rewards. "Value if you open them all" multiplies each refinement's run value by the copies you own.

### Tradability

The "Only tradable items" filter uses these rules:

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

Log in to Warframe fully, then press "Refresh from game". It downloads your inventory and reloads prices.

| Key            | Action                          |
|----------------|---------------------------------|
| F5             | Refresh from game               |
| Ctrl+F         | Focus the search box            |
| Esc            | Clear the search box            |

Search terms match item names, and every word has to match. In the Relics tab, a search also matches the names of the drops, so "mag prime" lists the relics that drop Mag Prime parts. Click a column header to sort, and click it again to reverse the order. Click a row to open its details.

To download the inventory without the window:

```sh
inframe --dump inventory.json
```

## Risk

Digital Extremes does not document `inventory.php` for third parties. Their third-party software policy says such tools are used at your own risk. Inframe only sends the same read request the game sends.

## Prime sets

Inframe reads the sets from the recipes in the public export. A set is the main blueprint of a prime item plus the parts that blueprint takes. A part is anything with a ducat value, a component whose blueprint has one, or another prime item: Akbronco Prime takes two Bronco Primes. Warframe and companion parts count whether you hold the blueprint or the built component. A set is complete when you own every part it needs, the main blueprint included. Prime blueprints are listed under "Prime parts" in the inventory.
