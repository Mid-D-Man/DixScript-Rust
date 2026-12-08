// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/testing.md, section "tests/net_gvex_test.c"
// ============================================================================
// Headless test of the creatures in a session (slice S1 of docs/gvex_session.md): a server with its world of creatures, two clients over a link with
// latency, jitter and loss, and what each client is shown. The same ghouls on both screens, where the server has them (a tick or three behind),
// the same looks as the single-player game gives its cylinders, a creature killed on the server gone from both screens, and the wire format of a
// full snapshot. It needs the Flecs object, so it is built by tests/gvex_check.sh (exit 77, SKIP, where that is not possible; its name ends in _test so that run_tests.sh does not build it with a plain line):
//   cc -O1 -std=c99 -DNET_GVEX_HEADLESS_TEST -DTOWER_GVEX=1 -Isrc -Iraylib/src -Ithird_party/flecs tests/net_gvex_test.c src/net/net_wire.c src/net/net_proto.c src/net/net_loopback.c src/net/net_move_sim.c src/net/net_server.c src/net/net_modes.c src/weapons/weapons.c src/net/net_vitals.c src/net/net_gear.c src/weapons/pickups.c src/net/net_vitals_load.c src/config/game_config.c src/config/config_baked.c src/config/mdix_doc.c src/config/mdix_web.c src/projectiles/projectile_config.c src/projectiles/projectile_patterns.c src/flashlight/flashlight.c src/net/net_history.c src/net/net_client.c src/net/net_shoot.c src/net/net_shot.c src/lobby/touch_view.c src/weapons/gunfire_plan.c src/dungeon/dungeon_raycast.c src/gvex/gvex_world.c third_party/flecs/tob_flecs.c src/player/player_controller.c src/dungeon/staircase.c src/dungeon/stair_collision.c src/dungeon/dungeon_generator.c src/dungeon/dungeon_probes.c -lm -lpthread -o net_gvex_test
#ifdef NET_GVEX_HEADLESS_TEST
#include <math.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

#include "config/game_config.h"
#include "dungeon/dungeon_raycast.h"
#include "enemies/enemy_plan.h"
#include "gvex/gvex_world.h"
#include "net/net_client.h"
#include "net/net_loopback.h"
#include "net/net_server.h"
#include "net/net_gear.h"
#include "net/net_vitals.h"
#include "net/net_shoot.h"
#include "lobby/touch_view.h"
#include "net/net_wire.h"
#include "weapons/weapons.h"

void DrawCube(Vector3 p, float w, float h, float l, Color c) { (void)p; (void)w; (void)h; (void)l; (void)c; }
void DrawCylinderEx(Vector3 a, Vector3 b, float r0, float r1, int sides, Color c) { (void)a; (void)b; (void)r0; (void)r1; (void)sides; (void)c; }
bool CheckObstacleCollision(Vector3 pos, float radius) { (void)pos; (void)radius; return false; }

static int g_failures = 0, g_checks = 0;
static void Check(int ok, const char *what) { ++g_checks; printf("  [%s] %s\n", ok ? "pass" : "FAIL", what); if (!ok) ++g_failures; }
static int Near(float a, float b) { return fabsf(a - b) < 0.01f; }

#define TICK_MS (1000.0 / 30.0)
#define FLOOR 3
#define SEED  4242u
static NetServer g_srv;
static NetLoopback g_lb[2];
static NetClient g_cl[2];
static int g_slot[2];
static double g_now, g_nextTick;
static GvexRecord g_hist[4096][GVEX_MAX_CREATURES];       // what the server's world was after each tick (by the server's tick)
static int g_histN[4096];

static int g_sprint[2];                                    // set by the test: the client holds forward and sprint (what the player's fingers would do)
typedef struct { int on, pl, id, towards; float dx, dz, dist; int noRefill; } KeepSpec;
static KeepSpec g_keep;                                    // see Run: the fists tests keep a player standing at a set distance from a creature
static uint16_t g_press[2];                                // set by the test: buttons pressed once (USE, SWAP, DROP): sent in the next command and then cleared
static int g_mode;                                         // set by the test before World(): the game mode of the server (an index into net_modes.h's table; 0 is TEAM)
static int g_pinOn;                                        // the player-against-player tests hold both players where they were put (the server owns the positions)
static Vector3 g_pinPos[2];
static int g_cheatsOn;                                     // set by the test before World(): the server allows the cheat panel's cheats (and says so in its Welcome)
static int g_use[2];                                       // set by the test: the client holds the use button (heals a downed teammate)
static int g_fire[2];                                      // set by the test: the client holds the fire button
static float g_yaw[2];                                     // and which way it looks (radians)
static float g_pitch[2];                                   // and how far up (radians; down is negative)
static float g_move[2];                                    // forward (-1: forward is -y on the stick) or back (1), when the player is not sprinting
static NetCmd Cmd(void *user, uint32_t tick)
{
    (void)tick;
    const int k = (int)((int *)user - g_sprint), sprint = *(int *)user;
    const uint16_t once = g_press[k]; g_press[k] = 0;
    return NetCmd_Make(0, sprint ? 1.0f : g_move[k], g_yaw[k], g_pitch[k], (uint16_t)((sprint ? NET_BTN_SPRINT : 0) | (g_fire[k] ? NET_BTN_FIRE : 0) | (g_use[k] ? NET_BTN_USEHELD : 0) | once));
}

static void World(float latency, float jitter, float loss)
{
    g_now = 1000.0; g_nextTick = g_now + TICK_MS;
    memset(g_histN, 0, sizeof g_histN);
    memset(g_sprint, 0, sizeof g_sprint);
    memset(g_fire, 0, sizeof g_fire);
    memset(g_use, 0, sizeof g_use);
    memset(g_press, 0, sizeof g_press);
    memset(g_yaw, 0, sizeof g_yaw);
    memset(g_pitch, 0, sizeof g_pitch);
    memset(g_move, 0, sizeof g_move);
    memset(&g_keep, 0, sizeof g_keep);
    g_pinOn = 0;
    NetServer_Init(&g_srv, SEED, FLOOR);
    NetServer_SetMode(&g_srv, g_mode);
    g_srv.cheats = g_cheatsOn != 0;
    for (int k = 0; k < 2; ++k) {
        NetLoopback_Init(&g_lb[k], 31u + (uint32_t)k);
        NetLinkCfg cfg = { latency, jitter, loss, 0.0f };
        NetLoopback_SetBoth(&g_lb[k], cfg);
        NetLoopback_Advance(&g_lb[k], g_now);
        g_slot[k] = NetServer_AddClient(&g_srv, NetLoopback_End(&g_lb[k], 1), g_now);
        NetClient_Init(&g_cl[k], NetLoopback_End(&g_lb[k], 0), k == 0 ? "steve" : "brou", g_now);
    }
}
static void Step1ms(void)
{
    g_now += 1.0;
    for (int k = 0; k < 2; ++k) NetLoopback_Advance(&g_lb[k], g_now);
    NetServer_Poll(&g_srv, g_now);
    for (int k = 0; k < 2; ++k) NetClient_Poll(&g_cl[k], g_now);
    if (g_now >= g_nextTick) {
        g_nextTick += TICK_MS;
        NetServer_Tick(&g_srv, g_now);
        if (g_srv.tick < 4096) g_histN[g_srv.tick] = GvexWorld_Records(g_srv.gvex, g_hist[g_srv.tick], GVEX_MAX_CREATURES);
    }
    for (int k = 0; k < 2; ++k) NetClient_Update(&g_cl[k], g_now, Cmd, &g_sprint[k]);
}
// The fists tests keep a player standing a set distance from a creature, at full health, however the creature shoves them (it hurts players now: S2): every 30 ms the
// player is put back (Keep, below) and their health made full again.
static void Keep(void);
static void Run(double ms)
{
    const double end = g_now + ms; double nextKeep = g_now, nextPin = g_now;
    while (g_now < end) {
        if (g_keep.on && g_now >= nextKeep) { Keep(); nextKeep = g_now + 30.0; }
        if (g_pinOn && g_now >= nextPin) { g_srv.c[0].player.position = g_pinPos[0]; g_srv.c[1].player.position = g_pinPos[1]; nextPin = g_now + 30.0; }
        Step1ms();
    }
}
static void Finish(void) { NetServer_Free(&g_srv); }

// A creature (other than skipId) with clear floor to one side of it, and which side: (dx, dz) points from the creature to where a player can stand.
static int FindSideTo(float reachM, int *outId, float *dx, float *dz, int skipId)
{
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int n = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    static const float dirs[4][2] = { { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } };
    for (int i = 0; i < n; ++i) {
        if (rec[i].id == skipId) continue;
        for (int k = 0; k < 4; ++k) {
            int clear = 1;
            for (float d = 0.8f; d <= reachM; d += 0.2f) {
                const float px = rec[i].x + dirs[k][0] * d, pz = rec[i].z + dirs[k][1] * d;
                if (EnemyWalk_Blocked(&g_srv.map, px, pz, 0.7f) || !EnemyWalk_LineOfSight(&g_srv.map, (Vector3){ rec[i].x, 0, rec[i].z }, (Vector3){ px, 0, pz })) { clear = 0; break; }
            }
            if (clear) { *outId = rec[i].id; *dx = dirs[k][0]; *dz = dirs[k][1]; return 1; }
        }
    }
    return 0;
}
static int FindSide(int *outId, float *dx, float *dz, int skipId) { return FindSideTo(3.0f, outId, dx, dz, skipId); }
static int RecOf(int id, GvexRecord *out)
{
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int n = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    for (int i = 0; i < n; ++i) if (rec[i].id == id) { *out = rec[i]; return 1; }
    return 0;
}
// Stands player pl `dist` metres from the creature on the side (dx, dz), looking at it (towards = 1) or away from it (0). The server owns the position, so the test sets it there.
static void Stand(int pl, const GvexRecord *c, float dx, float dz, float dist, int towards)
{
    g_srv.c[pl].player.position = (Vector3){ c->x + dx * dist, c->y, c->z + dz * dist };
    float yaw = towards ? atan2f(-dx, -dz) : atan2f(dx, dz);
    if (yaw < 0.0f) yaw += 6.28318531f;
    g_yaw[pl] = yaw;
}

static void Keep(void)
{
    GvexRecord c;
    if (!RecOf(g_keep.id, &c)) return;
    Stand(g_keep.pl, &c, g_keep.dx, g_keep.dz, g_keep.dist, g_keep.towards);
    if (g_keep.noRefill) return;                                               // (the cheat tests want the player hurt)
    NetVitals *v = &g_srv.c[g_keep.pl].vit;
    v->hp = VitalsConfig_Get()->maxHealth; v->status = NETV_ALIVE; v->extra = VitalsConfig_Get()->maxExtra;
}
static void KillAll(void) { for (int i = 0; i < NET_MAX_MONSTERS; ++i) GvexWorld_Damage(g_srv.gvex, i, 100000.0f); }
#define KEEP(pl, id, dx, dz, dist, towards) (g_keep = (KeepSpec){ 1, (pl), (id), (towards), (dx), (dz), (dist), 0 })
#define KEEPPOS(pl, id, dx, dz, dist, towards) (g_keep = (KeepSpec){ 1, (pl), (id), (towards), (dx), (dz), (dist), 1 })

static const GvexRecord *Hist(uint32_t tick, int id) { if (tick >= 4096) return NULL; for (int i = 0; i < g_histN[tick]; ++i) if (g_hist[tick][i].id == id) return &g_hist[tick][i]; return NULL; }
static const NetMonsterView *View(const NetMonsterView *v, int n, int id) { for (int i = 0; i < n; ++i) if (v[i].id == id) return &v[i]; return NULL; }

// How far a creature's shown position is from where the server had it at the tick the client is showing (the client's own arithmetic, redone from the server's history).
static float ShownError(const NetClient *c, const NetMonsterView *v)
{
    const double est = (double)c->lastServerTick + (g_now - c->lastSnapMs) / TICK_MS;
    const double want = est - (double)NET_INTERP_TICKS;
    uint32_t t0 = (uint32_t)floor(want);
    const GvexRecord *a = Hist(t0, v->id), *b = Hist(t0 + 1, v->id);
    if (!a || !b) return 1e9f;
    const float u = (float)(want - (double)t0);
    return hypotf(v->pos.x - (a->x + (b->x - a->x) * u), v->pos.z - (a->z + (b->z - a->z) * u));
}

// How far the shown facing is from the server's at the tick shown (radians, the short way round; the facing changes slowly, so the nearer record will do).
static float ShownYawError(const NetClient *c, const NetMonsterView *v)
{
    const double want = (double)c->lastServerTick + (g_now - c->lastSnapMs) / TICK_MS - (double)NET_INTERP_TICKS;
    const GvexRecord *a = Hist((uint32_t)floor(want), v->id);
    if (!a) return 1e9f;
    float d = fabsf(v->yaw - a->yaw);
    d = fmodf(d, 6.28318531f);
    return d > 3.14159265f ? 6.28318531f - d : d;
}

// A player who plays as a person does: walks up to the creature, turns to face it, holds fire; the creature fights back (shoves, blows). Over a link with the given latency.
// Returns the creature's health afterwards (0: it died), and says how many of the player's attacks hurt it and what the counters the server keeps said.
typedef struct { float hpAfter; int blows; unsigned hitSeq, killSeq; int playerHp; int playerStatus; unsigned clientHits, clientKills; } DuelResult;
static DuelResult Duel(float latency, float seconds)
{
    DuelResult r; memset(&r, 0, sizeof r);
    World(latency, 4.0f, 0.0f);
    Run(600.0);
    int id = -1; float dx = 0.0f, dz = 0.0f;
    FindSideTo(5.0f, &id, &dx, &dz, -1);
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int nrec = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    for (int i = 0; i < nrec; ++i) if (rec[i].id != id) GvexWorld_Damage(g_srv.gvex, rec[i].id, 100000.0f);
    GvexRecord c; RecOf(id, &c);
    g_srv.c[1].player.position = (Vector3){ c.x + 80.0f, c.y, c.z };
    Stand(0, &c, dx, dz, 5.0f, 1);
    float lastHp = c.health;
    for (int step = 0; step < (int)(seconds * 1000.0f / 30.0f); ++step) {
        GvexRecord cur;
        if (!RecOf(id, &cur)) break;
        const Vector3 me = g_srv.c[0].player.position;
        const float ex = cur.x - me.x, ez = cur.z - me.z, d = sqrtf(ex * ex + ez * ez);
        float yaw = atan2f(ex, ez); if (yaw < 0.0f) yaw += 6.28318531f;
        g_yaw[0] = yaw;
        g_move[0] = d > 1.3f ? -1.0f : 0.0f;                       // forward is -y on the stick
        g_fire[0] = d < 2.4f;
        Run(30.0);
        GvexRecord now;
        if (!RecOf(id, &now)) { ++r.blows; lastHp = 0.0f; break; }
        if (now.health < lastHp - 0.01f) { ++r.blows; lastHp = now.health; }
    }
    g_fire[0] = 0; g_move[0] = 0.0f;
    Run(600.0);                                                      // the last snapshots reach the screen
    GvexRecord fin;
    r.hpAfter = RecOf(id, &fin) ? fin.health : 0.0f;
    r.hitSeq = g_srv.c[0].hitSeq; r.killSeq = g_srv.c[0].killSeq;
    r.playerHp = (int)g_srv.c[0].vit.hp; r.playerStatus = (int)g_srv.c[0].vit.status;
    uint8_t ch, ck; NetClient_HitCounts(&g_cl[0], &ch, &ck); r.clientHits = ch; r.clientKills = ck;
    g_fire[0] = 0; g_move[0] = 0.0f;
    Finish();
    return r;
}

// How far along the line from the shooter a creature has been moved 200 ms after a pistol shot that hurt it, with the pistol's knockback set to `knock`: the creature walks
// toward the shooter either way, so the difference between two values of `knock` is what the knockback did.
// ---- the game modes (docs/modes.md): two players on a clear stretch of floor ---------------------------------------------------------------------------------
static float YawAlong(float dx, float dz) { float yaw = atan2f(dx, dz); if (yaw < 0.0f) yaw += 6.28318531f; return yaw; }       // forward is sin, cos
// Puts the two players `dist` metres apart on a stretch of clear floor, player 0 looking along it at player 1 and player 1 looking back, kills every creature (so none spoils
// it) and holds them there (g_pinOn). The caller runs a while afterwards so the server's history has them there. 0 when the floor has no such stretch.
static int Arena(float dist)
{
    int id; float dx, dz;
    if (!FindSideTo(dist + 2.0f, &id, &dx, &dz, -1)) return 0;
    GvexRecord c; RecOf(id, &c);
    KillAll();
    g_pinPos[0] = (Vector3){ c.x + dx * 1.0f, c.y, c.z + dz * 1.0f };
    g_pinPos[1] = (Vector3){ c.x + dx * (1.0f + dist), c.y, c.z + dz * (1.0f + dist) };
    g_yaw[0] = YawAlong(dx, dz); g_yaw[1] = YawAlong(-dx, -dz);
    g_srv.c[0].player.position = g_pinPos[0]; g_srv.c[1].player.position = g_pinPos[1];
    g_pinOn = 1;
    return 1;
}
// Two spots within 7 m of each other, both on open floor, with a wall between them (so no line of sight). Fills a and b and the yaw that looks from a to b.
static int FindWalled(Vector3 *a, Vector3 *b, float *yawAB)
{
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int n = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    for (int i = 0; i < n; ++i) {
        const Vector3 A = { rec[i].x, rec[i].y, rec[i].z };
        if (EnemyWalk_Blocked(&g_srv.map, A.x, A.z, 0.5f)) continue;
        for (int k = 0; k < 16; ++k) {
            const float ang = (float)k * 0.3926991f;
            for (float d = 2.0f; d <= 7.0f; d += 0.5f) {
                const Vector3 B = { A.x + sinf(ang) * d, A.y, A.z + cosf(ang) * d };
                if (EnemyWalk_Blocked(&g_srv.map, B.x, B.z, 0.5f)) continue;
                if (!EnemyWalk_LineOfSight(&g_srv.map, A, B)) { *a = A; *b = B; *yawAB = YawAlong(sinf(ang), cosf(ang)); return 1; }
            }
        }
    }
    return 0;
}
// Holds the fire button of player pl until `shots` shots have been fired, then lets go.
static void Pull(int pl, unsigned shots)
{
    const unsigned want = g_srv.c[pl].shotsFired + shots;
    g_fire[pl] = 1;
    for (int ms = 0; ms < 8000 && g_srv.c[pl].shotsFired < want; ++ms) Run(1.0);
    g_fire[pl] = 0;
}
static void ArmPistol(int pl) { Arsenal_Give(&g_srv.c[pl].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[pl].arsenal, WEAPON_PISTOL, 12); g_srv.c[pl].bag[AMMO_PISTOL] = 40; g_srv.c[pl].arsenal.current = WEAPON_PISTOL; }

static float AfterShot(float knock, int *hurt)
{
    WeaponDef defs[WEAPON_COUNT];
    for (int i = 0; i < WEAPON_COUNT; ++i) defs[i] = *Weapon_Def((WeaponId)i);
    defs[WEAPON_PISTOL].knockback = knock;
    Weapons_SetDefs(defs);
    World(30.0f, 0.0f, 0.0f);
    Run(600.0);
    int id = -1; float dx = 0.0f, dz = 0.0f;
    FindSideTo(5.0f, &id, &dx, &dz, -1);
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int nrec = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    for (int i = 0; i < nrec; ++i) if (rec[i].id != id) GvexWorld_Damage(g_srv.gvex, rec[i].id, 100000.0f);
    GvexRecord c; RecOf(id, &c);
    g_srv.c[1].player.position = (Vector3){ c.x + 80.0f, c.y, c.z };
    Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
    g_srv.c[0].bag[AMMO_PISTOL] = 30;
    Stand(0, &c, dx, dz, 4.0f, 1);
    Run(500.0);
    RecOf(id, &c);
    const Vector3 me = g_srv.c[0].player.position;
    const float ux = (c.x - me.x), uz = (c.z - me.z), ul = hypotf(ux, uz);
    const unsigned hits0 = g_srv.c[0].shotsHit;
    g_fire[0] = 1;                                                            // the shot: one pull, and look the moment it has landed (the creature walks back to where it stands a moment later)
    for (int ms = 0; ms < 600 && g_srv.c[0].shotsHit == hits0; ++ms) Run(1.0);
    g_fire[0] = 0;
    GvexRecord after; RecOf(id, &after);
    *hurt = g_srv.c[0].shotsHit == hits0 + 1;
    const float along = ((after.x - me.x) * ux + (after.z - me.z) * uz) / ul;        // how far it is from the shooter, along the line to where it was
    Finish();
    return along;
}

int main(void)
{
    GameConfig_LoadBaked();                      // the hands' numbers, as the server program installs them
    printf("the wire format\n");
    {
        NetMsg m; memset(&m, 0, sizeof m);
        m.kind = NET_MSG_SNAPSHOT; m.u.snap.serverTick = 77; m.u.snap.started = 1; m.u.snap.nRemote = 3; m.u.snap.nMonster = NET_MAX_MONSTERS;
        for (int i = 0; i < 3; ++i) m.u.snap.remote[i].id = (uint8_t)(i + 1);
        for (int i = 0; i < NET_MAX_MONSTERS; ++i)
            m.u.snap.monster[i] = (NetMonster){ (uint16_t)(1000 + i), 0, NET_MON_FLAGS(i % 3, (i / 3) % 3), -12345 + i, i, 987654 - i, (uint16_t)(65535 - i), (uint8_t)(255 - i) };
        uint8_t buf[NET_MTU];
        const size_t n = NetProto_Encode(&m, buf, sizeof buf);
        NetMsg back;
        Check(n > 0 && n < NET_MTU && NetProto_Decode(buf, n, &back), "a snapshot with 3 other players and 32 creatures fits in a datagram and decodes");
        int same = back.u.snap.nMonster == NET_MAX_MONSTERS;
        for (int i = 0; same && i < NET_MAX_MONSTERS; ++i) {
            const NetMonster *x = &back.u.snap.monster[i], *y = &m.u.snap.monster[i];
            same = x->id == y->id && x->kind == y->kind && x->flags == y->flags && x->px == y->px && x->py == y->py && x->pz == y->pz && x->yaw == y->yaw && x->health == y->health;
        }
        Check(same, "and every creature comes back exactly as it went");
        printf("  (that snapshot is %zu bytes of the %d a datagram may hold)\n", n, NET_MTU);
        NetMsg none; memset(&none, 0, sizeof none); none.kind = NET_MSG_SNAPSHOT;
        const size_t n0 = NetProto_Encode(&none, buf, sizeof buf);
        Check(n0 > 0, "(an empty snapshot encodes)");
        Check(n - n0 == 3u * 20u + 19u * NET_MAX_MONSTERS, "a creature costs 19 bytes and another player 20 (with what their hands are doing, and their team)");

        NetMsg bad = m;
        bad.u.snap.nMonster = 1; bad.u.snap.monster[0].kind = NET_MON_KINDS;
        size_t nb = NetProto_Encode(&bad, buf, sizeof buf);
        Check(nb > 0 && !NetProto_Decode(buf, nb, &back), "a creature of a kind that does not exist is refused");
        bad.u.snap.monster[0].kind = 0; bad.u.snap.monster[0].flags = 3;                 // state 3: nothing
        nb = NetProto_Encode(&bad, buf, sizeof buf);
        Check(nb > 0 && !NetProto_Decode(buf, nb, &back), "a creature in a state that does not exist is refused");
        bad.u.snap.monster[0].flags = 0x10;
        nb = NetProto_Encode(&bad, buf, sizeof buf);
        Check(nb > 0 && !NetProto_Decode(buf, nb, &back), "and one with stray flag bits");
        bad.u.snap.nMonster = NET_MAX_MONSTERS + 1;
        Check(NetProto_Encode(&bad, buf, sizeof buf) == 0, "more creatures than a snapshot may carry cannot be encoded");
        const size_t full = NetProto_Encode(&m, buf, sizeof buf);
        buf[full - 1 - 19u * (NET_MAX_MONSTERS) + 18u] = 0;                                // (a touch of garbage in the middle must not crash the decoder)
        NetProto_Decode(buf, full, &back);
        Check(!NetProto_Decode(buf, full - 5, &back), "a snapshot cut short is refused");
    }

    printf("the same ghouls on both screens\n");
    {
        World(40.0f, 10.0f, 0.0f);
        Run(1500.0);
        EnemySpawn plan[GVEX_MAX_CREATURES];
        const int want = EnemyPlan_Spawns(&g_srv.map, FLOOR, plan, GVEX_MAX_CREATURES);
        NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
        const int na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS), nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
        Check(want == 6 + 2 * FLOOR && na == want && nb == want, "both clients are shown every creature the floor has (6 + 2 * floor)");
        int placed = 1, kinds = 1;
        for (int i = 0; i < want; ++i) {
            const NetMonsterView *a = View(va, na, i), *b = View(vb, nb, i);
            placed &= a && b && hypotf(a->pos.x - plan[i].x, a->pos.z - plan[i].z) < 0.002f && hypotf(b->pos.x - plan[i].x, b->pos.z - plan[i].z) < 0.002f;
            kinds &= a && b && a->kind == GVEX_KIND_GHOUL && a->state == GVEX_STATE_IDLE && a->variant == b->variant && a->health > 0.99f;
        }
        Check(placed, "each where the single-player game would put its cylinder enemy on that floor (the same seed on every machine)");
        Check(kinds, "all idle Ghouls at full health, with the same grade on both screens");
        Check(g_cl[0].floorSeed == SEED && g_cl[0].map.seed == g_srv.map.seed && EnemyHash32(g_cl[0].map.seed + 5u * 0x9e3779b1U) == plan[5].hash,
              "and a client can work out a creature's looks itself: its hash is the floor's seed (the map the client made, the server's) and the id");
        Finish();
    }

    printf("they chase, and both screens follow\n");
    {
        World(40.0f, 10.0f, 0.0f);
        Run(600.0);
        const GvexRecord *r0 = Hist(g_srv.tick, 0);
        const GvexRecord g0 = *r0;
        // put player 0 in clear view of ghoul 0, a few metres away (the server's player: the clients' own predictions are corrected to it)
        float sx = 0, sz = 0; int found = 0;
        for (int tz = 1; tz < g_srv.map.h - 1 && !found; ++tz)
            for (int tx = 1; tx < g_srv.map.w - 1 && !found; ++tx) {
                const float px = (float)tx * TILE_SIZE, pz = (float)tz * TILE_SIZE, d = hypotf(px - g0.x, pz - g0.z);
                if (d < 7.0f || d > 10.0f || EnemyWalk_Blocked(&g_srv.map, px, pz, 0.5f)) continue;
                if (!EnemyWalk_LineOfSight(&g_srv.map, (Vector3){ g0.x, 0, g0.z }, (Vector3){ px, 0, pz })) continue;
                sx = px; sz = pz; found = 1;
            }
        Check(found, "(a spot in clear view of ghoul 0 was found)");
        g_srv.c[g_slot[0]].player.position.x = sx; g_srv.c[g_slot[0]].player.position.z = sz;
        {   // a player who has not started the game is nobody to the creatures: nothing wakes while it stands in clear view
            const uint32_t startTick = g_srv.c[g_slot[0]].startTick;                // the server starts a player at its start tick; hold that back for a while
            g_srv.c[g_slot[0]].started = false; g_srv.c[g_slot[0]].startTick = 0xFFFFFFFFu;          // (0 would be set again by the next command)
            Run(300.0);
            Check(Hist(g_srv.tick, 0)->state == GVEX_STATE_IDLE, "a player who has not started is not noticed, though it stands in clear view");
            g_srv.c[g_slot[0]].started = true; g_srv.c[g_slot[0]].startTick = startTick;
        }
        int stateOk = 1, stateSamples = 0;
        for (int ms = 0; ms < 300; ++ms) {                                          // the wake-up, sampled every millisecond: the state shown is the later snapshot's
            Step1ms();
            NetMonsterView q[NET_MAX_MONSTERS];
            const int nq = NetClient_MonsterViews(&g_cl[0], g_now, q, NET_MAX_MONSTERS);
            const NetMonsterView *x = View(q, nq, 0);
            const double want = (double)g_cl[0].lastServerTick + (g_now - g_cl[0].lastSnapMs) / TICK_MS - (double)NET_INTERP_TICKS;
            const GvexRecord *later = Hist((uint32_t)floor(want) + 1, 0), *earlier = Hist((uint32_t)floor(want), 0);
            if (x && later && earlier && later->state != earlier->state) { ++stateSamples; stateOk &= x->state == later->state; }
        }
        Check(stateSamples > 0 && stateOk, "while it changes from idle to chasing, each screen shows the later snapshot's state in between (as the other players' flags are)");
        NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
        int na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS), nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
        const NetMonsterView *a = View(va, na, 0), *b = View(vb, nb, 0);
        Check(a && b && a->state != GVEX_STATE_IDLE && b->state != GVEX_STATE_IDLE, "the ghoul that saw a player is shown chasing (or attacking) on both screens");
        float worstA = 0, worstB = 0, apart = 0, worstYaw = 0; int samples = 0, others = 1;
        for (int i = 0; i < 90; ++i) {                                              // three seconds, sampled every tick
            Run(TICK_MS);
            na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS); nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
            for (int id = 0; id < 8; ++id) {
                const NetMonsterView *x = View(va, na, id), *y = View(vb, nb, id);
                if (!x || !y) { others = 0; continue; }
                const float ea = ShownError(&g_cl[0], x), eb = ShownError(&g_cl[1], y);
                if (ea < 1e8f && ea > worstA) worstA = ea;
                if (eb < 1e8f && eb > worstB) worstB = eb;
                if (id == 0) { const float ey = ShownYawError(&g_cl[0], x); if (ey < 1e8f && ey > worstYaw) worstYaw = ey; }
                const float d = hypotf(x->pos.x - y->pos.x, x->pos.z - y->pos.z);
                if (d > apart) apart = d;
                ++samples;
            }
        }
        Check(samples > 600 && others, "every creature is on both screens at every sample");
        Check(worstA < 0.03f && worstB < 0.03f, "each screen shows each creature where the server had it at the tick it is showing (the interpolation, redone from the server's history)");
        Check(worstYaw < 0.1f, "and the chasing ghoul is shown facing the way the server has it (to within 0.1 rad)");
        Check(apart < 0.35f, "and the two screens agree with each other to within a third of a metre (they are a few milliseconds apart in time)");
        const GvexRecord *now0 = Hist(g_srv.tick, 0);
        Check(hypotf(now0->x - g0.x, now0->z - g0.z) > 1.0f, "(ghoul 0 really did walk at the players)");
        Finish();
    }

    printf("noise reaches the creatures\n");
    {
        // the server feeds each started player's noise (PlayerNoise) to the creatures: a player standing out of sight 6 m from a ghoul is not heard (3 m),
        // the same player sprinting is (20 m), through the wall between them
        float hx = 0, hz = 0; int found = 0;
        World(40.0f, 10.0f, 0.0f);
        Run(600.0);
        const GvexRecord g0 = *Hist(g_srv.tick, 0);
        for (int tz = 1; tz < g_srv.map.h - 1 && !found; ++tz)
            for (int tx = 1; tx < g_srv.map.w - 1 && !found; ++tx) {
                const float px = (float)tx * TILE_SIZE, pz = (float)tz * TILE_SIZE, d = hypotf(px - g0.x, pz - g0.z);
                if (d < 6.0f || d > 9.0f || EnemyWalk_Blocked(&g_srv.map, px, pz, 0.5f)) continue;
                if (EnemyWalk_LineOfSight(&g_srv.map, (Vector3){ g0.x, 0, g0.z }, (Vector3){ px, 0, pz })) continue;
                hx = px; hz = pz; found = 1;
            }
        Check(found, "(a spot 6 to 9 m from ghoul 0 with a wall between was found)");
        g_srv.c[g_slot[0]].player.position.x = hx; g_srv.c[g_slot[0]].player.position.z = hz;
        Run(500.0);
        const GvexRecord *quiet = Hist(g_srv.tick, 0);
        Check(quiet->state == GVEX_STATE_IDLE, "standing there, silent, it is not heard");
        Finish();
        World(40.0f, 10.0f, 0.0f);
        Run(600.0);
        g_srv.c[g_slot[0]].player.position.x = hx; g_srv.c[g_slot[0]].player.position.z = hz;
        int heard = 0;
        g_sprint[0] = 1;                                                                // the client holds forward and sprint
        for (int i = 0; i < 30 && !heard; ++i) { Run(TICK_MS); heard = Hist(g_srv.tick, 0)->state != GVEX_STATE_IDLE; }
        Check(heard, "while sprinting (noise 20 m) it is heard through the wall and wakes");
        Finish();
    }

    printf("a bad link\n");
    {
        World(80.0f, 40.0f, 0.10f);
        Run(600.0);
        const GvexRecord g0 = *Hist(g_srv.tick, 1);
        float sx = g0.x + 6.0f, sz = g0.z;
        g_srv.c[g_slot[1]].player.position.x = sx; g_srv.c[g_slot[1]].player.position.z = sz;
        float worst = 0; int samples = 0, shown = 1;
        for (int i = 0; i < 150; ++i) {
            Run(TICK_MS);
            NetMonsterView v[NET_MAX_MONSTERS];
            const int n = NetClient_MonsterViews(&g_cl[0], g_now, v, NET_MAX_MONSTERS);
            if (n != 6 + 2 * FLOOR) shown = 0;
            for (int k = 0; k < n; ++k) { const float e = ShownError(&g_cl[0], &v[k]); if (e < 1e8f) { if (e > worst) worst = e; ++samples; } }
        }
        Check(shown, "with 80 ms latency, 40 ms jitter and 10% loss every creature is still on the screen at every sample");
        Check(samples > 1000 && worst < 0.6f, "and none is more than 0.6 m from where the server had it at the tick shown (a lost snapshot is a longer straight line)");
        Finish();
    }

    printf("killed on the server\n");
    {
        World(40.0f, 10.0f, 0.0f);
        Run(800.0);
        const int n0 = GvexWorld_Count(g_srv.gvex);
        Check(GvexWorld_Damage(g_srv.gvex, 2, 1000.0f), "(creature 2 is killed on the server)");
        Run(150.0);
        {
            NetMonsterView q[NET_MAX_MONSTERS];
            const int nq = NetClient_MonsterViews(&g_cl[0], g_now, q, NET_MAX_MONSTERS);
            Check(!View(q, nq, 2), "it is gone from the screen within 150 ms of the kill: a creature the server no longer lists is not kept for the interpolation delay");
        }
        Run(250.0);
        NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
        const int na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS), nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
        Check(na == n0 - 1 && nb == n0 - 1 && !View(va, na, 2) && !View(vb, nb, 2), "it is gone from both screens");
        Check(View(va, na, 1) && View(va, na, 3) && View(vb, nb, 1) && View(vb, nb, 3), "and the creatures with the ids on either side of it are still there");
        Finish();
    }

    printf("fists: the server runs the players' hands\n");
    {
        const WeaponDef *hands = Weapon_Def(WEAPON_HANDS);
        Check(hands->damage > 0.0f && hands->reach > 0.0f && hands->cooldown > 0.0f && hands->kind == WEAPON_KIND_UNARMED, "(set up: the baked config gives the hands a punch)");
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        int id = -1; float dx = 0.0f, dz = 0.0f;
        Check(FindSide(&id, &dx, &dz, -1), "(set up: a creature with clear floor to one side was found)");
        GvexRecord c;
        RecOf(id, &c);
        const float maxHp = c.maxHealth;
        const GvexRecord start = c;
        Check(Arsenal_OwnedCount(&g_srv.c[0].arsenal) == 1 && g_srv.c[0].arsenal.current == WEAPON_HANDS && Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 0 && g_srv.c[1].arsenal.current == WEAPON_HANDS, "a player in a session starts with their hands and nothing else, in hand");
        Stand(0, &c, dx, dz, 1.2f, 1);
        KEEP(0, id, dx, dz, 1.2f, 1);
        Run(1500.0);
        RecOf(id, &c);
        Check(c.health == maxHp, "a player standing in front of a creature, not firing, does it no harm (1.5 s)");

        g_fire[0] = 1; Run(2000.0); g_fire[0] = 0; Run(500.0);
        Check(RecOf(id, &c), "(it is still alive after five blows or so)");
        const float lost = maxHp - c.health, blows = lost / hands->damage;
        Check(fabsf(blows - roundf(blows)) < 1e-3f && blows >= 4.0f && blows <= 5.0f, "holding fire for two seconds: four or five blows landed, each the hands' damage, and no blow in between (a blow every 0.45 s, the first after its windup)");
        {
            NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
            const int na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS), nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
            const NetMonsterView *a = View(va, na, id), *b = View(vb, nb, id);
            Check(a && b && fabsf(a->health - c.health / maxHp) < 0.008f && fabsf(b->health - c.health / maxHp) < 0.008f, "the puncher's screen and the other player's both show the creature with the health the server left it");
            Check(a && b && hypotf(a->pos.x - c.x, a->pos.z - c.z) < 1.0f, "and it is still where the punches left it (knocked back and closing in, not thrown away)");
            const float drift = hypotf(c.x - start.x, c.z - start.z);
            Check(drift > 0.8f && drift < 3.0f, "the blows pushed it along (about 0.4 m a blow, from where it stood: 0.8 to 3 m after four or five of them)");
            Vector3 hp3;
            Check(NetMonHistory_PosAt(&g_srv.mhist, g_srv.tick, id, &hp3) && fabsf(hp3.x - c.x) < 0.002f && fabsf(hp3.z - c.z) < 0.002f, "the server's history of the creature has where it is (to the millimetre the snapshot carries)");
        }

        g_fire[0] = 1;
        int gone = 0;
        for (int i = 0; i < 80 && !gone; ++i) { Run(100.0); gone = !RecOf(id, &c); }
        g_fire[0] = 0;
        Check(gone, "held on, the creature dies (it has 100 health: ten blows)");
        Run(300.0);
        {
            NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
            const int na = NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS), nb = NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS);
            Check(!View(va, na, id) && !View(vb, nb, id) && na == GvexWorld_Count(g_srv.gvex) && nb == na, "and it is gone from both screens, the others still there");
        }
        Finish();

        // behind the player, close enough to be in reach but not in the arc: nothing
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        Check(FindSide(&id, &dx, &dz, -1), "(set up again)");
        RecOf(id, &c);
        Stand(0, &c, dx, dz, 1.7f, 0);
        KEEP(0, id, dx, dz, 1.7f, 0);
        g_fire[0] = 1; Run(1500.0); g_fire[0] = 0; Run(200.0);
        GvexRecord c2;
        Check(RecOf(id, &c2) && c2.health == maxHp, "a creature 1.7 m behind a player who is punching the other way is not hit");
        Finish();

        // nobody firing: a player can walk through a crowd of creatures and the hands do nothing (the arsenal only works on the fire button)
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        g_sprint[0] = 1; Run(3000.0);
        int whole = 1; GvexRecord all[GVEX_MAX_CREATURES]; const int n = GvexWorld_Records(g_srv.gvex, all, GVEX_MAX_CREATURES);
        for (int i = 0; i < n; ++i) whole &= all[i].health == all[i].maxHealth;
        Check(whole, "a player sprinting about for three seconds without the fire button hurts nobody");
        Finish();
    }

    printf("fists are judged where the puncher saw the creature\n");
    {
        World(30.0f, 4.0f, 0.0f);
        Run(2500.0);
        int id = -1; float dx = 0.0f, dz = 0.0f;
        Check(FindSide(&id, &dx, &dz, -1), "(set up: a creature with clear floor to one side was found)");
        GvexRecord c;
        RecOf(id, &c);
        const WeaponDef *hands = Weapon_Def(WEAPON_HANDS);
        const Vector3 P = { c.x, c.y, c.z };
        const Vector3 farX = { P.x + 12.0f, P.y, P.z }, farZ = { P.x, P.y, P.z + 12.0f };
        const uint32_t T = g_srv.tick;
        Check(T >= 60, "(set up: the server has run long enough to have history to rewind into)");
        for (uint32_t t = T - 40; t < T; ++t) {                               // far along z until 21 ticks ago, far along x until 8 ago, here since
            NetMonHistory_Begin(&g_srv.mhist, t);
            NetMonHistory_Set(&g_srv.mhist, t, id, t < T - 20 ? farZ : (t < T - 7 ? farX : P));
        }
        const float yaw = atan2f(-dx, -dz);                                   // looking at the creature from one metre away on its side
        const Vector3 nearP = { P.x + dx, P.y + 1.0f, P.z + dz };
        const Vector3 nearFarX = { farX.x + dx, farX.y + 1.0f, farX.z + dz };
        uint16_t ids[8];
        Check(NetServer_MeleeTargets(&g_srv, 0, nearP, yaw, hands, ids, 8) == 1 && ids[0] == id, "with no lag the creature is judged where it is now (there is no frame for this tick)");
        Check(NetServer_MeleeTargets(&g_srv, 3, nearP, yaw, hands, ids, 8) == 1, "a lag of 3 ticks: it was here then too: hit");
        Check(NetServer_MeleeTargets(&g_srv, 10, nearP, yaw, hands, ids, 8) == 0, "a lag of 10 ticks: it was 12 m away then, and the screen showed it there: miss");
        Check(NetServer_MeleeTargets(&g_srv, 10, nearFarX, yaw, hands, ids, 8) == 1 && ids[0] == id, "a puncher whose screen showed it 12 m along x ten ticks ago and who swung at it there: hit, though it is not there now");
        Check(NetServer_MeleeTargets(&g_srv, 0, nearFarX, yaw, hands, ids, 8) == 0, "(the same swing with no lag misses: the rewind is what makes it land)");
        Check(NetServer_MeleeTargets(&g_srv, 30, nearFarX, yaw, hands, ids, 8) == 1, "a lag of 30 is held to NET_REWIND_MAX (20 ticks): it is judged at 20 ticks ago (along x), not at 30 (along z)");
        Check(NetServer_MeleeTargets(&g_srv, 255, nearFarX, yaw, hands, ids, 8) == 1, "and a lag of 255 is the same: a cheat or a bad link gets no further back");
        const Vector3 farther = { P.x + dx * 1.7f, P.y + 1.0f, P.z + dz * 1.7f };        // 1.7 m from its centre: its surface is over half a metre away at any size
        Check(NetServer_MeleeTargets(&g_srv, 3, farther, yaw, hands, ids, 8) == 1, "(from 1.7 m, looking at it: hit)");
        Check(NetServer_MeleeTargets(&g_srv, 3, farther, yaw + 3.14159265f, hands, ids, 8) == 0, "and looking the other way from there: miss"); 
        Check(NetServer_MeleeTargets(&g_srv, 3, nearP, yaw, hands, ids, 0) == 0 && NetServer_MeleeTargets(&g_srv, 3, nearP, yaw, NULL, ids, 8) == 0 && NetServer_MeleeTargets(&g_srv, 3, nearP, yaw, hands, NULL, 8) == 0, "no room for results, no weapon, or nowhere to write: nothing, and no crash");
        Check(GvexWorld_Damage(g_srv.gvex, id, 10000.0f) && NetServer_MeleeTargets(&g_srv, 3, nearP, yaw, hands, ids, 8) == 0, "a creature that has died since is not a target, however far back the puncher's screen shows it alive");
        Finish();
    }

    printf("players take blows: health, extra health, being downed\n");
    {
        const VitalsConfig *vc = VitalsConfig_Get();
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        Check(g_srv.c[0].vit.status == NETV_ALIVE && g_cl[0].vit.status == 0 && g_cl[0].vit.hp == 255 && g_cl[0].vit.extra == 0, "a player starts standing at full health with no extra health, and says so to their own screen");

        // what the server says reaches the screen: set by hand, checked after the round trip
        NetVitals_GiveExtra(&g_srv.c[0].vit, vc, 25.0f);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 40.0f);                          // 25 off the extra health, 15 off the health
        Run(300.0);
        Check(g_cl[0].vit.hp == NetVitals_Hp255(&g_srv.c[0].vit, vc) && g_cl[0].vit.extra == 0 && g_cl[0].vit.hp > 200 && g_cl[0].vit.hp < 255, "the player's own screen has the health the server left them with (85 of 100), and none of the extra health");
        Check(g_cl[1].vit.hp == 255, "and the other player's screen has its own");
        Run(7000.0);
        Check(g_srv.c[0].vit.hp > 85.0f && abs((int)g_cl[0].vit.hp - (int)NetVitals_Hp255(&g_srv.c[0].vit, vc)) <= 10, "after the wait, the health comes back, and the screen follows it (to within a snapshot's worth: it is still coming back)");
        Run(6000.0);
        Check(g_srv.c[0].vit.hp == vc->maxHealth && g_cl[0].vit.hp == 255, "all the way to full");
        Finish();

        // a creature's blow: the extra health goes first
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        int id = -1; float dx = 0.0f, dz = 0.0f;
        Check(FindSide(&id, &dx, &dz, -1), "(set up: a creature with clear floor to one side was found)");
        GvexRecord c; RecOf(id, &c);
        NetVitals_GiveExtra(&g_srv.c[0].vit, vc, 30.0f);
        Stand(0, &c, dx, dz, 1.2f, 1);
        const Vector3 startPos = g_srv.c[0].player.position;
        float hpAt = -1.0f, extraAt = -1.0f;
        for (int i = 0; i < 60 && hpAt < 0.0f; ++i) {
            Run(50.0);
            if (g_srv.c[0].vit.extra < 30.0f || g_srv.c[0].vit.hp < vc->maxHealth) { hpAt = g_srv.c[0].vit.hp; extraAt = g_srv.c[0].vit.extra; }
        }
        Check(hpAt == vc->maxHealth && extraAt == 15.0f, "a ghoul's first blow (15) comes out of the 30 extra health: health untouched, extra health 15");
        Run(300.0);
        const float moved = hypotf(g_srv.c[0].player.position.x - startPos.x, g_srv.c[0].player.position.z - startPos.z);
        Check(moved > 0.4f, "and it shoves the player away from it (at least 0.4 m in the next third of a second)");
        Check(g_cl[0].vit.extra > 0 && g_cl[0].vit.extra < 255 && g_cl[0].vit.hp == 255, "the screen shows the extra health that is left and the health still full");
        Finish();

        // downed: the health goes to 0
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 95.0f);                          // 5 health left
        Stand(0, &c, dx, dz, 1.2f, 1);
        int down = 0;
        for (int i = 0; i < 80 && !down; ++i) { Run(50.0); down = g_srv.c[0].vit.status == NETV_DOWNED; }
        Check(down && g_srv.c[0].vit.hp == 0.0f, "a ghoul's blow on a player with 5 health downs them: 0 health, downed");
        Run(300.0);
        Check(g_cl[0].vit.status == 1 && g_cl[0].vit.hp == 0 && g_cl[0].vit.bleed > 200, "their own screen says so, with nearly all of the bleed-out time left");
        Check(NetClient_RemoteFlags(&g_cl[1], 0) & NET_REM_DOWNED, "and the other player's screen shows them as downed");
        Check(!(NetClient_RemoteFlags(&g_cl[1], 0) & NET_REM_AUDIENCE) && !(NetClient_RemoteFlags(&g_cl[0], 1) & (NET_REM_DOWNED | NET_REM_AUDIENCE)), "(not in the audience, and the other player is still standing)");
        // downed players crawl: sprinting about for a second moves them a little
        const Vector3 before = g_srv.c[0].player.position;
        const unsigned corr0 = g_cl[0].corrections, hard0 = g_cl[0].hardSnaps;
        g_sprint[0] = 1; Run(1000.0); g_sprint[0] = 0;
        Check(g_cl[0].corrections - corr0 < 12 && g_cl[0].hardSnaps == hard0, "the player's own screen crawled the same way: hardly a correction, and no hard snap, in that second (it did not run ahead and get pulled back)");
        const float crawled = hypotf(g_srv.c[0].player.position.x - before.x, g_srv.c[0].player.position.z - before.z);
        Check(crawled < 1.8f, "a downed player holding sprint and forward for a second crawls (under 1.8 m; a sprint is over 7 m a second)");
        Check(g_srv.c[0].buttons == 0, "and the server took every button out of their command");
        {   // a hacked client that does not hold itself to the crawl: the server holds it
            const Vector3 b2 = g_srv.c[0].player.position;
            g_sprint[0] = 1; g_fire[0] = 1;
            for (int i = 0; i < 33; ++i) { g_cl[0].vit.status = 0; Run(30.0); }          // the client insists it is standing
            g_sprint[0] = 0; g_fire[0] = 0;
            Check(hypotf(g_srv.c[0].player.position.x - b2.x, g_srv.c[0].player.position.z - b2.z) < 1.8f && g_srv.c[0].buttons == 0, "and a client that insists it is standing and sends the full sprint is held to the crawl by the server too, with no buttons");
        }
        Check(hypotf(g_cl[0].player.position.x - g_srv.c[0].player.position.x, g_cl[0].player.position.z - g_srv.c[0].player.position.z) < 1.0f, "and the player's own screen crawled the same way (predicted within a metre of the server, not a sprint ahead of it)");
        // the ghoul that downed them goes for the one who is standing, not the one on the floor
        float lost = g_srv.c[0].vit.bleed;
        Check(g_srv.c[0].vit.status == NETV_DOWNED && lost < vc->bleedSecs && lost > vc->bleedSecs - 3.0f, "(they are bleeding: about two seconds gone)");

        // a teammate within reach who holds use heals them (with the creatures gone: the one that downed them would be after the teammate)
        KillAll();
        g_srv.c[1].player.position = (Vector3){ g_srv.c[0].player.position.x + 1.0f, g_srv.c[0].player.position.y, g_srv.c[0].player.position.z };
        uint8_t healId = 99;
        Run(200.0);
        Check(NetClient_NearestDowned(&g_cl[1], g_now, vc->reviveRange, &healId) && healId == 0, "the teammate's screen finds the downed player within reach (the prompt to hold use)");
        Check(!NetClient_NearestDowned(&g_cl[0], g_now, vc->reviveRange, &healId), "and the downed player's own screen finds nobody (the other one is not downed)");
        Run(1500.0);
        Check(g_srv.c[0].vit.heal == 0.0f, "(not healing before use is held)");
        g_use[1] = 1; Run(1500.0);
        Check(g_srv.c[0].vit.status == NETV_DOWNED && g_srv.c[0].vit.heal > 1.0f && g_srv.c[0].vit.heal < 2.2f, "holding use for 1.5 s: 1.5 s of healing done (of 3)");
        Check(g_cl[0].vit.heal > 100 && g_cl[0].vit.heal < 160, "and the downed player's screen shows the progress, about half");
        g_use[1] = 0; Run(600.0);
        Check(g_srv.c[0].vit.heal < 1.0f, "letting go loses the progress at twice the rate");
        g_use[1] = 1; Run(4000.0); g_use[1] = 0;
        Check(g_srv.c[0].vit.status == NETV_ALIVE && g_srv.c[0].vit.hp >= vc->maxHealth * vc->reviveHealth - 1.0f, "held for long enough: the player is up again, with about 35% of the health");
        Run(300.0);
        Check(g_cl[0].vit.status == 0 && !(NetClient_RemoteFlags(&g_cl[1], 0) & NET_REM_DOWNED), "and both screens say so");
        Finish();

        // a teammate too far away does not heal
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 1000.0f);
        g_srv.c[1].player.position = (Vector3){ g_srv.c[0].player.position.x + 4.0f, g_srv.c[0].player.position.y, g_srv.c[0].player.position.z };
        g_use[1] = 1; Run(4000.0); g_use[1] = 0;
        Check(g_srv.c[0].vit.status == NETV_DOWNED && g_srv.c[0].vit.heal == 0.0f, "a teammate 4 m away holding use for four seconds heals nothing (the range is 2 m)");
        uint8_t farId = 99;
        Check(!NetClient_NearestDowned(&g_cl[1], g_now, vc->reviveRange, &farId) && NetClient_NearestDowned(&g_cl[1], g_now, 6.0f, &farId) && farId == 0, "and their screen finds no downed player within 2 m (but finds the one 4 m away when asked for 6)");
        Finish();

        // the downed player bleeds out into the audience
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 1000.0f);
        Run(29000.0);
        Check(g_srv.c[0].vit.status == NETV_DOWNED, "(still downed after 29 s of the 30)");
        Run(2500.0);
        Check(g_srv.c[0].vit.status == NETV_AUDIENCE && g_cl[0].vit.status == 2 && (NetClient_RemoteFlags(&g_cl[1], 0) & NET_REM_AUDIENCE), "after 30 s the bleed-out ends it: both screens say they are in the audience");
        const Vector3 still = g_srv.c[0].player.position;
        g_sprint[0] = 1; Run(1500.0); g_sprint[0] = 0;
        Check(hypotf(g_srv.c[0].player.position.x - still.x, g_srv.c[0].player.position.z - still.z) < 0.05f, "a player in the audience does not move, whatever their fingers do");
        Check(NetClient_NextSpectatable(&g_cl[0], -1) == 1 && NetClient_CanSpectate(&g_cl[0], 1) && !NetClient_CanSpectate(&g_cl[0], 0), "they can watch the other player, and not themselves");
        Check(NetClient_NextSpectatable(&g_cl[1], -1) == -1 && !NetClient_CanSpectate(&g_cl[1], 0), "and the other player cannot watch them: they are not in the world");
        Check(GvexWorld_Count(g_srv.gvex) > 0, "(the game goes on)");
        Finish();

        // killed while downed: with nobody standing, a blow finishes them
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 1000.0f);
        g_srv.c[1].vit.status = NETV_AUDIENCE;                                  // nobody else is standing
        Stand(0, &c, dx, dz, 1.2f, 1);
        int out = 0;
        for (int i = 0; i < 80 && !out; ++i) { Run(50.0); out = g_srv.c[0].vit.status == NETV_AUDIENCE; }
        Check(out, "a creature with nobody standing to go for finishes the downed player with a blow: the audience, far sooner than the 30 s");
        Finish();

        // downed players are second choice: a ghoul beside a downed player leaves them alone while someone stands
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 1000.0f);
        Stand(0, &c, dx, dz, 1.2f, 1);
        Run(6000.0);
        Check(g_srv.c[0].vit.status == NETV_DOWNED, "a downed player beside a ghoul, with another player standing in the game, is not finished off in six seconds");
        Finish();
    }

    printf("weapons on the floor: seen, picked up, swapped, dropped\n");
    {
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        int onlyOurs = PickupPool_Count(&g_srv.items) >= 2, pistolBoxes = 0, shellBoxes = 0, rifleBoxes = 0, guns = 0;
        for (int i = 0; i < MAX_PICKUPS; ++i) {
            if (!g_srv.items.p[i].active) continue;
            const PickupKind k = g_srv.items.p[i].kind;
            if (k == PICKUP_AMMO) ++pistolBoxes; else if (k == PICKUP_SHELLS) ++shellBoxes; else if (k == PICKUP_RIFLE_AMMO) ++rifleBoxes;
            else if (k == PICKUP_PIPE || k == PICKUP_PISTOL || k == PICKUP_SHOTGUN || k == PICKUP_RIFLE) ++guns;
            else onlyOurs = 0;
        }
        Check(onlyOurs && guns >= 2, "the server's floor has weapons on it, and boxes of rounds, and nothing else (medkits, stims and the rest come with the inventory)");
        Check(pistolBoxes == 2 && shellBoxes == 2 && rifleBoxes == 2, "floor 3 holds two boxes of the rounds of each of the three guns it has (pistol, shells from floor 2, rifle from floor 3)");
        Check(g_cl[0].gear.cur == 0 && g_cl[0].gear.w0 == 0 && g_cl[0].gear.w1 == 0 && g_cl[1].gear.cur == 0, "and the players start holding nothing but their hands");

        // a floor of three, laid out by hand around where player 0 stands; player 1 is moved away
        PickupPool_Clear(&g_srv.items);
        const Vector3 base = g_srv.c[0].player.position;
        g_srv.c[1].player.position = (Vector3){ base.x + 60.0f, base.y, base.z };
        #define PUT(k, kind_, dx_, dz_) do { g_srv.items.p[k] = (Pickup){ .active = true, .kind = (kind_), .count = 1, .pos = { base.x + (dx_), 0.0f, base.z + (dz_) } }; } while (0)
        PUT(0, PICKUP_PIPE, 0.5f, 0.0f); PUT(1, PICKUP_PISTOL, -0.5f, 0.0f); PUT(2, PICKUP_SHOTGUN, 0.0f, 0.5f); PUT(3, PICKUP_RIFLE, 30.0f, 0.0f);
        Run(300.0);
        NetClientItem seen[NET_ITEMS_SENT];
        const int ns = NetClient_Items(&g_cl[0], seen, NET_ITEMS_SENT);
        Check(ns == 4 && seen[3].kind == PICKUP_RIFLE && fabsf(seen[3].pos.x - (base.x + 30.0f)) < 0.01f, "the player's screen lists the four items, nearest first, with where they lie (the far one last)");
        NetClientItem reach;
        Check(NetClient_ItemInReach(&g_cl[0], PICKUP_REACH, &reach) && reach.id <= 2, "and one is in reach: the prompt to use");
        {
            NetClientItem other[NET_ITEMS_SENT];
            const int n1 = NetClient_Items(&g_cl[1], other, NET_ITEMS_SENT);
            Check(n1 == 1 && other[0].kind == PICKUP_RIFLE && !NetClient_ItemInReach(&g_cl[1], PICKUP_REACH, NULL), "the other player, 60 m away, is told of the one within 40 m of them and has nothing in reach");
        }

        // asking for what is not there
        g_press[0] = NET_BTN_USE; g_srv.c[0].player.position = (Vector3){ base.x + 12.0f, base.y, base.z }; Run(300.0);
        Check(g_srv.c[0].arsenal.current == WEAPON_HANDS && Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 0 && PickupPool_Count(&g_srv.items) == 4, "USE with nothing in reach picks nothing up");
        g_srv.c[0].player.position = base; Run(200.0);

        // picking up: the pipe, then the pistol
        const int pipeSlot = NetClient_ItemInReach(&g_cl[0], PICKUP_REACH, &reach) ? reach.id : -1;
        g_press[0] = NET_BTN_USE; Run(300.0);
        Check(Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 1 && g_srv.c[0].arsenal.current != WEAPON_HANDS && PickupPool_Count(&g_srv.items) == 3 && !g_srv.items.p[pipeSlot].active, "USE takes the nearest weapon: it is held, in hand, and gone from the floor");
        const WeaponId first = g_srv.c[0].arsenal.current;
        Check(g_cl[0].gear.cur == first && g_cl[0].gear.w0 == first && g_cl[0].gear.w1 == 0, "and the player's own screen is told what they hold");
        {
            NetClientItem now[NET_ITEMS_SENT];
            const int nn = NetClient_Items(&g_cl[0], now, NET_ITEMS_SENT);
            int stillThere = 0; for (int i = 0; i < nn; ++i) if (now[i].id == pipeSlot) stillThere = 1;
            Check(nn == 3 && !stillThere && g_cl[1].gear.cur == 0, "the item is gone from the screen too, and the other player holds nothing");
        }
        g_press[0] = NET_BTN_USE; Run(300.0);
        Check(Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 2 && g_srv.c[0].arsenal.current != first && PickupPool_Count(&g_srv.items) == 2, "a second press takes the next one into the second slot, and into the hand");
        const WeaponId second = g_srv.c[0].arsenal.current;

        // both full: the third swaps in and the one in hand goes down in front
        g_press[0] = NET_BTN_USE; Run(300.0);
        const WeaponId third = g_srv.c[0].arsenal.current;
        int replacedOnFloor = 0; for (int i = 0; i < MAX_PICKUPS; ++i) if (g_srv.items.p[i].active && Pickup_Weapon(g_srv.items.p[i].kind) == second) ++replacedOnFloor;
        Check(Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 2 && third != second && third != first && g_srv.c[0].arsenal.owned[first] && !g_srv.c[0].arsenal.owned[second] && replacedOnFloor == 1 && PickupPool_Count(&g_srv.items) == 2, "with both slots full the third swaps in for the one in hand, which lies on the floor: two items still there");
        Check(g_cl[0].gear.cur == third && ((g_cl[0].gear.w0 == first && g_cl[0].gear.w1 == third) || (g_cl[0].gear.w0 == third && g_cl[0].gear.w1 == first)), "and the screen is told the new weapons");

        // swap: cycles through the hands and what is held
        const WeaponId c0 = g_srv.c[0].arsenal.current;
        g_press[0] = NET_BTN_SWAP; Run(250.0);
        const WeaponId c1 = g_srv.c[0].arsenal.current;
        g_press[0] = NET_BTN_SWAP; Run(250.0);
        const WeaponId c2 = g_srv.c[0].arsenal.current;
        g_press[0] = NET_BTN_SWAP; Run(250.0);
        Check(c1 != c0 && c2 != c1 && c2 != c0 && g_srv.c[0].arsenal.current == c0 && g_cl[0].gear.cur == c0, "SWAP goes round the hands and the two held weapons, and back (three presses), the screen following");

        // drop: the weapon in hand goes on the floor, the hands come up
        const int before = PickupPool_Count(&g_srv.items);
        g_press[0] = NET_BTN_DROP; Run(300.0);
        Check(g_srv.c[0].arsenal.current == WEAPON_HANDS && !g_srv.c[0].arsenal.owned[c0] && PickupPool_Count(&g_srv.items) == before + 1 && g_cl[0].gear.cur == 0, "DROP puts the weapon in hand on the floor and brings the hands up, on the screen too");
        g_press[0] = NET_BTN_DROP; Run(300.0);
        Check(PickupPool_Count(&g_srv.items) == before + 1 && g_srv.c[0].arsenal.current == WEAPON_HANDS, "DROP with the hands in hand does nothing");
        Finish();

        // two players at the same item at the same moment: one gets it
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        PickupPool_Clear(&g_srv.items);
        const Vector3 at = g_srv.c[0].player.position;
        g_srv.c[1].player.position = (Vector3){ at.x + 0.3f, at.y, at.z };
        g_srv.items.p[0] = (Pickup){ .active = true, .kind = PICKUP_SHOTGUN, .count = 1, .pos = { at.x + 0.2f, 0.0f, at.z } };
        g_press[0] = NET_BTN_USE; g_press[1] = NET_BTN_USE; Run(400.0);
        Check(g_srv.c[0].arsenal.owned[WEAPON_SHOTGUN] + g_srv.c[1].arsenal.owned[WEAPON_SHOTGUN] == 1 && PickupPool_Count(&g_srv.items) == 0, "two players pressing USE at the same item in the same moment: exactly one has it");
        Finish();

        // a downed player cannot pick anything up
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        PickupPool_Clear(&g_srv.items);
        const Vector3 at2 = g_srv.c[0].player.position;
        g_srv.items.p[0] = (Pickup){ .active = true, .kind = PICKUP_RIFLE, .count = 1, .pos = { at2.x + 0.2f, 0.0f, at2.z } };
        NetVitals_Damage(&g_srv.c[0].vit, VitalsConfig_Get(), 1000.0f);
        Run(300.0);
        g_press[0] = NET_BTN_USE; Run(400.0);
        Check(Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 0 && g_srv.items.p[0].active, "a downed player pressing USE beside a weapon picks nothing up");
        Finish();
    }

    printf("weapons in hand: a pipe hits harder and wears\n");
    {
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        int id = -1; float dx = 0.0f, dz = 0.0f;
        Check(FindSide(&id, &dx, &dz, -1), "(set up: a creature with clear floor to one side was found)");
        GvexRecord c; RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PIPE);                           // handed over directly: the picking up is tested above
        const WeaponDef *pipe = Weapon_Def(WEAPON_PIPE);
        Stand(0, &c, dx, dz, 1.2f, 1);
        KEEP(0, id, dx, dz, 1.2f, 1);
        g_fire[0] = 1; Run(1500.0); g_fire[0] = 0; Run(300.0);
        GvexRecord after;
        const int alive = RecOf(id, &after);
        const float lost = alive ? c.maxHealth - after.health : c.maxHealth;
        const float blows = lost / pipe->damage;
        Check(fabsf(blows - roundf(blows)) < 1e-3f && blows >= 2.0f && blows <= 4.0f, "a pipe in hand: the blows are the pipe's damage each (not the hands' 10), two to four in a second and a half");
        Check(g_srv.c[0].arsenal.wear[WEAPON_PIPE] == (int)roundf(blows) && g_cl[0].gear.cond < 255 && g_cl[0].gear.cond > 200, "each blow that landed wore it, and the screen is told its condition");
        Finish();

    }

    printf("the round touch buttons a session shows: USE (pick up, revive), SWAP, RELOAD (lobby/touch_view.h)\n");
    {
        HudView hv;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        {   // no creature to spoil it: one that hurts a downed teammate puts them in the audience (docs/vitals.md)
            GvexRecord rec[GVEX_MAX_CREATURES];
            const int nrec = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
            for (int i = 0; i < nrec; ++i) GvexWorld_Damage(g_srv.gvex, rec[i].id, 100000.0f);
        }
        PickupPool_Clear(&g_srv.items);
        const Vector3 base = g_srv.c[0].player.position;
        g_srv.c[1].player.position = (Vector3){ base.x + 40.0f, base.y, base.z };
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.alive && !hv.useShown && hv.weaponsOwned == 0 && !hv.reloadShown && !hv.dropShown, "empty-handed with nothing near: no USE, no SWAP, no RELOAD, no DROP (there is nothing to put down)");
        g_srv.items.p[0] = (Pickup){ .active = true, .kind = PICKUP_PISTOL, .count = 1, .pos = { base.x + 0.6f, 0.0f, base.z } };
        g_srv.items.p[1] = (Pickup){ .active = true, .kind = PICKUP_SHOTGUN, .count = 1, .pos = { base.x + 12.0f, 0.0f, base.z } };
        Run(400.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.useShown && strncmp(hv.useLabel, "PICKUP\n", 7) == 0 && strstr(hv.useLabel, Pickup_Label(PICKUP_PISTOL)) != NULL && !hv.useLocked, "a pistol within reach: the USE button is shown, and says PICKUP and what (the first session HUD had no such button at all)");
        g_srv.items.p[0].active = false;
        Run(400.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(!hv.useShown, "a shotgun 12 m away is out of reach: no USE button");
        g_srv.items.p[0] = (Pickup){ .active = true, .kind = PICKUP_PISTOL, .count = 1, .pos = { base.x + 0.6f, 0.0f, base.z } };
        Run(300.0);
        g_press[0] = NET_BTN_USE; Run(300.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(g_srv.c[0].arsenal.current == WEAPON_PISTOL && hv.weaponsOwned == 1 && !hv.useShown, "after picking it up: one weapon held (no SWAP yet) and nothing left to use");
        Check(hv.dropShown, "with a weapon in hand the DROP button is shown");
        Check(!hv.reloadShown, "a loaded pistol with no rounds in the bag: no RELOAD");
        g_srv.c[0].arsenal.mag[WEAPON_PISTOL] = 4; g_srv.c[0].bag[AMMO_PISTOL] = 20;
        Run(300.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.reloadShown, "a magazine with room and rounds in the bag: RELOAD is shown");
        g_srv.c[0].arsenal.mag[WEAPON_PISTOL] = Weapon_Def(WEAPON_PISTOL)->magSize;
        Run(300.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(!hv.reloadShown, "a full magazine with rounds in the bag: nothing to reload");
        g_srv.c[0].arsenal.mag[WEAPON_PISTOL] = 4; g_srv.c[0].bag[AMMO_PISTOL] = 0;
        Run(300.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(!hv.reloadShown, "and with room in the magazine but the bag empty it is not");
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PIPE);
        Run(300.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.weaponsOwned == 2, "a second weapon: SWAP is shown (two held)");

        // a downed teammate beside the player
        g_srv.c[1].player.position = (Vector3){ base.x + 1.0f, base.y, base.z };
        g_srv.c[1].vit.status = NETV_DOWNED; g_srv.c[1].vit.hp = 0.0f; g_srv.c[1].vit.bleed = VitalsConfig_Get()->bleedSecs;     // (a bleed-out clock that has run out is the audience)
        g_srv.items.p[2] = (Pickup){ .active = true, .kind = PICKUP_RIFLE, .count = 1, .pos = { base.x + 0.4f, 0.0f, base.z } };
        Run(500.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.useShown && strcmp(hv.useLabel, "HOLD\nREVIVE") == 0, "a downed teammate within reach: the USE button is shown and says HOLD REVIVE (even with a rifle lying there too: reviving is what holding does)");
        g_srv.items.p[2].active = false;
        Run(500.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(hv.useShown && strcmp(hv.useLabel, "HOLD\nREVIVE") == 0, "the downed teammate alone, with nothing else lying near: the USE button is still shown (it is the only way to revive them)");
        g_srv.c[1].player.position = (Vector3){ base.x + 9.0f, base.y, base.z };
        Run(500.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(!hv.useShown, "the same teammate 9 m away: no USE button");
        g_srv.c[1].player.position = (Vector3){ base.x + 1.0f, base.y, base.z };
        g_srv.c[0].vit.status = NETV_DOWNED; g_srv.c[0].vit.hp = 0.0f; g_srv.c[0].vit.bleed = VitalsConfig_Get()->bleedSecs;
        Run(500.0);
        memset(&hv, 0, sizeof hv); SessionTouchView_Fill(&g_cl[0], g_now, &hv);
        Check(!hv.alive && !hv.useShown && !hv.reloadShown && !hv.dropShown, "a player who is down themselves has no USE, no RELOAD and no DROP");
        Finish();
    }

    printf("a creature that a shot hurts is pushed back a little (weapons.mdix: knockback of a gun)\n");
    {
        WeaponDef keep[WEAPON_COUNT];
        for (int i = 0; i < WEAPON_COUNT; ++i) keep[i] = *Weapon_Def((WeaponId)i);
        int hurtA = 0, hurtB = 0, hurtC = 0;
        const float plain = AfterShot(0.0f, &hurtA), pushed = AfterShot(keep[WEAPON_PISTOL].knockback, &hurtB), hard = AfterShot(0.60f, &hurtC);
        Weapons_SetDefs(keep);
        Check(hurtA && hurtB && hurtC, "(set up: the shot hurt the creature in all three runs)");
        Check(keep[WEAPON_PISTOL].knockback > 0.05f && keep[WEAPON_SHOTGUN].knockback > keep[WEAPON_PISTOL].knockback && keep[WEAPON_RIFLE].knockback > 0.0f && keep[WEAPON_RIFLE].knockback < keep[WEAPON_PISTOL].knockback, "the guns have a push in their rows: the shotgun's the hardest, the rifle's a nudge per round");
        Check(fabsf((pushed - plain) - keep[WEAPON_PISTOL].knockback) < 0.06f, "a pistol hit moves the creature back by about the pistol's knockback (against the same shot with none), the moment it lands");
        Check(fabsf((hard - plain) - 0.60f) < 0.08f, "and it is the number in the row that decides: a push of 0.6 moves it 0.6");
    }

    printf("what the other screens see of a player's hands: punches, swings and a gun's kick (NetRemote.act)\n");
    {
        Arsenal a; Arsenal_Init(&a);
        Check(NetServer_Act(&a) == 0, "hands at rest: nothing");
        a.attackT = 0.0f;
        Check(NET_ACT_PHASE(NetServer_Act(&a)) == 1, "the first instant of a punch is phase 1, not nothing");
        const WeaponDef *hands = Weapon_Def(WEAPON_HANDS), *pipe = Weapon_Def(WEAPON_PIPE);
        a.attackT = hands->duration * 0.5f; a.lastPunchHand = 0;
        Check(abs(NET_ACT_PHASE(NetServer_Act(&a)) - 64) <= 1 && !(NetServer_Act(&a) & NET_ACT_LEFT), "half way through a punch with the right fist: about 64 of 127, not the left");
        a.lastPunchHand = 1;
        Check((NetServer_Act(&a) & NET_ACT_LEFT) && abs(NET_ACT_PHASE(NetServer_Act(&a)) - 64) <= 1, "and with the left");
        a.attackT = hands->duration * 5.0f;
        Check(NET_ACT_PHASE(NetServer_Act(&a)) == 127, "a time past the end is held at the end");
        a.attackT = -1.0f;
        Check(NetServer_Act(&a) == 0, "attack time -1 is at rest again");
        Arsenal_Give(&a, WEAPON_PIPE);
        a.attackT = pipe->duration * 0.25f; a.lastPunchHand = 1;
        Check(abs(NET_ACT_PHASE(NetServer_Act(&a)) - 32) <= 1 && !(NetServer_Act(&a) & NET_ACT_LEFT), "a pipe's swing a quarter of the way: about 32, and a pipe has no left fist");
        Arsenal_Give(&a, WEAPON_PISTOL);
        a.attackT = -1.0f; a.recoil = 1.0f;
        Check(NET_ACT_PHASE(NetServer_Act(&a)) == 127, "a gun on the shot (recoil 1): 127");
        a.recoil = 0.5f;
        Check(abs(NET_ACT_PHASE(NetServer_Act(&a)) - 64) <= 1, "its kick fading: about half");
        a.recoil = 0.0f;
        Check(NetServer_Act(&a) == 0, "and at rest: nothing");

        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        {
            GvexRecord rec[GVEX_MAX_CREATURES];
            const int nrec = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
            for (int i = 0; i < nrec; ++i) GvexWorld_Damage(g_srv.gvex, rec[i].id, 100000.0f);
        }
        const uint8_t me = g_srv.c[0].id;
        int maxPhase = 0, sawLeft = 0, sawRight = 0, afterRest = 0;
        g_fire[0] = 1;
        for (int ms = 0; ms < 2000; ++ms) {
            Run(1.0);
            const uint8_t act = NetClient_RemoteAct(&g_cl[1], me);
            if (NET_ACT_PHASE(act) > maxPhase) maxPhase = NET_ACT_PHASE(act);
            if (act & NET_ACT_LEFT) sawLeft = 1; else if (act) sawRight = 1;
        }
        g_fire[0] = 0;
        Run(800.0);
        afterRest = NetClient_RemoteAct(&g_cl[1], me);
        Check(maxPhase >= 100 && sawLeft && sawRight, "the other screen is told of a player's punches: they reach well along the blow, and both fists are used");
        Check(afterRest == 0, "and when the player stops the hands are at rest again");
        Check(NetClient_RemoteAct(&g_cl[1], 7) == 0, "(nobody there: nothing)");
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
        g_srv.c[0].bag[AMMO_PISTOL] = 30;
        Run(500.0);
        maxPhase = 0;
        g_fire[0] = 1; Run(60.0); g_fire[0] = 0;
        for (int ms = 0; ms < 400; ++ms) { Run(1.0); const int ph = NET_ACT_PHASE(NetClient_RemoteAct(&g_cl[1], me)); if (ph > maxPhase) maxPhase = ph; }
        Run(600.0);
        Check(maxPhase >= 90 && NetClient_RemoteAct(&g_cl[1], me) == 0, "a pistol shot is a kick the other screen sees, which then dies away");
        Finish();
    }

    printf("a player who walks up to a ghoul and punches it, the way a person plays (slice S3a, the bug report: punches did nothing)\n");
    {
        const float lat[3] = { 30.0f, 80.0f, 150.0f };
        for (int i = 0; i < 3; ++i) {
            const DuelResult r = Duel(lat[i], 14.0f);
            char what[220];
            snprintf(what, sizeof what, "latency %.0f ms: the ghoul dies of the punches (10 blows of 10 on its 100 health) and the player is still on their feet", lat[i]);
            Check(r.hpAfter == 0.0f && r.blows >= 10 && r.playerStatus == NETV_ALIVE, what);
            snprintf(what, sizeof what, "latency %.0f ms: the server counted every blow that hurt it, and the killing one", lat[i]);
            Check((int)r.hitSeq == r.blows && r.killSeq == 1, what);
            snprintf(what, sizeof what, "latency %.0f ms: and the player's screen was told both counters", lat[i]);
            Check(r.clientHits == r.hitSeq && r.clientKills == r.killSeq, what);
        }
    }

    printf("guns: a shot is judged on the server, spends the magazine and is heard (slice S3c)\n");
    {
        const WeaponDef *pistol = Weapon_Def(WEAPON_PISTOL), *shotgun = Weapon_Def(WEAPON_SHOTGUN);
        int id = -1; float dx = 0.0f, dz = 0.0f; GvexRecord c, after;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        Check(FindSideTo(5.0f, &id, &dx, &dz, -1), "(set up: a creature with 5 metres of clear floor to one side was found)");
        RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
        g_srv.c[0].bag[AMMO_PISTOL] = 30;
        Stand(0, &c, dx, dz, 4.0f, 1); KEEP(0, id, dx, dz, 4.0f, 1);
        Run(500.0);                                                                         // the gun is raised
        Check(NetClient_RemoteWeapon(&g_cl[1], g_srv.c[0].id) == WEAPON_PISTOL && NetClient_RemoteWeapon(&g_cl[0], g_srv.c[1].id) == WEAPON_HANDS, "the other player's screen is told which weapon the shooter holds (the pistol), and that the other player holds only their hands");
        Check(NetClient_RemoteWeapon(&g_cl[1], 7) == 0, "(and a player who is not there holds nothing)");
        const unsigned fired0 = g_srv.c[0].shotsFired, fxSent0 = g_srv.fxSent;
        NetFxShot fxbuf[16];
        NetClient_TakeFx(&g_cl[0], fxbuf, 16); NetClient_TakeFx(&g_cl[1], fxbuf, 16);               // (nothing left over from before)
        g_fire[0] = 1; Run(80.0); const Vector3 spShot = g_srv.c[0].player.position; g_fire[0] = 0; Run(400.0);
        RecOf(id, &after);
        {
            const int n1 = NetClient_TakeFx(&g_cl[1], fxbuf, 16), n0 = NetClient_TakeFx(&g_cl[0], fxbuf + 8, 8);
            Check(n1 == 1 && n0 == 0 && g_srv.fxSent == fxSent0 + 1, "the other player's screen is told of the shot, in one datagram, and the shooter's is not (it shows its own at once)");
            const Vector3 sp = spShot;                                                                  // where the shooter stood when it fired (the creature and the player move on after it)
            float o[3], d[3]; NetFx_Origin(&fxbuf[0], o); NetFx_Dir(&fxbuf[0], 0, d);
            const float tx = c.x - o[0], ty = (c.y + 0.7f) - o[1], tz = c.z - o[2], tl = sqrtf(tx * tx + ty * ty + tz * tz);
            Check(fxbuf[0].shooter == 0 && fxbuf[0].weapon == WEAPON_PISTOL && fxbuf[0].n == 1, "it says who fired, with what, and one pellet");
            Check(hypotf(o[0] - sp.x, o[2] - sp.z) < 0.6f && o[1] > 0.2f && o[1] < 1.6f, "from near the shooter's gun, at about the height of the eyes");
            Check((d[0] * tx + d[1] * ty + d[2] * tz) / tl > 0.99f, "and the pellet goes the way of the creature it was aimed at (within about 8 degrees)");
        }
        Check(g_srv.c[0].hitSeq == 1 && g_srv.c[0].killSeq == 0, "the server counted the hit (and no kill)");
        { uint8_t hc, kc; NetClient_HitCounts(&g_cl[0], &hc, &kc); Check(hc == 1 && kc == 0, "and the shooter's screen was told (the hit marker)"); }
        Check(g_srv.c[0].shotsFired == fired0 + 1 && g_srv.c[0].shotsHit == 1, "a pistol, one pull of the trigger at a creature 4 m away: one shot fires and it hits the one body");
        Check(fabsf((c.maxHealth - after.health) - pistol->damage) < 0.01f, "and it does the pistol's damage (full: 4 m is inside the falloff)");
        Check(g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 11 && g_srv.c[0].bag[AMMO_PISTOL] == 30, "the shot spent one round of the magazine and none of the bag");
        Check(g_cl[0].gear.mag == 11 && g_cl[0].gear.ammo == 30, "and the screen is told the magazine and the bag (the owner state's ammo byte)");
        Check(g_srv.c[0].gunNoiseM == pistol->noiseMetres && g_srv.c[0].gunNoiseT > 0.0f, "the shot is loud: the creatures hear it as far as the pistol's row says, for a while");
        Run(2500.0);
        Check(g_srv.c[0].gunNoiseT <= 0.0f, "(and then it is quiet again)");

        // reload from the bag
        g_press[0] = NET_BTN_RELOAD; Run(2200.0);
        Check(g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 12 && g_srv.c[0].bag[AMMO_PISTOL] == 29, "RELOAD: the magazine is full again and the round it was short came out of the bag");
        Check(g_cl[0].gear.mag == 12 && g_cl[0].gear.ammo == 29, "(the screen agrees)");

        // an empty gun and an empty bag
        g_srv.c[0].arsenal.mag[WEAPON_PISTOL] = 0; g_srv.c[0].bag[AMMO_PISTOL] = 0;
        RecOf(id, &c);
        const unsigned fired1 = g_srv.c[0].shotsFired;
        for (int k = 0; k < 3; ++k) { g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(500.0); }
        RecOf(id, &after);
        Check(g_srv.c[0].shotsFired == fired1 && after.health == c.health, "an empty gun with an empty bag: three pulls fire nothing and hurt nothing");

        // a short bag: the reload takes what there is
        g_srv.c[0].bag[AMMO_PISTOL] = 5;
        g_press[0] = NET_BTN_RELOAD; Run(2200.0);
        Check(g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 5 && g_srv.c[0].bag[AMMO_PISTOL] == 0, "with 5 rounds in the bag a reload puts those 5 in and leaves the bag empty");
        Finish();

        // a shotgun: its pellets spread, the body is counted once, each pellet does its damage
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSideTo(5.0f, &id, &dx, &dz, -1); RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_SHOTGUN); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_SHOTGUN, 6);
        g_srv.c[0].bag[AMMO_SHELLS] = 10;
        Stand(0, &c, dx, dz, 3.0f, 1); KEEP(0, id, dx, dz, 3.0f, 1);
        Run(700.0);
        { NetFxShot drain[16]; NetClient_TakeFx(&g_cl[1], drain, 16); }
        g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(400.0);
        RecOf(id, &after);
        {
            NetFxShot f[16];
            const int n1 = NetClient_TakeFx(&g_cl[1], f, 16);
            float mean[3] = { 0, 0, 0 }, dir[8][3]; int distinct = 0;
            for (int k = 0; k < 8 && n1 == 1 && k < f[0].n; ++k) { NetFx_Dir(&f[0], k, dir[k]); for (int a = 0; a < 3; ++a) mean[a] += dir[k][a] / 8.0f; }
            float worst = 0.0f;
            for (int k = 0; k < 8 && n1 == 1 && f[0].n == 8; ++k) {
                const float cosA = (dir[k][0] * mean[0] + dir[k][1] * mean[1] + dir[k][2] * mean[2]) / sqrtf(mean[0] * mean[0] + mean[1] * mean[1] + mean[2] * mean[2]);
                const float deg = acosf(cosA > 1.0f ? 1.0f : cosA) * 57.2957795f;
                if (deg > worst) worst = deg;
                if (k > 0 && (fabsf(dir[k][0] - dir[0][0]) > 1e-4f || fabsf(dir[k][2] - dir[0][2]) > 1e-4f)) ++distinct;
            }
            Check(n1 == 1 && f[0].weapon == WEAPON_SHOTGUN && f[0].n == 8, "a shotgun's shot reaches the other screen as one shot of eight pellets");
            Check(distinct >= 6 && worst > 0.3f && worst < 8.0f, "that are spread, not eight copies of one (a cone of a few degrees)");
        }
        Check(g_srv.c[0].hitSeq == 1, "(one attack, one hit counted, however many pellets landed)");
        const float lost = c.maxHealth - after.health, per = shotgun->damage;
        Check(g_srv.c[0].shotsFired == 1 && g_srv.c[0].shotsHit == 1, "a shotgun fired at a creature 3 m away: one shot, one body hit (the pellets are not counted as bodies)");
        Check(lost >= 2.0f * per - 0.01f && lost <= (float)shotgun->pellets * per + 0.01f && fabsf(lost / per - roundf(lost / per)) < 1e-3f, "its damage is a whole number of pellets, at least two and at most all of them");
        Check(g_srv.c[0].arsenal.mag[WEAPON_SHOTGUN] == 5 && g_srv.c[0].bag[AMMO_SHELLS] == 10, "one shell left the magazine, none the bag");
        Finish();

        // the creatures as bodies for a shot: where the shooter's screen had them
        World(30.0f, 4.0f, 0.0f);
        Run(2500.0);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        {
            const Vector3 P = { c.x, c.y, c.z }, farX = { P.x + 12.0f, P.y, P.z }, farZ = { P.x, P.y, P.z + 12.0f };
            const uint32_t T = g_srv.tick;
            Check(T >= 60, "(set up: the server has run long enough to have history to rewind into)");
            for (uint32_t t = T - 40; t < T; ++t) { NetMonHistory_Begin(&g_srv.mhist, t); NetMonHistory_Set(&g_srv.mhist, t, id, t < T - 20 ? farZ : (t < T - 7 ? farX : P)); }
            NetShootTarget tg[GVEX_MAX_CREATURES];
            int n = NetServer_ShotTargets(&g_srv, 0, tg, GVEX_MAX_CREATURES), at = -1;
            for (int i = 0; i < n; ++i) if (tg[i].id == id) at = i;
            Check(n == GvexWorld_Count(g_srv.gvex) && at >= 0 && Near(tg[at].pos.x, P.x) && Near(tg[at].pos.z, P.z), "with no lag every creature is a body where it is now");
            float h, r; Color tint;
            EnemyLook(EnemyHash32(g_srv.map.seed + (uint32_t)id * 0x9e3779b1U), &h, &r, &tint);
            Check(at >= 0 && tg[at].height == h && tg[at].radius == r && h > 0.5f && r > 0.1f, "with the height and radius it is drawn and hit with");
            NetServer_ShotTargets(&g_srv, 3, tg, GVEX_MAX_CREATURES);
            Check(Near(tg[at].pos.x, P.x) && Near(tg[at].pos.z, P.z), "a lag of 3 ticks: it was here then too");
            NetServer_ShotTargets(&g_srv, 10, tg, GVEX_MAX_CREATURES);
            Check(Near(tg[at].pos.x, farX.x) && Near(tg[at].pos.z, farX.z), "a lag of 10 ticks: it was 12 m along x then, and that is the body to shoot at");
            NetServer_ShotTargets(&g_srv, 30, tg, GVEX_MAX_CREATURES);
            Check(Near(tg[at].pos.x, farX.x) && Near(tg[at].pos.z, farX.z), "a lag of 30 is held to 20 ticks: along x, not along z");
            NetServer_ShotTargets(&g_srv, 255, tg, GVEX_MAX_CREATURES);
            Check(Near(tg[at].pos.x, farX.x) && Near(tg[at].pos.z, farX.z), "and a lag of 255 is the same: nobody gets further back");
            Check(NetServer_ShotTargets(&g_srv, 0, tg, 0) == 0 && NetServer_ShotTargets(&g_srv, 0, tg, 1) == 1, "the list is held to the room given");
        }
        Finish();

        // how far a player is heard
        World(30.0f, 4.0f, 0.0f);
        Run(300.0);
        {
            NetServerClient *cl = &g_srv.c[0];
            cl->gunNoiseT = 0.0f; cl->gunNoiseM = 40.0f;
            Check(NetServer_Noise(cl) == PlayerNoise(&cl->player), "a quiet player is heard as far as their steps carry");
            cl->gunNoiseT = 1.0f;
            Check(NetServer_Noise(cl) == 40.0f, "for a moment after a shot they are heard as far as the shot carries");
            cl->gunNoiseM = 1.0f;
            Check(NetServer_Noise(cl) == PlayerNoise(&cl->player), "a shot quieter than the player's own steps does not make them quieter");
            cl->gunNoiseT = 0.0f; cl->gunNoiseM = 40.0f;
        }
        Finish();

        // heard through a wall, and not shot through one
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        {
            GvexRecord rec[GVEX_MAX_CREATURES];
            const int nrec = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
            int keep = rec[0].id;
            Vector3 spot = { 0 }, away = { 0 }; int found = 0, foundAway = 0;
            for (int ci = 0; ci < nrec && !(found && foundAway); ++ci) {      // the first creature that has a wall of the right kind near it
                keep = rec[ci].id; c = rec[ci]; found = 0; foundAway = 0;
                for (int x = 1; x < MAP_WIDTH * 2 && !(found && foundAway); ++x) for (int z = 1; z < MAP_HEIGHT * 2; ++z) {
                    const float fx = (float)x, fz = (float)z, d = hypotf(fx - c.x, fz - c.z);
                    if (EnemyWalk_Blocked(&g_srv.map, fx, fz, 0.7f)) continue;
                    if (!found && d >= 5.0f && d <= 14.0f && !EnemyWalk_LineOfSight(&g_srv.map, (Vector3){ c.x, c.y, c.z }, (Vector3){ fx, c.y, fz })) {
                        // and the creature just behind the wall (the shot converges on the wall's face, so a creature far behind it would be passed by anyway)
                        const float eyeY = c.y + g_srv.c[0].player.height * 0.4f;
                        const Vector3 dir = { (c.x - fx) / d, 0.0f, (c.z - fz) / d };
                        DungeonHit wh = { 0 };
                        if (Dungeon_Raycast(&g_srv.map, (Vector3){ fx, eyeY, fz }, dir, d, &wh) && wh.hit && wh.t > 2.0f && d - wh.t < 5.0f) { spot = (Vector3){ fx, c.y, fz }; found = 1; }
                    }
                    if (!foundAway && d >= 60.0f) { away = (Vector3){ fx, c.y, fz }; foundAway = 1; }
                }
            }
            for (int i = 0; i < nrec; ++i) if (rec[i].id != keep) GvexWorld_Damage(g_srv.gvex, rec[i].id, 100000.0f);
            RecOf(keep, &c);
            printf("    (found %d, away %d)\n", found, foundAway);
            Check(found && foundAway, "(set up: a spot 5 to 14 m from a creature with a wall just in front of it, and one far away for the other player)");
            g_srv.c[0].player.position = spot; g_srv.c[1].player.position = away;
            g_yaw[0] = atan2f(c.x - spot.x, c.z - spot.z); if (g_yaw[0] < 0.0f) g_yaw[0] += 6.28318531f;
            Run(1500.0);
            GvexRecord quiet; RecOf(keep, &quiet);
            Check(quiet.state == GVEX_STATE_IDLE, "(set up: a player standing still, 5 m or more away behind a wall, is not noticed: steps carry 3 m)");
            Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
            g_srv.c[0].bag[AMMO_PISTOL] = 30;
            Run(500.0);
            g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(200.0);
            GvexRecord loud; RecOf(keep, &loud);
            Check(g_srv.c[0].shotsFired == 1 && loud.state == GVEX_STATE_CHASE, "a pistol shot is heard through the wall (28 m): the creature that was idle now chases");
            Check(g_srv.c[0].shotsHit == 0 && loud.health == quiet.health, "and the pellet did not go through the wall: the creature aimed at behind it is not hurt");
        }
        Finish();

        // where the player looks, up and down, from the height of their eyes
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSideTo(5.0f, &id, &dx, &dz, -1); RecOf(id, &c);
        {
            float H, R; Color tint;
            EnemyLook(EnemyHash32(g_srv.map.seed + (uint32_t)id * 0x9e3779b1U), &H, &R, &tint);
            Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
            g_srv.c[0].bag[AMMO_PISTOL] = 60;
            Stand(0, &c, dx, dz, 4.0f, 1); KEEP(0, id, dx, dz, 4.0f, 1);
            const float eye = g_srv.c[0].player.height * 0.4f;
            Check(H > 1.2f, "(set up: the creature is taller than a metre and a bit)");
            Run(500.0);
            const float up = atan2f(H + 0.6f - eye, 4.0f), level = 0.0f, low = atan2f(H - 0.4f - eye, 4.0f), floorward = -atan2f(eye, 2.0f);
            unsigned hits0 = g_srv.c[0].shotsHit, fired0b = g_srv.c[0].shotsFired;
            { NetFxShot drain[16]; NetClient_TakeFx(&g_cl[1], drain, 16); }
            const uint8_t seq0 = g_srv.c[0].hitSeq;
            g_pitch[0] = up; Run(150.0); g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(500.0);
            Check(g_srv.c[0].shotsFired == fired0b + 1 && g_srv.c[0].shotsHit == hits0, "a shot aimed 60 cm over the creature's head from 4 m goes over it (the screen's pitch is used)");
            { NetFxShot f[16]; Check(NetClient_TakeFx(&g_cl[1], f, 16) == 1 && g_srv.c[0].hitSeq == seq0, "the other screen still sees the shot go by, and no hit is counted for it"); }
            hits0 = g_srv.c[0].shotsHit;
            g_pitch[0] = low; Run(150.0); g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(500.0);
            Check(g_srv.c[0].shotsHit == hits0 + 1, "one aimed 40 cm under the top of its head hits");
            hits0 = g_srv.c[0].shotsHit;
            g_pitch[0] = floorward; Run(150.0); g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(500.0);
            Check(g_srv.c[0].shotsHit == hits0, "one aimed at the floor 2 m in front of the player hits the floor, not the creature behind it");
            hits0 = g_srv.c[0].shotsHit;
            g_pitch[0] = level; Run(150.0); g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(500.0);
            Check(g_srv.c[0].shotsHit == hits0 + 1, "and a level one, at the height of the eyes, hits");
        }
        Finish();

        // the cheat panel's infinite ammo
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSideTo(5.0f, &id, &dx, &dz, -1); RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
        g_srv.c[0].bag[AMMO_PISTOL] = 3;
        NetClient_SendCheat(&g_cl[0], CHEAT_INF_AMMO); Run(300.0);
        Stand(0, &c, dx, dz, 4.0f, 1); KEEP(0, id, dx, dz, 4.0f, 1);
        Run(500.0);
        const unsigned fired2 = g_srv.c[0].shotsFired;
        int minMag = 99;
        for (int k = 0; k < 14; ++k) {
            g_fire[0] = 1;
            for (int ms = 0; ms < 80; ++ms) { Run(1.0); if (g_srv.c[0].arsenal.mag[WEAPON_PISTOL] < minMag) minMag = g_srv.c[0].arsenal.mag[WEAPON_PISTOL]; }
            g_fire[0] = 0;
            for (int ms = 0; ms < 300; ++ms) { Run(1.0); if (g_srv.c[0].arsenal.mag[WEAPON_PISTOL] < minMag) minMag = g_srv.c[0].arsenal.mag[WEAPON_PISTOL]; }
        }
        Check(g_srv.c[0].shotsFired >= fired2 + 13 && g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 12 && g_srv.c[0].bag[AMMO_PISTOL] == 3, "INFINITE AMMO: fourteen pulls fire (a magazine holds twelve), the magazine stays full and the bag is not touched");
        Check(minMag == 12, "(and the magazine is never seen below full, not even for the tick after a shot: the screen's number does not flicker)");
        Check(g_cl[0].gear.ammo == AMMO_MAX, "(the screen is told the bag is full)");
        Finish();
        g_cheatsOn = 0;

        // ammo boxes: walking over them fills the bag
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        PickupPool_Clear(&g_srv.items);
        const Vector3 base = g_srv.c[0].player.position;
        g_srv.c[1].player.position = (Vector3){ base.x + 60.0f, base.y, base.z };
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
        g_srv.items.p[0] = (Pickup){ .active = true, .kind = PICKUP_AMMO, .count = 8, .pos = { base.x + 0.5f, 0.0f, base.z } };
        g_srv.items.p[1] = (Pickup){ .active = true, .kind = PICKUP_SHELLS, .count = 6, .pos = { base.x, 0.0f, base.z + 0.5f } };
        g_srv.items.p[2] = (Pickup){ .active = true, .kind = PICKUP_RIFLE_AMMO, .count = 20, .pos = { base.x + 30.0f, 0.0f, base.z } };
        Run(300.0);
        Check(g_srv.c[0].bag[AMMO_PISTOL] == 8 && g_srv.c[0].bag[AMMO_SHELLS] == 6 && g_srv.c[0].bag[AMMO_RIFLE] == 0, "walking over a pistol box and a shells box puts their rounds in the bag of each kind (a rifle box far away is left)");
        Check(!g_srv.items.p[0].active && !g_srv.items.p[1].active && g_srv.items.p[2].active, "the boxes taken are gone, the far one is still there");
        Check(g_cl[0].gear.cur == WEAPON_PISTOL && g_cl[0].gear.ammo == 8, "and the screen shows the bag of the kind the gun in hand uses (the pistol's 8, not the shells)");
        g_srv.c[0].bag[AMMO_PISTOL] = 95;
        g_srv.items.p[3] = (Pickup){ .active = true, .kind = PICKUP_AMMO, .count = 8, .pos = { base.x, 0.0f, base.z } };
        Run(300.0);
        Check(g_srv.c[0].bag[AMMO_PISTOL] == AMMO_MAX && g_srv.items.p[3].active && g_srv.items.p[3].count == 4, "a bag takes up to 99 of a kind: the box that does not fit stays with what is left (4 of 8)");
        g_srv.c[0].bag[AMMO_PISTOL] = 0;
        g_srv.c[0].vit.status = NETV_DOWNED; g_srv.c[0].vit.hp = 0.0f;
        Run(300.0);
        Check(g_srv.c[0].bag[AMMO_PISTOL] == 0, "a downed player does not pick up rounds lying beside them");
        Finish();

        // a downed player's trigger does nothing
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSideTo(5.0f, &id, &dx, &dz, -1); RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 12);
        g_srv.c[0].bag[AMMO_PISTOL] = 30;
        Stand(0, &c, dx, dz, 4.0f, 1);
        g_srv.c[0].vit.status = NETV_DOWNED; g_srv.c[0].vit.hp = 0.0f;
        for (int k = 0; k < 3; ++k) { g_fire[0] = 1; Run(80.0); g_fire[0] = 0; Run(400.0); }
        Check(g_srv.c[0].shotsFired == 0 && g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 12, "a downed player holding the fire button fires nothing");
        Finish();
    }

    printf("the cheat panel: refused when the server does not allow it, done when it does\n");
    {
        const VitalsConfig *vc = VitalsConfig_Get();
        // not allowed (the default): the server ignores every request and says so in its Welcome
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        Check(!g_cl[0].cheats && !g_cl[1].cheats, "a server that does not allow cheats says so in its Welcome (the panel is not shown)");
        NetClient_SendCheat(&g_cl[0], CHEAT_GOD); NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_RIFLE); Run(400.0);
        Check(g_srv.cheatsRefused == 2 && g_srv.c[0].cheat == 0 && g_cl[0].cheatFlags == 0 && Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 0, "two requests sent anyway are counted and ignored: nothing is on, nothing is given");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_GOD) && g_srv.c[0].cheat == 0, "and calling the server's own function does nothing either");
        Finish();

        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        Check(g_cl[0].cheats && g_cl[1].cheats && g_cl[0].cheatFlags == 0, "a server that allows cheats says so in its Welcome, and nothing is on to begin with");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_NONE) && !NetServer_Cheat(&g_srv, 0, CHEAT_COUNT) && !NetServer_Cheat(&g_srv, -1, CHEAT_GOD) && !NetServer_Cheat(&g_srv, NET_MAX_PLAYERS, CHEAT_GOD) && !NetServer_Cheat(&g_srv, 3, CHEAT_GOD), "no cheat, one past the last, a slot that does not exist, and a slot nobody is in: nothing");

        // the switches: toggled by a request, the state back on the player's own screen
        NetClient_SendCheat(&g_cl[0], CHEAT_FAST); Run(300.0);
        Check((g_srv.c[0].cheat & NET_CHEAT_FAST) && (g_cl[0].cheatFlags & NET_CHEAT_FAST) && g_srv.c[1].cheat == 0 && g_cl[1].cheatFlags == 0, "double speed is on for the player who asked, on the server and on their screen, and for nobody else");
        NetClient_SendCheat(&g_cl[0], CHEAT_FAST); Run(300.0);
        Check(g_srv.c[0].cheat == 0 && g_cl[0].cheatFlags == 0, "asked again it is off");
        NetClient_SendCheat(&g_cl[0], CHEAT_GOD); NetClient_SendCheat(&g_cl[0], CHEAT_INF_AMMO); NetClient_SendCheat(&g_cl[0], CHEAT_INF_STAMINA); NetClient_SendCheat(&g_cl[0], CHEAT_FAST); Run(400.0);
        Check(g_srv.c[0].cheat == NET_CHEAT_ALL && g_cl[0].cheatFlags == NET_CHEAT_ALL, "all four switches can be on together");
        for (int i = 0; i < 4; ++i) NetClient_SendCheat(&g_cl[0], (uint8_t)(CHEAT_GOD + i));
        Run(400.0);
        Check(g_srv.c[0].cheat == 0, "and off together");
        Finish();

        // double speed: the distance covered is about twice, and the player's own screen does not run ahead of the server
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        const Vector3 home = g_srv.c[0].player.position;
        g_srv.c[1].player.position = (Vector3){ home.x + 60.0f, home.y, home.z };
        g_sprint[0] = 1; Run(500.0); g_sprint[0] = 0;
        const float slow = hypotf(g_srv.c[0].player.position.x - home.x, g_srv.c[0].player.position.z - home.z);
        NetClient_SendCheat(&g_cl[0], CHEAT_FAST); Run(300.0);
        g_srv.c[0].player.position = home; g_srv.c[0].player.moveVel = (Vector3){ 0, 0, 0 }; Run(500.0);
        const unsigned hard0 = g_cl[0].hardSnaps;
        g_sprint[0] = 1; Run(500.0); g_sprint[0] = 0;
        const float fast = hypotf(g_srv.c[0].player.position.x - home.x, g_srv.c[0].player.position.z - home.z);

        Check(slow > 1.0f && fast > slow * 1.2f, "with double speed on, the first half second of a sprint covers over 1.2 times the distance (the speed builds up at the same rate, so the top speed is not yet reached: net_headless measures the steady ratio)");
        Check(g_cl[0].hardSnaps == hard0 && hypotf(g_cl[0].player.position.x - g_srv.c[0].player.position.x, g_cl[0].player.position.z - g_srv.c[0].player.position.z) < 1.5f, "and the player's own screen kept up (no hard snap, within 1.5 m of the server)");
        Finish();

        // infinite stamina
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        g_srv.c[1].player.position = (Vector3){ g_srv.c[0].player.position.x + 60.0f, g_srv.c[0].player.position.y, g_srv.c[0].player.position.z };
        NetClient_SendCheat(&g_cl[0], CHEAT_INF_STAMINA); Run(300.0);
        for (int i = 0; i < 16; ++i) { g_sprint[0] = 1; Run(500.0); g_srv.c[0].player.position.x = g_srv.c[1].player.position.x - 60.0f; g_srv.c[0].player.position.z = g_srv.c[1].player.position.z; }   // eight seconds of sprinting, put back each half second
        g_sprint[0] = 0;
        Check(g_srv.c[0].player.stamina == PLAYER_STAMINA_MAX && !g_srv.c[0].player.exhausted && g_cl[0].player.stamina == PLAYER_STAMINA_MAX && !g_cl[0].player.exhausted, "infinite stamina: full and rested after eight seconds of sprinting, on the server and on the screen");
        Finish();

        // god mode: a creature's blows do nothing; switched off they do
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        int id = -1; float dx = 0.0f, dz = 0.0f;
        Check(FindSide(&id, &dx, &dz, -1), "(set up: a creature with clear floor to one side was found)");
        GvexRecord c; RecOf(id, &c);
        NetClient_SendCheat(&g_cl[0], CHEAT_GOD); Run(300.0);
        Stand(0, &c, dx, dz, 1.2f, 1);
        KEEPPOS(0, id, dx, dz, 1.2f, 1);
        Run(5000.0);
        Check(g_srv.c[0].vit.hp == vc->maxHealth && g_srv.c[0].vit.extra == 0.0f && g_srv.c[0].vit.status == NETV_ALIVE, "god mode: five seconds beside a ghoul that is swinging at the player cost nothing");
        NetClient_SendCheat(&g_cl[0], CHEAT_GOD); Run(300.0);
        Run(4000.0);
        Check(g_srv.c[0].vit.hp < vc->maxHealth, "with it off, the same ghoul hurts");
        Finish();

        // health
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        NetVitals_Damage(&g_srv.c[0].vit, vc, 70.0f);
        NetClient_SendCheat(&g_cl[0], CHEAT_HEAL); Run(300.0);
        Check(g_srv.c[0].vit.hp == vc->maxHealth && g_srv.c[0].vit.extra == vc->maxExtra && g_cl[0].vit.hp == 255 && g_cl[0].vit.extra == 255, "FULL HEAL: health and extra health to the top, and the screen knows");
        NetVitals_Damage(&g_srv.c[0].vit, vc, vc->maxExtra);
        NetClient_SendCheat(&g_cl[0], CHEAT_EXTRA); NetClient_SendCheat(&g_cl[0], CHEAT_EXTRA); Run(300.0);
        Check(g_srv.c[0].vit.extra == vc->maxExtra, "+25 extra health, twice, from none: the 50 it can hold");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_EXTRA), "and a third does nothing (it is full)");
        NetClient_SendCheat(&g_cl[0], CHEAT_DOWN); Run(300.0);
        Check(g_srv.c[0].vit.status == NETV_DOWNED && g_cl[0].vit.status == 1, "GET DOWNED: downed (the extra health goes before it: it takes a big blow, and that is what the cheat is)");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_HEAL) && g_srv.c[0].vit.hp == 0.0f && !NetServer_Cheat(&g_srv, 0, CHEAT_DOWN), "a full heal does not bring a downed player up (that is REVIVE), and a downed player cannot be downed again");
        NetClient_SendCheat(&g_cl[0], CHEAT_REVIVE); Run(300.0);
        Check(g_srv.c[0].vit.status == NETV_ALIVE && g_srv.c[0].vit.hp >= vc->maxHealth * vc->reviveHealth - 0.5f && g_cl[0].vit.status == 0, "REVIVE ME: up again with the health of a teammate's revive");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_REVIVE), "and a revive of a standing player does nothing");
        NetVitals_Damage(&g_srv.c[0].vit, vc, 1000.0f); NetVitals_Damage(&g_srv.c[0].vit, vc, 1.0f);
        Check(g_srv.c[0].vit.status == NETV_AUDIENCE && NetServer_Cheat(&g_srv, 0, CHEAT_REVIVE) && g_srv.c[0].vit.status == NETV_ALIVE, "REVIVE ME also brings a player back from the audience");
        Finish();

        // weapons
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_PISTOL); Run(300.0);
        Check(g_srv.c[0].arsenal.owned[WEAPON_PISTOL] && g_srv.c[0].arsenal.current == WEAPON_PISTOL && g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == Weapon_Def(WEAPON_PISTOL)->pickupAmmo && g_cl[0].gear.cur == WEAPON_PISTOL, "GIVE PISTOL: in the hand, loaded, and the screen shows it");
        NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_PIPE); NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_SHOTGUN); Run(400.0);
        Check(Arsenal_EquippedCount(&g_srv.c[0].arsenal) == 2 && g_srv.c[0].arsenal.current == WEAPON_SHOTGUN && g_srv.c[0].arsenal.owned[WEAPON_SHOTGUN] && g_srv.c[0].arsenal.owned[WEAPON_PISTOL] && !g_srv.c[0].arsenal.owned[WEAPON_PIPE], "a third weapon replaces the one in hand (the pipe, given last: two at most), and nothing is dropped on the floor");
        NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_RIFLE); Run(300.0);
        Check(g_srv.c[0].arsenal.current == WEAPON_RIFLE && g_srv.c[0].arsenal.owned[WEAPON_PISTOL] && !g_srv.c[0].arsenal.owned[WEAPON_SHOTGUN] && g_srv.c[0].arsenal.mag[WEAPON_RIFLE] == Weapon_Def(WEAPON_RIFLE)->pickupAmmo, "GIVE RIFLE: the rifle in hand, loaded, in the shotgun's place, the pistol still held");
        g_srv.c[0].arsenal.mag[WEAPON_RIFLE] = 1;
        NetClient_SendCheat(&g_cl[0], CHEAT_GIVE_RIFLE); Run(300.0);
        Check(g_srv.c[0].arsenal.mag[WEAPON_RIFLE] == Weapon_Def(WEAPON_RIFLE)->pickupAmmo, "giving a weapon already held loads it again");
        Finish();

        // the world
        g_cheatsOn = 1;
        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        const int stocked = PickupPool_Count(&g_srv.items);
        PickupPool_Clear(&g_srv.items);
        NetClient_SendCheat(&g_cl[0], CHEAT_RESTOCK); Run(300.0);
        Check(stocked >= 2 && PickupPool_Count(&g_srv.items) == stocked, "RESTOCK WEAPONS: the floor's weapons are put back as they were laid");
        const int creatures = GvexWorld_Count(g_srv.gvex);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        g_srv.c[0].player.position = (Vector3){ c.x + 30.0f, c.y, c.z + 30.0f };
        const Vector3 farAway = g_srv.c[0].player.position;
        Check(NetServer_Cheat(&g_srv, 0, CHEAT_TP_CREATURE), "(GO TO A GHOUL found a spot)");
        GvexRecord now[GVEX_MAX_CREATURES]; const int nn = GvexWorld_Records(g_srv.gvex, now, GVEX_MAX_CREATURES);
        float nearest = 1e9f; for (int i = 0; i < nn; ++i) { const float d = hypotf(now[i].x - g_srv.c[0].player.position.x, now[i].z - g_srv.c[0].player.position.z); if (d < nearest) nearest = d; }
        Check(creatures > 0 && nearest > 1.9f && nearest < 2.6f && hypotf(g_srv.c[0].player.position.x - farAway.x, g_srv.c[0].player.position.z - farAway.z) > 5.0f, "GO TO A GHOUL: the player is put 2 m or so from the nearest ghoul (not inside it), from wherever they were");
        Run(300.0);
        Check(hypotf(g_cl[0].player.position.x - g_srv.c[0].player.position.x, g_cl[0].player.position.z - g_srv.c[0].player.position.z) < 4.0f, "and their own screen has followed them there");
        NetClient_SendCheat(&g_cl[0], CHEAT_KILL_ALL); Run(400.0);
        NetMonsterView va[NET_MAX_MONSTERS], vb[NET_MAX_MONSTERS];
        Check(GvexWorld_Count(g_srv.gvex) == 0 && NetClient_MonsterViews(&g_cl[0], g_now, va, NET_MAX_MONSTERS) == 0 && NetClient_MonsterViews(&g_cl[1], g_now, vb, NET_MAX_MONSTERS) == 0, "KILL ALL GHOULS: none left on the server, and none on either screen");
        Check(!NetServer_Cheat(&g_srv, 0, CHEAT_KILL_ALL) && !NetServer_Cheat(&g_srv, 0, CHEAT_TP_CREATURE), "and with none left, killing them or going to one does nothing");
        g_cheatsOn = 0;
        Finish();
    }

    printf("who the audience can watch\n");
    {
        static NetClient cx;
        memset(&cx, 0, sizeof cx);
        cx.id = 0; cx.snapCount = 1; cx.snaps[0].n = 3;
        cx.snaps[0].r[0] = (NetRemote){ 1, 0, 0, 0, 0, 0, NET_REM_DOWNED, 0, 0 };
        cx.snaps[0].r[1] = (NetRemote){ 2, 0, 0, 0, 0, 0, NET_REM_GROUNDED, 0, 0 };
        cx.snaps[0].r[2] = (NetRemote){ 3, 0, 0, 0, 0, 0, NET_REM_AUDIENCE, 0, 0 };
        Check(NetClient_NextSpectatable(&cx, -1) == 2, "of a downed player, a standing one and one in the audience, the standing one is watched first");
        Check(NetClient_NextSpectatable(&cx, 2) == 2, "and after it, with nobody else standing, it comes round to the same one (never the downed, never the audience, never oneself)");
        Check(NetClient_CanSpectate(&cx, 1) && NetClient_CanSpectate(&cx, 2) && !NetClient_CanSpectate(&cx, 3) && !NetClient_CanSpectate(&cx, 0) && !NetClient_CanSpectate(&cx, -1) && !NetClient_CanSpectate(&cx, 9), "the downed can be watched, the audience, oneself, and ids that do not exist cannot");
        cx.snaps[0].r[0].flags = 0;
        Check(NetClient_NextSpectatable(&cx, -1) == 1 && NetClient_NextSpectatable(&cx, 1) == 2 && NetClient_NextSpectatable(&cx, 2) == 1, "two standing: one after the other, round and round");
        cx.snaps[0].r[1].flags = NET_REM_DOWNED; cx.snaps[0].r[0].flags = NET_REM_DOWNED;
        Check(NetClient_NextSpectatable(&cx, -1) == 1, "with only downed players left, a downed one is watched");
        cx.snaps[0].r[0].flags = NET_REM_AUDIENCE; cx.snaps[0].r[1].flags = NET_REM_AUDIENCE;
        Check(NetClient_NextSpectatable(&cx, -1) == -1, "and with everybody out there is nobody to watch");
        cx.snapCount = 0;
        Check(NetClient_NextSpectatable(&cx, -1) == -1 && NetClient_RemoteFlags(&cx, 1) == 0, "and with no snapshot yet, nobody and no flags");
    }

    printf("the server frees its world\n");
    {
        NetServer s;
        NetServer_Init(&s, SEED, FLOOR);
        Check(s.gvex != NULL && GvexWorld_Count(s.gvex) == 6 + 2 * FLOOR, "a server made with TOWER_GVEX has its creatures");
        NetServer_Free(&s);
        Check(s.gvex == NULL, "and gives them up, once (the sanitizer says whether it all came back)");
        NetServer_Free(&s);
        Check(1, "twice is harmless");
    }

    printf("\nGame modes (docs/modes.md): the teams, and players hurting each other\n");
    {
        NetModes_Defaults();
        // The Welcome says the mode and the team; the screens know each other's team.
        g_mode = 1;                                                                                  // FREE FOR ALL
        World(30.0f, 0.0f, 0.0f); Run(1500.0);
        Check(g_cl[0].mode == 1 && g_cl[1].mode == 1 && g_srv.mode == 1, "free for all: both screens were told the game mode in the Welcome");
        Check(g_srv.c[0].team == 0 && g_srv.c[1].team == 1 && g_cl[0].team == 0 && g_cl[1].team == 1, "each player is a team of one, and was told which");
        Check(NetClient_RemoteTeam(&g_cl[0], 1) == 1 && NetClient_RemoteTeam(&g_cl[1], 0) == 0 && NetClient_RemoteTeam(&g_cl[0], 3) == 255, "each screen is told the other's team in every snapshot, and has nobody else's");
        Check(!NetClient_IsFriend(&g_cl[0], 1) && !NetClient_IsFriend(&g_cl[1], 0), "and neither is a friend of the other");
        Finish();
        g_mode = 0;                                                                                  // TEAM
        World(30.0f, 0.0f, 0.0f); Run(1500.0);
        Check(g_cl[0].mode == 0 && g_srv.mode == 0 && g_srv.c[0].team == 0 && g_srv.c[1].team == 0 && g_cl[1].team == 0, "team: the same team, told so");
        Check(NetClient_IsFriend(&g_cl[0], 1) && NetClient_IsFriend(&g_cl[1], 0), "and each is a friend of the other");
        Finish();
        g_mode = 7;                                                                                  // a mode that does not exist
        World(30.0f, 0.0f, 0.0f); Run(800.0);
        Check(g_srv.mode == 0 && g_cl[0].mode == 0, "a mode that does not exist is mode 0");
        Finish();
        g_mode = 0;

        // Team: players do not hurt each other, with a gun or with their hands.
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        if (Arena(4.0f)) {
            ArmPistol(0);
            Run(600.0);
            const float hp0 = g_srv.c[1].vit.hp; const unsigned fired0 = g_srv.c[0].shotsFired;
            uint8_t h0, k0; NetClient_HitCounts(&g_cl[0], &h0, &k0);
            Pull(0, 3); Run(300.0);
            uint8_t h1, k1; NetClient_HitCounts(&g_cl[0], &h1, &k1);
            Check(g_srv.c[0].shotsFired == fired0 + 3 && g_srv.c[1].vit.hp == hp0 && g_srv.c[0].pvpHits == 0 && h1 == h0, "team: three shots at a teammate in the open do nothing to them and the shooter's screen shows no hit");
            g_srv.c[0].arsenal.current = WEAPON_HANDS;
            g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x) * 0.2f, g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) * 0.2f };     // 0.8 m in front
            Run(600.0);
            g_fire[0] = 1; Run(1200.0); g_fire[0] = 0;
            Check(g_srv.c[1].vit.hp == hp0 && g_srv.c[0].pvpHits == 0, "and so do fists");
        } else Check(0, "(no clear stretch of floor found for the team test)");
        Finish();
    }

    printf("\nFree for all: a shot, a kill, the respawn\n");
    {
        g_mode = 1;
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        Check(Arena(4.0f), "a clear stretch of floor to fight on");
        ArmPistol(0);
        Run(600.0);
        const WeaponDef *pistol = Weapon_Def(WEAPON_PISTOL);
        const float full = VitalsConfig_Get()->maxHealth;
        uint8_t h0, k0; NetClient_HitCounts(&g_cl[0], &h0, &k0);
        const float kx = g_pinPos[1].x - g_pinPos[0].x, kz = g_pinPos[1].z - g_pinPos[0].z;
        const unsigned fired = g_srv.c[0].shotsFired;
        g_fire[0] = 1;
        for (int ms = 0; ms < 3000 && g_srv.c[0].pvpHits == 0; ++ms) Run(1.0);
        g_fire[0] = 0;
        Check(g_srv.c[0].shotsFired == fired + 1 && g_srv.c[0].pvpHits == 1 && g_srv.c[0].pvpKills == 0, "one pull of the trigger hurts the other player once");
        const float lost = full - g_srv.c[1].vit.hp;
        printf("    (the shot took %.2f of %.1f health at 4 m)\n", lost, full);
        Check(lost > 0.0f && lost <= pistol->damage + 0.01f && lost > pistol->damage * 0.6f, "by about the pistol's damage (less what the distance takes off)");
        const float k = hypotf(g_srv.c[1].player.knock.x, g_srv.c[1].player.knock.z);
        Check(k > PLAYER_KNOCKBACK_SPEED * 0.25f && k < PLAYER_KNOCKBACK_SPEED * 0.42f && g_srv.c[1].player.knock.x * kx + g_srv.c[1].player.knock.z * kz > 0.0f, "and shoves them away from the shooter, a little (the pistol's knockback, 0.15, is 3/8 of a blow's 0.4)");
        Run(300.0);
        uint8_t h1, k1; NetClient_HitCounts(&g_cl[0], &h1, &k1);
        Check((uint8_t)(h1 - h0) == 1 && k1 == k0, "the shooter's screen counts the hit (the marker) and no kill");
        Check(g_cl[1].vit.hp < 255 && g_cl[1].vit.status == NETV_ALIVE, "the other player's screen is told their health fell");
        // keep shooting until they are out
        for (int tries = 0; tries < 12 && g_srv.c[1].vit.status == NETV_ALIVE; ++tries) { Pull(0, 1); Run(120.0); }
        Check(g_srv.c[1].vit.status == NETV_AUDIENCE && g_srv.c[1].vit.hp == 0.0f, "at 0 health a player in free for all is out at once: no downed state, nothing to bleed out");
        Check(g_srv.c[0].pvpKills == 1 && g_srv.c[0].pvpHits >= 4, "and the shooter has the kill");
        Run(200.0);
        uint8_t h2, k2; NetClient_HitCounts(&g_cl[0], &h2, &k2);
        Check((uint8_t)(k2 - k0) == 1, "the shooter's screen counts it as a kill");
        Check(g_cl[1].vit.status == NETV_AUDIENCE && (NetClient_RemoteFlags(&g_cl[0], 1) & NET_REM_AUDIENCE), "both screens show them out");
        const float wait = NetClient_RespawnLeft(&g_cl[1]);
        Check(wait > 0.5f && wait <= 1.0f, "the one who is out is told how much of the wait is left");
        // the wait, then back: at the start, full health, nothing in their hands, the same team
        g_pinOn = 0;
        g_srv.c[1].bag[AMMO_PISTOL] = 12; Arsenal_Give(&g_srv.c[1].arsenal, WEAPON_PISTOL);        // (they had something: it does not come back with them)
        Run(3500.0);
        Check(g_srv.c[1].vit.status == NETV_AUDIENCE && NetClient_RespawnLeft(&g_cl[1]) < wait - 0.2f && NetClient_RespawnLeft(&g_cl[1]) > 0.0f, "the wait runs down on their screen, and they are still out after 3.7 s of the 5");
        Run(2500.0);
        const NetMode *ffa = NetModes_Get(1);
        Check(ffa->respawnSecs == 5.0f && g_srv.c[1].vit.status == NETV_ALIVE && g_srv.c[1].vit.hp == full, "after the mode's 5 seconds they are back at full health");
        Check(g_srv.c[1].arsenal.current == WEAPON_HANDS && !g_srv.c[1].arsenal.owned[WEAPON_PISTOL] && g_srv.c[1].bag[AMMO_PISTOL] == 0, "with nothing in their hands but their fists, and nothing in the bag");
        Check(hypotf(g_srv.c[1].player.position.x - g_srv.map.startX, g_srv.c[1].player.position.z - g_srv.map.startZ) < 2.0f, "at the start of the floor");
        Check(g_srv.c[1].team == 1 && g_cl[1].vit.status == NETV_ALIVE && NetClient_RespawnLeft(&g_cl[1]) == 0.0f, "on their own team still, and their screen has them alive");
        Check(g_cl[1].corrections > 0 || g_cl[1].hardSnaps > 0, "(their screen took the jump back to the start as a correction)");
        Finish();
        g_mode = 0;
    }

    printf("\nGame modes: where a shot has to go to hit a player\n");
    {
        g_mode = 1;
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        Check(Arena(4.0f), "a clear stretch of floor to fight on");
        ArmPistol(0);
        const float base = g_yaw[0];
        Run(700.0);
        struct { const char *what; float dyaw, pitch; int hit; } c[] = {
            { "straight at the other player", 0.0f, 0.0f, 1 },
            { "22 cm to one side, inside the body's width", 0.055f, 0.0f, 1 },
            { "22 cm to the other", -0.055f, 0.0f, 1 },
            { "64 cm to one side, well outside it", 0.16f, 0.0f, 0 },
            { "64 cm to the other", -0.16f, 0.0f, 0 },
            { "a metre over their head", 0.0f, 0.19f, 0 },
            { "well below their feet", 0.0f, -0.28f, 0 },
        };
        for (size_t i = 0; i < sizeof c / sizeof c[0]; ++i) {
            g_yaw[0] = base + c[i].dyaw; g_pitch[0] = c[i].pitch;
            Run(200.0);
            const unsigned before = g_srv.c[0].pvpHits;
            Pull(0, 1); Run(250.0);
            char what[160];
            snprintf(what, sizeof what, "a shot %s %s", c[i].what, c[i].hit ? "hits" : "misses");
            Check((g_srv.c[0].pvpHits == before + 1) == (c[i].hit != 0) && g_srv.c[0].pvpHits <= before + 1, what);
        }
        // a player who is out cannot be hurt again
        g_yaw[0] = base; g_pitch[0] = 0.0f;
        NetVitals_Kill(&g_srv.c[1].vit);
        Run(200.0);
        const unsigned before = g_srv.c[0].pvpHits, killsBefore = g_srv.c[0].pvpKills;
        Pull(0, 2); Run(250.0);
        Check(g_srv.c[0].pvpHits == before && g_srv.c[0].pvpKills == killsBefore && g_srv.c[1].vit.status == NETV_AUDIENCE, "a player who is out is not hurt again, and is not a kill twice (a shot goes past)");
        Finish();
        g_mode = 0;
    }

    printf("\nGame modes: the other players as bodies, where the shooter's screen had them\n");
    {
        g_mode = 1;
        World(30.0f, 0.0f, 0.0f); Run(2500.0);
        const uint32_t T = g_srv.tick;
        Check(T >= 60, "(set up: the server has run long enough to have history to rewind into)");
        const Vector3 P = g_srv.c[1].player.position;
        const Vector3 farX = { P.x + 12.0f, P.y, P.z }, farZ = { P.x, P.y, P.z + 12.0f };
        for (uint32_t t = T - 40; t < T; ++t) { NetHistory_Begin(&g_srv.hist, t); NetHistory_Set(&g_srv.hist, t, 0, g_srv.c[0].player.position, 0.0f); NetHistory_Set(&g_srv.hist, t, 1, t < T - 20 ? farZ : (t < T - 7 ? farX : P), 0.0f); }
        NetShootTarget tg[NET_MAX_PLAYERS];
        int n = NetServer_PlayerTargets(&g_srv, 0, 0, tg);
        Check(n == 1 && tg[0].id == 0xFF00u + 1u && Near(tg[0].pos.x, P.x) && Near(tg[0].pos.z, P.z), "with no lag the other player is a body where they are now (and the shooter is not a body of their own shot)");
        Check(tg[0].radius == VitalsConfig_Get()->bodyRadius && tg[0].height == VitalsConfig_Get()->bodyHeight, "with the radius and height of vitals.mdix");
        NetServer_PlayerTargets(&g_srv, 0, 3, tg);
        Check(Near(tg[0].pos.x, P.x) && Near(tg[0].pos.z, P.z), "a lag of 3 ticks: they were here then too");
        NetServer_PlayerTargets(&g_srv, 0, 10, tg);
        Check(Near(tg[0].pos.x, farX.x) && Near(tg[0].pos.z, farX.z), "a lag of 10 ticks: they were 12 m along x then, and that is the body to shoot at");
        NetServer_PlayerTargets(&g_srv, 0, 30, tg);
        Check(Near(tg[0].pos.x, farX.x) && Near(tg[0].pos.z, farX.z), "a lag of 30 is held to 20 ticks: along x, not along z");
        NetServer_PlayerTargets(&g_srv, 0, 255, tg);
        Check(Near(tg[0].pos.x, farX.x) && Near(tg[0].pos.z, farX.z), "and a lag of 255 is the same: nobody gets further back");
        Check(NetServer_PlayerTargets(&g_srv, 1, 0, tg) == 1 && tg[0].id == 0xFF00u, "and the other way: the first player is the body of the second's shot");
        // the fists: where the puncher saw them
        const WeaponDef *hands = Weapon_Def(WEAPON_HANDS);
        const Vector3 eye = { P.x - 0.9f, P.y + 0.72f, P.z };
        uint8_t slots[NET_MAX_PLAYERS];
        const float yawPlusX = YawAlong(1.0f, 0.0f);
        Check(NetServer_MeleePlayers(&g_srv, 0, 0, eye, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 1 && slots[0] == 1, "with no lag a blow 0.9 m from them, facing them, reaches them");
        Check(NetServer_MeleePlayers(&g_srv, 0, 3, eye, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 1, "a lag of 3 ticks: they were here then too: hit");
        Check(NetServer_MeleePlayers(&g_srv, 0, 10, eye, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 0, "a lag of 10 ticks: they were 12 m away then, and the screen showed them there: miss");
        const Vector3 eyeFar = { farX.x - 0.9f, farX.y + 0.72f, farX.z };
        Check(NetServer_MeleePlayers(&g_srv, 0, 0, eyeFar, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 0, "(the same blow, 12 m along, misses with no lag: the rewind is what makes it land)");
        Check(NetServer_MeleePlayers(&g_srv, 0, 10, eyeFar, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 1, "and with a lag of 10 it lands");
        Check(NetServer_MeleePlayers(&g_srv, 0, 0, eye, yawPlusX, hands, slots, 0) == 0, "the list is held to the room given");
        Finish();
        g_mode = 0;
        World(30.0f, 0.0f, 0.0f); Run(1500.0);
        Check(NetServer_PlayerTargets(&g_srv, 0, 0, tg) == 0 && NetServer_MeleePlayers(&g_srv, 0, 0, eye, yawPlusX, hands, slots, NET_MAX_PLAYERS) == 0, "in team there are no bodies: a teammate is not a target");
        Finish();
    }

    printf("\nGame modes: fists, walls, god mode, and a creature's blow\n");
    {
        g_mode = 1;
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        Check(Arena(3.0f), "a clear stretch of floor to fight on");
        g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x) * 0.3f, g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) * 0.3f };      // 0.9 m in front
        g_srv.c[1].player.position = g_pinPos[1];
        Run(600.0);
        const float full = VitalsConfig_Get()->maxHealth, blow = Weapon_Def(WEAPON_HANDS)->damage;
        g_fire[0] = 1;
        for (int ms = 0; ms < 4000 && g_srv.c[0].pvpHits == 0; ++ms) Run(1.0);
        g_fire[0] = 0;
        Check(g_srv.c[0].pvpHits == 1 && fabsf((full - g_srv.c[1].vit.hp) - blow) < 0.01f, "a punch that lands hurts the other player by the fists' damage");
        const float kn = hypotf(g_srv.c[1].player.knock.x, g_srv.c[1].player.knock.z);
        Check(kn > PLAYER_KNOCKBACK_SPEED * 0.6f && kn <= PLAYER_KNOCKBACK_SPEED * 1.01f, "and shoves them away");
        Check(g_srv.c[0].arsenal.current == WEAPON_HANDS && Weapon_Def(WEAPON_HANDS)->reach > 1.0f && Weapon_Def(WEAPON_HANDS)->reach < 2.5f, "(the fists reach 1.7 m)");
        uint8_t h0, k0; Run(300.0); NetClient_HitCounts(&g_cl[0], &h0, &k0);
        Check(h0 >= 1, "the puncher's screen counts it");
        // a punch that takes the last of the health kills
        g_srv.c[1].vit.hp = 4.0f; g_srv.c[1].vit.sinceHit = 0.0f;
        g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x), g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) };
        g_fire[0] = 1;
        for (int ms = 0; ms < 4000 && g_srv.c[1].vit.status == NETV_ALIVE; ++ms) Run(1.0);
        g_fire[0] = 0;
        Run(300.0);
        { uint8_t hk, kk; NetClient_HitCounts(&g_cl[0], &hk, &kk);
          Check(g_srv.c[1].vit.status == NETV_AUDIENCE && g_srv.c[0].pvpKills == 1 && kk >= 1, "a punch that takes the last of a player's health puts them out, and the puncher's screen counts the kill"); }
        g_srv.c[1].vit.status = NETV_ALIVE; g_srv.c[1].vit.hp = VitalsConfig_Get()->maxHealth; g_srv.c[1].outT = 0.0f;
        Run(2000.0);
        // too far: 3 m is out of the fists' reach
        g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x) * (3.0f / 0.9f), g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) * (3.0f / 0.9f) };
        g_srv.c[1].player.position = g_pinPos[1];
        Run(600.0);
        {
            const unsigned hitsFar = g_srv.c[0].pvpHits;
            g_fire[0] = 1; Run(1500.0); g_fire[0] = 0;
            Check(g_srv.c[0].pvpHits == hitsFar, "a player 3 m away is out of the fists' reach");
            g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x) * (0.9f / 3.0f), g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) * (0.9f / 3.0f) };
        }
        // behind the puncher: out of the arc
        g_pinPos[1] = (Vector3){ g_pinPos[0].x - (g_pinPos[1].x - g_pinPos[0].x), g_pinPos[0].y, g_pinPos[0].z - (g_pinPos[1].z - g_pinPos[0].z) };
        g_srv.c[1].player.position = g_pinPos[1];
        Run(600.0);
        const unsigned hits = g_srv.c[0].pvpHits; const float hp = g_srv.c[1].vit.hp;
        g_fire[0] = 1; Run(1500.0); g_fire[0] = 0;
        Check(g_srv.c[0].pvpHits == hits && g_srv.c[1].vit.hp >= hp, "a player standing behind the puncher is not reached");
        // god mode takes nothing
        g_srv.c[1].cheat |= NET_CHEAT_GOD;
        g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[0].x - g_pinPos[1].x) * 1.0f, g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[0].z - g_pinPos[1].z) * 1.0f };
        g_srv.c[1].player.position = g_pinPos[1];
        Run(600.0);
        const float hpGod = g_srv.c[1].vit.hp;
        g_fire[0] = 1; Run(1500.0); g_fire[0] = 0;
        Check(g_srv.c[1].vit.hp >= hpGod && g_srv.c[0].pvpHits == hits, "god mode: the blow does nothing (their health only comes back) and does not count as a hit");
        g_srv.c[1].cheat = 0;
        Finish();

        // a wall between them stops the shot
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        Vector3 wa, wb; float wyaw;
        if (FindWalled(&wa, &wb, &wyaw)) {
            KillAll();
            g_pinPos[0] = wa; g_pinPos[1] = wb; g_yaw[0] = wyaw; g_pinOn = 1;
            ArmPistol(0);
            Run(700.0);
            const float hp0 = g_srv.c[1].vit.hp;
            Pull(0, 3); Run(300.0);
            Check(g_srv.c[1].vit.hp == hp0 && g_srv.c[0].pvpHits == 0, "free for all: three shots at a player on the other side of a wall do nothing to them");
        } else Check(0, "(no pair of spots with a wall between them found)");
        Finish();

        // a creature's blow in free for all puts a player out at once; in team the player is downed
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        g_srv.c[1].vit.status = NETV_DOWNED; g_srv.c[1].vit.hp = 0.0f; g_srv.c[1].vit.bleed = 30.0f;
        Run(200.0);
        Check(g_srv.c[1].vit.status == NETV_AUDIENCE, "free for all: a player a creature has put at 0 health is out at once, not downed");
        Finish();
        g_mode = 0;
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        g_srv.c[1].vit.status = NETV_DOWNED; g_srv.c[1].vit.hp = 0.0f; g_srv.c[1].vit.bleed = 30.0f;
        Run(2000.0);
        Check(g_srv.c[1].vit.status == NETV_DOWNED, "team: the same player is downed, and bleeds");
        g_srv.c[1].vit.status = NETV_AUDIENCE;
        Run(8000.0);
        Check(g_srv.c[1].vit.status == NETV_AUDIENCE, "and one who is out stays out: team has no respawn");
        Check(NetClient_RespawnLeft(&g_cl[1]) == 0.0f, "(and their screen is told of no wait)");
        Finish();
    }

    printf("\nGame modes: two teams (a mode of the file's kind with two teams, downed, and no respawn)\n");
    {
        NetMode rows[3] = { *NetModes_Get(0), *NetModes_Get(1), { "duel", "DUEL", 2, true, 0.0f } };
        NetModes_Set(rows, 3);
        g_mode = 2;
        World(30.0f, 0.0f, 0.0f); Run(1500.0);
        Check(g_srv.c[0].team == 0 && g_srv.c[1].team == 1 && !NetClient_IsFriend(&g_cl[0], 1), "two teams: the second player is dealt to the other team");
        Finish();
        World(30.0f, 0.0f, 0.0f); Run(600.0);
        Check(Arena(4.0f), "a clear stretch of floor to fight on");
        ArmPistol(0);
        Run(600.0);
        for (int tries = 0; tries < 12 && g_srv.c[1].vit.status == NETV_ALIVE; ++tries) { Pull(0, 1); Run(120.0); }
        Check(g_srv.c[1].vit.status == NETV_DOWNED && g_srv.c[1].vit.hp == 0.0f && g_srv.c[0].pvpKills == 1, "at 0 health a player in a mode with a downed state is downed (and the shooter has the kill)");
        Run(300.0);
        Check((NetClient_RemoteFlags(&g_cl[0], 1) & NET_REM_DOWNED) && g_cl[1].vit.status == NETV_DOWNED, "both screens show them down");
        // an enemy cannot heal them, and the screen does not offer it
        g_srv.c[0].arsenal.current = WEAPON_HANDS;
        g_pinPos[1] = (Vector3){ g_pinPos[0].x + (g_pinPos[1].x - g_pinPos[0].x) * 0.3f, g_pinPos[0].y, g_pinPos[0].z + (g_pinPos[1].z - g_pinPos[0].z) * 0.3f };
        g_srv.c[1].player.position = g_pinPos[1];
        g_use[0] = 1; Run(4500.0); g_use[0] = 0;
        Check(g_srv.c[1].vit.status == NETV_DOWNED && g_srv.c[1].vit.heal == 0.0f, "the other team's player holding USE beside them heals nothing");
        uint8_t did = 0;
        Check(!NetClient_NearestDowned(&g_cl[0], g_now, 3.0f, &did), "and the screen does not offer to revive an enemy");
        // one more hit while downed ends them
        g_fire[0] = 1;
        for (int ms = 0; ms < 4000 && g_srv.c[1].vit.status == NETV_DOWNED; ++ms) Run(1.0);
        g_fire[0] = 0;
        Check(g_srv.c[1].vit.status == NETV_AUDIENCE && g_srv.c[0].pvpKills == 2, "any hit on a downed player puts them out, and counts as a kill");
        Check(hypotf(g_srv.c[1].player.knock.x, g_srv.c[1].player.knock.z) < 0.01f, "(a player who is already down is not shoved: only a standing one is)");
        Finish();
        NetModes_Defaults();
        g_mode = 0;
    }

    printf("\n%s (%d failures of %d checks)\n", g_failures ? "FAILED" : "ALL PASSED", g_failures, g_checks);
    return g_failures ? 1 : 0;
}
#endif
