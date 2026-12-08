# Game modes, teams and players hurting each other

Slice S3f. A session has a **game mode**, chosen by the host in the lobby: **TEAM** (the players are on one team, against the creatures, as every session was before) or **FREE FOR ALL** (everyone is alone and players hurt each other). The rule behind both is one line: **a player hurts anyone who is not on their own team.** In one team nobody can hurt anybody; where everybody is alone, everybody can.

## The modes (`assets/config/modes.mdix`)

One row per mode, in the order the lobby's MODE button steps through them (the first is the one a game starts in; a mode's *index* is what goes on the wire). Baked like every other config (`tools/mdix_bake.mjs`, `g_bakedModes`), so the Android build, which runs on the baked copy, has exactly this.

| field | meaning |
|---|---|
| `id`, `name` | the id the server's `--mode` and the code use; the name the lobby and the HUD show |
| `teams` | 0 = every player is alone (free for all); 1 to 4 = the players are dealt to that many teams, each new player to the team with the fewest players (the lowest on a tie) |
| `downed` | 1 = a player at 0 health is DOWNED (crawls, bleeds out, a teammate can revive them: `vitals.md`); 0 = they are out at once |
| `respawn_secs` | 0 = a player who is out stays out (the audience); above 0 they come back after this long |

Shipped: **TEAM** (`teams = 1`, downed, no respawn) and **FREE FOR ALL** (`teams = 0`, out at once, back after 5 s). With `teams = 1` there is no player-against-player at all, so TEAM is exactly the co-op game it was. **For a team game with enemies set `teams = 2` (or 3, 4) in the TEAM row**: two phones are then dealt to different teams, a third joins the smaller team, and a teammate is never hurt but is healed. The file is checked by the baker (fields, types, plain ids, no repeated id) and by the C loader (counts and ranges: 1 to 4 modes, teams 0 to 4, downed 0 or 1, respawn 0 to 120 s), which refuses a bad file and keeps what was loaded.

### `net_modes.h` and `net_modes.c`

`NetMode` (id, name, teams, downed, respawnSecs), `NetModes_Count/Get/Find/Set/Defaults`, `NetMode_Assign` (deals a team: the slot itself where everyone is alone, else the team with the fewest of the *other present* players, the lowest on a tie; `teamOf[]` of absent slots is ignored; a slot asking again is not counted against itself), and `NetMode_CanHurt(teamA, teamB, a, b)` (two different players on different teams). `NetModes_Get` with an index out of range gives mode 0, so a stranger's Welcome cannot run off the table. Until the file is loaded the table is the built-in two, which `tests/modes_headless.c` checks equal the file (as vitals does), so a program or test that has not loaded it plays the same game.

### `net_modes_load.c`

`ModesConfig_LoadFrom` and `Modes_Register()` (an extra config file, like `vitals.mdix` and `items.mdix`; `main.c` and `server_main.c` call it before the config is loaded). Apart from `net_modes.c` so the server and client code link no config layer.

## What the server does (`net_server.c`)

- **Teams.** `NetServer_SetMode(s, mode)` (before anyone joins; a mode out of range is 0); a player is dealt a team (`NetServerClient.team`) when their Hello is answered, and the Welcome says the mode and the team. `NetServer_CanHurt(s, a, b)`: both in the game and running, `b` not already out, and `NetMode_CanHurt`.
- **Other players are bodies.** `NetServer_PlayerTargets` gives a gun's shot the other players it can reach as cylinders (`vitals.mdix` `body_radius` 0.30 and `body_height` 0.80 m, standing on the floor: a little more than the figure the others see), ids `NET_PVP_ID_BASE` (0xFF00) + slot, in the *same list* as the creatures, so `NetShoot_Judge` takes the nearest body before a wall whether it is a creature or a player. A teammate or a player who is out is not in the list: the shot goes through. Every player is rewound by the command's `viewLag` like a creature (`NetServer_RewoundPose`, 20 ticks at most; where they are now when the tick is not kept).
- **Blows.** `NetServer_MeleePlayers` is the fists' and the pipe's version (`EnemyMelee_Reaches` against the same cylinder, the weapon's reach and arc, rewound the same way); `RunHands` hurts each player it reaches as well as each creature.
- **What a hit does** (`HurtPlayer`): the extra health takes it first, then health (`NetVitals_Damage`); a god-mode victim takes nothing (and it is not counted as a hit); at 0 health a player is downed, or out at once where `downed` is 0 (`NetVitals_Kill`; `TickVitals` does the same for a creature's blow); any hit on a downed player puts them out. A victim who was standing is shoved away from the attacker: the weapon's `knockback` over the fists' 0.4 times `PLAYER_KNOCKBACK_SPEED` (so a pistol shoves 3/8 as hard as a blow, a shotgun 1.5 times, never more), a downed player is not shoved. The attacker's hit marker counts a hit and a kill exactly as for creatures (`hitSeq`, `killSeq`); `NetServerClient.pvpHits` / `pvpKills` count them for the tests.
- **Reviving** is for a teammate only (`TickVitals` compares `team`).
- **Respawn.** A player who is out in a mode with `respawn_secs` above 0 comes back after that long (`outT`): at the start of the floor (`NetSim_Spawn` at `map.startX/startZ`), full health, `Arsenal_Init` (fists only), the bag emptied, the same team. Their screen takes the jump as a correction.
- **On the wire** (protocol 12, `net.md`): the Welcome has `mode` and `team`; every other player's record has `team` (20 bytes now); for a player who is out in a mode with a respawn the owner state's `bleed` byte is the share of the wait that is left (0 in a mode with no respawn).

## What the screen does

`NetClient` keeps `mode` and `team` from the Welcome, `NetClient_RemoteTeam`, `NetClient_IsFriend` and `NetClient_RespawnLeft`. `NetClient_NearestDowned` offers the REVIVE prompt for a **teammate** only. The HUD (`play_ui.c`): the other players' tags are **green for a friend and red for a foe**; the mode's name is drawn small at the top; a player who is out in a mode with a respawn sees "YOU WERE KILLED: BACK IN n" and in one without "YOU ARE OUT OF THE MATCH: WATCHING YOUR TEAM". The attacker sees the usual hit marker; the victim sees their own health fall and the flinch.

## The lobby and the server program

HOME has a **MODE** button beside HOST (`LB_MODE`, 112 x 70 at 680, 230; HOST is 208 wide): a tap (or ENTER with it focused) steps to the next mode and round; it asks nothing of the game; it is on wherever HOST can ever be (not in a browser). `main.c` hosts with `NetSession_HostMode(..., g_lobby.mode, ...)` (`NetSession_Host` is the first mode); `NetHostConfig.mode` reaches `NetServer_SetMode`. The server program takes `--mode team|ffa`.

## Tests

`tests/modes_headless.c` (the data, the dealing, the loader), `net_headless.c` (the Welcome's and the remote's bytes), `lobby_headless.c` (MODE), `vitals_headless.c` (the body size), and `net_gvex_test.c` ("Game modes" sections: the Welcome and the teams on both mode kinds; team shots and fists hurt nobody; free for all: a shot's damage, shove, hit marker, kills, the wait on the victim's screen, the respawn; where a shot has to go to hit (inside the body's width, outside it, over the head, below the feet); the other players as bodies where the shooter saw them at lags of 0, 3, 10, 30 and 255 ticks, for shots and for blows; fists (reach, arc, a punch that kills); walls; god mode; a creature's blow in each mode; two teams: downed, an enemy cannot heal, the screen does not offer it, one more hit ends them).

## Known limits and what is not built

- **No match flow.** Nothing ends the game or counts a score: in a mode with no respawn the last player standing just keeps playing against the creatures; in free for all the fight goes on until the players leave. (`pvpHits`/`pvpKills` exist for tests, not for a scoreboard.)
- **Everyone respawns at the same place**, the start of the floor, with nothing: no spawn spreading, no protection for a few seconds, and the items of a player who is out are not dropped.
- **The shooter's other player is not drawn hurt:** no flash or health bar on another player's figure (the remote record has no health; the hit marker and the victim's own screen are the feedback).
- **Shots from a distance** do not drop with gravity or take flight time (as for creatures), and the lean and aim-down-sights offsets are unknown to the server.
- **A hit on a god-mode player** counts for nothing (no marker).
- **PvP needs `TOWER_GVEX`** (the shots are judged there). The creature ids are below 0xFF00 (spawn indices, a few hundred at the most).
- The teams of the TEAM row are one until the file says otherwise (above); there is no team choice or team switch in the lobby yet.
- The lobby's list of games does not say a game's mode; the Welcome does once the player has joined.
