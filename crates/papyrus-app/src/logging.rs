use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use papyrus_config::StoragePaths;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 5;
const LOG_FILE_NAME: &str = "papyrus.log";

struct RollingFile {
    dir: PathBuf,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
    max_files: usize,
}

impl RollingFile {
    fn open(dir: PathBuf, max_bytes: u64, max_files: usize) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let active = dir.join(LOG_FILE_NAME);
        let written = fs::metadata(&active).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new().create(true).append(true).open(&active)?;
        Ok(Self {
            dir,
            file: Some(file),
            written,
            max_bytes: max_bytes.max(1024),
            max_files: max_files.max(1),
        })
    }

    fn write_line(&mut self, line: &str, flush_now: bool) -> io::Result<()> {
        let bytes = line.as_bytes();
        if self.written.saturating_add(bytes.len() as u64) > self.max_bytes && self.written > 0 {
            self.rotate()?;
        }
        let file = self.ensure_file()?;
        file.write_all(bytes)?;
        if flush_now {
            file.flush()?;
        }
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }

    fn ensure_file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            let active = self.dir.join(LOG_FILE_NAME);
            let file = OpenOptions::new().create(true).append(true).open(&active)?;
            self.written = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(file);
        }
        Ok(self.file.as_mut().expect("log file opened"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let oldest = rotated_path(&self.dir, self.max_files);
        let _ = fs::remove_file(&oldest);
        for index in (1..self.max_files).rev() {
            let src = rotated_path(&self.dir, index);
            let dst = rotated_path(&self.dir, index + 1);
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
        let active = self.dir.join(LOG_FILE_NAME);
        if active.exists() {
            let _ = fs::rename(&active, rotated_path(&self.dir, 1));
        }
        let file = OpenOptions::new().create(true).append(true).open(&active)?;
        self.file = Some(file);
        self.written = 0;
        Ok(())
    }
}

fn rotated_path(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("papyrus.{index}.log"))
}

struct RollingLogger {
    sink: OnceLock<Mutex<RollingFile>>,
}

impl RollingLogger {
    const fn new() -> Self {
        Self {
            sink: OnceLock::new(),
        }
    }

    fn init_dir(&self, dir: PathBuf) {
        if let Ok(rolling) = RollingFile::open(dir, MAX_LOG_BYTES, MAX_ROTATED_FILES) {
            let _ = self.sink.set(Mutex::new(rolling));
        }
    }

    fn write_raw(&self, line: &str, flush_now: bool) {
        if let Some(lock) = self.sink.get()
            && let Ok(mut guard) = lock.lock()
        {
            let _ = guard.write_line(line, flush_now);
        }
    }
}

impl log::Log for RollingLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        let max = if DEBUG_LOGGING.load(Ordering::Relaxed) {
            log::Level::Debug
        } else {
            log::Level::Info
        };
        metadata.level() <= max
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_log_line(record.level(), record.target(), record.args());
        let flush_now = record.level() <= log::Level::Warn;
        self.write_raw(&line, flush_now);
        #[cfg(debug_assertions)]
        {
            eprint!("{line}");
        }
    }

    fn flush(&self) {
        if let Some(lock) = self.sink.get()
            && let Ok(mut guard) = lock.lock()
        {
            guard.flush();
        }
    }
}

static LOGGER: RollingLogger = RollingLogger::new();
static FIRST_FRAME_PRESENTED: AtomicBool = AtomicBool::new(false);
static DEBUG_LOGGING: AtomicBool = AtomicBool::new(false);

pub(crate) fn init() {
    if let Ok(paths) = StoragePaths::resolve() {
        LOGGER.init_dir(paths.logs_dir());
    }
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
}

pub(crate) fn set_debug_logging(enabled: bool) {
    DEBUG_LOGGING.store(enabled, Ordering::Relaxed);
    log::set_max_level(if enabled {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
}

pub(crate) fn mark_first_frame_presented() {
    FIRST_FRAME_PRESENTED.store(true, Ordering::Relaxed);
}

pub(crate) fn log_file_path() -> Option<PathBuf> {
    StoragePaths::resolve()
        .ok()
        .map(|paths| paths.logs_dir().join(LOG_FILE_NAME))
}

fn looks_like_graphics_failure(payload: &str) -> bool {
    let lower = payload.to_ascii_lowercase();
    lower.contains("d3d")
        || lower.contains("dxgi")
        || lower.contains("direct3d")
        || lower.contains("directwrite")
        || lower.contains("gpu")
        || lower.contains("swapchain")
}

pub(crate) fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let backtrace = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "{} ERROR papyrus::panic · thread '{thread_name}' panicked at {location}: {payload}\n{backtrace}\n",
            utc_timestamp()
        );
        LOGGER.write_raw(&report, true);
        #[cfg(not(test))]
        if !FIRST_FRAME_PRESENTED.load(Ordering::Relaxed) || looks_like_graphics_failure(&payload) {
            let log_hint = log_file_path()
                .map(|p| format!("\n日志位置：{}", p.display()))
                .unwrap_or_default();
            let msg = format!(
                "Papyrus 启动或图形初始化异常，程序无法继续运行。\n\n\
                 原因：{payload}\n\
                 建议：尝试通过“安全模式”（--safe-mode）启动，或检查显卡驱动状态。{log_hint}"
            );
            papyrus_platform::diagnostics::show_error_dialog("Papyrus 启动异常", &msg);
        }
        previous(info);
    }));
}

fn format_log_line(level: log::Level, target: &str, args: &std::fmt::Arguments<'_>) -> String {
    format!("{} {:<5} {} · {}\n", utc_timestamp(), level, target, args)
}

fn utc_timestamp() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = duration.as_secs() as i64;
    let millis = duration.subsec_millis();
    let days = total_secs.div_euclid(86_400);
    let rest = total_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_failure_classifier_matches_d3d_messages() {
        assert!(looks_like_graphics_failure("D3D11CreateDevice failed"));
        assert!(looks_like_graphics_failure("DXGI swapchain creation error"));
        assert!(!looks_like_graphics_failure("index out of bounds"));
    }

    #[test]
    fn rolling_file_rotates_and_caps_backups() {
        let root = std::env::temp_dir().join(format!(
            "papyrus-log-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut rolling = RollingFile::open(root.clone(), 1024, 3).expect("open rolling log");
        let payload = "x".repeat(400) + "\n";
        for _ in 0..12 {
            rolling.write_line(&payload, true).expect("write log line");
        }
        assert!(root.join("papyrus.log").is_file());
        assert!(root.join("papyrus.1.log").is_file());
        assert!(root.join("papyrus.2.log").is_file());
        assert!(root.join("papyrus.3.log").is_file());
        assert!(!root.join("papyrus.4.log").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
