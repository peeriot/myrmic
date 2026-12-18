//! Queryable operation

use alloc::string::String;
use alloc::vec;

use embassy_sync::blocking_mutex::raw::{NoopRawMutex, RawMutex};
use embassy_sync::channel::DynamicReceiver;
use embassy_sync::pubsub::DynPublisher;

use zenoh_buffers::ZBuf;
use zenoh_protocol::core::key_expr::OwnedKeyExpr;
use zenoh_protocol::core::{Encoding, Reliability, WireExpr};
use zenoh_protocol::network::declare::QueryableId;
use zenoh_protocol::network::declare::common::ext::WireExprType;
use zenoh_protocol::network::declare::queryable::ext::QueryableInfoType;
use zenoh_protocol::network::ext::EntityGlobalIdType;
use zenoh_protocol::network::request::ext::{NodeIdType, QoSType as NQoSType};
use zenoh_protocol::network::{
    Declare, DeclareBody, DeclareQueryable, Mapping, NetworkBody, Response, ResponseFinal,
    UndeclareQueryable,
};
use zenoh_protocol::zenoh::reply::ReplyBody;
use zenoh_protocol::zenoh::{ConsolidationMode, Err, Put, Reply, ResponseBody};

use crate::clock::Clock;
use crate::dispatch::{Dispatch, Route, Routed};
use crate::network::OutgoingMessage;
use crate::ops::{Locality, Origin};
use crate::session::{Session, SessionError};

/// Query Token
///
/// Can be used to execute a query and then build a reply
///
/// Every query must be answered with [`Queryable::reply_to_query`] or [`Queryable::finish_query`]:
/// dropping a `Query` sends nothing to the get that issued it. For a remote get the router ends the
/// query with its own timeout error. A get of the same session has no router in between, so it
/// waits its full timeout and then yields [`GetResult::Timeout`](crate::ops::get::GetResult).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Query {
    /// Original ID of Request
    ///
    /// This needs to be contained in the reply so that the Response is connected to a Request
    request_id: u32,

    qos: NQoSType,

    /// Where the request comes from, which is where the responses go
    origin: Origin,

    /// Optionally included body data
    #[allow(dead_code)] // Doesn't have to be used
    pub body: Option<ZBuf>,
    /// Optionally included attachment
    #[allow(dead_code)] // Doesn't have to be used
    pub attachment: Option<ZBuf>,
}

/// Zenoh Queryable
///
/// Receives the queries whose origin its allowed origin includes, [`Locality::Any`] by default. The
/// responses to a query go back to where the query came from: the network for a remote get, the
/// dispatcher for a get of the same session.
///
/// The dispatcher drops a response to a get of the same session when the get's slot channel is
/// full, so that a get that is not polled never blocks the queryable; see
/// [`Get`](crate::ops::get::Get) for how this bounds the number of local queryables a get can
/// collect.
///
/// Dropping it frees its dispatcher slot and undeclares it to the router if the queue of outgoing
/// messages has room, which it does not wait for. When it has none, the router still routes
/// queries to it until the transport session ends, and it is not re-declared on the next one.
/// [`Self::undeclare`] waits for room instead.
///
/// The queue outlives the transport session, so an undeclaration queued while disconnected or
/// around a reconnect can reach the router on a transport session the queryable was not declared
/// on. The router then logs an `Unknown id` error, which is harmless.
pub struct Queryable<'a, M: RawMutex = NoopRawMutex> {
    session: Session<'a, M>,
    /// Sends responses to the network; only held when the allowed origin includes remote queries
    publisher: Option<DynPublisher<'a, OutgoingMessage>>,
    dispatch: &'a dyn Dispatch,
    /// The id the queryable is declared with
    qid: QueryableId,
    slot: usize,
    /// Whether the dispatcher slot is still claimed
    registered: bool,
    /// Whether there is nothing to undeclare to the router: the undeclaration is in the queue of
    /// outgoing messages, or the queryable was never declared to it
    undeclared: bool,
    receiver: DynamicReceiver<'a, Routed>,
    key_expr: OwnedKeyExpr,
    /// Which queries the queryable receives
    origin: Locality,
}

impl<'a, M: RawMutex> Queryable<'a, M> {
    /// Declare the queryable to the Network, receiving queries from [`Locality::Any`]
    pub async fn declare(
        session: Session<'a, M>,
        key: impl AsRef<str>,
    ) -> Result<Self, SessionError> {
        Self::declare_with_allowed_origin(session, key, Locality::Any).await
    }

    /// Declare the queryable, receiving only the queries whose origin `origin` includes
    ///
    /// A queryable restricted to [`Locality::SessionLocal`] is not declared to the Network.
    pub async fn declare_with_allowed_origin(
        session: Session<'a, M>,
        key: impl AsRef<str>,
        origin: Locality,
    ) -> Result<Self, SessionError> {
        let key_expr = OwnedKeyExpr::new(key.as_ref()).unwrap();

        debug!("Queryable declare on: {}", key_expr.as_str());

        let qid = session.get_new_qid();
        let msg = origin
            .includes_remote()
            .then(|| build_declare_msg(qid, key_expr.as_str()));

        // Grab the publisher before claiming a slot so an early failure doesn't leak a slot. A
        // queryable that only answers local queries never sends to the network.
        let publisher = origin
            .includes_remote()
            .then(|| session.publisher())
            .transpose()?;
        let dispatch = session.dispatch();
        let (slot, receiver) = session.register(Route::Queryable {
            key: String::from(key_expr.as_str()),
            origin,
            redeclare: msg.clone(),
        })?;

        // Built before the declaration is sent, so that dropping the future while it waits for
        // room frees the slot. Dropping it undeclares it all the same: the runner may have
        // declared it again from its slot meanwhile
        let queryable = Self {
            session,
            publisher,
            dispatch,
            qid,
            slot,
            registered: true,
            undeclared: msg.is_none(),
            receiver,
            key_expr,
            origin,
        };
        // Send the initial declare; re-declaration after a reconnect is handled centrally.
        if let (Some(publisher), Some(msg)) = (&queryable.publisher, msg) {
            publisher.publish(msg).await;
        }

        Ok(queryable)
    }

    /// Returns the queryable's key
    pub fn key(&self) -> String {
        String::from(self.key_expr.as_str())
    }

    /// The queries the queryable receives
    pub fn allowed_origin(&self) -> Locality {
        self.origin
    }

    /// Await query
    ///
    /// # Returns
    ///
    /// The query to be replied to, with [`Self::reply_to_query`] or [`Self::finish_query`]. See
    /// [`Query`] for what happens to a query that is never answered. Dropping the queryable also
    /// discards the queries it has received but not yet returned from here, with the same outcome.
    pub async fn wait_for_query(&mut self) -> Result<Query, SessionError> {
        trace!("Awaiting query");

        // The dispatcher only ever routes query requests to a queryable slot. Any other variant is
        // an internal routing bug: panic in debug/test builds to catch it, and in release firmware
        // log an error and skip it rather than bricking the device.
        loop {
            match self.receiver.receive().await {
                Routed::Query {
                    request_id,
                    qos,
                    body,
                    attachment,
                    origin,
                } => {
                    return Ok(Query {
                        request_id,
                        qos,
                        origin,
                        body,
                        attachment,
                    });
                }
                _ => {
                    debug_assert!(false, "queryable slot received a non-Query routed message");
                    error!("BUG: queryable slot received a non-Query routed message; skipping");
                }
            }
        }
    }

    /// Replies to query with data
    pub async fn reply_to_query(
        &self,
        query: Query,
        result: Result<ZBuf, ZBuf>,
    ) -> Result<(), SessionError> {
        let payload = match result {
            Ok(payload) => {
                debug!(
                    "Replying to query for {} with Ok(_)",
                    self.key_expr.as_str()
                );

                ResponseBody::Reply(Reply {
                    consolidation: ConsolidationMode::DEFAULT,
                    ext_unknown: vec![],
                    payload: ReplyBody::Put(Put {
                        timestamp: self.session.clock().and_then(Clock::timestamp),
                        encoding: Encoding::empty(),
                        ext_sinfo: None,
                        ext_attachment: None,
                        ext_unknown: vec![],
                        payload,
                    }),
                })
            }
            Err(payload) => {
                debug!(
                    "Replying to query for {} with Err(_)",
                    self.key_expr.as_str()
                );

                ResponseBody::Err(Err {
                    encoding: Encoding::empty(),
                    ext_sinfo: None,
                    ext_unknown: vec![],
                    payload,
                })
            }
        };

        // Fetch our ZID fresh so replies carry the correct id even after a reconnect. A local reply
        // does not wait for it: the dispatcher ignores it, and it is unset until the first
        // connection.
        let zid = match query.origin {
            Origin::Remote => Some(self.session.zid().await),
            Origin::Local => self.session.try_zid(),
        };

        // Respond to query
        self.respond(
            query.origin,
            OutgoingMessage {
                body: NetworkBody::Response(Response {
                    rid: query.request_id,
                    wire_expr: {
                        let mut wire = WireExpr::empty().with_suffix(self.key_expr.as_str());
                        wire.mapping = Mapping::Sender;
                        wire.to_owned()
                    },
                    payload,
                    ext_qos: query.qos,
                    ext_tstamp: None,
                    ext_respid: zid.map(|zid| EntityGlobalIdType {
                        zid,
                        // FIXME: Why is this important and how does it work?
                        eid: 0,
                    }),
                    ext_ts_stack: None,
                }),
                reliability: Reliability::Reliable,
            },
        )
        .await;

        self.finish_query(query).await
    }

    /// Undeclares the queryable to the router, which stops routing queries to it, and frees its
    /// dispatcher slot
    ///
    /// Unlike dropping it, this waits for room in the queue of outgoing messages, so the
    /// undeclaration is sent even when the queue is full. If the future is dropped before that,
    /// the queryable is undeclared as when it is dropped.
    pub async fn undeclare(mut self) {
        debug!("Queryable undeclare on: {}", self.key_expr.as_str());

        // Freed first, so that a transport session opening meanwhile does not leave the queryable
        // declared
        self.dispatch.unregister(self.slot);
        self.registered = false;
        if let (false, Some(publisher)) = (self.undeclared, &self.publisher) {
            publisher.publish(build_undeclare_msg(self.qid)).await;
            self.undeclared = true;
        }
    }

    /// Produces a final response without any data being returned
    ///
    /// # Warning
    ///
    /// This should be used only to reply to a query with no data (or to be used internally in this
    /// file).
    /// Using this in conjunction with `reply_to_query` will break Zenoh's logic.
    pub async fn finish_query(&self, query: Query) -> Result<(), SessionError> {
        // Signal that we don't have any more data to add to the response
        self.respond(
            query.origin,
            OutgoingMessage {
                body: NetworkBody::ResponseFinal(ResponseFinal {
                    rid: query.request_id,
                    ext_qos: query.qos,
                    ext_tstamp: None,
                }),
                reliability: Reliability::Reliable,
            },
        )
        .await;

        Ok(())
    }

    /// Send a response to a query coming from `origin`: through the link for a remote query, or
    /// straight to the dispatcher for a query of the same session.
    async fn respond(&self, origin: Origin, msg: OutgoingMessage) {
        match origin {
            // A remote query only reaches a queryable whose allowed origin includes remote
            // queries, which is exactly when the publisher is held. Without one, the query came
            // from another queryable, and the response has no way to the network.
            Origin::Remote => match &self.publisher {
                Some(publisher) => publisher.publish(msg).await,
                None => warn!(
                    "Dropping response to a remote query: queryable {} only accepts local queries",
                    self.key_expr.as_str()
                ),
            },
            Origin::Local => {
                self.dispatch.deliver(&msg, Origin::Local);
            }
        }
    }
}

impl<M: RawMutex> Drop for Queryable<'_, M> {
    fn drop(&mut self) {
        if self.registered {
            // Freed first, so that a transport session opening meanwhile does not leave the
            // queryable declared
            self.dispatch.unregister(self.slot);
        }
        if let (false, Some(publisher)) = (self.undeclared, &self.publisher) {
            debug!("Queryable undeclare on: {}", self.key_expr.as_str());

            if publisher
                .try_publish(build_undeclare_msg(self.qid))
                .is_err()
            {
                warn!(
                    "No room to undeclare the queryable on {}: it stays declared until the \
                     transport session ends",
                    self.key_expr.as_str()
                );
            }
        }
    }
}

/// Builds the `DeclareQueryable` network message for `key`, tagged with the unique `qid` so that
/// multiple queryables on the same session don't collide at the router.
fn build_declare_msg(qid: QueryableId, key: &str) -> OutgoingMessage {
    OutgoingMessage {
        body: NetworkBody::Declare(Declare {
            interest_id: None,
            ext_qos: NQoSType::DECLARE,
            ext_tstamp: None,
            ext_nodeid: NodeIdType::DEFAULT,
            body: DeclareBody::DeclareQueryable(DeclareQueryable {
                id: qid,
                wire_expr: WireExpr::empty().with_suffix(key).to_owned(),
                ext_info: QueryableInfoType::default(),
            }),
        }),
        reliability: Reliability::Reliable,
    }
}

/// Builds the `UndeclareQueryable` network message for the queryable `qid`
pub(crate) fn build_undeclare_msg(qid: QueryableId) -> OutgoingMessage {
    OutgoingMessage {
        body: NetworkBody::Declare(Declare {
            interest_id: None,
            ext_qos: NQoSType::DECLARE,
            ext_tstamp: None,
            ext_nodeid: NodeIdType::DEFAULT,
            body: DeclareBody::UndeclareQueryable(UndeclareQueryable {
                id: qid,
                ext_wire_expr: WireExprType::null(),
            }),
        }),
        reliability: Reliability::Reliable,
    }
}
