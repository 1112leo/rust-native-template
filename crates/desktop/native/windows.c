#define UNICODE
#define _UNICODE
#include <windows.h>

extern int native_update_start(void);
extern int native_update_poll(void);
extern int native_startup_update(void);
extern int native_update_cancel(void);
extern int native_window_ready(void);

enum { UPDATE_BUTTON = 100, UPDATE_TIMER = 101 };
static HWND label, button;

static void show_result(HWND hwnd, int code) {
    if (code == 10) {
        EnableWindow(button, FALSE);
        SetWindowTextW(label, L"Checking or installing update...");
        if (!SetTimer(hwnd, UPDATE_TIMER, 150, NULL)) {
            native_update_cancel();
            EnableWindow(button, TRUE);
            SetWindowTextW(label, L"Cannot start update timer.");
        }
        return;
    }
    KillTimer(hwnd, UPDATE_TIMER);
    EnableWindow(button, TRUE);
    if (code == 12) { PostMessageW(hwnd, WM_CLOSE, 0, 0); return; }
    const wchar_t *text = code == 0 ? L"No newer release."
        : code == 4 ? L"Update configuration is missing."
        : code == 21 ? L"Update cleanup requires attention."
        : code == 5 ? L"Update timed out." : L"Update failed; review local diagnostics.";
    SetWindowTextW(label, text);
}

static LRESULT CALLBACK native_app_window(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    switch (msg) {
    case WM_CREATE: {
        label = CreateWindowExW(0, L"STATIC", L"Native Template — ready",
            WS_CHILD | WS_VISIBLE | SS_LEFT, 24, 24, 480, 48,
            hwnd, NULL, GetModuleHandleW(NULL), NULL);
        button = CreateWindowExW(0, L"BUTTON", L"Check for updates",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON, 24, 88, 180, 32,
            hwnd, (HMENU)(INT_PTR)UPDATE_BUTTON, GetModuleHandleW(NULL), NULL);
        if (!label || !button) return -1;
        SendMessageW(label, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
        SendMessageW(button, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
        return 0;
    }
    case WM_COMMAND:
        if (LOWORD(w) == UPDATE_BUTTON && HIWORD(w) == BN_CLICKED) {
            show_result(hwnd, native_update_start()); return 0;
        }
        break;
    case WM_TIMER:
        if (w == UPDATE_TIMER) {
            int code = native_update_poll();
            if (code != 10) show_result(hwnd, code);
            return 0;
        }
        break;
    case WM_CLOSE:
        if (native_update_cancel() != 0) {
            SetWindowTextW(label, L"Cannot stop worker; retry closing."); return 0;
        }
        KillTimer(hwnd, UPDATE_TIMER);
        DestroyWindow(hwnd);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, w, l);
}

int native_app_native_run(void) {
    HINSTANCE instance = GetModuleHandleW(NULL);
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = native_app_window;
    cls.hInstance = instance;
    cls.hCursor = LoadCursorW(NULL, IDC_ARROW);
    cls.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    cls.lpszClassName = L"NativeTemplateWindow";
    cls.hIcon = LoadIconW(instance, MAKEINTRESOURCEW(101));
    if (!RegisterClassW(&cls)) return 2;
    HWND window = CreateWindowExW(0, cls.lpszClassName, L"Native Template",
        WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 560, 300,
        NULL, NULL, instance, NULL);
    if (!window) return 2;
    ShowWindow(window, SW_SHOW);
    UpdateWindow(window);
    if (native_window_ready() != 0) { DestroyWindow(window); return 2; }
    int startup = native_startup_update();
    if (startup >= 0) show_result(window, startup);
    MSG msg;
    int status;
    while ((status = GetMessageW(&msg, NULL, 0, 0)) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return status == -1 ? 2 : 0;
}
