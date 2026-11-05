//! Bounded CDC-ECM cancellation and parent-before-child USB route resume.
//! Ring/DMA owners remain with the caller on every failure.

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub endpoint: u8,
    /// Producer address plus DCS. The producer is never a Link TRB.
    pub dequeue: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Target,
    Stop,
    Stopped,
    Dequeue,
    Readback,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: Stage,
    pub endpoint: u8,
    pub state: u8,
    /// None means the bounded command wait timed out.
    pub completion: Option<u8>,
}
pub trait Host {
    fn state(&self, endpoint: u8) -> u8;
    fn dequeue(&self, endpoint: u8) -> u64;
    fn stop(&mut self, endpoint: u8) -> Option<u8>;
    fn set_dequeue(&mut self, endpoint: u8, dequeue: u64) -> Option<u8>;
}
pub fn cancel(host: &mut impl Host, targets: &[Target]) -> Result<(), Failure> {
    for (index, target) in targets.iter().enumerate() {
        let endpoint = target.endpoint;
        let failure = |stage, state, completion| Failure {
            stage,
            endpoint,
            state,
            completion,
        };
        if !(2..=31).contains(&endpoint)
            || target.dequeue & 0xe != 0
            || targets[..index]
                .iter()
                .any(|other| other.endpoint == endpoint)
        {
            return Err(failure(Stage::Target, 0, None));
        }
    }
    for target in targets {
        let endpoint = target.endpoint;
        let failure = |stage, state, completion| Failure {
            stage,
            endpoint,
            state,
            completion,
        };
        if host.state(endpoint) == 1 {
            let completion = host.stop(endpoint);
            if completion != Some(1) {
                return Err(failure(Stage::Stop, host.state(endpoint), completion));
            }
        }
        if host.state(endpoint) != 3 {
            return Err(failure(Stage::Stopped, host.state(endpoint), None));
        }
        let completion = host.set_dequeue(endpoint, target.dequeue);
        if completion != Some(1) {
            return Err(failure(Stage::Dequeue, host.state(endpoint), completion));
        }
        // Linux also checks the completed output-context address against the
        // requested enqueue pointer. DCS was supplied in the command itself.
        if host.state(endpoint) != 3 || host.dequeue(endpoint) & !0xf != target.dequeue & !0xf {
            return Err(failure(Stage::Readback, host.state(endpoint), completion));
        }
    }
    Ok(())
}

/// Retained USB tree, ordered with each parent before its children. A hub's
/// upstream link being awake says nothing about its downstream port states.
#[derive(Clone, Copy, Debug)]
pub struct ResumeNode {
    pub slot: u8,
    pub root: u8,
    pub depth: u8,
    pub hub: bool,
    pub parent: Option<ParentPort>,
}
#[derive(Clone, Copy, Debug)]
pub struct ParentPort { pub hub: u8, pub port: u8, pub superspeed: bool }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortStatus { pub status: u16, pub changes: u16 }
impl PortStatus {
    fn enabled(self, superspeed: bool) -> bool {
        let power = if superspeed { 0x200 } else { 0x100 };
        self.status & (power | 3 | 8 | 0x10) == power | 3
    }
    fn suspended(self, superspeed: bool) -> bool {
        if superspeed { self.status >> 5 & 15 == 3 } else { self.status & 4 != 0 }
    }
    fn ready(self, superspeed: bool) -> bool {
        self.enabled(superspeed) && if superspeed {
            // U1/U2 are not suspended: the mandatory EP0 probe wakes them.
            self.status >> 5 & 15 <= 2
        } else { self.status & 4 == 0 }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteStage { Topology, Status, Resume, Wake, ClearChange, Probe }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteFailure { pub stage: RouteStage, pub slot: u8, pub port: u8, pub status: Option<PortStatus> }
pub trait RouteHost {
    /// Every operation, including delays and EP0 probes, honors one deadline.
    fn status(&mut self, hub: u8, port: u8) -> Option<PortStatus>;
    fn resume_port(&mut self, hub: u8, port: u8, superspeed: bool) -> bool;
    fn clear_change(&mut self, hub: u8, port: u8, feature: u8) -> bool;
    fn probe(&mut self, slot: u8) -> bool;
    fn delay(&mut self, ms: u64) -> bool;
}

/// Linux hub.c usb_port_resume/finish_port_resume: resume the parent's port,
/// clear its wake change, observe recovery, then prove the child answers EP0.
/// No endpoint refill is licensed by this helper on any failure.
pub fn resume_routes(host: &mut impl RouteHost, nodes: &[ResumeNode]) -> Result<(), RouteFailure> {
    let failure = |stage, node: &ResumeNode, status| RouteFailure {
        stage, slot: node.slot, port: node.parent.map_or(0, |p| p.port), status,
    };
    // Validate the whole tree before any I/O, including ordering and parents.
    for (index, node) in nodes.iter().enumerate() {
        let valid = node.slot != 0 && node.root != 0 && node.depth <= 5
            && !nodes[..index].iter().any(|n| n.slot == node.slot)
            && match node.parent {
                None => node.depth == 0,
                Some(p) => p.port != 0 && p.port <= 31 && nodes[..index].iter().any(|n|
                    n.slot == p.hub && n.hub && n.root == node.root && n.depth + 1 == node.depth),
            };
        if !valid { return Err(failure(RouteStage::Topology, node, None)); }
    }
    for node in nodes {
        if let Some(p) = node.parent {
            let mut status = host.status(p.hub, p.port)
                .ok_or_else(|| failure(RouteStage::Status, node, None))?;
            if !status.enabled(p.superspeed) {
                return Err(failure(RouteStage::Status, node, Some(status)));
            }
            if status.suspended(p.superspeed) {
                if !host.resume_port(p.hub, p.port, p.superspeed) {
                    return Err(failure(RouteStage::Resume, node, Some(status)));
                }
                // Linux USB_RESUME_TIMEOUT, including USB2 resume signaling.
                if !host.delay(40) { return Err(failure(RouteStage::Wake, node, Some(status))); }
            }
            // Bound link training/status convergence to another100ms. The
            // host additionally bounds the complete tree with one deadline.
            for attempt in 0..=10 {
                if status.ready(p.superspeed) { break; }
                if attempt == 10 || !host.delay(10) {
                    return Err(failure(RouteStage::Wake, node, Some(status)));
                }
                status = host.status(p.hub, p.port)
                    .ok_or_else(|| failure(RouteStage::Status, node, None))?;
                if !status.enabled(p.superspeed) {
                    return Err(failure(RouteStage::Wake, node, Some(status)));
                }
            }
            let (bit, feature) = if p.superspeed { (6, 25) } else { (2, 18) };
            if status.changes & (1 << bit) != 0 && !host.clear_change(p.hub, p.port, feature) {
                return Err(failure(RouteStage::ClearChange, node, Some(status)));
            }
            // USB TRSMRCY before the first child transaction.
            if !host.delay(10) { return Err(failure(RouteStage::Wake, node, Some(status))); }
        }
        if !host.probe(node.slot) { return Err(failure(RouteStage::Probe, node, None)); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Fake {
        states: [u8; 32],
        pointers: [u64; 32],
        commands: Vec<(u8, u64)>,
        stop_result: Option<u8>,
        dequeue_result: Option<u8>,
        bad_readback: bool,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                states: [1; 32],
                pointers: [0; 32],
                commands: Vec::new(),
                stop_result: Some(1),
                dequeue_result: Some(1),
                bad_readback: false,
            }
        }
    }
    impl Host for Fake {
        fn state(&self, endpoint: u8) -> u8 {
            self.states[endpoint as usize]
        }
        fn dequeue(&self, endpoint: u8) -> u64 {
            self.pointers[endpoint as usize]
        }
        fn stop(&mut self, endpoint: u8) -> Option<u8> {
            self.commands.push((endpoint, 0));
            if self.stop_result == Some(1) {
                self.states[endpoint as usize] = 3;
            }
            self.stop_result
        }
        fn set_dequeue(&mut self, endpoint: u8, dequeue: u64) -> Option<u8> {
            assert_eq!(self.states[endpoint as usize], 3);
            self.commands.push((endpoint, dequeue));
            if self.dequeue_result == Some(1) && !self.bad_readback {
                self.pointers[endpoint as usize] = dequeue;
            }
            self.dequeue_result
        }
    }
    #[test]
    fn cancels_running_endpoints_at_producer_with_both_cycle_states() {
        let mut host = Fake::new();
        let targets = [
            Target {
                endpoint: 3,
                dequeue: 0x1001,
            },
            Target {
                endpoint: 4,
                dequeue: 0x2050,
            },
            Target {
                endpoint: 5,
                dequeue: 0x3001,
            },
        ];
        cancel(&mut host, &targets).unwrap();
        assert_eq!(
            host.commands,
            [
                (3, 0),
                (3, 0x1001),
                (4, 0),
                (4, 0x2050),
                (5, 0),
                (5, 0x3001)
            ]
        );
        assert!(targets.iter().all(|t| host.state(t.endpoint) == 3));
    }
    #[test]
    fn already_stopped_endpoint_does_not_receive_a_second_stop() {
        let mut host = Fake::new();
        host.states[3] = 3;
        cancel(
            &mut host,
            &[Target {
                endpoint: 3,
                dequeue: 0x1001,
            }],
        )
        .unwrap();
        assert_eq!(host.commands, [(3, 0x1001)]);
    }
    #[test]
    fn timeout_or_negative_ack_never_advances_an_uncertain_endpoint() {
        for result in [None, Some(19)] {
            let mut host = Fake::new();
            host.stop_result = result;
            let failure = cancel(
                &mut host,
                &[Target {
                    endpoint: 3,
                    dequeue: 0x1001,
                }],
            )
            .unwrap_err();
            assert_eq!((failure.stage, failure.completion), (Stage::Stop, result));
            assert_eq!(host.commands, [(3, 0)]);
            assert_eq!(host.pointers[3], 0);
        }
    }
    #[test]
    fn halted_endpoint_and_failed_dequeue_readback_are_rejected() {
        let target = [Target {
            endpoint: 3,
            dequeue: 0x1001,
        }];
        let mut host = Fake::new();
        host.states[3] = 2;
        assert_eq!(
            cancel(&mut host, &target).unwrap_err().stage,
            Stage::Stopped
        );
        assert!(host.commands.is_empty());
        for result in [None, Some(19)] {
            let mut host = Fake::new();
            host.dequeue_result = result;
            let failure = cancel(&mut host, &target).unwrap_err();
            assert_eq!((failure.stage, failure.completion), (Stage::Dequeue, result));
            assert_eq!(host.pointers[3], 0);
        }
        let mut host = Fake::new();
        host.bad_readback = true;
        assert_eq!(
            cancel(&mut host, &target).unwrap_err().stage,
            Stage::Readback
        );
    }
    #[test]
    fn invalid_or_duplicate_targets_are_rejected_before_any_command() {
        for targets in [
            [
                Target {
                    endpoint: 3,
                    dequeue: 0x1001,
                },
                Target {
                    endpoint: 3,
                    dequeue: 0x2001,
                },
            ],
            [
                Target {
                    endpoint: 3,
                    dequeue: 0x1001,
                },
                Target {
                    endpoint: 4,
                    dequeue: 0x2002,
                },
            ],
        ] {
            let mut host = Fake::new();
            assert_eq!(
                cancel(&mut host, &targets).unwrap_err().stage,
                Stage::Target
            );
            assert!(host.commands.is_empty());
        }
    }
}

#[cfg(test)]
mod route_tests {
    extern crate std;
    use super::*;
    use std::{collections::VecDeque, vec::Vec};
    #[derive(Debug,PartialEq,Eq)]
    enum Action { Status(u8,u8), Resume(u8,u8,bool), Clear(u8,u8,u8), Probe(u8), Delay(u64) }
    struct Fake {
        statuses: VecDeque<PortStatus>, fallback: Option<PortStatus>, actions: Vec<Action>,
        bad_probe: Option<u8>, delay_allowed: bool,
    }
    impl Fake {
        fn new(statuses:&[PortStatus])->Self {Self{statuses:statuses.iter().copied().collect(),
            fallback:Some(ready()),actions:Vec::new(),bad_probe:None,delay_allowed:true}}
    }
    impl RouteHost for Fake {
        fn status(&mut self,h:u8,p:u8)->Option<PortStatus>{self.actions.push(Action::Status(h,p));self.statuses.pop_front().or(self.fallback)}
        fn resume_port(&mut self,h:u8,p:u8,ss:bool)->bool{self.actions.push(Action::Resume(h,p,ss));true}
        fn clear_change(&mut self,h:u8,p:u8,f:u8)->bool{self.actions.push(Action::Clear(h,p,f));true}
        fn probe(&mut self,s:u8)->bool{self.actions.push(Action::Probe(s));self.bad_probe!=Some(s)}
        fn delay(&mut self,ms:u64)->bool{self.actions.push(Action::Delay(ms));self.delay_allowed}
    }
    fn ready()->PortStatus{PortStatus{status:0x203,changes:0}}
    fn tree()->[ResumeNode;3]{[
        ResumeNode{slot:1,root:3,depth:0,hub:true,parent:None},
        ResumeNode{slot:2,root:3,depth:1,hub:true,parent:Some(ParentPort{hub:1,port:3,superspeed:true})},
        ResumeNode{slot:6,root:3,depth:2,hub:false,parent:Some(ParentPort{hub:2,port:2,superspeed:true})},
    ]}
    #[test]
    fn wakes_and_probes_nested_hubs_before_their_children(){
        let asleep=PortStatus{status:0x263,changes:0x40};
        let awake=PortStatus{changes:0x40,..ready()};
        let mut host=Fake::new(&[asleep,awake,asleep,awake]);
        resume_routes(&mut host,&tree()).unwrap();
        let position=|a|host.actions.iter().position(|x|*x==a).unwrap();
        assert!(position(Action::Probe(1))<position(Action::Resume(1,3,true)));
        assert!(position(Action::Clear(1,3,25))<position(Action::Probe(2)));
        assert!(position(Action::Probe(2))<position(Action::Status(2,2)));
        assert!(position(Action::Clear(2,2,25))<position(Action::Probe(6)));
        assert_eq!(host.actions.last(),Some(&Action::Probe(6)));
    }
    #[test]
    fn usb2_uses_clear_suspend_and_its_own_change_feature(){
        let mut nodes=tree();nodes[1].parent.as_mut().unwrap().superspeed=false;
        let mut host=Fake::new(&[PortStatus{status:0x107,changes:4},PortStatus{status:0x103,changes:4}]);
        resume_routes(&mut host,&nodes[..2]).unwrap();
        assert!(host.actions.contains(&Action::Resume(1,3,false)));
        assert!(host.actions.contains(&Action::Clear(1,3,18)));
        assert!(host.actions.contains(&Action::Delay(40)));
    }
    #[test]
    fn idle_u1_u2_still_require_presence_probe_without_suspended_port_request(){
        for status in [0x223,0x243] {
            let mut host=Fake::new(&[PortStatus{status,changes:0}]);
            resume_routes(&mut host,&tree()[..2]).unwrap();
            assert!(host.actions.contains(&Action::Probe(2)));
            assert!(!host.actions.iter().any(|a|matches!(a,Action::Resume(..))));
        }
    }
    #[test]
    fn malformed_tree_is_rejected_atomically_before_io(){
        for nodes in [[tree()[1],tree()[0]], [tree()[0],tree()[0]]] {
            let mut host=Fake::new(&[]);
            assert_eq!(resume_routes(&mut host,&nodes).unwrap_err().stage,RouteStage::Topology);
            assert!(host.actions.is_empty());
        }
        let mut nodes=tree();nodes[1].root=4;
        let mut host=Fake::new(&[]);
        assert_eq!(resume_routes(&mut host,&nodes).unwrap_err().stage,RouteStage::Topology);
        assert!(host.actions.is_empty());
    }
    #[test]
    fn failed_parent_probe_status_or_wake_never_probes_a_child(){
        let mut host=Fake::new(&[]);host.bad_probe=Some(1);
        assert_eq!(resume_routes(&mut host,&tree()).unwrap_err().stage,RouteStage::Probe);
        assert_eq!(host.actions,[Action::Probe(1)]);
        for status in [0x202,0x201,0x20b,0x213] {
            let mut host=Fake::new(&[PortStatus{status,changes:0}]);
            assert_eq!(resume_routes(&mut host,&tree()).unwrap_err().stage,RouteStage::Status);
            assert!(!host.actions.contains(&Action::Probe(2)));
        }
        let mut host=Fake::new(&[]);host.fallback=Some(PortStatus{status:0x263,changes:0});
        assert_eq!(resume_routes(&mut host,&tree()).unwrap_err().stage,RouteStage::Wake);
        assert!(host.actions.iter().filter(|a|matches!(a,Action::Status(..))).count()<=11);
        assert!(!host.actions.contains(&Action::Probe(2)));
        let mut host=Fake::new(&[]);host.fallback=None;
        assert_eq!(resume_routes(&mut host,&tree()).unwrap_err().stage,RouteStage::Status);
        let mut host=Fake::new(&[PortStatus{status:0x263,changes:0}]);host.delay_allowed=false;
        assert_eq!(resume_routes(&mut host,&tree()).unwrap_err().stage,RouteStage::Wake);
        assert!(!host.actions.contains(&Action::Probe(2)));
    }
}
