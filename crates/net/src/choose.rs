//! Which line to use. No network here, only the rules.

use std::time::{Duration, Instant};

use copyferry_core::link::Line;

/// A faster line must stay clearly faster for this long.
const PATIENCE: Duration = Duration::from_secs(10);
const MARGIN: Duration = Duration::from_millis(5);

/// A line that works now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub line: Line,
    /// Through the public server: slow, and not for everything.
    pub relayed: bool,
    pub rtt: Duration,
}

#[derive(Default)]
pub struct Chooser {
    current: Option<Line>,
    /// A line that is faster than the current one, and since when.
    better: Option<(Line, Instant)>,
}

impl Chooser {
    /// Returns the place of the line to use now.
    pub fn choose(&mut self, wish: &Line, candidates: &[Candidate], now: Instant) -> Option<usize> {
        let chosen = self.pick(wish, candidates, now);
        self.current = chosen.map(|i| candidates[i].line.clone());
        chosen
    }

    fn pick(&mut self, wish: &Line, all: &[Candidate], now: Instant) -> Option<usize> {
        let place = |line: &Line| all.iter().position(|c| c.line == *line && !c.relayed);
        if let Some(wished) = place(wish) {
            self.better = None;
            return Some(wished);
        }
        let fastest = (0..all.len()).min_by_key(|i| (all[*i].relayed, all[*i].rtt))?;
        let Some(current) = self.current.as_ref().and_then(place) else {
            self.better = None;
            return Some(fastest);
        };
        let (best, now_used) = (&all[fastest], &all[current]);
        let clearly =
            !best.relayed && best.rtt + MARGIN <= now_used.rtt && best.rtt * 5 <= now_used.rtt * 4;
        if !clearly {
            self.better = None;
            return Some(current);
        }
        match &self.better {
            Some((line, since)) if *line == best.line => {
                if now.duration_since(*since) >= PATIENCE {
                    self.better = None;
                    return Some(fastest);
                }
            }
            _ => self.better = Some((best.line.clone(), now)),
        }
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(line: Line, ms: u64) -> Candidate {
        Candidate {
            line,
            relayed: false,
            rtt: Duration::from_millis(ms),
        }
    }

    fn relayed(ms: u64) -> Candidate {
        Candidate {
            relayed: true,
            ..line(Line::Direct, ms)
        }
    }

    fn home() -> Line {
        Line::Address("10.88.0.1".into())
    }

    /// Asks at these seconds and returns what was used.
    fn over(c: &mut Chooser, wish: &Line, all: &[Candidate], seconds: &[u64]) -> Vec<Line> {
        let start = Instant::now();
        seconds
            .iter()
            .map(|s| {
                let i = c.choose(wish, all, start + Duration::from_secs(*s));
                all[i.unwrap()].line.clone()
            })
            .collect()
    }

    #[test]
    fn starts_with_the_fastest() {
        let mut c = Chooser::default();
        let all = [line(Line::Tailscale, 9), line(Line::Direct, 4)];
        assert_eq!(c.choose(&Line::Auto, &all, Instant::now()), Some(1));
        assert_eq!(c.choose(&Line::Auto, &[], Instant::now()), None);
    }

    #[test]
    fn a_line_must_stay_clearly_faster_to_replace_another() {
        use Line::{Auto, Direct, Tailscale};
        let mut c = Chooser::default();
        c.choose(&Auto, &[line(Tailscale, 20)], Instant::now());
        let clearly = [line(Tailscale, 20), line(Direct, 10)];
        assert_eq!(
            over(&mut c, &Auto, &clearly, &[0, 5, 9, 10]),
            [Tailscale, Tailscale, Tailscale, Direct]
        );
        for close in [(6, 4), (100, 90)] {
            let mut c = Chooser::default();
            c.choose(&Auto, &[line(Tailscale, close.0)], Instant::now());
            let all = [line(Tailscale, close.0), line(Direct, close.1)];
            let used = over(&mut c, &Auto, &all, &[0, 10, 100]);
            assert!(used.iter().all(|l| *l == Tailscale), "{close:?}");
        }
    }

    #[test]
    fn a_short_lead_does_not_count() {
        use Line::{Auto, Direct, Tailscale};
        let mut c = Chooser::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        c.choose(&Auto, &[line(Tailscale, 20)], at(0));
        let fast = [line(Tailscale, 20), line(Direct, 5)];
        let slow = [line(Tailscale, 20), line(Direct, 19)];
        assert_eq!(c.choose(&Auto, &fast, at(1)), Some(0));
        assert_eq!(c.choose(&Auto, &slow, at(8)), Some(0));
        assert_eq!(c.choose(&Auto, &fast, at(12)), Some(0));
        assert_eq!(c.choose(&Auto, &fast, at(22)), Some(1));
    }

    #[test]
    fn a_lost_line_is_replaced_at_once() {
        let mut c = Chooser::default();
        let now = Instant::now();
        let both = [line(Line::Direct, 4), line(Line::Tailscale, 90)];
        assert_eq!(c.choose(&Line::Auto, &both, now), Some(0));
        assert_eq!(c.choose(&Line::Auto, &both[1..], now), Some(0));
    }

    #[test]
    fn the_wished_line_is_used_whenever_it_works() {
        let mut c = Chooser::default();
        let now = Instant::now();
        let all = [line(Line::Direct, 4), line(home(), 50)];
        assert_eq!(c.choose(&home(), &all, now), Some(1));
        assert_eq!(
            c.choose(&home(), &all[..1], now),
            Some(0),
            "better than none"
        );
        assert_eq!(c.choose(&home(), &all, now), Some(1), "back again");
    }

    #[test]
    fn the_public_server_is_the_last_resort() {
        let mut c = Chooser::default();
        let now = Instant::now();
        assert_eq!(c.choose(&Line::Auto, &[relayed(40)], now), Some(0));
        let all = [relayed(40), line(Line::Tailscale, 300)];
        assert_eq!(c.choose(&Line::Auto, &all, now), Some(1), "at once");
        assert_eq!(c.choose(&Line::Direct, &all, now), Some(1));
        // The hole was punched: the same line is now direct.
        let all = [line(Line::Direct, 5), line(Line::Tailscale, 300)];
        assert_eq!(c.choose(&Line::Direct, &all, now), Some(0));
    }
}
