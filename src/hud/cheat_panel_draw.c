// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/cheats.md, section "cheat_panel.h and cheat_panel.c"
// ============================================================================
#include "cheat_panel.h"

#include "raylib.h"
#include "../net/net_cheat.h"

static void Box(UiRect r, Color fill, Color line)
{
    DrawRectangle((int)r.x, (int)r.y, (int)r.w, (int)r.h, fill);
    DrawRectangleLines((int)r.x, (int)r.y, (int)r.w, (int)r.h, line);
}

void CheatPanel_Draw(uint8_t cheatFlags)
{
    const UiRect b = CheatPanel_Button();
    Box(b, Fade(cheatFlags ? (Color){ 120, 40, 40, 255 } : BLACK, 0.7f), Fade(WHITE, 0.7f));      // red while any switch is on
    DrawText("CHEAT", (int)b.x + (int)b.w / 2 - MeasureText("CHEAT", 14) / 2, (int)b.y + 7, 14, WHITE);
    if (!CheatPanel_IsOpen()) return;
    const UiRect p = CheatPanel_Panel();
    Box(p, Fade(BLACK, 0.86f), Fade(ORANGE, 0.9f));
    DrawText("CHEATS (FOR TESTING)", (int)p.x + 12, (int)p.y + 14, 16, ORANGE);
    const UiRect x = CheatPanel_Close();
    Box(x, Fade((Color){ 90, 20, 20, 255 }, 0.9f), Fade(WHITE, 0.7f));
    DrawText("X", (int)x.x + (int)x.w / 2 - MeasureText("X", 18) / 2, (int)x.y + 9, 18, WHITE);
    for (int i = 1; i <= NET_CHEAT_OPS; ++i) {
        const CheatOp op = (CheatOp)i;
        const UiRect r = CheatPanel_Row(i);
        const bool sw = Cheat_IsSwitch(op), on = sw && (cheatFlags & Cheat_Flag(op));
        Box(r, on ? Fade((Color){ 30, 120, 50, 255 }, 0.95f) : Fade((Color){ 40, 40, 55, 255 }, 0.95f), Fade(WHITE, on ? 0.9f : 0.45f));
        const char *label = Cheat_Label(op);
        DrawText(label, (int)r.x + 6, (int)r.y + 6, 12, WHITE);
        if (sw) { const char *t = on ? "ON" : "OFF"; DrawText(t, (int)(r.x + r.w) - 6 - MeasureText(t, 12), (int)r.y + 6, 12, on ? GREEN : GRAY); }
    }
}
