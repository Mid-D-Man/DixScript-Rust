// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/net.md, section "net_proto.h and net_proto.c"
// ============================================================================
#ifndef NET_PROTO_H
#define NET_PROTO_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// The game's messages between a client and the server, as bytes. Two channels: unreliable datagrams (Input, Snapshot: a lost one is
// replaced by the next, and the client repeats its last few commands in every Input so that a lost one is rarely missed) and a reliable,
// ordered channel (Hello, Welcome, Disconnect). Every packet starts with 'T' 'B' and a kind byte. Decoding checks everything (lengths,
// counts, finite numbers, known flag bits, leftover bytes) and refuses what is wrong; nothing a stranger sends can run off a buffer.
#define NET_PROTOCOL_VERSION 12            // 12: game modes (docs/modes.md): the Welcome says which mode the game is and which team the player is on, and every other player's record carries their team (20 bytes now), so the screens know who is a friend and who is not; for a player in the audience of a mode with a respawn, the owner state's bleed byte is the share of the respawn time that is left; 11: another player's record carries what their hands are doing (act: a punch, a swing, a shot's kick: their screens draw it); 10: another player's flags carry the weapon they hold (the top three bits), the owner state counts the player's own attacks that hurt a creature and that killed one (hits, kills: the hit marker), and a new datagram, NET_MSG_FX, tells the other players' screens about the shots fired (their tracers); 9: the owner state carries the rounds in the player's bag of the kind the gun in hand uses (ammo): guns shoot in a session and ammo boxes lie on the floor (docs/net_shots.md, S3c); 8: the cheat panel (docs/cheats.md): the Welcome says whether the server allows cheats, the owner state carries the cheat flags, and a client can send a cheat; 7: the owner state says which weapons the player holds (w0, w1, cur, mag, cond), the snapshot lists the items lying on the floor near the player (NetItem), and the DROP button; 6: the owner state carries the player's health, extra health, status (standing, downed, audience) and the two timers, and the remote flags say who is downed or in the audience (docs/vitals.md); 5: snapshots carry the creatures of the server's world (nMonster and the NetMonster list, 19 bytes each); 4: every connection goes through mid-net's driver (net_driver.h), a different wire format that a build of version 3 cannot speak (it shows in the lobby as another version, and is refused with VERSION); 3: every command says how far behind the server the player saw the others (viewLag, for lag compensation); 2: the buttons are 16 bits and the owner's state carries a dive
#define NET_TICK_RATE        30
#define NET_TICK_SECS        (1.0f / 30.0f)
#define NET_MAX_PLAYERS      4
#define NET_MTU              1200          // the most a datagram may hold
#define NET_INPUT_REDUNDANCY 4             // an Input carries this many commands: the newest tick and the three before it
#define NET_CHARACTER_LEN    24            // a character id, as in the roster (characters/characters.h), with its end

enum {                                     // what the player's hands are doing at a tick (16 bits on the wire: the first eight were full)
    NET_BTN_SPRINT = 1, NET_BTN_USEHELD = 2, NET_BTN_JUMP = 4, NET_BTN_FIRE = 8,
    NET_BTN_USE = 16, NET_BTN_SWAP = 32, NET_BTN_LIGHT = 64, NET_BTN_SLIDE = 128,
    NET_BTN_DIVE = 256, NET_BTN_RELOAD = 512, NET_BTN_DROP = 1024
};

// One tick of the player's wishes, already rounded to what the wire carries: both ends run the game from this rounded command, so
// the client's prediction and the server's simulation start from the same numbers.
// viewLag: the command's tick minus the server tick the others were drawn at on the player's screen when it was made (0 to 255; the client sets it,
// NetCmd_Make leaves it 0). The server rewinds the others by it to judge a shot (net_history.h).
typedef struct { int8_t moveX, moveY; uint16_t yaw; int16_t pitch; uint16_t buttons; uint8_t viewLag; } NetCmd;

NetCmd NetCmd_Make(float moveX, float moveY, float yawRad, float pitchRad, uint16_t buttons);
void   NetCmd_Move(const NetCmd *c, float *x, float *y);        // -1 to 1 each, the length held to 1 (a stranger's 127, 127 is not a faster walk)
float  NetCmd_Yaw(const NetCmd *c);                             // radians, 0 up to a full turn
float  NetCmd_Pitch(const NetCmd *c);                           // radians, a little short of straight up and down at most

// What the owner is told about their own player: enough to put the movement back exactly (full floats, not rounded: a rounded
// state could not be run on from).
enum { NET_OWN_GROUNDED = 1, NET_OWN_EXHAUSTED = 2, NET_OWN_SPRINTING = 4, NET_OWN_SLIDING = 8,
       NET_OWN_DIVING = 16, NET_OWN_ROLLING = 32, NET_OWN_LYING = 64, NET_OWN_JUMPED_SPRINTING = 128 };
typedef struct {
    float px, py, pz, velY, moveVx, moveVz, knockX, knockZ;
    float stamina, staminaDelay, slideT, slideSpeed0, slideCooldown, slideDirX, slideDirZ;
    float diveT, diveDirX, diveDirZ, lieStickX, lieStickY;          // the dive, its roll and lying down after it
    uint8_t flags;
    uint8_t hp, extra;                       // 0 to 255 for 0 to the maximum (vitals.mdix): the health that regenerates, the extra health that does not
    uint8_t status;                          // 0 standing, 1 downed, 2 audience (NetVitalStatus, net_vitals.h)
    uint8_t bleed, heal;                     // downed: the bleed-out time left, and the healing a teammate has done, each 0 to 255 for 0 to its full time
    uint8_t w0, w1, cur;                     // the weapons held (WeaponId, 0 for none: the hands are always held) and the one in hand (0: the hands)
    uint8_t mag, cond;                       // the rounds in the magazine of the gun in hand; the condition of the melee weapon in hand, 255 for new (docs/gvex_session.md, S3b)
    uint8_t cheat;                           // the cheats that are on for this player (NET_CHEAT_*); 0 unless the server allows cheats (docs/cheats.md)
    uint8_t ammo;                            // the reserve: rounds in the player's bag of the kind the gun in hand uses (0 to NET_AMMO_MAX; 0 for the hands and the pipe), what a reload draws on (docs/net_shots.md, S3c)
    uint8_t hits, kills;                     // counters that wrap at 256: how many of the player's own attacks (a blow or a shot) hurt a creature, and how many of those killed one. The screen shows a hit marker when they change (docs/net_shots.md)
} NetOwnerState;
enum { NET_CHEAT_GOD = 1, NET_CHEAT_INF_AMMO = 2, NET_CHEAT_INF_STAMINA = 4, NET_CHEAT_FAST = 8, NET_CHEAT_ALL = 15 };
#define NET_AMMO_MAX 99                      // the most rounds of one kind a bag holds (AMMO_MAX; net_server.c checks it against weapons.h)
#define NET_GEAR_MAX_ID 4                    // a weapon id above this is refused (WEAPON_RIFLE; net_server.c checks it against weapons.h)
#define NET_STATUS_MAX 2                     // a status byte above this is refused

// A shot as the others' screens draw it (slice S3c, docs/net_shots.md): where it left the gun and, for each pellet, its direction and speed, quantised (the origin in 64ths of a
// metre, the direction as a turn in 65536ths and an angle up or down in 32767ths of a right angle, the speed as 0..255 from the projectile config's slowest to its fastest).
// Sent to everyone but the shooter, whose own screen shows its own shot at once. No creature or wall is in it: the screens fly the pellets and stop them where they would stop.
#define NET_FX_MAX_PELLETS 8
#define NET_FX_MAX_SHOTS 6
typedef struct { uint8_t shooter, weapon, n; int16_t ox, oy, oz; uint16_t az[NET_FX_MAX_PELLETS]; int16_t el[NET_FX_MAX_PELLETS]; uint8_t sp[NET_FX_MAX_PELLETS]; } NetFxShot;
typedef struct { uint32_t serverTick; uint8_t n; NetFxShot shot[NET_FX_MAX_SHOTS]; } NetFx;
void NetFx_SetOrigin(NetFxShot *s, float x, float y, float z);
void NetFx_Origin(const NetFxShot *s, float out[3]);
void NetFx_SetDir(NetFxShot *s, int i, float dx, float dy, float dz);      // a unit vector
void NetFx_Dir(const NetFxShot *s, int i, float out[3]);                   // back to a unit vector

// What others are told about a player: rounded (millimetres, a 65536th of a turn), enough to draw them.
enum { NET_REM_SPRINTING = 1, NET_REM_SLIDING = 2, NET_REM_GROUNDED = 4, NET_REM_DOWNED = 8, NET_REM_AUDIENCE = 16 };   // downed and audience are never both set
#define NET_REM_WEAPON_SHIFT 5                 // the top three bits of the flags: the weapon the player holds (0 the hands .. NET_GEAR_MAX_ID), so the others' screens can draw it
#define NET_REM_WEAPON(flags) ((flags) >> NET_REM_WEAPON_SHIFT)
// What a player's hands are doing, for the others' screens (NetRemote.act): 0 at rest; otherwise bit 7 says which hand (set: the left fist, the one that punches second),
// and bits 0 to 6 how far along it is, 1 to 127: a punch or a swing from its start to its end, or for a gun the kick of the shot (127 on the shot, fading).
#define NET_ACT_LEFT 0x80
#define NET_ACT_PHASE(act) ((act) & 0x7F)
// team: the player's team (0 to NET_TEAMS_MAX - 1), so a screen can tell a friend from a foe (the same team, never hurt by one's own: net_modes.h).
typedef struct { uint8_t id; int32_t px, py, pz; uint16_t yaw; int16_t pitch; uint8_t flags; uint8_t act; uint8_t team; } NetRemote;

// A creature of the server's world (src/gvex/gvex_world.h, G.V.E.X.): what a client needs to draw it. 19 bytes on the wire.
// An item on the floor (a PickupKind, pickups.h): its slot in the server's pool (what a pick-up is asked for by and told about), what it is, how many it holds
// and where it lies (millimetres; items lie on the ground floor, so there is no height).
typedef struct { uint8_t id, kind, count; int32_t px, pz; } NetItem;
#define NET_ITEMS_SENT     8                // one snapshot lists the nearest this many to the player
#define NET_ITEM_KIND_MAX  10               // a kind above this is refused (PICKUP_STIM; net_server.c checks it against pickups.h)
#define NET_MAX_MONSTERS 32                 // one snapshot carries at most this many (GVEX_MAX_CREATURES)
#define NET_MON_KINDS    16                 // a kind byte at or above this is refused: the registry of docs/design/10-gvex-dossier.md has room for 16 to start with
// flags: bits 0-1 the state (0 idle, 1 chase, 2 attack), bits 2-3 the variant (a Ghoul's mobility grade, 0 to 2). Nothing else is set.
#define NET_MON_STATE(f)   ((f) & 3)
#define NET_MON_VARIANT(f) (((f) >> 2) & 3)
#define NET_MON_FLAGS(state, variant) ((uint8_t)(((state) & 3) | (((variant) & 3) << 2)))
typedef struct {
    uint16_t id;                            // the spawn index: the same on every machine; it seeds the creature's looks (enemy_plan.h)
    uint8_t  kind, flags;
    int32_t  px, py, pz;                    // millimetres, like the players'
    uint16_t yaw;                           // 0 to 65535 for 0 to 2 pi
    uint8_t  health;                        // 0 to 255 for 0 to its full health
} NetMonster;

enum { NET_DISC_NORMAL = 0, NET_DISC_VERSION = 1, NET_DISC_FULL = 2, NET_DISC_TIMEOUT = 3, NET_DISC_BAD = 4 };

typedef struct { uint8_t version; char character[NET_CHARACTER_LEN]; } NetHello;
typedef struct {
    uint8_t version, tickRate, playerId, maxPlayers;
    uint32_t floorSeed; int32_t floorNumber; uint32_t serverTick;
    float spawnX, spawnZ;
    uint8_t cheats;                         // 1: this server allows the cheat panel's cheats (a game made for testing), 0: it ignores them
    uint8_t mode, team;                     // the game mode (an index into net_modes.h's table: 0 to NET_MODE_MAX - 1) and the team this player is dealt to (0 to NET_TEAMS_MAX - 1)
} NetWelcome;
// A cheat a client asks for (docs/cheats.md): the op is a CheatOp (net_cheat.h; 1 to NET_CHEAT_OPS), the argument is not used yet. A server that does not allow cheats ignores it.
typedef struct { uint8_t op; int32_t arg; } NetCheat;
#define NET_CHEAT_OPS 15
typedef struct {
    uint32_t tick;                          // the tick of cmds[0]
    uint32_t ackServerTick;                 // the newest snapshot the client has seen
    uint8_t  count;                         // 1 to NET_INPUT_REDUNDANCY; cmds[i] is the command for tick - i
    NetCmd   cmds[NET_INPUT_REDUNDANCY];
} NetInputMsg;
typedef struct {
    uint32_t serverTick;                    // the tick this is the state after
    uint8_t  started;                       // 1 once the server has begun running the recipient's player
    int8_t   margin;                        // how many ticks before it was needed the recipient's newest command arrived (negative: late)
    NetOwnerState owner;
    uint8_t  nRemote;
    NetRemote remote[NET_MAX_PLAYERS - 1];
    uint8_t  nMonster;                      // the creatures of the server's world (0 in a build without TOWER_GVEX)
    NetMonster monster[NET_MAX_MONSTERS];
    uint8_t  nItem;                         // the items lying on the floor nearest this player (at most NET_ITEMS_SENT): what they could walk to and pick up
    NetItem  item[NET_ITEMS_SENT];
} NetSnapshot;
typedef struct { uint8_t reason; } NetDisconnect;

typedef enum { NET_MSG_NONE = 0, NET_MSG_INPUT, NET_MSG_SNAPSHOT, NET_MSG_HELLO, NET_MSG_WELCOME, NET_MSG_DISCONNECT, NET_MSG_CHEAT, NET_MSG_FX } NetMsgKind;
typedef struct {
    NetMsgKind kind;
    union { NetHello hello; NetWelcome welcome; NetInputMsg input; NetSnapshot snap; NetDisconnect disc; NetCheat cheat; NetFx fx; } u;
} NetMsg;

// Writes the message into buf; returns its length, or 0 when it does not fit or is not valid to send.
size_t NetProto_Encode(const NetMsg *m, uint8_t *buf, size_t cap);
// Reads a packet. False (and *out unusable) when anything is wrong with it.
bool NetProto_Decode(const uint8_t *buf, size_t len, NetMsg *out);

#endif
