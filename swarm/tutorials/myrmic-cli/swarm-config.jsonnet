local z = import "zenoh.libsonnet";
local s = import "swarm.libsonnet";

z.router()
+ z.plugins.dev({
  orchestration: {},
  execution: {},
  db: {},
})
