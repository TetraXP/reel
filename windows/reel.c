#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <winhttp.h>
#include <stdio.h>
#include <wchar.h>

enum { OPEN = 1, SYNC, STARTUP, STOP, QUIT };
enum { TRAY = WM_APP + 1, SHOW, READY, FINISHED, SYNCED };
static const wchar_t window_class[] = L"Reel.SiteTimeline.Tray";
static const wchar_t startup_key[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
static NOTIFYICONDATAW icon;
static UINT taskbar_created;
static HANDLE timeline, sync_job, closing;
static wchar_t url[128];
static BOOL stopping, smoke, quitting, ready;
static int smoke_status = 1;

static void notify(const wchar_t *message) {
    if (smoke) return;
    icon.uFlags = NIF_INFO;
    wcscpy_s(icon.szInfoTitle, ARRAYSIZE(icon.szInfoTitle), L"Reel");
    wcscpy_s(icon.szInfo, ARRAYSIZE(icon.szInfo), message);
    icon.dwInfoFlags = NIIF_INFO;
    Shell_NotifyIconW(NIM_MODIFY, &icon);
}

static BOOL add_icon(void) {
    icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    if (!Shell_NotifyIconW(NIM_ADD, &icon)) return FALSE;
    icon.uVersion = NOTIFYICON_VERSION_4;
    return Shell_NotifyIconW(NIM_SETVERSION, &icon);
}

static BOOL enabled(void) {
    wchar_t command[512];
    DWORD bytes = sizeof(command);
    return RegGetValueW(HKEY_CURRENT_USER, startup_key, L"ReelTray", RRF_RT_REG_SZ,
                        NULL, command, &bytes) == ERROR_SUCCESS;
}

static void toggle_startup(void) {
    LSTATUS result;
    if (enabled()) {
        result = RegDeleteKeyValueW(HKEY_CURRENT_USER, startup_key, L"ReelTray");
    } else {
        wchar_t path[MAX_PATH], command[MAX_PATH];
        DWORD length = GetModuleFileNameW(NULL, path, ARRAYSIZE(path));
        if (!length || length + 18 >= ARRAYSIZE(command)) {
            notify(L"Move Reel.exe to a shorter path to use it at sign-in.");
            return;
        }
        swprintf(command, ARRAYSIZE(command), L"\"%ls\" --background", path);
        result = RegSetKeyValueW(HKEY_CURRENT_USER, startup_key, L"ReelTray", REG_SZ,
                                 command, (DWORD)((wcslen(command) + 1) * sizeof(wchar_t)));
    }
    if (result != ERROR_SUCCESS) notify(L"Windows could not change the sign-in setting.");
}

// Accept only Reel's exact loopback origin and 24-byte session key.
static BOOL parse_link(const char *line, wchar_t *output) {
    const char *prefix = "Reel   http://127.0.0.1:";
    if (strncmp(line, prefix, strlen(prefix))) return FALSE;
    const char *p = line + strlen(prefix);
    size_t digits = strspn(p, "0123456789");
    if (!digits || digits > 5 || *p == '0' || strtoul(p, NULL, 10) > 65535) return FALSE;
    p += digits;
    if (strncmp(p, "/#", 2) || strspn(p + 2, "0123456789abcdef") != 48) return FALSE;
    if (strcmp(p + 50, "\n") && strcmp(p + 50, "\r\n")) return FALSE;
    return MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, line + 7,
                                (int)(p + 50 - line - 7), output, 127) > 0;
}

// WSL can print the URL before Windows has forwarded the listener. Probe the
// protected endpoint without sending the session key.
static BOOL reachable(void) {
    const wchar_t *colon = wcsrchr(url, L':');
    if (!colon) return FALSE;
    INTERNET_PORT port = (INTERNET_PORT)wcstoul(colon + 1, NULL, 10);
    HINTERNET client = WinHttpOpen(L"Reel", WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL, 0);
    if (!client) return FALSE;
    WinHttpSetTimeouts(client, 500, 500, 500, 500);
    HINTERNET server = WinHttpConnect(client, L"127.0.0.1", port, 0);
    BOOL ok = FALSE;
    ULONGLONG deadline = GetTickCount64() + 10000;
    while (server && GetTickCount64() < deadline && WaitForSingleObject(closing, 100) == WAIT_TIMEOUT) {
        HINTERNET request = WinHttpOpenRequest(server, L"GET", L"/api/state", NULL, NULL, NULL, 0);
        if (!request) break;
        DWORD policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER, status = 0, n = sizeof(status);
        ok = WinHttpSetOption(request, WINHTTP_OPTION_REDIRECT_POLICY, &policy, sizeof(policy)) &&
             WinHttpSendRequest(request, NULL, 0, NULL, 0, 0, 0) && WinHttpReceiveResponse(request, NULL) &&
             WinHttpQueryHeaders(request, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                                 NULL, &status, &n, NULL) && status == 401;
        WinHttpCloseHandle(request);
        if (ok) break;
    }
    if (server) WinHttpCloseHandle(server);
    WinHttpCloseHandle(client);
    return ok;
}

static BOOL read_link(HANDLE reader, wchar_t *output) {
    char line[256];
    DWORD n = 0;
    ULONGLONG deadline = GetTickCount64() + 90000;
    while (GetTickCount64() < deadline && WaitForSingleObject(closing, 0) != WAIT_OBJECT_0) {
        DWORD available, bytes;
        if (!PeekNamedPipe(reader, NULL, 0, NULL, &available, NULL)) return FALSE;
        if (!available) { Sleep(40); continue; }
        if (!ReadFile(reader, line + n, 1, &bytes, NULL) || !bytes) return FALSE;
        if (line[n++] == '\n') {
            line[n] = 0;
            if (parse_link(line, output)) return TRUE;
            n = 0;
        }
        if (n >= sizeof(line) - 1) return FALSE;
    }
    return FALSE;
}

static void close_handle(HANDLE h) {
    if (h && h != INVALID_HANDLE_VALUE) CloseHandle(h);
}

// The pipe carries the bundled engine and then acts as a lifetime signal.
// Closing it stops only this process's server. A manual Reel stays untouched.
static DWORD WINAPI run_engine(void *argument) {
    const BOOL sync = argument != NULL;
    HANDLE input = NULL, writer = NULL, output = NULL, reader = NULL, errors = NULL;
    PROCESS_INFORMATION pi = {0};
    STARTUPINFOEXW start = {0};
    SECURITY_ATTRIBUTES sa = {sizeof(sa), NULL, TRUE};
    DWORD result = 1, bytes;
    SIZE_T size = 0;
    BOOL initialized = FALSE;
    wchar_t directory[MAX_PATH], wsl[MAX_PATH], command[2048];
    HRSRC resource = FindResourceW(NULL, MAKEINTRESOURCEW(101), RT_RCDATA);
    if (!resource) goto done;
    DWORD length = SizeofResource(NULL, resource);
    void *data = LockResource(LoadResource(NULL, resource));
    if (!length || !data || !GetSystemDirectoryW(directory, MAX_PATH)) goto done;
    swprintf(wsl, MAX_PATH, L"%ls\\wsl.exe", directory);
    const wchar_t *target = smoke ?
        L"REEL_HOME=$bin.data; export REEL_HOME; trap 'rm -rf $bin.data; rm -f $bin' EXIT; " : L"";
    const wchar_t *mode = sync ? L"$bin sync" :
        L"exec 3<&0; $bin serve --port 0 </dev/null & pid=$!; "
        L"(read -r _ <&3 || :; kill $pid 2>/dev/null || :) & guard=$!; "
        L"status=0; wait $pid || status=$?; kill $guard 2>/dev/null || :; exit $status";
    swprintf(command, ARRAYSIZE(command),
        L"wsl.exe --distribution Ubuntu-24.04 --cd ~ --exec /bin/sh -c \""
        L"set -eu; umask 077; PATH=$HOME/.local/bin:$HOME/.local/share/node/current/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin; export PATH; "
        L"mkdir -p .cache/reel; bin=$(mktemp .cache/reel/tray.XXXXXXXX); "
        L"trap 'rm -f $bin' EXIT; head -c %lu | gzip -dc > $bin; chmod 700 $bin; %ls%ls\"", length, target, mode);

    if (!CreatePipe(&input, &writer, &sa, 0) || !CreatePipe(&reader, &output, &sa, 0)) goto done;
    errors = CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                         &sa, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (errors == INVALID_HANDLE_VALUE) goto done;
    // A concurrent sync must not inherit the server pipe, or vice versa.
    HANDLE inherited[] = {input, output, errors};
    InitializeProcThreadAttributeList(NULL, 1, 0, &size);
    start.lpAttributeList = HeapAlloc(GetProcessHeap(), 0, size);
    if (!start.lpAttributeList || !InitializeProcThreadAttributeList(start.lpAttributeList, 1, 0, &size)) goto done;
    initialized = TRUE;
    if (!UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                   inherited, sizeof(inherited), NULL, NULL)) goto done;
    start.StartupInfo.cb = sizeof(start);
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = input;
    start.StartupInfo.hStdOutput = output;
    start.StartupInfo.hStdError = errors;
    if (!CreateProcessW(wsl, command, NULL, NULL, TRUE, CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                        NULL, directory, &start.StartupInfo, &pi)) goto done;
    close_handle(input); input = NULL;
    close_handle(output); output = NULL;
    if (!WriteFile(writer, data, length, &bytes, NULL) || bytes != length) goto done;
    if (!sync) {
        if (!read_link(reader, url)) { result = 11; goto done; }
        if (!reachable()) { result = 12; goto done; }
        PostMessageW(icon.hWnd, READY, 0, 0);
        HANDLE wait[] = {closing, pi.hProcess};
        WaitForMultipleObjects(2, wait, FALSE, INFINITE);
    }
    close_handle(writer); writer = NULL;
    if (sync) {
        char buffer[1024];
        while (ReadFile(reader, buffer, sizeof(buffer), &bytes, NULL) && bytes) {}
    }
    if (WaitForSingleObject(pi.hProcess, 5000) == WAIT_OBJECT_0) GetExitCodeProcess(pi.hProcess, &result);
done:
    close_handle(input); close_handle(writer); close_handle(output); close_handle(reader); close_handle(errors);
    close_handle(pi.hThread); close_handle(pi.hProcess);
    if (initialized) DeleteProcThreadAttributeList(start.lpAttributeList);
    if (start.lpAttributeList) HeapFree(GetProcessHeap(), 0, start.lpAttributeList);
    PostMessageW(icon.hWnd, sync ? SYNCED : FINISHED, result, 0);
    return result;
}

static void show_timeline(void) {
    if (stopping || quitting) return;
    if (!timeline) {
        ResetEvent(closing);
        SecureZeroMemory(url, sizeof(url));
        timeline = CreateThread(NULL, 0, run_engine, NULL, 0, NULL);
        if (!timeline) notify(L"Could not start the Reel timeline.");
    } else if (ready) {
        if ((INT_PTR)ShellExecuteW(NULL, L"open", url, NULL, NULL, SW_SHOWNORMAL) <= 32)
            notify(L"Set a default Windows browser to open Reel.");
    }
}

static void context_menu(HWND hwnd) {
    HMENU menu = CreatePopupMenu();
    POINT point;
    GetCursorPos(&point);
    AppendMenuW(menu, stopping ? MF_GRAYED : MF_ENABLED, OPEN, L"Open timeline");
    AppendMenuW(menu, sync_job ? MF_GRAYED : MF_ENABLED, SYNC, sync_job ? L"Checking releases..." : L"Sync now");
    if (timeline) AppendMenuW(menu, stopping ? MF_GRAYED : MF_ENABLED, STOP, L"Stop timeline");
    AppendMenuW(menu, MF_SEPARATOR, 0, NULL);
    AppendMenuW(menu, enabled() ? MF_CHECKED : MF_UNCHECKED, STARTUP, L"Start at sign-in");
    AppendMenuW(menu, MF_STRING, QUIT, L"Quit Reel");
    SetMenuDefaultItem(menu, OPEN, FALSE);
    SetForegroundWindow(hwnd);
    int command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                                 point.x, point.y, 0, hwnd, NULL);
    DestroyMenu(menu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    switch (command) {
        case OPEN: show_timeline(); break;
        case SYNC:
            if (!sync_job) sync_job = CreateThread(NULL, 0, run_engine, (void *)1, 0, NULL);
            if (!sync_job) notify(L"Could not start the release check.");
            break;
        case STARTUP: toggle_startup(); break;
        case STOP: stopping = TRUE; SetEvent(closing); break;
        case QUIT: PostMessageW(hwnd, WM_CLOSE, 0, 0); break;
    }
}

static LRESULT CALLBACK window_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == taskbar_created && !smoke) { add_icon(); return 0; }
    switch (msg) {
        case SHOW: show_timeline(); return 0;
        case TRAY:
            switch (LOWORD(lp)) {
                case NIN_SELECT: case NIN_KEYSELECT: show_timeline(); break;
                case WM_CONTEXTMENU: context_menu(hwnd); break;
            }
            return 0;
        case READY:
            ready = TRUE;
            if (smoke) { smoke_status = 0; PostMessageW(hwnd, WM_CLOSE, 0, 0); }
            else show_timeline();
            return 0;
        case FINISHED:
            if (smoke && smoke_status != 0) smoke_status = (int)wp;
            ready = FALSE;
            close_handle(timeline); timeline = NULL;
            SecureZeroMemory(url, sizeof(url));
            if (quitting || smoke) DestroyWindow(hwnd);
            else if (!stopping)
                notify(L"Could not keep Reel open. Check that WSL 2 and Ubuntu-24.04 are installed and ready.");
            stopping = FALSE;
            return 0;
        case SYNCED:
            close_handle(sync_job); sync_job = NULL;
            notify(wp ? L"Sync failed. Check your Reel production setup and Wrangler login in Ubuntu." :
                        L"Production checks passed. Open the timeline to review your releases.");
            return 0;
        case WM_CLOSE:
            quitting = TRUE;
            if (timeline) { SetEvent(closing); SetTimer(hwnd, 1, 7000, NULL); }
            else DestroyWindow(hwnd);
            return 0;
        case WM_TIMER: DestroyWindow(hwnd); return 0;
        case WM_DESTROY:
            if (!smoke) Shell_NotifyIconW(NIM_DELETE, &icon);
            PostQuitMessage(smoke ? smoke_status : 0); return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previous, LPWSTR args, int mode) {
    (void)previous; (void)mode; (void)args;
    int argc;
    wchar_t **argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv) return 2;
    smoke = argc == 2 && !wcscmp(argv[1], L"--smoke");
    BOOL background = argc == 2 && !wcscmp(argv[1], L"--background");
    LocalFree(argv);
    if (argc != 1 && !smoke && !background) return 2;
    HANDLE mutex = CreateMutexW(NULL, FALSE, smoke ? L"Local\\Reel.Tray.Test" : L"Local\\Reel.Tray");
    if (!mutex) return 1;
    if (GetLastError() == ERROR_ALREADY_EXISTS) {
        HWND existing = FindWindowW(window_class, NULL);
        if (existing && !background && !smoke) PostMessageW(existing, SHOW, 0, 0);
        return smoke ? 1 : 0;
    }
    taskbar_created = RegisterWindowMessageW(L"TaskbarCreated");
    closing = CreateEventW(NULL, TRUE, FALSE, NULL);
    WNDCLASSW cls = {0};
    cls.hInstance = instance;
    cls.lpfnWndProc = window_proc;
    cls.lpszClassName = smoke ? L"Reel.SiteTimeline.Test" : window_class;
    if (!closing || !RegisterClassW(&cls)) return 1;
    icon.cbSize = sizeof(icon);
    icon.hWnd = CreateWindowExW(0, cls.lpszClassName, L"Reel", 0, 0, 0, 0, 0, NULL, NULL, instance, NULL);
    icon.uID = 1;
    icon.uCallbackMessage = TRAY;
    icon.hIcon = LoadIconW(instance, MAKEINTRESOURCEW(1));
    wcscpy_s(icon.szTip, ARRAYSIZE(icon.szTip), L"Reel");
    if (!icon.hWnd || !icon.hIcon || (!smoke && !add_icon())) return 1;
    if (!background) show_timeline();
    if (smoke) SetTimer(icon.hWnd, 2, 100000, NULL);
    MSG message;
    while (GetMessageW(&message, NULL, 0, 0) > 0) DispatchMessageW(&message);
    close_handle(closing);
    close_handle(mutex);
    return (int)message.wParam;
}
