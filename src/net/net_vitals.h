// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/vitals.md, section "net_vitals.h and net_vitals.c"
// ============================================================================
#ifndef NET_VITALS_H
#define NET_VITALS_H

#include <stdbool.h>
#include <stdint.h>

#include "net_proto.h"

// What a player in a session can take and how they come back (docs/vitals.md; the numbers are assets/config/vitals.mdix). The server keeps one
// NetVitals per player; the clients are told the result in every snapshot (NetOwnerState: hp, extra, status, bleed, heal; NetRemote: the flags).
typedef struct {
    float maxHealth, maxExtra, startExtra;
    float regenDelay, regenRate;           // seconds after the last hit; health a second
    float bleedSecs;                       // how long a downed player has
    float reviveSecs;                      // how long a teammate holds USE
    float reviveHealth;                    // the share of max health a revived player has
    float reviveRange;                     // metres
    float bodyRadius, bodyHeight;          // the cylinder another player's shot or blow is judged against (metres, standing on the floor)
} VitalsConfig;

void VitalsConfig_Defaults(VitalsConfig *c);          // the numbers of vitals.mdix, so a program or test that has not loaded the file runs the same game
const VitalsConfig *VitalsConfig_Get(void);           // the loaded numbers, or the defaults
void VitalsConfig_Set(const VitalsConfig *c);         // used by the loader (net_vitals_load.c)
// net_vitals_load.c, which needs the config layer: the loader of assets/config/vitals.mdix and its registration (call Vitals_Register before GameConfig_LoadBaked / Init).
struct MdixDoc;
bool VitalsConfig_LoadFrom(const struct MdixDoc *doc, char *err, int errCap);
void Vitals_Register(void);

typedef enum { NETV_ALIVE = 0, NETV_DOWNED = 1, NETV_AUDIENCE = 2, NETV_STATUS_COUNT } NetVitalStatus;

typedef struct {
    float   hp, extra;
    float   sinceHit;                      // seconds since the last damage
    float   bleed;                         // seconds left of a downed player
    float   heal;                          // seconds of healing a downed player has had
    uint8_t status;                        // NetVitalStatus
} NetVitals;

enum { NETV_EV_NONE = 0, NETV_EV_REVIVED = 1, NETV_EV_BLED_OUT = 2 };

void NetVitals_Init(NetVitals *v, const VitalsConfig *c);       // alive, full health, the starting extra health
// Damage: the extra health takes it first, then the health. At 0 health a standing player is DOWNED (the bleed-out clock starts); any damage to a
// downed player ends them (AUDIENCE). Nothing for an audience player, for no damage, or a negative one. True when it changed anything.
bool NetVitals_Damage(NetVitals *v, const VitalsConfig *c, float amount);
// Out at once, whatever the health: the audience (a mode with no downed state, docs/modes.md, puts a player at 0 health here instead of leaving them downed). True
// when it changed anything (not for a player who is out already).
bool NetVitals_Kill(NetVitals *v);
// A medkit or the like: extra health, up to the cap. Only for a player who is alive. True when it added any.
bool NetVitals_GiveExtra(NetVitals *v, const VitalsConfig *c, float amount);
// One step of dt seconds. A standing player's health comes back to full after regenDelay without a hit. A downed player bleeds, and heals while
// `beingHealed` (a teammate in range holding USE), otherwise loses that progress at twice the rate. Returns NETV_EV_REVIVED or NETV_EV_BLED_OUT.
int  NetVitals_Tick(NetVitals *v, const VitalsConfig *c, float dt, bool beingHealed);

// The wire's bytes: 0 to 255 for 0 to the maximum (bleed: of the bleed-out time, heal: of the revive time).
uint8_t NetVitals_Hp255(const NetVitals *v, const VitalsConfig *c);
uint8_t NetVitals_Extra255(const NetVitals *v, const VitalsConfig *c);
uint8_t NetVitals_Bleed255(const NetVitals *v, const VitalsConfig *c);
uint8_t NetVitals_Heal255(const NetVitals *v, const VitalsConfig *c);

// What a player of this status may do with their command. Both ends apply it (the server before it steps the player, the client before it predicts),
// so a downed player crawls in the same way on both. Standing: the command as it is. Downed: the stick held to a quarter of its range and no buttons at all
// (no sprint, jump, slide, dive, fire or use). Audience: no movement and no buttons. The look is kept. Idempotent: allowing an allowed command changes nothing.
#define NET_DOWNED_STICK 31            // of 127: about a quarter
static inline NetCmd NetVitals_Allow(NetCmd cmd, uint8_t status)
{
    if (status == NETV_ALIVE || status >= NETV_STATUS_COUNT) return cmd;
    cmd.buttons = 0;
    if (status == NETV_AUDIENCE) { cmd.moveX = 0; cmd.moveY = 0; return cmd; }
    if (cmd.moveX > NET_DOWNED_STICK) cmd.moveX = NET_DOWNED_STICK; else if (cmd.moveX < -NET_DOWNED_STICK) cmd.moveX = -NET_DOWNED_STICK;
    if (cmd.moveY > NET_DOWNED_STICK) cmd.moveY = NET_DOWNED_STICK; else if (cmd.moveY < -NET_DOWNED_STICK) cmd.moveY = -NET_DOWNED_STICK;
    return cmd;
}

#endif
