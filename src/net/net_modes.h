// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/modes.md, section "net_modes.h and net_modes.c"
// ============================================================================
#ifndef NET_MODES_H
#define NET_MODES_H

#include <stdbool.h>
#include <stdint.h>

// The game modes of a session (docs/modes.md; the numbers are assets/config/modes.mdix): how the players are split into teams and what happens to one who is
// out. The host picks one (a mode's index is what the Welcome carries), and the rule everywhere is the same: a player hurts anyone who is not on their team.
#define NET_MODE_MAX     4              // modes in the file
#define NET_TEAMS_MAX    4              // teams in a mode (one per possible player)
#define NET_MODE_ID_LEN  16
#define NET_MODE_NAME_LEN 24

typedef struct {
    char  id[NET_MODE_ID_LEN];
    char  name[NET_MODE_NAME_LEN];
    int   teams;            // 0: every player alone; 1 to NET_TEAMS_MAX: that many teams
    bool  downed;           // at 0 health: downed (a teammate can revive) rather than out at once
    float respawnSecs;      // 0: out for good; else back after this long
} NetMode;

int            NetModes_Count(void);                       // 1 or more: the file's modes, or the two built-in ones until it is loaded
const NetMode *NetModes_Get(int index);                    // an index out of range gives mode 0 (a Welcome from a stranger must not run off the table)
int            NetModes_Find(const char *id);              // the index, or -1
void           NetModes_Defaults(void);                    // the built-in two: the numbers of modes.mdix, so a program or test that has not loaded the file runs the same game
void           NetModes_Set(const NetMode *rows, int n);   // used by the loader (net_modes_load.c)

// The team a player in slot `slot` is dealt to: the slot itself where everyone is alone, otherwise the team with the fewest of the other present players
// (the lowest team on a tie). `teamOf[i]` is the team of slot i and `present[i]` whether slot i is in the game (both NET_MAX_PLAYERS long).
int NetMode_Assign(const NetMode *m, const uint8_t teamOf[], const bool present[], int slot);
// Whether `a` can hurt `b`: two different players on different teams. (Nobody hurts themselves; a team never hurts itself.)
static inline bool NetMode_CanHurt(int teamA, int teamB, int a, int b) { return a != b && teamA != teamB; }

// net_modes_load.c, which needs the config layer: the loader of assets/config/modes.mdix and its registration (call Modes_Register before GameConfig_LoadBaked / Init).
struct MdixDoc;
bool ModesConfig_LoadFrom(const struct MdixDoc *doc, char *err, int errCap);
void Modes_Register(void);

#endif
