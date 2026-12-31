// Win32 input driver for windows-smoke.ps1. Run only on a disposable desktop.
// A separate executable lets the same checks run under Wine without .NET.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wincodec.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

static HANDLE job;
static std::wstring exe;
static bool blackScreen;
static constexpr COLORREF maskColor = RGB(26, 123, 206);

static void check(bool ok, const char *step) {
    if (!ok) {
        std::fprintf(stderr, "FAIL %s (last Win32 error %lu)\n", step, GetLastError());
        throw step;
    }
}

// Keep the test pattern responsive during waits for the real windows.
static void pump(DWORD ms) {
    ULONGLONG end = GetTickCount64() + ms;
    do {
        MSG msg;
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Sleep(10);
    } while (GetTickCount64() < end);
}

static HANDLE start(const wchar_t *args, HANDLE output = nullptr) {
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    if (output) {
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdOutput = si.hStdError = output;
    }
    PROCESS_INFORMATION child{};
    auto cmd = L"\"" + exe + L"\" " + args;
    check(CreateProcessW(exe.c_str(), cmd.data(), nullptr, nullptr, output != nullptr,
                         CREATE_SUSPENDED | CREATE_NO_WINDOW, nullptr, nullptr, &si, &child),
          "launch Crisp");
    if (!AssignProcessToJobObject(job, child.hProcess)) {
        TerminateProcess(child.hProcess, 1);
        CloseHandle(child.hThread);
        CloseHandle(child.hProcess);
        check(false, "isolate Crisp processes");
    }
    check(ResumeThread(child.hThread) != DWORD(-1), "resume Crisp");
    CloseHandle(child.hThread);
    return child.hProcess;
}

// Only the short CLI replies are redirected. The agent and UI inherit no handles.
static bool command(const wchar_t *args, DWORD timeout = 8000, std::string *reply = nullptr) {
    HANDLE reader = nullptr, writer = nullptr;
    if (reply) {
        SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, TRUE};
        check(CreatePipe(&reader, &writer, &sa, 65536) &&
              SetHandleInformation(reader, HANDLE_FLAG_INHERIT, 0), "CLI output pipe");
    }
    HANDLE child = start(args, writer);
    if (writer) CloseHandle(writer);
    DWORD code = 1;
    bool ok = WaitForSingleObject(child, timeout) == WAIT_OBJECT_0 &&
              GetExitCodeProcess(child, &code) && code == 0;
    if (reader) {
        reply->clear();
        char buf[4096];
        DWORD bytes;
        while (ok && ReadFile(reader, buf, sizeof(buf), &bytes, nullptr) && bytes)
            reply->append(buf, bytes);
        CloseHandle(reader);
    }
    CloseHandle(child);
    return ok;
}

template <typename Predicate>
static void until(const char *step, Predicate done, DWORD timeout = 5000) {
    const auto end = GetTickCount64() + timeout;
    do {
        pump(60);
        if (done()) return;
    } while (GetTickCount64() < end);
    check(false, step);
}

static std::string query(const wchar_t *args) {
    std::string result;
    check(command(args, 8000, &result) && !result.empty(), "read CLI response");
    return result;
}

static void expect(const wchar_t *args, const std::string &text) {
    until(text.c_str(), [&] { return query(args).find(text) != std::string::npos; });
    std::printf("PASS %ls contains %s\n", args, text.c_str());
}

static HWND window(const wchar_t *title) {
    HWND hwnd = nullptr;
    while ((hwnd = FindWindowExW(nullptr, hwnd, nullptr, title))) {
        if (!IsWindowVisible(hwnd)) continue;
        DWORD pid = 0;
        GetWindowThreadProcessId(hwnd, &pid);
        HANDLE process = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, pid);
        if (!process) continue;
        BOOL owned = FALSE;
        IsProcessInJob(process, job, &owned);
        CloseHandle(process);
        if (owned) return hwnd;
    }
    return nullptr;
}

static HWND waitWindow(const wchar_t *title, bool visible = true) {
    auto end = GetTickCount64() + 10000;
    do {
        pump(40);
        HWND hwnd = window(title);
        if ((hwnd != nullptr) == visible) return hwnd;
    } while (GetTickCount64() < end);
    std::fprintf(stderr, "Timeout waiting for '%ls' to %s\n", title, visible ? "open" : "close");
    check(false, "window transition");
    return nullptr;
}

static void key(WORD vk, DWORD flags = 0, WORD scan = 0) {
    INPUT input{};
    input.type = INPUT_KEYBOARD;
    input.ki.wVk = vk;
    input.ki.wScan = scan;
    input.ki.dwFlags = flags;
    check(SendInput(1, &input, sizeof(input)) == 1, "send key");
}

static void chord(WORD vk, bool ctrl = false, bool alt = false, bool shift = false) {
    if (ctrl) key(VK_CONTROL);
    if (alt) key(VK_MENU);
    if (shift) key(VK_SHIFT);
    key(vk);
    key(vk, KEYEVENTF_KEYUP);
    if (shift) key(VK_SHIFT, KEYEVENTF_KEYUP);
    if (alt) key(VK_MENU, KEYEVENTF_KEYUP);
    if (ctrl) key(VK_CONTROL, KEYEVENTF_KEYUP);
    pump(180);
}

static void mouseButton(DWORD flags) {
    INPUT input{};
    input.type = INPUT_MOUSE;
    input.mi.dwFlags = flags;
    check(SendInput(1, &input, sizeof(input)) == 1, "send mouse input");
    pump(75);
}

static void moveTo(int x, int y) {
    // Aim at pixel centers so the last move and button-up have the same coordinates.
    int w = GetSystemMetrics(SM_CXSCREEN), h = GetSystemMetrics(SM_CYSCREEN);
    INPUT input{};
    input.type = INPUT_MOUSE;
    input.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE_NOCOALESCE;
    input.mi.dx = (x * 65536 + 32768) / w;
    input.mi.dy = (y * 65536 + 32768) / h;
    check(SendInput(1, &input, sizeof(input)) == 1, "move cursor");
    pump(45);
}

static void mouse(HWND target, int x, int y, DWORD flags) {
    POINT actual{};
    HWND hit = nullptr;
    // A pending resize can update the window bounds before its hit region
    // and warp the cursor after a move. Verify both before sending a click.
    auto end = GetTickCount64() + 5000;
    do {
        moveTo(x, y);
        check(GetCursorPos(&actual), "read cursor position");
        hit = GetAncestor(WindowFromPoint(actual), GA_ROOT);
        if (actual.x == x && actual.y == y && hit == target) {
            if (flags) mouseButton(flags);
            return;
        }
        pump(120);
    } while (GetTickCount64() < end);
    std::fprintf(stderr, "Expected %p at (%d,%d), observed %p at (%ld,%ld)\n",
                 static_cast<void *>(target), x, y, static_cast<void *>(hit), actual.x, actual.y);
    check(false, "test window under cursor");
}

// All application controls are addressed in client coordinates at 100% DPI.
static RECT client(HWND hwnd) {
    RECT r{};
    POINT p{};
    check(GetClientRect(hwnd, &r) && ClientToScreen(hwnd, &p), "get client area");
    OffsetRect(&r, p.x, p.y);
    return r;
}

static void click(HWND hwnd, int x, int y) {
    auto r = client(hwnd);
    mouse(hwnd, r.left + x, r.top + y, MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
    pump(170);
}

static void caption(HWND hwnd, int inset) {
    auto r = client(hwnd);
    click(hwnd, r.right - r.left - inset, 26);
}

static void drag(HWND hwnd, int x, int y, int dx, int dy) {
    mouse(hwnd, x, y, MOUSEEVENTF_LEFTDOWN);
    for (int i = 1; i <= 8; ++i) {
        // During interactive sizing the pointer can leave the old client bounds.
        moveTo(x + i * dx / 8, y + i * dy / 8);
    }
    mouseButton(MOUSEEVENTF_LEFTUP);
    pump(240);
}

// The system owns shadows and corner clipping. These styles preserve sizing
// and Snap even on a VM where DWM deliberately leaves square corners.
static void checkFrame(HWND hwnd) {
    check((GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED) == 0, "opaque DWM window");
    const auto style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    check((style & WS_THICKFRAME) && (style & WS_MAXIMIZEBOX), "resizable native frame");
    const auto r = client(hwnd);
    if (IsZoomed(hwnd)) {
        MONITORINFO monitor{};
        monitor.cbSize = sizeof(monitor);
        check(GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &monitor),
              "monitor work area");
        const auto work = monitor.rcWork;
        // Only an auto-hidden taskbar may reserve a two-pixel reveal strip.
        auto edge = [](LONG pixels) { return pixels >= 0 && pixels <= 2; };
        check(edge(r.left - work.left) && edge(r.top - work.top) &&
                  edge(work.right - r.right) && edge(work.bottom - r.bottom),
              "maximized client fits the monitor work area");
    } else {
        RECT outer{};
        check(GetWindowRect(hwnd, &outer) && r.top == outer.top && r.bottom <= outer.bottom,
              "shadow keeps the client origin and bottom edge inside the window");
    }
    // Test the system hit target as well as the app's click handler. The
    // desktop smoke test runs at 96 DPI with three right-aligned controls.
    until("native Snap Layouts hit target", [&] {
        DWORD_PTR hit{};
        return SendMessageTimeoutW(hwnd, WM_NCHITTEST, 0, MAKELPARAM(r.right - 56, r.top + 26),
                                   SMTO_ABORTIFHUNG, 500, &hit) && hit == HTMAXBUTTON;
    });
}

static void windowControls(HWND hwnd) {
    checkFrame(hwnd);
    RECT frame{};
    auto r = client(hwnd);
    std::printf("Settings client (%ld,%ld) %ldx%ld\n", r.left, r.top, r.right - r.left,
                r.bottom - r.top);
    // Winc's three 28 px buttons have 2 px gaps and a 12 px top/right inset.
    mouse(hwnd, r.right - 26, r.top + 26, 0);
    pump(200);
    HDC screen = GetDC(nullptr);
    HDC dc = CreateCompatibleDC(screen);
    HBITMAP sample = CreateCompatibleBitmap(screen, 28, 28);
    HGDIOBJ old = SelectObject(dc, sample);
    check(screen && dc && sample && old &&
              BitBlt(dc, 0, 0, 28, 28, screen, r.right - 40, r.top + 12, SRCCOPY),
          "read caption hover");
    int red = 0;
    for (int y = 0; y < 28; ++y) {
        for (int x = 0; x < 28; ++x) {
            auto c = GetPixel(dc, x, y);
            if (GetRValue(c) > GetGValue(c) + 50 && GetRValue(c) > GetBValue(c) + 50) ++red;
        }
    }
    SelectObject(dc, old);
    DeleteObject(sample);
    DeleteDC(dc);
    ReleaseDC(nullptr, screen);
    std::printf("Close hover %d red pixels in 28x28\n", red);
    check(red > 500, "close hover at expected caption position");
    caption(hwnd, 86);
    until("minimize", [&] { return IsIconic(hwnd); });
    std::puts("PASS minimize button");
    check(ShowWindowAsync(hwnd, SW_RESTORE), "unminimize via window manager");
    until("unminimize", [&] { return !IsIconic(hwnd); });
    pump(300);
    caption(hwnd, 56);
    until("maximize", [&] { return IsZoomed(hwnd); });
    auto big = client(hwnd);
    check(big.right - big.left > r.right - r.left && big.bottom - big.top > r.bottom - r.top,
          "maximized bounds grew");
    std::printf("PASS maximize to %ldx%ld\n", big.right - big.left, big.bottom - big.top);
    pump(350);
    checkFrame(hwnd);
    caption(hwnd, 56);
    until("restore", [&] {
        auto now = client(hwnd);
        return !IsZoomed(hwnd) && EqualRect(&now, &r);
    });
    std::puts("PASS restore button returned to original position and size");
    pump(300);
    checkFrame(hwnd);
    for (bool maximize : {true, false}) {
        r = client(hwnd);
        mouse(hwnd, r.left + 480, r.top + 26, 0);
        mouseButton(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
        mouseButton(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
        until("title double click", [&] { return !!IsZoomed(hwnd) == maximize; });
        pump(GetDoubleClickTime() + 80);
    }
    std::puts("PASS title double click maximized and restored");
    r = client(hwnd);
    drag(hwnd, r.left + 420, r.top + 26, 42, 32);
    auto moved = client(hwnd);
    std::printf("Title drag to (%ld,%ld)\n", moved.left, moved.top);
    check(moved.left > r.left && moved.top > r.top, "title drag");
    check(GetWindowRect(hwnd, &frame), "read sizing frame");
    drag(hwnd, frame.right - 2, frame.bottom - 2, 40, 40);
    auto resized = client(hwnd);
    std::printf("Corner drag to %ldx%ld\n", resized.right - resized.left,
                resized.bottom - resized.top);
    check(resized.right - resized.left > moved.right - moved.left &&
              resized.bottom - resized.top > moved.bottom - moved.top, "corner resize");
    caption(hwnd, 26);
    waitWindow(L"Crisp settings", false);
    check(window(L"Clipboard history"), "history survives closing Settings");
    std::puts("PASS drag, resize and close Settings");
}

static void openBoard(HWND owner) {
    until("open clipboard", [&] { return OpenClipboard(owner); });
}

static void writeBoard(HWND owner, const wchar_t *text, const wchar_t *marker = nullptr) {
    const auto bytes = (wcslen(text) + 1) * sizeof(wchar_t);
    HGLOBAL data = GlobalAlloc(GMEM_MOVEABLE, bytes);
    void *buf = data ? GlobalLock(data) : nullptr;
    check(buf, "allocate clipboard text");
    std::memcpy(buf, text, bytes);
    GlobalUnlock(data);
    openBoard(owner);
    bool written = EmptyClipboard() && SetClipboardData(CF_UNICODETEXT, data);
    bool marked = !marker;
    if (written && marker) {
        UINT format = RegisterClipboardFormatW(marker);
        HGLOBAL zero = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(DWORD));
        marked = format && zero && SetClipboardData(format, zero);
        if (!marked && zero) GlobalFree(zero);
    }
    CloseClipboard();
    if (!written) GlobalFree(data);
    check(written && marked, "write Unicode clipboard and privacy marker");
    pump(350);
}

static bool boardEquals(HWND owner, const wchar_t *text) {
    openBoard(owner);
    HANDLE data = GetClipboardData(CF_UNICODETEXT);
    auto buf = data ? static_cast<const wchar_t *>(GlobalLock(data)) : nullptr;
    bool same = buf && wcscmp(buf, text) == 0;
    if (buf) GlobalUnlock(data);
    CloseClipboard();
    return same;
}

static void save(HWND editor, const std::wstring &path, bool confirmReplace = false) {
    check(IsWindowVisible(editor) && IsWindowEnabled(editor), "editor ready for Ctrl+S");
    chord('S', true);
    HWND dialog = waitWindow(L"Save PNG");
    wchar_t name[64]{};
    GetClassNameW(dialog, name, 64);
    check(wcscmp(name, L"#32770") == 0 && GetForegroundWindow() == dialog, "native save dialog");
    std::puts("PASS Ctrl+S opened the foreground Win32 Save PNG dialog");
    pump(250);
    if (path.empty()) {
        chord(VK_ESCAPE);
    } else {
        chord('A', true);
        check(GetForegroundWindow() == dialog, "save dialog still active");
        for (wchar_t c : path) {
            key(0, KEYEVENTF_UNICODE, c);
            key(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, c);
        }
        chord(VK_RETURN);
        if (confirmReplace) {
            HWND yes = nullptr;
            until("replace prompt for test file", [&] {
                auto prompt = GetForegroundWindow();
                if (!prompt || GetWindow(prompt, GW_OWNER) != dialog) return false;
                yes = GetDlgItem(prompt, IDYES);
                return yes && IsWindowEnabled(yes);
            });
            check(PostMessageW(yes, BM_CLICK, 0, 0), "confirm replace prompt");
        }
    }
    waitWindow(L"Save PNG", false);
    pump(300);
}

static LRESULT CALLBACK paint(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message != WM_PAINT) return DefWindowProcW(hwnd, message, w, l);
    PAINTSTRUCT ps{};
    HDC dc = BeginPaint(hwnd, &ps);
    RECT bounds;
    GetClientRect(hwnd, &bounds);
    FillRect(dc, &bounds, (HBRUSH)GetStockObject(BLACK_BRUSH));
    bounds.left = 392;
    if (!blackScreen) FillRect(dc, &bounds, (HBRUSH)GetStockObject(WHITE_BRUSH));
    EndPaint(hwnd, &ps);
    return 0;
}

static HANDLE launch() {
    check(!command(L"ping", 2000), "default agent endpoint must be unused");
    HANDLE agent = start(L"");
    until("desktop agent ready", [&] {
        check(WaitForSingleObject(agent, 0) == WAIT_TIMEOUT, "agent still running");
        return command(L"ping", 1000);
    }, 10000);
    expect(L"status", "agent_pid=" + std::to_string(GetProcessId(agent)) + " ");
    return agent;
}

static void setup(HWND pattern) {
    auto welcome = waitWindow(L"Crisp settings");
    expect(L"clip status", "\"paused\":true");
    check(!window(L"Clipboard history"), "no history during setup");
    writeBoard(pattern, L"Do not collect during setup");
    for (int i = 0; i < 3; ++i) click(welcome, 720, 526);
    waitWindow(L"Crisp settings", false);
    waitWindow(L"Clipboard history");
    expect(L"prefs", "\"setup_complete\":true");
    expect(L"clip status", "\"paused\":false");
    expect(L"clip list", "\"total_events\":0");
    check(command(L"prefs --lang en"), "English file picker title");
    std::puts("PASS first run completed without recording setup clipboard");
}

static void historyAndSettings(HWND pattern) {
    auto history = waitWindow(L"Clipboard history");
    checkFrame(history);
    const auto area = client(history);
    check(area.right - area.left == 448 && area.bottom - area.top == 480, "initial clipboard bounds");
    const wchar_t *first = L"Crisp first \u56fe";
    writeBoard(pattern, L"Excluded by owner", L"ExcludeClipboardContentFromMonitorProcessing");
    writeBoard(pattern, L"Excluded from history", L"CanIncludeInClipboardHistory");
    expect(L"clip list", "\"total_events\":0");
    writeBoard(pattern, first);
    expect(L"clip list", "\"preview_text\":\"Crisp first ");
    writeBoard(pattern, L"Crisp second", L"CanUploadToCloudClipboard");
    expect(L"clip list", "\"preview_text\":\"Crisp second\"");
    std::puts("PASS history exclusions respected, cloud-only exclusion retained locally");
    click(history, 28, 26);   // Expand from the compact icon column.
    click(history, 76, 101);  // Images, in the label area of the expanded sidebar.
    click(history, 178, 109);
    click(history, 178, 109);
    check(boardEquals(pattern, L"Crisp second"), "images filter excludes both text rows");
    click(history, 28, 68);   // All, in the collapsed column.
    std::puts("PASS expanded Images filter and collapsed All shortcut");
    chord('F', true);
    chord(VK_DELETE);
    chord(VK_BACK);
    expect(L"clip list", "\"total_events\":2");
    click(history, 178, 109); // Single click selects the older row.
    check(boardEquals(pattern, L"Crisp second"), "selection leaves the clipboard alone");
    chord(VK_SPACE);
    chord(VK_ESCAPE);
    pump(GetDoubleClickTime() + 80);
    check(window(L"Clipboard history") == history, "Esc returned from preview to the same list");
    click(history, 178, 109);
    click(history, 178, 109); // Double-click copies the original and keeps the window.

    until("copy selected Unicode text", [&] { return boardEquals(pattern, first); });
    check(window(L"Clipboard history") == history, "copy keeps history open");
    expect(L"clip list --limit 1", "\"preview_text\":\"Crisp first ");
    chord(VK_SPACE);
    pump(170);
    click(history, 328, 79);   // More actions.
    click(history, 220, 113);  // Copy without closing.
    check(window(L"Clipboard history") == history, "menu copy keeps history open");
    click(history, 388, 79);   // Copy and close after the list reordered.
    waitWindow(L"Clipboard history", false);
    check(boardEquals(pattern, first), "selection stable after copy and reorder");
    std::puts("PASS Unicode clipboard, search editing, Copy and Copy & close");
    chord('V', true, true);
    history = waitWindow(L"Clipboard history");
    std::puts("PASS Ctrl+Alt+V opened Clipboard history");
    pump(250);
    chord(VK_OEM_COMMA, true); // Settings.
    auto settings = waitWindow(L"Crisp settings");
    pump(250);
    click(settings, 85, 184); // Clipboard section.
    click(settings, 750, 79);
    expect(L"clip status", "\"paused\":true");
    writeBoard(pattern, L"Do not collect while paused");
    click(settings, 750, 79);
    expect(L"clip status", "\"paused\":false");
    writeBoard(pattern, L"Crisp resumed");
    expect(L"clip list", "\"preview_text\":\"Crisp resumed\"");
    expect(L"clip list", "\"total_events\":3");
    click(settings, 750, 175);
    expect(L"prefs", "\"pause_on_start\":true");
    expect(L"clip status", "\"paused\":false");
    std::puts("PASS clipboard monitoring paused, resumed and changed next startup only");
    windowControls(settings);
    caption(history, 26);
    waitWindow(L"Clipboard history", false);
    std::puts("PASS close History");
}

// Windows Imaging Component also works when running the prebuilt driver offline
// without a PowerShell host. Validate the decoded pixels, not an encoder hash.
static void verifyExport(const std::wstring &path, bool gif) {
    check(SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)), "initialize COM");
    IWICImagingFactory *factory = nullptr;
    IWICBitmapDecoder *decoder = nullptr;
    GUID format{};
    const UINT width = gif ? 320 : 512, height = gif ? 180 : 288;
    std::vector<BYTE> bgra(width * height * 4);
    UINT count = 0;
    // The GIF encoder coalesces identical frames. Each solid-colour phase
    // changes the entire canvas, so no cropped delta frames are expected.
    const GUID &expectedFormat = gif ? GUID_ContainerFormatGif : GUID_ContainerFormatPng;
    bool decoded = SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                              IID_PPV_ARGS(&factory))) &&
                   SUCCEEDED(factory->CreateDecoderFromFilename(path.c_str(), nullptr, GENERIC_READ,
                                                                WICDecodeMetadataCacheOnLoad, &decoder)) &&
                   SUCCEEDED(decoder->GetContainerFormat(&format)) &&
                   IsEqualGUID(format, expectedFormat) &&
                   SUCCEEDED(decoder->GetFrameCount(&count));
    std::printf("WIC %s frames %u\n", gif ? "GIF" : "PNG", count);
    unsigned mismatches = 0;
    decoded = decoded && count == (gif ? 2u : 1u);
    for (UINT index = 0; decoded && index < count; ++index) {
        IWICBitmapFrameDecode *frame = nullptr;
        IWICBitmapSource *pixels = nullptr;
        UINT w = 0, h = 0;
        decoded = SUCCEEDED(decoder->GetFrame(index, &frame)) &&
                  SUCCEEDED(frame->GetSize(&w, &h)) && w == width && h == height &&
                  SUCCEEDED(WICConvertBitmapSource(GUID_WICPixelFormat32bppBGRA, frame, &pixels)) &&
                  SUCCEEDED(pixels->CopyPixels(nullptr, width * 4, static_cast<UINT>(bgra.size()),
                                               bgra.data()));
        if (pixels) pixels->Release();
        if (frame) frame->Release();
        std::printf("WIC decoded %ux%u\n", w, h);
        if (!decoded) break;
        for (UINT y = 0; y < height; ++y) {
            for (UINT x = 0; x < width; ++x) {
                bool redacted = x >= 320 && x < 416 && y >= 80 && y < 144;
                bool black = gif ? index == 1 : x < 256 || redacted;
                bool colored = !gif && x >= 64 && x < 160 && y >= 80 && y < 144;
                COLORREF expected = colored ? maskColor : black ? RGB(0, 0, 0) : RGB(255, 255, 255);
                const BYTE *p = bgra.data() + (y * width + x) * 4;
                if (p[0] != GetBValue(expected) || p[1] != GetGValue(expected) ||
                    p[2] != GetRValue(expected) || p[3] != 255)
                    ++mismatches;
            }
        }
    }
    if (decoder) decoder->Release();
    if (factory) factory->Release();
    CoUninitialize();
    check(decoded, gif ? "decode two 320x180 GIF frames" : "decode 512x288 PNG");
    std::printf("WIC checked %u pixels, %u mismatches\n", count * width * height, mismatches);
    check(!mismatches, "all pixels match including redaction and alpha");
}

static void capture(HWND pattern, const std::wstring &root) {
    SetForegroundWindow(pattern);
    pump(300);
    mouse(pattern, 160, 160, MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
    check(GetForegroundWindow() == pattern, "test pattern foreground");
    chord('A', true, true);
    HWND editor = waitWindow(L"Crisp Capture");
    pump(350);
    mouse(editor, 136, 160, MOUSEEVENTF_LEFTDOWN);
    // Both endpoints are inclusive, with the black/white boundary at x=392.
    for (int i = 1; i < 8; ++i) mouse(editor, 136 + i * 64, 160 + i * 36, 0);
    mouse(editor, 647, 447, MOUSEEVENTF_LEFTUP);
    std::puts("PASS Ctrl+Alt+A opened capture and dragged a 512x288 selection");
    chord('X'); // Secure redaction on the white half, inclusive crop coordinates (320,80)-(415,143).
    mouse(editor, 456, 240, MOUSEEVENTF_LEFTDOWN);
    mouse(editor, 500, 275, 0);
    mouse(editor, 551, 303, MOUSEEVENTF_LEFTUP);
    // A second, custom mask on the black half at crop coordinates (64,80)-(159,143).
    click(editor, 436, 526);
    for (WORD vk : std::wstring(L"1A7BCE")) chord(vk);
    chord(VK_RETURN);
    mouse(editor, 200, 240, MOUSEEVENTF_LEFTDOWN);
    mouse(editor, 244, 275, 0);
    mouse(editor, 295, 303, MOUSEEVENTF_LEFTUP);
    const auto retained = [&](COLORREF second = maskColor) {
        pump(220);
        check(window(L"Crisp Capture") == editor, "same editor after edit or save attempt");
        expect(L"status", "leases=1 ");
        HDC dc = GetDC(nullptr);
        auto white = GetPixel(dc, 430, 280), black = GetPixel(dc, 500, 280);
        auto custom = GetPixel(dc, 240, 280);
        ReleaseDC(nullptr, dc);
        std::printf("Selection background %06lx, black %06lx, custom %06lx\n", white, black, custom);
        check(white == RGB(255, 255, 255) && black == RGB(0, 0, 0) && custom == second,
              "background and both masks match the edit history");
    };
    retained();
    chord('Z', true);
    retained(RGB(0, 0, 0));
    chord('Z', true, false, true);
    retained();
    std::puts("PASS opaque black and custom masks, undo and redo");
    const auto taken = root + L"\\existing.png", png = root + L"\\selected region.png";
    save(editor, L"");
    retained();
    std::puts("PASS Ctrl+S and Esc returned to the editor");
    // A native picker can turn "invalid.txt" into a valid "invalid.txt.png".
    // Use a collision inside this run's fresh directory to force a real refusal.
    const char marker[] = "keep this file";
    HANDLE existing = CreateFileW(taken.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW,
                                  FILE_ATTRIBUTE_NORMAL, nullptr);
    DWORD bytes = 0;
    check(existing != INVALID_HANDLE_VALUE &&
              WriteFile(existing, marker, sizeof(marker), &bytes, nullptr) &&
              bytes == sizeof(marker), "seed existing destination");
    CloseHandle(existing);
    save(editor, taken, true);
    retained();
    existing = CreateFileW(taken.c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING,
                           FILE_ATTRIBUTE_NORMAL, nullptr);
    char actual[sizeof(marker) + 1]{};
    check(existing != INVALID_HANDLE_VALUE &&
              ReadFile(existing, actual, sizeof(actual), &bytes, nullptr) &&
              bytes == sizeof(marker) && !std::memcmp(actual, marker, bytes),
          "existing file untouched");
    CloseHandle(existing);
    std::puts("PASS existing destination kept file, editor and masks intact");
    save(editor, png);
    waitWindow(L"Crisp Capture", false);
    expect(L"status", "leases=0 ");
    WIN32_FILE_ATTRIBUTE_DATA info{};
    check(GetFileAttributesExW(png.c_str(), GetFileExInfoStandard, &info) && info.nFileSizeLow > 32,
          "saved PNG exists");
    std::puts("PASS retry saved to selected path and closed the editor");
    verifyExport(png, false);
}

static unsigned recordedFrames() {
    auto status = query(L"record status");
    auto pos = status.find("\"frames\":");
    check(pos != std::string::npos && status.find("\"active\":true") != std::string::npos,
          "recording active");
    return std::strtoul(status.c_str() + pos + 9, nullptr, 10);
}

// Choose a white off-centre region that would overlap a desktop-centred HUD.
// Change the background only while paused, then decode every exported pixel.
static void recordGif(HWND pattern, const std::wstring &root) {
    caption(waitWindow(L"Clipboard history"), 26);
    waitWindow(L"Clipboard history", false);
    SetForegroundWindow(pattern);
    pump(300);
    check(command(L"record select"), "select recording region");
    auto editor = waitWindow(L"Crisp Capture");
    pump(400);
    mouse(editor, 420, 277, MOUSEEVENTF_LEFTDOWN);
    for (int i = 1; i < 8; ++i) mouse(editor, 420 + i * 40, 277 + i * 22, 0);
    mouse(editor, 739, 456, 0);
    pump(150);
    mouse(editor, 739, 456, MOUSEEVENTF_LEFTUP);
    pump(330);
    std::puts("Selected 320x180 at (420,277)");
    pump(300);
    mouse(editor, 628, 489, MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP); // Start GIF.
    auto finder = waitWindow(L"Crisp viewfinder");
    auto hud = waitWindow(L"Capture controls");
    moveTo(100, 100);
    pump(350);
    auto r = client(finder), h = client(hud);
    std::printf("Viewfinder (%ld,%ld) %ldx%ld, controls (%ld,%ld) %ldx%ld\n",
                r.left, r.top, r.right - r.left, r.bottom - r.top,
                h.left, h.top, h.right - h.left, h.bottom - h.top);
    pump(3000);
    until("record white background", [] { return recordedFrames() >= 6; }, 12000);
    std::puts("Recording live");
    pump(320);
    click(hud, 372, 27); // Pause.
    pump(450);
    auto paused = recordedFrames();
    blackScreen = true;
    check(RedrawWindow(pattern, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW), "paint black");
    pump(600);
    check(recordedFrames() == paused, "recording stayed paused");
    std::printf("PASS paused at frame %u while background changed to black\n", paused);
    pump(350);
    click(hud, 372, 27);
    pump(400);
    until("resume on black background", [&] { return recordedFrames() >= paused + 6; }, 8000);
    click(hud, 756, 27); // Stop.
    auto preview = waitWindow(L"Crisp recording");
    pump(400);
    std::puts("Recording preview");
    pump(300);
    caption(preview, 26);
    check(window(L"Crisp recording") == preview, "close requests discard confirmation");
    std::puts("Pending discard");
    pump(300);
    chord(VK_ESCAPE);
    check(window(L"Crisp recording") == preview, "cancel discard");
    click(preview, 810, 590); // Save.
    waitWindow(L"Crisp recording", false);
    until("GIF export", [] {
        return query(L"record status").find(".gif") != std::string::npos;
    }, 12000);
    auto directory = root + L"\\data\\recordings\\";
    WIN32_FIND_DATAW file{};
    HANDLE files = FindFirstFileW((directory + L"*.gif").c_str(), &file);
    check(files != INVALID_HANDLE_VALUE, "find exported GIF");
    auto path = directory + file.cFileName;
    bool only = !FindNextFileW(files, &file) && GetLastError() == ERROR_NO_MORE_FILES;
    FindClose(files);
    check(only, "exactly one GIF");
    verifyExport(path, true);
    std::puts("PASS GIF pause, resume, discard cancellation and clean white and black frames");
}

static void shutdown(HANDLE agent) {
    check(command(L"shutdown") && WaitForSingleObject(agent, 8000) == WAIT_OBJECT_0, "shutdown");
    DWORD code = 1;
    check(GetExitCodeProcess(agent, &code) && code == 0, "agent exit status");
    CloseHandle(agent);
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION stats{};
    for (int i = 0; i < 40; ++i) {
        check(QueryInformationJobObject(job, JobObjectBasicAccountingInformation, &stats,
                                        sizeof(stats), nullptr), "query child process count");
        if (!stats.ActiveProcesses) break;
        pump(50);
    }
    std::printf("Job launched %lu processes, %lu still running\n", stats.TotalProcesses,
                stats.ActiveProcesses);
    check(!stats.ActiveProcesses, "no running Crisp children after shutdown");
    std::puts("PASS clean agent exit with no running children");
}

static void exercise(const std::wstring &root, bool gif) {
    check(CreateDirectoryW(root.c_str(), nullptr), "create fresh test directory");
    // A custom runtime endpoint disables Win32 clipboard monitoring. Use the
    // disposable VM's endpoint, check its owner in launch(), and isolate storage.
    SetEnvironmentVariableW(L"CRISP_RUNTIME_DIR", nullptr);
    check(SetEnvironmentVariableW(L"CRISP_DATA_DIR", (root + L"\\data").c_str()) &&
              SetEnvironmentVariableW(L"CRISP_NO_CLIPBOARD", L"0"), "isolate data");
    int w = GetSystemMetrics(SM_CXSCREEN), h = GetSystemMetrics(SM_CYSCREEN);
    check(GetSystemMetrics(SM_CMONITORS) == 1 && w >= 1024 && h >= 768, "single 1024x768+ screen");
    WNDCLASSW target{};
    target.hInstance = GetModuleHandleW(nullptr);
    target.lpfnWndProc = paint;
    target.lpszClassName = L"Crisp QA";
    check(RegisterClassW(&target), "register test target");
    HWND pattern = CreateWindowExW(0, target.lpszClassName, L"Crisp QA", WS_POPUP | WS_VISIBLE,
                                   0, 0, w, h, nullptr, nullptr, target.hInstance, nullptr);
    check(pattern, "paint black and white test target");
    HDC dc = GetDC(pattern);
    check(dc && GetDeviceCaps(dc, LOGPIXELSX) == 96, "100% display scaling");
    ReleaseDC(pattern, dc);
    HANDLE agent = launch();
    setup(pattern);
    if (gif) {
        recordGif(pattern, root);
        shutdown(agent);
        DestroyWindow(pattern);
        return;
    }
    historyAndSettings(pattern);
    capture(pattern, root);
    shutdown(agent);
    agent = launch();
    auto history = waitWindow(L"Clipboard history");
    expect(L"clip status", "\"paused\":true");
    check(!window(L"Crisp settings"), "no second onboarding");
    caption(history, 26);
    waitWindow(L"Clipboard history", false);
    std::puts("PASS desktop restart opened history with monitoring paused");
    shutdown(agent);
    DestroyWindow(pattern);
}

int wmain(int argc, wchar_t **argv) {
    bool gif = argc == 5 && !wcscmp(argv[4], L"--record-gif");
    if ((argc != 4 && !gif) || wcscmp(argv[1], L"--isolated-desktop")) {
        std::fputs("Expected --isolated-desktop <crisp.exe> <new absolute directory> [--record-gif]\n",
                   stderr);
        return 2;
    }
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    SetProcessDPIAware();
    exe = argv[2];
    job = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    int result = 1;
    try {
        check(job && SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits,
                                             sizeof(limits)), "create process cleanup job");
        exercise(argv[3], gif);
        result = 0;
    } catch (const char *) {
        // Closing the job terminates only this run's remaining children.
    }
    if (job) CloseHandle(job);
    return result;
}
