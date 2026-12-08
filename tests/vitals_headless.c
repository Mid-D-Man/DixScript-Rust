// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/testing.md, section "The C tests" (the vitals_headless.c row)
// ============================================================================
// What a player in a session can take: the extra health that goes first and does not regenerate, the health that comes back to full, being downed, the
// bleed-out, being healed by a teammate, the audience, the command a downed player may send, the numbers of vitals.mdix and the loader's refusals. Inside a
// macro so mray's build, which compiles every .c file, does not pick up a second main().
// Build (one line, from the project root):
//   cc -O2 -std=c99 -DVITALS_HEADLESS_TEST -Isrc -Iraylib/src tests/vitals_headless.c src/net/net_vitals.c src/net/net_vitals_load.c src/net/net_proto.c src/net/net_wire.c src/config/game_config.c src/config/config_baked.c src/config/mdix_doc.c src/config/mdix_web.c src/weapons/weapons.c src/projectiles/projectile_config.c src/projectiles/projectile_patterns.c src/flashlight/flashlight.c -lm -o vitals_headless
#ifdef VITALS_HEADLESS_TEST
#include <math.h>
#include <stdio.h>
#include <string.h>

#include "config/game_config.h"
#include "net/net_vitals.h"

extern const MdixBaked g_bakedVitals;

static int g_failures = 0;
static void Check(int ok, const char *what) { printf("  [%s] %s\n", ok ? "pass" : "FAIL", what); if (!ok) ++g_failures; }
static int Near(float a, float b, float eps) { return fabsf(a - b) <= eps; }

#define DT (1.0f / 30.0f)
static void Run(NetVitals *v, const VitalsConfig *c, float secs, int healed, int *events)
{
    for (float t = 0.0f; t < secs - 1e-6f; t += DT) { const int e = NetVitals_Tick(v, c, DT, healed); if (events) *events |= e; }
}

static MdixBakedEntry g_e[64];
static int g_n;
static MdixBakedEntry *Find(const char *path) { for (int i = 0; i < g_n; ++i) if (strcmp(g_e[i].path, path) == 0) return &g_e[i]; return NULL; }
static int Load(char *err, int cap)
{
    MdixBaked t = { "test.mdix", 0u, g_e, g_n };
    MdixDoc *d = MdixDoc_FromBaked(&t);
    const int ok = VitalsConfig_LoadFrom(d, err, cap);
    MdixDoc_Free(d);
    return ok;
}

int main(void)
{
    VitalsConfig c; VitalsConfig_Defaults(&c);

    printf("Taking a hit: the extra health goes first\n");
    {
        NetVitals v; NetVitals_Init(&v, &c);
        Check(v.status == NETV_ALIVE && v.hp == 100.0f && v.extra == 0.0f, "a player starts alive, at full health, with no extra health");
        Check(NetVitals_GiveExtra(&v, &c, 30.0f) && v.extra == 30.0f && !NetVitals_GiveExtra(&v, &c, 0.0f) && !NetVitals_GiveExtra(&v, &c, -5.0f), "a medkit gives extra health (and none, or a negative one, gives nothing)");
        NetVitals_GiveExtra(&v, &c, 1000.0f);
        Check(v.extra == c.maxExtra && !NetVitals_GiveExtra(&v, &c, 5.0f), "up to the cap, and a full one takes no more");
        NetVitals_Damage(&v, &c, 20.0f);
        Check(v.extra == 30.0f && v.hp == 100.0f, "a hit of 20 comes out of the extra health, the health untouched");
        NetVitals_Damage(&v, &c, 45.0f);
        Check(v.extra == 0.0f && Near(v.hp, 85.0f, 1e-4f) && v.status == NETV_ALIVE, "a hit of 45 takes the last 30 of the extra health and 15 of the health");
        Check(!NetVitals_Damage(&v, &c, 0.0f) && !NetVitals_Damage(&v, &c, -10.0f) && Near(v.hp, 85.0f, 1e-4f), "a hit of nothing, or a negative one, does nothing (no healing by damage)");
        NetVitals w; NetVitals_Init(&w, &c); w.extra = 10.0f;
        NetVitals_Damage(&w, &c, 10.0f);
        Check(w.extra == 0.0f && w.hp == 100.0f, "a hit exactly the size of the extra health leaves the health alone");
    }

    printf("\nRegeneration: the health comes back to full, the extra health does not\n");
    {
        NetVitals v; NetVitals_Init(&v, &c); NetVitals_GiveExtra(&v, &c, 30.0f);
        NetVitals_Damage(&v, &c, 60.0f);                       // 30 off the extra, 30 off the health
        Run(&v, &c, 5.5f, 0, NULL);
        Check(Near(v.hp, 70.0f, 1e-3f), "nothing comes back in the first 5.5 s (the delay is 6)");
        Run(&v, &c, 1.0f, 0, NULL);
        Check(v.hp > 73.0f && v.hp < 78.0f, "half a second after the delay it has come back by about 12 a second (70 to about 76)");
        Run(&v, &c, 10.0f, 0, NULL);
        Check(v.hp == c.maxHealth && v.extra == 0.0f, "and reaches full and stops; the extra health that was spent stays spent");
        NetVitals_Damage(&v, &c, 40.0f);
        Run(&v, &c, 5.0f, 0, NULL);
        NetVitals_Damage(&v, &c, 5.0f);
        Run(&v, &c, 5.0f, 0, NULL);
        Check(Near(v.hp, 55.0f, 1e-3f), "a new hit starts the wait again (5 s after one, and a hit 5 s later, then 5 s: still waiting)");
        NetVitals e; NetVitals_Init(&e, &c); NetVitals_GiveExtra(&e, &c, 20.0f);
        Run(&e, &c, 60.0f, 0, NULL);
        Check(e.extra == 20.0f, "the extra health never regenerates by itself, however long it waits");
    }

    printf("\nDowned\n");
    {
        NetVitals v; NetVitals_Init(&v, &c);
        NetVitals_Damage(&v, &c, 130.0f);
        Check(v.status == NETV_DOWNED && v.hp == 0.0f && Near(v.bleed, 30.0f, 1e-4f), "a hit that takes the health to 0 downs the player (health 0, 30 s to bleed out)");
        Run(&v, &c, 10.0f, 0, NULL);
        Check(v.status == NETV_DOWNED && Near(v.bleed, 20.0f, 0.05f) && v.hp == 0.0f, "they bleed (10 s later: 20 s left) and the health does not regenerate while down");
        int ev = 0; Run(&v, &c, 25.0f, 0, &ev);
        Check(v.status == NETV_AUDIENCE && (ev & NETV_EV_BLED_OUT) && !(ev & NETV_EV_REVIVED), "bleeding out ends in the audience, once");
        Check(!NetVitals_Damage(&v, &c, 50.0f) && !NetVitals_GiveExtra(&v, &c, 10.0f) && NetVitals_Tick(&v, &c, DT, 1) == NETV_EV_NONE && v.status == NETV_AUDIENCE, "an audience player can be neither hurt nor healed, and stays in the audience");

        NetVitals k; NetVitals_Init(&k, &c);
        NetVitals_Damage(&k, &c, 100.0f);
        Check(k.status == NETV_DOWNED && NetVitals_Damage(&k, &c, 1.0f) && k.status == NETV_AUDIENCE, "killed while downed: any damage puts a downed player in the audience");
        NetVitals x; NetVitals_Init(&x, &c); NetVitals_GiveExtra(&x, &c, 40.0f);
        NetVitals_Damage(&x, &c, 140.0f);
        Check(x.status == NETV_DOWNED && x.extra == 0.0f, "the extra health goes before the player goes down (40 extra and 100 health: a hit of 140 downs them with none left)");
        NetVitals y; NetVitals_Init(&y, &c); NetVitals_GiveExtra(&y, &c, 40.0f);
        NetVitals_Damage(&y, &c, 139.0f);
        Check(y.status == NETV_ALIVE && Near(y.hp, 1.0f, 1e-4f), "and one point less leaves them alive on 1");
    }

    printf("\nBeing healed by a teammate\n");
    {
        NetVitals v; NetVitals_Init(&v, &c); NetVitals_Damage(&v, &c, 100.0f);
        int ev = 0;
        Run(&v, &c, 2.0f, 1, &ev);
        Check(v.status == NETV_DOWNED && Near(v.heal, 2.0f, 0.05f) && ev == 0, "two seconds of healing is not yet enough (it takes 3)");
        Run(&v, &c, 0.5f, 0, NULL);
        Check(Near(v.heal, 1.0f, 0.1f), "a teammate who lets go loses that progress at twice the rate");
        Run(&v, &c, 2.0f, 0, NULL);
        Check(v.heal == 0.0f && v.status == NETV_DOWNED, "and it does not go below nothing");
        Run(&v, &c, 3.2f, 1, &ev);
        Check(v.status == NETV_ALIVE && (ev & NETV_EV_REVIVED) && Near(v.hp, 35.0f, 1e-3f) && v.heal == 0.0f && v.bleed == 0.0f, "three seconds of healing revives them with 35% of the health");
        Check(Near(v.sinceHit, 0.0f, 0.2f), "and the wait before regeneration starts from the revive");
        Run(&v, &c, 7.0f, 0, NULL);
        Check(v.hp > 35.0f, "after it, the health comes back like anyone's");
        NetVitals b; NetVitals_Init(&b, &c); NetVitals_Damage(&b, &c, 100.0f);
        b.bleed = 1.0f;
        int ev2 = 0; Run(&b, &c, 2.0f, 1, &ev2);
        Check(b.status == NETV_AUDIENCE && (ev2 & NETV_EV_BLED_OUT) && !(ev2 & NETV_EV_REVIVED), "a revive that would finish after the bleed-out does not: they are out first");
        NetVitals s; NetVitals_Init(&s, &c);
        Run(&s, &c, 5.0f, 1, &ev);
        Check(s.status == NETV_ALIVE && s.heal == 0.0f && s.hp == 100.0f, "healing someone who is standing does nothing");
        Check(NetVitals_Tick(&s, &c, 0.0f, 0) == NETV_EV_NONE && NetVitals_Tick(&s, &c, -1.0f, 0) == NETV_EV_NONE, "a step of no time, or a negative one, does nothing");
    }

    printf("\nThe wire's bytes\n");
    {
        NetVitals v; NetVitals_Init(&v, &c); NetVitals_GiveExtra(&v, &c, 25.0f);
        Check(NetVitals_Hp255(&v, &c) == 255 && NetVitals_Extra255(&v, &c) == 128 && NetVitals_Bleed255(&v, &c) == 0 && NetVitals_Heal255(&v, &c) == 0, "full health is 255, half the extra health 128 (rounded), no bleeding and no healing 0");
        NetVitals_Damage(&v, &c, 100.0f);                      // 25 off the extra health, 75 off the health
        Check(NetVitals_Hp255(&v, &c) == 64 && NetVitals_Extra255(&v, &c) == 0, "25 health left of 100 is 64");
        NetVitals_Damage(&v, &c, 25.0f);
        Check(v.status == NETV_DOWNED && NetVitals_Hp255(&v, &c) == 0 && NetVitals_Bleed255(&v, &c) == 255, "downed: no health, the full bleed-out time");
        Run(&v, &c, 1.5f, 1, NULL);
        Check(NetVitals_Heal255(&v, &c) >= 126 && NetVitals_Heal255(&v, &c) <= 129, "half the revive time is about 128");
        VitalsConfig z = c; z.maxHealth = 0.0f; z.maxExtra = 0.0f;
        Check(NetVitals_Hp255(&v, &z) == 0 && NetVitals_Extra255(&v, &z) == 0, "a maximum of 0 gives 0, not a division by zero");
    }

    printf("\nWhat a downed player and the audience may send\n");
    {
        NetCmd full = NetCmd_Make(1.0f, -1.0f, 1.0f, 0.3f, NET_BTN_SPRINT | NET_BTN_JUMP | NET_BTN_FIRE | NET_BTN_USE | NET_BTN_USEHELD | NET_BTN_SLIDE);
        full.viewLag = 7;
        const NetCmd a = NetVitals_Allow(full, NETV_ALIVE);
        Check(memcmp(&a, &full, sizeof a) == 0, "standing: the command is as it was");
        const NetCmd d = NetVitals_Allow(full, NETV_DOWNED);
        Check(d.buttons == 0 && d.moveX == NET_DOWNED_STICK && d.moveY == -NET_DOWNED_STICK && d.yaw == full.yaw && d.pitch == full.pitch && d.viewLag == 7, "downed: no buttons, the stick held to a quarter in each direction, the look and the lag kept");
        NetCmd gentle = NetCmd_Make(0.1f, -0.1f, 0.0f, 0.0f, 0);
        const NetCmd g2 = NetVitals_Allow(gentle, NETV_DOWNED);
        Check(g2.moveX == gentle.moveX && g2.moveY == gentle.moveY, "a gentle push of the stick is not changed");
        const NetCmd au = NetVitals_Allow(full, NETV_AUDIENCE);
        Check(au.moveX == 0 && au.moveY == 0 && au.buttons == 0 && au.yaw == full.yaw, "the audience: nothing moves and no buttons");
        const NetCmd d2 = NetVitals_Allow(d, NETV_DOWNED), au2 = NetVitals_Allow(au, NETV_AUDIENCE);
        Check(memcmp(&d2, &d, sizeof d) == 0 && memcmp(&au2, &au, sizeof au) == 0, "allowing an allowed command changes nothing (the client and the server can both apply it)");
        const NetCmd odd = NetVitals_Allow(full, 77);
        Check(memcmp(&odd, &full, sizeof odd) == 0, "a status that does not exist is treated as standing, not as a lock-out");
        NetCmd back = NetCmd_Make(-1.0f, 1.0f, 0.0f, 0.0f, 0);
        const NetCmd bd = NetVitals_Allow(back, NETV_DOWNED);
        Check(bd.moveX == -NET_DOWNED_STICK && bd.moveY == NET_DOWNED_STICK, "and the same the other way");
    }

    printf("\nThe numbers of vitals.mdix\n");
    {
        Vitals_Register();
        GameConfig_LoadBaked();
        const VitalsConfig *g = VitalsConfig_Get();
        VitalsConfig d; VitalsConfig_Defaults(&d);
        Check(g->maxHealth == d.maxHealth && g->maxExtra == d.maxExtra && g->startExtra == d.startExtra && g->regenDelay == d.regenDelay && g->regenRate == d.regenRate, "the defaults are the file's health numbers (so a program that has not loaded it plays the same game)");
        Check(g->bleedSecs == d.bleedSecs && g->reviveSecs == d.reviveSecs && g->reviveHealth == d.reviveHealth && g->reviveRange == d.reviveRange, "and its downed and healing numbers");
        Check(g->bodyRadius == d.bodyRadius && g->bodyHeight == d.bodyHeight && d.bodyRadius == 0.30f && d.bodyHeight == 0.80f, "and the body another player's shot is judged against");

        char err[160];
        g_n = g_bakedVitals.count; memcpy(g_e, g_bakedVitals.entries, sizeof(MdixBakedEntry) * (size_t)g_n);
        Check(Load(err, sizeof err), "the table as baked loads");
        MdixBakedEntry *e = Find("vitals.regen_rate");
        const char *keep = e ? e->text : NULL;
        if (e) e->text = "-1.0";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.regen_rate"), "a number out of its range is refused, naming it");
        if (e) e->text = keep;
        e = Find("vitals.revive_health"); keep = e ? e->text : NULL;
        if (e) e->text = "1.5";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.revive_health"), "a revive health above 1 is refused");
        if (e) e->text = keep;
        e = Find("vitals.body_radius"); keep = e ? e->text : NULL;
        if (e) e->text = "0.0";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.body_radius"), "a body of no width is refused, naming it");
        if (e) e->text = "2.5";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.body_radius"), "and one wider than 2 m");
        if (e) e->text = keep;
        e = Find("vitals.body_height"); keep = e ? e->text : NULL;
        if (e) e->text = "0.1";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.body_height"), "a body shorter than 0.2 m is refused");
        if (e) e->text = "6.0";
        Check(e && !Load(err, sizeof err) && strstr(err, "vitals.body_height"), "and one taller than 5 m");
        if (e) e->text = keep;
        e = Find("vitals.start_extra"); keep = e ? e->text : NULL;
        if (e) e->text = "80.0";
        Check(e && !Load(err, sizeof err) && strstr(err, "start_extra"), "a starting extra health above the cap is refused");
        if (e) e->text = keep;
        const int n0 = g_n;
        int at = -1; for (int i = 0; i < g_n; ++i) if (strcmp(g_e[i].path, "vitals.bleed_secs") == 0) at = i;
        if (at >= 0) { memmove(&g_e[at], &g_e[at + 1], sizeof(MdixBakedEntry) * (size_t)(g_n - at - 1)); --g_n; }
        Check(at >= 0 && !Load(err, sizeof err) && strstr(err, "vitals.bleed_secs"), "a missing number is refused, naming it");
        (void)n0;
        Check(!VitalsConfig_LoadFrom(NULL, err, sizeof err), "no document is refused");
        const VitalsConfig *after = VitalsConfig_Get();
        Check(after->bleedSecs == d.bleedSecs && after->regenRate == d.regenRate, "and a refused file leaves the numbers that were loaded alone");
    }

    printf("\n%s (%d failure%s)\n", g_failures ? "FAILED" : "ALL PASSED", g_failures, g_failures == 1 ? "" : "s");
    return g_failures ? 1 : 0;
}
#endif
