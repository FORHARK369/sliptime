//! Two built-in languages, picked once per frame from a global switch.
//! Strings sit next to each other at the call site: `t("倒计时", "Timer")`.

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

pub fn set_en(on: bool) {
    EN.store(on, Ordering::Relaxed);
}

pub fn en() -> bool {
    EN.load(Ordering::Relaxed)
}

pub fn t(zh: &'static str, en_s: &'static str) -> &'static str {
    if en() {
        en_s
    } else {
        zh
    }
}

/// 0 = follow the system, 1 = 中文, 2 = English
pub fn resolve(setting: usize, system_zh: bool) -> bool {
    match setting {
        1 => false,
        2 => true,
        _ => !system_zh,
    }
}

/// "1 小时 20 分" / "1 h 20 min"
pub fn hm(mins: i64) -> String {
    let (h, m) = (mins / 60, mins % 60);
    if en() {
        match (h, m) {
            (0, m) => format!("{m} min"),
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        }
    } else {
        match (h, m) {
            (0, m) => format!("{m} 分"),
            (h, 0) => format!("{h} 小时"),
            (h, m) => format!("{h} 小时 {m} 分"),
        }
    }
}

/// "21:30 结束" / "ends 21:30"
pub fn ends(at: &str) -> String {
    if en() {
        format!("ends {at}")
    } else {
        format!("{at} 结束")
    }
}
