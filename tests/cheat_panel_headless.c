// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/testing.md, section "The C tests" (the cheat_panel_headless.c row)
// ============================================================================
// The cheat panel's layout and taps (cheat_panel.c, docs/cheats.md): where the button and the panel are, that every cheat has a button inside the panel that overlaps no other,
// what a tap does, and what the touch controls must stay off. Inside a macro so mray's build, which compiles every .c file, does not pick up a second main().
// Build (one line, from the project root):
//   cc -O2 -std=c99 -DCHEAT_PANEL_HEADLESS_TEST -Isrc -Iraylib/src tests/cheat_panel_headless.c src/hud/cheat_panel.c src/hud/hud_layout.c src/net/net_cheat.c -lm -o cheat_panel_headless
#ifdef CHEAT_PANEL_HEADLESS_TEST
#include <stdio.h>
#include <string.h>

#include "hud/cheat_panel.h"
#include "hud/hud_layout.h"
#include "net/net_cheat.h"
#include "lobby/session_ui.h"

static int g_failures = 0;
static void Check(int ok, const char *what) { printf("  [%s] %s\n", ok ? "pass" : "FAIL", what); if (!ok) ++g_failures; }
static float Cx(UiRect r) { return r.x + r.w * 0.5f; }
static float Cy(UiRect r) { return r.y + r.h * 0.5f; }

int main(void)
{
    printf("Layout\n");
    {
        const UiRect b = CheatPanel_Button(), p = CheatPanel_Panel();
        Check(b.x >= 0 && b.y >= 0 && b.x + b.w <= 800.0f && b.y + b.h <= 450.0f && p.x >= 0 && p.y >= 0 && p.x + p.w <= 800.0f && p.y + p.h <= 450.0f, "the button and the panel are inside the screen");
        Check(b.y >= 40.0f, "the button is under the session's two header lines (they are at y 8 and 26 and 12 to 14 high)");
        const UiRect lv = SessionUI_Leave();
        Check(!UiRect_Overlaps(b, lv) && !UiRect_Overlaps(p, lv), "neither covers the LEAVE button");
        int rowsInside = 1, rowsOverlap = 0, labels = 1;
        for (int i = 1; i <= NET_CHEAT_OPS; ++i) {
            const UiRect r = CheatPanel_Row(i);
            if (!(r.x >= p.x && r.y >= p.y + 44.0f && r.x + r.w <= p.x + p.w && r.y + r.h <= p.y + p.h)) rowsInside = 0;
            if (UiRect_Overlaps(r, CheatPanel_Close())) rowsInside = 0;
            for (int j = i + 1; j <= NET_CHEAT_OPS; ++j) if (UiRect_Overlaps(r, CheatPanel_Row(j))) ++rowsOverlap;
            if (!Cheat_Label((CheatOp)i)[0]) labels = 0;
            if (r.h < 24.0f || r.w < 120.0f) rowsInside = 0;                           // big enough for a thumb
        }
        Check(rowsInside, "every cheat has a button inside the panel, under its header, clear of the X, at least 120 x 24");
        Check(rowsOverlap == 0, "and no two buttons overlap");
        Check(labels && !Cheat_Label(CHEAT_NONE)[0] && !Cheat_Label(CHEAT_COUNT)[0], "every cheat has a label (and the numbers outside the list have none)");
        const UiRect none = CheatPanel_Row(0), over = CheatPanel_Row(NET_CHEAT_OPS + 1), neg = CheatPanel_Row(-3);
        Check(none.w == 0 && over.w == 0 && neg.w == 0, "a number that is not a cheat has no button");
        Check(!UiRect_Overlaps(b, HudLayout_StaminaBar()) && !UiRect_Overlaps(b, HudLayout_ExtraBar()), "the button is clear of the stamina and extra health bars");
    }

    printf("\nTaps\n");
    {
        CheatPanel_Reset();
        int op = 99;
        Check(!CheatPanel_IsOpen() && !CheatPanel_Tap(400.0f, 200.0f, &op) && op == 0, "a tap in the middle of the game with the panel shut is not taken");
        Check(!CheatPanel_Tap(Cx(CheatPanel_Row(CHEAT_GOD)), Cy(CheatPanel_Row(CHEAT_GOD)), &op) && op == 0 && !CheatPanel_IsOpen(), "and a tap where a button would be, with it shut, is not taken either");
        Check(CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), &op) && op == 0 && CheatPanel_IsOpen(), "the CHEAT button opens it (and does no cheat)");
        Check(CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), &op) && !CheatPanel_IsOpen(), "and shuts it again");
        CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), NULL);
        int all = 1;
        for (int i = 1; i <= NET_CHEAT_OPS; ++i) {
            op = 0;
            const UiRect r = CheatPanel_Row(i);
            if (!CheatPanel_Tap(r.x + 1.0f, r.y + 1.0f, &op) || op != i) all = 0;
            op = 0;
            if (!CheatPanel_Tap(r.x + r.w - 1.0f, r.y + r.h - 1.0f, &op) || op != i) all = 0;
        }
        Check(all && CheatPanel_IsOpen(), "a tap on each cheat's button (both corners) gives that cheat, and the panel stays open for the next");
        op = 77;
        Check(CheatPanel_Tap(CheatPanel_Panel().x + 3.0f, CheatPanel_Panel().y + CheatPanel_Panel().h - 3.0f, &op) && op == 0 && CheatPanel_IsOpen(), "a tap on the panel between the buttons is taken and does nothing");
        Check(CheatPanel_Tap(Cx(CheatPanel_Close()), Cy(CheatPanel_Close()), &op) && op == 0 && !CheatPanel_IsOpen(), "the X shuts it");
        Check(!CheatPanel_Tap(Cx(CheatPanel_Row(CHEAT_HEAL)), Cy(CheatPanel_Row(CHEAT_HEAL)), &op) && op == 0, "and with it shut the buttons are not there to tap again");
        CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), NULL);
        CheatPanel_Reset();
        Check(!CheatPanel_IsOpen(), "Reset shuts it (a new walk starts with it shut)");
        Check(CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), NULL) && CheatPanel_IsOpen(), "(and it opens again)");
        Check(!CheatPanel_Tap(Cx(CheatPanel_Panel()), CheatPanel_Panel().y + CheatPanel_Panel().h + 40.0f, &op), "a tap below the open panel is the game's");
    }

    printf("\nWhat the touch controls must stay off\n");
    {
        UiRect blocked[4];
        CheatPanel_Reset();
        Check(CheatPanel_Blocked(blocked, 4) == 1 && blocked[0].x == CheatPanel_Button().x, "shut: just the button");
        CheatPanel_Tap(Cx(CheatPanel_Button()), Cy(CheatPanel_Button()), NULL);
        Check(CheatPanel_Blocked(blocked, 4) == 2 && blocked[1].w == CheatPanel_Panel().w, "open: the button and the panel");
        Check(CheatPanel_Blocked(blocked, 1) == 1 && CheatPanel_Blocked(blocked, 0) == 0, "and never more than the room given");
        CheatPanel_Reset();
    }

    printf("\nThe switches' bits\n");
    {
        Check(Cheat_Flag(CHEAT_GOD) == NET_CHEAT_GOD && Cheat_Flag(CHEAT_INF_AMMO) == NET_CHEAT_INF_AMMO && Cheat_Flag(CHEAT_INF_STAMINA) == NET_CHEAT_INF_STAMINA && Cheat_Flag(CHEAT_FAST) == NET_CHEAT_FAST, "each switch has its bit on the wire");
        Check(Cheat_Flag(CHEAT_HEAL) == 0 && Cheat_Flag(CHEAT_NONE) == 0 && Cheat_Flag(CHEAT_COUNT) == 0 && !Cheat_IsSwitch(CHEAT_HEAL) && !Cheat_IsSwitch(CHEAT_RESTOCK), "and the others have none");
        int all = 0;
        for (int i = 1; i <= NET_CHEAT_OPS; ++i) all |= Cheat_Flag((CheatOp)i);
        Check(all == NET_CHEAT_ALL, "the four bits together are NET_CHEAT_ALL, which the decoder allows");
    }

    printf("\n%s (%d failure%s)\n", g_failures ? "FAILED" : "ALL PASSED", g_failures, g_failures == 1 ? "" : "s");
    return g_failures ? 1 : 0;
}
#endif
