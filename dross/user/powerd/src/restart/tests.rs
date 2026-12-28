extern crate std;
use super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    vec,
    vec::Vec,
};
struct Model {
    times: Vec<u64>,
    pos: usize,
    events: Rc<RefCell<Vec<Stage>>>,
    drops: Rc<Cell<u32>>,
    seal: Result<Reply, u8>,
    commit: Result<Reply, u8>,
}
impl Backend for Model {
    type Error = u8;
    fn now(&mut self) -> u64 {
        let time = self.times[self.pos.min(self.times.len() - 1)];
        self.pos += 1;
        time
    }
    fn seal(&mut self, _: Request) -> Result<Reply, u8> {
        self.events.borrow_mut().push(Stage::Inventory);
        self.seal
    }
    fn restart(&mut self, _: Request) -> Result<Reply, u8> {
        self.events.borrow_mut().push(Stage::Restart);
        self.commit
    }
}
impl Drop for Model {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}
fn setup() -> (Model, Rc<RefCell<Vec<Stage>>>, Rc<Cell<u32>>) {
    let events = Rc::new(RefCell::new(vec![]));
    let drops = Rc::new(Cell::new(0));
    (
        Model {
            times: vec![10, 11, 12, 13, 14],
            pos: 0,
            events: events.clone(),
            drops: drops.clone(),
            seal: Ok(Reply {
                status: Status::CommandAcknowledged,
                epoch: 7,
            }),
            commit: Ok(Reply {
                status: Status::CommandAcknowledged,
                epoch: 7,
            }),
        },
        events,
        drops,
    )
}
fn request() -> Request {
    Request {
        epoch: 7,
        deadline: 1000,
        drained: false,
    }
}
#[test]
fn acknowledged_command_still_retains_and_cannot_replay() {
    let (backend, events, drops) = setup();
    let mut c = Coordinator::new(backend);
    assert_eq!(c.run(request()), Ok(()));
    assert_eq!(*events.borrow(), vec![Stage::Inventory, Stage::Restart]);
    assert_eq!(
        c.state(),
        State::Retained {
            epoch: 7,
            stage: Stage::Restart
        }
    );
    assert_eq!(
        c.run(Request {
            epoch: 8,
            ..request()
        }),
        Err(Failure::Busy)
    );
    assert!(c.into_backend().is_err());
    assert_eq!(drops.get(), 0);
}
#[test]
fn every_inventory_refusal_prevents_any_smc_request() {
    for status in [
        Status::Unsupported,
        Status::Busy,
        Status::Invalid,
        Status::TimedOut,
        Status::Hardware,
    ] {
        let (mut b, events, drops) = setup();
        b.seal = Ok(Reply { status, epoch: 7 });
        let mut c = Coordinator::new(b);
        assert_eq!(c.run(request()), Err(Failure::Refused(status)));
        drop(c);
        assert_eq!(*events.borrow(), vec![Stage::Inventory]);
        assert_eq!(drops.get(), 0);
    }
}
#[test]
fn missing_or_wrong_epoch_inventory_cannot_restart() {
    for reply in [
        Err(3),
        Ok(Reply {
            status: Status::CommandAcknowledged,
            epoch: 8,
        }),
    ] {
        let (mut b, events, drops) = setup();
        b.seal = reply;
        let mut c = Coordinator::new(b);
        assert!(c.run(request()).is_err());
        drop(c);
        assert_eq!(*events.borrow(), vec![Stage::Inventory]);
        assert_eq!(drops.get(), 0);
    }
}
#[test]
fn deadline_and_regression_at_every_phase_never_continue_after_fault() {
    for index in 1..5 {
        for late in [false, true] {
            let (mut b, events, drops) = setup();
            b.times[index] = if late { 1000 } else { 0 };
            let mut c = Coordinator::new(b);
            let error = c.run(request());
            assert_eq!(
                error,
                Err(if late {
                    Failure::Deadline
                } else {
                    Failure::Clock
                })
            );
            let expected = if index == 1 {
                vec![]
            } else if index < 4 {
                vec![Stage::Inventory]
            } else {
                vec![Stage::Inventory, Stage::Restart]
            };
            assert_eq!(*events.borrow(), expected);
            assert!(c.run(request()).is_err());
            drop(c);
            assert_eq!(drops.get(), 0);
        }
    }
}
#[test]
fn accepted_commit_failure_or_late_reply_never_releases_owners() {
    for reply in [
        Err(3),
        Ok(Reply {
            status: Status::Hardware,
            epoch: 7,
        }),
        Ok(Reply {
            status: Status::CommandAcknowledged,
            epoch: 8,
        }),
    ] {
        let (mut b, events, drops) = setup();
        b.commit = reply;
        let mut c = Coordinator::new(b);
        assert!(c.run(request()).is_err());
        drop(c);
        assert_eq!(*events.borrow(), vec![Stage::Inventory, Stage::Restart]);
        assert_eq!(drops.get(), 0);
    }
}
#[test]
fn no_publication_ready_drop_and_extract_release_exactly_once() {
    let (b, _, drops) = setup();
    drop(Coordinator::new(b));
    assert_eq!(drops.get(), 1);
    let (b, events, drops) = setup();
    let mut c = Coordinator::new(b);
    assert_eq!(
        c.run(Request {
            epoch: 0,
            ..request()
        }),
        Err(Failure::Invalid)
    );
    assert!(events.borrow().is_empty());
    let b = c.into_backend().ok().unwrap();
    assert_eq!(drops.get(), 0);
    drop(b);
    assert_eq!(drops.get(), 1);
}
#[test]
fn expiry_after_frame_admission_retains_before_inventory_without_publication() {
    let (mut b, events, drops) = setup();
    b.times = vec![1000, 1001];
    let mut c = Coordinator::new(b);
    assert_eq!(c.run(request()), Err(Failure::Deadline));
    assert!(events.borrow().is_empty());
    assert_eq!(
        c.state(),
        State::Retained {
            epoch: 7,
            stage: Stage::Inventory
        }
    );
    drop(c);
    assert_eq!(drops.get(), 0);
}
#[test]
fn drained_flag_is_encoded_and_rejects_non_canonical_reserved_bytes() {
    for drained in [false, true] {
        let mut r = request();
        r.drained = drained;
        let b = r.encode(Route::Control);
        assert_eq!(b[4], u8::from(drained));
        assert_eq!(Request::decode(&b, 0, Route::Control, 10), Some(r));
        for bad in [2, 0xff] {
            let mut b = b;
            b[4] = bad;
            assert!(Request::decode(&b, 0, Route::Control, 10).is_none());
        }
    }
}

#[test]
fn routes_deadlines_attachments_and_reserved_bytes_are_not_authority() {
    let r = request();
    let routes = [Route::Control, Route::Inventory, Route::Smc];
    for route in routes {
        let b = r.encode(route);
        assert_eq!(Request::decode(&b, 0, route, 10), Some(r));
        for other in routes {
            if other != route {
                assert!(Request::decode(&b, 0, other, 10).is_none());
            }
        }
        for at in [0, 1, 2, 3, 4, 5, 6, 7, 24, 25, 26, 27, 28, 29, 30, 31] {
            let mut bad = b;
            bad[at] ^= 128;
            assert!(Request::decode(&bad, 0, route, 10).is_none());
        }
        for count in [1, 2, 16] {
            assert!(Request::decode(&b, count, route, 10).is_none());
        }
        let ok = Reply {
            status: Status::CommandAcknowledged,
            epoch: r.epoch,
        }
        .encode(route);
        assert!(Reply::decode(&ok, 0, route, r, 10).is_some());
        assert!(Reply::decode(&ok, 1, route, r, 10).is_none());
        assert!(Reply::decode(&ok, 0, route, r, r.deadline).is_none());
        for at in 16..32 {
            let mut bad = ok;
            bad[at] = 1;
            assert!(Reply::decode(&bad, 0, route, r, 10).is_none());
        }
    }
    for d in [0, 10, u64::MAX, MAX_NS + 11] {
        assert!(!valid_deadline(10, d));
    }
}
