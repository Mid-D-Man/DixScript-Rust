// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/testing.md, section "tests/net_gvex_test.c"
// ============================================================================
// Headless test of the creatures in a session (slice S1 of docs/gvex_session.md): a server with its world of creatures, two clients over a link with
// latency, jitter and loss, and what each client is shown. The same ghouls on both screens, where the server has them (a tick or three behind),
// the same looks as the single-player game gives its cylinders, a creature killed on the server gone from both screens, and the wire format of a
// full snapshot. It needs the Flecs object, so it is built by tests/gvex_check.sh (exit 77, SKIP, where that is not possible; its name ends in _test so that run_tests.sh does not build it with a plain line):
//   cc -O1 -std=c99 -DNET_GVEX_HEADLESS_TEST -DTOWER_GVEX=1 -Isrc -Iraylib/src -Ithird_party/flecs tests/net_gvex_test.c src/net/net_wire.c src/net/net_proto.c src/net/net_loopback.c src/net/net_move_sim.c src/net/net_server.c src/weapons/weapons.c src/net/net_vitals.c src/net/net_gear.c src/weapons/pickups.c src/net/net_vitals_load.c src/config/game_config.c src/config/config_baked.c src/config/mdix_doc.c src/config/mdix_web.c src/projectiles/projectile_config.c src/projectiles/projectile_patterns.c src/flashlight/flashlight.c src/net/net_history.c src/net/net_client.c src/gvex/gvex_world.c third_party/flecs/tob_flecs.c src/player/player_controller.c src/dungeon/staircase.c src/dungeon/stair_collision.c src/dungeon/dungeon_generator.c src/dungeon/dungeon_probes.c -lm -lpthread -o net_gvex_test
#ifdef NET_GVEX_HEADLESS_TEST
#include <math.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

#include "config/game_config.h"
#include "enemies/enemy_plan.h"
#include "gvex/gvex_world.h"
#include "net/net_client.h"
#include "net/net_loopback.h"
#include "net/net_server.h"
#include "net/net_gear.h"
#include "net/net_vitals.h"
#include "net/net_wire.h"
#include "weapons/weapons.h"

void DrawCube(Vector3 p, float w, float h, float l, Color c) { (void)p; (void)w; (void)h; (void)l; (void)c; }
void DrawCylinderEx(Vector3 a, Vector3 b, float r0, float r1, int sides, Color c) { (void)a; (void)b; (void)r0; (void)r1; (void)sides; (void)c; }
bool CheckObstacleCollision(Vector3 pos, float radius) { (void)pos; (void)radius; return false; }

static int g_failures = 0, g_checks = 0;
static void Check(int ok, const char *what) { ++g_checks; printf("  [%s] %s\n", ok ? "pass" : "FAIL", what); if (!ok) ++g_failures; }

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
static int g_cheatsOn;                                     // set by the test before World(): the server allows the cheat panel's cheats (and says so in its Welcome)
static int g_use[2];                                       // set by the test: the client holds the use button (heals a downed teammate)
static int g_fire[2];                                      // set by the test: the client holds the fire button
static float g_yaw[2];                                     // and which way it looks (radians)
static NetCmd Cmd(void *user, uint32_t tick)
{
    (void)tick;
    const int k = (int)((int *)user - g_sprint), sprint = *(int *)user;
    const uint16_t once = g_press[k]; g_press[k] = 0;
    return NetCmd_Make(0, sprint ? 1.0f : 0.0f, g_yaw[k], 0, (uint16_t)((sprint ? NET_BTN_SPRINT : 0) | (g_fire[k] ? NET_BTN_FIRE : 0) | (g_use[k] ? NET_BTN_USEHELD : 0) | once));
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
    memset(&g_keep, 0, sizeof g_keep);
    NetServer_Init(&g_srv, SEED, FLOOR);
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
    const double end = g_now + ms; double nextKeep = g_now;
    while (g_now < end) { if (g_keep.on && g_now >= nextKeep) { Keep(); nextKeep = g_now + 30.0; } Step1ms(); }
}
static void Finish(void) { NetServer_Free(&g_srv); }

// A creature (other than skipId) with clear floor to one side of it, and which side: (dx, dz) points from the creature to where a player can stand.
static int FindSide(int *outId, float *dx, float *dz, int skipId)
{
    GvexRecord rec[GVEX_MAX_CREATURES];
    const int n = GvexWorld_Records(g_srv.gvex, rec, GVEX_MAX_CREATURES);
    static const float dirs[4][2] = { { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } };
    for (int i = 0; i < n; ++i) {
        if (rec[i].id == skipId) continue;
        for (int k = 0; k < 4; ++k) {
            int clear = 1;
            for (float d = 0.8f; d <= 3.0f; d += 0.2f) {
                const float px = rec[i].x + dirs[k][0] * d, pz = rec[i].z + dirs[k][1] * d;
                if (EnemyWalk_Blocked(&g_srv.map, px, pz, 0.7f) || !EnemyWalk_LineOfSight(&g_srv.map, (Vector3){ rec[i].x, 0, rec[i].z }, (Vector3){ px, 0, pz })) { clear = 0; break; }
            }
            if (clear) { *outId = rec[i].id; *dx = dirs[k][0]; *dz = dirs[k][1]; return 1; }
        }
    }
    return 0;
}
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
        Check(n - n0 == 3u * 18u + 19u * NET_MAX_MONSTERS, "a creature costs 19 bytes and another player 18");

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
        int weaponsOnly = PickupPool_Count(&g_srv.items) >= 2;
        for (int i = 0; i < MAX_PICKUPS; ++i) if (g_srv.items.p[i].active && !(g_srv.items.p[i].kind == PICKUP_PIPE || g_srv.items.p[i].kind == PICKUP_PISTOL || g_srv.items.p[i].kind == PICKUP_SHOTGUN || g_srv.items.p[i].kind == PICKUP_RIFLE)) weaponsOnly = 0;
        Check(weaponsOnly, "the server's floor has weapons on it, and nothing else (the rest come with the inventory)");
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

    printf("weapons in hand: a pipe hits harder and wears; a gun is held but does not fire yet\n");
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

        World(30.0f, 4.0f, 0.0f);
        Run(600.0);
        FindSide(&id, &dx, &dz, -1); RecOf(id, &c);
        Arsenal_Give(&g_srv.c[0].arsenal, WEAPON_PISTOL); Arsenal_Fill(&g_srv.c[0].arsenal, WEAPON_PISTOL, 7);
        Stand(0, &c, dx, dz, 1.2f, 1);
        KEEP(0, id, dx, dz, 1.2f, 1);
        g_fire[0] = 1; Run(2000.0); g_fire[0] = 0; Run(200.0);
        RecOf(id, &after);
        Check(after.health == c.maxHealth && g_srv.c[0].arsenal.mag[WEAPON_PISTOL] == 7, "a pistol in hand, the fire button held for two seconds at a creature: nothing is hurt and no round is spent (guns shoot from slice S3c)");
        Check(g_cl[0].gear.cur == WEAPON_PISTOL && g_cl[0].gear.mag == 7, "(and the screen shows the pistol with its seven rounds)");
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
        cx.snaps[0].r[0] = (NetRemote){ 1, 0, 0, 0, 0, 0, NET_REM_DOWNED };
        cx.snaps[0].r[1] = (NetRemote){ 2, 0, 0, 0, 0, 0, NET_REM_GROUNDED };
        cx.snaps[0].r[2] = (NetRemote){ 3, 0, 0, 0, 0, 0, NET_REM_AUDIENCE };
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

    printf("\n%s (%d failures of %d checks)\n", g_failures ? "FAILED" : "ALL PASSED", g_failures, g_checks);
    return g_failures ? 1 : 0;
}
#endif
