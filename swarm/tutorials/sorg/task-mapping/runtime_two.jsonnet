local z = import "zenoh.libsonnet";

z.router()
  + z.plugins.dev({
    execution: {
        name: 'runtime 2',
        tags: ['tag_two']
    },
  })
