// Disposable desktop only. Build with the windows-smoke.cpp flags and run
// windows-snap.exe --isolated-desktop C:\qa\crisp.exe C:\qa\new-output
// Reuse the job, input, onboarding and native Save PNG helpers.
#define wmain smoke_main
#include "windows-smoke.cpp"
#undef wmain

// A real owner-drawn BUTTON with no painted edges. Only its HWND exposes
// the exact bounds. The surrounding panel has a visible white background.
static LRESULT CALLBACK panelProc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_DRAWITEM) {
        auto item = reinterpret_cast<DRAWITEMSTRUCT *>(l);
        FillRect(item->hDC, &item->rcItem, (HBRUSH)GetStockObject(WHITE_BRUSH));
        DrawTextW(item->hDC, L"Run", -1, &item->rcItem, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        return TRUE;
    }
    return DefWindowProcW(hwnd, message, w, l);
}

struct Selection {
    int x, y, width, height;
    std::vector<DWORD> pixels;

    // Read the actual desktop before the hotkey can draw an overlay.
    void sample() {
        pixels.resize(width * height);
        HDC screen = GetDC(nullptr);
        HDC dc = CreateCompatibleDC(screen);
        HBITMAP bitmap = CreateCompatibleBitmap(screen, width, height);
        HGDIOBJ old = dc && bitmap ? SelectObject(dc, bitmap) : nullptr;
        bool copied = screen && old && BitBlt(dc, 0, 0, width, height, screen, x, y, SRCCOPY);
        if (old) SelectObject(dc, old);
        BITMAPINFO info{};
        info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height; // top-down BGRX
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        copied = copied && GetDIBits(dc, bitmap, 0, height, pixels.data(), &info, DIB_RGB_COLORS) == height;
        if (bitmap) DeleteObject(bitmap);
        if (dc) DeleteDC(dc);
        if (screen) ReleaseDC(nullptr, screen);
        check(copied, "sample desktop selection");
        for (auto &pixel : pixels) pixel |= 0xff000000u; // GDI reserves X, PNG must be opaque.
    }
};

static void exported(HWND editor, const std::wstring &path, const Selection &expected) {
    save(editor, path);
    waitWindow(L"Crisp Capture", false);
    expect(L"status", "leases=0 ");
    std::vector<DWORD> bgra(expected.pixels.size());
    check(SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)), "initialize COM");
    IWICImagingFactory *factory = nullptr;
    IWICBitmapDecoder *decoder = nullptr;
    IWICBitmapFrameDecode *frame = nullptr;
    IWICBitmapSource *pixels = nullptr;
    GUID format{};
    UINT count = 0, width = 0, height = 0;
    bool decoded = SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                              IID_PPV_ARGS(&factory))) &&
                   SUCCEEDED(factory->CreateDecoderFromFilename(path.c_str(), nullptr, GENERIC_READ,
                                                                WICDecodeMetadataCacheOnLoad, &decoder)) &&
                   SUCCEEDED(decoder->GetContainerFormat(&format)) && IsEqualGUID(format, GUID_ContainerFormatPng) &&
                   SUCCEEDED(decoder->GetFrameCount(&count)) && count == 1 &&
                   SUCCEEDED(decoder->GetFrame(0, &frame)) && SUCCEEDED(frame->GetSize(&width, &height)) &&
                   width == static_cast<UINT>(expected.width) && height == static_cast<UINT>(expected.height) &&
                   SUCCEEDED(WICConvertBitmapSource(GUID_WICPixelFormat32bppBGRA, frame, &pixels)) &&
                   SUCCEEDED(pixels->CopyPixels(nullptr, width * 4, width * height * 4,
                                                reinterpret_cast<BYTE *>(bgra.data())));
    if (pixels) pixels->Release();
    if (frame) frame->Release();
    if (decoder) decoder->Release();
    if (factory) factory->Release();
    CoUninitialize();
    std::printf("PNG %ls %ux%u at (%d,%d)\n", path.c_str(), width, height, expected.x, expected.y);
    check(decoded, "decode single PNG matching physical selection");
    UINT mismatches = 0;
    for (UINT i = 0; i < width * height; ++i) {
        if (bgra[i] == expected.pixels[i]) continue;
        if (!mismatches)
            std::printf("First difference at (%u,%u): expected %08lx, got %08lx\n",
                        i % width, i / width, expected.pixels[i], bgra[i]);
        ++mismatches;
    }
    std::printf("WIC checked %u pixels, %u mismatches\n", width * height, mismatches);
    check(!mismatches, "all PNG pixels match desktop including opaque alpha");
}

// The hover outline is two physical pixels wide at 100% scale. Sample
// away from the loupe, badge and text to distinguish the three layers.
static void outline(int expected) {
    HDC dc = GetDC(nullptr);
    int found = 0;
    for (int x : {100, 260, 430}) {
        auto edge = GetPixel(dc, x, 333);
        check(edge != CLR_INVALID, "read live hover");
        if (edge == RGB(39, 140, 255)) {
            check(!found, "only one outline");
            found = x;
        }
    }
    ReleaseDC(nullptr, dc);
    std::printf("Hover left edge %d (expected %d, 0 means none)\n", found, expected);
    check(found == expected, "hover outline");
}

static void mode(int x) {
    chord('V', true, true);
    auto history = waitWindow(L"Clipboard history");
    pump(250);
    caption(history, 118);
    auto settings = waitWindow(L"Crisp settings");
    pump(250);
    click(settings, 85, 150); // Capture & markup
    click(settings, x, 139);  // Auto snap
    caption(settings, 26);
    waitWindow(L"Crisp settings", false);
    caption(history, 26);
    waitWindow(L"Clipboard history", false);
}

static void snap(const std::wstring &root) {
    check(CreateDirectoryW(root.c_str(), nullptr), "fresh test directory");
    SetEnvironmentVariableW(L"CRISP_RUNTIME_DIR", nullptr);
    check(SetEnvironmentVariableW(L"CRISP_DATA_DIR", (root + L"\\data").c_str()) &&
          SetEnvironmentVariableW(L"CRISP_NO_CLIPBOARD", L"0"), "isolate data");
    check(GetSystemMetrics(SM_CMONITORS) == 1 && GetSystemMetrics(SM_CXSCREEN) >= 1024 &&
          GetSystemMetrics(SM_CYSCREEN) >= 768, "one 1024x768+ screen");
    WNDCLASSW cls{};
    cls.hInstance = GetModuleHandleW(nullptr);
    cls.lpfnWndProc = panelProc;
    cls.hbrBackground = (HBRUSH)GetStockObject(WHITE_BRUSH);
    cls.lpszClassName = L"Snap Panel";
    check(RegisterClassW(&cls), "panel class");
    HWND app = CreateWindowExW(0, L"STATIC", L"Snap QA", WS_POPUP | WS_VISIBLE | SS_BLACKRECT,
        100, 100, 800, 550, nullptr, nullptr, cls.hInstance, nullptr);
    HWND panel = CreateWindowExW(0, cls.lpszClassName, L"Panel", WS_CHILD | WS_VISIBLE,
        160, 100, 510, 320, app, nullptr, cls.hInstance, nullptr);
    HWND button = CreateWindowExW(0, L"BUTTON", L"Run", WS_CHILD | WS_VISIBLE | BS_OWNERDRAW,
        170, 110, 166, 64, panel, nullptr, cls.hInstance, nullptr);
    check(app && panel && button, "create Win32 controls");
    HDC dc = GetDC(app);
    check(dc && GetDeviceCaps(dc, LOGPIXELSX) == 96, "100% scale");
    ReleaseDC(app, dc);
    HANDLE agent = launch();
    setup(app);
    caption(waitWindow(L"Clipboard history"), 26);
    waitWindow(L"Clipboard history", false);
    Selection run{430, 310, 166, 64, {}};
    Selection drag{460, 342, 196, 128, {}};
    Selection window{100, 100, 800, 550, {}};
    auto hover = [&](int x, Selection &selection) {
        SetForegroundWindow(app);
        pump(250);
        moveTo(320, 260);
        check(WindowFromPoint({x, 342}) == button, "uncovered native button");
        selection.sample();
        chord('A', true, true);
        HWND overlay = waitWindow(L"Crisp Capture");
        pump(300);
        mouse(overlay, x, 342, 0);
        pump(450);
        return overlay;
    };
    HWND editor = hover(513, run); // Run label must not form a separate tiny crop.
    outline(430); // hover isolates button from panel
    chord(VK_TAB);
    outline(260); // Tab leaves button
    key(VK_SHIFT);
    pump(100);
    chord(VK_TAB);
    key(VK_SHIFT, KEYEVENTF_KEYUP);
    pump(120);
    outline(430); // Shift+Tab restores button
    mouseButton(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
    pump(250);
    exported(editor, root + L"\\button.png", run);
    editor = hover(460, drag);
    outline(430); // next hover
    chord('U');
    outline(0); // pause snapping
    chord('U');
    pump(400);
    outline(430); // resume snapping
    mouse(editor, 460, 342, MOUSEEVENTF_LEFTDOWN);
    mouse(editor, 580, 402, 0);
    mouse(editor, 655, 469, MOUSEEVENTF_LEFTUP);
    exported(editor, root + L"\\override.png", drag);

    mode(670); // Windows only
    editor = hover(460, window);
    outline(100);
    mouseButton(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
    pump(250);
    exported(editor, root + L"\\window.png", window);

    mode(742); // Off
    editor = hover(460, drag);
    outline(0);
    mouseButton(MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_LEFTUP);
    pump(250);
    outline(0);
    mouse(editor, 460, 342, MOUSEEVENTF_LEFTDOWN);
    mouse(editor, 580, 402, 0);
    mouse(editor, 655, 469, MOUSEEVENTF_LEFTUP);
    exported(editor, root + L"\\manual.png", drag);
    check(command(L"prefs --snap smart"), "restore smart mode via CLI");
    hover(513, run);
    outline(430);
    chord(VK_ESCAPE);
    waitWindow(L"Crisp Capture", false);
    expect(L"status", "leases=0 ");
    shutdown(agent);
    DestroyWindow(app);
}

int wmain(int argc, wchar_t **argv) {
    if (argc != 4 || wcscmp(argv[1], L"--isolated-desktop")) return 2;
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    SetProcessDPIAware();
    exe = argv[2];
    job = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    int result = 1;
    try {
        check(job && SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits,
                                             sizeof(limits)), "cleanup job");
        snap(argv[3]);
        result = 0;
    } catch (const char *) {}
    if (job) CloseHandle(job);
    return result;
}
