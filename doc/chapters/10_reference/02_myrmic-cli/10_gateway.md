---
covers:
  - swarm/myrmic-cli/src/cmd/gateway.rs                      # args
  - swarm/myrmic-cli/src/args.rs                             # --connect, --multicast-group
  - swarm/myrmic-cli/src/utils.rs                            # DEFAULT_MYRMIC_* defaults
  - swarm/swarm-gateway/src/lib.rs                           # port, fail-closed, anonymous, cookies, session inactivity
  - swarm/swarm-gateway/src/routes.rs                        # routing allow-list, lost-cell grace
  - swarm/sorg-execution/src/wasm/host_functions/gateway.rs  # first-come mounts
---

# myrmic gateway

## Name

`myrmic gateway` - Start a swarm gateway node

## Synopsis

```
myrmic gateway [OPTIONS]
```

## Description

Start a minimal swarm gateway node. The gateway exposes the swarm to the external world - it provides HTTP and WebSocket endpoints for external clients to send commands and publish events to cells,
and serves static web assets from the blob store.

A gateway can also run embedded inside a Myrmic runtime - see [runtime configuration](../01_configuration/01_runtime-configuration.md#gateway).

A gateway fails closed: a mount is only served when its routing entry has an `oidc` block (login required) or `anonymous: true`, or when the gateway runs with `--anonymous`. Everything else answers `403 Forbidden`, and the gateway logs why.

All mounts of one gateway share one browser origin, and the gateway does not isolate them from each other: a page served from one mount can call another mount's API, and the browser sends the user's cookies, the login included, along. A session token only works on the mount it was opened on, which stops script clients and misrouted requests, but not a hostile app served by the same gateway. Serve apps side by side on one gateway only when you trust all of them.

The gateway serves no application of its own. Cells declare how they should be served, and every gateway in the network picks the routes up from the shared route registry and serves them alike.

### Cell-declared routes

A cell declares the routing configuration by calling `myrmic_sdk::gateway::mount`, usually from its `init` handler:

```rust
#[myrmic_sdk::init]
fn init(md: Metadata) -> myrmic_sdk::Result<()> {
    let assets = myrmic_sdk::gateway::assets(md.id);
    assets.put("/index.html", include_bytes!("../dist/index.html"))?;

    myrmic_sdk::gateway::mount("/chat")
        .api("/api")     // HTTP: GET opens the event stream, POST sends a message
        .ws("/ws")       // WebSocket upgrade path
        .index("/index.html")
        .bind()
        .map_err(<&'static str>::from)?;
    Ok(())
}
```

Serving assets is as easy as just uploading them to the blob-store, with a convenience function via (`myrmic_sdk::gateway::assets`). The cell can populate the store however it likes. (compiled in with
`include_bytes!`, fetched from another cell, or written at runtime.)

The lifetime of the routing configuration is tied to the cell that declared it. If the owning cell goes, the routing config does as well. A cell lost without an undeploy can still be served for a short time (currently up to about 15 seconds), see [Gateway routes](../03_myrmic-sdk/06_external-systems/01_gateway-routes.md).

By default, mounts are first-come. A cell may re-mount its own path freely, but mounting a path another cell holds will fail.

A common pitfall is when embedding assets into the cell, you might need to increase the memory limits accordingly
(see [Cell and Application Configuration](../01_configuration/02_cell-and-application-configuration.md)).

### Routing configuration

As mentioned, the default configuration for a gateway acts on a first-come basis. The gateway can, however, declare a routing file, which is read once at startup, and acts as an authority. It can declare which
cell owns which routes, and OIDC configuration.

```json
{
  "routes": {
	"/chat": {
	  "srn": "chatty",
	  "oidc": {
		"application_base_url": "https://chat.example.org",
		"issuer": "https://id.example.org/realms/myrmic",
		"client_id": "chatty",
		"client_secret": "…",
		"scopes": [
		  "openid",
		  "profile",
		  "email"
		]
	  }
	},
	"/status": {
	  "srn": "status-page",
	  "anonymous": true
	}
  }
}
```

When a `routes` block is declared, it acts as an allow-list. Only serving mounts that appear in this block. This permits the gateway administrator to control what resources should be accessible.

The `srn` pins it to a specific cell, but can be omitted. The `oidc` block enables OIDC support for that route, and will only permit users that have the correct permissions.

`anonymous: true` serves the mount without a login. Its API then only reaches the mount's owner cell - a command naming any other cell is refused - and clients may not publish events through it. A route with neither `oidc` nor `anonymous` is refused. A route with both `oidc` and `anonymous: true` still requires the login, and stays limited to its owner cell with no client events.

## Options

`-p` / `--port PORT`

TCP port to bind the gateway on. Defaults to `8080`.

`--routing PATH`

Path to the routing configuration as described above. Without it, every mount is refused unless `--anonymous` is set.

`--anonymous`

Serve mounts that have no `oidc` block to anyone, without a login, with full API access. Meant for local development; the gateway logs a warning at startup. A route marked `anonymous: true` stays limited to its owner cell even with this flag.

`--over-https`

Serve behind HTTPS: session cookies are marked `Secure`, so browsers only send them back over TLS. Set this whenever a TLS terminator sits in front of the gateway. The gateway's own session cookie follows it too: it is then named `__Host-myrmic_gw` and marked `Secure`.

`--session-inactivity DURATION`

How long a session may sit idle before it expires, written as a human duration (`30s`, `2m`, `1h`). Defaults to two minutes, and is never shorter than two seconds.

`--connect ENDPOINT`

Join the swarm through this runtime endpoint instead of multicast discovery, for example from a container network where multicast does not reach the runtimes. May be repeated for fallback endpoints. Without this flag or `--multicast-group`, `DEFAULT_MYRMIC_CONNECT` sets one endpoint. A global flag, so it goes before `gateway`.

`--multicast-group ADDRESS:PORT`

Discover runtimes on this multicast group instead of the default `224.0.0.224:7446`. Without this flag or `--connect`, `DEFAULT_MYRMIC_MULTICAST_GROUP` sets the group. A global flag, so it goes before `gateway`. See [Operating a swarm](../../05_guides/09_operating-a-swarm.md) for both flags.

`-v` / `--verbose`

Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`

Prints help information.

## Examples

1. Start the gateway for local development, without a login, on the default port:

```bash
myrmic gateway --anonymous
```

2. Start the gateway on a custom port:

```bash
myrmic gateway --anonymous --port 9090
```

3. Serve only the routes in a configuration file, behind a TLS terminator, with a longer idle window:

```bash
myrmic gateway --routing ./routing.json --over-https --session-inactivity 15m
```

4. Join a swarm that is only reachable by endpoint:

```bash
myrmic --connect tcp/10.0.0.5:7447 gateway --anonymous --port 8080
```
