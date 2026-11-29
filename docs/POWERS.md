# Author powers

In the original Endless Forest, the developers ("authors") could change the forest live: weather, night, music,
presents, lightning, ghostly apparitions and more. Every player's game still contains this code. tef-server acts as an
author, so you can trigger the same powers from the server console.

The values below were read out of the game's own graphs (`engine/Management/AuthorPowerManager.cgr` and
`data/Powers/*.cgr`). Rain, snow, clear weather, night and sound have been seen working in game. The rest are
decoded but **not yet tried**. If a value does nothing, or something else than described, please report it.

## Using the console

Type into the server's window while it runs:

```
power list                                   all powers with their values
power <name> [value] [at <slot>] [as <slot>] [text ...]
power status                                 diagnostics (what each client has registered)
power reset                                  restore the default persistent state (day, no weather, ...)
```

- **name**: the power's name or number, e.g. `power rain 1` or `power 6 1`.
- **value**: a number that picks the variant. Many powers use the whole part for the *type* and the fraction for
  the *size or strength*: `power rock 2.5` is a disco ball (2) at half size (.5). With no value, the server
  picks something visible (see the table).
- **at &lt;slot&gt;**: where the power happens, at that player's deer. `who` lists the slots. Without `at`, it happens
  at the first connected player. Powers that are not tied to a place (weather, night, music, ...) ignore it.
- **as &lt;slot&gt;**: act through that player's author row instead of the server's (experimental, see
  [God sphere and twin gods](#god-sphere-and-twin-gods)).
- **text**: only for `news`: `power news text The forest is listening`.

Every connected player sees the power within a second or two.

**Persistent** powers (night, rain, forest, tint, music, twin gods) are also saved. Players who join later get the
same state, and so does everyone after a server restart. `power reset` puts them all back to normal. One-shot
powers (lightning, presents, sounds, ...) only happen for the players who are online at the time.

## The powers

`[place]` = happens at a deer (`at <slot>`). `[saved]` = persistent.

| # | name | value | example |
|---|------|-------|---------|
| 1 | rock `[place]` | *type.size*: 1 rock, 2 disco ball, 3 cage, 4 idol, 5 star, 6-9 drops. **The fraction is the size**: a whole number gives size 0 | `power rock 1.5`, `power rock 2.8 at 2` |
| 2 | ribbon `[place]` | 1 blue, 2 fire, 3 party flags, 4 poppies, 5 fence, 6 stone, 7 rainbow, 8 symbols, 9 dandelions | `power ribbon 7` |
| 3 | night `[saved]` | 0.01 to 0.99 = night intensity. **Only the fraction counts**, so `night 1` shows nothing. -1 = normal day/night | `power night 0.8`, `power night -1` |
| 4 | news | shows the text as a news message | `power news text Hello forest` |
| 5 | burst `[place]` | 1 squirrel, 2 dove, 3 bat, 4 branch, 5 frog, 6-9 other bursts (dragonflies, ladybugs, ...) | `power burst 2` |
| 6 | rain `[saved]` | 0 to 1 = rain (the value is the amount); 1.01 to 2 = snow (the fraction is the strength); 0 = clear; 3 = moon on, -3 = moon off (the moon does not change the weather) | `power rain 1`, `power rain 1.8`, `power rain 0`, `power rain 3` |
| 7 | explosion `[place]` | *flower.strength*, a burst of flowers: 1 daisy, 2 iris, 3 rose, 4 water lily, 5 rose & stem, 6 dandelion puff, 7 water reed, 8 fern, 9 poppy. The fraction is the strength | `power explosion 3.5` |
| 8 | forest `[saved]` | alternative trees, one digit each: ones = tube trees, tens = pine trees, hundreds = poplars. 0 = normal | `power forest 111`, `power forest 0` |
| 9 | growring `[place]` | a ring of plants growing around the place: 1 poppy grass, 2 running grass, 3 dandelions, 4 hyacinths, 5 tall grass | `power growring 3` |
| 10 | soul `[place]` | any number: a soul appears | `power soul` |
| 11 | title | big on-screen title: 1 "Abiogenesis", 2 credits, 3 "Wereldvrede", 4 festival title | `power title 1` |
| 12 | tint `[saved]` | screen colour: 0 neutral, 2 shaky hologram, 3 night vision, 4 old photo, 5 brown, 6 nuclear, 7 bright, 8 desaturated, 9 psychedelic | `power tint 4`, `power tint 0` |
| 13 | shadow `[place]` | a shadow on the ground. The graph doesn't name its types; try 1-9 | `power shadow 1` |
| 14 | present `[place]` | any number: a present that opens when a deer comes close | `power present at 1` |
| 15 | lightning `[place]` | 1 blue, 2 stylized, 3-9 other kinds | `power lightning 1` |
| 16 | avatar | does nothing (empty in the shipped game) | |
| 17 | apparition `[place]` | 1 girl, 2 idol, 3 small grave, 4 goldfish, 5 rainbow, 6 poppies, 7 bed grave, 8 ruin, 9 big dandelion, 10 fog grid, 11 candles | `power apparition 4` |
| 18 | apparition2 `[place]` | same set as apparition, shifted by 9: 1 fog grid, 2 candles | `power apparition2 2` |
| 19 | sound `[place]` | 1 Tarzan, 2 tiger, 3 wolf, 4 church bell, 5 ship horn, 6 wind | `power sound 4` |
| 20 | music `[saved]` | music track: 2 "Do a Deer", 3 "The Twin Gods", 4 "Happy Flowers", 5 "Silly Mushroom", 6 "Sad Song", 7 "Fear Stuff", 8 "Snow", 9 "Violent Fast", 10 "Violent Slow", 11 "New Fear Stuff", 12 "Twin Gods Banjo", 13 rest music. Probably -1 = stop (not checked) | `power music 4` |
| 21 | twingods `[saved]` | above 0 = the twin gods fly with the server's two author deer at the spawn point; 0 = back to their statues. See below | `power twingods 1` |
| 22 | music2 | same as music | |
| 23 | overlay | full-screen effect: 1 black screen, 2 butterflies, 3 roaring deer | `power overlay 2` |
| 24 | godsphere | 1 dove, 2 bubble, 3-9 spheres, drawn at the server's author deer at the spawn point. See below | `power godsphere 3` |
| 25 | moodloop | background sound loop: 1-7 "Other World" loops. Saved on the server, but the game doesn't replay it to late joiners | `power moodloop 2` |

## God sphere and twin gods

These two are built around the authors themselves. In the original game, the twin gods were the two developers. When
`twingods` is on, two god figures fly along with the last two authors who used a power. The god sphere is drawn 1.5 m
above the first of them, halfway towards the second. When no author has acted yet, the gods stand at their statues
in the forest.

The game only knows where an author is if it has a deer. So for these two powers, tef-server shows **two author deer**
side by side at the spawn point (player slots 61 and 62, which no player gets):
- `power godsphere 3`: the deer appear, and about 5 seconds later (time for every game to load them) the server acts
  once through slot 61 and then fires the sphere through slot 62. The sphere shows up just above the deer. They leave
  again about a minute after the last god sphere.
- `power twingods 1`: the same, and the deer stay until `power twingods 0` (then they leave about 10 seconds later).
  Players who join while it is on see the gods too.
- **The spawn point** is where the most recently joined player first appeared. The game has no fixed spawn: it puts a
  returning player back where they last quit, and only a first-ever start picks a random spot. To fix the place
  instead, set `[author] spawn = [x, y, z]` in `tef.toml`. `power status` shows the current spot.
- The author deer copy the look (and standing/moving state) of a connected player, and show no symbol.
- `as <slot>` still works for these two (no author deer then): the gods follow that player and the server's author.

This is new and **not yet seen in game**.

## Good to know

- **Whole numbers and fractions matter.** Night, snow, rock size and explosion strength read the fraction. Types
  read the whole number (any fraction is ignored).
- **One power at a time.** Each power is held for 4 seconds, then the server's author goes back to idle. Commands
  in quick succession work. The newest one is what late joiners would see if they joined during those seconds.
- **Joining clients replay the saved state** (night, weather, forest, tint, music, twin gods). That is why
  reconnecting always shows the current weather.
- **The server's author uses two player slots** (the last two of `[q3d] slots`, 61 and 62 by default). No player
  gets them. They only show up as deer while the twin gods or a god sphere need them.
- **`power status`** shows which author variables each connected client has registered. Each client registers the
  server's author row as soon as it joins.

## How it works (short)

Each client loops over every player slot and reads that slot's row of the network table `Author Data`.
- **Author Power Request val**: which power (the number in the table above; 0 = not an author, 0.25 = an idle
  author). The game's Call Selected runs child `trunc(value) + 2`.
- **Author Power Data val**: the value. **Author Power Data matrix**: the place. **Author Power Data text**: the
  news text.

When the value or the place changes, every client runs the requested power. The saved state is the text
`Author Power State text[0]` (`,0,0,0,-1,0,...`; field i+1 = power i), which clients read when they join. More
detail is in [PROTOCOL.md](PROTOCOL.md) section 7.
