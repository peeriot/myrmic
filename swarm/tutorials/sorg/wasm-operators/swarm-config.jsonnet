local s = import 'swarm.libsonnet';
local z = import 'zenoh.libsonnet';

z.router()
+ z.plugins.dev({
  orchestration: {},
  execution: {
    name: 'runtime',
  },
  db: s.db.load_from('../../target/wasm32v1-none/debug', max_depth=1),
})
