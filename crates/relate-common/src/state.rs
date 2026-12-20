use std::fmt;

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    Ready,
    Busy,
    NeedsRecovery,
    Recovering,
    Closed,
}

impl ConnectionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Busy => "busy",
            Self::NeedsRecovery => "needs_recovery",
            Self::Recovering => "recovering",
            Self::Closed => "closed",
        }
    }

    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Ready | Self::NeedsRecovery)
    }
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
