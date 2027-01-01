//! Break nudge: counts continuous computer use outside timed sessions and asks the mini
//! clock for one short pulse every `EVERY` seconds of use. Pure logic; the shell feeds it
//! elapsed time and input idle time on a coarse tick.

/// Seconds of use between pulses.
pub const EVERY: f64 = 45.0 * 60.0;
/// Idle this long (or a gap this long between ticks: sleep, suspended process) = a break.
pub const AWAY: f64 = 5.0 * 60.0;
/// A due pulse waits until input is this recent.
pub const ACTIVE: f64 = 30.0;
/// Seconds between ticks while counting.
pub const TICK: u64 = 30;
/// Length of one pulse.
pub const PULSE_SECS: f32 = 1.5;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Counter {
    /// seconds of use since the last reset
    pub used: f64,
    /// a pulse is owed and waits for input to resume
    pub due: bool,
}

/// What the shell knows at one tick.
#[derive(Clone, Copy)]
pub struct Tick {
    /// seconds since the previous tick (wall or monotonic, whichever is larger)
    pub dt: f64,
    /// seconds since the last keyboard/mouse input
    pub idle: f64,
    /// a countdown, break or focus phase is running, or the nudge is switched off
    pub busy: bool,
    /// the mini clock is on screen
    pub shown: bool,
}

impl Counter {
    /// Advance by one tick; true = pulse now.
    pub fn step(&mut self, k: Tick) -> bool {
        if k.busy || k.dt >= AWAY || k.idle >= AWAY {
            *self = Counter::default();
            return false;
        }
        self.used += k.dt.max(0.0);
        if self.used >= EVERY {
            self.due = true;
        }
        if !self.due || k.idle >= ACTIVE {
            return false;
        }
        // the period is over either way; a clock that is not on screen just skips it
        *self = Counter::default();
        k.shown
    }
}

/// Body strength at `phase` 0..1: eases in, holds, eases out (0 at both ends).
pub fn pulse(phase: f32) -> f32 {
    if !(0.0..1.0).contains(&phase) {
        return 0.0;
    }
    let ease = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    ease(phase / 0.18).min(ease((1.0 - phase) / 0.2))
}

/// Glow strength at `phase` 0..1: two breaths (peaks at 1/4 and 3/4) inside the body envelope.
pub fn glow(phase: f32) -> f32 {
    let b = (std::f32::consts::TAU * phase).sin();
    pulse(phase) * (0.3 + 0.7 * b * b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(c: &mut Counter, secs: f64, idle: f64, busy: bool, shown: bool) -> usize {
        let mut fired = 0;
        let mut t = 0.0;
        while t < secs {
            if c.step(Tick { dt: TICK as f64, idle, busy, shown }) {
                fired += 1;
            }
            t += TICK as f64;
        }
        fired
    }

    #[test]
    fn fires_every_45_minutes_of_use() {
        let mut c = Counter::default();
        assert_eq!(run(&mut c, EVERY - 60.0, 2.0, false, true), 0);
        assert_eq!(run(&mut c, 60.0, 2.0, false, true), 1);
        assert_eq!(run(&mut c, EVERY - 60.0, 2.0, false, true), 0);
        assert_eq!(run(&mut c, 60.0, 2.0, false, true), 1);
    }

    #[test]
    fn long_idle_resets() {
        let mut c = Counter::default();
        run(&mut c, 40.0 * 60.0, 2.0, false, true);
        c.step(Tick { dt: 30.0, idle: AWAY, busy: false, shown: true });
        assert_eq!(c.used, 0.0);
        assert_eq!(run(&mut c, 40.0 * 60.0, 2.0, false, true), 0);
    }

    #[test]
    fn short_idle_keeps_counting() {
        let mut c = Counter::default();
        run(&mut c, 20.0 * 60.0, 2.0, false, true);
        run(&mut c, 4.0 * 60.0, 200.0, false, true);
        assert!(c.used >= 24.0 * 60.0);
    }

    #[test]
    fn due_waits_for_input() {
        let mut c = Counter::default();
        run(&mut c, EVERY - 30.0, 2.0, false, true);
        assert!(!c.step(Tick { dt: 30.0, idle: 90.0, busy: false, shown: true }));
        assert!(c.due);
        assert!(!c.step(Tick { dt: 30.0, idle: 120.0, busy: false, shown: true }));
        assert!(c.step(Tick { dt: 30.0, idle: 1.0, busy: false, shown: true }));
        assert!(!c.due);
        assert_eq!(c.used, 0.0);
    }

    #[test]
    fn due_then_away_drops_it() {
        let mut c = Counter::default();
        run(&mut c, EVERY - 30.0, 2.0, false, true);
        c.step(Tick { dt: 30.0, idle: 60.0, busy: false, shown: true });
        assert!(c.due);
        assert!(!c.step(Tick { dt: 30.0, idle: AWAY + 1.0, busy: false, shown: true }));
        assert!(!c.due);
    }

    #[test]
    fn sessions_and_sleep_reset() {
        let mut c = Counter::default();
        run(&mut c, 40.0 * 60.0, 2.0, false, true);
        c.step(Tick { dt: 30.0, idle: 1.0, busy: true, shown: true });
        assert_eq!(c, Counter::default());
        run(&mut c, 40.0 * 60.0, 2.0, false, true);
        c.step(Tick { dt: 3600.0, idle: 1.0, busy: false, shown: true });
        assert_eq!(c, Counter::default());
    }

    #[test]
    fn hidden_clock_skips_the_period() {
        let mut c = Counter::default();
        assert_eq!(run(&mut c, EVERY, 2.0, false, false), 0);
        assert_eq!(c.used, 0.0);
        assert_eq!(run(&mut c, EVERY, 2.0, false, true), 1);
    }

    #[test]
    fn pulse_shape() {
        assert_eq!(pulse(0.0), 0.0);
        assert!((pulse(0.5) - 1.0).abs() < 1e-6);
        assert!((pulse(0.25) - 1.0).abs() < 1e-6);
        assert!(pulse(1.0) == 0.0 && pulse(-0.1) == 0.0);
        assert!(pulse(0.05) > 0.0 && pulse(0.05) < 0.5);
    }

    #[test]
    fn glow_breathes_twice() {
        assert_eq!(glow(0.0), 0.0);
        assert_eq!(glow(1.0), 0.0);
        assert!((glow(0.25) - 1.0).abs() < 1e-5 && (glow(0.75) - 1.0).abs() < 1e-5);
        assert!(glow(0.5) > 0.2 && glow(0.5) < 0.4);
        assert!(glow(0.5) < glow(0.4) && glow(0.5) < glow(0.6));
    }
}
