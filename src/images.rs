//! Обложки: загрузка и декодирование в фоне, кэш в UI-потоке с бюджетом по байтам.
//! Последний запрос обслуживается первым — при прокрутке видимые обложки приходят раньше.

use crate::config::log;
use reqwest::blocking::Client;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Бюджет кэша (не меньше полутора экранов обложек) и размер, до которого он ужимается после ухода со страницы.
/// В лёгком режиме вдвое меньше: обложки чаще качаются заново, зато памяти меньше.
const BUDGET: [usize; 2] = [16 << 20, 8 << 20];
const TRIMMED: [usize; 2] = [10 << 20, 4 << 20];
const WORKERS: usize = 4;
/// Сколько запросов `Ask::Shown` ждёт в очереди: при быстрой прокрутке старые снимаются.
const QUEUED: usize = 128;

/// Когда запрос можно снять с очереди.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ask {
    Never,
    /// При уходе со страницы.
    Page,
    /// И при прокрутке: строка спросит обложку снова, когда вернётся на экран.
    Shown,
}

struct ImageRequest {
    cache_key: String,
    pixels: u32,
    cancellation: Ask,
}

type Queue = Arc<(Mutex<Vec<ImageRequest>>, Condvar)>;
type Waiter = Box<dyn FnOnce(&Image)>;

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

#[derive(Default)]
struct Inner {
    cache: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    waiting: HashMap<String, Vec<Waiter>>,
}

#[derive(Clone)]
pub struct Images {
    inner: Rc<RefCell<Inner>>,
    queue: Queue,
    lite: Rc<Cell<bool>>,
    /// Сколько байт занял бы весь экран обложек.
    screen: Rc<Cell<usize>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Images>> = const { RefCell::new(None) };
}

fn decode(bytes: &[u8], px: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut img = image::load_from_memory(bytes).ok()?.to_rgba8();
    if img.width() > px || img.height() > px {
        let (w, h) = if img.width() >= img.height() {
            (px, (px as u64 * img.height() as u64 / img.width() as u64).max(1) as u32)
        } else {
            ((px as u64 * img.width() as u64 / img.height() as u64).max(1) as u32, px)
        };
        img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
    }
    Some(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

fn worker(http: Client, queue: Queue) {
    loop {
        let request = {
            let (pending, ready) = &*queue;
            let mut pending = pending.lock().unwrap();
            while pending.is_empty() {
                pending = ready.wait(pending).unwrap();
            }
            pending.pop().unwrap()
        };
        let ImageRequest { cache_key, pixels, .. } = request;
        let url = cache_key.rsplit_once('#').map_or(cache_key.as_str(), |(url, _)| url);
        let pixels = http
            .get(url)
            .send()
            .and_then(|response| response.error_for_status())
            .and_then(|response| response.bytes())
            .map_err(|error| log(format!("обложка {cache_key}: {}", crate::config::chain(&error))))
            .ok()
            .and_then(|bytes| decode(&bytes, pixels));
        let _ = slint::invoke_from_event_loop(move || {
            CURRENT.with(|current| {
                if let Some(images) = current.borrow().as_ref() {
                    images.done(cache_key, pixels);
                }
            })
        });
    }
}

impl Images {
    pub fn new(lite: bool) -> Images {
        let http = Client::builder().timeout(Duration::from_secs(30)).build().expect("http client");
        let queue: Queue = Default::default();
        for i in 0..WORKERS {
            let (http, queue) = (http.clone(), queue.clone());
            std::thread::Builder::new().name(format!("img{i}")).spawn(move || worker(http, queue)).expect("img thread");
        }
        let images =
            Images { inner: Default::default(), queue, lite: Rc::new(Cell::new(lite)), screen: Default::default() };
        CURRENT.with(|c| *c.borrow_mut() = Some(images.clone()));
        images
    }

    /// Картинка, если она уже в кэше.
    pub fn cached(&self, url: &str, px: u32) -> Option<Image> {
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        let e = inner.cache.get_mut(&format!("{url}#{px}"))?;
        e.tick = tick;
        Some(e.image.clone())
    }

    /// `px` — сторона в физических пикселях. Колбэк вызывается сразу, если картинка уже в кэше.
    pub fn get(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Never, f)
    }

    /// То же, но запрос снимается `cancel_pending`, если до него не дошла очередь.
    pub fn get_cancellable(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Page, f)
    }

    /// Обложка строки на экране: снимается и при быстрой прокрутке.
    pub fn get_shown(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Shown, f)
    }

    fn request(&self, url: &str, px: u32, ask: Ask, f: impl FnOnce(&Image) + 'static) {
        if url.trim_start_matches("https://").is_empty() {
            return;
        }
        // Один адрес в разных размерах — разные записи: картинка декодируется точно под место.
        let key = format!("{url}#{px}");
        let url = key.as_str();
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(e) = inner.cache.get_mut(url) {
            e.tick = tick;
            let image = e.image.clone();
            drop(inner);
            f(&image);
            return;
        }
        let first = !inner.waiting.contains_key(url);
        inner.waiting.entry(url.to_string()).or_default().push(Box::new(f));
        drop(inner);
        let (pending, ready) = &*self.queue;
        let mut pending = pending.lock().unwrap();
        if !first {
            if let Some(request) = pending.iter_mut().find(|request| request.cache_key == url) {
                request.cancellation = request.cancellation.min(ask);
            }
            return;
        }
        pending.push(ImageRequest { cache_key: url.to_string(), pixels: px, cancellation: ask });
        let visible_requests = pending.iter().filter(|request| request.cancellation == Ask::Shown).count();
        let old = if visible_requests > QUEUED {
            pending
                .iter()
                .position(|request| request.cancellation == Ask::Shown)
                .map(|index| pending.remove(index).cache_key)
        } else {
            None
        };
        drop(pending);
        ready.notify_one();
        if let Some(old) = old {
            self.forget(&old);
        }
    }

    // Ожидающих бросаем, когда `inner` уже свободен: их Drop может вернуться сюда.
    fn forget(&self, key: &str) {
        let waiters = self.inner.borrow_mut().waiting.remove(key);
        drop(waiters);
    }

    /// Убрать из очереди отменяемые запросы, которые ещё не начали качать (ушли со страницы).
    pub fn cancel_pending(&self) {
        let (pending, _) = &*self.queue;
        let mut pending = pending.lock().unwrap();
        let cancelled: Vec<_> = pending
            .iter()
            .filter(|request| request.cancellation != Ask::Never)
            .map(|request| request.cache_key.clone())
            .collect();
        pending.retain(|request| request.cancellation == Ask::Never);
        drop(pending);
        for key in cancelled {
            self.forget(&key);
        }
    }

    fn budget(&self) -> usize {
        BUDGET[self.lite.get() as usize].max(self.screen.get() * 3 / 2)
    }

    /// Размер окна в физических пикселях: по нему растёт бюджет, чтобы видимое не качалось заново.
    pub fn set_screen(&self, width: u32, height: u32) {
        self.screen.set(width as usize * height as usize * 4);
    }

    pub fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.bytes = 0;
    }

    /// Ушли со страницы: выкинуть самые старые обложки сверх `TRIMMED`.
    pub fn trim(&self) {
        let mut inner = self.inner.borrow_mut();
        Self::evict(&mut inner, TRIMMED[self.lite.get() as usize]);
    }

    /// Сменился режим работы: в лёгком кэш сразу ужимается до его бюджета.
    pub fn set_lite(&self, lite: bool) {
        self.lite.set(lite);
        let mut inner = self.inner.borrow_mut();
        Self::evict(&mut inner, self.budget());
    }

    fn evict(inner: &mut Inner, limit: usize) {
        while inner.bytes > limit && inner.cache.len() > 1 {
            let oldest = inner.cache.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()).unwrap();
            let e = inner.cache.remove(&oldest).unwrap();
            inner.bytes -= e.bytes;
        }
    }

    fn done(&self, url: String, buf: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let mut inner = self.inner.borrow_mut();
        let waiters = inner.waiting.remove(&url).unwrap_or_default();
        let Some(buf) = buf else { return };
        let bytes = buf.as_bytes().len();
        let image = Image::from_rgba8(buf);
        inner.tick += 1;
        let tick = inner.tick;
        inner.bytes += bytes;
        inner.cache.insert(url, Entry { image: image.clone(), bytes, tick });
        Self::evict(&mut inner, self.budget());
        drop(inner);
        for w in waiters {
            w(&image);
        }
    }
}
