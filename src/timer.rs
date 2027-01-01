//! Shared state and the background "waker" that fires alerts on time,
//! whether the window is visible, hidden in the tray, or never drawn at all.

use chrono::{Duration as CDur, Local, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::i18n::{en, t};
use crate::{alert, toast};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Countdown {
    Idle,
    Running { end: Instant, total: Duration },
    Paused { left: Duration, total: Duration },
    Done { total: Duration },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Anchor {
    Bed,
    Wake,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SleepCfg {
    pub enabled: bool,
    pub anchor: Anchor,
    /// minutes after midnight of whichever end is anchored
    pub time: u32,
    /// planned sleep length in minutes
    pub dur: u32,
    /// remind this many minutes before bedtime
    pub lead: u32,
}

impl Default for SleepCfg {
    fn default() -> Self {
        Self { enabled: false, anchor: Anchor::Bed, time: 23 * 60 + 30, dur: 8 * 60, lead: 0 }
    }
}

impl SleepCfg {
    pub fn bed(&self) -> u32 {
        match self.anchor {
            Anchor::Bed => self.time,
            Anchor::Wake => (self.time + 1440 * 2 - self.dur) % 1440,
        }
    }
    pub fn wake(&self) -> u32 {
        match self.anchor {
            Anchor::Bed => (self.time + self.dur) % 1440,
            Anchor::Wake => self.time,
        }
    }
    /// Clamp values read from disk into the ranges the pickers produce.
    pub fn sane(mut self) -> Self {
        self.time %= 1440;
        self.dur = self.dur.clamp(5, 14 * 60 + 55);
        self.lead = self.lead.min(120);
        self
    }
    pub fn remind(&self) -> u32 {
        (self.bed() + 1440 - self.lead) % 1440
    }
}

/// Next wall-clock moment (strictly after `now`) at `minute` of the day.
pub fn next_at(minute: u32, now: NaiveDateTime) -> NaiveDateTime {
    let t = NaiveTime::from_hms_opt(minute / 60, minute % 60, 0).unwrap();
    let today = now.date().and_time(t);
    if today > now {
        today
    } else {
        today + CDur::days(1)
    }
}

pub fn fmt_hm(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Focus cycle: focus -> rest -> focus ... (minutes). rounds == 0 means keep going.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CycleCfg {
    pub focus: u32,
    pub rest: u32,
    pub rounds: u32,
    /// the rounds were picked by hand: rhythm presets then leave them alone
    #[serde(default)]
    pub rounds_set: bool,
}

impl Default for CycleCfg {
    fn default() -> Self {
        Self { focus: 45, rest: 10, rounds: 4, rounds_set: false }
    }
}

impl CycleCfg {
    /// Clamp values read from disk into the ranges the pickers produce.
    pub fn sane(mut self) -> Self {
        self.focus = self.focus.clamp(5, 180);
        self.rest = self.rest.clamp(1, 30);
        self.rounds = self.rounds.min(12);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Focus,
    Rest,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cycle {
    pub cfg: CycleCfg,
    pub round: u32,
    pub phase: Phase,
}

impl Cycle {
    pub fn label(&self) -> String {
        match self.phase {
            Phase::Rest => t("休息", "Break").into(),
            Phase::Focus if self.cfg.rounds == 0 => {
                if en() {
                    format!("Focus · round {}", self.round)
                } else {
                    format!("专注 第 {} 轮", self.round)
                }
            }
            Phase::Focus => format!("{} {}/{}", t("专注", "Focus"), self.round, self.cfg.rounds),
        }
    }
}

pub struct Shared {
    pub cycle: Option<Cycle>,
    pub countdown: Countdown,
    pub sleep: SleepCfg,
    pub accent: [u8; 3],
    pub dark: bool,
    pub hwnd: isize,
    /// bumps every time a countdown or a focus/break phase ends
    pub ends: u64,
    /// the running plain countdown is a break (drawn in the rest colour)
    pub brk: bool,
    /// when the countdown became Done, and whether it was a plain timer (not a break or cycle)
    done_at: Option<(Instant, bool)>,
    /// a finished plain timer returned to idle: its length, for the picker
    pub reset_to: Option<Duration>,
    sleep_armed: Option<NaiveDateTime>,
    sleep_seen: SleepCfg,
}

pub type Handle = Arc<(Mutex<Shared>, Condvar)>;

/// How long a finished countdown stays on its "done" face before returning to idle.
pub const DONE_HOLD: Duration = Duration::from_secs(60);

impl Shared {
    fn finish(&mut self, total: Duration, now: Instant) {
        self.done_at = Some((now, self.cycle.is_none() && !self.brk));
        self.cycle = None;
        self.countdown = Countdown::Done { total };
    }

    /// Leave the "done" face for idle, the timer's length ready to start again (no restart).
    pub fn dismiss(&mut self) {
        if let Countdown::Done { total } = self.countdown {
            if self.done_at.is_none_or(|d| d.1) {
                self.reset_to = Some(total);
            }
            self.countdown = Countdown::Idle;
            self.cycle = None;
            self.brk = false;
        }
        self.done_at = None;
    }
}

pub fn new(sleep: SleepCfg) -> Handle {
    Arc::new((
        Mutex::new(Shared {
            countdown: Countdown::Idle,
            cycle: None,
            sleep,
            accent: [0, 120, 212],
            dark: true,
            hwnd: 0,
            ends: 0,
            brk: false,
            done_at: None,
            reset_to: None,
            sleep_armed: None,
            sleep_seen: SleepCfg { enabled: !sleep.enabled, ..sleep }, // force arming on first pass
        }),
        Condvar::new(),
    ))
}

pub fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub fn spawn_waker(h: Handle, ctx: egui::Context) {
    std::thread::Builder::new()
        .name("sliptime-waker".into())
        .spawn(move || {
            let (lock, cv) = &*h;
            let mut g = lock.lock().unwrap();
            loop {
                let now_i = Instant::now();
                let now = Local::now().naive_local();
                let mut fire: Vec<toast::Toast> = Vec::new();
                let mut chimes = 0u32;

                // a finished countdown returns to idle on its own
                match (g.countdown, g.done_at) {
                    (Countdown::Done { .. }, Some((at, _))) if now_i >= at + DONE_HOLD => {
                        g.dismiss();
                        ctx.request_repaint();
                    }
                    (Countdown::Done { .. }, None) => g.done_at = Some((now_i, true)),
                    (Countdown::Done { .. }, _) => {}
                    _ => g.done_at = None,
                }

                // countdown
                if let Countdown::Running { end, total } = g.countdown {
                    if now_i >= end {
                        g.ends += 1;
                        // ended long ago (the PC was asleep): say when, without chiming now
                        let late = now_i.duration_since(end) > Duration::from_secs(120);
                        let (accent, dark) = (g.accent, g.dark);
                        let toast = |title: String, body: String| toast::Toast { title, body, accent, dark };
                        let min = |m: u32| Duration::from_secs(m as u64 * 60);
                        match g.cycle {
                            Some(mut c) => {
                                let last = c.phase == Phase::Focus && c.cfg.rounds != 0 && c.round >= c.cfg.rounds;
                                if last {
                                    g.cycle = None;
                                    g.done_at = Some((now_i, false));
                                    g.countdown = Countdown::Done { total };
                                    if !late {
                                        chimes = chimes.max(3);
                                    }
                                    crate::platform::flash(g.hwnd);
                                    fire.push(toast(
                                        t("专注完成", "Focus done").into(),
                                        if en() {
                                            format!("{} rounds · {} min in total", c.cfg.rounds, c.cfg.rounds * c.cfg.focus)
                                        } else {
                                            format!("{} 轮 · 共 {} 分钟", c.cfg.rounds, c.cfg.rounds * c.cfg.focus)
                                        },
                                    ));
                                } else if c.phase == Phase::Focus {
                                    c.phase = Phase::Rest;
                                    g.cycle = Some(c);
                                    g.countdown = Countdown::Running { end: now_i + min(c.cfg.rest), total: min(c.cfg.rest) };
                                    chimes = chimes.max(2);
                                    let body = if en() { format!("Back to focus in {} min", c.cfg.rest) } else { format!("{} 分钟后继续专注", c.cfg.rest) };
                                    fire.push(toast(t("休息一下", "Take a break").into(), body));
                                } else {
                                    c.phase = Phase::Focus;
                                    c.round += 1;
                                    g.cycle = Some(c);
                                    g.countdown = Countdown::Running { end: now_i + min(c.cfg.focus), total: min(c.cfg.focus) };
                                    chimes = chimes.max(2);
                                    let n = match (en(), c.cfg.rounds) {
                                        (true, 0) => format!("Round {}", c.round),
                                        (true, r) => format!("Round {}/{}", c.round, r),
                                        (false, 0) => format!("第 {} 轮", c.round),
                                        (false, r) => format!("第 {}/{} 轮", c.round, r),
                                    };
                                    fire.push(toast(t("继续专注", "Back to focus").into(), format!("{} · {}", n, crate::i18n::hm(c.cfg.focus as i64))));
                                }
                            }
                            None => {
                                g.finish(total, now_i);
                                if !late {
                                    chimes = chimes.max(3);
                                }
                                crate::platform::flash(g.hwnd);
                                let body = if late {
                                    let at = (Local::now() - CDur::from_std(now_i.duration_since(end)).unwrap_or_default()).format("%H:%M").to_string();
                                    if en() { format!("{} timer ended at {}", fmt_dur(total), at) } else { format!("{} 倒计时已于 {} 结束", fmt_dur(total), at) }
                                } else if en() {
                                    format!("{} timer finished", fmt_dur(total))
                                } else {
                                    format!("{} 倒计时结束", fmt_dur(total))
                                };
                                let title = if g.brk { t("休息结束", "Break's over") } else { t("时间到", "Time's up") };
                                fire.push(toast(title.into(), body));
                            }
                        }
                    }
                }

                // sleep reminder (re-arm whenever the plan changes)
                if g.sleep != g.sleep_seen {
                    g.sleep_seen = g.sleep;
                    g.sleep_armed = g.sleep.enabled.then(|| next_at(g.sleep.remind(), now));
                }
                if let Some(at) = g.sleep_armed {
                    if now >= at {
                        // skip if we were asleep/suspended through it by more than 10 minutes
                        if now - at < CDur::minutes(10) {
                            chimes = chimes.max(1);
                            let s = g.sleep;
                            let title = if s.lead == 0 {
                                t("该睡了", "Time for bed").to_string()
                            } else if en() {
                                format!("Bedtime in {} min", s.lead)
                            } else {
                                format!("{} 分钟后该睡了", s.lead)
                            };
                            let len = crate::i18n::hm(s.dur as i64);
                            fire.push(toast::Toast {
                                title,
                                body: if en() {
                                    format!("Bed {} · up {} · {}", fmt_hm(s.bed()), fmt_hm(s.wake()), len)
                                } else {
                                    format!("{} 入睡 · {} 起床 · {}", fmt_hm(s.bed()), fmt_hm(s.wake()), len)
                                },
                                accent: g.accent,
                                dark: g.dark,
                            });
                        }
                        g.sleep_armed = Some(next_at(g.sleep.remind(), now));
                    }
                }

                if chimes > 0 || !fire.is_empty() {
                    drop(g);
                    if chimes > 0 {
                        let vol = if chimes > 1 { 0.32 } else { 0.22 };
                        alert::play(chimes, 1.1, vol);
                    }
                    for t in fire {
                        toast::show(t);
                    }
                    ctx.request_repaint();
                    g = lock.lock().unwrap();
                    continue;
                }

                // sleep until the next thing, but never longer than 20 s (clock changes, resume from sleep)
                let mut wait = Duration::from_secs(20);
                if let Countdown::Running { end, .. } = g.countdown {
                    wait = wait.min(end.saturating_duration_since(now_i));
                }
                if let (Countdown::Done { .. }, Some((at, _))) = (g.countdown, g.done_at) {
                    wait = wait.min((at + DONE_HOLD).saturating_duration_since(now_i));
                }
                if let Some(at) = g.sleep_armed {
                    let secs = (at - now).num_milliseconds().max(0) as u64;
                    wait = wait.min(Duration::from_millis(secs));
                }
                g = cv.wait_timeout(g, wait).unwrap().0;
            }
        })
        .expect("spawn waker");
}

/// A running countdown survives a restart: stored as wall-clock end (unix ms) + total secs.
pub fn to_saved(c: Countdown) -> Option<(i64, u64, Option<u64>)> {
    let now_i = Instant::now();
    let now_ms = Local::now().timestamp_millis();
    match c {
        Countdown::Running { end, total } => {
            // whole seconds: the two clocks are read a moment apart, and a jittering value
            // would make every snapshot look changed
            let end_ms = now_ms + end.saturating_duration_since(now_i).as_millis() as i64;
            Some(((end_ms + 500) / 1000 * 1000, total.as_secs(), None))
        }
        Countdown::Paused { left, total } => Some((0, total.as_secs(), Some(left.as_millis() as u64))),
        _ => None,
    }
}

pub fn from_saved(v: (i64, u64, Option<u64>)) -> Countdown {
    let total = Duration::from_secs(v.1);
    if let Some(left) = v.2 {
        return Countdown::Paused { left: Duration::from_millis(left), total };
    }
    let left_ms = v.0 - Local::now().timestamp_millis();
    if left_ms > 0 {
        Countdown::Running { end: Instant::now() + Duration::from_millis(left_ms as u64), total }
    } else {
        Countdown::Idle
    }
}
