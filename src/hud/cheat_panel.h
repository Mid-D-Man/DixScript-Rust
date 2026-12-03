// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/cheats.md, section "cheat_panel.h and cheat_panel.c"
// ============================================================================
#ifndef CHEAT_PANEL_H
#define CHEAT_PANEL_H

#include <stdbool.h>
#include <stdint.h>

#include "../input/ui_rect.h"

// The cheat panel of a session (docs/cheats.md): a small CHEAT button under the session's header and, when it is tapped, a panel of the cheats a tester can ask for. Shown only when the
// server allows cheats. The panel is where the stats popup is in single play (clear of every touch control, tested in input_headless.c) and holds every cheat of net_cheat.h as a
// button: the four switches show whether they are on. This file is the layout and the taps; the drawing is in cheat_panel_draw.c, so the tests need no raylib.
void   CheatPanel_Reset(void);                                // closed
bool   CheatPanel_IsOpen(void);
UiRect CheatPanel_Button(void);                               // the CHEAT button
UiRect CheatPanel_Panel(void);                                // the panel (where the stats popup is)
UiRect CheatPanel_Close(void);                                // its X
UiRect CheatPanel_Row(int op);                                // the button of a cheat (a CheatOp, 1 to NET_CHEAT_OPS); an empty rect for any other number
// A tap at (x, y). Returns true when the panel took it (the CHEAT button, the X, a cheat's button, or anywhere on the open panel: a tap in the panel is never a tap on the
// game behind it). *op is the cheat tapped (0 for anything else); the caller sends it.
bool   CheatPanel_Tap(float x, float y, int *op);
// The rectangles touch fingers must stay off (they only take taps): the button always, the panel while it is open. Returns how many were written.
int    CheatPanel_Blocked(UiRect *out, int cap);
void   CheatPanel_Draw(uint8_t cheatFlags);                   // cheat_panel_draw.c

#endif
