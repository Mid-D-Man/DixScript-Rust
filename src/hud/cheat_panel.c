// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/cheats.md, section "cheat_panel.h and cheat_panel.c"
// ============================================================================
#include "cheat_panel.h"

#include "hud_layout.h"
#include "../net/net_cheat.h"

static bool g_open = false;

void CheatPanel_Reset(void) { g_open = false; }
bool CheatPanel_IsOpen(void) { return g_open; }

UiRect CheatPanel_Button(void) { return (UiRect){ 10.0f, 44.0f, 82.0f, 28.0f }; }      // under the session's two header lines (they are at y 8 and 26)
UiRect CheatPanel_Panel(void)  { return HudLayout_StatsPanel(); }
UiRect CheatPanel_Close(void)  { return HudLayout_StatsClose(); }

// Two columns of buttons under a 44 px header: the switches, health and revive on the left (ops 1 to 8), the weapons and the world on the right (9 to 15).
UiRect CheatPanel_Row(int op)
{
    if (op < 1 || op > NET_CHEAT_OPS) return (UiRect){ 0.0f, 0.0f, 0.0f, 0.0f };
    const UiRect p = CheatPanel_Panel();
    const int col = op <= 8 ? 0 : 1, row = op <= 8 ? op - 1 : op - 9;
    const float w = (p.w - 30.0f) * 0.5f;
    return (UiRect){ p.x + 10.0f + (float)col * (w + 10.0f), p.y + 48.0f + (float)row * 27.0f, w, 25.0f };
}

bool CheatPanel_Tap(float x, float y, int *op)
{
    if (op) *op = 0;
    if (UiRect_Contains(CheatPanel_Button(), x, y)) { g_open = !g_open; return true; }
    if (!g_open) return false;
    if (UiRect_Contains(CheatPanel_Close(), x, y)) { g_open = false; return true; }
    for (int i = 1; i <= NET_CHEAT_OPS; ++i)
        if (UiRect_Contains(CheatPanel_Row(i), x, y)) { if (op) *op = i; return true; }
    return UiRect_Contains(CheatPanel_Panel(), x, y);                               // the rest of the panel: taken, nothing done
}

int CheatPanel_Blocked(UiRect *out, int cap)
{
    int n = 0;
    if (n < cap) out[n++] = CheatPanel_Button();
    if (g_open && n < cap) out[n++] = CheatPanel_Panel();
    return n;
}
