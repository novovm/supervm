use thiserror::Error;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    #[default]
    Privacy,
    /// Scoped consent belongs to the calling contact + device + purpose.
    DirectAllowed,
}

#[derive(Clone, Copy, Debug)]
pub enum Path {
    Direct,
    SingleRelay,
    /// May only be assigned by a locally reviewed adapter, never peer input.
    QualifiedPrivate,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RouteError {
    #[error("path violates the current privacy policy")]
    PrivacyRequired,
    #[error("stale route generation")]
    Stale,
    #[error("route generation exhausted")]
    Exhausted,
}

impl Policy {
    pub fn check_path(self, path: Path) -> Result<(), RouteError> {
        if self == Self::Privacy && !matches!(path, Path::QualifiedPrivate) {
            return Err(RouteError::PrivacyRequired);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct RouteGate {
    policy: Policy,
    generation: u64,
    exhausted: bool,
}

impl RouteGate {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Call BEFORE discovery, DNS, ICE, socket open, and again for callbacks.
    pub fn check(&self, generation: u64, path: Path) -> Result<(), RouteError> {
        if self.exhausted {
            return Err(RouteError::Exhausted);
        }
        if generation != self.generation {
            return Err(RouteError::Stale);
        }
        self.policy.check_path(path)
    }
    /// Also called on network change with unchanged policy. Caller closes old sockets.
    pub fn reconfigure(&mut self, policy: Policy) -> Result<u64, RouteError> {
        if self.exhausted {
            return Err(RouteError::Exhausted);
        }
        let Some(next) = self.generation.checked_add(1) else {
            self.exhausted = true;
            return Err(RouteError::Exhausted);
        };
        self.generation = next;
        self.policy = policy;
        Ok(self.generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhausted_generation_revokes_old_authorization_permanently() {
        let mut gate = RouteGate {
            policy: Policy::DirectAllowed,
            generation: u64::MAX,
            exhausted: false,
        };
        assert!(gate.check(u64::MAX, Path::Direct).is_ok());
        assert_eq!(
            gate.reconfigure(Policy::Privacy),
            Err(RouteError::Exhausted)
        );
        assert_eq!(
            gate.check(u64::MAX, Path::Direct),
            Err(RouteError::Exhausted)
        );
        assert_eq!(
            gate.reconfigure(Policy::DirectAllowed),
            Err(RouteError::Exhausted)
        );
    }
    #[test]
    fn privacy_is_default_and_single_relay_is_not_anonymity() {
        let gate = RouteGate::default();
        assert_eq!(
            gate.check(0, Path::Direct),
            Err(RouteError::PrivacyRequired)
        );
        assert_eq!(
            gate.check(0, Path::SingleRelay),
            Err(RouteError::PrivacyRequired)
        );
    }
    #[test]
    fn callbacks_cannot_restore_a_less_private_generation() {
        let mut gate = RouteGate::default();
        let old = gate.reconfigure(Policy::DirectAllowed).unwrap();
        assert!(gate.check(old, Path::Direct).is_ok());
        let current = gate.reconfigure(Policy::Privacy).unwrap();
        assert_eq!(gate.check(old, Path::Direct), Err(RouteError::Stale));
        assert_eq!(
            gate.check(current, Path::Direct),
            Err(RouteError::PrivacyRequired)
        );
    }
}
