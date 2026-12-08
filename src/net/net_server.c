// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/net.md, section "net_server.h and net_server.c"
// ============================================================================
#include "net_server.h"

#include <math.h>
#include <string.h>

#include "../dungeon/dungeon_generator.h"
#include "../enemies/enemy_plan.h"
#include "../gvex/gvex_world.h"
#include "net_gear.h"
#include "net_modes.h"
#include "net_shoot.h"
#include "net_shot.h"
#include "../weapons/gunfire.h"

// The wire's limits are written without the weapon and pickup headers (net_proto.h); these say they still match them.
typedef char NetGearIdMatchesWeapons[(WEAPON_COUNT - 1 == NET_GEAR_MAX_ID) ? 1 : -1];
typedef char NetAmmoMaxMatchesWeapons[(AMMO_MAX == NET_AMMO_MAX) ? 1 : -1];
typedef char NetRemoteWeaponFits[(WEAPON_COUNT - 1 <= NET_GEAR_MAX_ID && NET_GEAR_MAX_ID <= 7) ? 1 : -1];     // the weapon id is three bits of a remote's flags
typedef char NetTeamsMatchPlayers[(NET_TEAMS_MAX == NET_MAX_PLAYERS && NET_MODE_MAX <= 8) ? 1 : -1];     // a team table has a place for every possible player (net_modes.h)
typedef char NetItemKindMatchesPickups[((int)PICKUP_STIM == NET_ITEM_KIND_MAX) ? 1 : -1];
#include "../platform/platform.h"
#include "net_driver.h"

static void Send(NetTransport *tp, const NetMsg *m, bool reliable)
{
    uint8_t buf[NET_MTU];
    const size_t n = NetProto_Encode(m, buf, sizeof buf);
    if (n == 0) return;
    if (reliable) tp->sendReliable(tp->self, buf, n); else tp->sendDatagram(tp->self, buf, n);
}

void NetServer_Init(NetServer *s, uint32_t floorSeed, int floorNumber)
{
    memset(s, 0, sizeof *s);
    s->floorSeed = floorSeed;
    s->floorNumber = floorNumber;
    GenerateFloorMap(&s->map, floorNumber, floorSeed);
    PickupPool_Clear(&s->items);
    PickupPool_SpawnForFloor(&s->items, &s->map, floorNumber, 0u, PICKUPS_WEAPONS_AND_AMMO);   // the weapons of this floor, where the single-player game would put them (a session starts with the hands only), and the rounds for them
#if TOWER_GVEX
    s->gvex = GvexWorld_Create(&s->map, floorNumber);                 // the creatures of the floor, where the single-player game would put its cylinders
#endif
}

void NetServer_Free(NetServer *s)
{
#if TOWER_GVEX
    GvexWorld_Destroy(s->gvex);
#endif
    s->gvex = NULL;
}

bool NetServer_RewoundPose(const NetServer *s, uint8_t viewLag, int id, Vector3 *pos, float *yaw)
{
    return NetHistory_PoseAt(&s->hist, NetHistory_RewindTick(s->tick, viewLag), id, pos, yaw);
}

bool NetServer_Cheat(NetServer *s, int slot, CheatOp op)
{
    if (!s->cheats || slot < 0 || slot >= NET_MAX_PLAYERS || op <= CHEAT_NONE || op >= CHEAT_COUNT) return false;
    NetServerClient *cl = &s->c[slot];
    if (!cl->used || !cl->welcomed) return false;
    const VitalsConfig *vc = VitalsConfig_Get();
    if (Cheat_IsSwitch(op)) { cl->cheat ^= Cheat_Flag(op); return true; }
    switch (op) {
    case CHEAT_HEAL:
        if (cl->vit.status != NETV_ALIVE) return false;
        cl->vit.hp = vc->maxHealth; cl->vit.extra = vc->maxExtra; cl->vit.sinceHit = 0.0f;
        return true;
    case CHEAT_EXTRA:      return NetVitals_GiveExtra(&cl->vit, vc, 25.0f);
    case CHEAT_DOWN:       return cl->vit.status == NETV_ALIVE && NetVitals_Damage(&cl->vit, vc, 100000.0f);
    case CHEAT_REVIVE:
        if (cl->vit.status == NETV_ALIVE) return false;
        cl->vit.status = NETV_ALIVE; cl->vit.hp = vc->maxHealth * vc->reviveHealth; cl->vit.sinceHit = 0.0f; cl->vit.bleed = 0.0f; cl->vit.heal = 0.0f;
        return true;
    case CHEAT_GIVE_PIPE:    return NetGear_Grant(&cl->arsenal, WEAPON_PIPE);
    case CHEAT_GIVE_PISTOL:  return NetGear_Grant(&cl->arsenal, WEAPON_PISTOL);
    case CHEAT_GIVE_SHOTGUN: return NetGear_Grant(&cl->arsenal, WEAPON_SHOTGUN);
    case CHEAT_GIVE_RIFLE:   return NetGear_Grant(&cl->arsenal, WEAPON_RIFLE);
    case CHEAT_RESTOCK:
        PickupPool_Clear(&s->items);
        PickupPool_SpawnForFloor(&s->items, &s->map, s->floorNumber, 0u, PICKUPS_WEAPONS_AND_AMMO);
        return true;
#if TOWER_GVEX
    case CHEAT_KILL_ALL: {
        if (!s->gvex) return false;
        bool any = false;
        for (int i = 0; i < NET_MAX_MONSTERS; ++i) if (GvexWorld_Damage(s->gvex, i, 1000000.0f)) any = true;      // (true: that one died)
        return any;
    }
    case CHEAT_TP_CREATURE: {
        if (!s->gvex) return false;
        GvexRecord recs[GVEX_MAX_CREATURES];
        const int n = GvexWorld_Records(s->gvex, recs, GVEX_MAX_CREATURES);
        int best = -1; float bd = 1e30f;
        for (int i = 0; i < n; ++i) {
            const float dx = recs[i].x - cl->player.position.x, dz = recs[i].z - cl->player.position.z, d = dx * dx + dz * dz;
            if (d < bd) { bd = d; best = i; }
        }
        if (best < 0) return false;
        static const float dirs[4][2] = { { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } };
        for (int k = 0; k < 4; ++k) {                                                  // 2.2 m from it, on a side with clear floor and sight to it
            const float px = recs[best].x + dirs[k][0] * 2.2f, pz = recs[best].z + dirs[k][1] * 2.2f;
            if (EnemyWalk_Blocked(&s->map, px, pz, 0.4f) || !EnemyWalk_LineOfSight(&s->map, (Vector3){ recs[best].x, 0, recs[best].z }, (Vector3){ px, 0, pz })) continue;
            cl->player.position.x = px; cl->player.position.z = pz; cl->player.position.y = recs[best].y;
            cl->player.velocityY = 0.0f; cl->player.moveVel = (Vector3){ 0, 0, 0 }; cl->player.knock = (Vector3){ 0, 0, 0 };
            return true;
        }
        return false;
    }
#else
    case CHEAT_KILL_ALL: case CHEAT_TP_CREATURE: return false;
#endif
    default: return false;
    }
}

int NetServer_MeleeTargets(const NetServer *s, uint8_t viewLag, Vector3 eye, float yaw, const WeaponDef *def, uint16_t *ids, int max)
{
#if TOWER_GVEX
    if (!s->gvex || !def || !ids || max < 1) return 0;
    GvexRecord recs[GVEX_MAX_CREATURES];
    const int n = GvexWorld_Records(s->gvex, recs, GVEX_MAX_CREATURES);
    const uint32_t when = NetHistory_RewindTick(s->tick, viewLag);
    const float fx = sinf(yaw), fz = cosf(yaw);                                       // forward is sin, cos, as for the players and the creatures
    int hits = 0;
    for (int i = 0; i < n && hits < max; ++i) {
        Vector3 pos = { recs[i].x, recs[i].y, recs[i].z };
        NetMonHistory_PosAt(&s->mhist, when, recs[i].id, &pos);                      // where the puncher saw it; where it is now when that tick is not kept
        float height, radius; Color tint;
        EnemyLook(EnemyHash32(s->map.seed + (uint32_t)recs[i].id * 0x9e3779b1U), &height, &radius, &tint);   // the body the screens draw
        if (EnemyMelee_Reaches(eye, fx, fz, def->reach, def->arcDeg, pos, radius, height)) ids[hits++] = recs[i].id;
    }
    return hits;
#else
    (void)s; (void)viewLag; (void)eye; (void)yaw; (void)def; (void)ids; (void)max;
    return 0;
#endif
}

void NetServer_SetMode(NetServer *s, int mode) { s->mode = (uint8_t)((mode >= 0 && mode < NetModes_Count()) ? mode : 0); }

bool NetServer_CanHurt(const NetServer *s, int a, int b)
{
    if (a < 0 || a >= NET_MAX_PLAYERS || b < 0 || b >= NET_MAX_PLAYERS) return false;
    const NetServerClient *x = &s->c[a], *y = &s->c[b];
    if (!x->used || !x->welcomed || !x->started || !y->used || !y->welcomed || !y->started) return false;
    if (y->vit.status == NETV_AUDIENCE) return false;                              // already out
    return NetMode_CanHurt(x->team, y->team, a, b);
}

int NetServer_PlayerCount(const NetServer *s) { int n = 0; for (int i = 0; i < NET_MAX_PLAYERS; ++i) if (s->c[i].used && s->c[i].welcomed) ++n; return n; }

int NetServer_AddClient(NetServer *s, NetTransport tp, double nowMs)
{
    for (int i = 0; i < NET_MAX_PLAYERS; ++i)
        if (!s->c[i].used) {
            memset(&s->c[i], 0, sizeof s->c[i]);
            s->c[i].used = true; s->c[i].tp = tp; s->c[i].id = (uint8_t)i; s->c[i].lastHeardMs = nowMs; s->c[i].connectedMs = nowMs;
            return i;
        }
    NetMsg m; memset(&m, 0, sizeof m);
    m.kind = NET_MSG_DISCONNECT; m.u.disc.reason = NET_DISC_FULL;
    Send(&tp, &m, true);
    if (tp.close) tp.close(tp.self);
    return -1;
}

void NetServer_Drop(NetServer *s, int slot, uint8_t reason)
{
    if (slot < 0 || slot >= NET_MAX_PLAYERS || !s->c[slot].used) return;
    NetMsg m; memset(&m, 0, sizeof m);
    m.kind = NET_MSG_DISCONNECT; m.u.disc.reason = reason;
    Send(&s->c[slot].tp, &m, true);
    if (s->c[slot].tp.close) s->c[slot].tp.close(s->c[slot].tp.self);
    s->c[slot].used = false;
}

static void OnHello(NetServer *s, NetServerClient *cl, const NetHello *h)
{
    if (cl->welcomed) return;                                                         // a second Hello changes nothing
    if (h->version != NET_PROTOCOL_VERSION) { NetServer_Drop(s, cl->id, NET_DISC_VERSION); return; }
    memcpy(cl->character, h->character, sizeof cl->character);
    NetSim_Spawn(&cl->player, s->map.startX, s->map.startZ);
    Arsenal_Init(&cl->arsenal);                                                       // hands only: a player starts with nothing else
    NetVitals_Init(&cl->vit, VitalsConfig_Get());                                      // standing, at full health
    memset(cl->bag, 0, sizeof cl->bag);                                                // and no rounds in the bag
    cl->gunNoiseT = cl->gunNoiseM = 0.0f;
    cl->cheat = 0;
    {
        uint8_t teamOf[NET_MAX_PLAYERS]; bool present[NET_MAX_PLAYERS];
        for (int i = 0; i < NET_MAX_PLAYERS; ++i) { teamOf[i] = s->c[i].team; present[i] = s->c[i].used && s->c[i].welcomed; }
        cl->team = (uint8_t)NetMode_Assign(NetModes_Get(s->mode), teamOf, present, cl->id);          // dealt to a team the moment they are welcomed
        cl->outT = 0.0f;
    }
    cl->welcomed = true;
    NetMsg m; memset(&m, 0, sizeof m);
    m.kind = NET_MSG_WELCOME;
    m.u.welcome.version = NET_PROTOCOL_VERSION; m.u.welcome.tickRate = NET_TICK_RATE; m.u.welcome.playerId = cl->id; m.u.welcome.maxPlayers = NET_MAX_PLAYERS;
    m.u.welcome.floorSeed = s->floorSeed; m.u.welcome.floorNumber = s->floorNumber; m.u.welcome.serverTick = s->tick;
    m.u.welcome.spawnX = s->map.startX; m.u.welcome.spawnZ = s->map.startZ;
    m.u.welcome.cheats = s->cheats ? 1 : 0;
    m.u.welcome.mode = s->mode; m.u.welcome.team = cl->team;
    Send(&cl->tp, &m, true);
}

static void OnCheat(NetServer *s, NetServerClient *cl, const NetCheat *c)
{
    if (!cl->welcomed) { ++cl->badPackets; return; }
    if (!s->cheats) { ++s->cheatsRefused; return; }
    NetServer_Cheat(s, (int)(cl - s->c), (CheatOp)c->op);
}

static void OnInput(NetServer *s, NetServerClient *cl, const NetInputMsg *in)
{
    if (!cl->welcomed) { ++cl->badPackets; return; }
    const uint32_t next = s->tick + 1;                                                // the tick about to be run
    {
        long m = (long)in->tick - (long)next;
        cl->margin = (int8_t)(m > 127 ? 127 : (m < -128 ? -128 : m));
    }
    uint32_t earliest = 0; bool any = false;
    for (int i = 0; i < in->count; ++i) {
        if (in->tick < (uint32_t)i) break;
        const uint32_t t = in->tick - (uint32_t)i;
        if (t < next) { if (i == 0) ++cl->cmdsLate; continue; }                         // too late for its tick; the copies of older ones in later packets are expected, so only the newest is counted
        if (t > next + NET_MAX_LEAD) { if (i == 0) ++cl->cmdsTooFar; continue; }
        const int slot = (int)(t % NET_INPUT_RING);
        if (cl->ringHave[slot] && cl->ringTick[slot] == t) { if (i == 0) ++cl->cmdsDuplicate; continue; }       // the first to arrive for a tick is the one used
        cl->ring[slot] = in->cmds[i]; cl->ringTick[slot] = t; cl->ringHave[slot] = true;
        ++cl->cmdsAccepted;
        if (!any || t < earliest) { earliest = t; any = true; }
    }
    if (any && cl->startTick == 0) cl->startTick = earliest;
}

static void Drain(NetServer *s, int slot, double nowMs)
{
    NetServerClient *cl = &s->c[slot];
    uint8_t buf[NET_MTU];
    NetMsg m;
    int n;
    for (int k = 0; k < NET_MAX_PACKETS_PER_POLL && cl->used && (n = cl->tp.recvReliable(cl->tp.self, buf, sizeof buf)) != 0; ++k) {
        if (n < 0 || !NetProto_Decode(buf, (size_t)n, &m)) { ++cl->badPackets; continue; }
        cl->lastHeardMs = nowMs;
        if (m.kind == NET_MSG_HELLO) OnHello(s, cl, &m.u.hello);
        else if (m.kind == NET_MSG_CHEAT) OnCheat(s, cl, &m.u.cheat);
        else if (m.kind == NET_MSG_DISCONNECT) { if (cl->tp.close) cl->tp.close(cl->tp.self); cl->used = false; }
        else ++cl->badPackets;                                                                    // a datagram kind on the reliable channel
    }
    for (int k = 0; k < NET_MAX_PACKETS_PER_POLL && cl->used && (n = cl->tp.recvDatagram(cl->tp.self, buf, sizeof buf)) != 0; ++k) {
        if (n < 0 || !NetProto_Decode(buf, (size_t)n, &m)) { ++cl->badPackets; continue; }
        cl->lastHeardMs = nowMs;
        if (m.kind == NET_MSG_INPUT) OnInput(s, cl, &m.u.input);
        else ++cl->badPackets;
    }
}

void NetServer_Poll(NetServer *s, double nowMs)
{
    s->nowMs = nowMs;
    for (int i = 0; i < NET_MAX_PLAYERS; ++i) {
        if (!s->c[i].used) continue;
        Drain(s, i, nowMs);
        if (!s->c[i].used) continue;
        NetLinkInfo li;
        if (s->c[i].tp.linkInfo && s->c[i].tp.linkInfo(s->c[i].tp.self, &li)) {
            // The transport watches its own connection (NO SIGNAL after a second and a half, the end after ten seconds or at the other side's
            // goodbye): the silence rule below is its business, not ours.
            if (li.state == NETLINK_ENDED) NetServer_Drop(s, i, NetDriver_EndToDisc(&li));
        } else if (nowMs - s->c[i].lastHeardMs > NET_TIMEOUT_MS) NetServer_Drop(s, i, NET_DISC_TIMEOUT);
        if (s->c[i].used && !s->c[i].welcomed && nowMs - s->c[i].connectedMs > NET_HELLO_TIMEOUT_MS) NetServer_Drop(s, i, NET_DISC_TIMEOUT);
    }
}

// The command for tick t, if it arrived. Takes it out of the ring.
static bool TakeCmd(NetServerClient *cl, uint32_t t, NetCmd *out)
{
    const int slot = (int)(t % NET_INPUT_RING);
    if (!cl->ringHave[slot] || cl->ringTick[slot] != t) return false;
    *out = cl->ring[slot];
    cl->ringHave[slot] = false;
    return true;
}

// What a player's hands are doing, for the others' screens (net_proto.h, NetRemote.act): how far along a punch or a swing is (the arsenal's attack time over the weapon's
// duration), which fist, or a gun's kick (the arsenal's recoil: 1 right after a shot, fading). 0 at rest.
uint8_t NetServer_Act(const Arsenal *a)
{
    const WeaponDef *d = Weapon_Def(a->current);
    float u = 0.0f;
    if (d->kind == WEAPON_KIND_GUN) u = a->recoil;
    else if (a->attackT >= 0.0f && d->duration > 0.0f) u = a->attackT / d->duration;
    if (u <= 0.0f && !(d->kind != WEAPON_KIND_GUN && a->attackT >= 0.0f)) return 0;
    if (u > 1.0f) u = 1.0f;
    int phase = 1 + (int)(u * 126.0f + 0.5f);
    if (phase > 127) phase = 127;
    return (uint8_t)(phase | (d->kind == WEAPON_KIND_UNARMED && a->lastPunchHand == 1 ? NET_ACT_LEFT : 0));
}

// How far the player can be heard: footsteps and breathing, and for a moment after a shot, the shot (each gun is as loud as its row in weapons.mdix says).
float NetServer_Noise(const NetServerClient *cl)
{
    const float steps = PlayerNoise(&cl->player);
    return cl->gunNoiseT > 0.0f && cl->gunNoiseM > steps ? cl->gunNoiseM : steps;
}

#if TOWER_GVEX
// The creatures' tick: they sense the players that are in the game (started, with the noise each makes) and move; what they are after it goes to the clients.
static int StepCreatures(NetServer *s, NetMonster *out)
{
    if (!s->gvex) return 0;
    GvexTarget targets[GVEX_MAX_TARGETS];
    memset(targets, 0, sizeof targets);
    for (int i = 0; i < NET_MAX_PLAYERS && i < GVEX_MAX_TARGETS; ++i) {
        const NetServerClient *cl = &s->c[i];
        if (!cl->used || !cl->welcomed || !cl->started || cl->vit.status == NETV_AUDIENCE) continue;       // the audience is out of the game
        targets[i] = (GvexTarget){ true, cl->player.position.x, cl->player.position.y, cl->player.position.z, NetServer_Noise(cl), cl->vit.status == NETV_DOWNED };
    }
    GvexWorld_Step(s->gvex, targets, GVEX_MAX_TARGETS, NET_TICK_SECS);
    // The blows the creatures landed: the extra health takes them first, then the health; a player who is hit is shoved away from the creature (as in single play).
    GvexHit hits[GVEX_MAX_CREATURES];
    const int nHits = GvexWorld_Hits(s->gvex, hits, GVEX_MAX_CREATURES);
    for (int k = 0; k < nHits; ++k) {
        if (hits[k].target >= NET_MAX_PLAYERS) continue;
        NetServerClient *cl = &s->c[hits[k].target];
        if (!cl->used || !cl->welcomed || !cl->started) continue;
        if (cl->cheat & NET_CHEAT_GOD) continue;                                       // god mode: the blow does nothing
        const NetVitalStatus before = (NetVitalStatus)cl->vit.status;
        if (!NetVitals_Damage(&cl->vit, VitalsConfig_Get(), hits[k].damage)) continue;
        if (before != NETV_ALIVE) continue;                                            // a downed player takes the blow that ends them where they lie
        const float dx = cl->player.position.x - hits[k].fromX, dz = cl->player.position.z - hits[k].fromZ, len = sqrtf(dx * dx + dz * dz);
        if (len > 0.01f) cl->player.knock = (Vector3){ dx / len * PLAYER_KNOCKBACK_SPEED, 0.0f, dz / len * PLAYER_KNOCKBACK_SPEED };
    }
    GvexRecord recs[NET_MAX_MONSTERS];
    const int n = GvexWorld_Records(s->gvex, recs, NET_MAX_MONSTERS);
    for (int i = 0; i < n; ++i) {
        const GvexRecord *r = &recs[i];
        float yaw = fmodf(r->yaw, 6.28318531f); if (yaw < 0.0f) yaw += 6.28318531f;
        float hp = r->maxHealth > 0.0f ? r->health / r->maxHealth : 0.0f;
        if (hp < 0.0f) hp = 0.0f;
        if (hp > 1.0f) hp = 1.0f;
        out[i] = (NetMonster){ r->id, r->kind, NET_MON_FLAGS(r->state, r->variant),
                               (int32_t)lroundf(r->x * 1000.0f), (int32_t)lroundf(r->y * 1000.0f), (int32_t)lroundf(r->z * 1000.0f),
                               (uint16_t)((uint32_t)lroundf(yaw / 6.28318531f * 65536.0f) & 0xFFFFu), (uint8_t)lroundf(hp * 255.0f) };
    }
    return n;
}
#endif

// The player's hands for this tick: the fire button works the arsenal (the same timing as the single-player game: a windup, then the blow connects, then a
// cooldown), and when a blow connects it is judged against the creatures as the puncher's screen showed them and does its damage and knockback.
// Hands only for now; a player at the eye height of a standing one (height * 0.4, as the single-player camera starts).
// What a player asks for with a button press (docs/items.md): USE takes the nearest weapon on the floor within reach, SWAP changes the weapon in hand, DROP puts it down.
// The server checks every one against the floor as it is; a client that asks for what is not there gets nothing.
static void RunGear(NetServer *s, NetServerClient *cl, const NetCmd *cmd)
{
    if (cmd->buttons & NET_BTN_USE)  NetGear_Pickup(&cl->arsenal, &s->items, &s->map, cl->player.position, cl->player.yaw);
    if (cmd->buttons & NET_BTN_SWAP) Arsenal_Cycle(&cl->arsenal);
    if (cmd->buttons & NET_BTN_DROP) NetGear_Drop(&cl->arsenal, &s->items, &s->map, cl->player.position, cl->player.yaw);
}

#if TOWER_GVEX
int NetServer_ShotTargets(const NetServer *s, uint8_t viewLag, NetShootTarget *out, int max)
{
    if (!s->gvex || max < 1) return 0;
    GvexRecord recs[GVEX_MAX_CREATURES];
    int n = GvexWorld_Records(s->gvex, recs, GVEX_MAX_CREATURES);
    if (n > max) n = max;
    const uint32_t when = NetHistory_RewindTick(s->tick, viewLag);
    for (int i = 0; i < n; ++i) {
        Vector3 pos = { recs[i].x, recs[i].y, recs[i].z };
        NetMonHistory_PosAt(&s->mhist, when, recs[i].id, &pos);                         // where the shooter saw it; where it is now when that tick is not kept
        float height, radius; Color tint;
        EnemyLook(EnemyHash32(s->map.seed + (uint32_t)recs[i].id * 0x9e3779b1U), &height, &radius, &tint);
        out[i] = (NetShootTarget){ recs[i].id, pos, radius, height };
    }
    return n;
}

// The ids of the other players in a shot's list of bodies (and in what it hit): above any creature's (a creature's id is its spawn index, a few hundred at the most).
#define NET_PVP_ID_BASE 0xFF00u

// What a blow or a shot of player `by` did to player `victim` (who NetServer_CanHurt said it can reach): the extra health takes it first, then the health; a player at 0
// health is downed, or out at once in a mode with no downed state (net_modes.h); one hit while downed is out. A god-mode victim takes nothing. A victim who was standing is
// shoved away from the attacker, as a creature's blow shoves them (`knockback` is the weapon's, with the fists' 0.4 as one blow of PLAYER_KNOCKBACK_SPEED).
// Returns 0 when it did nothing, 1 when it hurt, 2 when it put the victim out (downed or out).
static int HurtPlayer(NetServer *s, NetServerClient *by, int victim, float amount, float knockback)
{
    NetServerClient *v = &s->c[victim];
    if (v->cheat & NET_CHEAT_GOD) return 0;
    const NetVitalStatus before = (NetVitalStatus)v->vit.status;
    if (!NetVitals_Damage(&v->vit, VitalsConfig_Get(), amount)) return 0;
    if (!NetModes_Get(s->mode)->downed && v->vit.status == NETV_DOWNED) NetVitals_Kill(&v->vit);
    if (before == NETV_ALIVE) {
        const float dx = v->player.position.x - by->player.position.x, dz = v->player.position.z - by->player.position.z, len = sqrtf(dx * dx + dz * dz);
        float k = knockback / 0.4f; if (k > 1.5f) k = 1.5f; if (k < 0.0f) k = 0.0f;
        if (len > 0.01f && k > 0.0f) v->player.knock = (Vector3){ dx / len * PLAYER_KNOCKBACK_SPEED * k, 0.0f, dz / len * PLAYER_KNOCKBACK_SPEED * k };
    }
    ++by->pvpHits;
    if (v->vit.status != NETV_ALIVE) { ++by->pvpKills; return 2; }
    return 1;
}

// The other players a shot of `shooter` can reach, as bodies: each where the shooter's screen had them (rewound by `viewLag`, as the creatures are; where they are now when that
// tick is not kept), a cylinder of vitals.mdix's body_radius and body_height standing on the floor. Teammates and players who are out are not in it: a shot goes through them.
int NetServer_PlayerTargets(const NetServer *s, int shooter, uint8_t viewLag, NetShootTarget *out)
{
    const VitalsConfig *vc = VitalsConfig_Get();
    int n = 0;
    for (int j = 0; j < NET_MAX_PLAYERS; ++j) {
        if (!NetServer_CanHurt(s, shooter, j)) continue;
        Vector3 pos = s->c[j].player.position; float yaw;
        NetServer_RewoundPose(s, viewLag, j, &pos, &yaw);
        out[n++] = (NetShootTarget){ (uint16_t)(NET_PVP_ID_BASE + (unsigned)j), pos, vc->bodyRadius, vc->bodyHeight };
    }
    return n;
}

int NetServer_MeleePlayers(const NetServer *s, int attacker, uint8_t viewLag, Vector3 eye, float yaw, const WeaponDef *def, uint8_t *slots, int max)
{
    const VitalsConfig *vc = VitalsConfig_Get();
    const float fx = sinf(yaw), fz = cosf(yaw);
    int n = 0;
    for (int j = 0; j < NET_MAX_PLAYERS && n < max; ++j) {
        if (!NetServer_CanHurt(s, attacker, j)) continue;
        Vector3 pos = s->c[j].player.position; float py;
        NetServer_RewoundPose(s, viewLag, j, &pos, &py);
        if (EnemyMelee_Reaches(eye, fx, fz, def->reach, def->arcDeg, pos, vc->bodyRadius, vc->bodyHeight)) slots[n++] = (uint8_t)j;
    }
    return n;
}

// A gun's shot (slice S3c, docs/net_shots.md): the shot is planned from the player's eye and aim exactly as the single-player game plans it (Gunfire_Plan, from a seed
// that both ends could work out: who, at which tick), and every pellet is a ray judged against the creatures where the shooter's screen showed them (NetMonHistory,
// rewound by the command's viewLag, as a punch is), the first body before a wall. Each body hit takes the damage of its pellets after the distance falloff.
// A player at the eye height of a standing one (height * 0.4); the lean and the aim-down-sights offsets of the screen are not known here (the shot still goes to the
// crosshair's point, only its start differs by centimetres). The other players are bodies in the same list (NetServer_PlayerTargets), so the nearest body wins whether it is a creature or a player. Returns the bodies hit.
static int FireGun(NetServer *s, NetServerClient *cl, const NetCmd *cmd, const WeaponDef *def, float spreadDeg, int *killed)
{
    *killed = 0;
    const ProjectileConfig *pcfg = ProjectileConfig_Get(def->projectile);
    if (!pcfg) return 0;
    const float yaw = cl->player.yaw, pitch = cl->player.pitch;
    Camera3D cam; memset(&cam, 0, sizeof cam);
    cam.position = (Vector3){ cl->player.position.x, cl->player.position.y + cl->player.height * 0.4f, cl->player.position.z };
    cam.target = (Vector3){ cam.position.x + sinf(yaw) * cosf(pitch), cam.position.y + sinf(pitch), cam.position.z + cosf(yaw) * cosf(pitch) };
    const AimFrame aim = Aim_FromCamera(&cam);                                         // the frame the screen's own shot is made from
    uint32_t seed = NetShot_Seed(cl->id, s->tick, 0);
    ShotPlan plan;
    if (Gunfire_Plan(def, &aim, &s->map, spreadDeg, &seed, &plan) == 0) return 0;
    if (s->fxN < NET_FX_MAX_SHOTS) {                                                    // the other players' screens draw the tracers of this shot
        NetFxShot *f = &s->fx[s->fxN++];
        memset(f, 0, sizeof *f);
        f->shooter = cl->id; f->weapon = (uint8_t)def->id; f->n = (uint8_t)(plan.n > NET_FX_MAX_PELLETS ? NET_FX_MAX_PELLETS : plan.n);
        NetFx_SetOrigin(f, plan.origin.x, plan.origin.y, plan.origin.z);
        for (int i = 0; i < f->n; ++i) { NetFx_SetDir(f, i, plan.dir[i].x, plan.dir[i].y, plan.dir[i].z); f->sp[i] = NetShoot_SpeedByte(pcfg, plan.speed[i]); }
    }
    NetShootTarget targets[GVEX_MAX_CREATURES + NET_MAX_PLAYERS];
    const int n = NetServer_ShotTargets(s, cmd->viewLag, targets, GVEX_MAX_CREATURES);
    const int np = NetServer_PlayerTargets(s, cl->id, cmd->viewLag, targets + n);                                       // the creatures and the other players are judged together: the nearest body wins
    NetShootHit hits[GVEX_MAX_CREATURES + NET_MAX_PLAYERS];
    const int nh = NetShoot_Judge(&s->map, &plan, pcfg, def->damage, targets, n + np, hits, GVEX_MAX_CREATURES + NET_MAX_PLAYERS);
    int landed = 0;
    for (int i = 0; i < nh; ++i) {
        if (hits[i].id >= NET_PVP_ID_BASE) {
            const int victim = (int)(hits[i].id - NET_PVP_ID_BASE);
            if (victim >= NET_MAX_PLAYERS) continue;
            const int r = HurtPlayer(s, cl, victim, hits[i].damage, def->knockback);
            if (r > 0) ++landed;
            if (r == 2) *killed += 1;
            continue;
        }
        if (!s->gvex) continue;
        ++landed;
        if (GvexWorld_Damage(s->gvex, hits[i].id, hits[i].damage)) { *killed += 1; continue; }              // (a creature at 0 health is gone)
        GvexWorld_Knock(s->gvex, hits[i].id, cl->player.position.x, cl->player.position.z, def->knockback);    // a small push away from the shooter, once per body per shot (weapons.mdix)
    }
    return landed;
}
#else
int NetServer_ShotTargets(const NetServer *s, uint8_t viewLag, NetShootTarget *out, int max) { (void)s; (void)viewLag; (void)out; (void)max; return 0; }
#endif

// The player's hands for this tick: the fire button works the arsenal (the same timing as the single-player game: a windup, then the blow connects, then a
// cooldown; for a gun, a shot per pull or while held, spending the magazine), RELOAD reloads from the bag, and what the arsenal says happened is judged against the
// creatures as the shooter's screen showed them and does its damage and knockback.
static void RunHands(NetServer *s, NetServerClient *cl, const NetCmd *cmd)
{
    Arsenal *a = &cl->arsenal;
    const WeaponDef *held = Weapon_Def(a->current);
    const bool gun = held->kind == WEAPON_KIND_GUN;
    const bool bagged = gun && held->ammo > AMMO_NONE && held->ammo < AMMO_TYPE_COUNT;           // a kind of rounds that has a bag
    const bool infinite = gun && (cl->cheat & NET_CHEAT_INF_AMMO) != 0;                             // the cheat panel's INFINITE AMMO (docs/cheats.md)
    a->ammo = bagged ? cl->bag[held->ammo] : 0;
    if (infinite) { a->ammo = AMMO_MAX; if (held->magSize > 0) a->mag[a->current] = held->magSize; }
    const float spreadBefore = Arsenal_SpreadDeg(a);                                              // a shot uses the spread from before it heated the gun
    if (gun && (cmd->buttons & NET_BTN_RELOAD)) Arsenal_StartReload(a);                            // (the bag is set just above: a reload draws on it)
    ArsenalEvents ev;
    Arsenal_Update(a, NET_TICK_SECS, (cmd->buttons & NET_BTN_FIRE) != 0, &ev);
    if (bagged && !infinite) cl->bag[held->ammo] = a->ammo;                                         // what the reload took out
    if (infinite && held->magSize > 0) a->mag[a->current] = held->magSize;                          // and what the shot spent comes back
    if (ev.shot && ev.def) {
        ++cl->shotsFired;
        cl->gunNoiseT = ev.def->noiseSecs; cl->gunNoiseM = ev.def->noiseMetres;
#if TOWER_GVEX
        {
            int killed = 0;
            const int bodies = FireGun(s, cl, cmd, ev.def, spreadBefore, &killed);
            cl->shotsHit += (unsigned)bodies;
            if (bodies > 0) { ++cl->hitSeq; if (killed > 0) ++cl->killSeq; }                    // the hit marker
        }
#else
        (void)spreadBefore;
#endif
    } else if (cl->gunNoiseT > 0.0f) cl->gunNoiseT -= NET_TICK_SECS;
#if TOWER_GVEX
    if (!ev.impact || !ev.def) return;
    const Vector3 eye = { cl->player.position.x, cl->player.position.y + cl->player.height * 0.4f, cl->player.position.z };
    uint16_t ids[NET_MAX_MONSTERS];
    const int nc = s->gvex ? NetServer_MeleeTargets(s, cmd->viewLag, eye, cl->player.yaw, ev.def, ids, NET_MAX_MONSTERS) : 0;
    int n = nc, killed = 0;
    for (int i = 0; i < nc; ++i) {
        if (GvexWorld_Damage(s->gvex, ids[i], ev.def->damage)) { ++killed; continue; }          // killed: gone
        GvexWorld_Knock(s->gvex, ids[i], eye.x, eye.z, ev.def->knockback);
    }
    {   // and the other players it reaches (not a teammate, not one who is out)
        uint8_t slots[NET_MAX_PLAYERS];
        const int np = NetServer_MeleePlayers(s, cl->id, cmd->viewLag, eye, cl->player.yaw, ev.def, slots, NET_MAX_PLAYERS);
        for (int i = 0; i < np; ++i) {
            const int r = HurtPlayer(s, cl, slots[i], ev.def->damage, ev.def->knockback);
            if (r > 0) ++n;
            if (r == 2) ++killed;
        }
    }
    if (n > 0) { ++cl->hitSeq; if (killed > 0) ++cl->killSeq; }                                  // the hit marker
    if (n > 0) NetGear_Blows(&cl->arsenal, ev.def->id, 1);                             // a swing that lands wears a melee weapon, and it breaks (single play's rule)
#else
    (void)s; (void)ev;
#endif
}

// A player who is out comes back where the mode says (net_modes.h respawnSecs): at the start, at full health, with nothing but their fists, as a player who has just
// joined. The team stays.
static void Respawn(NetServer *s, NetServerClient *cl)
{
    NetSim_Spawn(&cl->player, s->map.startX, s->map.startZ);
    Arsenal_Init(&cl->arsenal);
    NetVitals_Init(&cl->vit, VitalsConfig_Get());
    memset(cl->bag, 0, sizeof cl->bag);
    cl->gunNoiseT = cl->gunNoiseM = 0.0f;
    cl->outT = 0.0f;
}

// Health comes back, the downed bleed, and a teammate heals: a downed player is being healed while another player of THEIR TEAM who is standing, within the revive range
// (and a step's height), holds USE. In a mode with no downed state a player at 0 health (a creature's blow can do it) is out at once; in one with a respawn, a player
// who has been out long enough comes back.
static void TickVitals(NetServer *s)
{
    const VitalsConfig *vc = VitalsConfig_Get();
    const NetMode *mode = NetModes_Get(s->mode);
    for (int i = 0; i < NET_MAX_PLAYERS; ++i) {
        NetServerClient *cl = &s->c[i];
        if (!cl->used || !cl->welcomed || !cl->started) continue;
        if (!mode->downed && cl->vit.status == NETV_DOWNED) NetVitals_Kill(&cl->vit);
        bool healed = false;
        if (cl->vit.status == NETV_DOWNED) {
            for (int j = 0; j < NET_MAX_PLAYERS && !healed; ++j) {
                const NetServerClient *o = &s->c[j];
                if (j == i || !o->used || !o->welcomed || !o->started || o->team != cl->team || o->vit.status != NETV_ALIVE || !(o->buttons & NET_BTN_USEHELD)) continue;
                const float dx = o->player.position.x - cl->player.position.x, dz = o->player.position.z - cl->player.position.z, dy = o->player.position.y - cl->player.position.y;
                healed = dx * dx + dz * dz <= vc->reviveRange * vc->reviveRange && fabsf(dy) <= 1.5f;
            }
        }
        NetVitals_Tick(&cl->vit, vc, NET_TICK_SECS, healed);
        if (!mode->downed && cl->vit.status == NETV_DOWNED) NetVitals_Kill(&cl->vit);
        if (cl->vit.status == NETV_AUDIENCE && mode->respawnSecs > 0.0f) {
            cl->outT += NET_TICK_SECS;
            if (cl->outT >= mode->respawnSecs) Respawn(s, cl);
        } else cl->outT = 0.0f;
    }
}

void NetServer_Tick(NetServer *s, double nowMs)
{
    s->nowMs = nowMs;
    const uint32_t T = ++s->tick;
    s->fxN = 0;                                                                              // this tick's shots start over
    for (int i = 0; i < NET_MAX_PLAYERS; ++i) {
        NetServerClient *cl = &s->c[i];
        if (!cl->used || !cl->welcomed) continue;
        if (!cl->started && cl->startTick != 0 && T >= cl->startTick) cl->started = true;
        if (!cl->started) continue;
        NetCmd cmd;
        if (TakeCmd(cl, T, &cmd)) {
            cl->lastCmd = cmd; cl->repeats = 0; ++cl->ticksFed;
        } else if (cl->repeats < NET_MAX_REPEAT) {                                           // did not arrive: go on as before, minus one-off presses
            cmd = cl->lastCmd;
            cmd.buttons = (uint16_t)(cmd.buttons & ~(NET_BTN_JUMP | NET_BTN_USE | NET_BTN_SWAP | NET_BTN_LIGHT | NET_BTN_SLIDE | NET_BTN_DIVE | NET_BTN_RELOAD));
            ++cl->repeats; ++cl->ticksRepeated;
        } else {                                                                              // silent for too long: stop, keeping the aim
            cmd = cl->lastCmd; cmd.moveX = 0; cmd.moveY = 0; cmd.buttons = 0;
            ++cl->ticksNeutral;
        }
        cmd = NetVitals_Allow(cmd, cl->vit.status);                                         // a downed player crawls and presses nothing; the audience does neither
        cl->buttons = cmd.buttons;
        NetSim_StepWith(&cl->player, &cmd, &s->map, cl->cheat);                             // under the cheats that are on for this player (none unless the server allows them)
        RunGear(s, cl, &cmd);
        if (cl->vit.status == NETV_ALIVE) NetGear_CollectAmmo(cl->bag, &s->items, cl->player.position);       // rounds on the floor are picked up by walking over them
        RunHands(s, cl, &cmd);
    }
    TickVitals(s);
    PickupPool_Update(&s->items, NET_TICK_SECS);
#if TOWER_GVEX
    NetMonster mons[NET_MAX_MONSTERS];
    const int nMons = StepCreatures(s, mons);
#endif
    NetHistory_Begin(&s->hist, T);                                                          // where everyone is after this tick, for the shots of the next ones
#if TOWER_GVEX
    NetMonHistory_Begin(&s->mhist, T);                                                      // and every creature, as the snapshot below says (millimetres)
    for (int i = 0; i < nMons; ++i) NetMonHistory_Set(&s->mhist, T, mons[i].id, (Vector3){ (float)mons[i].px / 1000.0f, (float)mons[i].py / 1000.0f, (float)mons[i].pz / 1000.0f });
#endif
    for (int i = 0; i < NET_MAX_PLAYERS; ++i) {
        const NetServerClient *cl = &s->c[i];
        if (cl->used && cl->welcomed && cl->started) NetHistory_Set(&s->hist, T, i, cl->player.position, cl->player.yaw);
    }
    for (int i = 0; i < NET_MAX_PLAYERS; ++i) {
        NetServerClient *cl = &s->c[i];
        if (!cl->used || !cl->welcomed) continue;
        NetMsg m; memset(&m, 0, sizeof m);
        m.kind = NET_MSG_SNAPSHOT;
        m.u.snap.serverTick = T; m.u.snap.started = cl->started ? 1 : 0; m.u.snap.margin = cl->margin;
        NetSim_Capture(&cl->player, &m.u.snap.owner);
        {
            const VitalsConfig *vc = VitalsConfig_Get();
            NetOwnerState *o = &m.u.snap.owner;
            o->hp = NetVitals_Hp255(&cl->vit, vc); o->extra = NetVitals_Extra255(&cl->vit, vc); o->status = cl->vit.status;
            o->bleed = NetVitals_Bleed255(&cl->vit, vc); o->heal = NetVitals_Heal255(&cl->vit, vc);
            {   // out in a mode where a player comes back: the share of the time that is left (the bleed byte is not used by anyone who is out)
                const NetMode *md = NetModes_Get(s->mode);
                if (cl->vit.status == NETV_AUDIENCE) {
                    const float left = md->respawnSecs > 0.0f ? (md->respawnSecs - cl->outT) / md->respawnSecs : 0.0f;       // a mode with no respawn: no wait to show
                    o->bleed = left <= 0.0f ? 0 : (left >= 1.0f ? 255 : (uint8_t)lroundf(left * 255.0f));
                }
            }
            NetGear_Wire(&cl->arsenal, o);
            {
                const WeaponDef *hd = Weapon_Def(cl->arsenal.current);
                const bool bagged = hd->kind == WEAPON_KIND_GUN && hd->ammo > AMMO_NONE && hd->ammo < AMMO_TYPE_COUNT;
                const int bag = !bagged ? 0 : ((cl->cheat & NET_CHEAT_INF_AMMO) ? AMMO_MAX : cl->bag[hd->ammo]);
                o->ammo = (uint8_t)(bag < 0 ? 0 : (bag > AMMO_MAX ? AMMO_MAX : bag));
            }
            o->cheat = cl->cheat;
            o->hits = cl->hitSeq; o->kills = cl->killSeq;
            m.u.snap.nItem = (uint8_t)NetGear_ItemsNear(&s->items, cl->player.position, 40.0f, m.u.snap.item, NET_ITEMS_SENT);   // what lies within the 40 m the screen draws, nearest first
        }
        for (int j = 0; j < NET_MAX_PLAYERS; ++j) {
            if (j == i || !s->c[j].used || !s->c[j].welcomed) continue;
            NetRemote *r = &m.u.snap.remote[m.u.snap.nRemote++];
            NetSim_Remote(&s->c[j].player, s->c[j].id, r);
            if (s->c[j].vit.status == NETV_DOWNED) r->flags |= NET_REM_DOWNED;
            else if (s->c[j].vit.status == NETV_AUDIENCE) r->flags |= NET_REM_AUDIENCE;
            r->flags |= (uint8_t)((unsigned)s->c[j].arsenal.current << NET_REM_WEAPON_SHIFT);        // and what they hold, for the others' screens to draw
            r->act = NetServer_Act(&s->c[j].arsenal);                                                // and what their hands are doing
            r->team = s->c[j].team;                                                                  // and whose side they are on
        }
#if TOWER_GVEX
        memcpy(m.u.snap.monster, mons, sizeof(NetMonster) * (size_t)nMons);
        m.u.snap.nMonster = (uint8_t)nMons;
#endif
        Send(&cl->tp, &m, false);
        ++s->snapshotsSent;
        if (s->fxN > 0) {                                                                   // the shots of this tick that were not this player's own (their screen has them already)
            NetMsg fm; memset(&fm, 0, sizeof fm);
            fm.kind = NET_MSG_FX; fm.u.fx.serverTick = T;
            for (int k = 0; k < s->fxN; ++k) if (s->fx[k].shooter != cl->id) fm.u.fx.shot[fm.u.fx.n++] = s->fx[k];
            if (fm.u.fx.n > 0) { Send(&cl->tp, &fm, false); ++s->fxSent; }
        }
    }
}
