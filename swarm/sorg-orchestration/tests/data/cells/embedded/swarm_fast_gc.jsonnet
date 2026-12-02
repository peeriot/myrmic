local z = import "zenoh.libsonnet";
local s = import "swarm.libsonnet";

// Like swarm.jsonnet, with a fast db GC so that data expiry is observable in a test.
z.peer()
+ z.plugins.dev({
  orchestration: {
    init_timeout_secs: 2
  },
  db: { gc_interval: "100ms" },
})
