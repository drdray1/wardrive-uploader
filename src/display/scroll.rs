//! IS31FL3730 driver for the Pimoroni Scroll pHAT (11x5, I2C 0x74).

use super::StatusSink;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const WIDTH: usize = 11;
const HEIGHT: usize = 5;
const ADDR: u16 = 0x74;
const I2C_SLAVE: u16 = 0x0703;

pub struct ScrollDisplay {
    inner: Arc<Inner>,
}

struct Inner {
    file: Mutex<File>,
    rotate: i64,
    brightness: u8,
    state: Mutex<String>,
    progress: Mutex<f64>,
    marks: Mutex<Vec<(String, bool)>>,
    message: Mutex<String>,
    stop: AtomicBool,
}

impl ScrollDisplay {
    pub fn open(brightness: u8, rotate: i64) -> Option<Self> {
        let path = (0..8)
            .map(|n| format!("/dev/i2c-{n}"))
            .find(|path| std::path::Path::new(path).exists())?;
        let file = OpenOptions::new().read(true).write(true).open(path).ok()?;
        set_slave(&file, ADDR).ok()?;
        write_reg(&file, 0x00, 0x03).ok()?;
        let inner = Arc::new(Inner {
            file: Mutex::new(file),
            rotate,
            brightness,
            state: Mutex::new("idle".into()),
            progress: Mutex::new(0.0),
            marks: Mutex::new(Vec::new()),
            message: Mutex::new(String::new()),
            stop: AtomicBool::new(false),
        });
        let render = Arc::clone(&inner);
        thread::spawn(move || render_loop(render));
        log::info!("display backend: IS31FL3730");
        Some(Self { inner })
    }
}

impl StatusSink for ScrollDisplay {
    fn set_state(&self, state: &str, progress: Option<f64>) {
        *self.inner.state.lock().unwrap() = state.to_string();
        if let Some(progress) = progress {
            *self.inner.progress.lock().unwrap() = progress.clamp(0.0, 1.0);
        }
        log::info!("display state -> {state}");
    }

    fn set_progress(&self, progress: f64) {
        *self.inner.progress.lock().unwrap() = progress.clamp(0.0, 1.0);
    }

    fn set_result(&self, state: &str, marks: &[(String, bool)]) {
        *self.inner.state.lock().unwrap() = state.to_string();
        *self.inner.marks.lock().unwrap() = marks.to_vec();
    }

    fn set_message(&self, text: &str) {
        *self.inner.message.lock().unwrap() = text.to_string();
    }

    fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        let file = self.inner.file.lock().unwrap();
        let _ = show(&file, &[0; WIDTH]);
    }
}

fn render_loop(inner: Arc<Inner>) {
    let mut frame = 0u32;
    while !inner.stop.load(Ordering::SeqCst) {
        let state = inner.state.lock().unwrap().clone();
        let progress = *inner.progress.lock().unwrap();
        let marks = inner.marks.lock().unwrap().clone();
        let message = inner.message.lock().unwrap().clone();
        let mut cols = [0u8; WIDTH];
        let brightness = match state.as_str() {
            "idle" if message.is_empty() => (inner.brightness / 5).max(8),
            "idle" => (inner.brightness / 2).max(20),
            "none" => (inner.brightness / 4).max(8),
            "safe_remove" | "success" | "error" => inner.brightness,
            _ => inner.brightness,
        };
        match state.as_str() {
            "idle" if !message.is_empty() => scroll_text(&mut cols, &message, frame),
            "idle" => cols[((frame / 3) as usize) % WIDTH] |= 1 << 2,
            "copying" => {
                let head = ((frame / 2) as usize) % (WIDTH + 2);
                for x in [head.wrapping_sub(1), head] {
                    if x < WIDTH {
                        cols[x] |= 1 << 2;
                    }
                }
            }
            "scanning" => {
                let ring = [(4, 1), (5, 1), (6, 1), (6, 2), (6, 3), (5, 3), (4, 3), (4, 2)];
                let (x, y) = ring[((frame / 3) as usize) % ring.len()];
                cols[x] |= 1 << y;
            }
            "merging" => {
                let phase = ((frame / 5) as usize) % 4;
                for (i, x) in [3usize, 5, 7].iter().enumerate() {
                    if i < phase {
                        cols[*x] |= 1 << 2;
                    }
                }
            }
            "uploading" => {
                let lit = (progress * WIDTH as f64).round() as usize;
                for col in cols.iter_mut().take(lit.min(WIDTH)) {
                    *col = 0b1_1111;
                }
            }
            "safe_remove" => draw_glyph(&mut cols, &GLYPH_UP, 3),
            "success" => {
                draw_glyph(&mut cols, &GLYPH_CHECK, 3);
                draw_marks(&mut cols, &marks);
            }
            "error" => {
                draw_glyph(&mut cols, &GLYPH_X, 3);
                draw_marks(&mut cols, &marks);
            }
            "none" => {
                for x in 4..7 {
                    cols[x] |= 1 << 2;
                }
            }
            _ => {}
        }
        if inner.rotate == 180 {
            cols = rotate_180(&cols);
        }
        {
            let file = inner.file.lock().unwrap();
            let _ = write_reg(&file, 0x19, brightness);
            let _ = show(&file, &cols);
        }
        frame = frame.wrapping_add(1);
        thread::sleep(Duration::from_millis(180));
    }
}

fn draw_glyph(cols: &mut [u8; WIDTH], glyph: &[(usize, usize)], dx: usize) {
    for (x, y) in glyph {
        let x = x + dx;
        if x < WIDTH && *y < HEIGHT {
            cols[x] |= 1 << y;
        }
    }
}

fn draw_marks(cols: &mut [u8; WIDTH], marks: &[(String, bool)]) {
    if marks.iter().any(|(name, ok)| name == "wigle" && *ok) {
        cols[0] = 0b1_1111;
    }
    if marks.iter().any(|(name, ok)| name == "wdgowars" && *ok) {
        cols[WIDTH - 1] = 0b1_1111;
    }
}

fn rotate_180(cols: &[u8; WIDTH]) -> [u8; WIDTH] {
    let mut out = [0u8; WIDTH];
    for x in 0..WIDTH {
        for y in 0..HEIGHT {
            if cols[x] & (1 << y) != 0 {
                out[WIDTH - 1 - x] |= 1 << (HEIGHT - 1 - y);
            }
        }
    }
    out
}

fn scroll_text(cols: &mut [u8; WIDTH], text: &str, frame: u32) {
    let bits = text_columns(text);
    if bits.is_empty() {
        return;
    }
    let off = ((frame / 2) as usize) % bits.len();
    for x in 0..WIDTH {
        cols[x] = bits[(off + x) % bits.len()];
    }
}

fn text_columns(text: &str) -> Vec<u8> {
    let mut cols = Vec::new();
    for ch in text.to_ascii_uppercase().chars() {
        let glyph = font(ch);
        for x in 0..3 {
            let mut bits = 0u8;
            for y in 0..HEIGHT {
                if glyph[y].as_bytes()[x] == b'#' {
                    bits |= 1 << y;
                }
            }
            cols.push(bits);
        }
        cols.push(0);
    }
    cols.extend([0, 0, 0]);
    cols
}

fn font(ch: char) -> [&'static str; 5] {
    match ch {
        '0' => ["###", "# #", "# #", "# #", "###"],
        '1' => [" # ", "## ", " # ", " # ", "###"],
        '2' => ["###", "  #", "###", "#  ", "###"],
        '3' => ["###", "  #", "###", "  #", "###"],
        '4' => ["# #", "# #", "###", "  #", "  #"],
        '5' => ["###", "#  ", "###", "  #", "###"],
        '6' => ["###", "#  ", "###", "# #", "###"],
        '7' => ["###", "  #", "  #", "  #", "  #"],
        '8' => ["###", "# #", "###", "# #", "###"],
        '9' => ["###", "# #", "###", "  #", "###"],
        'A' => ["###", "# #", "###", "# #", "# #"],
        'E' => ["###", "#  ", "###", "#  ", "###"],
        'L' => ["#  ", "#  ", "#  ", "#  ", "###"],
        'N' => ["# #", "###", "###", "###", "# #"],
        'R' => ["###", "# #", "## ", "# #", "# #"],
        'S' => ["###", "#  ", "###", "  #", "###"],
        'T' => ["###", " # ", " # ", " # ", " # "],
        'U' => ["# #", "# #", "# #", "# #", "###"],
        ' ' => ["   ", "   ", "   ", "   ", "   "],
        _ => ["###", "  #", " # ", "   ", " # "],
    }
}

const GLYPH_CHECK: [(usize, usize); 5] = [(4, 1), (3, 2), (0, 3), (2, 3), (1, 4)];
const GLYPH_X: [(usize, usize); 9] = [
    (0, 0),
    (4, 0),
    (1, 1),
    (3, 1),
    (2, 2),
    (1, 3),
    (3, 3),
    (0, 4),
    (4, 4),
];
const GLYPH_UP: [(usize, usize); 8] = [
    (2, 0),
    (1, 1),
    (2, 1),
    (3, 1),
    (0, 2),
    (1, 2),
    (2, 2),
    (3, 2),
];

fn set_slave(file: &File, addr: u16) -> io::Result<()> {
    let rc = unsafe { libc_ioctl(file.as_raw_fd(), I2C_SLAVE, addr as usize) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn write_reg(file: &File, reg: u8, value: u8) -> io::Result<()> {
    use std::io::Write;
    let mut file = file;
    file.write_all(&[reg, value])
}

fn show(file: &File, cols: &[u8; WIDTH]) -> io::Result<()> {
    use std::io::Write;
    let mut buf = [0u8; 1 + WIDTH];
    buf[0] = 0x01;
    buf[1..].copy_from_slice(cols);
    let mut file = file;
    file.write_all(&buf)?;
    write_reg(file, 0x0C, 0x01)
}

unsafe fn libc_ioctl(fd: i32, req: u16, arg: usize) -> i32 {
    ioctl(fd, req as _, arg)
}

extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}
