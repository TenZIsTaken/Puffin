//! Translate a scripted pan into a fixed queue-present window. Menu and
//! compiler waits can run for an arbitrary number of presents. Never guess
//! when play began from startup duration or from the frame pacing clock.

use std::sync::OnceLock;

static PAN: OnceLock<u64> = OnceLock::new();

pub(super) fn mark(metered: u64) {
    let queue = crate::queue::presented();
    if metered > 0 && queue > 0 && PAN.set(queue).is_ok() {
        tracing::info!(metered, queue, "capture window anchored to scripted pan");
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Start {
    Absolute(u64),
    AfterPan(u64),
}

impl Start {
    pub(crate) fn parse(value: &str, span: u64) -> Option<Self> {
        let relative = value.strip_prefix("pan+");
        let raw = relative.unwrap_or(value);
        if relative.is_some() && !raw.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n = raw.parse::<u64>().ok()?;
        n.checked_add(span)?;
        match relative {
            Some(_) if n > 0 => Some(Self::AfterPan(n)),
            Some(_) => None,
            None if span == 0 || n > 0 => Some(Self::Absolute(n)),
            None => None,
        }
    }

    fn resolve(self, pan: &OnceLock<u64>, span: u64) -> Option<u64> {
        let first = match self {
            Self::Absolute(n) => n,
            Self::AfterPan(n) => pan.get()?.checked_add(n)?,
        };
        first.checked_add(span)?;
        Some(first)
    }

    pub(crate) fn first(self, span: u64) -> Option<u64> {
        self.resolve(&PAN, span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_start_remains_compatible() {
        let anchor = OnceLock::new();
        assert_eq!(Start::parse("0", 0).unwrap().resolve(&anchor, 0), Some(0));
        assert_eq!(Start::parse("0", 64), None);
        assert_eq!(
            Start::parse("3530", 64).unwrap().resolve(&anchor, 64),
            Some(3530)
        );
        for value in [
            "pan", "pan+", "pan+-1", "pan++3", "pan+0", "foot+1", "pan+ 2",
        ] {
            assert_eq!(Start::parse(value, 0), None);
        }
        assert_eq!(Start::parse(&u64::MAX.to_string(), 64), None);
    }

    #[test]
    fn arbitrarily_delayed_start_cannot_consume_the_probe() {
        let anchor = OnceLock::new();
        let grade = Start::parse("pan+120", 0).unwrap();
        let copy = Start::parse("pan+300", 64).unwrap();
        assert_eq!(grade.resolve(&anchor, 0), None);
        assert_eq!(copy.resolve(&anchor, 64), None);
        anchor.set(120_000).unwrap();
        assert_eq!(grade.resolve(&anchor, 0), Some(120_120));
        assert!(anchor.set(125_000).is_err());
        assert_eq!(copy.resolve(&anchor, 64), Some(120_300));
        assert_eq!(copy.resolve(&OnceLock::from(u64::MAX - 350), 64), None);
        assert_eq!(grade.resolve(&OnceLock::from(u64::MAX - 10), 0), None);
    }
}
