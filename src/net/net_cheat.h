// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/cheats.md, section "net_cheat.h"
// ============================================================================
#ifndef NET_CHEAT_H
#define NET_CHEAT_H

#include <stdbool.h>
#include <stdint.h>

#include "net_proto.h"

// The cheat panel's list (docs/cheats.md): what a tester can ask a server that allows cheats. The first four are switches that stay on (their state comes back to the
// player in every snapshot, NetOwnerState.cheat); the rest are done once.
typedef enum {
    CHEAT_NONE = 0,
    CHEAT_GOD,               // switch: creatures' blows do nothing to the player
    CHEAT_INF_AMMO,          // switch: guns never run out (takes effect with shooting, slice S3c)
    CHEAT_INF_STAMINA,       // switch: the stamina never goes down
    CHEAT_FAST,              // switch: twice the walking and sprinting speed
    CHEAT_HEAL,              // health and extra health to the top (a downed player is revived first)
    CHEAT_EXTRA,             // 25 more extra health
    CHEAT_DOWN,              // down: the health goes to 0 (to try being downed, healed and the audience)
    CHEAT_REVIVE,            // up again, from downed or from the audience
    CHEAT_GIVE_PIPE, CHEAT_GIVE_PISTOL, CHEAT_GIVE_SHOTGUN, CHEAT_GIVE_RIFLE,   // the weapon, into the hand (a gun loaded)
    CHEAT_KILL_ALL,          // every creature on the floor dies
    CHEAT_TP_CREATURE,       // to a spot beside the nearest creature
    CHEAT_RESTOCK,           // the floor's weapons put back where they were laid
    CHEAT_COUNT
} CheatOp;

typedef char CheatOpsMatchTheWire[((int)CHEAT_COUNT - 1 == NET_CHEAT_OPS) ? 1 : -1];

static inline bool Cheat_IsSwitch(CheatOp op) { return op >= CHEAT_GOD && op <= CHEAT_FAST; }
// The NET_CHEAT_* bit of a switch; 0 for the others.
static inline uint8_t Cheat_Flag(CheatOp op) { return Cheat_IsSwitch(op) ? (uint8_t)(1u << ((int)op - (int)CHEAT_GOD)) : 0; }
const char *Cheat_Label(CheatOp op);

#endif
