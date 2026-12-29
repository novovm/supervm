//! Recovery words stay in the isolated signer. No edit controls, clipboard,
//! window titles, IPC or persistent strings contain the phrase.
use anyhow::{bail, ensure, Result};
use std::ptr::{null, null_mut};
use zeroize::Zeroizing;

type Handle = *mut std::ffi::c_void;
#[repr(C)]
struct Msg {
    hwnd: Handle,
    id: u32,
    w: usize,
    l: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}
#[repr(C)]
struct Paint {
    dc: Handle,
    erase: i32,
    rect: [i32; 4],
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}
#[repr(C)]
struct Class {
    style: u32,
    proc: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}
#[link(name = "user32")]
extern "system" {
    fn SendMessageW(h: Handle, id: u32, w: usize, l: isize) -> isize;
    fn GetKeyState(key: i32) -> i16;
    fn MessageBoxW(window: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
    fn GetMessagePos() -> u32;
    fn SetWindowPos(
        h: Handle,
        after: Handle,
        x: i32,
        y: i32,
        w: i32,
        height: i32,
        flags: u32,
    ) -> i32;
    fn GetClientRect(h: Handle, rect: *mut i32) -> i32;
    fn SetCapture(h: Handle) -> Handle;
    fn GetCapture() -> Handle;
    fn ReleaseCapture() -> i32;
    fn RegisterClassW(class: *const Class) -> u16;
    fn UnregisterClassW(name: *const u16, instance: Handle) -> i32;
    fn DefWindowProcW(h: Handle, id: u32, w: usize, l: isize) -> isize;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: Handle,
    ) -> Handle;
    fn DestroyWindow(h: Handle) -> i32;
    fn IsWindow(h: Handle) -> i32;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetWindowDisplayAffinity(h: Handle, affinity: u32) -> i32;
    fn ShowWindow(h: Handle, cmd: i32) -> i32;
    fn SetForegroundWindow(h: Handle) -> i32;
    fn GetMessageW(msg: *mut Msg, h: Handle, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn BeginPaint(h: Handle, p: *mut Paint) -> Handle;
    fn EndPaint(h: Handle, p: *const Paint) -> i32;
    fn InvalidateRect(h: Handle, rect: *const i32, erase: i32) -> i32;
}
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(h: Handle, attribute: u32, value: *const i32, size: u32) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn RectVisible(dc: Handle, rect: *const i32) -> i32;
    fn SetDIBitsToDevice(
        dc: Handle,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        sx: i32,
        sy: i32,
        start: u32,
        lines: u32,
        bits: *const u32,
        info: *const u32,
        usage: u32,
    ) -> i32;
    fn GetTextExtentPoint32W(dc: Handle, text: *const u16, len: i32, size: *mut i32) -> i32;
    fn TextOutW(dc: Handle, x: i32, y: i32, text: *const u16, len: i32) -> i32;
    fn SetTextColor(dc: Handle, color: u32) -> u32;
    fn SelectObject(dc: Handle, obj: Handle) -> Handle;
    fn DeleteObject(obj: Handle) -> i32;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        name: *const u16,
    ) -> Handle;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(provider: Handle, buffer: *mut u8, len: u32, flags: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
// COLORREF channels are BGR. Only blend public UI colors, never sample the window.
fn blend(bg: u32, fg: u32, alpha: f32) -> u32 {
    [0, 8, 16].into_iter().fold(0, |out, shift| {
        let a = ((bg >> shift) & 255) as f32;
        let b = ((fg >> shift) & 255) as f32;
        out | (((a + (b - a) * alpha).round() as u32) << shift)
    })
}

// Build only the public background. Text is drawn separately on the protected DC.
fn panel_pixels(w: usize, h: usize, diameter: usize, color: u32, under: u32) -> Vec<u32> {
    let dib = |c: u32| c.swap_bytes() >> 8;
    let mut pixels = vec![dib(color); w * h];
    let radius = diameter.min(w).min(h) / 2;
    for y in 0..radius {
        for x in 0..radius {
            // Sample one quadrant at subpixel centers, then reflect the final color.
            let mut covered = 0;
            for sy in 0..8 {
                let dy = (radius - y) * 16 - 1 - 2 * sy;
                for sx in 0..8 {
                    let dx = (radius - x) * 16 - 1 - 2 * sx;
                    covered += usize::from(dx * dx + dy * dy <= (radius * 16).pow(2));
                }
            }
            let pixel = dib(blend(under, color, covered as f32 / 64.0));
            for row in [y, h - 1 - y] {
                pixels[row * w + x] = pixel;
                pixels[row * w + w - 1 - x] = pixel;
            }
        }
    }
    pixels
}
struct Window {
    dark: bool,
    h: Handle,
    font: Handle,
    heading: Handle,
    label: Handle,
    name: Vec<u16>,
    instance: Handle,
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if !self.h.is_null() {
                DestroyWindow(self.h);
            }
            for font in [self.font, self.heading, self.label] {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
            UnregisterClassW(self.name.as_ptr(), self.instance);
        }
    }
}

impl Window {
    fn open() -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(null());
            let name = wide("AcodeUcaCustody");
            let class = Class {
                style: 0,
                proc: DefWindowProcW,
                class_extra: 0,
                window_extra: 0,
                instance,
                icon: null_mut(),
                cursor: LoadCursorW(null_mut(), 32512usize as _),
                background: null_mut(),
                menu: null(),
                name: name.as_ptr(),
            };
            ensure!(
                RegisterClassW(&class) != 0,
                "cannot register recovery window"
            );
            let mut win = Self {
                dark: std::env::var("ACODE_UCA_APPEARANCE").as_deref() != Ok("light"),
                h: null_mut(),
                font: null_mut(),
                heading: null_mut(),
                label: null_mut(),
                name,
                instance,
            };
            win.h = CreateWindowExW(
                0,
                win.name.as_ptr(),
                wide("Acode — UCA digital identity").as_ptr(),
                0x80000000, // WS_POPUP: the protected surface draws its own header.
                ((GetSystemMetrics(0) - 648) / 2).max(0),
                ((GetSystemMetrics(1) - 468) / 2).max(0),
                648,
                468,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            );
            ensure!(
                !win.h.is_null() && SetWindowDisplayAffinity(win.h, 0x11) != 0,
                "protected window unavailable"
            );
            let font = |size, weight| {
                CreateFontW(
                    size,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    wide("Segoe UI").as_ptr(),
                )
            };
            win.font = font(-16, 400);
            win.heading = font(-24, 600);
            win.label = font(-15, 600);
            ensure!(
                !win.font.is_null() && !win.heading.is_null() && !win.label.is_null(),
                "recovery font unavailable"
            );
            let dark = i32::from(win.dark);
            DwmSetWindowAttribute(win.h, 20, &dark, 4);
            DwmSetWindowAttribute(win.h, 33, &2, 4);
            ShowWindow(win.h, 1);
            ShowWindow(win.h, 5);
            SetForegroundWindow(win.h);
            InvalidateRect(win.h, null(), 1);
            Ok(win)
        }
    }
}

enum Step<'a> {
    Show(&'a [&'a str]),
    Check(&'a [&'a str], [usize; 4]),
    Restore,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Header,
    Regenerate,
    Continue,
}
impl Action {
    fn bounds(self) -> [i32; 4] {
        match self {
            Self::Header => [592, 12, 628, 48],
            Self::Regenerate => [24, 402, 226, 444],
            Self::Continue => [288, 402, 624, 444],
        }
    }
    fn hit(point: isize) -> Option<Self> {
        let x = point as i16 as i32;
        let y = (point >> 16) as i16 as i32;
        [Self::Header, Self::Regenerate, Self::Continue]
            .into_iter()
            .find(|a| {
                let [l, t, r, b] = a.bounds();
                x >= l && x < r && y >= t && y < b
            })
    }
}

#[derive(Default)]
struct Buttons {
    replacing: bool,
    pressed: Option<Action>,
    focus: Option<Action>,
}
impl Buttons {
    fn release(&mut self, hit: Option<Action>) -> Option<Action> {
        self.pressed.take().filter(|a| Some(*a) == hit)
    }
}

struct Fields {
    words: [Zeroizing<String>; 24],
    active: usize,
}
impl Fields {
    fn new() -> Self {
        Self {
            words: std::array::from_fn(|_| Zeroizing::new(String::with_capacity(8))),
            active: 0,
        }
    }
    fn edit(&mut self, c: usize, count: usize) -> bool {
        match c {
            8 => {
                if self.words[self.active].is_empty() {
                    self.active = self.active.saturating_sub(1);
                } else {
                    self.words[self.active].pop();
                }
            }
            32 if self.active + 1 < count && !self.words[self.active].is_empty() => {
                self.active += 1
            }
            65..=90 | 97..=122 if self.words[self.active].len() < 8 => {
                self.words[self.active].push((c as u8).to_ascii_lowercase() as char);
            }
            _ => return false,
        }
        true
    }
}

impl Step<'_> {
    fn field_count(&self) -> usize {
        match self {
            Self::Show(_) => 0,
            Self::Check(..) => 4,
            Self::Restore => 24,
        }
    }
    fn field_at(&self, point: isize) -> Option<usize> {
        let x = point as i16 as i32 - 24;
        let y = (point >> 16) as i16 as i32 - 92;
        if !(0..608).contains(&x) || y < 0 || x % 152 >= 144 || y % 44 >= 36 {
            return None;
        }
        let index = (y / 44 * 4 + x / 152) as usize;
        (index < self.field_count()).then_some(index)
    }
    fn footer_shift(&self) -> i32 {
        if matches!(self, Self::Check(..)) {
            220
        } else {
            0
        }
    }
    fn hit(&self, point: isize) -> Option<Action> {
        if matches!(self, Self::Check(..)) {
            let x = point as i16;
            let y = (point >> 16) as i16;
            if (16..52).contains(&x) && (12..48).contains(&y) {
                return Some(Action::Header);
            }
        } else if Action::hit(point) == Some(Action::Header) {
            return Some(Action::Header);
        }
        Action::hit(point.wrapping_add((self.footer_shift() as isize) << 16)).filter(|a| {
            *a != Action::Header && (*a != Action::Regenerate || matches!(self, Self::Show(_)))
        })
    }

    fn draw(&self, win: &Window, fields: &Fields, error: bool, buttons: &Buttons) -> Result<()> {
        unsafe {
            let mut paint: Paint = std::mem::zeroed();
            let dc = BeginPaint(win.h, &mut paint);
            ensure!(!dc.is_null(), "recovery display unavailable");
            let prev = SelectObject(dc, win.font);
            SetBkMode(dc, 1);
            let mut ok = true;
            let mut draw = |x, y, font, color, s: &str| {
                SelectObject(dc, font);
                SetTextColor(dc, color);
                let chars = Zeroizing::new(s.encode_utf16().collect::<Vec<_>>());
                ok &= TextOutW(dc, x, y, chars.as_ptr(), chars.len() as i32) != 0;
            };
            let (surface, card, ink, muted, active, secondary, pressed) = if win.dark {
                (
                    0x191919, 0x303030, 0xf2f2f2, 0xb5b5b5, 0x513821, 0x343434, 0x484848,
                )
            } else {
                (
                    0xffffff, 0xf7f5f3, 0x262321, 0x645d56, 0xffeddb, 0xf2efed, 0xdedbd8,
                )
            };
            let panel = |[l, t, r, b]: [i32; 4], color, diameter, under| {
                if r <= l || b <= t {
                    return false;
                }
                let (w, h) = ((r - l) as u32, (b - t) as u32);
                if RectVisible(dc, [l, t, r, b].as_ptr()) == 0 {
                    return true;
                }
                let pixels = panel_pixels(w as usize, h as usize, diameter, color, under);
                // Top-down 32-bit BI_RGB. A single blit keeps edges and fill on the same pixel grid.
                let info = [
                    40u32,
                    w,
                    (-(h as i32)) as u32,
                    (32 << 16) | 1,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ];
                SetDIBitsToDevice(
                    dc,
                    l,
                    t,
                    w,
                    h,
                    0,
                    0,
                    0,
                    h,
                    pixels.as_ptr(),
                    info.as_ptr(),
                    0,
                ) != 0
            };
            let mut rect = [0; 4];
            let mut painted =
                GetClientRect(win.h, rect.as_mut_ptr()) != 0 && panel(rect, surface, 0, surface);
            let (title, detail, primary) = match self {
                Self::Show(_) => (
                    "Back up your UCA",
                    "Write down all 24 words in order. Keep them offline and private.",
                    "I’ve saved all 24 words. Continue",
                ),
                Self::Check(..) => (
                    "Confirm your backup",
                    "Click a box and type the word with that number. Tab moves to the next box.",
                    "Confirm backup",
                ),
                Self::Restore => (
                    "Recover your UCA",
                    "Type all 24 English words in order, separated by spaces.",
                    "Recover identity",
                ),
            };
            draw(
                if matches!(self, Self::Check(..)) {
                    64
                } else {
                    24
                },
                16,
                win.heading,
                ink,
                title,
            );
            draw(24, 54, win.font, muted, detail);

            for i in 0..24 {
                let (index, word) = match self {
                    Self::Show(words) => (i, words[i]),
                    Self::Check(_, indices) if i < 4 => (indices[i], fields.words[i].as_str()),
                    Self::Check(..) => break,
                    Self::Restore => (i, fields.words[i].as_str()),
                };
                let x = 24 + (i % 4) as i32 * 152;
                let y = 92 + (i / 4) as i32 * 44;
                let current =
                    i < self.field_count() && i == fields.active && buttons.focus.is_none();
                painted &= panel(
                    [x, y, x + 144, y + 36],
                    if current { active } else { card },
                    16,
                    surface,
                );
                draw(
                    x + 10,
                    y + 8,
                    win.label,
                    muted,
                    &format!("{:02}", index + 1),
                );
                if !word.is_empty() {
                    draw(x + 40, y + 7, win.font, ink, word);
                } else if current {
                    draw(x + 40, y + 7, win.font, ink, "|");
                }
            }
            let hint = if buttons.replacing {
                "Replace all 24 words? Discard your old list and write down the new one."
            } else if error {
                "Check the requested words and try again."
            } else if matches!(self, Self::Show(_)) {
                "Next, you’ll confirm four words. Never share or photograph this list."
            } else {
                "Use Backspace to correct a word."
            };
            draw(
                24,
                364 - self.footer_shift(),
                win.font,
                if error || buttons.replacing {
                    if win.dark {
                        0x86baff
                    } else {
                        0x2424ac
                    }
                } else {
                    muted
                },
                hint,
            );
            for action in [Action::Header, Action::Regenerate, Action::Continue] {
                if action == Action::Regenerate && !matches!(self, Self::Show(_)) {
                    continue;
                }
                let mut bounds = if action == Action::Header && matches!(self, Self::Check(..)) {
                    [16, 12, 52, 48]
                } else {
                    action.bounds()
                };
                if action != Action::Header {
                    bounds[1] -= self.footer_shift();
                    bounds[3] -= self.footer_shift();
                }
                let [l, t, r, b] = bounds;
                if buttons.focus == Some(action) {
                    painted &= panel([l - 3, t - 3, r + 3, b + 3], 0xeda95b, 22, surface);
                }
                let down = buttons.pressed == Some(action);
                let (bg, fg, text) = match action {
                    Action::Header => (
                        if down { pressed } else { surface },
                        ink,
                        if matches!(self, Self::Check(..)) {
                            "←"
                        } else {
                            "×"
                        },
                    ),
                    Action::Regenerate => (
                        if down { pressed } else { secondary },
                        ink,
                        if buttons.replacing {
                            "Keep current words"
                        } else {
                            "Generate new words"
                        },
                    ),
                    Action::Continue => (
                        if down { 0x984c00 } else { 0xc26200 },
                        0xffffff,
                        if buttons.replacing {
                            "Replace all 24 words"
                        } else {
                            primary
                        },
                    ),
                };
                painted &= panel(
                    bounds,
                    bg,
                    20,
                    if buttons.focus == Some(action) {
                        0xeda95b
                    } else {
                        surface
                    },
                );
                SelectObject(dc, win.label);
                let mut size = [0i32; 2];
                let caption = wide(text);
                painted &= GetTextExtentPoint32W(
                    dc,
                    caption.as_ptr(),
                    caption.len() as i32 - 1,
                    size.as_mut_ptr(),
                ) != 0;
                draw(
                    (l + r - size[0]) / 2,
                    (t + b - size[1]) / 2,
                    win.label,
                    fg,
                    text,
                );
            }
            SelectObject(dc, prev);
            EndPaint(win.h, &paint);
            ensure!(ok && painted, "recovery display failed");
            Ok(())
        }
    }
}
fn run(mut step: Step<'_>) -> Result<Option<Zeroizing<String>>> {
    let win = Window::open()?;
    let mut fields = Fields::new();
    let mut error = false;
    let mut painted = false;
    let mut buttons = Buttons::default();
    unsafe {
        loop {
            let mut m: Msg = std::mem::zeroed();
            ensure!(
                GetMessageW(&mut m, null_mut(), 0, 0) > 0 && IsWindow(win.h) != 0,
                "recovery closed"
            );
            if m.hwnd == win.h && painted {
                match m.id {
                    0x0201 => {
                        // WM_LBUTTONDOWN
                        if let Some(index) = step.field_at(m.l) {
                            fields.active = index;
                            buttons = Buttons::default();
                            InvalidateRect(win.h, null(), 0);
                            continue;
                        }
                        buttons.pressed = step.hit(m.l);
                        if buttons.pressed.is_none() && (0..48).contains(&((m.l >> 16) as i16)) {
                            ReleaseCapture();
                            SendMessageW(win.h, 0x00a1, 2, GetMessagePos() as isize);
                            continue;
                        }
                        buttons.focus = None;
                        if buttons.pressed.is_some() {
                            SetCapture(win.h);
                        }
                        InvalidateRect(win.h, null(), 0);
                        continue;
                    }
                    0x0202 => {
                        let hit = if GetCapture() == win.h {
                            ReleaseCapture();
                            step.hit(m.l)
                        } else {
                            None
                        };
                        InvalidateRect(win.h, null(), 0);
                        match buttons.release(hit) {
                            Some(Action::Regenerate) => {
                                buttons.replacing = !buttons.replacing;
                                continue;
                            }
                            Some(Action::Continue) if buttons.replacing => return Ok(None),
                            Some(Action::Header) => {
                                m.id = 0x0102;
                                m.w = 27;
                                m.l = 0;
                            }
                            Some(Action::Continue) => {
                                m.id = 0x0102;
                                m.w = 13;
                                m.l = 0;
                            }
                            None => continue,
                        }
                    }
                    0x0102 if m.w == 9 => {
                        if step.field_count() > 0 {
                            let n = step.field_count();
                            let pos = match buttons.focus {
                                Some(Action::Continue) => n,
                                Some(Action::Header) => n + 1,
                                _ => fields.active,
                            };
                            let next = if GetKeyState(16) < 0 {
                                (pos + n + 1) % (n + 2)
                            } else {
                                (pos + 1) % (n + 2)
                            };
                            buttons.focus = match next {
                                i if i == n => Some(Action::Continue),
                                i if i == n + 1 => Some(Action::Header),
                                i => {
                                    fields.active = i;
                                    None
                                }
                            };
                            InvalidateRect(win.h, null(), 0);
                            continue;
                        }
                        buttons.focus = Some(match buttons.focus {
                            Some(Action::Continue) => Action::Header,
                            Some(Action::Header) if matches!(step, Step::Show(_)) => {
                                Action::Regenerate
                            }
                            _ => Action::Continue,
                        });
                        InvalidateRect(win.h, null(), 0);
                        continue;
                    }
                    0x0102 if m.w == 13 && m.l & (1 << 30) != 0 => continue,
                    0x0102 if m.w == 13 && buttons.focus == Some(Action::Regenerate) => {
                        buttons.replacing = !buttons.replacing;
                        InvalidateRect(win.h, null(), 0);
                        continue;
                    }
                    0x0102
                        if m.w == 13
                            && buttons.replacing
                            && buttons.focus != Some(Action::Header) =>
                    {
                        if buttons.focus == Some(Action::Continue) {
                            return Ok(None);
                        }
                        continue;
                    }
                    0x0102 if m.w == 13 && buttons.focus == Some(Action::Header) => {
                        m.w = 27;
                    }
                    _ => {}
                }
            }
            match m.id {
                0x000f if m.hwnd == win.h => {
                    step.draw(&win, &fields, error, &buttons)?;
                    painted = true;
                    continue;
                }
                0x0010 => bail!("recovery cancelled"),
                0x0102 if m.hwnd == win.h && painted => {
                    let c = m.w;
                    match c {
                        27 if m.l & (1 << 30) != 0 => continue,
                        27 => {
                            let Step::Check(words, _) = step else {
                                bail!("recovery cancelled")
                            };
                            step = Step::Show(words);
                            fields = Fields::new();
                            buttons = Buttons::default();
                            error = false;
                            painted = false;
                            ensure!(
                                SetWindowPos(win.h, null_mut(), 0, 0, 648, 468, 0x0006) != 0,
                                "recovery resize failed"
                            );
                        }
                        13 if m.l & (1 << 30) == 0 => match step {
                            Step::Show(words) => {
                                let mut bytes = [0u8; 4];
                                ensure!(
                                    BCryptGenRandom(null_mut(), bytes.as_mut_ptr(), 4, 2) == 0,
                                    "randomness unavailable"
                                );
                                step = Step::Check(
                                    words,
                                    std::array::from_fn(|i| 6 * i + usize::from(bytes[i] % 6)),
                                );
                                ensure!(
                                    SetWindowPos(
                                        win.h,
                                        null_mut(),
                                        0,
                                        0,
                                        648,
                                        468 - step.footer_shift(),
                                        0x0006
                                    ) != 0,
                                    "recovery resize failed"
                                );
                                buttons = Buttons::default();
                                painted = false;
                            }
                            Step::Check(words, indices) => {
                                if fields.words[..4]
                                    .iter()
                                    .map(|s| s.as_str())
                                    .eq(indices.iter().map(|i| words[*i]))
                                {
                                    return Ok(Some(Zeroizing::new(String::new())));
                                }
                                fields.active = fields.words[..4]
                                    .iter()
                                    .position(|s| s.is_empty())
                                    .unwrap_or(0);
                                buttons.focus = None;
                                error = true;
                            }
                            Step::Restore => {
                                if let Some(i) = fields.words.iter().position(|s| s.is_empty()) {
                                    fields.active = i;
                                    buttons.focus = None;
                                    error = true;
                                } else {
                                    let mut phrase = Zeroizing::new(String::with_capacity(24 * 9));
                                    for word in &fields.words {
                                        if !phrase.is_empty() {
                                            phrase.push(' ');
                                        }
                                        phrase.push_str(word);
                                    }
                                    return Ok(Some(phrase));
                                }
                            }
                        },
                        _ if matches!(step, Step::Show(_)) => continue,
                        _ if fields.edit(c, step.field_count()) => {
                            buttons.focus = None;
                            error = false;
                        }
                        _ => continue,
                    }
                    InvalidateRect(win.h, null(), 1);
                }
                _ => {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                    ensure!(IsWindow(win.h) != 0, "recovery closed");
                }
            }
        }
    }
}
pub fn confirm_upgrade(details: &str) -> bool {
    // MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2. Only an explicit Yes issues.
    let text = wide(details);
    let caption = wide("NOVOVM network upgrade");
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), caption.as_ptr(), 0x124) == 6 }
}

pub fn confirm_backup(words: &[&str]) -> Result<bool> {
    ensure!(words.len() == 24, "expected 24 recovery words");
    Ok(run(Step::Show(words))?.is_some())
}
pub fn read_phrase() -> Result<Zeroizing<String>> {
    run(Step::Restore)?.ok_or_else(|| anyhow::anyhow!("recovery cancelled"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boxes_accept_out_of_order_clicks_and_independent_edits() {
        let mut fields = Fields::new();
        let check = Step::Check(&[], [0; 4]);
        for i in [3, 1, 0, 2] {
            fields.active = check.field_at((108 << 16) | (50 + i * 152)).unwrap();
            assert!(fields.edit(97 + i as usize, 4));
        }
        assert!(fields.edit(8, 4));
        assert_eq!(
            fields.words[..4]
                .iter()
                .map(|w| w.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "", "d"]
        );
        assert_eq!(check.field_at((108 << 16) | 170), None);
        assert_eq!(check.field_at((152 << 16) | 50), None);
        assert_eq!(Step::Restore.field_at((330 << 16) | 500), Some(23));
        assert_eq!(Step::Show(&[]).field_at((108 << 16) | 50), None);
    }
    #[test]
    fn panel_edges_are_continuous_and_mirrored() {
        for (w, h, d) in [
            (144, 36, 16),
            (336, 42, 20),
            (202, 42, 20),
            (342, 48, 22),
            (36, 36, 20),
        ] {
            let pixels = panel_pixels(w, h, d, 0xff7700, 0x191919);
            assert_eq!(pixels[0], 0x191919);
            assert_eq!(pixels[w / 2], 0x0077ff);
            assert!(pixels.iter().any(|&p| p != 0x191919 && p != 0x0077ff));
            for y in 0..h {
                let row = &pixels[y * w..(y + 1) * w];
                assert!(row.iter().eq(row.iter().rev()));
                assert_eq!(row, &pixels[(h - 1 - y) * w..(h - y) * w]);
                assert!(row[..w / 2].windows(2).all(|p| p[0] & 255 <= p[1] & 255));
            }
        }
    }
    #[test]
    fn regenerate_only_before_backup() {
        let point = (420 << 16) | 190;
        assert_eq!(Step::Show(&[]).hit(point), Some(Action::Regenerate));
        assert_eq!(Step::Restore.hit(point), None);
        assert_eq!(Step::Check(&[], [0; 4]).hit((200 << 16) | 190), None);
        assert_eq!(blend(0, 0xffffff, 0.5), 0x808080);
    }
    #[test]
    fn check_buttons_follow_compact_layout() {
        let check = Step::Check(&[], [0; 4]);
        assert_eq!(check.hit((200 << 16) | 440), Some(Action::Continue));
        assert_eq!(check.hit((200 << 16) | 60), None);
        assert_eq!(check.hit((30 << 16) | 610), None);
        assert_eq!(check.hit((30 << 16) | 34), Some(Action::Header));
        assert_eq!(Step::Show(&[]).hit((30 << 16) | 610), Some(Action::Header));
        assert_eq!(check.hit((415 << 16) | 440), None);
    }
    #[test]
    fn release_requires_matching_press_inside_button() {
        for action in [Action::Header, Action::Continue] {
            let [x, y, r, b] = action.bounds();
            let point = |x: i32, y: i32| Action::hit(((y << 16) | x) as isize);
            assert_eq!(point(x, y), Some(action));
            assert_eq!(point(r - 1, b - 1), Some(action));
            assert_eq!(point(r, b), None);
            let mut buttons = Buttons {
                pressed: Some(action),
                focus: None,
                replacing: false,
            };
            assert_eq!(buttons.release(None), None);
            assert_eq!(buttons.release(Some(action)), None);
            buttons.pressed = Some(action);
            assert_eq!(buttons.release(Some(action)), Some(action));
        }
    }
}
