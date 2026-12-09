local z = import "zenoh.libsonnet";

z.router()
  + z.plugins.dev({
    orchestration: {},
    execution: {
        name: 'runtime 3',
        tags: ['tag_three']
    },
  })
