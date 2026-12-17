# Inframe

A desktop viewer for your whole Warframe inventory, written in Rust with egui. It reads the session of the running game, downloads the inventory from Warframe's servers, and prices your tradable items and relics with warframe.market data.

![Inframe showing the Prime sets tab](docs/screenshots/prime-sets.png)

It has nine tabs:

- **Inventory** lists every item with its quantity, price and stack value, and a category sidebar. "Only tradable items" hides the rest. "Only spare mods" leaves out one copy of each mod, taken from the highest ranked stack, and enough copies of each arcane to make one at max rank (21 for a rank 5 arcane, counting ranked copies by the copies that went into them), so what remains is what you can sell without losing anything. The detail panel shows the price, the three cheapest sellers online now, and a link to warframe.market.
- **Relics** lists your relics grouped across refinements, with the value of one run and what an intact copy sells for on warframe.market. "Sets" is the expected platinum per run from parts your prime sets are missing: the sum of drop chance times part price, for the best refinement you own. Sort by it to see which relics to crack to finish your sets. "Drops parts my sets need" hides the relics that can't help. For the selected relic it shows a card per refinement with how many you own, the run value and the value toward your sets. Click a card to see its drop chances. Below the cards it splits the set value into parts for incomplete sets and parts for one more copy of a set you have completed. Then it lists each drop with its rarity, chance, price, how many you own, and which of your sets need it.
- **Prime sets** lists every prime set you hold at least one part of, complete or not. For the selected set it shows a picture of the item, the set price, what the missing parts cost, and each part with how many you own out of how many the set needs, its price and the relics that drop it. Below the parts it shows the 5 best sell orders and the 5 best buy orders from players online on warframe.market, for the set or for one of its parts. Click a part row, or its button above the orders, to switch to that part. Click the row again, or "Set", to go back to the set. Under the orders, a form posts a sell or buy order for the same item, or updates or removes the one you have. A sell price starts 1p under the cheapest seller in game, and a buy price 1p over the highest bid in game. "Copy WTS message" copies your complete sets with prices as a trade chat message, such as `WTS [Chroma Prime] 120p [Valkyr Prime] 85p`, warframes first, then everything else, each group from the highest price down. Each price is the set price times the multiplier next to the button, rounded to the nearest 5p. The menu after the multiplier switches the first word between "WTS" and "Vendo". Warframe cuts chat messages at 180 characters, so the message holds only the sets that fit.
- **World** shows what is live in the game right now, from the same world state feed the game client reads. It works without the game. The main list holds the open void fissures, split into normal, Steel Path and Railjack void storms, with the relic tier, mission, node, faction, enemy levels and time left. Steel Path levels include its 100 extra levels. The tier buttons filter by Lith, Meso, Neo, Axi, Requiem or Omnia. With an inventory loaded, hovering a tier shows how many relics you own for it, and "Only tiers I have relics for" hides the rest. The side panel shows day and night on the Plains of Eidolon, Cambion Drift and Orb Vallis, the sortie and the archon hunt with their missions, Baro Ki'Teer's relay and his items with ducat and credit prices, and the running invasions with each side's progress and reward. The tab downloads the world state when you open it and every two minutes while it stays open. Node, mission and faction names come from the public export; a node newer than the export shows its game id, such as `TauNode155`.
- **Market** gives an overview of warframe.market over the last 14 days, for every tradable item, owned or not. It works without the game. Five cards list what stands out:
  - "Sets against parts" compares each prime set with the sum of its parts, and says which side to buy.
  - "Rising" and "Falling" compare the average sale price of the last 3 days with the same 3 days a week earlier. Items under 5p are left out.
  - "Your items on the move" ranks your tradable items by how much the value of your stack changed in that week.
  - "Sales surges" lists items that sold at least 10 copies yesterday and at least twice their daily average, which catches new prime releases.

  The search box, the category menu and the minimum sales per day filter every card. Click a row to see its price and sales for each of the 14 days, with a readout on hover, the parts of a set, and the live orders from players online. Above the live orders it says whether the highest bid tops the lowest listing right now.
- **Groups** follows lists of items you name yourself. It works without the game. Type a name and press "Add" to make a group, then search for any tradable item to add it. For each item the table shows its last sale price, the change in average price against a week before, its sales per day, and the cheapest seller and highest buyer online now. Click an item to see its price and sales for the last 14 days and its live orders. Groups are saved in `~/.local/share/inframe/groups.json`. Below your groups, "Traders" lists Baro Ki'Teer and the syndicate and vendor shops by planet. Each shop lists what it sells that trades on warframe.market, with its cost, its price, and the platinum you get per unit of standing, ducats or other cost. For an item with ranks it shows the unranked and max rank prices, and the platinum per unit comes from the max rank price.
- **Listings** signs you into warframe.market and manages your orders there. It works without the game. "Sell prime sets" lists your complete prime sets with the cheapest sell order from a player in game now, your price, the quantity and your current order. Each price starts 1p under that cheapest seller, leaving out your own orders. A set that nobody in game sells has no price until you type one. Tick the sets to sell and press "Post", which posts a new order for each set you don't list yet and updates the price and quantity of each set you do. "Your orders" lists every order on your account. Edit a price or quantity and press "Save", toggle "Shown" to hide or show an order, or press ✕ to remove it. Tick several orders to reprice them all to 1p under the cheapest seller in game, to hide or show them, or to remove them. Remove asks for a second click. The Inventory detail panel has a sell form too, and the Prime sets detail panel a sell and buy form. Each posts, updates or removes your order for the selected item.
- **Weapons** lists every weapon in the game with its base damage per shot, fire rate (attack speed for melee), critical chance and multiplier, status chance, multishot, magazine, reload, mastery rank, max rank and Incarnon form. It works without the game. "DPS" estimates damage per second before mods. It starts from the burst DPS: damage per shot times multishot times fire rate, times the average crit bonus of 1 + crit chance × (crit multiplier − 1). Then it spreads that over a full cycle of emptying the magazine and reloading: burst DPS × t / (t + reload time), where t = magazine ÷ fire rate. Weapons with no magazine, like melee, keep the burst number. The details panel shows the burst DPS too. It leaves out status effects and damage that the export doesn't count, such as explosions. A weapon with no fire rate has no DPS. "Max rank" is 40 for Kuva, Tenet, Coda and the other weapons that level past 30. "Incarnon" says "Built in" for weapons like Laetum and Felarx, and "Genesis" for weapons an Incarnon Genesis fits: the base weapon and its Prime, Prisma, Wraith, Vandal, MK1 and other variants, but not akimbo versions. Click a row to see a picture of the weapon, the damage split by type and the rest of the stats. The numbers come from the same public export as the item names, so "Update item names" refreshes them too.
- **Stats** shows your platinum, credits, endo, aya, mastery rank and trades left today, plus totals for tradable items, relics and prime sets.

When you crack a relic in a mission, a banner opens at the top of the Inframe window, over any tab. It shows each choice on the reward screen with its price, its ducat value, how many you own and which of your incomplete sets miss it, and marks the most valuable one. It closes with the reward screen, or with "Dismiss".

## Screenshots

These show a sample inventory at 1440×900.

| | |
|---|---|
| ![Prime sets tab](docs/screenshots/prime-sets.png) | ![Relics tab](docs/screenshots/relics.png) |
| Prime sets | Relics |
| ![Market tab](docs/screenshots/market.png) | ![Inventory tab with item details](docs/screenshots/inventory.png) |
| Market | Inventory |
| ![Weapons tab with weapon details](docs/screenshots/weapons.png) | ![World tab](docs/screenshots/world.png) |
| Weapons | World |
| ![Groups tab](docs/screenshots/groups.png) | ![Stats tab](docs/screenshots/stats.png) |
| Groups | Stats |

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

## Selling on warframe.market

warframe.market has no sign-in for third-party apps. Inframe signs in the way other trading tools do: it sends your email and password to `POST https://api.warframe.market/v1/auth/signin` and keeps the session token the site sends back. It never saves your password. It saves the token in `~/.local/share/inframe/wfm_token`, readable by you only, and signs in with it on the next start. "Sign out" deletes it. If the email sign-in stops working, sign in on the website and paste the value of its `JWT` cookie under "Sign in with a token instead".

Orders go through the v2 API: `GET /v2/orders/my`, `POST /v2/order`, `PATCH /v2/order/<id>` and `DELETE /v2/order/<id>`. The cheapest in-game seller comes from `GET /v2/orders/item/<slug>`, which lists every order of an item with its seller's status. Inframe takes the cheapest sell order from a player whose status is "in game", with the same rank and refinement, and leaves out your own. The API allows 3 requests per second, so every request to it waits 350 ms after the one before, and a bulk action of 20 sets takes about 7 seconds, or 14 when it also looks up prices. "Cancel" stops it after the request in flight. New orders are visible. Mods and arcanes are posted at the rank you own, and relics at their refinement. Ayatan sculptures need their installed stars, so post those on the website.

## Prime sets

Inframe reads the sets from the recipes in the public export. A set is the main blueprint of a prime item plus the parts that blueprint takes. A part is anything with a ducat value, a component whose blueprint has one, or another prime item: Akbronco Prime takes two Bronco Primes. Warframe and companion parts count whether you hold the blueprint or the built component. A set is complete when you own every part it needs, the main blueprint included. Prime blueprints are listed under "Prime parts" in the inventory.
