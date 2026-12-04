//! Кнопки «Назад», «Воспроизведение» и «Вперёд» под миниатюрой окна на панели задач.

use crate::config::log;
use crate::sys::wide;
use crate::tray::{emit, Event};
use std::cell::{Cell, RefCell};
use std::ptr::null;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP,
    THUMBBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows_sys::Win32::Foundation::{HWND as RawHwnd, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, RegisterWindowMessageW, ICONINFO, SM_CXSMICON, WM_COMMAND,
};

const PREV: u32 = 1;
const PLAY: u32 = 2;
const NEXT: u32 = 3;
const LIKE: u32 = 4;

#[derive(Clone, Copy, PartialEq)]
struct State {
    ready: bool,
    has_track: bool,
    playing: bool,
    liked: bool,
}

#[derive(Clone, Copy)]
enum Glyph {
    Prev,
    Play,
    Pause,
    Next,
    Like,
    Liked,
}

struct Bar {
    list: ITaskbarList3,
    hwnd: RawHwnd,
    /// Windows шлёт его, когда у окна появляется кнопка на панели задач: и после трея тоже.
    button_created: u32,
    /// В порядке `Glyph`.
    icons: [HICON; 6],
    added: Cell<bool>,
    retry_at: Cell<Instant>,
    state: State,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

impl Glyph {
    /// Закрашена ли точка: координаты от 0 до 1.
    fn covers(self, x: f32, y: f32) -> bool {
        let triangle = |left: f32, right: f32| x >= left && (y - 0.5).abs() <= 0.34 * (right - x) / (right - left);
        let bar = |left: f32, right: f32| x >= left && x <= right && (y - 0.5).abs() <= 0.32;
        match self {
            Glyph::Play => triangle(0.26, 0.84),
            Glyph::Pause => bar(0.24, 0.41) || bar(0.59, 0.76),
            Glyph::Next => triangle(0.18, 0.7) || bar(0.7, 0.82),
            Glyph::Prev => Glyph::Next.covers(1.0 - x, y),
            Glyph::Like | Glyph::Liked => {
                let x = (x - 0.5) * 2.4;
                let y = (0.50 - y) * 2.4;
                let r = x * x + y * y - 1.0;
                let outer = r * r * r - x * x * y * y * y <= 0.0;
                if matches!(self, Glyph::Liked) {
                    outer
                } else {
                    let (x, y) = (x * 1.42, y * 1.42);
                    let r = x * x + y * y - 1.0;
                    outer && r * r * r - x * x * y * y * y > 0.0
                }
            }
        }
    }

    fn icon(self, size: i32, ink: u8) -> HICON {
        let svg: &[u8] = match self {
            Self::Prev => include_bytes!("../ui/fontawesome/backward-step.svg"),
            Self::Play => include_bytes!("../ui/fontawesome/play.svg"),
            Self::Pause => include_bytes!("../ui/fontawesome/pause.svg"),
            Self::Next => include_bytes!("../ui/fontawesome/forward-step.svg"),
            Self::Like => include_bytes!("../ui/player-icons/not_liked.svg"),
            Self::Liked => include_bytes!("../ui/player-icons/liked.svg"),
        };
        let raster = slint::Image::load_from_svg_data(svg)
            .ok()
            .and_then(|image| image.to_rgba8())
            .and_then(|image| image::RgbaImage::from_raw(image.width(), image.height(), image.as_bytes().to_vec()));
        let scaled = raster.map(|image| {
            image::DynamicImage::ImageRgba8(image)
                .resize((size - 3) as u32, (size - 3) as u32, image::imageops::FilterType::Lanczos3)
                .to_rgba8()
        });
        const SUB: i32 = 4;
        let at = |p: i32, s: i32| (p as f32 + (s as f32 + 0.5) / SUB as f32) / size as f32;
        let mut bgra = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                let alpha = if let Some(img) = &scaled {
                    let ix = x - (size - img.width() as i32) / 2;
                    let iy = y - (size - img.height() as i32) / 2;
                    img.get_pixel_checked(ix as u32, iy as u32).map_or(0, |p| p[3])
                } else {
                    let hits = (0..SUB * SUB).filter(|s| self.covers(at(x, s % SUB), at(y, s / SUB))).count();
                    (hits * 255 / (SUB * SUB) as usize) as u8
                };
                let premultiplied = ((u16::from(ink) * u16::from(alpha) + 127) / 255) as u8;
                bgra.extend([premultiplied, premultiplied, premultiplied, alpha]);
            }
        }
        unsafe {
            let color = CreateBitmap(size, size, 1, 32, bgra.as_ptr() as _);
            let mask = CreateBitmap(size, size, 1, 1, null());
            let icon =
                CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
            DeleteObject(color);
            DeleteObject(mask);
            HICON(icon)
        }
    }
}

impl Bar {
    fn buttons(&self) -> [THUMBBUTTON; 4] {
        let State { ready, has_track, playing, liked } = self.state;
        let play = if playing { (Glyph::Pause, "Пауза") } else { (Glyph::Play, "Воспроизведение") };
        let like =
            if liked { (Glyph::Liked, "Убрать лайк") } else { (Glyph::Like, "Поставить лайк") };
        [
            (PREV, (Glyph::Prev, "Предыдущая песня")),
            (PLAY, play),
            (NEXT, (Glyph::Next, "Следующая песня")),
            (LIKE, like),
        ]
        .map(|(id, (glyph, tip))| {
            let mut b = THUMBBUTTON {
                dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                iId: id,
                hIcon: self.icons[glyph as usize],
                dwFlags: if has_track || (id == PLAY && ready) { THBF_ENABLED } else { THBF_DISABLED },
                ..Default::default()
            };
            for (d, s) in b.szTip.iter_mut().zip(wide(&crate::i18n::tr(tip)).into_iter().take(259)) {
                *d = s;
            }
            b
        })
    }

    fn add(&self) {
        let result = unsafe { self.list.ThumbBarAddButtons(HWND(self.hwnd), &self.buttons()) };
        self.added.set(result.is_ok());
        self.retry_at.set(Instant::now() + Duration::from_secs(2));
        if let Err(e) = result {
            log(format!("кнопки на панели задач: {e}"));
        } else {
            log("кнопки миниатюры панели задач готовы");
        }
    }
}

fn install(hwnd: RawHwnd, state: State) -> windows::core::Result<Bar> {
    unsafe {
        let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        list.HrInit()?;
        let size = GetSystemMetrics(SM_CXSMICON);
        let ink = if crate::sys::taskbar_light_theme() { 0x1a } else { 0xff };
        let icons =
            [Glyph::Prev, Glyph::Play, Glyph::Pause, Glyph::Next, Glyph::Like, Glyph::Liked].map(|g| g.icon(size, ink));
        let button_created = RegisterWindowMessageW(wide("TaskbarButtonCreated").as_ptr());
        SetWindowSubclass(hwnd, Some(proc), 1, 0);
        Ok(Bar {
            list,
            hwnd,
            button_created,
            icons,
            state,
            added: Cell::new(false),
            retry_at: Cell::new(Instant::now()),
        })
    }
}

/// Показать состояние плеера на кнопках. Первый вызов с готовым окном их создаёт.
pub fn update(window: &slint::Window, ready: bool, has_track: bool, playing: bool, liked: bool) {
    let hwnd = crate::sys::raw_handle(window);
    if hwnd.is_null() {
        return;
    }
    let state = State { ready, has_track, playing, liked };
    BAR.with(|b| {
        let mut b = b.borrow_mut();
        match b.as_mut().filter(|b| b.hwnd == hwnd) {
            Some(bar) => {
                let changed = bar.state != state;
                bar.state = state;
                if !bar.added.get() && Instant::now() >= bar.retry_at.get() {
                    bar.add();
                } else if bar.added.get() && changed {
                    let _ = unsafe { bar.list.ThumbBarUpdateButtons(HWND(hwnd), &bar.buttons()) };
                }
            }
            None => match install(hwnd, state) {
                Ok(bar) => {
                    bar.add();
                    *b = Some(bar);
                }
                Err(e) => log(format!("кнопки на панели задач: {e}")),
            },
        }
    });
}

unsafe extern "system" fn proc(hwnd: RawHwnd, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_COMMAND && (wp >> 16) as u32 & 0xffff == THBN_CLICKED {
        match wp as u32 & 0xffff {
            PREV => emit(Event::Prev),
            PLAY => emit(Event::PlayPause),
            NEXT => emit(Event::Next),
            LIKE => emit(Event::Like),
            _ => {}
        }
        return 0;
    }
    // Панель задач может прислать сообщение, пока `update` ждёт её ответа.
    BAR.with(|b| {
        if let Some(bar) = b.try_borrow().ok().as_ref().and_then(|b| b.as_ref()).filter(|b| b.button_created == msg) {
            bar.added.set(false);
            bar.retry_at.set(Instant::now());
        }
    });
    DefSubclassProc(hwnd, msg, wp, lp)
}
