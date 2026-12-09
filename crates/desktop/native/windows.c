#define UNICODE
#define _UNICODE
#include <windows.h>

static LRESULT CALLBACK native_app_window(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    switch (msg) {
    case WM_CREATE: {
        HWND text = CreateWindowExW(0, L"STATIC",
            L"Native Template - Native development build\r\n\r\n"
            L"Existing application functions are not connected yet.",
            WS_CHILD | WS_VISIBLE | SS_LEFT, 24, 24, 480, 100,
            hwnd, NULL, GetModuleHandleW(NULL), NULL);
        if (!text) return -1;
        SendMessageW(text, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
        return 0;
    }
    case WM_CLOSE:
        DestroyWindow(hwnd);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    default:
        return DefWindowProcW(hwnd, msg, w, l);
    }
}

int native_app_native_run(void) {
    HINSTANCE instance = GetModuleHandleW(NULL);
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = native_app_window;
    cls.hInstance = instance;
    cls.hCursor = LoadCursorW(NULL, IDC_ARROW);
    cls.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    cls.lpszClassName = L"NativeTemplateWindow";
    if (!RegisterClassW(&cls)) return 2;
    HWND window = CreateWindowExW(0, cls.lpszClassName, L"Native Template",
        WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 560, 360,
        NULL, NULL, instance, NULL);
    if (!window) return 2;
    ShowWindow(window, SW_SHOW);
    UpdateWindow(window);
    MSG msg;
    int status;
    while ((status = GetMessageW(&msg, NULL, 0, 0)) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return status == -1 ? 2 : 0;
}
