// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/items.md, section "net_gear.h and net_gear.c"
// ============================================================================
#include "net_gear.h"

#include <math.h>

static WeaponId FirstHeld(const Arsenal *a)
{
    for (int w = 1; w < WEAPON_COUNT; ++w) if (a->owned[w]) return (WeaponId)w;
    return WEAPON_HANDS;
}

NetGearResult NetGear_Pickup(Arsenal *a, PickupPool *pool, const FloorMap *map, Vector3 pos, float yaw)
{
    const int i = PickupPool_NearestWeapon(pool, pos, PICKUP_REACH);
    if (i < 0) return NETGEAR_NOTHING;
    const Pickup *pk = PickupPool_Get(pool, i);
    const WeaponId w = Pickup_Weapon(pk->kind);
    if (w == WEAPON_HANDS || Arsenal_IsEquipped(a, w)) return NETGEAR_NOTHING;
    bool swapped = false;
    WeaponId out = WEAPON_HANDS;
    if (!Arsenal_Give(a, w)) {                                                     // both slots full: the one in hand goes, or the first held if the hands are in hand
        out = a->current != WEAPON_HANDS ? a->current : FirstHeld(a);
        if (out == WEAPON_HANDS || !Arsenal_Replace(a, w, out)) return NETGEAR_NOTHING;
        Arsenal_TakeMag(a, out); a->wear[out] = 0;
        swapped = true;
    }
    PickupPool_Take(pool, i, NULL);                                                // (that frees a slot, so the drop below always has room)
    const WeaponDef *d = Weapon_Def(w);
    if (d->kind == WEAPON_KIND_GUN) Arsenal_Fill(a, w, d->pickupAmmo);
    a->wear[w] = 0;
    if (swapped) PickupPool_Drop(pool, map, pos, sinf(yaw), cosf(yaw), Pickup_ForWeapon(out), 1);
    return swapped ? NETGEAR_SWAPPED : NETGEAR_TOOK;
}

bool NetGear_Grant(Arsenal *a, WeaponId w)
{
    if (w == WEAPON_HANDS || (int)w >= WEAPON_COUNT) return false;
    if (!Arsenal_IsEquipped(a, w) && !Arsenal_Give(a, w)) {
        const WeaponId out = a->current != WEAPON_HANDS ? a->current : FirstHeld(a);
        if (out == WEAPON_HANDS || !Arsenal_Replace(a, w, out)) return false;
        Arsenal_TakeMag(a, out); a->wear[out] = 0;
    }
    const WeaponDef *d = Weapon_Def(w);
    if (d->kind == WEAPON_KIND_GUN) Arsenal_Fill(a, w, d->pickupAmmo);
    a->wear[w] = 0;
    Arsenal_Equip(a, w);                                                            // into the hand (nothing if it is there already)
    return true;
}

bool NetGear_Drop(Arsenal *a, PickupPool *pool, const FloorMap *map, Vector3 pos, float yaw)
{
    const WeaponId w = a->current;
    if (w == WEAPON_HANDS || !a->owned[w]) return false;
    if (!PickupPool_Drop(pool, map, pos, sinf(yaw), cosf(yaw), Pickup_ForWeapon(w), 1)) return false;
    Arsenal_TakeMag(a, w);
    Arsenal_Remove(a, w);
    a->wear[w] = 0;
    return true;
}

void NetGear_Wire(const Arsenal *a, NetOwnerState *o)
{
    o->w0 = o->w1 = 0;
    int n = 0;
    for (int w = 1; w < WEAPON_COUNT && n < 2; ++w) if (a->owned[w]) { if (n == 0) o->w0 = (uint8_t)w; else o->w1 = (uint8_t)w; ++n; }
    o->cur = (uint8_t)a->current;
    const WeaponDef *d = Weapon_Def(a->current);
    const int mag = d->kind == WEAPON_KIND_GUN ? a->mag[a->current] : 0;
    o->mag = (uint8_t)(mag < 0 ? 0 : (mag > 255 ? 255 : mag));
    o->cond = (uint8_t)lroundf(Arsenal_Condition(a, a->current) * 255.0f);
}

int NetGear_ItemsNear(const PickupPool *pool, Vector3 pos, float range, NetItem *out, int max)
{
    float dist2[NET_ITEMS_SENT > 16 ? NET_ITEMS_SENT : 16];
    int n = 0;
    if (max > 16) max = 16;
    for (int i = 0; i < MAX_PICKUPS; ++i) {
        const Pickup *p = PickupPool_Get(pool, i);
        if (!p->active) continue;
        const float dx = p->pos.x - pos.x, dz = p->pos.z - pos.z, d2 = dx * dx + dz * dz;
        if (d2 > range * range) continue;
        int at = n < max ? n : max - 1;                                              // insertion into the nearest-first list; a full list drops its farthest
        if (n >= max && d2 >= dist2[max - 1]) continue;
        while (at > 0 && dist2[at - 1] > d2) { dist2[at] = dist2[at - 1]; out[at] = out[at - 1]; --at; }
        dist2[at] = d2;
        out[at] = (NetItem){ (uint8_t)i, (uint8_t)p->kind, (uint8_t)(p->count < 0 ? 0 : (p->count > 255 ? 255 : p->count)), (int32_t)lroundf(p->pos.x * 1000.0f), (int32_t)lroundf(p->pos.z * 1000.0f) };
        if (n < max) ++n;
    }
    return n;
}

bool NetGear_Blows(Arsenal *a, WeaponId id, int hits)
{
    if (hits <= 0 || !Arsenal_Wear(a, id, hits)) return false;
    Arsenal_Remove(a, id);
    return true;
}
