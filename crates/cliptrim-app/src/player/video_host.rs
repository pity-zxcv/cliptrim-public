//! mpv の描画先になる子 HWND（prototypes/gpui/src/video_host.rs から移植）。
//!
//! GPUI（gpui-pre-windows）は親ウィンドウの DirectComposition ターゲットを
//! `topmost = false` で張るため、子 HWND は GPUI の描画より常に手前に出る（空域）。
//! そこで U1 では:
//! - 映像の角丸（12px）はウィンドウ領域（`SetWindowRgn`）で切る
//! - 映像に重なる GPUI の部品（ホバーのサムネイル・ポップオーバー）の矩形は
//!   ウィンドウ領域から抜く（その部分だけ GPUI の描画が見える）
//!
//! ホストは `WS_DISABLED` で作る。無効な子ウィンドウ上のマウス入力は親（GPUI）へ渡り、
//! キーボードフォーカスも mpv に奪われない。

use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SW_HIDE, SW_SHOWNA,
    SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_DISABLED,
};

const CLASS_NAME: &str = "ClipTrim.VideoHost";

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
            // 背景ブラシは持たせない。あると Windows が移動・リサイズのたびに
            // 黒で消去してから mpv の描画を待つので黒フラッシュ（ちらつき）が出る。
            // 消去しないと前フレームが残り、mpv の再描画で自然に更新される。
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // RegisterClassExW はクラス名をコピーする。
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

impl PhysRect {
    fn intersects(&self, o: &PhysRect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// 映像の置き場所（矩形・角丸・抜く矩形）。変わったときだけ Win32 を呼ぶ。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    pub rect: PhysRect,
    pub radius: i32,
    /// 親のクライアント座標で、映像から抜く矩形。
    pub cutouts: Vec<PhysRect>,
}

pub struct VideoHost {
    hwnd: HWND,
    last: Placement,
    visible: bool,
    pub moves: u64,
}

impl VideoHost {
    pub fn create(parent: isize) -> anyhow::Result<Self> {
        register_class();
        let class = wide(CLASS_NAME);
        let title = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                // 最初は隠す（実ファイルを開いたときだけ見せる）。
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                0,
                0,
                1,
                1,
                parent as HWND,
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
            last: Placement::default(),
            visible: false,
            moves: 0,
        })
    }

    pub fn hwnd_value(&self) -> isize {
        self.hwnd as isize
    }

    /// 置き場所を合わせる（毎フレーム呼んでよい）。
    pub fn place(&mut self, p: Placement) {
        let rect = PhysRect {
            w: p.rect.w.max(1),
            h: p.rect.h.max(1),
            ..p.rect
        };
        let p = Placement {
            rect,
            cutouts: p
                .cutouts
                .into_iter()
                .filter(|c| c.intersects(&rect))
                .collect(),
            ..p
        };
        if p == self.last {
            return;
        }
        let moved = p.rect != self.last.rect;
        if moved {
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
        unsafe {
            // 領域はウィンドウ座標（左上が 0,0）。SetWindowRgn が所有権を持つ。
            let rgn = CreateRoundRectRgn(0, 0, rect.w + 1, rect.h + 1, p.radius * 2, p.radius * 2);
            for c in &p.cutouts {
                let hole = CreateRectRgn(
                    c.x - rect.x,
                    c.y - rect.y,
                    c.x - rect.x + c.w,
                    c.y - rect.y + c.h,
                );
                CombineRgn(rgn, rgn, hole, RGN_DIFF);
                DeleteObject(hole);
            }
            SetWindowRgn(self.hwnd, rgn, 1);
        }
        self.last = p;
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

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn current(&self) -> PhysRect {
        self.last.rect
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
