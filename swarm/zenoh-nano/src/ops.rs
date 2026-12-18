//! Zenoh Operations

pub mod get;
pub mod publish;
pub mod queryable;
pub mod subscribe;

/// Where a message may be delivered, or where it may come from.
///
/// Publishers and gets use it as their allowed destination, subscribers and queryables as their
/// allowed origin, with the same meaning as in Zenoh.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Locality {
    /// Both entities of the same session and remote entities.
    #[default]
    Any,
    /// Remote entities only.
    Remote,
    /// Entities of the same session only.
    SessionLocal,
}

/// Where a message delivered by the dispatcher comes from.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Origin {
    /// Sent by an entity of the same session.
    Local,
    /// Received from the network.
    Remote,
}

impl Locality {
    /// Whether this locality includes entities of the same session.
    #[must_use]
    pub fn includes_local(self) -> bool {
        matches!(self, Self::Any | Self::SessionLocal)
    }

    /// Whether this locality includes remote entities.
    #[must_use]
    pub fn includes_remote(self) -> bool {
        matches!(self, Self::Any | Self::Remote)
    }

    /// Whether a message with the given `origin` falls within this locality.
    #[must_use]
    pub fn admits(self, origin: Origin) -> bool {
        match origin {
            Origin::Local => self.includes_local(),
            Origin::Remote => self.includes_remote(),
        }
    }
}
