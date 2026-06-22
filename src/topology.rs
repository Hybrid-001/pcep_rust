//! Mock network topology with Traffic Engineering (TE) link metrics.
//!
//! Each node is identified by an IPv4 router-ID. Links are directed and carry
//! a TE metric and a maximum reservable bandwidth.

use parking_lot::RwLock;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::proto::Ipv4Addr;

/// A directed TE link between two nodes.
#[derive(Debug, Clone, Serialize)]
pub struct TeLink {
    pub from: Ipv4Addr,
    pub to: Ipv4Addr,
    /// TE metric (lower is better).
    pub metric: u32,
    /// Maximum reservable bandwidth in Mbps.
    pub max_bw: f32,
    /// Currently reserved bandwidth (used during path computation).
    pub reserved_bw: f32,
    /// Administrative group / link color (for filtering).
    pub admin_group: u32,
}

/// A node in the topology.
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub addr: Ipv4Addr,
    pub name: String,
    /// PCEP address where the node can be reached (if it's a PCC).
    pub is_pcc: bool,
}

#[derive(Debug, Serialize)]
pub struct TopologyView {
    pub nodes: Vec<Node>,
    pub links: Vec<TeLink>,
}

/// Thread-safe topology store backed by a RwLock.
#[derive(Clone)]
pub struct Topology {
    inner: Arc<RwLock<TopologyInner>>,
}

#[derive(Debug, Default)]
struct TopologyInner {
    nodes: BTreeMap<u32, Node>,
    /// Adjacency: source addr -> list of outgoing links.
    adj: HashMap<u32, Vec<TeLink>>,
}

impl Topology {
    pub fn new() -> Self {
        Self { inner: Arc::new(RwLock::new(TopologyInner::default())) }
    }

    pub fn add_node(&self, addr: Ipv4Addr, name: &str, is_pcc: bool) {
        let mut g = self.inner.write();
        g.nodes.insert(
            addr.as_u32(),
            Node { addr, name: name.to_string(), is_pcc },
        );
        g.adj.entry(addr.as_u32()).or_default();
    }

    pub fn add_link(&self, from: Ipv4Addr, to: Ipv4Addr, metric: u32, max_bw: f32) {
        let mut g = self.inner.write();
        let link = TeLink {
            from,
            to,
            metric,
            max_bw,
            reserved_bw: 0.0,
            admin_group: 0,
        };
        g.adj.entry(from.as_u32()).or_default().push(link);
    }

    pub fn add_link_bidir(
        &self,
        a: Ipv4Addr,
        b: Ipv4Addr,
        metric: u32,
        max_bw: f32,
    ) {
        self.add_link(a, b, metric, max_bw);
        self.add_link(b, a, metric, max_bw);
    }

    pub fn all_nodes(&self) -> Vec<Node> {
        self.inner.read().nodes.values().cloned().collect()
    }

    pub fn all_links(&self) -> Vec<TeLink> {
        self.inner.read().adj.values().flat_map(|v| v.iter().cloned()).collect()
    }

    pub fn view(&self) -> TopologyView {
        let g = self.inner.read();
        TopologyView {
            nodes: g.nodes.values().cloned().collect(),
            links: g.adj.values().flat_map(|v| v.iter().cloned()).collect(),
        }
    }

    /// Get the adjacency for a node (clone to avoid holding the lock).
    pub fn neighbors(&self, addr: Ipv4Addr) -> Vec<TeLink> {
        self.inner.read().adj.get(&addr.as_u32()).cloned().unwrap_or_default()
    }

    pub fn has_node(&self, addr: Ipv4Addr) -> bool {
        self.inner.read().nodes.contains_key(&addr.as_u32())
    }
}

// ---------------------------------------------------------------------------
// Default topology — a mock network for demo purposes.
// ---------------------------------------------------------------------------

/// Build a demo topology with 7 routers:
///
/// ```text
///  R1 --- R2 --- R3
///  |      |      |
///  R4 --- R5 --- R6
///         |      |
///         R7 ----+
/// ```
///
/// Each node has a loopback `/32` address 10.0.N.1.
/// Links are bidirectional with TE metrics and 10 Gbps capacity.
pub fn create_default_topology() -> Topology {
    let topo = Topology::new();

    let nodes = [
        (Ipv4Addr::new(10, 0, 1, 1), "R1", true),
        (Ipv4Addr::new(10, 0, 2, 1), "R2", true),
        (Ipv4Addr::new(10, 0, 3, 1), "R3", true),
        (Ipv4Addr::new(10, 0, 4, 1), "R4", false),
        (Ipv4Addr::new(10, 0, 5, 1), "R5", true),
        (Ipv4Addr::new(10, 0, 6, 1), "R6", true),
        (Ipv4Addr::new(10, 0, 7, 1), "R7", false),
    ];

    for (addr, name, is_pcc) in nodes {
        topo.add_node(addr, name, is_pcc);
    }

    // Bidirectional links with (metric, bandwidth_mbps)
    let links: [(Ipv4Addr, Ipv4Addr, u32, f32); 9] = [
        (Ipv4Addr::new(10, 0, 1, 1), Ipv4Addr::new(10, 0, 2, 1), 10, 10_000.0),
        (Ipv4Addr::new(10, 0, 2, 1), Ipv4Addr::new(10, 0, 3, 1), 10, 10_000.0),
        (Ipv4Addr::new(10, 0, 1, 1), Ipv4Addr::new(10, 0, 4, 1), 20, 10_000.0),
        (Ipv4Addr::new(10, 0, 2, 1), Ipv4Addr::new(10, 0, 5, 1), 20, 10_000.0),
        (Ipv4Addr::new(10, 0, 3, 1), Ipv4Addr::new(10, 0, 6, 1), 20, 10_000.0),
        (Ipv4Addr::new(10, 0, 4, 1), Ipv4Addr::new(10, 0, 5, 1), 10, 10_000.0),
        (Ipv4Addr::new(10, 0, 5, 1), Ipv4Addr::new(10, 0, 6, 1), 10, 10_000.0),
        (Ipv4Addr::new(10, 0, 5, 1), Ipv4Addr::new(10, 0, 7, 1), 30, 10_000.0),
        (Ipv4Addr::new(10, 0, 6, 1), Ipv4Addr::new(10, 0, 7, 1), 30, 10_000.0),
    ];

    for (a, b, metric, bw) in links {
        topo.add_link_bidir(a, b, metric, bw);
    }

    topo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_topology() {
        let topo = create_default_topology();
        assert!(topo.has_node(Ipv4Addr::new(10, 0, 1, 1)));
        assert_eq!(topo.all_nodes().len(), 7);
        // 9 bidirectional links = 18 directed links
        assert_eq!(topo.all_links().len(), 18);
    }

    #[test]
    fn test_neighbors() {
        let topo = create_default_topology();
        let n = topo.neighbors(Ipv4Addr::new(10, 0, 1, 1));
        assert_eq!(n.len(), 2); // R1 connects to R2 and R4
    }
}
