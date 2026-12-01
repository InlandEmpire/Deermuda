//! Glue: DirectPlay host + Quest3D server, still sans-IO (driven by `datagram` / `tick` with an explicit clock),
//! so tests can run whole sessions deterministically.

use std::net::SocketAddr;
use std::time::Instant;

use crate::dplay::{Event, Host, HostConfig, Outbox};
use crate::q3d_server::{Q3dConfig, Q3dServer};
use deermuda_proto::Guid;

pub struct Server {
    pub host: Host,
    pub q3d: Q3dServer,
    /// The server's author persona (author powers), once the game's network variables are loaded.
    pub author: Option<crate::author::Authoring>,
    epoch: Instant,
}

impl Server {
    pub fn new(host_cfg: HostConfig, q3d_cfg: Q3dConfig, now: Instant, instance_guid: Guid) -> Self {
        let host = Host::new(host_cfg, now, instance_guid);
        let q3d = Q3dServer::new(q3d_cfg, host.server_dpnid());
        Server { host, q3d, author: None, epoch: now }
    }

    fn route(&mut self, now: Instant, events: Vec<Event>, out: &mut Outbox) {
        for e in events {
            match e {
                Event::PlayerCreated { dpnid, name, .. } => self.q3d.player_joined(dpnid, &name),
                Event::PlayerDestroyed { dpnid, .. } => self.q3d.player_left(dpnid),
                Event::Receive { dpnid, data } => self.q3d.receive(dpnid, &data),
            }
        }
        self.push(now, out);
    }

    fn push(&mut self, now: Instant, out: &mut Outbox) {
        for s in self.q3d.take_output() {
            self.host.send(now, s.dpnid, &s.data, s.reliable);
        }
        self.host.flush(now, out);
    }

    pub fn datagram(&mut self, now: Instant, from: SocketAddr, data: &[u8], out: &mut Outbox) {
        let mut events = Vec::new();
        self.host.on_datagram(now, from, data, out, &mut events);
        self.route(now, events, out);
    }

    pub fn tick(&mut self, now: Instant, out: &mut Outbox) {
        let mut events = Vec::new();
        self.host.tick(now, out, &mut events);
        self.route(now, events, out);
        if let Some(a) = self.author.as_mut() {
            a.tick(&mut self.q3d, now);
        }
        let secs = now.duration_since(self.epoch).as_secs_f64();
        let host = &self.host;
        self.q3d.tick(secs, |d| host.send_queue_empty(d));
        self.push(now, out);
    }

    /// Send whatever the Quest3D server or console queued.
    pub fn flush(&mut self, now: Instant, out: &mut Outbox) {
        self.push(now, out);
    }

    pub fn shutdown(&mut self, now: Instant, out: &mut Outbox) {
        self.host.disconnect(now, 0);
        self.host.flush(now, out);
    }
}
