// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/modes.md, section "net_modes_load.c"
// ============================================================================
// The loader of assets/config/modes.mdix and its registration, apart from net_modes.c so that the server and client code, which only read the modes, do not
// have to link the config layer.
#include "net_modes.h"

#include <stdio.h>
#include <string.h>

#include "../config/game_config.h"

extern const MdixBaked g_bakedModes;             // config_baked.c, written by tools/mdix_bake.mjs

typedef struct { const MdixDoc *doc; char *err; int cap; bool ok; } Reader;

static void Fail(Reader *r, const char *path, const char *why)
{
    if (r->ok) snprintf(r->err, (size_t)r->cap, "%s: %s", path, why);
    r->ok = false;
}

static void Str(Reader *r, int row, const char *key, char *out, int cap)
{
    char path[64];
    snprintf(path, sizeof path, "modes[%d].%s", row, key);
    out[0] = 0;
    if (!MdixDoc_Str(r->doc, path, out, cap)) { out[0] = 0; Fail(r, path, "missing, not text, or too long"); return; }
    if (out[0] == 0) Fail(r, path, "is empty");
}

static float Num(Reader *r, int row, const char *key, float lo, float hi)
{
    char path[64]; float v = 0.0f;
    snprintf(path, sizeof path, "modes[%d].%s", row, key);
    if (!MdixDoc_Float(r->doc, path, &v)) { Fail(r, path, "missing, or not a number"); return lo; }
    if (!(v >= lo && v <= hi)) {
        char why[80];
        snprintf(why, sizeof why, "%g is outside %g to %g", (double)v, (double)lo, (double)hi);
        Fail(r, path, why);
        return lo;
    }
    return v;
}

bool ModesConfig_LoadFrom(const MdixDoc *doc, char *err, int errCap)
{
    if (err && errCap > 0) err[0] = 0;
    if (!doc) { if (err && errCap > 0) snprintf(err, (size_t)errCap, "no document"); return false; }
    char scratch[160] = { 0 };
    Reader r = { doc, err && errCap > 0 ? err : scratch, err && errCap > 0 ? errCap : (int)sizeof scratch, true };

    const int n = MdixDoc_ArrayLen(doc, "modes");
    if (n < 1 || n > NET_MODE_MAX) {
        char why[80];
        snprintf(why, sizeof why, "has %d rows, a game has 1 to %d modes", n, NET_MODE_MAX);
        Fail(&r, "modes", why);
        return false;
    }
    NetMode rows[NET_MODE_MAX];
    memset(rows, 0, sizeof rows);
    for (int i = 0; i < n; ++i) {
        NetMode *m = &rows[i];
        Str(&r, i, "id", m->id, (int)sizeof m->id);
        Str(&r, i, "name", m->name, (int)sizeof m->name);
        m->teams = (int)Num(&r, i, "teams", 0.0f, (float)NET_TEAMS_MAX);
        m->downed = Num(&r, i, "downed", 0.0f, 1.0f) >= 0.5f;
        m->respawnSecs = Num(&r, i, "respawn_secs", 0.0f, 120.0f);
        if (!r.ok) return false;
        for (int j = 0; j < i; ++j) {
            if (strcmp(rows[j].id, m->id) == 0) {
                char path[64];
                snprintf(path, sizeof path, "modes[%d].id", i);
                Fail(&r, path, "is the id of an earlier mode");
                return false;
            }
        }
    }
    NetModes_Set(rows, n);
    return true;
}

void Modes_Register(void) { GameConfig_RegisterExtra("assets/config/modes.mdix", &g_bakedModes, ModesConfig_LoadFrom); }
