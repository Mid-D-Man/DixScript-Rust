# Vitals: health, extra health, being downed, healing, the audience

## Overview
How much a player in a session can take, and how they come back. Slice **S2** of `gvex_session.md` ("they hurt"): the creatures' blows reach the players. The design is the owner's (2026-11-27 and 2026-11-28):

- **Health** regenerates, slowly, after a quiet spell, and comes back to **full**. It is **never on the HUD**: the screen's red edge and flash show how hurt you are.
- **Extra health** (armour-like) never regenerates and is only restored by something like a medkit (the items come in slice S3b; until then nothing gives it, and `start_extra` is 0). **Damage takes the extra health first**, then the health. Its bar is on the HUD **only while there is some**.
- At 0 health a player is **downed**: they crawl, can do nothing else, and bleed out in 30 s. A **teammate** within reach who holds USE for 3 s brings them back with 35% health. A player **killed while downed** (any damage), or who bleeds out, is **out of the match**: the **audience**, watching their team.
- The creatures go for players on their feet first; a downed player is only attacked when nobody is standing.

Every number is in `assets/config/vitals.mdix` and is a first guess to be tuned on the phones. Teams and what a player at 0 health does now depend on the game mode (`modes.md`): in TEAM everyone is on one team (the heal and the audience's view are for the team) and a player at 0 health is downed; in FREE FOR ALL everyone is alone, only a teammate heals (so nobody does), a player at 0 health is out at once and comes back after 5 s with full health and nothing in their hands. `body_radius` and `body_height` are the cylinder another player's shot or blow is judged against.

## Files
`assets/config/vitals.mdix`, `src/net/net_vitals.h` and `.c` (the model, the numbers' defaults, the command a downed player may send), `src/net/net_vitals_load.c` (the loader and `Vitals_Register`), `tools/mdix_bake.mjs` and `src/config/config_baked.c` (the baked table `g_bakedVitals`), and the parts in `net_server.c`, `net_client.c`, `net_play.c`, `net_proto.c`, `gvex_world.c`, `play_ui.c`, `hud.c` and `main.c` described below.

### `net_vitals.h` and `net_vitals.c`
**What it does:** `NetVitals` (hp, extra, sinceHit, bleed, heal, status: `NETV_ALIVE`, `NETV_DOWNED`, `NETV_AUDIENCE`), one per player on the server, and the rules:

- `NetVitals_Damage`: the extra health first, then the health; at 0 a standing player is downed and the bleed-out clock starts; any damage to a downed player ends them (audience); nothing for an audience player, for no damage or a negative one.
- `NetVitals_GiveExtra`: only for a standing player, up to `max_extra`.
- `NetVitals_Tick(dt, beingHealed)`: a standing player's health comes back to full after `regen_delay` without a hit, at `regen_rate`. A downed player's bleed time runs down; while `beingHealed` their heal progress grows, and when it reaches `revive_secs` they stand again with `revive_health` of the health; when nobody heals them the progress falls at twice the rate. A bleed-out that ends before a revive wins.
- `NetVitals_Hp255`, `Extra255`, `Bleed255`, `Heal255`: the bytes of the wire (0 to the maximum is 0 to 255).
- `NetVitals_Allow(cmd, status)` (static inline in the header, so the client needs no extra link): **what a player of that status may send.** Standing: the command as it is. Downed: the stick held to `NET_DOWNED_STICK` (31 of 127, a quarter) and **no buttons** (no sprint, jump, slide, dive, fire, use). Audience: no movement and no buttons. The look is kept. Idempotent. **Both ends apply it**: the server before it steps the player (so a hacked client cannot crawl faster), the client before it predicts and sends (so an honest client crawls in step with the server and is not pulled back).
- `VitalsConfig` (the numbers), `VitalsConfig_Defaults`, `_Get`, `_Set`. The defaults are the numbers of the file, so a program or test that has not loaded it plays the same game; `tests/vitals_headless.c` checks that they match the baked file.

**Decisions:** the crawl's stick limit is a code constant, not in the `.mdix`, because it is part of the movement both ends must agree on (like the tick rate). The wire carries bytes, not floats: the screens only draw bars and a tint.

### `net_vitals_load.c`
**What it does:** `VitalsConfig_LoadFrom` (every number is read with a range, and a bad or missing one is refused with its name: `vitals.regen_rate`, and `start_extra` above `max_extra`) and `Vitals_Register`, which registers the file with the config layer like `Swarm_Register`. Call it before `GameConfig_LoadBaked` / `GameConfig_Init`: `main.c` and `server_main.c` do. It is apart from `net_vitals.c` so the server and client code, which only read the numbers, do not link the config layer.

### `assets/config/vitals.mdix`
`max_health` 100, `max_extra` 50, `start_extra` 0, `regen_delay` 6 s, `regen_rate` 12 a second, `bleed_secs` 30, `revive_secs` 3, `revive_health` 0.35, `revive_range` 2 m.

## The wire (protocol 6)
`NetOwnerState` has five more bytes: `hp`, `extra`, `status`, `bleed`, `heal`. `NetRemote.flags` has `NET_REM_DOWNED` (8) and `NET_REM_AUDIENCE` (16). The decoder refuses a status above 2, any flag bit that is not one of the five, and a player who is both downed and in the audience. A full snapshot with 3 players is 25 bytes bigger than before, far under the datagram limit.

## The server (`net_server.c`)
Order within a tick: each player's command is taken, **allowed** for their status (`NetVitals_Allow`) and its buttons kept for the heal; the player is stepped and their hands run; then `TickVitals` (regeneration, bleeding, healing: a downed player is being healed while another **standing** player within `revive_range` and a step's height holds USE); then the creatures step with the players as targets (the audience is not a target, a downed player is one with `downed` set) and the blows they landed are applied (`GvexWorld_Hits`): `NetVitals_Damage` and, for a standing player, the shove (`player.knock`, as in single play); then the snapshot, with each player's own vitals in the owner state and the downed or audience flag on each remote. The audience players stay in the server's list (they are still connected and still told everything) but do nothing.

## The creatures' blows (`gvex_world.c`)
A creature in its attack winds up for `GVEX_ATTACK_WINDUP` (0.45 s) and, if its target is still within reach plus 15% when the windup ends, lands a blow of `GVEX_ATTACK_DAMAGE` (15); then it waits `GVEX_ATTACK_COOLDOWN` (1 s). The windup is off if it stops attacking or turns to another target. The blows are on a list (`GvexWorld_Hits`, up to one each per step) that the server reads; the world knows nothing of health. Targets carry a `downed` flag: a downed player is only picked when nobody standing is present. **The numbers are placeholders**, as the grade speeds are, and will move to `monsters.mdix` (slice S5).

## The client
`NetClient.vit` holds what the server last said about the player (newest snapshot wins). `NetClient_RemoteFlags`, `NetClient_NearestDowned` (the prompt to heal), `NetClient_CanSpectate` and `NetClient_NextSpectatable` (the audience: standing players before downed ones, never oneself or the audience). `NetPlay_Camera` lowers the eye by 0.9 m when downed; `NetPlay_SpectateCamera` puts the audience at a teammate's eyes (their yaw, level), `NetPlay_SpectateNext` switches. `main.c`: a tap of fire in the audience watches the next player; the hands are drawn only for a standing player. `play_ui.c`: the red edge and flash (`ScreenFx_DrawHealthEffects`, from the health and any loss of health or extra health), the "YOU ARE DOWN" overlay with the bleed-out bar and, while healed, the progress, the audience banner, "HOLD USE TO HEAL P#" when a downed teammate is within reach, other players' figures (downed ones lie on the floor, paler; the audience is not drawn), and `HudExtra_Draw` (the extra health bar, only while there is some; `hud_layout.c`: 200 x 9 above the stamina bar). The regular health has no bar anywhere on the HUD (the `HUD_VITALS_ALWAYS_ON` switch that used to bring one back is gone).

## Tests
`tests/vitals_headless.c` (49 checks): the model (the extra health first, regeneration and its delay, downed, bleeding out, healing and its decay, the audience, the bytes, the command a downed player may send, the numbers of the file and the loader's refusals). `tests/gvex_test.c`: the creatures' blows (the windup, the next blow a second and a half later, the target index, a step back, a creature killed in its windup, far away, the downed as second choice). `tests/net_gvex_test.c` (106 checks): on a real loopback link with latency and jitter, the vitals reach the right screen, regeneration, a ghoul's blow coming out of the extra health first and shoving the player, being downed (the player's own screen, the other's, the crawl, a hacked client held to it), healing by a teammate (in range, out of range, the progress on the screen, the revive), bleeding out into the audience (they do not move, they can watch the other and the other cannot watch them), a blow finishing a downed player when nobody stands, a downed player left alone while someone stands, and who the audience can watch (crafted snapshots: the order, the downed last, nobody). `tests/net_headless.c`: the new bytes and flags round-trip; a status of 3, unknown flag bits and downed together with audience are refused. `tests/input_headless.c`: the extra bar's place.
**Mutation pass:** 37 deliberate breakages of the new code (the blow not applied, no shove, the command not allowed on either end, the buttons not kept, the heal range, the healer needing to hold use, the audience still targeted, the downed flag, the remote flags, the owner's bytes, the vitals never ticking, the vitals not started full, the client's vitals, the spectate rules, the creatures' windup, cooldown, target index and hit list, the protocol checks, and eight of the model) were each caught after the tests below were added; **two survive and both are equivalent or out of reach**: (1) the healer having to be standing: a downed healer's buttons are already taken out of their command, so the check is a second guard; (2) the reach check at the end of a windup: the slack is 0.36 m between its 2.07 m and the 2.43 m at which the attack ends, and a creature closes that in a few ticks, so no test can hold a target in it.

## Not built (next small slices)
- **Medkits and anything else that gives extra health:** slice S3b (items as replicated pickups); `NetVitals_GiveExtra` is ready.
- **Teams:** done in `modes.md` (a teammate heals, nobody hurts their own team); the audience still watches whoever is alive.
- **Other players' blows and the creatures' real numbers** (monsters.mdix, S5); a sound for being hit; the downed figure is a placeholder shape.
- **The audience watching with their teammate's pitch** (it looks level); a chosen target stays until it goes out.
- **The health row of the single-player stats popup** is unchanged (a debug popup).

## Fixes and Problems
- The touch USE button did not exist in a session, so the heal could only be done from a keyboard (E). From round 12 it exists while a downed teammate is within reach (and while a weapon is: `docs/items.md`).
- The first ghoul attack test asserted that a player who steps back to 2.7 m is never hit; the creature simply follows and hits later. The test now says what is true: the swing that was under way is off.
- The fists tests had to keep their player in place (`Keep` in `net_gvex_test.c`): a creature that hurts shoves the player out of reach of their own punches.
