// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/cheats.md, section "net_cheat.h"
// ============================================================================
#include "net_cheat.h"

const char *Cheat_Label(CheatOp op)
{
    switch (op) {
        case CHEAT_GOD:          return "GOD MODE";
        case CHEAT_INF_AMMO:     return "INFINITE AMMO";
        case CHEAT_INF_STAMINA:  return "INFINITE STAMINA";
        case CHEAT_FAST:         return "DOUBLE SPEED";
        case CHEAT_HEAL:         return "FULL HEAL";
        case CHEAT_EXTRA:        return "+25 EXTRA HEALTH";
        case CHEAT_DOWN:         return "GET DOWNED";
        case CHEAT_REVIVE:       return "REVIVE ME";
        case CHEAT_GIVE_PIPE:    return "GIVE PIPE";
        case CHEAT_GIVE_PISTOL:  return "GIVE PISTOL";
        case CHEAT_GIVE_SHOTGUN: return "GIVE SHOTGUN";
        case CHEAT_GIVE_RIFLE:   return "GIVE RIFLE";
        case CHEAT_KILL_ALL:     return "KILL ALL GHOULS";
        case CHEAT_TP_CREATURE:  return "GO TO A GHOUL";
        case CHEAT_RESTOCK:      return "RESTOCK WEAPONS";
        default:                 return "";
    }
}
