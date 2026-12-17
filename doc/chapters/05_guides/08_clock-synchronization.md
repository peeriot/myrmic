# Clock synchronization

A swarm of more than one machine needs their clocks to agree. Runtimes stamp every message with a hybrid logical clock built on the machine's own clock, so nodes whose clocks drift apart disagree about when things happened. Target a second or two of agreement - real trouble starts around a minute: a node can briefly lose its running cells while the swarm treats it as gone, and data can be written with future dates. A single machine needs nothing from this guide.

This guide shows how to check that your machines agree, how to keep them in step on a network without internet access, and how to make sure a runtime only starts once its clock is right. For how runtimes behave when clocks disagree, see [Clock synchronization in Operating a swarm](./09_operating-a-swarm.md#clock-synchronization).

## With internet access

Most Linux distributions already synchronize the clock over NTP: `systemd-timesyncd` on Debian, Ubuntu and Raspberry Pi OS, `chronyd` on RHEL, AlmaLinux, Fedora and openSUSE. Check on each machine:

```bash
timedatectl
```

```text
System clock synchronized: yes
              NTP service: active
```

If both lines say so on every machine, there is nothing to set up. Go on to [start runtimes after the clock is set](#start-runtimes-after-the-clock-is-set).

## Without internet access: a local time server

On a network with no route to the internet - a lab, a hotspot, a site without uplink - no machine can reach a public time server, so the clocks drift apart. Devices without a battery-backed clock make it worse: a Raspberry Pi boots with whatever time it last saved. ESP32 nodes have no clock of their own and take their time from the swarm, so they follow the Linux nodes.

What the swarm needs is for its nodes to agree, more than for any of them to be exactly right. Make one machine the time server and point the others at it. This uses chrony, which can serve time as well as follow it; `systemd-timesyncd` can only follow.

### 1. Install chrony on every Linux node

| Distribution family | Install |
|---|---|
| Debian, Ubuntu, Raspberry Pi OS | `sudo apt install chrony` (it replaces `systemd-timesyncd`) |
| RHEL, AlmaLinux, Fedora | `sudo dnf install chrony` (usually already installed) |

The configuration file is `/etc/chrony/chrony.conf` on Debian, Ubuntu and Raspberry Pi OS, and `/etc/chrony.conf` on RHEL, AlmaLinux and Fedora.

### 2. Configure the server

Pick the machine whose clock you trust most - ideally one with a battery-backed clock, such as a laptop, rather than a Raspberry Pi. Add these lines to its chrony configuration, with your network's address range:

```text
local stratum 10
allow 192.168.10.0/24
```

`local stratum 10` makes it serve its own clock when it has no upstream source, and `allow` lets the other nodes ask it. Then restart chrony, and on RHEL-family systems open the NTP port in the firewall:

```bash
sudo systemctl restart chronyd
sudo firewall-cmd --permanent --add-service=ntp && sudo firewall-cmd --reload   # RHEL, AlmaLinux, Fedora
```

If the server's clock is wrong, set it once by hand before any runtime starts, for example `sudo date -s '2026-12-24 09:00:00'`.

### 3. Configure each client

Add a line with the server's address to its chrony configuration, then restart chrony:

```text
server 192.168.10.1 iburst
```

```bash
sudo systemctl restart chronyd
```

Leave the default `makestep 1 3` in place: chrony may step the clock during its first three updates and only slews it gently after that. A configuration that steps at any time (`makestep 1 -1`) can make a running node's clock jump forward, which a runtime keeps until it restarts.

### 4. Check

On a client, the server should be marked `^*`, and the offset should be well under a second:

```bash
chronyc sources
chronyc tracking
```

On the server, `sudo chronyc clients` lists the nodes that have asked it for time.

## Start runtimes after the clock is set

A runtime's clock only moves forward, so a runtime that starts before its machine's clock is corrected keeps the wrong time until it restarts. Wait for chrony first:

```bash
chronyc waitsync 30 0.5 && myrmic runtimes start
```

This waits until the clock is within half a second, trying up to 30 times about ten seconds apart. `chronyc` comes with chrony; on a machine that still uses `systemd-timesyncd`, wait for `timedatectl` to report `System clock synchronized: yes` instead.

For a runtime [running as a service](./09_operating-a-swarm.md#running-as-a-service), enable chrony's wait service and order the runtime after it:

```bash
sudo systemctl enable chrony-wait.service
```

```ini
[Unit]
After=network-online.target time-sync.target
Wants=network-online.target time-sync.target
```

## See also

- [Operating a swarm](./09_operating-a-swarm.md) - how runtimes use their clocks, and what happens when they disagree.
- [Clock and wait](../10_reference/03_myrmic-sdk/03_scheduling-and-time/03_clock-and-wait.md) - the time a cell reads from the SDK.
