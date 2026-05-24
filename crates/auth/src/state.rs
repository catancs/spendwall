//! Tri-state auth resolution (spec §2). Pure function, exhaustively tested.

use spendwall_config::schema::AuthMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    /// Solo loopback, no users — M1 behavior, no auth.
    Open,
    /// Auth required everywhere (a user exists, or non-loopback w/ users).
    Login,
    /// First admin must be created before use (e.g. non-loopback, no users).
    Setup,
}

impl AuthState {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthState::Open => "open",
            AuthState::Login => "login",
            AuthState::Setup => "setup",
        }
    }
}

/// Resolve the panel auth state from configured mode, whether the panel is
/// bound to a loopback address, and how many users exist.
pub fn resolve(mode: AuthMode, bound_loopback: bool, user_count: u64) -> AuthState {
    let effective_login = match mode {
        AuthMode::Open => false,
        AuthMode::Login => true,
        AuthMode::Auto => !bound_loopback,
    };
    if user_count > 0 {
        AuthState::Login // any user ⇒ auth everywhere, even loopback
    } else if effective_login {
        AuthState::Setup // login wanted but no admin yet
    } else {
        AuthState::Open // solo loopback, no users
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spendwall_config::schema::AuthMode;

    fn r(mode: AuthMode, loopback: bool, users: u64) -> AuthState {
        resolve(mode, loopback, users)
    }

    #[test]
    fn truth_table() {
        use AuthMode::{Auto, Login as ModeLogin, Open as ModeOpen};
        use AuthState::*;
        assert_eq!(r(Auto, true, 0), Open);
        assert_eq!(r(Auto, true, 1), Login);
        assert_eq!(r(Auto, false, 0), Setup);
        assert_eq!(r(Auto, false, 1), Login);
        assert_eq!(r(ModeOpen, true, 0), Open);
        assert_eq!(r(ModeOpen, false, 0), Open);
        assert_eq!(r(ModeOpen, true, 1), Login);
        assert_eq!(r(ModeLogin, true, 0), Setup);
        assert_eq!(r(ModeLogin, false, 0), Setup);
        assert_eq!(r(ModeLogin, true, 1), Login);
    }

    #[test]
    fn serializes_lowercase() {
        assert_eq!(AuthState::Setup.as_str(), "setup");
        assert_eq!(AuthState::Login.as_str(), "login");
        assert_eq!(AuthState::Open.as_str(), "open");
    }
}
