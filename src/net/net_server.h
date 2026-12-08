// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/net.md, section "net_server.h and net_server.c"
// ============================================================================
#ifndef NET_SERVER_H
#define NET_SERVER_H

#include "net_history.h"
#include "net_move_sim.h"
#include "net_proto.h"
#include "net_transport.h"
#include "../dungeon/dungeon_types.h"
#include "../weapons/weapons.h"
#include "net_vitals.h"
#include "net_modes.h"
#include "net_cheat.h"
#include "../weapons/pickups.h"
#include "net_shoot.h"

// The authoritative side: it owns the floor and every player, runs them at NET_TICK_RATE from the commands the clients send (never from
// positions the clients claim), and tells each client the result in a snapshot every tick. The caller drives time: NetServer_Poll as
// often as it likes (it only reads what has arrived), NetServer_Tick once every NET_TICK_SECS.
#define NET_INPUT_RING   32      // commands waiting for their tick, per client
#define NET_MAX_LEAD     20      // a command more than this many ticks ahead of the server is refused (a clock far ahead, or a flood)
#define NET_MAX_REPEAT   5       // a command that did not arrive is replaced by the last one for this many ticks, then by doing nothing
#define NET_TIMEOUT_MS   5000    // a client not heard from for this long is dropped
#define NET_HELLO_TIMEOUT_MS 3000  // a connection that has not said Hello by then is dropped (it would hold a place for nothing)
#define NET_MAX_PACKETS_PER_POLL 64   // per client: the rest wait for the next poll, so a flood cannot hold the server up

typedef struct {
    bool        used, welcomed, started;
    NetTransport tp;
    uint8_t     id;
    char        character[NET_CHARACTER_LEN];
    double      lastHeardMs, connectedMs;
    PlayerController player;
    NetVitals   vit;                 // health, extra health, standing or downed or in the audience (net_vitals.h, docs/vitals.md); the server's alone: the clients are told it in every snapshot
    uint8_t     team;                // the team the player was dealt to when they joined (net_modes.h): 0 to NET_TEAMS_MAX - 1; in a mode where everyone is alone, their slot
    float       outT;                // seconds the player has been out (the audience) in a mode where a player comes back (net_modes.h respawnSecs)
    unsigned    pvpHits, pvpKills;   // blows and shots of this player that hurt another player, and the ones that put one out (for the tests and for tuning)
    uint8_t     cheat;               // the cheats that are on for this player (NET_CHEAT_*): only ever set when the server allows cheats (docs/cheats.md)
    uint16_t    buttons;             // the buttons of the command this tick, after what a downed player may send was taken out of it (NetVitals_Allow): the heal looks at USEHELD
    Arsenal     arsenal;             // what the player holds and how its attacks are timed (weapons.h): hands only for now; the fire button works it (RunHands, net_server.c)
    int         bag[AMMO_TYPE_COUNT];  // the rounds the player carries for each kind of gun (the reserve a reload draws on): filled by walking over ammo boxes (docs/net_shots.md, S3c)
    float       gunNoiseT, gunNoiseM;  // the last shot is still heard by creatures for this many seconds, this many metres away
    uint8_t     hitSeq, killSeq;       // counters that wrap: attacks of this player (a blow or a shot) that hurt a creature, and that killed one (the owner state's hits and kills: the hit marker)
    unsigned    shotsFired, shotsHit;  // guns' pulls of the trigger that fired, and bodies hit by them (for the tests and for tuning)
    NetCmd      ring[NET_INPUT_RING];
    uint32_t    ringTick[NET_INPUT_RING];
    bool        ringHave[NET_INPUT_RING];
    uint32_t    startTick;           // the tick of the first command; the player is not run before it
    NetCmd      lastCmd;
    int         repeats;
    int8_t      margin;              // newest command's tick minus the tick about to be run: how early it came
    // What happened, for the tests and for tuning.
    unsigned    cmdsAccepted, cmdsLate, cmdsTooFar, cmdsDuplicate, ticksFed, ticksRepeated, ticksNeutral, badPackets;
} NetServerClient;

typedef struct {
    FloorMap    map;
    int         floorNumber;
    uint32_t    floorSeed;
    uint32_t    tick;                // ticks run so far
    double      nowMs;
    NetServerClient c[NET_MAX_PLAYERS];
    unsigned    snapshotsSent;
    NetFxShot   fx[NET_FX_MAX_SHOTS];  // the shots fired this tick, for the other players' screens (NET_MSG_FX)
    int         fxN;
    unsigned    fxSent;            // datagrams of them sent (for the tests)
    NetHistory  hist;                // where everyone was at each of the last ticks (net_history.h)
    uint8_t     mode;                // the game mode (an index into net_modes.h's table; 0 until NetServer_SetMode): who is on whose team, whether a player is downed or out at once, whether they come back
    bool        cheats;              // this server does the cheat panel's cheats (set by whoever opens it: a game made for testing, or the server program's --cheats); off ignores every request
    unsigned    cheatsRefused;       // requests that came while cheats were off
    PickupPool  items;               // the weapons lying on the floor (docs/items.md): the server's alone; each snapshot lists the nearest few to its player
    NetMonHistory mhist;             // and where each creature was, for the same reason: a punch is judged where the puncher saw the creature
    struct GvexWorld *gvex;          // the creatures of the game (src/gvex/gvex_world.h, docs/gvex_session.md): NULL in a build without TOWER_GVEX
} NetServer;

void NetServer_Init(NetServer *s, uint32_t floorSeed, int floorNumber);                 // makes the floor from the seed, the way every client will (and, with TOWER_GVEX, the creatures)
void NetServer_Free(NetServer *s);                                                       // frees what Init made that is not in the struct (the creatures' world); safe twice
int  NetServer_AddClient(NetServer *s, NetTransport tp, double nowMs);                  // the slot, or -1 when full (the newcomer is told)
void NetServer_Drop(NetServer *s, int slot, uint8_t reason);                            // tells the client, frees the slot
void NetServer_Poll(NetServer *s, double nowMs);                                         // reads what has arrived; drops clients that went quiet
void NetServer_Tick(NetServer *s, double nowMs);                                         // runs one tick for everyone and sends the snapshots
int  NetServer_PlayerCount(const NetServer *s);
// Chooses the game mode (docs/modes.md): an index into the modes of net_modes.h (one out of range is mode 0). Call it before anyone joins: the teams are dealt
// when a player's Hello is answered, and the mode is in their Welcome.
void NetServer_SetMode(NetServer *s, int mode);
// Whether player `a` can hurt player `b` now: both in the game, `b` not already out (the audience), and not on the same team. Players hurt each other, never their own team.
bool NetServer_CanHurt(const NetServer *s, int a, int b);
// Where player `id` was when a shooter whose command is for the tick being run saw the world `viewLag` ticks before (clamped to NET_REWIND_MAX):
// the pose a shot is judged against. False if the player was not there. Call it while running that tick's commands (the server's `tick`).
// Does one cheat of the panel for the player in slot `slot` (docs/cheats.md). False when the server does not allow cheats, the player is not in the game, or the cheat
// had nothing to do (a revive of a standing player, a go-to with no creature). The switches (CHEAT_GOD to CHEAT_FAST) toggle.
bool NetServer_Cheat(NetServer *s, int slot, CheatOp op);
bool NetServer_RewoundPose(const NetServer *s, uint8_t viewLag, int id, Vector3 *pos, float *yaw);
// The creatures a melee attack of `def` hits: a swing from `eye`, facing `yaw`, by a player whose screen showed the creatures `viewLag` ticks before the
// tick being run (clamped to NET_REWIND_MAX). Each creature is taken where that screen had it (the shared rule of enemy_plan.h, EnemyMelee_Reaches: the
// same as the single-player game's); one with no frame kept for that tick (a lag of 0, or older than the ring) is taken where it is now. Writes up to
// `max` ids and returns how many. 0 in a build without TOWER_GVEX. It judges and changes nothing.
int NetServer_MeleeTargets(const NetServer *s, uint8_t viewLag, Vector3 eye, float yaw, const WeaponDef *def, uint16_t *ids, int max);
// The creatures as bodies for a gun's shot (net_shoot.h): each where the shooting player's screen had it, `viewLag` ticks before the tick being run (clamped
// to NET_REWIND_MAX; a creature with no frame kept for that tick is where it is now), with the size it is drawn and hit with. Writes up to `max` and returns how
// many. 0 in a build without TOWER_GVEX. It judges and changes nothing.
int NetServer_ShotTargets(const NetServer *s, uint8_t viewLag, NetShootTarget *out, int max);
// The other players a shot of player `shooter` can reach, as bodies (ids NET_PVP_ID_BASE + their slot, in net_server.c), each where the shooter's screen had them (rewound by
// `viewLag`; where they are now when that tick is not kept): a cylinder of vitals.mdix's body_radius and body_height standing on the floor. Teammates and players who are out are not in
// it. `out` has room for NET_MAX_PLAYERS. Returns how many.
int NetServer_PlayerTargets(const NetServer *s, int shooter, uint8_t viewLag, NetShootTarget *out);
// The slots of the other players a blow of `def` from `eye` along `yaw` by player `attacker` reaches, each where the attacker's screen had them (same rules as above).
int NetServer_MeleePlayers(const NetServer *s, int attacker, uint8_t viewLag, Vector3 eye, float yaw, const WeaponDef *def, uint8_t *slots, int max);
// What a player's hands are doing, as the others' screens are told (NetRemote.act): 0 at rest, else which fist and how far along a punch or swing is, or a gun's kick.
uint8_t NetServer_Act(const Arsenal *a);
// How far a player can be heard by the creatures now: their steps and breathing, or for a moment after a shot, the shot (the gun's noise_metres / noise_secs).
float NetServer_Noise(const NetServerClient *cl);

#endif
