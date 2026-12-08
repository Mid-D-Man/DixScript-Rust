// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/testing.md, section "The C tests" (the modes_headless.c row)
// ============================================================================
// The game modes of a session (docs/modes.md): the built-in two, the baked assets/config/modes.mdix and that the two agree (so a program that has not loaded the file
// runs the same game), how the players are dealt to teams (alone, one team, balanced teams, a player leaving and another coming), who can hurt whom, and what the loader
// refuses. Inside a macro so mray's build, which compiles every .c file, does not pick up a second main().
// Build (one line, from the project root):
//   cc -O2 -std=c99 -g -fsanitize=address,undefined -fno-sanitize-recover=all -DMODES_HEADLESS_TEST -Isrc -Iraylib/src tests/modes_headless.c src/net/net_modes.c src/net/net_modes_load.c src/config/game_config.c src/config/config_baked.c src/config/mdix_doc.c src/config/mdix_web.c src/weapons/weapons.c src/projectiles/projectile_config.c src/projectiles/projectile_patterns.c src/flashlight/flashlight.c -lm -o modes_headless
#ifdef MODES_HEADLESS_TEST
#include <stdio.h>
#include <string.h>

#include "config/game_config.h"
#include "net/net_modes.h"
#include "net/net_proto.h"

extern const MdixBaked g_bakedModes;

static int g_failures = 0;
static void Check(int ok, const char *what) { printf("  [%s] %s\n", ok ? "pass" : "FAIL", what); if (!ok) ++g_failures; }

static MdixBakedEntry g_e[64];
static int g_n;
static void Reset(void) { g_n = g_bakedModes.count; memcpy(g_e, g_bakedModes.entries, sizeof(MdixBakedEntry) * (size_t)g_n); }
static MdixBakedEntry *Find(const char *path) { for (int i = 0; i < g_n; ++i) if (strcmp(g_e[i].path, path) == 0) return &g_e[i]; return NULL; }
static void Put(const char *path, char type, const char *text) { MdixBakedEntry *e = Find(path); if (e) { e->type = type; e->text = text; } else printf("  (test bug: no %s)\n", path); }
static void Del(const char *path) { for (int i = 0; i < g_n; ++i) if (strcmp(g_e[i].path, path) == 0) { g_e[i] = g_e[--g_n]; return; } printf("  (test bug: no %s)\n", path); }
static int Load(char *err, int cap)
{
    for (int i = 1; i < g_n; ++i) { MdixBakedEntry k = g_e[i]; int j = i - 1; while (j >= 0 && strcmp(g_e[j].path, k.path) > 0) { g_e[j + 1] = g_e[j]; --j; } g_e[j + 1] = k; }
    MdixBaked t = { "test.mdix", 0u, g_e, g_n };
    MdixDoc *d = MdixDoc_FromBaked(&t);
    const int ok = ModesConfig_LoadFrom(d, err, cap);
    MdixDoc_Free(d);
    return ok;
}

int main(void)
{
    char err[200];
    printf("modes_headless: the game modes\n");

    printf("\nThe built-in two\n");
    NetModes_Defaults();
    NetMode def[NET_MODE_MAX]; const int defN = NetModes_Count();
    for (int i = 0; i < defN; ++i) def[i] = *NetModes_Get(i);
    Check(defN == 2, "two modes");
    Check(strcmp(def[0].id, "team") == 0 && strcmp(def[0].name, "TEAM") == 0 && def[0].teams == 1 && def[0].downed && def[0].respawnSecs == 0.0f, "the first is TEAM: one team, downed, and nobody comes back");
    Check(strcmp(def[1].id, "ffa") == 0 && strcmp(def[1].name, "FREE FOR ALL") == 0 && def[1].teams == 0 && !def[1].downed && def[1].respawnSecs == 5.0f, "the second is FREE FOR ALL: everyone alone, out at once, back after 5 s");
    Check(NetModes_Get(-1) == NetModes_Get(0) && NetModes_Get(2) == NetModes_Get(0) && NetModes_Get(255) == NetModes_Get(0), "an index out of range is the first mode (a stranger's Welcome cannot run off the table)");
    Check(NetModes_Find("team") == 0 && NetModes_Find("ffa") == 1 && NetModes_Find("coop") == -1 && NetModes_Find("") == -1 && NetModes_Find(NULL) == -1, "a mode is found by its id");
    NetModes_Set(NULL, 3); NetModes_Set(def, 0);
    Check(NetModes_Count() == 2, "no rows, or none of them, change nothing");

    printf("\nThe baked file\n");
    Modes_Register();
    GameConfig_LoadBaked();
    Check(NetModes_Count() == defN, "the same number of modes");
    {
        int same = 1;
        for (int i = 0; i < defN; ++i) {
            const NetMode *m = NetModes_Get(i);
            if (strcmp(m->id, def[i].id) || strcmp(m->name, def[i].name) || m->teams != def[i].teams || m->downed != def[i].downed || m->respawnSecs != def[i].respawnSecs) same = 0;
        }
        Check(same, "and each is what the built-in table says (so a program that has not loaded the file runs the same game)");
    }

    printf("\nDealing the teams\n");
    {
        const NetMode *team = NetModes_Get(0), *ffa = NetModes_Get(1);
        uint8_t teamOf[NET_MAX_PLAYERS] = { 0 }; bool present[NET_MAX_PLAYERS] = { false };
        // free for all: everyone is a team of one, named by their slot
        int allAlone = 1;
        for (int s = 0; s < NET_MAX_PLAYERS; ++s) if (NetMode_Assign(ffa, teamOf, present, s) != s) allAlone = 0;
        Check(allAlone, "free for all: each player's team is their own slot");
        // one team
        for (int s = 0; s < NET_MAX_PLAYERS; ++s) { Check(NetMode_Assign(team, teamOf, present, s) == 0, "one team: everyone is on team 0"); present[s] = true; teamOf[s] = 0; }
        // two teams
        NetMode two = *team; two.teams = 2;
        memset(teamOf, 0, sizeof teamOf); memset(present, 0, sizeof present);
        int seq[NET_MAX_PLAYERS];
        for (int s = 0; s < NET_MAX_PLAYERS; ++s) { seq[s] = NetMode_Assign(&two, teamOf, present, s); teamOf[s] = (uint8_t)seq[s]; present[s] = true; }
        Check(seq[0] == 0 && seq[1] == 1 && seq[2] == 0 && seq[3] == 1, "two teams: dealt in turn, the smaller team first (0, 1, 0, 1)");
        present[0] = false;                                                         // the first player leaves: team 0 has one, team 1 has two
        Check(NetMode_Assign(&two, teamOf, present, 0) == 0, "two teams: a player who comes into the empty place goes to the team that is short");
        present[0] = true; present[1] = false; present[3] = false;                  // team 0 has two (0 and 2), team 1 none
        Check(NetMode_Assign(&two, teamOf, present, 1) == 1, "and the other way round");
        present[3] = true; present[1] = true;
        Check(NetMode_Assign(&two, teamOf, present, 3) == 1, "a player already dealt is not counted against themselves (asking again gives the same answer)");
        memset(teamOf, 0, sizeof teamOf); memset(present, 0, sizeof present);
        present[0] = true; teamOf[0] = 1;                                            // one player, on team 1: the next goes to team 0, the lower on a tie of none
        Check(NetMode_Assign(&two, teamOf, present, 1) == 0, "the new player goes to the team with nobody in it, not the first one in the table");
        // stale teams of slots that are not in the game are not counted
        memset(teamOf, 1, sizeof teamOf); memset(present, 0, sizeof present);
        Check(NetMode_Assign(&two, teamOf, present, 2) == 0, "a slot that is not in the game counts for nothing, whatever team it last had");
        // three and more than there can be
        NetMode three = *team; three.teams = 3;
        memset(teamOf, 0, sizeof teamOf); memset(present, 0, sizeof present);
        for (int s = 0; s < 3; ++s) { teamOf[s] = (uint8_t)NetMode_Assign(&three, teamOf, present, s); present[s] = true; }
        Check(teamOf[0] == 0 && teamOf[1] == 1 && teamOf[2] == 2, "three teams: 0, 1, 2");
        NetMode wide = *team; wide.teams = 9;
        memset(teamOf, 0, sizeof teamOf); memset(present, 0, sizeof present);
        int inRange = 1;
        for (int s = 0; s < NET_MAX_PLAYERS; ++s) { const int t = NetMode_Assign(&wide, teamOf, present, s); if (t < 0 || t >= NET_TEAMS_MAX) inRange = 0; teamOf[s] = (uint8_t)t; present[s] = true; }
        Check(inRange, "a mode with more teams than players can be is held to NET_TEAMS_MAX");
        Check(NetMode_Assign(NULL, teamOf, present, 3) == 3, "no mode at all: alone");
    }

    printf("\nWho can hurt whom\n");
    Check(!NetMode_CanHurt(0, 0, 1, 2), "the same team: no");
    Check(NetMode_CanHurt(0, 1, 1, 2), "another team: yes");
    Check(!NetMode_CanHurt(3, 4, 2, 2), "nobody hurts themselves, whatever the teams say");
    Check(NetMode_CanHurt(1, 2, 1, 2) && NetMode_CanHurt(2, 1, 2, 1), "both ways");

    printf("\nWhat the loader refuses (and leaves loaded as it was)\n");
    {
        static char longName[40];
        memset(longName, 'N', 24); longName[24] = 0;
        struct { const char *what; const char *path; char type; const char *text; int del; const char *errHas; } c[] = {
            { "no modes", "modes[]", 'i', "0", 0, "rows" },
            { "five modes", "modes[]", 'i', "5", 0, "rows" },
            { "a count that is not a number", "modes[]", 's', "two", 0, "modes" },
            { "a missing id", "modes[1].id", 0, NULL, 1, "modes[1].id" },
            { "an empty id", "modes[1].id", 's', "", 0, "empty" },
            { "an id that is an earlier one's", "modes[1].id", 's', "team", 0, "earlier" },
            { "a missing name", "modes[0].name", 0, NULL, 1, "name" },
            { "an empty name", "modes[0].name", 's', "", 0, "empty" },
            { "a name that is too long", "modes[0].name", 's', longName, 0, "name" },
            { "a missing teams", "modes[0].teams", 0, NULL, 1, "teams" },
            { "teams just below 0", "modes[0].teams", 'i', "-1", 0, "teams" },
            { "teams above the most there can be", "modes[0].teams", 'i', "5", 0, "teams" },
            { "downed that is neither 0 nor 1", "modes[0].downed", 'i', "2", 0, "downed" },
            { "downed below 0", "modes[0].downed", 'i', "-1", 0, "downed" },
            { "a respawn just below 0", "modes[1].respawn_secs", 'f', "-0.01", 0, "respawn_secs" },
            { "a respawn just above 120 s", "modes[1].respawn_secs", 'f', "120.01", 0, "respawn_secs" },
            { "a respawn that is text", "modes[1].respawn_secs", 's', "five", 0, "respawn_secs" },
        };
        for (size_t i = 0; i < sizeof c / sizeof c[0]; ++i) {
            Reset();
            if (c[i].del) Del(c[i].path); else Put(c[i].path, c[i].type, c[i].text);
            err[0] = 0;
            char what[160];
            snprintf(what, sizeof what, "refused: %s (and it says where)", c[i].what);
            Check(!Load(err, sizeof err) && strstr(err, c[i].errHas) != NULL, what);
        }
        Reset(); Put("modes[0].teams", 'i', "4"); Put("modes[0].downed", 'i', "0"); Put("modes[1].respawn_secs", 'f', "120"); Put("modes[1].teams", 'i', "0");
        Check(Load(err, sizeof err) && NetModes_Get(0)->teams == 4 && !NetModes_Get(0)->downed && NetModes_Get(1)->respawnSecs == 120.0f, "the edges themselves are allowed (4 teams, 0, 120 s), and the file's numbers reach the game");
        Reset(); Put("modes[0].respawn_secs", 'f', "0"); Put("modes[1].respawn_secs", 'f', "0");
        Check(Load(err, sizeof err) && NetModes_Get(1)->respawnSecs == 0.0f, "and a respawn of 0 (out for good) is fine");
        // one mode is a game too; four are the most
        Reset(); Put("modes[]", 'i', "1");
        Check(Load(err, sizeof err) && NetModes_Count() == 1 && NetModes_Get(5) == NetModes_Get(0), "one mode is enough (an index past it is the first)");
        NetModes_Set(def, 0); NetModes_Set(NULL, 2);
        Check(NetModes_Count() == 1 && NetModes_Get(0)->teams == 1, "and no rows, or none of them, leave the modes that are loaded as they were");
        {
            NetMode five[5];
            for (int i = 0; i < 5; ++i) { five[i] = def[i % 2]; snprintf(five[i].id, sizeof five[i].id, "m%d", i); five[i].teams = i; }
            NetModes_Set(five, 5);
            Check(NetModes_Count() == NET_MODE_MAX && strcmp(NetModes_Get(NET_MODE_MAX - 1)->id, "m3") == 0 && NetModes_Find("m4") == -1, "five rows are held to the four a game has room for (the fifth is not there)");
        }
        // the first thing wrong is the one named
        Reset(); Put("modes[0].teams", 'i', "9"); Put("modes[0].downed", 'i', "7"); Put("modes[1].name", 's', "");
        err[0] = 0;
        Check(!Load(err, sizeof err) && strstr(err, "modes[0].teams") != NULL, "with several things wrong the error names the first one");
        // what was loaded stays when a load is refused
        Reset(); Put("modes[0].teams", 'i', "2");
        Check(Load(err, sizeof err) && NetModes_Get(0)->teams == 2, "a good change loads");
        Reset(); Put("modes[0].teams", 'i', "3"); Put("modes[1].downed", 'i', "5");
        Check(!Load(err, sizeof err) && NetModes_Get(0)->teams == 2 && NetModes_Count() == 2, "a refused load changes nothing, not even the rows before the bad one");
        Reset();
        Check(Load(err, sizeof err) && NetModes_Get(0)->teams == 1 && NetModes_Count() == 2, "the shipped table goes back in");
        Check(!ModesConfig_LoadFrom(NULL, err, sizeof err) && strstr(err, "no document") != NULL, "no document is refused");
        Check(!ModesConfig_LoadFrom(NULL, NULL, 0), "and does not need an error buffer");
    }

    printf("\n%s (%d failure%s)\n", g_failures ? "FAILED" : "ALL PASSED", g_failures, g_failures == 1 ? "" : "s");
    return g_failures ? 1 : 0;
}
#endif
