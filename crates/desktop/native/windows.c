#define UNICODE
#define _UNICODE
#include "windows_ui.h"

extern int native_update_start(void);
extern int native_update_poll(void);
extern int native_startup_update(void);
extern int native_update_cancel(void);
extern int native_window_ready(void);

enum { UPDATE_BUTTON = 100, UPDATE_TIMER = 101 };
static HWND label, button;
static BOOL layout_active;
#ifdef NATIVE_UI_PREVIEW
static BOOL preview;
#else
#define preview FALSE
#endif
static int scroll_position, scroll_limit, page_height;

static void layout_controls(HWND hwnd) {
    if (!label || !button || layout_active) return;
    layout_active=TRUE;
    RECT r; GetClientRect(hwnd,&r);
    int margin=scale_ui(24), total=scale_ui(170);
    page_height=r.bottom;
    scroll_limit=total>page_height ? total-page_height : 0;
    if(scroll_position>scroll_limit) scroll_position=scroll_limit;
    if(scroll_position<0) scroll_position=0;
    SCROLLINFO si={sizeof(si),SIF_RANGE|SIF_PAGE|SIF_POS,0,total-1,(UINT)page_height,scroll_position,0};
    SetScrollInfo(hwnd,SB_VERT,&si,TRUE);
    GetClientRect(hwnd,&r);
    int width=r.right-2*margin;
    if(width<1) width=1;
    int button_width=scale_ui(180);
    if(button_width>width) button_width=width;
    HDWP batch=BeginDeferWindowPos(2);
    if(batch) batch=DeferWindowPos(batch,label,NULL,margin,margin-scroll_position,width,scale_ui(48),SWP_NOZORDER|SWP_NOACTIVATE);
    if(batch) batch=DeferWindowPos(batch,button,NULL,margin,scale_ui(88)-scroll_position,button_width,scale_ui(36),SWP_NOZORDER|SWP_NOACTIVATE);
    if(!batch || !EndDeferWindowPos(batch)) {
        MoveWindow(label,margin,margin-scroll_position,width,scale_ui(48),TRUE);
        MoveWindow(button,margin,scale_ui(88)-scroll_position,button_width,scale_ui(36),TRUE);
    }
    RedrawWindow(hwnd,NULL,NULL,RDW_INVALIDATE|RDW_ERASE|RDW_ALLCHILDREN);
    layout_active=FALSE;
}
static void scroll_to(HWND hwnd,int pos) {
    if(pos<0) pos=0;
    if(pos>scroll_limit) pos=scroll_limit;
    if(pos!=scroll_position) { scroll_position=pos; layout_controls(hwnd); }
}
static void vertical_scroll(HWND hwnd,WPARAM command) {
    int next=scroll_position;
    switch(LOWORD(command)) {
    case SB_LINEUP: next-=scale_ui(28); break;
    case SB_LINEDOWN: next+=scale_ui(28); break;
    case SB_PAGEUP: next-=page_height; break;
    case SB_PAGEDOWN: next+=page_height; break;
    case SB_TOP: next=0; break;
    case SB_BOTTOM: next=scroll_limit; break;
    case SB_THUMBPOSITION: case SB_THUMBTRACK: {
        SCROLLINFO si={sizeof(si),SIF_TRACKPOS};
        if(GetScrollInfo(hwnd,SB_VERT,&si)) next=si.nTrackPos;
        break;
    }
    default:return;
    }
    scroll_to(hwnd,next);
}
static void show_result(HWND hwnd, int code) {
    if (code == 10) {
        EnableWindow(button, FALSE);
        SetWindowTextW(label, L"Checking or installing update...");
        if (!SetTimer(hwnd, UPDATE_TIMER, 150, NULL)) {
            if(native_update_cancel()==0) {
                EnableWindow(button, TRUE);
                SetWindowTextW(label, L"Cannot start update timer.");
            } else {
                SetWindowTextW(label, L"Cannot stop worker; retry closing.");
            }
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
        label = CreateWindowExW(0,L"STATIC",preview ? L"UI preview — no services are active." : L"Native Template — ready",
            WS_CHILD|WS_VISIBLE|SS_LEFT,0,0,1,1,hwnd,NULL,GetModuleHandleW(NULL),NULL);
        button = CreateWindowExW(0,L"BUTTON",L"Check for updates",
            WS_CHILD|WS_VISIBLE|WS_TABSTOP|BS_OWNERDRAW,0,0,1,1,
            hwnd,(HMENU)(INT_PTR)UPDATE_BUTTON,GetModuleHandleW(NULL),NULL);
        if(!label || !button) return -1;
        update_ui_font(label,button,GetDpiForWindow(hwnd));
        layout_controls(hwnd);
        return 0;
    }
    case WM_DRAWITEM:
        if(w==UPDATE_BUTTON && l && draw_button((const DRAWITEMSTRUCT*)l,TRUE)) return TRUE;
        break;
    case WM_ERASEBKGND: {
        RECT r; GetClientRect(hwnd,&r); FillRect((HDC)w,&r,page_brush()); return 1;
    }
    case WM_CTLCOLORSTATIC:
        SetTextColor((HDC)w,high_contrast()?GetSysColor(COLOR_WINDOWTEXT):text_color());
        SetBkColor((HDC)w,high_contrast()?GetSysColor(COLOR_WINDOW):page_color());
        return (LRESULT)page_brush();
    case WM_SETTINGCHANGE: case WM_SYSCOLORCHANGE: case WM_THEMECHANGED:
        update_palette(hwnd); return 0;
    case WM_SIZE:
        if(w!=SIZE_MINIMIZED) layout_controls(hwnd);
        return 0;
    case WM_GETMINMAXINFO: {
        MINMAXINFO *info=(MINMAXINFO*)l;
        if(info) { info->ptMinTrackSize.x=scale_ui(320); info->ptMinTrackSize.y=scale_ui(150); }
        return 0;
    }
    case WM_DPICHANGED: {
        UINT old=ui_dpi, dpi=HIWORD(w);
        update_ui_font(label,button,dpi);
        scroll_position=MulDiv(scroll_position,(int)ui_dpi,(int)old);
        RECT *suggested=(RECT*)l;
        if(suggested) SetWindowPos(hwnd,NULL,suggested->left,suggested->top,
            suggested->right-suggested->left,suggested->bottom-suggested->top,SWP_NOZORDER|SWP_NOACTIVATE);
        layout_controls(hwnd); return 0;
    }
    case WM_VSCROLL: vertical_scroll(hwnd,w); return 0;
    case WM_MOUSEWHEEL:
        scroll_to(hwnd,scroll_position-MulDiv(GET_WHEEL_DELTA_WPARAM(w),scale_ui(56),WHEEL_DELTA));
        return 0;
    case WM_COMMAND:
        if (LOWORD(w) == UPDATE_BUTTON && HIWORD(w) == BN_CLICKED) {
            if(preview) SetWindowTextW(label,L"Preview only — no update started.");
            else show_result(hwnd,native_update_start());
            return 0;
        }
        break;
    case WM_TIMER:
        if(w==UPDATE_TIMER && !preview) {
            int code=native_update_poll();
            if(code!=10) show_result(hwnd,code);
            return 0;
        }
        break;
    case WM_CLOSE:
        if(!preview && native_update_cancel()!=0) {
            SetWindowTextW(label,L"Cannot stop worker; retry closing."); return 0;
        }
        KillTimer(hwnd,UPDATE_TIMER);
        DestroyWindow(hwnd);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0); return 0;
    }
    return DefWindowProcW(hwnd,msg,w,l);
}
static int run_native(BOOL is_preview,int theme) {
#ifdef NATIVE_UI_PREVIEW
    preview=is_preview; ui_theme_override=theme;
#else
    (void)is_preview; (void)theme;
    ui_theme_override=-1;
#endif
    label=button=NULL; scroll_position=0;
    ui_dpi=GetDpiForSystem(); if(!ui_dpi) ui_dpi=96;
    update_palette(NULL);
    HINSTANCE instance=GetModuleHandleW(NULL);
    WNDCLASSW cls={0};
    cls.lpfnWndProc=native_app_window; cls.hInstance=instance;
    cls.hCursor=LoadCursorW(NULL,IDC_ARROW);
    cls.hbrBackground=NULL;
    cls.lpszClassName=L"NativeTemplateWindow";
    cls.hIcon=LoadIconW(instance,MAKEINTRESOURCEW(101));
    if(!RegisterClassW(&cls)) { release_ui(); return 2; }
    HWND window=CreateWindowExW(0,cls.lpszClassName,preview?L"Native Template — UI Preview":L"Native Template",
        WS_OVERLAPPEDWINDOW|WS_VSCROLL|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,scale_ui(560),scale_ui(300),
        NULL,NULL,instance,NULL);
    if(!window) { release_ui(); return 2; }
    update_palette(window);
    ShowWindow(window,SW_SHOW); UpdateWindow(window);
    if(!preview) {
        if(native_window_ready()!=0) { DestroyWindow(window); release_ui(); return 2; }
        int startup=native_startup_update();
        if(startup>=0) show_result(window,startup);
    }
    MSG msg; int status;
    while((status=GetMessageW(&msg,NULL,0,0))>0) {
        if(!IsDialogMessageW(window,&msg)) { TranslateMessage(&msg); DispatchMessageW(&msg); }
    }
    if(IsWindow(window)) DestroyWindow(window);
    release_ui();
    return status==-1?2:0;
}
int native_app_native_run(void) { return run_native(FALSE,-1); }
#ifdef NATIVE_UI_PREVIEW
int native_app_native_preview(int theme) { return run_native(TRUE,theme); }
#endif
