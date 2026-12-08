// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/net.md, section "net_client.h and net_client.c"
// ============================================================================
#ifndef NET_CLIENT_H
#define NET_CLIENT_H

#include "net_move_sim.h"
#include "net_proto.h"
#include "net_transport.h"
#include "../dungeon/dungeon_types.h"

// The player's side. It runs the player at once from the player's own commands (prediction) so that nothing waits for the network, sends
// every command to the server (with the last few, in case a packet is lost), and when the server's answer for a tick arrives it compares
// it with what it had predicted for that tick: the same, nothing to do; different, it puts the server's state back and runs the
// commands since again (reconciliation), and shows the difference fading away instead of jumping. Other players are drawn a little in
// the past, between two snapshots (interpolation). Its clock runs a few ticks ahead of the server's so that a command arrives before the
// server needs it, and the server's reports of how early they arrive keep that lead right (a slightly faster or slower clock).
#define NET_HISTORY        64      // ticks of commands and predicted states kept for reconciling
#define NET_SNAPS          16      // snapshots kept for interpolation
#define NET_RECON_EPS      0.02f   // metres: a difference smaller than this is not worth correcting
#define NET_INTERP_TICKS   3.0f    // other players are shown this many ticks (100 ms) behind the newest snapshot
#define NET_SMOOTH_KEEP    0.85f   // how much of a correction's visible jump is left after each tick

typedef enum { NETC_IDLE = 0, NETC_HELLO, NETC_PLAYING, NETC_CLOSED } NetClientState;
typedef NetCmd (*NetCmdFn)(void *user, uint32_t tick);       // the player's wishes for a tick

typedef struct { uint32_t serverTick; double arrivedMs; int n; NetRemote r[NET_MAX_PLAYERS - 1]; int nm; NetMonster m[NET_MAX_MONSTERS]; int ni; NetItem it[NET_ITEMS_SENT]; } NetClientSnap;

// A creature of the server's world as the screen draws it (NetClient_MonsterViews). health is 0 to 1.
typedef struct { uint16_t id; uint8_t kind, variant, state; Vector3 pos; float yaw; float health; } NetMonsterView;

// What the server last said about the player's own health (NetOwnerState; docs/vitals.md): each 0 to 255, and the status (0 standing, 1 downed, 2 audience).
// Both the screen (the extra health bar, the downed and audience overlays) and the prediction (a downed player crawls: NetVitals_Allow) read it.
typedef struct { uint8_t hp, extra, status, bleed, heal; } NetClientVitals;
// And the weapons the server says the player holds (NetOwnerState: w0, w1, cur, mag, cond, ammo; docs/items.md): the viewmodel and the weapon readout show them.
typedef struct { uint8_t w0, w1, cur, mag, cond, ammo; } NetClientGear;     // ammo: the bag of the kind the gun in hand uses

typedef struct {
    NetTransport    tp;
    NetClientState  state;
    uint8_t         closedReason;
    bool            tpClosed;                  // the transport has been closed (once: a transport may free itself)
    char            character[NET_CHARACTER_LEN];

    uint8_t         id, maxPlayers;
    uint32_t        floorSeed;
    int             floorNumber;
    FloorMap        map;                       // made from the seed, the same as the server's
    PlayerController player;                   // the predicted player: the state after the newest tick run

    double          helloSentMs, rttMs;
    uint32_t        startTick;                 // the first tick this client runs
    uint32_t        tick;                      // the next tick to run
    struct { NetCmd cmd; PlayerController state; uint32_t tick; bool valid; } hist[NET_HISTORY];

    NetClientSnap   snaps[NET_SNAPS];          // newest first
    int             snapCount;
    uint32_t        lastServerTick, lastReconciled;
    double          lastSnapMs;

    double          lastUpdateMs, accum;
    float           rate;                      // 1, or a little above or below to move the lead
    int8_t          marginWin[20];
    int             marginN;

    Vector3         errOffset;                 // the visible jump of a correction, fading away: draw the player at position + errOffset
    Vector3         prevPos;                   // where the player was before the newest tick: drawing between the two ticks blends from here

    unsigned        corrections, hardSnaps, snapshotsSeen, snapshotsOld, ticksRun, starved;
    float           lastError, maxError;

    NetClientVitals vit;                       // the newest the server has said (hp 255, standing, until it says otherwise)
    bool            cheats;                    // the server said it allows the cheat panel's cheats (the Welcome); the panel is shown only then (docs/cheats.md)
    uint8_t         mode, team;                // the game mode (an index into net_modes.h's table) and the team this player was dealt to, as the Welcome said (docs/modes.md)
    uint8_t         hitCount, killCount;       // the owner state's counters of own attacks that hurt a creature and that killed one (NetClient_HitCounts)
    NetFxShot       fxq[16];                   // other players' shots waiting for the screen (NetClient_TakeFx)
    int             fxN;
    uint8_t         cheatFlags;                // the cheats on for this player (NET_CHEAT_*), as the newest snapshot says: the prediction steps under them
    NetClientGear   gear;                      // and the weapons it says the player holds (the hands only, until it says otherwise)
    uint32_t        vitTick;                   // the server tick of it
} NetClient;

void NetClient_Init(NetClient *c, NetTransport tp, const char *character, double nowMs);   // sends Hello
void NetClient_Poll(NetClient *c, double nowMs);                                            // reads what has arrived
// Runs the ticks that are due by nowMs (asking fn for each tick's command), sending an Input for each. Returns how many ran.
int  NetClient_Update(NetClient *c, double nowMs, NetCmdFn fn, void *user);
void NetClient_Leave(NetClient *c);
// Asks the server for one of the cheat panel's cheats (a CheatOp, net_cheat.h; reliable). A server that does not allow cheats ignores it. False if not connected.
bool NetClient_SendCheat(NetClient *c, uint8_t op);                                                         // tells the server and closes
// How the connection stands (NETLINK_NO_SIGNAL is what to show as NO SIGNAL), when the transport watches it (net_driver.h): false for a transport that does not.
bool NetClient_Link(const NetClient *c, NetLinkInfo *out);
// The creatures the server told us about, interpolated like the other players (shown NET_INTERP_TICKS behind the newest snapshot). A creature is shown once two
// snapshots have it (or held where the newest one has it, when only one does); one that is gone from the newest snapshots goes at once. Returns how many were written.
int  NetClient_MonsterViews(const NetClient *c, double nowMs, NetMonsterView *out, int max);

Vector3 NetClient_ViewPos(const NetClient *c);
// The flags (NET_REM_*) of another player in the newest snapshot that has them; 0 for one that is not there. Downed players are drawn lying and can be healed;
// the audience is not drawn at all.
uint8_t NetClient_RemoteFlags(const NetClient *c, uint8_t id);
// The team of another player, as the newest snapshot that has them says; 255 when they are not there. A friend is a player of the client's own team (c->team).
uint8_t NetClient_RemoteTeam(const NetClient *c, uint8_t id);
bool    NetClient_IsFriend(const NetClient *c, uint8_t id);          // there, and on the client's own team
// For a player who is out (the audience) in a mode where they come back: how much of the wait is left, 1 to 0 (the owner state's bleed byte); 0 for anyone else.
float   NetClient_RespawnLeft(const NetClient *c);
// The weapon another player holds (a WeaponId; 0: the hands, or nobody there), from the newest snapshot that has them.
uint8_t NetClient_RemoteWeapon(const NetClient *c, uint8_t id);
// What another player's hands are doing (NetRemote.act; NET_ACT_LEFT, NET_ACT_PHASE): 0 at rest or when nobody is there.
uint8_t NetClient_RemoteAct(const NetClient *c, uint8_t id);
// The downed player nearest to this player, within `range` metres (as the screen shows both), and its id. False if there is none. The prompt to hold USE.
bool    NetClient_NearestDowned(const NetClient *c, double nowMs, float range, uint8_t *id);
// For the audience: the next player after `afterId` (wrapping round, never this player) who can be watched: not in the audience, standing ones before downed ones.
// -1 if there is nobody. Start with afterId = -1.
int     NetClient_NextSpectatable(const NetClient *c, int afterId);
// The items on the floor the newest snapshot lists, as the screen draws them (position in metres), nearest the player first. Returns how many (up to max).
typedef struct { uint8_t id, kind, count; Vector3 pos; } NetClientItem;
int     NetClient_Items(const NetClient *c, NetClientItem *out, int max);
// The nearest listed item within `reach` metres of the player on the floor plane. False if there is none: the USE prompt.
bool    NetClient_ItemInReach(const NetClient *c, float reach, NetClientItem *out);
bool    NetClient_CanSpectate(const NetClient *c, int id);          // there, in a snapshot, and not in the audience (a downed player can be watched)                                              // where to draw the player: predicted, plus the fading jump
// The same, between the last two ticks: alpha is 0 at the older and 1 at the newest (NetClient_Alpha is how far the next tick has got), so
// a screen faster than the 30 ticks a second still sees smooth movement. A correction does not show as a jump here either.
Vector3 NetClient_ViewPosAt(const NetClient *c, float alpha);
float   NetClient_Alpha(const NetClient *c);
// The viewLag a command made now for `tick` carries (net_proto.h): that tick minus the server tick the others are drawn at on this screen right now
// (the estimated server tick minus NET_INTERP_TICKS), rounded, 0 to 255; 0 before the first snapshot. The server rewinds by it to judge a shot.
uint8_t NetClient_ViewLag(const NetClient *c, double nowMs, uint32_t tick);
// The shots the other players fired since the last call (what their screens' tracers are made from): up to `max`, oldest first; the queue holds 16 and drops the oldest
// beyond that. A shot lost with its datagram is simply never drawn.
int NetClient_TakeFx(NetClient *c, NetFxShot *out, int max);
// The player's own attacks that hurt a creature, and those that killed one, as the counters the server keeps (they wrap at 256): the screen shows a hit marker when they change.
void NetClient_HitCounts(const NetClient *c, uint8_t *hits, uint8_t *kills);                                                // 0 to 1: how far the next tick is from the last
// Where another player is drawn, nowMs; false when no snapshot has had them. Between two snapshots, a little in the past; past the newest, held.
bool NetClient_RemoteView(const NetClient *c, uint8_t id, double nowMs, Vector3 *pos, float *yaw);

#endif
