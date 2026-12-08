// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/vitals.md, section "net_vitals.h and net_vitals.c"
// ============================================================================
#include "net_vitals.h"

static VitalsConfig g_cfg;
static bool g_have = false;

void VitalsConfig_Defaults(VitalsConfig *c)
{
    c->maxHealth = 100.0f; c->maxExtra = 50.0f; c->startExtra = 0.0f;
    c->regenDelay = 6.0f; c->regenRate = 12.0f;
    c->bleedSecs = 30.0f; c->reviveSecs = 3.0f; c->reviveHealth = 0.35f; c->reviveRange = 2.0f;
    c->bodyRadius = 0.30f; c->bodyHeight = 0.80f;
}
const VitalsConfig *VitalsConfig_Get(void)
{
    if (!g_have) { VitalsConfig_Defaults(&g_cfg); g_have = true; }
    return &g_cfg;
}
void VitalsConfig_Set(const VitalsConfig *c) { g_cfg = *c; g_have = true; }

void NetVitals_Init(NetVitals *v, const VitalsConfig *c)
{
    v->hp = c->maxHealth;
    v->extra = c->startExtra > c->maxExtra ? c->maxExtra : c->startExtra;
    v->sinceHit = 0.0f; v->bleed = 0.0f; v->heal = 0.0f;
    v->status = NETV_ALIVE;
}

bool NetVitals_Damage(NetVitals *v, const VitalsConfig *c, float amount)
{
    (void)c;
    if (!(amount > 0.0f) || v->status == NETV_AUDIENCE) return false;
    if (v->status == NETV_DOWNED) {                          // killed while downed: out of the match
        v->status = NETV_AUDIENCE; v->heal = 0.0f; v->bleed = 0.0f;
        return true;
    }
    v->sinceHit = 0.0f;
    const float soak = amount < v->extra ? amount : v->extra;
    v->extra -= soak; amount -= soak;                        // the extra health takes it first
    v->hp -= amount;
    if (v->hp <= 0.0f) { v->hp = 0.0f; v->status = NETV_DOWNED; v->bleed = c->bleedSecs; v->heal = 0.0f; }
    return true;
}

bool NetVitals_Kill(NetVitals *v)
{
    if (v->status == NETV_AUDIENCE) return false;
    v->hp = 0.0f; v->status = NETV_AUDIENCE; v->bleed = 0.0f; v->heal = 0.0f;
    return true;
}

bool NetVitals_GiveExtra(NetVitals *v, const VitalsConfig *c, float amount)
{
    if (v->status != NETV_ALIVE || !(amount > 0.0f) || v->extra >= c->maxExtra) return false;
    v->extra += amount;
    if (v->extra > c->maxExtra) v->extra = c->maxExtra;
    return true;
}

int NetVitals_Tick(NetVitals *v, const VitalsConfig *c, float dt, bool beingHealed)
{
    if (!(dt > 0.0f)) return NETV_EV_NONE;
    if (v->status == NETV_ALIVE) {
        v->sinceHit += dt;
        if (v->sinceHit >= c->regenDelay && v->hp < c->maxHealth) {
            v->hp += c->regenRate * dt;
            if (v->hp > c->maxHealth) v->hp = c->maxHealth;
        }
        return NETV_EV_NONE;
    }
    if (v->status != NETV_DOWNED) return NETV_EV_NONE;
    v->bleed -= dt;
    if (v->bleed <= 0.0f) { v->bleed = 0.0f; v->heal = 0.0f; v->status = NETV_AUDIENCE; return NETV_EV_BLED_OUT; }
    if (beingHealed) {
        v->heal += dt;
        if (v->heal >= c->reviveSecs) {
            v->status = NETV_ALIVE; v->hp = c->maxHealth * c->reviveHealth; v->sinceHit = 0.0f; v->bleed = 0.0f; v->heal = 0.0f;
            return NETV_EV_REVIVED;
        }
    } else {
        v->heal -= dt * 2.0f;
        if (v->heal < 0.0f) v->heal = 0.0f;
    }
    return NETV_EV_NONE;
}

static uint8_t To255(float v, float max)
{
    if (!(max > 0.0f) || !(v > 0.0f)) return 0;
    const float f = v / max;
    return (uint8_t)(f >= 1.0f ? 255 : (int)(f * 255.0f + 0.5f));
}
uint8_t NetVitals_Hp255(const NetVitals *v, const VitalsConfig *c)    { return To255(v->hp, c->maxHealth); }
uint8_t NetVitals_Extra255(const NetVitals *v, const VitalsConfig *c) { return To255(v->extra, c->maxExtra); }
uint8_t NetVitals_Bleed255(const NetVitals *v, const VitalsConfig *c) { return To255(v->bleed, c->bleedSecs); }
uint8_t NetVitals_Heal255(const NetVitals *v, const VitalsConfig *c)  { return To255(v->heal, c->reviveSecs); }
