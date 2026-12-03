# The cheat panel (for testing)

## Overview
A list of predefined cheats you can tap in a session, so a tester can get to the thing under test without playing up to it: **god mode, infinite stamina, double speed, infinite ammo**, a full heal, extra health, getting downed and revived, any weapon, killing every ghoul, going to the nearest ghoul, and putting the floor's weapons back. A small **CHEAT** button sits under the session's header (top left); it opens a panel where the stats popup is in single play, with one button per cheat. The four **switches** (god, infinite ammo, infinite stamina, double speed) stay on until tapped again and show ON or OFF; the rest happen once.

**It is the server that decides.** A cheat is a request (`NET_MSG_CHEAT`, reliable) and the server does it only if it **allows cheats**; otherwise it counts the request and ignores it. The Welcome tells every client whether cheats are allowed, and the panel and its button are not shown when they are not. A game hosted from a phone allows them while the build has `TOWER_CHEATS` 1 (platform.h; it is 1 now, because the owner is testing; a release build passes `-DTOWER_CHEATS=0`); the dedicated server allows them only with `--cheats`. They are per player: god mode on one phone is not on for the other.

**Sessions only for now.** Single play has no panel yet.

## The cheats (`net_cheat.h`)
| Cheat | What it does |
|---|---|
| GOD MODE (switch) | the creatures' blows do nothing to the player |
| INFINITE AMMO (switch) | the flag is kept and sent; guns do not fire in a session until slice S3c (shooting), which will read it |
| INFINITE STAMINA (switch) | the stamina is kept full and the player rested, before and after every step, on both ends |
| DOUBLE SPEED (switch) | the walking and sprinting speed times 2 (`PlayerController.speedMul`, applied in `PlayerStep`) |
| FULL HEAL | health and extra health to the top (refused for a downed player: use REVIVE) |
| +25 EXTRA HEALTH | up to the cap; refused when full |
| GET DOWNED | the health goes to 0 (the extra health goes first, so it is a big blow), to try the downed state, healing and the audience |
| REVIVE ME | up again from downed or from the audience, with a revive's health |
| GIVE PIPE / PISTOL / SHOTGUN / RIFLE | into the hand without a floor item (`NetGear_Grant`): a free slot, else it replaces the one in hand (two at most; nothing is dropped); a gun comes loaded; one already held is made fresh |
| KILL ALL GHOULS | every creature on the floor dies (false when there are none) |
| GO TO A GHOUL | the player is put 2.2 m from the nearest ghoul, on a side with clear floor and sight, wherever they were |
| RESTOCK WEAPONS | the floor's weapons are put back as they were laid |

## How it works
- **Protocol 8:** `NET_MSG_CHEAT` (`NetCheat`: the op, an unused argument), `NetWelcome.cheats` (0 or 1), and `NetOwnerState.cheat` (the switches that are on, so the screen shows them and predicts under them). The decoder refuses an op outside 1 to 15, a cheats byte above 1 and cheat flags outside the four.
- **Server (`net_server.c`):** `NetServer.cheats` (set by `NetHostConfig.cheats`), `NetServerClient.cheat`, `NetServer_Cheat(s, slot, op)` and `OnCheat`. The player is stepped with `NetSim_StepWith(…, cheat flags)`; the creatures' blows skip a god-mode player.
- **Movement under cheats (`net_move_sim.c`):** `NetSim_StepWith(p, cmd, map, flags)`, which both ends call with the flags the server last said, so a cheat never makes the screen run ahead of the server (the client predicts and replays under them). With no flags it is `NetSim_Step`, byte for byte (tested).
- **Client:** `NetClient.cheats` and `.cheatFlags`, `NetClient_SendCheat`. `main.c` sends the op the panel returns and keeps fingers off the button and the open panel (`CheatPanel_Blocked`); `play_ui.c` draws the panel over everything.

### `net_cheat.h`
The list (`CheatOp`), `Cheat_IsSwitch`, `Cheat_Flag` and `Cheat_Label`. A compile-time check keeps the list and the wire's count together.

### `cheat_panel.h` and `cheat_panel.c`
The layout and the taps, with no drawing (so tests need no raylib; `cheat_panel_draw.c` draws): the button at (10, 44), the panel where the stats popup is (clear of every touch control, tested), two columns of buttons at least 120 x 24 (switches, health and revive on the left; weapons and the world on the right). `CheatPanel_Tap` takes the button, the X, a cheat's button and any gap of an open panel (a tap on the panel is never a tap on the game behind it), and gives the cheat tapped; with the panel shut only the button takes taps.

## Tests
`tests/cheat_panel_headless.c` (25 checks): the layout (inside the screen, under the header, clear of LEAVE and the bars, every cheat has a button inside the panel that overlaps no other), the taps, what fingers must stay off, the switches' bits. `tests/net_headless.c`: the new message, welcome and owner bytes and their refusals; the movement step (identical with no cheats; double speed covers about twice the distance in 12 ticks; infinite stamina keeps full after six seconds of sprinting; god and infinite ammo do not change movement). `tests/net_gvex_test.c` (161 checks): on a real loopback link, a server that does not allow cheats says so, counts two requests and does nothing; one that does says so; each switch toggles on and off for the player who asked and nobody else, and the screen shows it; double speed covers more distance and the screen keeps up (no hard snap); infinite stamina is full after eight seconds of sprinting on the server and the screen; god mode costs nothing beside a swinging ghoul for five seconds (off, it hurts again); full heal, extra health to the cap, getting downed (and not twice), a heal that does not bring the downed up, revive (also from the audience); each weapon given, the third replacing the one in hand with nothing dropped, a weapon already held made fresh; restock, going to a ghoul, killing them all (none on either screen), and each of those doing nothing when there is nothing to do.
**Mutation pass:** 34 deliberate breakages of the new code (requests honoured when off, the switches, god mode, the step on both ends, the flags and the welcome, each cheat's rule, the protocol checks, the movement step, the panel's taps, blocked rects and layout) were each caught except one: **the client replaying its history without the cheat flags** (`Reconcile`): it only differs when a small correction happens during a cheat that changes movement, which no test here can make happen on purpose.

## Not built
- A single-play panel. A touch or keyboard shortcut to open it (tap CHEAT). More cheats (spawn a ghoul, noclip, set the floor) and infinite ammo's effect (with S3c). The cheat flags are lost when a player leaves (they start again off).
