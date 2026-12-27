//! One OpenRouter approval at a time. Only the worker reads the pending verifier.

pub(super) const STATUS: &str = "metldr.openrouter.status";
pub(super) const TTL_MS: u64 = 600_000;
pub(super) const FAILED: &str = "OpenRouter could not connect.";
pub(super) const EXPIRED: &str = "OpenRouter sign-in expired.";

#[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Attempt {
    pub tab: i32,
    pub state: String,
    pub verifier: String,
    pub expires: u64,
}

#[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
impl Attempt {
    pub fn approve(self, state: &str, now: u64) -> Result<String, &'static str> {
        if now >= self.expires {
            return Err(EXPIRED);
        }
        if state.len() != self.state.len()
            || state
                .bytes()
                .zip(self.state.bytes())
                .fold(0, |diff, (a, b)| diff | (a ^ b))
                != 0
        {
            return Err("OpenRouter sign-in could not be verified.");
        }
        Ok(self.verifier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt() -> Attempt {
        Attempt {
            tab: 3,
            state: "abc".into(),
            verifier: String::new(),
            expires: TTL_MS,
        }
    }

    #[test]
    fn only_the_exact_state_matches() {
        assert!(attempt().approve("abc", 0).is_ok());
        for state in ["", "ab", "xbc", "abx", "abcd"] {
            assert!(attempt().approve(state, 0).is_err());
        }
    }

    #[test]
    fn the_deadline_is_exclusive() {
        assert!(attempt().approve("abc", TTL_MS - 1).is_ok());
        assert!(attempt().approve("abc", TTL_MS).is_err());
    }
}
