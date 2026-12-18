//! Recovery words stay in the isolated signer. No edit controls, clipboard,
//! window titles, IPC or persistent strings contain the phrase.
use anyhow::{bail, ensure, Result};
use std::ptr::{null, null_mut};
use zeroize::{Zeroize, Zeroizing};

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
#[link(name = "gdi32")]
extern "system" {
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
struct Window {
    h: Handle,
    font: Handle,
    name: Vec<u16>,
    instance: Handle,
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if !self.h.is_null() {
                DestroyWindow(self.h);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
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
                background: 6usize as _,
                menu: null(),
                name: name.as_ptr(),
            };
            ensure!(
                RegisterClassW(&class) != 0,
                "cannot register recovery window"
            );
            let mut win = Self {
                h: null_mut(),
                font: null_mut(),
                name,
                instance,
            };
            win.h = CreateWindowExW(
                0,
                win.name.as_ptr(),
                wide("Acode — UCA digital identity").as_ptr(),
                0x00c80000,
                ((GetSystemMetrics(0) - 640) / 2).max(0),
                ((GetSystemMetrics(1) - 458) / 2).max(0),
                640,
                458,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            );
            ensure!(
                !win.h.is_null() && SetWindowDisplayAffinity(win.h, 0x11) != 0,
                "protected window unavailable"
            );
            win.font = CreateFontW(
                -18,
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            ensure!(!win.font.is_null(), "recovery font unavailable");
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
impl Step<'_> {
    fn draw(&self, win: &Window, input: &str, error: bool) -> Result<()> {
        unsafe {
            let mut paint: Paint = std::mem::zeroed();
            let dc = BeginPaint(win.h, &mut paint);
            ensure!(!dc.is_null(), "recovery display unavailable");
            let prev = SelectObject(dc, win.font);
            let mut ok = true;
            let mut draw = |x, y, s: &str| {
                let chars = Zeroizing::new(s.encode_utf16().collect::<Vec<_>>());
                ok &= TextOutW(dc, x, y, chars.as_ptr(), chars.len() as i32) != 0;
            };
            let title = match self {
                Self::Show(_) => "Write down these 24 recovery words in order.",
                Self::Check(..) => "Confirm your backup. Type the four requested words in order.",
                Self::Restore => "Recover your UCA. Type all 24 English words in order.",
            };
            draw(24, 18, title);
            draw(
                24,
                48,
                if matches!(self, Self::Show(_)) {
                    "Keep this backup offline. Never share it or take a photo."
                } else {
                    "Separate words with spaces. Press Backspace to correct a word."
                },
            );
            let mut parts = input.split(' ');
            for i in 0..24 {
                let (index, word) = match self {
                    Self::Show(words) => (i, words[i]),
                    Self::Check(_, indices) if i < 4 => (indices[i], parts.next().unwrap_or("")),
                    Self::Check(..) => break,
                    Self::Restore => (i, parts.next().unwrap_or("")),
                };
                let x = 24 + (i % 4) as i32 * 147;
                let y = 98 + (i / 4) as i32 * 40;
                SetTextColor(dc, 0x746f69);
                draw(x, y, &format!("{:02}", index + 1));
                SetTextColor(dc, 0x242221);
                if !word.is_empty() {
                    draw(x + 27, y, word);
                } else {
                    draw(x + 27, y, "________");
                }
            }
            if error {
                SetTextColor(dc, 0x2525ad);
                draw(24, 342, "Check the requested words and try again.");
            }
            SetTextColor(dc, 0xc66409);
            draw(
                24,
                376,
                if matches!(self, Self::Show(_)) {
                    "Enter   I wrote them down"
                } else {
                    "Enter   Confirm"
                },
            );
            draw(480, 376, "Esc   Cancel");
            SelectObject(dc, prev);
            EndPaint(win.h, &paint);
            ensure!(ok, "recovery display failed");
            Ok(())
        }
    }
}
fn run(mut step: Step<'_>) -> Result<Zeroizing<String>> {
    let win = Window::open()?;
    let mut input = Zeroizing::new(String::with_capacity(24 * 9));
    let mut error = false;
    let mut painted = false;
    unsafe {
        loop {
            let mut m: Msg = std::mem::zeroed();
            ensure!(
                GetMessageW(&mut m, null_mut(), 0, 0) > 0 && IsWindow(win.h) != 0,
                "recovery closed"
            );
            match m.id {
                0x000f if m.hwnd == win.h => {
                    step.draw(&win, &input, error)?;
                    painted = true;
                    continue;
                }
                0x0010 => bail!("recovery cancelled"),
                0x0102 if m.hwnd == win.h && painted => {
                    let c = m.w;
                    match c {
                        27 => bail!("recovery cancelled"),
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
                                painted = false;
                            }
                            Step::Check(words, indices) => {
                                if input
                                    .split_ascii_whitespace()
                                    .eq(indices.iter().map(|i| words[*i]))
                                {
                                    return Ok(input);
                                }
                                input.zeroize();
                                error = true;
                            }
                            Step::Restore => {
                                if input.split_ascii_whitespace().count() == 24 {
                                    if input.ends_with(' ') {
                                        input.pop();
                                    }
                                    return Ok(input);
                                }
                                error = true;
                            }
                        },
                        _ if matches!(step, Step::Show(_)) => continue,
                        8 => {
                            input.pop();
                            error = false;
                        }
                        32 if !input.is_empty()
                            && !input.ends_with(' ')
                            && input.split(' ').count()
                                < if matches!(step, Step::Restore) { 24 } else { 4 } =>
                        {
                            input.push(' ')
                        }
                        65..=90 | 97..=122 if input.rsplit(' ').next().unwrap_or("").len() < 8 => {
                            input.push((c as u8).to_ascii_lowercase() as char);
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
pub fn confirm_backup(words: &[&str]) -> Result<()> {
    ensure!(words.len() == 24, "expected 24 recovery words");
    run(Step::Show(words))?;
    Ok(())
}
pub fn read_phrase() -> Result<Zeroizing<String>> {
    run(Step::Restore)
}
