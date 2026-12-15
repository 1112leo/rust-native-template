#ifndef NATIVE_WINDOWS_UI_H
#define NATIVE_WINDOWS_UI_H
/* Palette and owner-drawn button adapted from the native v1.4.3 UI.
 * Included by the single window translation unit; all GDI objects are owned here. */
#include <windows.h>
#include <dwmapi.h>
static UINT ui_dpi=96;
static HFONT ui_font=NULL;
static HBRUSH ui_page_brush=NULL;
static BOOL ui_dark=FALSE;
static BOOL ui_high_contrast=FALSE;
static int ui_theme_override=-1;
static int scale_ui(int value) { return MulDiv(value,(int)ui_dpi,96); }
static BOOL high_contrast(void) { return ui_high_contrast; }
static void refresh_high_contrast(void) {
    HIGHCONTRASTW hc = {sizeof(hc)};
    ui_high_contrast=SystemParametersInfoW(SPI_GETHIGHCONTRAST,sizeof(hc),&hc,0)
        && (hc.dwFlags & HCF_HIGHCONTRASTON);
}
static COLORREF page_color(void) { return ui_dark ? RGB(0,0,0) : RGB(255,255,255); }
static COLORREF text_color(void) { return ui_dark ? RGB(238,238,238) : RGB(34,34,34); }
static HBRUSH page_brush(void) { return high_contrast() || !ui_page_brush ? GetSysColorBrush(COLOR_WINDOW) : ui_page_brush; }
static void release_palette(void) {
    if (ui_page_brush) DeleteObject(ui_page_brush);
    ui_page_brush=NULL;
}
static void update_palette(HWND hwnd) {
    refresh_high_contrast();
    DWORD light=1, size=sizeof(light);
    if (ui_theme_override >= 0) ui_dark=ui_theme_override != 0;
    else {
        LSTATUS result=RegGetValueW(HKEY_CURRENT_USER,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
            L"AppsUseLightTheme",RRF_RT_REG_DWORD,NULL,&light,&size);
        ui_dark=result==ERROR_SUCCESS && light==0;
    }
    release_palette();
    ui_page_brush=CreateSolidBrush(page_color());
    if (hwnd) {
        BOOL dark=ui_dark && !high_contrast();
        DwmSetWindowAttribute(hwnd,20,&dark,sizeof(dark));
        RedrawWindow(hwnd,NULL,NULL,RDW_INVALIDATE|RDW_ERASE|RDW_ALLCHILDREN|RDW_FRAME);
    }
}

static BOOL draw_button(const DRAWITEMSTRUCT *item, BOOL selected) {
    if (item->CtlType != ODT_BUTTON) return FALSE;
    BOOL disabled = (item->itemState & ODS_DISABLED) != 0;
    BOOL contrast = high_contrast();
    COLORREF fill = contrast ? GetSysColor(selected && !disabled ? COLOR_HIGHLIGHT : COLOR_WINDOW)
        : disabled ? (ui_dark ? RGB(48,48,48) : RGB(247,247,247))
        : selected ? (ui_dark ? RGB(230,230,230) : RGB(43,43,43))
        : (ui_dark ? RGB(44,44,44) : RGB(255,255,255));
    if (!contrast && !disabled && (item->itemState & ODS_SELECTED))
        fill=selected ? (ui_dark ? RGB(200,200,200) : RGB(67,67,67))
                      : (ui_dark ? RGB(66,66,66) : RGB(231,231,231));
    COLORREF ink = disabled ? (contrast ? GetSysColor(COLOR_GRAYTEXT) : ui_dark ? RGB(150,150,150) : RGB(142,142,142)) :
        contrast ? GetSysColor(selected ? COLOR_HIGHLIGHTTEXT : COLOR_WINDOWTEXT) :
        selected ? (ui_dark ? RGB(20,20,20) : RGB(255,255,255)) : text_color();
    COLORREF outline = contrast ? GetSysColor(COLOR_WINDOWTEXT) :
        ui_dark ? RGB(76,76,76) : RGB(212,212,212);
    RECT box=item->rcItem;
    int saved=SaveDC(item->hDC);
    if (!saved) return FALSE;
    HBRUSH bg=CreateSolidBrush(fill);
    HPEN border=CreatePen(PS_SOLID,1,outline);
    if (!bg || !border) {
        if(bg) DeleteObject(bg);
        if(border) DeleteObject(border);
        RestoreDC(item->hDC,saved);
        return FALSE;
    }
    SelectObject(item->hDC,bg);
    SelectObject(item->hDC,border);
    FillRect(item->hDC,&box,page_brush());
    RoundRect(item->hDC,box.left,box.top,box.right,box.bottom,scale_ui(14),scale_ui(14));
    wchar_t caption[128]={0};
    GetWindowTextW(item->hwndItem,caption,ARRAYSIZE(caption));
    SelectObject(item->hDC,ui_font ? ui_font : GetStockObject(DEFAULT_GUI_FONT));
    SetBkMode(item->hDC,TRANSPARENT);
    SetTextColor(item->hDC,ink);
    DrawTextW(item->hDC,caption,-1,&box,DT_CENTER|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS|DT_NOPREFIX);
    if ((item->itemState & ODS_FOCUS) && !(item->itemState & ODS_NOFOCUSRECT)
        && !(SendMessageW(item->hwndItem,WM_QUERYUISTATE,0,0)&UISF_HIDEFOCUS)) {
        InflateRect(&box,-scale_ui(3),-scale_ui(3));
        DrawFocusRect(item->hDC,&box);
    }
    RestoreDC(item->hDC,saved);
    DeleteObject(border);
    DeleteObject(bg);
    return TRUE;
}

static void update_ui_font(HWND text, HWND button, UINT dpi) {
    ui_dpi=dpi ? dpi : 96;
    HFONT next=CreateFontW(-MulDiv(10,(int)ui_dpi,72),0,0,0,FW_NORMAL,
        FALSE,FALSE,FALSE,DEFAULT_CHARSET,OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,DEFAULT_PITCH|FF_DONTCARE,L"Segoe UI");
    if (!next) return;
    HFONT old=ui_font;
    ui_font=next;
    SendMessageW(text,WM_SETFONT,(WPARAM)next,TRUE);
    SendMessageW(button,WM_SETFONT,(WPARAM)next,TRUE);
    if(old) DeleteObject(old);
}
static void release_ui(void) {
    release_palette();
    if(ui_font) DeleteObject(ui_font);
    ui_font=NULL;
}
#endif
