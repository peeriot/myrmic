use introspection_client::v1::Client;
use introspection_common::v1::TOPIC_NODE_STATUS;
use test_framework::enable_test_logging;
use test_framework::wait_for_value;
use test_framework::{
    in_process,
    overlay::MulticastGroup,
    swarm::rt::{Running, Stopped},
};

use crate::integration::{assert_plugin_configured, wait_for_swarm_status};

#[test_framework::test]
async fn empty() -> anyhow::Result<()> {
    enable_test_logging("debug");

    // Arrange - client with a session on a multicast group nothing else is on
    let group = MulticastGroup::new_local();
    let session = zenoh::open(group.get_zenoh_config())
        .await
        .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?;
    let client = Client::new(session).await;

    // Act - request swarm status
    let status = client.swarm_status().await?;

    // Assert that we don't have any swarm nodes around
    assert!(status.is_empty());
    Ok(())
}

#[test_framework::test]
async fn one_node() -> anyhow::Result<()> {
    enable_test_logging("debug");

    // Arrange - one swarm node and a client
    let group = MulticastGroup::new_local();
    let node = in_process::StoppedRt::new(&group)
        .orchestration(Default::default())
        .db()
        .start()
        .await?;
    let client = Client::new(
        zenoh::open(group.get_zenoh_config())
            .await
            .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?,
    )
    .await;

    // Act - request swarm status
    let mut status = wait_for_swarm_status(&client, 1).await?;

    // Assert - We expect
    // - one status in the response
    // - the correct info about the orchestration and the filestore plugin
    // - the info that it is not connected to anything else

    assert_eq!(1, status.len());
    let node_status = status.swap_remove(0);

    assert_eq!(node.get_zid(), node_status.id);
    assert!(node_status.peers.is_empty());
    assert!(node_status.routers.is_empty());

    // check the plugin config
    let plugins = &node_status.plugins;
    assert_eq!(3, plugins.len());

    assert_plugin_configured(plugins, "introspection");
    assert_plugin_configured(plugins, "orchestration");
    Ok(())
}

#[test_framework::test]
async fn three_nodes() -> anyhow::Result<()> {
    enable_test_logging("debug");

    // Arrange - two peers and a router on one group, and a client
    let group = MulticastGroup::new_local();
    let peer = in_process::StoppedRt::new(&group)
        .orchestration(Default::default())
        .db()
        .start()
        .await?;
    let router = in_process::StoppedRt::new(&group)
        .router_mode()
        .execution(Default::default())
        .orchestration(Default::default())
        .start()
        .await?;
    let other_peer = in_process::StoppedRt::new(&group)
        .execution(Default::default())
        .start()
        .await?;
    let session = zenoh::open(group.get_zenoh_config())
        .await
        .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?;
    let client = Client::new(session).await;
    let (peer_zid, router_zid, other_peer_zid) =
        (peer.get_zid(), router.get_zid(), other_peer.get_zid());

    // Act - request swarm status
    let status = wait_for_swarm_status(&client, 3).await?;

    // Assert
    assert_eq!(3, status.len());
    for node_stat in status {
        if node_stat.id == peer_zid {
            assert_eq!(1, node_stat.peers.len());
            assert!(node_stat.peers.contains(&other_peer_zid));
            assert_eq!(1, node_stat.routers.len());
            assert!(node_stat.routers.contains(&router_zid));

            // check the plugin config
            let plugins = &node_stat.plugins;
            assert_eq!(3, plugins.len());

            assert_plugin_configured(plugins, "introspection");
            assert_plugin_configured(plugins, "orchestration");
        } else if node_stat.id == router_zid {
            assert_eq!(2, node_stat.peers.len());
            assert!(node_stat.peers.contains(&other_peer_zid));
            assert!(node_stat.peers.contains(&peer_zid));

            // check the plugin configa
            let plugins = &node_stat.plugins;
            assert_eq!(3, plugins.len());
            assert_plugin_configured(plugins, "introspection");
            assert_plugin_configured(plugins, "orchestration");
            assert_plugin_configured(plugins, "execution");
        } else if node_stat.id == other_peer_zid {
            assert_eq!(1, node_stat.peers.len());
            assert!(node_stat.peers.contains(&peer_zid));
            assert_eq!(1, node_stat.routers.len());
            assert!(node_stat.routers.contains(&router_zid));

            // check the plugin config
            let plugins = &node_stat.plugins;
            assert_eq!(2, plugins.len());
            assert_plugin_configured(plugins, "introspection");
            assert_plugin_configured(plugins, "execution");
        } else {
            panic!("unexpected node id")
        }
    }
    Ok(())
}

#[test_framework::test]
async fn own_status() -> anyhow::Result<()> {
    enable_test_logging("debug");

    // Arrange - one swarm node; client shares the node's session
    let group = MulticastGroup::new_local();
    let node = in_process::StoppedRt::new(&group)
        .orchestration(Default::default())
        .db()
        .start()
        .await?;
    let client = Client::new(node.get_session().clone()).await;

    // Act - request own node status
    let status = client.own_status().await?;

    // Assert - we get back our own node with the expected plugins
    assert_eq!(node.get_zid(), status.id);
    assert!(status.peers.is_empty());
    assert!(status.routers.is_empty());

    let plugins = &status.plugins;
    assert_eq!(3, plugins.len());
    assert_plugin_configured(plugins, "introspection");
    assert_plugin_configured(plugins, "orchestration");
    assert_plugin_configured(plugins, "db");
    Ok(())
}

/// A node that never answers must not cost the caller the answers of the others.
#[test_framework::test]
async fn a_silent_node_keeps_the_other_answers() -> anyhow::Result<()> {
    enable_test_logging("debug");

    // Arrange - one node that answers, and a session that takes the query and never replies
    let group = MulticastGroup::new_local();
    let node = in_process::StoppedRt::new(&group).db().start().await?;

    let silent = zenoh::open(group.get_zenoh_config())
        .await
        .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?;
    let queries = silent
        .declare_queryable(TOPIC_NODE_STATUS)
        .await
        .map_err(|err| anyhow::anyhow!("failed to declare the silent queryable: {err}"))?;

    let mut config = group.get_zenoh_config();
    config
        .insert_json5("queries_default_timeout", "1000")
        .map_err(|err| anyhow::anyhow!("failed to set the query timeout: {err}"))?;
    let session = zenoh::open(config)
        .await
        .map_err(|err| anyhow::anyhow!("failed to open a zenoh session: {err}"))?;
    let client = Client::new(session).await;

    // Act - query until the silent session got one; held, so it stays unanswered
    let mut held = vec![];
    let status = wait_for_value! { what: "a status query that reached both nodes";
        let status = client.swarm_status().await?;
        let before = held.len();
        while let Ok(Some(query)) = queries.try_recv() {
            held.push(query);
        }
        (held.len() > before && !status.is_empty()).then_some(status)
    }?;

    // Assert
    assert_eq!(1, status.len());
    assert_eq!(node.get_zid(), status[0].id);
    Ok(())
}
