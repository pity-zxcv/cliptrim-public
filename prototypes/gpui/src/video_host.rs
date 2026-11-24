//! mpv の描画先になる子 HWND。
//!
//! GPUI（gpui-pre-windows 0.3.12）は親ウィンドウを `WS_EX_NOREDIRECTIONBITMAP` で作り、
//! DirectComposition のターゲットを `CreateTargetForHwnd(hwnd, topmost = false)` で張る。
//! topmost=false なので DComp のビジュアルは子 HWND の**下**に合成される。
//! つまり子 HWND は GPUI の描画より常に手前に出る（GPUI のポップアップも映像の下に潜る）。
//!
//! ホストは `WS_DISABLED` で作る。無効な子ウィンドウ上のマウス入力は親（GPUI）へ渡るため、
//! 映像上のクリックやホイールを GPUI 側で受けられ、キーボードフォーカスも mpv に奪われない。

use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, RegisterClassExW,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, SetWindowPos, ShowWindow, WNDCLASSEXW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED, WS_VISIBLE,
};

const CLASS_NAME: &str = "ClipTrimProto.VideoHost";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let name = wide(CLASS_NAME);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // 名前は 'static ではないが RegisterClassExW は内容をコピーする。
        RegisterClassExW(&class);
    });
}

/// 物理ピクセル（親のクライアント座標）の矩形。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub struct VideoHost {
    hwnd: HWND,
    last: PhysRect,
    visible: bool,
    pub moves: u64,
}

impl VideoHost {
    pub fn create(parent: HWND) -> anyhow::Result<Self> {
        register_class();
        let class = wide(CLASS_NAME);
        let title = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                0,
                0,
                1,
                1,
                parent,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            anyhow::bail!("子ウィンドウを作れませんでした");
        }
        Ok(Self {
            hwnd,
            last: PhysRect::default(),
            visible: true,
            moves: 0,
        })
    }

    pub fn hwnd_value(&self) -> isize {
        self.hwnd as isize
    }

    /// 変化したときだけ SetWindowPos する（毎フレーム呼んでよい）。
    pub fn place(&mut self, rect: PhysRect) {
        let rect = PhysRect {
            w: rect.w.max(1),
            h: rect.h.max(1),
            ..rect
        };
        if rect == self.last {
            return;
        }
        self.last = rect;
        self.moves += 1;
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        unsafe {
            ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }

    pub fn current(&self) -> PhysRect {
        self.last
    }

    /// 画面座標での実際の矩形（検証用）。
    pub fn screen_rect(&self) -> PhysRect {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetWindowRect(self.hwnd, &mut r);
        }
        PhysRect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
