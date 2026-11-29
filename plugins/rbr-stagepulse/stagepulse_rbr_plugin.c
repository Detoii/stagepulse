/*
 * StagePulsePlugin.dll — Passive, Read-Only RBR 1.02 SSE + NGP 7 Telemetry Bridge
 *
 * Streams raw unclipped steering-column torque (`car + 0x0AEC`), active
 * `ForceFeedbackSensitivity` (`*(car + 0x0034) + 0x44A0`), and continuous
 * 4-wheel angular velocities (`wheel[i] + 0x0EA0`, rad/s) + ground contact flags
 * (`wheel[i] + 0x0EBC`) to StagePulse over localhost UDP (default 127.0.0.1:6777).
 *
 * Design invariants:
 * - 100% read-only & hook-free: no code patches, no DirectInput hooks, no game-thread
 *   stalls. All memory reads use `ReadProcessMemory(GetCurrentProcess(), ...)` from a
 *   low-overhead background thread so concurrent stage exit/teardown can never raise
 *   an access violation.
 * - Pure C + explicit MSVC 7.1 `__thiscall` `IPlugin` vtable (9 slots verified against
 *   `RichardBurnsRally_SSE.exe`), zero C++ runtime dependencies.
 * - Optional override via `Plugins\StagePulsePlugin.ini`:
 *     [StagePulse]
 *     Host=127.0.0.1
 *     Port=6777
 */

#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <mmsystem.h>
#include <math.h>
#include <stdint.h>
#include <string.h>

/* Fixed 32-bit virtual addresses & verified offsets (RichardBurnsRally_SSE.exe 1.02 + NGP 7) */
#define RBR_CAR_PTR_VA        0x008EF660u
#define RBR_PHYS_MGR_PTR_VA   0x01659B70u /* dword_1659B70 -> physics manager */
#define OFF_PHYS_MAT_TABLE    0x0024u     /* *(phys_mgr + 0x24) + 0x18 = material table */
#define OFF_MAT_TABLE_BASE    0x0018u
#define MAT_ENTRY_STRIDE      352u
#define OFF_MAT_ACTIVE_FLAG   356u        /* (*(mat_table + 352*id + 356) & 1) */
#define OFF_MAT_DATA_BASE     12u         /* entry = mat_table + 352*id + 12 */
#define OFF_MAT_SURFACE_TYPE  0x0148u     /* uint32_t: 0=Rough/Water, 1=Gravel, 2=Tarmac, 3=Snow/Ice, 4=Dirt, 5=Grass */

#define OFF_CAR_CFG_PTR       0x0034u
#define OFF_CAR_WHEEL_PTRS    0x0470u /* 4 x uint32_t [LF, RF, LB, RB] */
#define OFF_CAR_FFB_TORQUE_NM 0x0AECu /* float: speed-smoothed raw steering torque (Nm) */
#define OFF_CFG_FFB_SENS      0x44A0u /* float: ForceFeedbackSensitivity */
#define OFF_WHEEL_MAT1_ID     0x0C04u /* uint32_t: ground contact material 1 ID */
#define OFF_WHEEL_MAT2_ID     0x0C08u /* uint32_t: ground contact material 2 ID */
#define OFF_WHEEL_MAT_BLEND   0x0C0Cu /* float: blend weight of mat1 (0..1) */
#define OFF_WHEEL_OMEGA       0x0EA0u /* float: continuous angular velocity (rad/s) */
#define OFF_WHEEL_IN_CONTACT  0x0EBCu /* int32: ground contact flag (0/1) */

#define STAGEPULSE_DEFAULT_HOST "127.0.0.1"
#define STAGEPULSE_DEFAULT_PORT 6777u
#define STAGEPULSE_PKT_VERSION  2u
#define RBR_SURFACE_UNKNOWN     0xFFu

#pragma pack(push, 1)
typedef struct {
    char     magic[4];         /* "SPFB" */
    uint32_t version;          /* 2 */
    uint32_t seq;              /* monotonic packet sequence */
    float    ffb_torque_nm;    /* raw unclipped steering-column torque (Nm) */
    float    ffb_sens;         /* active ForceFeedbackSensitivity */
    float    ffb_norm;         /* NGP non-linear curve: sign(tau)*(1 - 0.975^(|tau|*100/sens)) */
    float    wheel_omega[4];   /* continuous rad/s [FL, FR, RL, RR] */
    uint8_t  wheel_contact[4]; /* ground contact flag (0/1) [FL, FR, RL, RR] */
    uint8_t  wheel_surface[4]; /* RBR material Type (0..5), or 0xFF if airborne/unknown [FL, FR, RL, RR] */
} StagePulseFfbPacket;
#pragma pack(pop)

typedef char static_assert_pkt_size[(sizeof(StagePulseFfbPacket) == 48) ? 1 : -1];

/* Verified 9-slot MSVC 7.1 `IPlugin` vtable layout from RichardBurnsRally_SSE.exe */
typedef struct IPluginVtable {
    void*       (__attribute__((thiscall)) *dtor)(void* self, int flags);
    const char* (__attribute__((thiscall)) *GetName)(void* self);
    void        (__attribute__((thiscall)) *DrawResultsUI)(void* self);
    void        (__attribute__((thiscall)) *DrawFrontEndPage)(void* self);
    void        (__attribute__((thiscall)) *HandleFrontEndEvents)(
                    void* self, unsigned char txtKeyboard,
                    int bUp, int bDown, int bLeft, int bRight, int bSelect);
    void        (__attribute__((thiscall)) *TickFrontEndPage)(void* self, float fTimeDelta);
    void        (__attribute__((thiscall)) *StageStarted)(
                    void* self, int iMap, const char* ptxtPlayerName, int bWasFalseStart);
    void        (__attribute__((thiscall)) *HandleResults)(
                    void* self, float fCheckPoint1, float fCheckPoint2,
                    float fFinishTime, const char* ptxtPlayerName);
    void        (__attribute__((thiscall)) *CheckPoint)(
                    void* self, float fCheckPointTime, int iCheckPointID,
                    const char* ptxtPlayerName);
} IPluginVtable;

typedef struct StagePulsePlugin {
    const IPluginVtable* vtbl;
    HANDLE               stop_event;
    HANDLE               worker_thread;
    volatile LONG        running;
    char                 target_host[64];
    uint16_t             target_port;
} StagePulsePlugin;

static HMODULE g_module = NULL;

static int valid_va(uint32_t va) {
    return (va >= 0x00010000u && va <= 0x7FFF0000u);
}

static float sanitize_f32(float v) {
    return isfinite(v) ? v : 0.0f;
}

static float compute_ngp_ffb_norm(float torque_nm, float ffb_sens) {
    if (!isfinite(torque_nm) || torque_nm == 0.0f || !isfinite(ffb_sens) || ffb_sens <= 1e-4f) {
        return 0.0f;
    }
    double exp_val = fabs((double)torque_nm) * 100.0 / (double)ffb_sens;
    double mag = 1.0 - pow(0.9750000238418579, exp_val);
    if (mag < 0.0) mag = 0.0;
    if (mag > 1.0) mag = 1.0;
    return (torque_nm < 0.0f) ? (float)(-mag) : (float)mag;
}

static int safe_read(HANDLE proc, uint32_t va, void* dst, SIZE_T len) {
    SIZE_T got = 0;
    if (!valid_va(va)) {
        return 0;
    }
    return ReadProcessMemory(proc, (LPCVOID)(uintptr_t)va, dst, len, &got) && (got == len);
}

static uint8_t lookup_surface_type(HANDLE proc, uint32_t mat_table_va, uint32_t mat_id) {
    if (!valid_va(mat_table_va) || mat_id == 0u || mat_id >= 256u) {
        return RBR_SURFACE_UNKNOWN;
    }
    uint8_t flag = 0;
    if (!safe_read(proc, mat_table_va + MAT_ENTRY_STRIDE * mat_id + OFF_MAT_ACTIVE_FLAG, &flag, 1) ||
        (flag & 1u) == 0u) {
        return RBR_SURFACE_UNKNOWN;
    }
    uint32_t stype = 0xFFu;
    uint32_t entry_va = mat_table_va + MAT_ENTRY_STRIDE * mat_id + OFF_MAT_DATA_BASE;
    if (!safe_read(proc, entry_va + OFF_MAT_SURFACE_TYPE, &stype, sizeof(stype))) {
        return RBR_SURFACE_UNKNOWN;
    }
    return (stype <= 5u) ? (uint8_t)stype : RBR_SURFACE_UNKNOWN;
}

static int sample_rbr_state(HANDLE proc, StagePulseFfbPacket* pkt) {
    uint32_t car_va = 0;
    if (!safe_read(proc, RBR_CAR_PTR_VA, &car_va, sizeof(car_va)) || !valid_va(car_va)) {
        return 0;
    }

    uint32_t cfg_va = 0;
    uint32_t wheel_vas[4] = {0, 0, 0, 0};
    float ffb_torque_nm = 0.0f;
    if (!safe_read(proc, car_va + OFF_CAR_CFG_PTR, &cfg_va, sizeof(cfg_va)) ||
        !safe_read(proc, car_va + OFF_CAR_WHEEL_PTRS, wheel_vas, sizeof(wheel_vas)) ||
        !safe_read(proc, car_va + OFF_CAR_FFB_TORQUE_NM, &ffb_torque_nm, sizeof(ffb_torque_nm))) {
        return 0;
    }

    if (!valid_va(cfg_va)) {
        return 0;
    }
    for (int i = 0; i < 4; ++i) {
        if (!valid_va(wheel_vas[i])) {
            return 0;
        }
    }

    float ffb_sens = 100.0f;
    if (!safe_read(proc, cfg_va + OFF_CFG_FFB_SENS, &ffb_sens, sizeof(ffb_sens))) {
        return 0;
    }

    /* Resolve RBR global physics material table: *(*0x01659B70 + 0x24) + 0x18 */
    uint32_t mat_table_va = 0;
    uint32_t phys_mgr_va = 0;
    uint32_t phys_sub_va = 0;
    if (safe_read(proc, RBR_PHYS_MGR_PTR_VA, &phys_mgr_va, sizeof(phys_mgr_va)) &&
        valid_va(phys_mgr_va) &&
        safe_read(proc, phys_mgr_va + OFF_PHYS_MAT_TABLE, &phys_sub_va, sizeof(phys_sub_va)) &&
        valid_va(phys_sub_va)) {
        mat_table_va = phys_sub_va + OFF_MAT_TABLE_BASE;
    }

    /* Read wheel spin/contact [0x0EA0..0x0EC0] and ground material [0x0C04..0x0C10] */
    uint8_t wbuf[32];
    uint8_t mbuf[12];
    for (int i = 0; i < 4; ++i) {
        if (!safe_read(proc, wheel_vas[i] + OFF_WHEEL_OMEGA, wbuf, sizeof(wbuf))) {
            return 0;
        }
        float omega = 0.0f;
        int32_t in_contact = 0;
        memcpy(&omega, wbuf + 0, sizeof(omega));
        memcpy(&in_contact, wbuf + (OFF_WHEEL_IN_CONTACT - OFF_WHEEL_OMEGA), sizeof(in_contact));
        pkt->wheel_omega[i] = sanitize_f32(omega);
        pkt->wheel_contact[i] = (in_contact != 0) ? 1u : 0u;

        uint8_t surf = RBR_SURFACE_UNKNOWN;
        if (in_contact != 0 && valid_va(mat_table_va) &&
            safe_read(proc, wheel_vas[i] + OFF_WHEEL_MAT1_ID, mbuf, sizeof(mbuf))) {
            uint32_t mat1 = 0, mat2 = 0;
            float blend = 1.0f;
            memcpy(&mat1, mbuf + 0, sizeof(mat1));
            memcpy(&mat2, mbuf + 4, sizeof(mat2));
            memcpy(&blend, mbuf + 8, sizeof(blend));
            uint32_t dom_id = 0;
            if (mat1 != 0u && mat2 != 0u) {
                dom_id = (blend >= 0.5f) ? mat1 : mat2;
            } else if (mat1 != 0u) {
                dom_id = mat1;
            } else {
                dom_id = mat2;
            }
            surf = lookup_surface_type(proc, mat_table_va, dom_id);
        }
        pkt->wheel_surface[i] = surf;
    }

    pkt->ffb_torque_nm = sanitize_f32(ffb_torque_nm);
    pkt->ffb_sens = sanitize_f32(ffb_sens);
    pkt->ffb_norm = compute_ngp_ffb_norm(pkt->ffb_torque_nm, pkt->ffb_sens);
    return 1;
}

static void load_optional_ini(StagePulsePlugin* self) {
    lstrcpynA(self->target_host, STAGEPULSE_DEFAULT_HOST, (int)sizeof(self->target_host));
    self->target_port = STAGEPULSE_DEFAULT_PORT;

    char ini_path[MAX_PATH];
    DWORD len = GetModuleFileNameA(g_module, ini_path, MAX_PATH);
    if (len == 0 || len >= MAX_PATH - 16) {
        return;
    }
    char* slash = strrchr(ini_path, '\\');
    if (!slash) {
        return;
    }
    lstrcpynA(slash + 1, "StagePulsePlugin.ini", (int)(MAX_PATH - (slash + 1 - ini_path)));

    if (GetFileAttributesA(ini_path) == INVALID_FILE_ATTRIBUTES) {
        return;
    }

    char host_buf[64];
    DWORD n = GetPrivateProfileStringA(
        "StagePulse", "Host", STAGEPULSE_DEFAULT_HOST,
        host_buf, (DWORD)sizeof(host_buf), ini_path);
    if (n > 0 && n < sizeof(self->target_host)) {
        lstrcpynA(self->target_host, host_buf, (int)sizeof(self->target_host));
    }

    UINT port = GetPrivateProfileIntA("StagePulse", "Port", STAGEPULSE_DEFAULT_PORT, ini_path);
    if (port >= 1024u && port <= 65535u) {
        self->target_port = (uint16_t)port;
    }
}

static DWORD WINAPI worker_proc(LPVOID arg) {
    StagePulsePlugin* self = (StagePulsePlugin*)arg;
    HANDLE proc = GetCurrentProcess();

    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        return 0;
    }

    SOCKET sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (sock == INVALID_SOCKET) {
        WSACleanup();
        return 0;
    }

    struct sockaddr_in dst;
    memset(&dst, 0, sizeof(dst));
    dst.sin_family = AF_INET;
    dst.sin_port = htons(self->target_port);
    dst.sin_addr.s_addr = inet_addr(self->target_host);
    if (dst.sin_addr.s_addr == INADDR_NONE) {
        dst.sin_addr.s_addr = inet_addr(STAGEPULSE_DEFAULT_HOST);
    }

    timeBeginPeriod(1);

    StagePulseFfbPacket pkt;
    memset(&pkt, 0, sizeof(pkt));
    memcpy(pkt.magic, "SPFB", 4);
    pkt.version = STAGEPULSE_PKT_VERSION;

    uint32_t seq = 0;
    while (InterlockedCompareExchange(&self->running, 0, 0) != 0) {
        if (sample_rbr_state(proc, &pkt)) {
            pkt.seq = ++seq;
            sendto(sock, (const char*)&pkt, (int)sizeof(pkt), 0,
                   (const struct sockaddr*)&dst, (int)sizeof(dst));
            if (WaitForSingleObject(self->stop_event, 1) == WAIT_OBJECT_0) {
                break;
            }
        } else {
            /* In menus / loading screens: stay idle at ~50 Hz (zero CPU impact) */
            if (WaitForSingleObject(self->stop_event, 20) == WAIT_OBJECT_0) {
                break;
            }
        }
    }

    timeEndPeriod(1);
    closesocket(sock);
    WSACleanup();
    return 0;
}

static void stop_worker(StagePulsePlugin* self) {
    if (InterlockedExchange(&self->running, 0) != 0) {
        if (self->stop_event) {
            SetEvent(self->stop_event);
        }
        if (self->worker_thread) {
            WaitForSingleObject(self->worker_thread, 1500);
            CloseHandle(self->worker_thread);
            self->worker_thread = NULL;
        }
        if (self->stop_event) {
            CloseHandle(self->stop_event);
            self->stop_event = NULL;
        }
    }
}

/* --- `IPlugin` vtable callbacks (MSVC 7.1 `__thiscall`) --- */

static void* __attribute__((thiscall)) plugin_dtor(void* self_ptr, int flags) {
    StagePulsePlugin* self = (StagePulsePlugin*)self_ptr;
    (void)flags;
    stop_worker(self);
    return self_ptr;
}

static const char* __attribute__((thiscall)) plugin_get_name(void* self_ptr) {
    (void)self_ptr;
    return "StagePulse Bridge";
}

static void __attribute__((thiscall)) plugin_draw_results_ui(void* self_ptr) {
    (void)self_ptr;
}

static void __attribute__((thiscall)) plugin_draw_frontend_page(void* self_ptr) {
    (void)self_ptr;
}

static void __attribute__((thiscall)) plugin_handle_frontend_events(
    void* self_ptr, unsigned char txtKeyboard,
    int bUp, int bDown, int bLeft, int bRight, int bSelect)
{
    (void)self_ptr;
    (void)txtKeyboard;
    (void)bUp;
    (void)bDown;
    (void)bLeft;
    (void)bRight;
    (void)bSelect;
}

static void __attribute__((thiscall)) plugin_tick_frontend_page(void* self_ptr, float fTimeDelta) {
    (void)self_ptr;
    (void)fTimeDelta;
}

static void __attribute__((thiscall)) plugin_stage_started(
    void* self_ptr, int iMap, const char* ptxtPlayerName, int bWasFalseStart)
{
    (void)self_ptr;
    (void)iMap;
    (void)ptxtPlayerName;
    (void)bWasFalseStart;
}

static void __attribute__((thiscall)) plugin_handle_results(
    void* self_ptr, float fCheckPoint1, float fCheckPoint2,
    float fFinishTime, const char* ptxtPlayerName)
{
    (void)self_ptr;
    (void)fCheckPoint1;
    (void)fCheckPoint2;
    (void)fFinishTime;
    (void)ptxtPlayerName;
}

static void __attribute__((thiscall)) plugin_checkpoint(
    void* self_ptr, float fCheckPointTime, int iCheckPointID, const char* ptxtPlayerName)
{
    (void)self_ptr;
    (void)fCheckPointTime;
    (void)iCheckPointID;
    (void)ptxtPlayerName;
}

static const IPluginVtable g_vtable = {
    plugin_dtor,
    plugin_get_name,
    plugin_draw_results_ui,
    plugin_draw_frontend_page,
    plugin_handle_frontend_events,
    plugin_tick_frontend_page,
    plugin_stage_started,
    plugin_handle_results,
    plugin_checkpoint,
};

static StagePulsePlugin g_plugin = {
    &g_vtable,
    NULL,
    NULL,
    0,
    STAGEPULSE_DEFAULT_HOST,
    STAGEPULSE_DEFAULT_PORT,
};

__declspec(dllexport) void* __cdecl RBR_CreatePlugin(void* pGame) {
    (void)pGame;
    if (InterlockedCompareExchange(&g_plugin.running, 1, 0) == 0) {
        load_optional_ini(&g_plugin);
        g_plugin.stop_event = CreateEventA(NULL, TRUE, FALSE, NULL);
        if (g_plugin.stop_event) {
            g_plugin.worker_thread = CreateThread(NULL, 0, worker_proc, &g_plugin, 0, NULL);
            if (!g_plugin.worker_thread) {
                CloseHandle(g_plugin.stop_event);
                g_plugin.stop_event = NULL;
                InterlockedExchange(&g_plugin.running, 0);
            }
        } else {
            InterlockedExchange(&g_plugin.running, 0);
        }
    }
    return &g_plugin;
}

BOOL WINAPI DllMain(HINSTANCE hinstDLL, DWORD fdwReason, LPVOID lpvReserved) {
    if (fdwReason == DLL_PROCESS_ATTACH) {
        g_module = (HMODULE)hinstDLL;
        DisableThreadLibraryCalls(hinstDLL);
    } else if (fdwReason == DLL_PROCESS_DETACH && lpvReserved == NULL) {
        stop_worker(&g_plugin);
    }
    return TRUE;
}
