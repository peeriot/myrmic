//! Publish Operation

use alloc::vec;

use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::pubsub::DynPublisher;

use zenoh_buffers::ZBuf;
use zenoh_protocol::core::{Encoding, Reliability, WireExpr};
use zenoh_protocol::network::declare::ext::NodeIdType;
use zenoh_protocol::network::ext::QoSType as NQoSType;
use zenoh_protocol::network::{Declare, DeclareBody, DeclareKeyExpr, Mapping, NetworkBody, Push};
use zenoh_protocol::zenoh::{PushBody, Put};

use crate::clock::Clock;
use crate::dispatch::Dispatch;
use crate::network::OutgoingMessage;
use crate::ops::{Locality, Origin};
use crate::session::{Session, SessionError};

/// Controls what is the highest number of publishers we can have
pub const MAX_PUBLISHERS: usize = 10;

/// Zenoh Publisher
///
/// A publication reaches the remote subscribers and the subscribers of the same session that its
/// allowed destination includes, [`Locality::Any`] by default.
pub struct Publisher<'a, S> {
    /// Sends to the network; only held when the destination includes remote subscribers
    publisher: Option<DynPublisher<'a, OutgoingMessage>>,
    dispatch: &'a dyn Dispatch,
    /// Which subscribers the publications reach
    destination: Locality,
    /// The key onto which data is published
    key: S,
    /// The session's clock, captured at declare time. Stamps outgoing puts.
    clock: Option<&'static dyn Clock>,
}

impl<'a, S: AsRef<str>> Publisher<'a, S> {
    /// Declare the publisher to the Network, publishing to [`Locality::Any`]
    pub async fn declare<M: RawMutex>(
        session: Session<'a, M>,
        key: S,
    ) -> Result<Self, SessionError> {
        Self::declare_with_allowed_destination(session, key, Locality::Any).await
    }

    /// Declare the publisher to the Network, publishing only to the subscribers `destination`
    /// includes
    pub async fn declare_with_allowed_destination<M: RawMutex>(
        session: Session<'a, M>,
        key: S,
        destination: Locality,
    ) -> Result<Self, SessionError> {
        debug!("Publisher declare {}", key.as_ref());

        // A publisher that never reaches the network needs no outgoing slot.
        let publisher = destination
            .includes_remote()
            .then(|| session.publisher())
            .transpose()?;

        // Declare a new key expression so that we can publish data to it later. A publisher that
        // never reaches the network has nothing to declare.
        if let Some(publisher) = &publisher {
            publisher
                .publish(OutgoingMessage {
                    body: NetworkBody::Declare(Declare {
                        interest_id: None,
                        ext_qos: NQoSType::DECLARE,
                        ext_tstamp: None,
                        ext_nodeid: NodeIdType::DEFAULT,
                        body: DeclareBody::DeclareKeyExpr(DeclareKeyExpr {
                            id: session.get_new_eid(),
                            wire_expr: WireExpr::empty().with_suffix(key.as_ref()).to_owned(),
                        }),
                    }),
                    reliability: Reliability::Reliable,
                })
                .await;
        }

        Ok(Self {
            publisher,
            dispatch: session.dispatch(),
            destination,
            key,
            clock: session.clock(),
        })
    }

    /// The subscribers the publications reach
    pub fn allowed_destination(&self) -> Locality {
        self.destination
    }

    /// Publish data
    pub async fn publish(&mut self, bytes: ZBuf) -> Result<(), SessionError> {
        trace!("Publisher publish data");

        let msg = OutgoingMessage {
            body: NetworkBody::Push(Push {
                wire_expr: {
                    let mut wire = WireExpr::empty().with_suffix(self.key.as_ref());
                    wire.mapping = Mapping::Receiver;
                    wire.to_owned()
                },
                ext_qos: NQoSType::PUSH,
                ext_tstamp: None,
                ext_nodeid: NodeIdType::DEFAULT,
                ext_ts_stack: None,
                payload: PushBody::Put(Put {
                    timestamp: self.clock.and_then(Clock::timestamp),
                    encoding: {
                        let mut enc = Encoding::empty();
                        // TODO: Figure out what this is
                        enc.id = 4;
                        enc
                    },
                    ext_sinfo: None,
                    ext_attachment: None,
                    ext_unknown: vec![],
                    payload: bytes,
                }),
            }),
            reliability: Reliability::Reliable,
        };

        // The publisher is held exactly when the destination includes remote subscribers.
        if self.destination.includes_local() {
            // Local delivery follows the network send, which is the only await point: a publish
            // cancelled while waiting for queue space reaches no subscriber at all, rather than
            // only the local ones.
            if let Some(publisher) = &self.publisher {
                publisher.publish(msg.clone()).await;
            }
            self.dispatch.deliver(&msg, Origin::Local);
        } else if let Some(publisher) = &self.publisher {
            publisher.publish(msg).await;
        }

        Ok(())
    }
}
