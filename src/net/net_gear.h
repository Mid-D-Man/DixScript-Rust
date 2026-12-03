// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/items.md, section "net_gear.h and net_gear.c"
// ============================================================================
#ifndef NET_GEAR_H
#define NET_GEAR_H

#include <stdbool.h>

#include "../dungeon/dungeon_types.h"
#include "../weapons/pickups.h"
#include "../weapons/weapons.h"
#include "net_proto.h"

// What a player in a session does with the weapons lying on the floor (slice S3b of docs/gvex_session.md). Pure rules over an Arsenal and a PickupPool: the
// server (net_server.c) runs them when a command carries USE, SWAP or DROP, and nothing a client says is trusted beyond that press.

typedef enum { NETGEAR_NOTHING = 0, NETGEAR_TOOK, NETGEAR_SWAPPED } NetGearResult;

// USE: takes the nearest weapon within PICKUP_REACH of `pos`. A free slot takes it (and it is in hand); with both full the one in hand (or, with the hands in
// hand, the first held) is put on the floor in front of the player in its place. A gun comes with its pickup rounds in the magazine. Nothing when no weapon is in
// reach or when the player already holds that one.
NetGearResult NetGear_Pickup(Arsenal *a, PickupPool *pool, const FloorMap *map, Vector3 pos, float yaw);
// DROP: puts the weapon in hand on the floor in front of the player (its magazine is lost: a dropped gun is fresh when picked up again). False for the hands, or
// when the floor has no room for one more.
bool NetGear_Drop(Arsenal *a, PickupPool *pool, const FloorMap *map, Vector3 pos, float yaw);
// The cheat panel's give (docs/cheats.md): the weapon into the player's hands without a floor item: a free slot takes it, otherwise it replaces the one in hand (or the
// first held, with the hands in hand) without leaving it anywhere. A gun comes loaded; a weapon already held is made fresh (a gun reloaded). False for the hands.
bool NetGear_Grant(Arsenal *a, WeaponId w);
// Fills the owner state's weapon bytes: the weapons held (in id order, up to two), the one in hand, its magazine (guns) and its condition (melee, 255 new).
void NetGear_Wire(const Arsenal *a, NetOwnerState *o);
// The items nearest to `pos` within `range` metres on the floor plane, nearest first, as the snapshot lists them. Returns how many (up to max).
int  NetGear_ItemsNear(const PickupPool *pool, Vector3 pos, float range, NetItem *out, int max);
// Melee blows that connected: wear the weapon; true when it broke and was taken out of the player's hands (it is gone, not dropped).
bool NetGear_Blows(Arsenal *a, WeaponId id, int hits);

#endif
