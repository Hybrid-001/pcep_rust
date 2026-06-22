//! Path Computation Engine — Dijkstra shortest-path with bandwidth constraints.
//!
//! Given a topology, source, destination, and optional bandwidth requirement,
//! compute a least-cost path where every link on the path has sufficient
//! residual bandwidth.

use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::proto::{EroHop, EroObject, Ipv4Addr};
use crate::topology::Topology;

/// Result of a path computation request.
#[derive(Debug, Clone, Serialize)]
pub struct ComputedPath {
    pub request_id: u32,
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    /// Ordered list of hops (including source and destination).
    pub hops: Vec<Ipv4Addr>,
    /// Total TE metric along the path.
    pub total_metric: u32,
    /// Minimum residual bandwidth on any link along the path (bottleneck).
    pub min_bw: f32,
}

impl ComputedPath {
    /// Convert to an ERO (Explicit Route Object) for PCEP messages.
    pub fn to_ero(&self) -> EroObject {
        EroObject {
            hops: self
                .hops
                .iter()
                .map(|a| EroHop { addr: *a, loose: false })
                .collect(),
        }
    }
}

/// State for the Dijkstra priority queue.
#[derive(Clone)]
struct State {
    cost: u32,
    node: u32,
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost
    }
}

impl Eq for State {}

impl PartialOrd for State {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        // BinaryHeap is max-heap, so reverse ordering to get min-heap.
        Some(other.cost.cmp(&self.cost))
    }
}

impl Ord for State {
    fn cmp(&self, other: &Self) -> Ordering {
        self.partial_cmp(other).unwrap()
    }
}

/// Compute the shortest path from `src` to `dst` with optional bandwidth
/// constraint.
///
/// - `bandwidth_req`: if Some(bw), every link must have
///   `max_bw - reserved_bw >= bw`.
/// - `metric_type`: "te" uses the TE metric (default).
///
/// Returns `Ok(ComputedPath)` on success, or `Err(reason)` if no path exists.
pub fn compute_path(
    topo: &Topology,
    src: Ipv4Addr,
    dst: Ipv4Addr,
    bandwidth_req: Option<f32>,
    request_id: u32,
) -> Result<ComputedPath, String> {
    if !topo.has_node(src) {
        return Err(format!("source node {} not found in topology", src));
    }
    if !topo.has_node(dst) {
        return Err(format!("destination node {} not found in topology", dst));
    }

    // Dijkstra
    let mut dist: HashMap<u32, u32> = HashMap::new();
    let mut prev: HashMap<u32, u32> = HashMap::new();
    let mut bottleneck: HashMap<u32, f32> = HashMap::new();
    let mut visited = std::collections::HashSet::new();

    dist.insert(src.as_u32(), 0);
    bottleneck.insert(src.as_u32(), f32::INFINITY);

    let mut heap = BinaryHeap::new();
    heap.push(State { cost: 0, node: src.as_u32() });

    while let Some(State { cost, node }) = heap.pop() {
        if visited.contains(&node) {
            continue;
        }
        if node == dst.as_u32() {
            break;
        }
        visited.insert(node);

        let node_addr = Ipv4Addr::from_u32(node);
        for link in topo.neighbors(node_addr) {
            let neighbor = link.to.as_u32();

            // Bandwidth constraint check.
            if let Some(bw_req) = bandwidth_req {
                let residual = link.max_bw - link.reserved_bw;
                if residual < bw_req {
                    continue;
                }
            }

            let new_cost = cost + link.metric;
            let new_bottleneck = bottleneck
                .get(&node)
                .copied()
                .unwrap_or(f32::INFINITY)
                .min(link.max_bw - link.reserved_bw);

            let prev_dist = dist.get(&neighbor).copied().unwrap_or(u32::MAX);
            if new_cost < prev_dist {
                dist.insert(neighbor, new_cost);
                prev.insert(neighbor, node);
                bottleneck.insert(neighbor, new_bottleneck);
                heap.push(State { cost: new_cost, node: neighbor });
            }
        }
    }

    // Reconstruct path.
    if !dist.contains_key(&dst.as_u32()) {
        return Err(format!("no path found from {} to {}", src, dst));
    }

    let mut hops = vec![dst];
    let mut current = dst.as_u32();
    while current != src.as_u32() {
        let p = match prev.get(&current) {
            Some(p) => *p,
            None => return Err("path reconstruction failed".to_string()),
        };
        hops.push(Ipv4Addr::from_u32(p));
        current = p;
    }
    hops.reverse();

    Ok(ComputedPath {
        request_id,
        src,
        dst,
        hops,
        total_metric: dist[&dst.as_u32()],
        min_bw: bottleneck[&dst.as_u32()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::create_default_topology;

    #[test]
    fn test_direct_path() {
        let topo = create_default_topology();
        // R1 (10.0.1.1) -> R2 (10.0.2.1): direct link, metric 10
        let path = compute_path(&topo, Ipv4Addr::new(10, 0, 1, 1), Ipv4Addr::new(10, 0, 2, 1), None, 1)
            .unwrap();
        assert_eq!(path.total_metric, 10);
        assert_eq!(path.hops.len(), 2);
    }

    #[test]
    fn test_shortest_path() {
        let topo = create_default_topology();
        // R1 -> R3: shortest should be R1-R2-R3 (metric 20)
        // rather than R1-R4-R5-R6-R3 or R1-R2-R5-R6-R3
        let path = compute_path(&topo, Ipv4Addr::new(10, 0, 1, 1), Ipv4Addr::new(10, 0, 3, 1), None, 1)
            .unwrap();
        assert_eq!(path.total_metric, 20);
        assert_eq!(path.hops.len(), 3); // R1 -> R2 -> R3
    }

    #[test]
    fn test_r1_to_r7() {
        let topo = create_default_topology();
        // R1 -> R7: shortest is R1-R2-R5-R7 (10+20+30=60)
        // or R1-R2-R3-R6-R7 (10+10+20+30=70) or R1-R2-R5-R6-R7 (10+20+10+30=70)
        let path = compute_path(&topo, Ipv4Addr::new(10, 0, 1, 1), Ipv4Addr::new(10, 0, 7, 1), None, 1)
            .unwrap();
        assert_eq!(path.total_metric, 60);
        assert_eq!(path.hops.len(), 4); // R1 -> R2 -> R5 -> R7
    }

    #[test]
    fn test_bandwidth_constraint() {
        let topo = create_default_topology();
        // Request huge bandwidth to see if any path exists (all links have 10000 Mbps).
        let path = compute_path(
            &topo,
            Ipv4Addr::new(10, 0, 1, 1),
            Ipv4Addr::new(10, 0, 7, 1),
            Some(5000.0),
            1,
        )
        .unwrap();
        assert!(path.min_bw >= 5000.0);
    }

    #[test]
    fn test_no_path_with_excessive_bw() {
        let topo = create_default_topology();
        let result = compute_path(
            &topo,
            Ipv4Addr::new(10, 0, 1, 1),
            Ipv4Addr::new(10, 0, 7, 1),
            Some(999_999.0), // more than any link can provide
            1,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_unknown_node() {
        let topo = create_default_topology();
        let result = compute_path(
            &topo,
            Ipv4Addr::new(99, 0, 0, 1),
            Ipv4Addr::new(10, 0, 7, 1),
            None,
            1,
        );
        assert!(result.is_err());
    }
}
