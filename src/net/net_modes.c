// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/modes.md, section "net_modes.h and net_modes.c"
// ============================================================================
#include "net_modes.h"

#include <string.h>

static NetMode g_modes[NET_MODE_MAX];
static int     g_n = 0;

void NetModes_Set(const NetMode *rows, int n)
{
    if (!rows || n < 1) return;
    if (n > NET_MODE_MAX) n = NET_MODE_MAX;
    memcpy(g_modes, rows, sizeof(NetMode) * (size_t)n);
    g_n = n;
}

void NetModes_Defaults(void)
{
    static const NetMode d[2] = {
        { "team", "TEAM",         1, true,  0.0f },
        { "ffa",  "FREE FOR ALL", 0, false, 5.0f },
    };
    NetModes_Set(d, 2);
}

int NetModes_Count(void) { if (g_n == 0) NetModes_Defaults(); return g_n; }

const NetMode *NetModes_Get(int index)
{
    if (g_n == 0) NetModes_Defaults();
    return (index >= 0 && index < g_n) ? &g_modes[index] : &g_modes[0];
}

int NetModes_Find(const char *id)
{
    if (!id) return -1;
    const int n = NetModes_Count();
    for (int i = 0; i < n; ++i) if (strcmp(g_modes[i].id, id) == 0) return i;
    return -1;
}

int NetMode_Assign(const NetMode *m, const uint8_t teamOf[], const bool present[], int slot)
{
    if (!m || m->teams <= 0) return slot;                                  // alone: a team of one, named by the slot
    int teams = m->teams > NET_TEAMS_MAX ? NET_TEAMS_MAX : m->teams;
    int count[NET_TEAMS_MAX] = { 0 };
    for (int i = 0; i < NET_TEAMS_MAX; ++i)
        if (i != slot && present[i] && teamOf[i] < teams) ++count[teamOf[i]];
    int best = 0;
    for (int t = 1; t < teams; ++t) if (count[t] < count[best]) best = t;
    return best;
}
