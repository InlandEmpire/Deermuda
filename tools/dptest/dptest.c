/*
 * dptest: a tiny harness around the *real* Microsoft DirectPlay 8 (dpnet.dll), used to
 *  (a) produce ground-truth DirectPlay wire traffic (real client <-> real server, through a logging relay), and
 *  (b) test tef-server with the same DirectPlay stack and send flags the Endless Forest client uses.
 *
 * No DirectX SDK headers needed: the few COM interfaces used are declared below with the vtable
 * layout confirmed against the game's network channel DLL (Connect=+1Ch, Send=+20h, SendTo=+38h, ...).
 *
 * Build (32-bit, like the game):  tools\dptest\build.ps1
 *
 * Usage:
 *   dptest server <port> [seconds]                 host a client/server session (app GUID of TEF)
 *   dptest client <host> <port> <script> [name]    enumerate + connect, run a script, close
 * Script is a comma-separated list of steps:
 *   sleep:<ms>                 wait
 *   g:<hex>                    send hex bytes guaranteed (DPNSEND_GUARANTEED, like Quest3D reliable sends)
 *   u:<hex>                    send hex bytes non-guaranteed (DPNSEND_NOCOMPLETE|NOLOOPBACK, 150 ms timeout)
 *   p:<hex>                    send guaranteed + complete-on-process (like Quest3D's ping, flags 0x0C)
 *   big:<n>                    send n bytes guaranteed (pattern), to exercise fragmentation
 *   close                      Close(0) now (otherwise closes at script end)
 * Every received message and every DirectPlay event is printed as one line on stdout.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef DWORD DPNID;
typedef DWORD DPNHANDLE;
typedef HRESULT (WINAPI *PFNDPNMESSAGEHANDLER)(PVOID, DWORD, PVOID);

static const GUID CLSID_DirectPlay8Client  = {0x743F1DC6,0x5ABA,0x429F,{0x8B,0xDF,0xC5,0x4D,0x03,0x25,0x3D,0xC2}};
static const GUID IID_IDirectPlay8Client   = {0x5102DACD,0x241B,0x11D3,{0xAE,0xA7,0x00,0x60,0x97,0xB0,0x14,0x11}};
static const GUID CLSID_DirectPlay8Server  = {0xDA825E1B,0x6830,0x43D7,{0x83,0x5D,0x0B,0x5A,0xD8,0x29,0x56,0xA2}};
static const GUID IID_IDirectPlay8Server   = {0x5102DACE,0x241B,0x11D3,{0xAE,0xA7,0x00,0x60,0x97,0xB0,0x14,0x11}};
static const GUID CLSID_DirectPlay8Address = {0x934A9523,0xA3CA,0x4BC5,{0xAD,0xA0,0xD6,0xD9,0x5D,0x97,0x94,0x21}};
static const GUID IID_IDirectPlay8Address  = {0x83783300,0x4063,0x4C8A,{0x9D,0xB3,0x82,0x83,0x0A,0x7F,0xEB,0x31}};
/* The Endless Forest application GUID (engine/network/Common/Session ID.cgr, also on the wire). */
static const GUID TEF_APP_GUID = {0x8E494221,0xD959,0x4B2F,{0xBE,0xDD,0x88,0x12,0xF8,0xD0,0xB0,0x5E}};

typedef struct {
    DWORD dwSize, dwFlags;
    GUID guidInstance, guidApplication;
    DWORD dwMaxPlayers, dwCurrentPlayers;
    WCHAR *pwszSessionName, *pwszPassword;
    PVOID pvReservedData; DWORD dwReservedDataSize;
    PVOID pvApplicationReservedData; DWORD dwApplicationReservedDataSize;
} DPN_APPLICATION_DESC;
typedef struct { DWORD dwBufferSize; BYTE *pBufferData; } DPN_BUFFER_DESC;
typedef struct { DWORD dwSize, dwInfoFlags; WCHAR *pwszName; PVOID pvData; DWORD dwDataSize, dwPlayerFlags; } DPN_PLAYER_INFO;

typedef struct IDP8Address IDP8Address;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDP8Address*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDP8Address*);
    ULONG (STDMETHODCALLTYPE *Release)(IDP8Address*);
    HRESULT (STDMETHODCALLTYPE *BuildFromURLW)(IDP8Address*, WCHAR*);
    HRESULT (STDMETHODCALLTYPE *BuildFromURLA)(IDP8Address*, CHAR*);
    void *rest[17];
} IDP8AddressVtbl;
struct IDP8Address { IDP8AddressVtbl *v; };

typedef struct IDP8Client IDP8Client;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDP8Client*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDP8Client*);
    ULONG (STDMETHODCALLTYPE *Release)(IDP8Client*);
    HRESULT (STDMETHODCALLTYPE *Initialize)(IDP8Client*, PVOID, PFNDPNMESSAGEHANDLER, DWORD);
    void *EnumServiceProviders;
    HRESULT (STDMETHODCALLTYPE *EnumHosts)(IDP8Client*, DPN_APPLICATION_DESC*, IDP8Address*, IDP8Address*, PVOID, DWORD, DWORD, DWORD, DWORD, PVOID, DPNHANDLE*, DWORD);
    void *CancelAsyncOperation;
    HRESULT (STDMETHODCALLTYPE *Connect)(IDP8Client*, const DPN_APPLICATION_DESC*, IDP8Address*, IDP8Address*, const void*, const void*, const void*, DWORD, void*, DPNHANDLE*, DWORD);
    HRESULT (STDMETHODCALLTYPE *Send)(IDP8Client*, const DPN_BUFFER_DESC*, DWORD, DWORD, void*, DPNHANDLE*, DWORD);
    HRESULT (STDMETHODCALLTYPE *GetSendQueueInfo)(IDP8Client*, DWORD*, DWORD*, DWORD);
    void *GetApplicationDesc;
    HRESULT (STDMETHODCALLTYPE *SetClientInfo)(IDP8Client*, const DPN_PLAYER_INFO*, PVOID, DPNHANDLE*, DWORD);
    void *GetServerInfo, *GetServerAddress;
    HRESULT (STDMETHODCALLTYPE *Close)(IDP8Client*, DWORD);   /* +38h, as called by the game's DX8_Client::DisconnectClient */
    void *rest[7];
} IDP8ClientVtbl;
struct IDP8Client { IDP8ClientVtbl *v; };

typedef struct IDP8Server IDP8Server;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDP8Server*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDP8Server*);
    ULONG (STDMETHODCALLTYPE *Release)(IDP8Server*);
    HRESULT (STDMETHODCALLTYPE *Initialize)(IDP8Server*, PVOID, PFNDPNMESSAGEHANDLER, DWORD);
    void *EnumServiceProviders, *CancelAsyncOperation, *GetSendQueueInfo, *GetApplicationDesc;
    HRESULT (STDMETHODCALLTYPE *SetServerInfo)(IDP8Server*, const DPN_PLAYER_INFO*, PVOID, DPNHANDLE*, DWORD);
    void *GetClientInfo, *GetClientAddress, *GetLocalHostAddresses, *SetApplicationDesc;
    HRESULT (STDMETHODCALLTYPE *Host)(IDP8Server*, const DPN_APPLICATION_DESC*, IDP8Address**, DWORD, const void*, const void*, void*, DWORD);
    HRESULT (STDMETHODCALLTYPE *SendTo)(IDP8Server*, DPNID, const DPN_BUFFER_DESC*, DWORD, DWORD, void*, DPNHANDLE*, DWORD);
    void *CreateGroup, *DestroyGroup, *AddPlayerToGroup, *RemovePlayerFromGroup, *SetGroupInfo, *GetGroupInfo,
         *EnumPlayersAndGroups, *EnumGroupMembers;
    HRESULT (STDMETHODCALLTYPE *Close)(IDP8Server*, DWORD);
    void *rest[10];
} IDP8ServerVtbl;
struct IDP8Server { IDP8ServerVtbl *v; };

#define DPN_MSGID(x) (0xFFFF0000u | (x))
#define DPNSEND_NOCOMPLETE 0x2
#define DPNSEND_COMPLETEONPROCESS 0x4
#define DPNSEND_GUARANTEED 0x8
#define DPNSEND_NOLOOPBACK 0x20
#define DPNSESSION_CLIENT_SERVER 0x1

static CRITICAL_SECTION g_lock;
static DWORD g_t0;
static IDP8Server *g_server;
static volatile LONG g_connected, g_terminated, g_enumDone;
static DPN_APPLICATION_DESC g_foundDesc;
static IDP8Address *g_foundHost, *g_foundDevice;
static volatile LONG g_found;
static HANDLE g_connectEvent;
static HRESULT g_connectHr;

static void out(const char *fmt, ...)
{
    va_list ap;
    EnterCriticalSection(&g_lock);
    printf("%7lu ", GetTickCount() - g_t0);
    va_start(ap, fmt); vprintf(fmt, ap); va_end(ap);
    printf("\n"); fflush(stdout);
    LeaveCriticalSection(&g_lock);
}

static void hexline(char *dst, size_t cap, const BYTE *p, DWORD n)
{
    DWORD i; size_t o = 0;
    for (i = 0; i < n && o + 3 < cap; i++) o += sprintf(dst + o, "%02x", p[i]);
    if (i < n && o + 4 < cap) strcpy(dst + o, "...");
    else dst[o] = 0;
}

static HRESULT WINAPI on_msg(PVOID ctx, DWORD id, PVOID msg)
{
    static char hex[8192];
    DWORD *m = (DWORD *)msg;
    (void)ctx;
    switch (id) {
    case DPN_MSGID(0x11): { /* RECEIVE: dwSize, dpnidSender, pvPlayerContext, pReceiveData, dwReceiveDataSize, hBuffer */
        hexline(hex, sizeof hex, (BYTE *)m[3], m[4]);
        out("RECV from=%08lx len=%lu %s", m[1], m[4], hex);
        if (g_server) { /* echo back guaranteed, so the client side sees server->client traffic too */
            DPN_BUFFER_DESC bd; DPNHANDLE h; HRESULT hr;
            bd.dwBufferSize = m[4]; bd.pBufferData = (BYTE *)m[3];
            hr = g_server->v->SendTo(g_server, m[1], &bd, 1, 0, NULL, &h, DPNSEND_GUARANTEED);
            out("echo SendTo hr=%08lx", hr);
        }
        return S_OK;
    }
    case DPN_MSGID(0x07): out("CREATE_PLAYER dpnid=%08lx", m[1]); return S_OK;
    case DPN_MSGID(0x09): out("DESTROY_PLAYER dpnid=%08lx reason=%lu", m[1], m[3]); return S_OK;
    case DPN_MSGID(0x0e): out("INDICATE_CONNECT"); return S_OK;
    case DPN_MSGID(0x0a): out("ENUM_HOSTS_QUERY"); return S_OK;
    case DPN_MSGID(0x0b): { /* ENUM_HOSTS_RESPONSE */
        const DPN_APPLICATION_DESC *d = (const DPN_APPLICATION_DESC *)m[3];
        if (InterlockedCompareExchange(&g_found, 1, 0) == 0) {
            g_foundDesc = *d;
            g_foundDesc.pwszSessionName = NULL; g_foundDesc.pwszPassword = NULL;
            g_foundDesc.pvReservedData = NULL; g_foundDesc.dwReservedDataSize = 0;
            g_foundDesc.pvApplicationReservedData = NULL; g_foundDesc.dwApplicationReservedDataSize = 0;
            ((IDP8Address *)m[1])->v->AddRef((IDP8Address *)m[1]); g_foundHost = (IDP8Address *)m[1];
            ((IDP8Address *)m[2])->v->AddRef((IDP8Address *)m[2]); g_foundDevice = (IDP8Address *)m[2];
        }
        out("ENUM_HOSTS_RESPONSE session=%ls players=%lu flags=%lu rtt=%lu", d->pwszSessionName ? d->pwszSessionName : L"(null)",
            d->dwCurrentPlayers, d->dwFlags, m[7]);
        return S_OK;
    }
    case DPN_MSGID(0x05): /* CONNECT_COMPLETE: dwSize, hAsyncOp, pvUserContext, hResultCode, reply, replySize, dpnidLocal */
        g_connectHr = (HRESULT)m[3];
        out("CONNECT_COMPLETE hr=%08lx local=%08lx", m[3], m[0] >= 28 ? m[6] : 0);
        SetEvent(g_connectEvent);
        return S_OK;
    case DPN_MSGID(0x03): out("ASYNC_OP_COMPLETE hr=%08lx", m[3]); InterlockedExchange(&g_enumDone, 1); return S_OK;
    case DPN_MSGID(0x14): out("SEND_COMPLETE hr=%08lx time=%lu", m[3], m[4]); return S_OK;
    case DPN_MSGID(0x16): out("TERMINATE_SESSION hr=%08lx", m[1]); InterlockedExchange(&g_terminated, 1); return S_OK;
    case DPN_MSGID(0x15): out("SERVER_INFO"); return S_OK;
    case DPN_MSGID(0x04): out("CLIENT_INFO"); return S_OK;
    case DPN_MSGID(0x02): out("APPLICATION_DESC"); return S_OK;
    default: out("MSG %08lx", id); return S_OK;
    }
}

static IDP8Address *make_addr(const char *url)
{
    IDP8Address *a = NULL;
    HRESULT hr = CoCreateInstance(&CLSID_DirectPlay8Address, NULL, CLSCTX_INPROC_SERVER, &IID_IDirectPlay8Address, (void **)&a);
    if (FAILED(hr)) { out("CoCreateInstance(Address) failed %08lx", hr); exit(2); }
    hr = a->v->BuildFromURLA(a, (CHAR *)url);
    if (FAILED(hr)) { out("BuildFromURLA(%s) failed %08lx", url, hr); exit(2); }
    return a;
}

static int run_server(int port, int seconds)
{
    char url[256];
    IDP8Address *dev;
    DPN_APPLICATION_DESC ad;
    DPN_PLAYER_INFO pi;
    HRESULT hr = CoCreateInstance(&CLSID_DirectPlay8Server, NULL, CLSCTX_INPROC_SERVER, &IID_IDirectPlay8Server, (void **)&g_server);
    if (FAILED(hr)) { out("CoCreateInstance(Server) failed %08lx", hr); return 2; }
    hr = g_server->v->Initialize(g_server, NULL, on_msg, 0);
    if (FAILED(hr)) { out("Initialize failed %08lx", hr); return 2; }
    memset(&pi, 0, sizeof pi); pi.dwSize = sizeof pi; pi.dwInfoFlags = 1; pi.pwszName = L"dptest-server";
    g_server->v->SetServerInfo(g_server, &pi, NULL, NULL, 0x80000000);
    sprintf(url, "x-directplay:/provider=%%7BEBFE7BA0-628D-11D2-AE0F-006097B01411%%7D;port=%d;traversalmode=0", port);
    dev = make_addr(url);
    memset(&ad, 0, sizeof ad);
    /* NODPNSVR (0x40): don't register with the DPNSVR enum-forwarding service (not running on modern Windows) */
    ad.dwSize = sizeof ad; ad.dwFlags = DPNSESSION_CLIENT_SERVER | 0x40; ad.guidApplication = TEF_APP_GUID;
    ad.pwszSessionName = L"dptest";
    hr = g_server->v->Host(g_server, &ad, &dev, 1, NULL, NULL, NULL, 0);
    out("Host port=%d hr=%08lx", port, hr);
    if (FAILED(hr)) return 2;
    Sleep(seconds * 1000);
    g_server->v->Close(g_server, 0);
    out("server closed");
    return 0;
}

static BYTE *parse_hex(const char *s, DWORD *n)
{
    size_t len = strlen(s) / 2, i;
    BYTE *b = (BYTE *)malloc(len + 1);
    for (i = 0; i < len; i++) { unsigned v; sscanf(s + 2 * i, "%2x", &v); b[i] = (BYTE)v; }
    *n = (DWORD)len;
    return b;
}

static int run_client(const char *host, int port, const char *script, const char *name)
{
    char url[256];
    WCHAR wname[64];
    IDP8Client *c;
    IDP8Address *hostAddr, *dev;
    DPN_APPLICATION_DESC ad;
    DPN_PLAYER_INFO pi;
    DPNHANDLE h;
    char *sc, *step, *ctx = NULL;
    int i, closed = 0;
    HRESULT hr = CoCreateInstance(&CLSID_DirectPlay8Client, NULL, CLSCTX_INPROC_SERVER, &IID_IDirectPlay8Client, (void **)&c);
    if (FAILED(hr)) { out("CoCreateInstance(Client) failed %08lx", hr); return 2; }
    hr = c->v->Initialize(c, NULL, on_msg, 0);
    if (FAILED(hr)) { out("Initialize failed %08lx", hr); return 2; }
    sprintf(url, "x-directplay:/provider=%%7BEBFE7BA0-628D-11D2-AE0F-006097B01411%%7D;hostname=%s;port=%d;traversalmode=0", host, port);
    hostAddr = make_addr(url);
    /* traversalmode=0: no UPnP/NAT probing of the router; everything stays on this machine */
    dev = make_addr("x-directplay:/provider=%7BEBFE7BA0-628D-11D2-AE0F-006097B01411%7D;traversalmode=0");
    memset(&ad, 0, sizeof ad); ad.dwSize = sizeof ad; ad.guidApplication = TEF_APP_GUID;
    /* like the game: enumerate, then connect to the first response */
    hr = c->v->EnumHosts(c, &ad, hostAddr, dev, NULL, 0, 5, 1000, 1000, NULL, &h, 0);
    out("EnumHosts hr=%08lx", hr);
    for (i = 0; i < 100 && !g_found; i++) Sleep(50);
    if (!g_found) { out("no host found"); return 3; }
    MultiByteToWideChar(CP_ACP, 0, name, -1, wname, 64);
    memset(&pi, 0, sizeof pi); pi.dwSize = sizeof pi; pi.dwInfoFlags = 1; pi.pwszName = wname;
    hr = c->v->SetClientInfo(c, &pi, NULL, NULL, 0x80000000);
    out("SetClientInfo hr=%08lx", hr);
    g_connectEvent = CreateEventA(NULL, FALSE, FALSE, NULL);
    hr = c->v->Connect(c, &g_foundDesc, g_foundHost, g_foundDevice, NULL, NULL, NULL, 0, NULL, &h, 0);
    out("Connect hr=%08lx", hr);
    if (WaitForSingleObject(g_connectEvent, 15000) != WAIT_OBJECT_0) { out("connect timeout"); return 4; }
    if (FAILED(g_connectHr)) return 5;
    sc = _strdup(script);
    for (step = strtok_s(sc, ",", &ctx); step; step = strtok_s(NULL, ",", &ctx)) {
        DPN_BUFFER_DESC bd; DWORD n = 0; BYTE *b = NULL; DWORD flags = 0, timeout = 0;
        if (!strncmp(step, "sleep:", 6)) { Sleep(atoi(step + 6)); continue; }
        if (!strcmp(step, "close")) { hr = c->v->Close(c, 0); out("Close hr=%08lx", hr); closed = 1; break; }
        if (!strncmp(step, "g:", 2)) { b = parse_hex(step + 2, &n); flags = DPNSEND_GUARANTEED; }
        else if (!strncmp(step, "u:", 2)) { b = parse_hex(step + 2, &n); flags = DPNSEND_NOCOMPLETE | DPNSEND_NOLOOPBACK; timeout = 150; }
        else if (!strncmp(step, "p:", 2)) { b = parse_hex(step + 2, &n); flags = DPNSEND_GUARANTEED | DPNSEND_COMPLETEONPROCESS; }
        else if (!strncmp(step, "big:", 4)) { DWORD k; n = (DWORD)atoi(step + 4); b = (BYTE *)malloc(n); for (k = 0; k < n; k++) b[k] = (BYTE)(k * 7 + 3); flags = DPNSEND_GUARANTEED; }
        else { out("bad step %s", step); continue; }
        bd.dwBufferSize = n; bd.pBufferData = b;
        hr = c->v->Send(c, &bd, 1, timeout, NULL, &h, flags);
        out("Send %s len=%lu flags=%lx hr=%08lx", step[0] == 'b' ? "big" : (step[0] == 'g' ? "g" : (step[0] == 'u' ? "u" : "p")), n, flags, hr);
        /* buffer must stay valid until send completes; leak it, this is a test tool */
    }
    if (!closed) { hr = c->v->Close(c, 0); out("Close hr=%08lx", hr); }
    out("client done terminated=%ld", g_terminated);
    return 0;
}

int main(int argc, char **argv)
{
    int rc;
    InitializeCriticalSection(&g_lock);
    g_t0 = GetTickCount();
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    if (argc >= 3 && !strcmp(argv[1], "server")) rc = run_server(atoi(argv[2]), argc > 3 ? atoi(argv[3]) : 30);
    else if (argc >= 5 && !strcmp(argv[1], "client")) rc = run_client(argv[2], atoi(argv[3]), argv[4], argc > 5 ? argv[5] : "dptest");
    else { fprintf(stderr, "usage: dptest server <port> [seconds] | dptest client <host> <port> <script> [name]\n"); rc = 1; }
    CoUninitialize();
    return rc;
}
