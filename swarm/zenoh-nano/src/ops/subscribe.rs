//! Subscribe Operation

use alloc::borrow::Cow;
use alloc::string::String;
use core::pin::pin;

use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::channel::{DynamicReceiver, Sender};
use embassy_sync::pubsub::DynImmediatePublisher;
use embassy_time::{Duration, Timer};
use zenoh_buffers::ZBuf;
use zenoh_protocol::core::{Reliability, WireExpr};
use zenoh_protocol::network::declare::SubscriberId;
use zenoh_protocol::network::declare::common::ext::WireExprType;
use zenoh_protocol::network::declare::ext::NodeIdType;
use zenoh_protocol::network::ext::QoSType as NQoSType;
use zenoh_protocol::network::{
    Declare, DeclareBody, DeclareSubscriber, NetworkBody, UndeclareSubscriber,
};

use crate::dispatch::{Dispatch, Route, Routed};
use crate::network::OutgoingMessage;
use crate::ops::Locality;
use crate::session::{Session, SessionError};

/// Zenoh Subscriber
///
/// Receives matching messages from its own dispatcher channel; the central dispatcher does the
/// keyexpr matching once and only delivers pushes that intersect this subscriber's key and come
/// from an origin the subscriber allows, [`Locality::Any`] by default.
///
/// Dropping it frees its dispatcher slot and undeclares it to the router if the queue of outgoing
/// messages has room, which it does not wait for. When it has none, the router still routes
/// publications to it until the transport session ends, and it is not re-declared on the next one.
/// [`Self::undeclare`] waits for room instead.
///
/// The queue outlives the transport session, so an undeclaration queued while disconnected or
/// around a reconnect can reach the router on a transport session the subscriber was not declared
/// on. The router then logs an `Unknown subscriber` error, which is harmless.
pub struct Subscriber<'a, S> {
    dispatch: &'a dyn Dispatch,
    /// Sends the undeclaration on drop, without waiting
    outgoing: DynImmediatePublisher<'a, OutgoingMessage>,
    /// The id the subscriber is declared with
    sid: SubscriberId,
    slot: usize,
    /// Whether the dispatcher slot is still claimed
    registered: bool,
    /// Whether there is nothing to undeclare to the router: the undeclaration is in the queue of
    /// outgoing messages, or the subscriber was never declared to it
    undeclared: bool,
    receiver: DynamicReceiver<'a, Routed>,
    key: S,
    /// Which publications the subscriber receives
    origin: Locality,
}

impl<'a, S: AsRef<str>> Subscriber<'a, S> {
    /// Returns the subscriber's key
    pub fn key(&self) -> Cow<'_, str> {
        self.key.as_ref().into()
    }

    /// The publications the subscriber receives
    pub fn allowed_origin(&self) -> Locality {
        self.origin
    }

    /// Declares the subscriber to the Network, receiving publications from [`Locality::Any`]
    pub async fn declare<M: RawMutex>(
        session: Session<'a, M>,
        key: S,
    ) -> Result<Self, SessionError> {
        Self::declare_with_allowed_origin(session, key, Locality::Any).await
    }

    /// Declares the subscriber, receiving only the publications whose origin `origin` includes
    ///
    /// A subscriber restricted to [`Locality::SessionLocal`] is not declared to the Network.
    pub async fn declare_with_allowed_origin<M: RawMutex>(
        session: Session<'a, M>,
        key: S,
        origin: Locality,
    ) -> Result<Self, SessionError> {
        debug!("Subscriber declare {}", key.as_ref());

        let sid = session.get_new_sid();
        let msg = origin
            .includes_remote()
            .then(|| build_declare_msg(sid, key.as_ref()));

        // Grab the publisher before claiming a slot so an early failure doesn't leak a slot. A
        // subscriber that is not declared to the network needs no outgoing slot.
        let publisher = msg.is_some().then(|| session.publisher()).transpose()?;
        let dispatch = session.dispatch();
        let (slot, receiver) = session.register(Route::Subscriber {
            key: String::from(key.as_ref()),
            origin,
            redeclare: msg.clone(),
        })?;

        // Built before the declaration is sent, so that dropping the future while it waits for
        // room frees the slot. Dropping it undeclares it all the same: the runner may have
        // declared it again from its slot meanwhile
        let subscriber = Self {
            dispatch,
            outgoing: session.immediate_publisher(),
            sid,
            slot,
            registered: true,
            undeclared: msg.is_none(),
            receiver,
            key,
            origin,
        };
        // Send the initial declare to the router. Re-declaration after a reconnect is handled
        // centrally by the dispatcher via the `redeclare` message stored above.
        if let (Some(publisher), Some(msg)) = (publisher, msg) {
            publisher.publish(msg).await;
        }

        Ok(subscriber)
    }

    /// Undeclares the subscriber to the router on `session`, the one it was declared on, so that
    /// the router stops routing publications to it, and frees its dispatcher slot
    ///
    /// Unlike dropping it, this waits for room in the queue of outgoing messages, so the
    /// undeclaration is sent even when the queue is full. If the future is dropped before that,
    /// the subscriber is undeclared as when it is dropped.
    ///
    /// # Errors
    ///
    /// If there are no more free publishers in the session. The subscriber is dropped all the
    /// same, which undeclares it if the queue has room.
    ///
    /// # Panics
    ///
    /// In debug builds, if `session` is not the one the subscriber was declared on.
    pub async fn undeclare<M: RawMutex>(
        mut self,
        session: Session<'a, M>,
    ) -> Result<(), SessionError> {
        debug_assert!(
            core::ptr::addr_eq(session.dispatch(), self.dispatch),
            "the subscriber is undeclared on a session it was not declared on"
        );
        debug!("Subscriber undeclare {} on {}", self.sid, self.key.as_ref());

        let publisher = (!self.undeclared)
            .then(|| session.publisher())
            .transpose()?;
        // Freed first, so that a transport session opening meanwhile does not leave the subscriber
        // declared
        self.dispatch.unregister(self.slot);
        self.registered = false;
        if let Some(publisher) = publisher {
            publisher.publish(build_undeclare_msg(self.sid)).await;
            self.undeclared = true;
        }

        Ok(())
    }

    /// Receive a message from the subscriber.
    pub async fn receive(&mut self) -> Result<ZBuf, SessionError> {
        let (_key, payload) = self.receive_raw().await?;
        Ok(payload)
    }

    /// Like [`Self::receive`], but also returns the keyexpr the message was
    /// published on. With a wildcard subscription, this is how the caller
    /// learns which concrete key actually fired.
    pub async fn receive_keyed(&mut self) -> Result<(String, ZBuf), SessionError> {
        self.receive_raw().await
    }

    async fn receive_raw(&mut self) -> Result<(String, ZBuf), SessionError> {
        // The dispatcher only ever routes pushes to a subscriber slot. Any other variant is an
        // internal routing bug: panic in debug/test builds to catch it, and in release firmware
        // log an error and skip it rather than bricking the device.
        loop {
            match self.receiver.receive().await {
                Routed::Push { key, payload } => break Ok((key, payload)),
                _ => {
                    debug_assert!(false, "subscriber slot received a non-Push routed message");
                    error!("BUG: subscriber slot received a non-Push routed message; skipping");
                }
            }
        }
    }

    /// Continuously receive messages and send them into the provided channel
    ///
    /// # Arguments
    /// - `sender`: The channel sender to send received messages into
    /// - `await_on_full`: The duration to wait when the channel is full before dropping the message
    ///
    /// # Returns
    /// - `Ok(())`: The operation completed successfully
    /// - `Err(SessionError)`: An error occurred
    pub async fn run_receive_into<const N: usize>(
        &mut self,
        sender: Sender<'_, impl RawMutex, ZBuf, N>,
        await_on_full: Duration,
    ) -> Result<(), SessionError> {
        loop {
            let msg = self.receive().await?;

            let mut timeout = pin!(Timer::after(await_on_full));
            let mut send = pin!(sender.send(msg));

            if let Either::Second(()) = select(&mut send, &mut timeout).await {
                warn!("Dropping received message because the channel is full");
            }
        }
    }
}

impl<S> Drop for Subscriber<'_, S> {
    fn drop(&mut self) {
        if self.registered {
            // Freed first, so that a transport session opening meanwhile does not leave the
            // subscriber declared
            self.dispatch.unregister(self.slot);
        }
        if !self.undeclared {
            debug!("Subscriber undeclare {}", self.sid);

            if self
                .outgoing
                .try_publish(build_undeclare_msg(self.sid))
                .is_err()
            {
                warn!(
                    "No room to undeclare the subscriber {}: it stays declared until the \
                     transport session ends",
                    self.sid
                );
            }
        }
    }
}

/// Builds the `DeclareSubscriber` network message for `key`.
fn build_declare_msg(sid: SubscriberId, key: &str) -> OutgoingMessage {
    OutgoingMessage {
        body: NetworkBody::Declare(Declare {
            interest_id: None,
            ext_qos: NQoSType::DECLARE,
            ext_tstamp: None,
            ext_nodeid: NodeIdType::DEFAULT,
            body: DeclareBody::DeclareSubscriber(DeclareSubscriber {
                id: sid,
                wire_expr: WireExpr::empty().with_suffix(key).to_owned(),
            }),
        }),
        reliability: Reliability::Reliable,
    }
}

/// Builds the `UndeclareSubscriber` network message for the subscriber `sid`
pub(crate) fn build_undeclare_msg(sid: SubscriberId) -> OutgoingMessage {
    OutgoingMessage {
        body: NetworkBody::Declare(Declare {
            interest_id: None,
            ext_qos: NQoSType::DECLARE,
            ext_tstamp: None,
            ext_nodeid: NodeIdType::DEFAULT,
            body: DeclareBody::UndeclareSubscriber(UndeclareSubscriber {
                id: sid,
                ext_wire_expr: WireExprType::null(),
            }),
        }),
        reliability: Reliability::Reliable,
    }
}
