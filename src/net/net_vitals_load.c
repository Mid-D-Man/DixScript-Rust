// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/vitals.md, section "net_vitals_load.c"
// ============================================================================
// The loader of assets/config/vitals.mdix and its registration, apart from net_vitals.c so that the server and client code, which only read the numbers, do
// not have to link the whole config layer.
#include "net_vitals.h"

#include <stdio.h>

#include "../config/game_config.h"

extern const MdixBaked g_bakedVitals;            // config_baked.c, written by tools/mdix_bake.mjs

typedef struct { const MdixDoc *doc; char *err; int cap; bool ok; } Reader;

static float F(Reader *r, const char *key, float lo, float hi)
{
    char path[64]; float v = 0.0f;
    snprintf(path, sizeof path, "vitals.%s", key);
    if (!MdixDoc_Float(r->doc, path, &v)) { if (r->ok) snprintf(r->err, (size_t)r->cap, "%s: missing, or not a number", path); r->ok = false; return lo; }
    if (!(v >= lo && v <= hi)) { if (r->ok) snprintf(r->err, (size_t)r->cap, "%s: %g is outside %g to %g", path, (double)v, (double)lo, (double)hi); r->ok = false; return lo; }
    return v;
}

bool VitalsConfig_LoadFrom(const MdixDoc *doc, char *err, int errCap)
{
    if (err && errCap > 0) err[0] = 0;
    if (!doc) { if (err && errCap > 0) snprintf(err, (size_t)errCap, "no document"); return false; }
    char scratch[160] = { 0 };
    Reader r = { doc, err && errCap > 0 ? err : scratch, err && errCap > 0 ? errCap : (int)sizeof scratch, true };
    VitalsConfig c;
    c.maxHealth    = F(&r, "max_health", 1.0f, 10000.0f);
    c.maxExtra     = F(&r, "max_extra", 0.0f, 10000.0f);
    c.startExtra   = F(&r, "start_extra", 0.0f, 10000.0f);
    c.regenDelay   = F(&r, "regen_delay", 0.0f, 120.0f);
    c.regenRate    = F(&r, "regen_rate", 0.0f, 1000.0f);
    c.bleedSecs    = F(&r, "bleed_secs", 1.0f, 600.0f);
    c.reviveSecs   = F(&r, "revive_secs", 0.1f, 60.0f);
    c.reviveHealth = F(&r, "revive_health", 0.01f, 1.0f);
    c.reviveRange  = F(&r, "revive_range", 0.5f, 10.0f);
    c.bodyRadius   = F(&r, "body_radius", 0.05f, 2.0f);
    c.bodyHeight   = F(&r, "body_height", 0.2f, 5.0f);
    if (!r.ok) return false;
    if (c.startExtra > c.maxExtra) {
        if (err && errCap > 0) snprintf(err, (size_t)errCap, "vitals.start_extra %g is more than vitals.max_extra %g", (double)c.startExtra, (double)c.maxExtra);
        return false;
    }
    VitalsConfig_Set(&c);
    return true;
}

void Vitals_Register(void) { GameConfig_RegisterExtra("assets/config/vitals.mdix", &g_bakedVitals, VitalsConfig_LoadFrom); }
