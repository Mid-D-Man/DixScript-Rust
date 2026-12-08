// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/lobby.md, section "play_ui.h and play_ui.c"
// ============================================================================
#include "play_ui.h"

#include <math.h>
#include <stdio.h>

#include "../dungeon/dungeon_renderer.h"
#include "../dungeon/staircase.h"
#include "../enemies/enemy_plan.h"
#include "../gvex/gvex_world.h"
#include "../hud/cheat_panel.h"
#include "../hud/hud.h"
#include "../input/input.h"
#include "../net/net_modes.h"
#include "../net/net_vitals.h"
#include "../weapons/pickups.h"
#include "../weapons/weapons.h"
#include "../lighting/lighting.h"
#include "../platform/platform.h"
#include "../ui/screen_fx.h"
#include "session_ui.h"
#include "touch_view.h"
#include "play_fx.h"

static Rectangle R(UiRect r) { return (Rectangle){ r.x, r.y, r.w, r.h }; }

Color PlayUI_PlayerColor(int id)
{
    static const Color c[NET_MAX_PLAYERS] = { { 232, 132, 48, 255 }, { 70, 160, 232, 255 }, { 112, 200, 100, 255 }, { 206, 92, 206, 255 } };
    return c[(id < 0 ? 0 : id) % NET_MAX_PLAYERS];
}

void PlayUI_Begin(const NetSession *s)
{
    Lighting_BuildForFloor(&s->client.map, s->client.floorNumber);     // the session's floor, not the one solo play was on
}

static Color Lit(Color c, float light)
{
    const float k = 0.30f + 0.70f * (light < 0.0f ? 0.0f : (light > 1.0f ? 1.0f : light));
    return (Color){ (unsigned char)((float)c.r * k), (unsigned char)((float)c.g * k), (unsigned char)((float)c.b * k), 255 };
}

// One other player: a body, a head and a nose that shows which way they face; as dark as the place they stand in.
static float g_vitFlash;                    // drawing only: the red flash after the player lost health or extra health, 1 down to 0
static float g_vitLast = -1.0f;             // and the hp + extra the server last said, to see a loss

// A weapon lying on the floor (docs/items.md): a small bar that bobs and glows a little, in the colour of what it is. Lit like everything else.
static void DrawItem(const NetClientItem *it, double nowMs)
{
    Color col; Vector3 size = { 0.55f, 0.10f, 0.12f };
    switch (it->kind) {
        case PICKUP_PIPE:    col = (Color){ 150, 150, 165, 255 }; size = (Vector3){ 0.70f, 0.07f, 0.07f }; break;
        case PICKUP_PISTOL:  col = (Color){ 70, 75, 95, 255 };    size = (Vector3){ 0.30f, 0.12f, 0.08f }; break;
        case PICKUP_SHOTGUN: col = (Color){ 200, 115, 50, 255 };  size = (Vector3){ 0.75f, 0.10f, 0.10f }; break;
        case PICKUP_RIFLE:   col = (Color){ 95, 140, 75, 255 };   size = (Vector3){ 0.80f, 0.09f, 0.09f }; break;
        default:             col = (Color){ 200, 200, 200, 255 }; break;
    }
    const float t = (float)(nowMs / 1000.0), bob = 0.30f + 0.06f * sinf(t * 2.0f + (float)it->id);
    const Vector3 at = { it->pos.x, bob, it->pos.z };
    const Color lit = Lit(col, Lighting_AtPoint(at));
    DrawCube(at, size.x, size.y, size.z, lit);
    DrawCubeWires(at, size.x * 1.15f, size.y * 1.4f, size.z * 1.4f, Fade(WHITE, 0.35f + 0.2f * sinf(t * 3.0f)));
}

// What another player holds, from their right hand, as simple shapes in the direction they face: a pipe, a pistol, a shotgun, a rifle (docs/net_shots.md). Nothing for the hands.
static Vector3 Along(Vector3 o, float yaw, float fwd, float right, float up)
{
    return (Vector3){ o.x + sinf(yaw) * fwd - cosf(yaw) * right, o.y + up, o.z + cosf(yaw) * fwd + sinf(yaw) * right };
}
static void DrawHeld(Vector3 feet, float yaw, int weapon, uint8_t act)
{
    if (weapon <= 0) return;
    const float light = Lighting_AtPoint(feet);
    const Color steel = Lit((Color){ 70, 72, 80, 255 }, light), pipe = Lit((Color){ 150, 152, 160, 255 }, light), wood = Lit((Color){ 110, 74, 44, 255 }, light);
    const float u = (float)NET_ACT_PHASE(act) / 127.0f;                                   // how far along the blow is, or how fresh the kick
    const bool gun = weapon == WEAPON_PISTOL || weapon == WEAPON_SHOTGUN || weapon == WEAPON_RIFLE;
    const float kick = gun ? u : 0.0f;                                                     // a shot throws the gun back, and a flash shows at its mouth for the first moments
    const Vector3 hand = Along(feet, yaw, 0.10f - 0.07f * kick, 0.17f, 0.36f + 0.03f * kick);
    float tip = 0.0f;
    switch (weapon) {
    case WEAPON_PIPE: {                                                                    // at rest it points forward and up; a swing comes over the top and down in front
        const float a = act ? (75.0f - 115.0f * u) * 0.0174533f : 0.30f;
        const Vector3 base = Along(hand, yaw, -0.05f, 0, 0), end = Along(base, yaw, 0.45f * cosf(a), 0, 0.45f * sinf(a));
        DrawCylinderEx(base, end, 0.022f, 0.022f, 8, pipe);
        break; }
    case WEAPON_PISTOL:
        DrawCylinderEx(hand, Along(hand, yaw, 0.17f, 0, 0), 0.024f, 0.022f, 8, steel);
        DrawCylinderEx(Along(hand, yaw, 0.0f, 0, 0), Along(hand, yaw, -0.02f, 0, -0.09f), 0.02f, 0.02f, 6, wood);
        tip = 0.17f;
        break;
    case WEAPON_SHOTGUN:
        DrawCylinderEx(Along(hand, yaw, -0.05f, 0, 0), Along(hand, yaw, 0.50f, 0, 0.03f), 0.03f, 0.028f, 8, steel);
        DrawCylinderEx(Along(hand, yaw, -0.05f, 0, 0), Along(hand, yaw, -0.24f, 0, -0.05f), 0.034f, 0.026f, 8, wood);
        tip = 0.52f;
        break;
    case WEAPON_RIFLE:
        DrawCylinderEx(Along(hand, yaw, -0.08f, 0, 0), Along(hand, yaw, 0.58f, 0, 0.03f), 0.024f, 0.02f, 8, steel);
        DrawCylinderEx(Along(hand, yaw, -0.08f, 0, 0), Along(hand, yaw, -0.26f, 0, -0.05f), 0.032f, 0.024f, 8, wood);
        DrawCylinderEx(Along(hand, yaw, 0.10f, 0, -0.01f), Along(hand, yaw, 0.12f, 0, -0.11f), 0.022f, 0.022f, 6, steel);
        tip = 0.60f;
        break;
    default: break;
    }
    if (gun && u > 0.55f) {                                                                // the muzzle flash: a hot ball and a bright core, unlit
        const Vector3 m = Along(hand, yaw, tip, 0, 0.02f);
        const float k = (u - 0.55f) / 0.45f;
        DrawSphere(m, 0.05f + 0.05f * k, (Color){ 255, 190, 70, 255 });
        DrawSphere(m, 0.03f + 0.03f * k, (Color){ 255, 255, 220, 255 });
    }
}

// The fists, as spheres on short arms: at rest low at the sides, and in a punch the one that throws it goes out in front of the body and comes back (act: which one and how far).
static void DrawFists(Vector3 feet, float yaw, int weapon, uint8_t act, Color skin)
{
    const float u = (float)NET_ACT_PHASE(act) / 127.0f, e = act ? sinf(u * 3.14159265f) : 0.0f;       // out and back
    const bool punching = act != 0 && weapon == WEAPON_HANDS;
    for (int side = 0; side < 2; ++side) {                                                 // 0 the right fist, 1 the left
        if (side == 0 && weapon > 0) continue;                                              // the right hand holds the weapon
        const float lateral = side == 0 ? 0.19f : -0.19f;
        const bool thrown = punching && ((act & NET_ACT_LEFT) != 0) == (side == 1);
        const float out = thrown ? e : 0.0f;
        const Vector3 shoulder = Along(feet, yaw, 0.02f, lateral, 0.38f);
        const Vector3 fist = Along(feet, yaw, 0.12f + 0.44f * out, lateral * (1.0f - 0.55f * out), 0.27f + 0.08f * out);
        DrawCylinderEx(shoulder, fist, 0.034f, 0.03f, 6, skin);
        DrawSphere(fist, thrown && out > 0.5f ? 0.062f : 0.05f, thrown ? (Color){ (unsigned char)(skin.r / 2 + 128), (unsigned char)(skin.g / 2 + 128), (unsigned char)(skin.b / 2 + 128), 255 } : skin);
    }
}

// Another player. A downed one (docs/vitals.md) lies on the floor along the way they face, paler, so a teammate sees who to heal.
static void DrawFigure(Vector3 feet, float yaw, int id, bool downed, int weapon, uint8_t act)
{
    Color col = Lit(PlayUI_PlayerColor(id), Lighting_AtPoint(feet));
    if (downed) {
        col = (Color){ (unsigned char)(col.r / 2 + 70), (unsigned char)(col.g / 2 + 70), (unsigned char)(col.b / 2 + 70), 255 };
        const float lx = sinf(yaw), lz = cosf(yaw);
        const Vector3 a = { feet.x - lx * 0.32f, feet.y + 0.14f, feet.z - lz * 0.32f }, b = { feet.x + lx * 0.28f, feet.y + 0.14f, feet.z + lz * 0.28f };
        DrawCylinderEx(a, b, 0.16f, 0.14f, 10, col);
        DrawSphere((Vector3){ b.x + lx * 0.12f, b.y + 0.02f, b.z + lz * 0.12f }, 0.10f, col);
        return;
    }
    DrawCylinderEx((Vector3){ feet.x, feet.y + 0.05f, feet.z }, (Vector3){ feet.x, feet.y + 0.50f, feet.z }, 0.17f, 0.15f, 10, col);
    DrawSphere((Vector3){ feet.x, feet.y + 0.62f, feet.z }, 0.10f, col);
    const float fx = sinf(yaw), fz = cosf(yaw);
    DrawCube((Vector3){ feet.x + fx * 0.10f, feet.y + 0.62f, feet.z + fz * 0.10f }, 0.05f, 0.05f, 0.05f, Lit(WHITE, Lighting_AtPoint(feet)));
    DrawFists(feet, yaw, weapon, act, Lit((Color){ 215, 175, 140, 255 }, Lighting_AtPoint(feet)));
    DrawHeld(feet, yaw, weapon, act);
}

// One creature of the server's world (the G.V.E.X., docs/design/10-gvex-dossier.md). Its size and colour come from the same hash the single-player game uses for its
// cylinder enemies (enemy_plan.h: the floor map's seed and the creature's id, which both ends know), so the server only sends where it is and what it is doing.
// Before a blow it crouches and swells and turns warm, as the single-player cylinders do.
static float g_rear[NET_MAX_MONSTERS];      // drawing only: how far into its attack pose each creature is shown, 0 to 1, so a change of state eases instead of popping

static void DrawCreature(const NetMonsterView *m, uint32_t mapSeed, float dt)
{
    float height, radius; Color tint;
    EnemyLook(EnemyHash32(mapSeed + (uint32_t)m->id * 0x9e3779b1U), &height, &radius, &tint);
    float rear = m->state == GVEX_STATE_ATTACK ? 1.0f : 0.0f;
    if (m->id < NET_MAX_MONSTERS) {
        const float k = dt * 14.0f > 1.0f ? 1.0f : dt * 14.0f;                     // about 70 ms to cover two thirds of the way
        g_rear[m->id] += (rear - g_rear[m->id]) * k;
        rear = g_rear[m->id];
    }
    const float light = Lighting_AtPoint(m->pos);
    Color col = Lit(tint, light);
    // A blow or a shot that landed (anyone's: the screen sees the health fall, play_fx.c) makes it flash white-hot, then red as it fades, flinch back and lean away: the hurt strength
    // is 1 on the frame of the hit and gone in about a fifth of a second.
    const float hurt = PlayFx_Hurt(m->id);
    if (hurt > 0.0f) {
        const float red = hurt * 2.0f > 1.0f ? 1.0f : hurt * 2.0f, white = (hurt - 0.40f) / 0.60f > 0.0f ? (hurt - 0.40f) / 0.60f : 0.0f;
        const Color hit = (Color){ 255, 60, 40, 255 }, hot = (Color){ 255, 244, 214, 255 };                 // lit by nothing: a flash is its own light
        col = (Color){ (unsigned char)((float)col.r + ((float)hit.r - (float)col.r) * red), (unsigned char)((float)col.g + ((float)hit.g - (float)col.g) * red),
                       (unsigned char)((float)col.b + ((float)hit.b - (float)col.b) * red), 255 };
        col = (Color){ (unsigned char)((float)col.r + ((float)hot.r - (float)col.r) * white), (unsigned char)((float)col.g + ((float)hot.g - (float)col.g) * white),
                       (unsigned char)((float)col.b + ((float)hot.b - (float)col.b) * white), 255 };
    }
    if (rear > 0.0f) {
        const Color warm = Lit((Color){ 255, 140, 90, 255 }, light);
        col = (Color){ (unsigned char)(((int)col.r * 4 + (int)warm.r * 6) / 10), (unsigned char)(((int)col.g * 4 + (int)warm.g * 6) / 10), (unsigned char)(((int)col.b * 4 + (int)warm.b * 6) / 10), 255 };
    }
    const float r = radius * (1.0f + 0.22f * rear), h = height * (1.0f - 0.10f * rear);
    const Vector3 shift = PlayFx_HurtShift(m->id);                                          // the flinch: pushed back from the viewer, the top leaning further than the feet
    const Vector3 foot = { m->pos.x + shift.x, m->pos.y, m->pos.z + shift.z };
    const Vector3 top = { foot.x + shift.x * 0.6f, foot.y + h, foot.z + shift.z * 0.6f };
    DrawCylinderEx(foot, top, r, r * 0.98f, 8, col);
    DrawCylinderWiresEx(foot, top, r * 1.02f, r * 1.00f, 8, BLACK);                          // a little outside, so the lines are not in the surface's depth
    if (hurt > 0.0f) {                                                                       // and a glow round it that adds to what is behind (the hit flash)
        BeginBlendMode(BLEND_ADDITIVE);
        DrawCylinderEx((Vector3){ foot.x, foot.y - 0.03f, foot.z }, (Vector3){ top.x, top.y + 0.03f, top.z }, r * 1.22f, r * 1.16f, 8, (Color){ 255, 150, 70, (unsigned char)(150.0f * hurt) });
        EndBlendMode();
    }
}

void PlayUI_Draw3D(const NetSession *s, const Camera3D *cam, double nowMs)
{
    const NetClient *c = &s->client;
    const Vector3 look = { cam->target.x - cam->position.x, cam->target.y - cam->position.y, cam->target.z - cam->position.z };
    DrawFloorMapFlashlight(NULL, cam->position, false);                 // no torch in a session yet
    DrawFloorMapCollapse(0.0f, 0.0f, -1.0f);                            // and no collapsing floor
    DrawFloorMapView(&c->map, cam->position, look, 0.0f);
    static const float closed[DOOR_COUNT] = { 0.0f, 0.0f };
    DrawStairs(&c->map, closed, c->player.position);
    {
        NetClientItem items[NET_ITEMS_SENT];                                                           // the weapons on the floor near the player (the server lists the nearest few)
        const int ni = NetClient_Items(c, items, NET_ITEMS_SENT);
        for (int i = 0; i < ni; ++i) DrawItem(&items[i], nowMs);
    }
    for (int id = 0; id < NET_MAX_PLAYERS; ++id) {
        if (id == c->id) continue;
        Vector3 pos; float yaw;
        const uint8_t flags = NetClient_RemoteFlags(c, (uint8_t)id);
        if (flags & NET_REM_AUDIENCE) continue;                                                     // out of the match: not in the world any more
        if (NetClient_RemoteView(c, (uint8_t)id, nowMs, &pos, &yaw)) DrawFigure(pos, yaw, id, (flags & NET_REM_DOWNED) != 0, NET_REM_WEAPON(flags), NetClient_RemoteAct(c, (uint8_t)id));
    }
    static double lastMs = 0.0;                                          // the screen's frame time, for easing the attack pose
    float dt = (float)((nowMs - lastMs) / 1000.0);
    lastMs = nowMs;
    if (dt < 0.0f) dt = 0.0f;
    if (dt > 0.1f) dt = 0.1f;
    NetMonsterView creatures[NET_MAX_MONSTERS];                          // empty when the server has no world of creatures (a build without TOWER_GVEX)
    const int n = NetClient_MonsterViews(c, nowMs, creatures, NET_MAX_MONSTERS);
    for (int i = 0; i < n; ++i) {
        if (hypotf(creatures[i].pos.x - cam->position.x, creatures[i].pos.z - cam->position.z) > 40.0f) continue;
        DrawCreature(&creatures[i], c->map.seed, dt);
    }
}

void PlayUI_DrawTags(const NetSession *s, const Camera3D *cam, double nowMs)
{
    const NetClient *c = &s->client;
    const Vector3 fwd = { cam->target.x - cam->position.x, cam->target.y - cam->position.y, cam->target.z - cam->position.z };
    for (int id = 0; id < NET_MAX_PLAYERS; ++id) {
        if (id == c->id) continue;
        Vector3 pos; float yaw;
        if (!NetClient_RemoteView(c, (uint8_t)id, nowMs, &pos, &yaw)) continue;
        const Vector3 head = { pos.x, pos.y + 0.85f, pos.z };
        const Vector3 d = { head.x - cam->position.x, head.y - cam->position.y, head.z - cam->position.z };
        if (d.x * fwd.x + d.y * fwd.y + d.z * fwd.z <= 0.0f) continue;      // behind the view
        if (d.x * d.x + d.y * d.y + d.z * d.z > 30.0f * 30.0f) continue;     // too far to read
        const Vector2 at = GetWorldToScreen(head, *cam);
        const char *tag = TextFormat("P%d", id + 1);
        const bool friendly = NetClient_IsFriend(c, (uint8_t)id);                                   // on this player's team: green; anyone else is a foe: red (docs/modes.md)
        DrawText(tag, (int)at.x - MeasureText(tag, 14) / 2, (int)at.y - 8, 14, friendly ? (Color){ 120, 255, 140, 255 } : (Color){ 255, 90, 80, 255 });
    }
    // A creature that has been hurt shows its health over its head, so a blow or a shot that did something can be seen to have (docs/net_shots.md): a bar and the percentage.
    // Not through a wall, not behind the view, and only inside 30 m; a creature at full health shows nothing.
    NetMonsterView creatures[NET_MAX_MONSTERS];
    const int n = NetClient_MonsterViews(c, nowMs, creatures, NET_MAX_MONSTERS);
    for (int i = 0; i < n; ++i) {
        const NetMonsterView *m = &creatures[i];
        if (m->health >= 0.995f || m->health <= 0.0f) continue;
        float height, radius; Color tint;
        EnemyLook(EnemyHash32(c->map.seed + (uint32_t)m->id * 0x9e3779b1U), &height, &radius, &tint);
        const Vector3 head = { m->pos.x, m->pos.y + height + 0.35f, m->pos.z };
        const Vector3 d = { head.x - cam->position.x, head.y - cam->position.y, head.z - cam->position.z };
        if (d.x * fwd.x + d.y * fwd.y + d.z * fwd.z <= 0.0f) continue;                                  // behind the view
        if (d.x * d.x + d.y * d.y + d.z * d.z > 30.0f * 30.0f) continue;                                  // too far to read
        if (!EnemyWalk_LineOfSight(&c->map, cam->position, head)) continue;                               // behind a wall
        const Vector2 at = GetWorldToScreen(head, *cam);
        const int w = 46, h = 6, x = (int)at.x - w / 2, y = (int)at.y - h;
        const float hp = m->health;
        DrawRectangle(x - 1, y - 1, w + 2, h + 2, (Color){ 0, 0, 0, 200 });
        DrawRectangle(x, y, (int)((float)w * hp), h, (Color){ (unsigned char)(255.0f * (1.0f - hp * 0.6f)), (unsigned char)(70.0f + 150.0f * hp), 60, 255 });
        const char *pct = TextFormat("%d%%", (int)(hp * 100.0f + 0.5f));
        DrawText(pct, (int)at.x - MeasureText(pct, 12) / 2, y - 14, 12, WHITE);
    }
}

void PlayUI_DrawOverlay(const NetSession *s, bool showKeys, bool leaveArmed)
{
    const NetClient *c = &s->client;
    const PlayerController *p = &c->player;
    const int players = NetSession_Players(s);
    DrawText(TextFormat("P%d   %d / %d PLAYERS   PING %d MS", c->id + 1, players, NET_MAX_PLAYERS, (int)c->rttMs), 10, 8, 14, Fade(WHITE, 0.85f));
    DrawText(s->hosting ? TextFormat("HOSTING  %s", s->name) : TextFormat("JOINED  %s", s->name), 10, 26, 12, Fade(YELLOW, 0.8f));

    // NO SIGNAL: nothing heard from the other side for a second and a half. The game goes on (the player is predicted), and the link ends by itself at ten seconds.
    const uint32_t lost = NetSession_NoSignalMs(s);
    if (lost > 0) {
        const float pulse = 0.65f + 0.35f * sinf((float)GetTime() * 6.0f);
        const char *l1 = "NO SIGNAL", *l2 = TextFormat("NOTHING HEARD FOR %u.%u S", (unsigned)(lost / 1000), (unsigned)((lost % 1000) / 100));
        const int w = MeasureText(l1, 22), w2 = MeasureText(l2, 12), bw = (w > w2 ? w : w2) + 24;
        DrawRectangle(400 - bw / 2, 52, bw, 50, Fade(BLACK, 0.6f));
        DrawText(l1, 400 - w / 2, 58, 22, Fade(RED, pulse));
        DrawText(l2, 400 - w2 / 2, 84, 12, Fade(WHITE, 0.85f));
    }

    const UiRect lv = SessionUI_Leave();
    DrawRectangleRec(R(lv), Fade(BLACK, 0.55f));
    DrawRectangleLines((int)lv.x, (int)lv.y, (int)lv.w, (int)lv.h, leaveArmed ? RED : LIGHTGRAY);
    DrawText("LEAVE", (int)(lv.x + (lv.w - (float)MeasureText("LEAVE", 16)) / 2.0f), (int)lv.y + 7, 16, WHITE);
    if (showKeys) {
        const char *k = leaveArmed ? "PRESS TAB AGAIN TO LEAVE" : "TAB: LEAVE";
        DrawText(k, 790 - MeasureText(k, 12), 44, 12, leaveArmed ? RED : Fade(WHITE, 0.6f));
    }

    // The player's own health, as the server says it (docs/vitals.md). The regular health is never a bar: the screen's red edge and flash show it. The extra health is
    // a bar only while there is some. Downed, the player sees how long they have and who is healing them; in the audience, whom they are watching.
    const NetClientVitals *vt = &c->vit;
    {
        const float total = (float)vt->hp + (float)vt->extra, frame = GetFrameTime();
        if (g_vitLast >= 0.0f && total < g_vitLast - 1.0f) g_vitFlash = 1.0f;                       // lost some (regenerating is not a flash)
        g_vitLast = total;
        g_vitFlash = g_vitFlash - frame * 4.0f > 0.0f ? g_vitFlash - frame * 4.0f : 0.0f;
        if (vt->status != NETV_AUDIENCE) ScreenFx_DrawHealthEffects(800, 450, (float)vt->hp / 255.0f, g_vitFlash, (float)GetTime());
    }
    if (vt->status == NETV_DOWNED) {
        const float pulse = 0.7f + 0.3f * sinf((float)GetTime() * 5.0f);
        DrawRectangle(0, 0, 800, 450, Fade((Color){ 90, 0, 0, 255 }, 0.16f));
        const char *t1 = "YOU ARE DOWN", *t2 = vt->heal > 0 ? "BEING HEALED" : "BLEEDING OUT: A TEAMMATE CAN HEAL YOU";
        DrawText(t1, 400 - MeasureText(t1, 30) / 2, 128, 30, Fade(RED, pulse));
        DrawText(t2, 400 - MeasureText(t2, 12) / 2, 164, 12, Fade(WHITE, 0.9f));
        DrawRectangle(290, 182, 220, 8, Fade(BLACK, 0.6f));
        DrawRectangle(291, 183, (int)(218.0f * (float)vt->bleed / 255.0f), 6, ORANGE);
        if (vt->heal > 0) {
            DrawRectangle(290, 196, 220, 8, Fade(BLACK, 0.6f));
            DrawRectangle(291, 197, (int)(218.0f * (float)vt->heal / 255.0f), 6, GREEN);
        }
    } else if (vt->status == NETV_AUDIENCE) {
        DrawRectangle(0, 0, 800, 40, Fade(BLACK, 0.55f));
        const NetMode *mode = NetModes_Get(c->mode);
        const char *t = mode->respawnSecs > 0.0f ? TextFormat("YOU WERE KILLED: BACK IN %d", (int)ceilf(NetClient_RespawnLeft(c) * mode->respawnSecs)) : "YOU ARE OUT OF THE MATCH: WATCHING YOUR TEAM";
        const char *t2 = "TAP FIRE TO WATCH SOMEONE ELSE";
        DrawText(t, 400 - MeasureText(t, 16) / 2, 6, 16, Fade(WHITE, 0.9f));
        DrawText(t2, 400 - MeasureText(t2, 11) / 2, 25, 11, Fade(WHITE, 0.6f));
    } else {
        uint8_t downedId = 0;                                                                       // a teammate on the floor within reach: the prompt to heal
        if (NetClient_NearestDowned(c, GetTime() * 1000.0, VitalsConfig_Get()->reviveRange, &downedId)) {
            const char *t = TextFormat("HOLD USE TO HEAL P%d", downedId + 1);
            DrawText(t, 400 - MeasureText(t, 18) / 2, 300, 18, Fade(GREEN, 0.5f + 0.4f * sinf((float)GetTime() * 6.0f)));
        }
    }
    {   // the game mode, small and out of the way, so two phones can tell which game they are in
        const char *m = NetModes_Get(c->mode)->name;
        DrawText(m, 400 - MeasureText(m, 11) / 2, vt->status == NETV_AUDIENCE ? 44 : 4, 11, Fade(WHITE, 0.45f));
    }
    if (vt->status != NETV_AUDIENCE) HudExtra_Draw((float)vt->extra / 255.0f);
    if (vt->status == NETV_ALIVE) {                                                                 // what is in hand, and what could be picked up (docs/items.md)
        const NetClientGear *g = &c->gear;
        const WeaponDef *d = Weapon_Def(g->cur < WEAPON_COUNT ? (WeaponId)g->cur : WEAPON_HANDS);
        HudView wv = { 0 };
        wv.weaponName = d->name; wv.weaponIsGun = d->kind == WEAPON_KIND_GUN; wv.weaponIsMelee = d->kind == WEAPON_KIND_MELEE;
        wv.magSize = d->magSize; wv.mag = g->mag; wv.magEmpty = wv.weaponIsGun && g->mag == 0;
        wv.ammo = g->ammo;                                                                           // the reserve in the bag
        wv.weaponWears = d->durability > 0; wv.weaponCondition = (float)g->cond / 255.0f;
        HudWeapon_Draw(&wv);
        NetClientItem near;
        if (NetClient_ItemInReach(c, PICKUP_REACH, &near)) {
            const char *t = TextFormat("USE: PICK UP %s", Pickup_Label((PickupKind)near.kind));
            DrawText(t, 400 - MeasureText(t, 16) / 2, 326, 16, Fade(WHITE, 0.6f + 0.3f * sinf((float)GetTime() * 5.0f)));
        }
        uint8_t downedId;
        if (NetClient_NearestDowned(c, GetTime() * 1000.0, VitalsConfig_Get()->reviveRange, &downedId)) {
            const char *t = TextFormat("HOLD USE: REVIVE P%d", downedId + 1);
            DrawText(t, 400 - MeasureText(t, 16) / 2, 346, 16, Fade((Color){ 120, 255, 140, 255 }, 0.6f + 0.3f * sinf((float)GetTime() * 5.0f)));
        }
    }
    HudStamina_Draw(p->stamina / PLAYER_STAMINA_MAX, p->exhausted, STAMINA_EXHAUST_RECOVER / PLAYER_STAMINA_MAX);      // the same always-on bar the single-player HUD draws

#if TOWER_INPUT_TOUCH
    if (Input_Scheme() == INPUT_SCHEME_TOUCH) {
        HudView hv = { 0 };
        hv.alive = p->health.isAlive && vt->status == NETV_ALIVE; hv.sprinting = p->sprinting; hv.sliding = p->sliding; hv.exhausted = p->exhausted;
        hv.stamina01 = p->stamina / PLAYER_STAMINA_MAX;
        hv.slideShown = NetPlay_SlideShown(p); hv.diveShown = NetPlay_DiveShown(p);
        SessionTouchView_Fill(c, GetTime() * 1000.0, &hv);                        // USE (pick up / revive), SWAP and RELOAD: the same answer the touch input uses (touch_view.h)
        hv.tooTiredToSlide = p->stamina < STAMINA_SLIDE_COST; hv.tooTiredToDive = p->exhausted || p->stamina < STAMINA_DIVE_COST;
        HudControls_Draw(&hv);
    }
#endif
    if (c->cheats) CheatPanel_Draw(c->cheatFlags);                                                   // over everything: the cheat panel, when the server allows cheats (docs/cheats.md)
}
