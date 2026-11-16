//! CPU register model of the actual held-owner/deadline state machine.
extern crate std;
use super::*;
use std::{cell::RefCell, rc::Rc, vec::Vec};
#[derive(Default)]
struct Model {
    words: [u32; 6],
    writes: Vec<(usize, u32)>,
    unstable: bool,
    delay_reset: bool,
}
impl Registers for Rc<RefCell<Model>> {
    fn read32(&mut self, o: usize) -> u32 {
        let mut m = self.borrow_mut();
        if o == wdt::STATUS && m.unstable {
            m.words[3] += 2;
        }
        m.words[o / 4]
    }
    fn write32(&mut self, o: usize, v: u32) {
        let mut m = self.borrow_mut();
        m.writes.push((o, v));
        m.words[o / 4] = v;
        if o == wdt::RESET && !m.delay_reset {
            m.words[3] = 0;
        }
    }
    fn barrier(&mut self) {}
}
fn fixture() -> (Core<Rc<RefCell<Model>>>, Rc<RefCell<Model>>) {
    let m = Rc::new(RefCell::new(Model::default()));
    let mut owner = Owner::new(m.clone());
    let p = Profile::source_millis(BARK_MS, BITE_MS).unwrap();
    let s = owner
        .arm(p, &unsafe { RecoveryPermit::for_reviewed_qualification() })
        .unwrap();
    let mut core = Core::new(owner, p, 0, 0, s, 17).unwrap_or_else(|_| panic!("fixture"));
    core.ready = true;
    (core, m)
}
fn at(m: &Rc<RefCell<Model>>, now: u64) {
    m.borrow_mut().words[3] = ((now * 32765 / 1_000_000_000) as u32) << 1;
}
#[test]
fn healthy_borrows_return_to_armed_owner_without_any_pet_or_disarm() {
    let (mut c, m) = fixture();
    let initial = m.borrow().writes.clone();
    at(&m, 10_000_000);
    let t = c
        .borrow(Kind::Power(1), 10_000_000, POWER_BUDGET_NS)
        .unwrap();
    assert_eq!(
        c.borrow(Kind::Pas, 10_000_000, PAS_BUDGET_NS),
        Err(Error::Busy)
    );
    at(&m, 20_000_000);
    c.verify(t, 20_000_000, 1_000_000_000).unwrap();
    c.complete(t, 20_000_000).unwrap();
    at(&m, 30_000_000);
    let p = c.borrow(Kind::Pas, 30_000_000, PAS_BUDGET_NS).unwrap();
    c.complete(p, 30_000_000).unwrap();
    assert_eq!(c.state, State::Armed);
    assert!(c.active.is_none());
    assert_eq!(m.borrow().words[2], 1);
    assert_eq!(m.borrow().writes, initial);
}
#[test]
fn late_admission_and_deadline_extension_are_refused() {
    let (mut c, m) = fixture();
    at(&m, 9_000_000_000);
    assert_eq!(
        c.borrow(Kind::Power(1), 9_000_000_000, POWER_BUDGET_NS),
        Err(Error::TimedOut)
    );
    let t = c.borrow(Kind::Pas, 9_000_000_000, PAS_BUDGET_NS).unwrap();
    assert_eq!(c.verify(t, 9_000_000_000, u64::MAX), Err(Error::TimedOut));
    assert_eq!(c.state, State::Faulted);
    assert_eq!(m.borrow().words[2], 1);
}
#[test]
fn wrong_epoch_abandoned_borrow_and_counter_reset_stay_faulted() {
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow(Kind::Mss, 10_000_000, MSS_BUDGET_NS).unwrap();
    let mut wrong = t;
    wrong.epoch += 1;
    assert_eq!(
        c.verify(wrong, 10_000_000, 20_000_000),
        Err(Error::AccessDenied)
    );
    assert_eq!(c.state, State::Faulted);
    assert!(c.complete(t, 10_000_000).is_err());
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow(Kind::Pas, 10_000_000, PAS_BUDGET_NS).unwrap();
    c.abandon(t);
    assert_eq!(c.complete(t, 10_000_000), Err(Error::AccessDenied));
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow(Kind::Pas, 10_000_000, PAS_BUDGET_NS).unwrap();
    m.borrow_mut().words[3] = 0;
    assert_eq!(
        c.verify(t, 10_000_001, 20_000_000),
        Err(Error::AccessDenied)
    );
}
#[test]
fn readback_fault_stopped_clock_and_unstable_samples_never_disable() {
    for fault in 0..5 {
        let (mut c, m) = fixture();
        at(&m, 10_000_000);
        let t = c.borrow(Kind::Pas, 10_000_000, PAS_BUDGET_NS).unwrap();
        let writes = m.borrow().writes.clone();
        match fault {
            0 => m.borrow_mut().words[2] = 0,
            1 => m.borrow_mut().words[4] += 1,
            2 => m.borrow_mut().words[5] += 1,
            3 => m.borrow_mut().unstable = true,
            _ => {}
        }
        let now = if fault == 4 { 20_000_000 } else { 10_000_001 };
        assert!(c.verify(t, now, 30_000_000).is_err());
        assert_eq!(c.state, State::Faulted);
        assert_eq!(m.borrow().writes, writes);
    }
}

#[test]
fn expired_completion_keeps_hardware_armed_and_custody_faulted() {
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c
        .borrow(Kind::Power(1), 10_000_000, POWER_BUDGET_NS)
        .unwrap();
    let writes = m.borrow().writes.clone();
    at(&m, 6_000_000_000);
    assert_eq!(c.complete(t, 6_000_000_000), Err(Error::TimedOut));
    assert_eq!(c.state, State::Faulted);
    assert_eq!(m.borrow().words[2], 1);
    assert_eq!(m.borrow().writes, writes);
}

#[test]
fn mss_is_one_shot_clips_to_remaining_bark_and_refuses_late_window() {
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow_mss(10_000_000).unwrap();
    assert_eq!(t.expires, 12_010_000_000);
    c.complete(t, 10_000_000).unwrap();
    assert_eq!(c.borrow_mss(10_000_000), Err(Error::AccessDenied));
    let (mut c, m) = fixture();
    at(&m, 11_000_000_000);
    let t = c.borrow_mss(11_000_000_000).unwrap();
    let bark = u64::from(c.profile.bark_ticks()) * 1_000_000_000 / MAX_HZ;
    assert_eq!(t.expires, bark - MARGIN_NS);
    assert!(t.expires - 11_000_000_000 >= MSS_MIN_BUDGET_NS);
    assert_eq!(c.borrow_mss(11_000_000_000), Err(Error::AccessDenied));
    let (mut c, m) = fixture();
    at(&m, 11_500_000_000);
    assert_eq!(c.borrow_mss(11_500_000_000), Err(Error::TimedOut));
    assert!(c.active.is_none());
    assert_eq!(m.borrow().words[2], 1);
}

#[test]
fn adsp_lifecycle_is_distinct_one_shot_clipped_and_never_pets_or_renews() {
    let (mut c,m)=fixture();let writes=m.borrow().writes.clone();at(&m,10_000_000);
    let t=c.borrow_adsp_lifecycle(10_000_000).unwrap();
    assert_eq!(t.kind,Kind::AdspLifecycle);assert_eq!(t.expires,12_010_000_000);
    assert_eq!(c.borrow_mss(10_000_000),Err(Error::Busy));assert!(!c.mss_used);
    assert_eq!(c.borrow_rmtfs_snapshot(10_000_000),Err(Error::Busy));assert!(!c.rmtfs_used);
    assert_eq!(c.borrow_adsp_lifecycle(10_000_000),Err(Error::AccessDenied));
    at(&m,20_000_000);c.verify(t,20_000_000,t.expires).unwrap();
    assert_eq!(m.borrow().writes,writes);assert_eq!(m.borrow().words[2],1);
    // Even a future explicit healthy terminal handoff cannot renew a lifecycle.
    c.complete(t,20_000_000).unwrap();assert_eq!(c.borrow_adsp_lifecycle(20_000_000),Err(Error::AccessDenied));
    assert_eq!(m.borrow().writes,writes);
    let(mut c,m)=fixture();at(&m,11_000_000_000);let t=c.borrow_adsp_lifecycle(11_000_000_000).unwrap();
    let bark=u64::from(c.profile.bark_ticks())*1_000_000_000/MAX_HZ;
    assert_eq!(t.expires,bark-MARGIN_NS);assert!(t.expires-11_000_000_000>=ADSP_LIFECYCLE_MIN_NS);
    let(mut c,m)=fixture();at(&m,11_500_000_000);assert_eq!(c.borrow_adsp_lifecycle(11_500_000_000),Err(Error::TimedOut));
    assert!(!c.adsp_used);assert!(c.active.is_none());
}

#[test]
fn adsp_lifecycle_absent_busy_expired_abandoned_and_foreign_ticket_refuse() {
    let(mut c,m)=fixture();c.ready=false;assert_eq!(c.borrow_adsp_lifecycle(0),Err(Error::NotSupported));assert!(!c.adsp_used);
    c.ready=true;at(&m,10_000_000);let power=c.borrow(Kind::Power(6),10_000_000,POWER_BUDGET_NS).unwrap();
    assert_eq!(c.borrow_adsp_lifecycle(10_000_000),Err(Error::Busy));assert!(!c.adsp_used);c.complete(power,10_000_000).unwrap();
    let t=c.borrow_adsp_lifecycle(10_000_000).unwrap();let mut foreign=t;foreign.epoch+=1;
    assert_eq!(c.verify(foreign,10_000_000,t.expires),Err(Error::AccessDenied));assert_eq!(c.state,State::Faulted);
    let(mut c,m)=fixture();at(&m,10_000_000);let t=c.borrow_adsp_lifecycle(10_000_000).unwrap();
    at(&m,t.expires);assert!(c.verify(t,t.expires,t.expires).is_err());assert_eq!(c.state,State::Faulted);
    let(mut c,m)=fixture();let writes=m.borrow().writes.clone();at(&m,10_000_000);let t=c.borrow_adsp_lifecycle(10_000_000).unwrap();
    c.abandon(t);assert_eq!(c.state,State::Faulted);assert_eq!(m.borrow().writes,writes);
}

#[test]
fn ufs_handoff_has_exclusive_fixed_deadline_and_never_pets_the_watchdog() {
    let (mut c, m) = fixture();
    let writes = m.borrow().writes.clone();
    at(&m, 10_000_000);
    let t = c.borrow(Kind::UfsHandoff, 10_000_000, UFS_HANDOFF_BUDGET_NS).unwrap();
    assert_eq!(t.expires, 2_010_000_000);
    assert_eq!(c.borrow(Kind::Pas, 10_000_000, PAS_BUDGET_NS), Err(Error::Busy));
    at(&m, 20_000_000);
    c.verify(t, 20_000_000, t.expires).unwrap();
    c.complete(t, 20_000_000).unwrap();
    assert!(c.active.is_none());
    assert_eq!(c.state, State::Armed);
    assert_eq!(m.borrow().words[2], 1);
    assert_eq!(m.borrow().writes, writes);

    let (mut c, m) = fixture();
    at(&m, 12_000_000_000);
    assert_eq!(c.borrow(Kind::UfsHandoff, 12_000_000_000, UFS_HANDOFF_BUDGET_NS), Err(Error::TimedOut));
    assert!(c.active.is_none());
    assert_eq!(m.borrow().words[2], 1);

    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow(Kind::UfsHandoff, 10_000_000, UFS_HANDOFF_BUDGET_NS).unwrap();
    c.abandon(t);
    assert_eq!(c.complete(t, 10_000_000), Err(Error::AccessDenied));
    assert_eq!(m.borrow().words[2], 1);
}

#[test]
fn wlfw_window_is_one_shot_needs_six_seconds_and_takes_what_is_left_up_to_ten() {
    let (mut c, m) = fixture();
    let writes = m.borrow().writes.clone();
    at(&m, 2_000_000_000);
    let t = c.borrow_wlfw_discovery(2_000_000_000).unwrap();
    assert_eq!(t.kind, Kind::WlfwDiscovery);
    assert_eq!(t.expires, 12_000_000_000, "capped at the maximum budget");
    assert_eq!(c.borrow(Kind::UfsHandoff, 2_000_000_000, UFS_HANDOFF_BUDGET_NS), Err(Error::Busy));
    c.verify(t, 2_000_000_000, t.expires).unwrap();
    c.complete(t, 2_000_000_000).unwrap();
    assert_eq!(c.borrow_wlfw_discovery(2_000_000_000), Err(Error::AccessDenied));
    assert_eq!(m.borrow().words[2], 1);
    // Its healthy completion is the one WLFW pet (see the WLAN start tests).
    assert_eq!(m.borrow().writes.len(), writes.len() + 1);
    assert_eq!(m.borrow().writes[writes.len()].0, wdt::RESET);

    // Later, the window ends one margin before the boot guard's bark.
    let (mut c, m) = fixture();
    at(&m, 6_000_000_000);
    let t = c.borrow_wlfw_discovery(6_000_000_000).unwrap();
    let bark = u64::from(Profile::source_millis(BARK_MS, BITE_MS).unwrap().bark_ticks()) * 1_000_000_000 / MAX_HZ;
    assert_eq!(t.expires, bark - MARGIN_NS);
    c.verify(t, 6_000_000_000, t.expires).unwrap();

    let (mut c, m) = fixture();
    at(&m, 8_000_000_000);
    assert_eq!(c.borrow_wlfw_discovery(8_000_000_000), Err(Error::TimedOut));
    assert!(!c.wlfw_used);
    assert!(c.active.is_none());
    assert_eq!(m.borrow().words[2], 1);
}

#[test]
fn readonly_adsp_inventory_has_a_distinct_short_guard_and_no_control_writes() {
    let (mut c, m) = fixture();
    let writes = m.borrow().writes.clone();
    at(&m, 10_000_000);
    let ticket = c.borrow(Kind::AdspInventory, 10_000_000, ADSP_INVENTORY_BUDGET_NS).unwrap();
    assert_eq!(ticket.kind, Kind::AdspInventory);
    assert_eq!(ticket.expires, 1_010_000_000);
    assert_eq!(c.borrow(Kind::Power(6), 10_000_000, POWER_BUDGET_NS), Err(Error::Busy));
    at(&m, 20_000_000);
    c.verify(ticket, 20_000_000, ticket.expires).unwrap();
    c.complete(ticket, 20_000_000).unwrap();
    assert_eq!(c.state, State::Armed); assert!(c.active.is_none());
    assert_eq!(m.borrow().writes, writes); assert_eq!(m.borrow().words[2], 1);
    let (mut c, m) = fixture(); at(&m, 13_000_000_000);
    assert_eq!(c.borrow(Kind::AdspInventory, 13_000_000_000, ADSP_INVENTORY_BUDGET_NS), Err(Error::TimedOut));
    assert!(c.active.is_none());
}

#[test]
fn readonly_touch_discovery_has_fixed_four_second_guard_and_no_watchdog_writes() {
    let (mut c, m) = fixture(); let writes=m.borrow().writes.clone();
    at(&m,10_000_000);
    let t=c.borrow(Kind::TouchDiscover,10_000_000,TOUCH_DISCOVER_BUDGET_NS).unwrap();
    assert_eq!(t.expires,4_010_000_000);
    assert_eq!(c.borrow(Kind::Power(5),10_000_000,POWER_BUDGET_NS),Err(Error::Busy));
    at(&m,20_000_000);c.verify(t,20_000_000,t.expires).unwrap();c.complete(t,20_000_000).unwrap();
    assert!(c.active.is_none());assert_eq!(c.state,State::Armed);assert_eq!(m.borrow().writes,writes);
    let (mut c,m)=fixture();at(&m,10_000_000);let t=c.borrow(Kind::TouchDiscover,10_000_000,TOUCH_DISCOVER_BUDGET_NS).unwrap();
    at(&m,t.expires);assert!(c.verify(t,t.expires,t.expires).is_err());assert_eq!(c.state,State::Faulted);
    let (mut c,m)=fixture();at(&m,10_000_000);let t=c.borrow(Kind::TouchDiscover,10_000_000,TOUCH_DISCOVER_BUDGET_NS).unwrap();c.abandon(t);assert_eq!(c.state,State::Faulted);
    let (mut c,m)=fixture();at(&m,10_000_000_000);assert_eq!(c.borrow(Kind::TouchDiscover,10_000_000_000,TOUCH_DISCOVER_BUDGET_NS),Err(Error::TimedOut));assert!(c.active.is_none());
}

#[test]
fn touch_configure_and_poll_have_distinct_fixed_nonrenewing_windows(){
    let(mut c,m)=fixture();let writes=m.borrow().writes.clone();at(&m,10_000_000);
    let configure=c.borrow(Kind::TouchConfigure,10_000_000,TOUCH_CONFIGURE_BUDGET_NS).unwrap();assert_eq!(configure.expires,2_010_000_000);
    assert_eq!(c.borrow(Kind::TouchPoll,10_000_000,TOUCH_POLL_BUDGET_NS),Err(Error::Busy));
    at(&m,20_000_000);c.verify(configure,20_000_000,configure.expires).unwrap();c.complete(configure,20_000_000).unwrap();
    let poll=c.borrow(Kind::TouchPoll,20_000_000,TOUCH_POLL_BUDGET_NS).unwrap();assert_eq!(poll.expires,1_020_000_000);
    at(&m,30_000_000);c.complete(poll,30_000_000).unwrap();assert_eq!(m.borrow().writes,writes);assert_eq!(c.state,State::Armed);
    for(kind,budget)in[(Kind::TouchConfigure,TOUCH_CONFIGURE_BUDGET_NS),(Kind::TouchPoll,TOUCH_POLL_BUDGET_NS)]{
      let(mut c,m)=fixture();at(&m,10_000_000);let t=c.borrow(kind,10_000_000,budget).unwrap();at(&m,t.expires);assert!(c.complete(t,t.expires).is_err());assert_eq!(c.state,State::Faulted);
      let(mut c,m)=fixture();at(&m,10_000_000);let t=c.borrow(kind,10_000_000,budget).unwrap();c.abandon(t);assert_eq!(c.state,State::Faulted);
      let(mut c,m)=fixture();at(&m,14_000_000_000);assert_eq!(c.borrow(kind,14_000_000_000,budget),Err(Error::TimedOut));assert!(c.active.is_none());
    }
}

#[test]
fn adsp_power_is_exclusive_five_seconds_without_pet_or_disarm() {
    let(mut c,m)=fixture();let writes=m.borrow().writes.clone();at(&m,10_000_000);
    let ticket=c.borrow(Kind::Power(6),10_000_000,POWER_BUDGET_NS).unwrap();
    assert_eq!(ticket.expires,5_010_000_000);
    assert_eq!(c.borrow(Kind::Power(3),10_000_000,POWER_BUDGET_NS),Err(Error::Busy));
    at(&m,20_000_000);c.verify(ticket,20_000_000,ticket.expires).unwrap();c.complete(ticket,20_000_000).unwrap();
    assert_eq!(c.state,State::Armed);assert_eq!(m.borrow().writes,writes);assert_eq!(m.borrow().words[2],1);
    let(mut c,m)=fixture();at(&m,10_000_000_000);
    assert_eq!(c.borrow(Kind::Power(6),10_000_000_000,POWER_BUDGET_NS),Err(Error::TimedOut));assert!(c.active.is_none());
}
#[test]
fn rmtfs_snapshot_is_distinct_one_shot_clipped_and_never_renews_or_pets(){
    let(mut c,m)=fixture();let writes=m.borrow().writes.clone();at(&m,10_000_000);
    let t=c.borrow_rmtfs_snapshot(10_000_000).unwrap();assert_eq!(t.kind,Kind::RmtfsSnapshot);assert_eq!(t.expires,4_010_000_000);
    assert_eq!(c.borrow(Kind::UfsHandoff,10_000_000,UFS_HANDOFF_BUDGET_NS),Err(Error::Busy));
    c.complete(t,10_000_000).unwrap();assert_eq!(c.borrow_rmtfs_snapshot(10_000_000),Err(Error::AccessDenied));assert_eq!(m.borrow().writes,writes);
    let(mut c,m)=fixture();at(&m,11_000_000_000);let t=c.borrow_rmtfs_snapshot(11_000_000_000).unwrap();let bark=u64::from(c.profile.bark_ticks())*1_000_000_000/MAX_HZ;
    assert_eq!(t.expires,bark-MARGIN_NS);assert!(t.expires-11_000_000_000>=RMTFS_SNAPSHOT_MIN_NS);assert_eq!(c.borrow_rmtfs_snapshot(11_000_000_000),Err(Error::AccessDenied));
    let(mut c,m)=fixture();at(&m,11_500_000_000);assert_eq!(c.borrow_rmtfs_snapshot(11_500_000_000),Err(Error::TimedOut));assert!(!c.rmtfs_used);assert!(c.active.is_none());
}

fn ticks(m: &Rc<RefCell<Model>>, ns: u64) {
    m.borrow_mut().words[3] = ((ns * 32765 / 1_000_000_000) as u32) << 1;
}
fn poll(c: &mut Core<Rc<RefCell<Model>>>, now: u64) -> Result<(), Error> {
    let t = c.borrow(Kind::TouchPoll, now, TOUCH_POLL_BUDGET_NS)?;
    c.complete(t, now + 1_000_000)
}
fn resets(m: &Rc<RefCell<Model>>) -> usize {
    m.borrow().writes.iter().filter(|w| w.0 == wdt::RESET).count()
}
#[test]
fn key_wait_steps_pet_like_touch_polls_and_stop_after_sixty_seconds() {
    let (mut c, m) = fixture();
    let armed = resets(&m);
    at(&m, 1_000_000_000);
    let t = c.borrow(Kind::KeyWait, 1_000_000_000, KEY_WAIT_BUDGET_NS).unwrap();
    assert_eq!(t.expires, 2_000_000_000);
    c.complete(t, 1_001_000_000).unwrap();
    assert_eq!(resets(&m), armed, "no pet in the first two seconds");
    at(&m, 3_000_000_000);
    let t = c.borrow(Kind::KeyWait, 3_000_000_000, KEY_WAIT_BUDGET_NS).unwrap();
    c.complete(t, 3_001_000_000).unwrap();
    assert_eq!(resets(&m), armed + 1);
    // Past 60 s from arming there is no pet, so the boot ends under the watchdog.
    let (mut c, m) = fixture();
    let armed = resets(&m);
    at(&m, 61_000_000_000);
    let t = c.borrow(Kind::KeyWait, 61_000_000_000, KEY_WAIT_BUDGET_NS);
    if let Ok(t) = t { let _ = c.complete(t, 61_001_000_000); }
    assert_eq!(resets(&m), armed);
    // A step is one exclusive ticket and abandoning it faults the guard.
    let (mut c, m) = fixture();
    at(&m, 1_000_000_000);
    let t = c.borrow(Kind::KeyWait, 1_000_000_000, KEY_WAIT_BUDGET_NS).unwrap();
    assert_eq!(c.borrow(Kind::KeyWait, 1_000_000_000, KEY_WAIT_BUDGET_NS), Err(Error::Busy));
    c.abandon(t);
    assert_eq!(c.state, State::Faulted);
}
#[test]
fn completed_touch_polls_pet_after_two_seconds_and_extend_the_window() {
    let (mut c, m) = fixture();
    let armed = resets(&m);
    at(&m, 1_000_000_000);
    poll(&mut c, 1_000_000_000).unwrap();
    assert_eq!(resets(&m), armed, "no pet in the first two seconds");
    at(&m, 3_000_000_000);
    poll(&mut c, 3_000_000_000).unwrap();
    assert_eq!(resets(&m), armed + 1);
    assert_eq!(c.armed_at, 3_001_000_000);
    // Without the pet, a poll at 14 s has under budget+margin before bark.
    ticks(&m, 11_000_000_000);
    poll(&mut c, 14_001_000_000).unwrap();
    assert_eq!(c.state, State::Armed);
    // Other guarded operations never pet.
    let (mut c, m) = fixture();
    let armed = resets(&m);
    at(&m, 3_000_000_000);
    let t = c.borrow(Kind::TouchConfigure, 3_000_000_000, TOUCH_CONFIGURE_BUDGET_NS).unwrap();
    c.complete(t, 3_001_000_000).unwrap();
    assert_eq!(resets(&m), armed);
}
#[test]
fn a_pet_moves_the_deadline_only_after_its_reset_is_seen() {
    let (mut c, m) = fixture();
    m.borrow_mut().delay_reset = true;
    at(&m, 3_000_000_000);
    poll(&mut c, 3_000_000_000).unwrap();
    assert_eq!(c.rearm, Some(3_001_000_000));
    assert_eq!(c.armed_at, 0);
    // Still the old countdown: no second pet, and a late poll is refused.
    at(&m, 5_000_000_000);
    poll(&mut c, 5_000_000_000).unwrap();
    assert_eq!(c.rearm, Some(3_001_000_000));
    at(&m, 14_000_000_000);
    assert_eq!(c.borrow(Kind::TouchPoll, 14_000_000_000, TOUCH_POLL_BUDGET_NS), Err(Error::TimedOut));
    // Once a low counter proves the reset, the window restarts at the pet.
    let (mut c, m) = fixture();
    m.borrow_mut().delay_reset = true;
    at(&m, 3_000_000_000);
    poll(&mut c, 3_000_000_000).unwrap();
    ticks(&m, 1_000_000_000);
    poll(&mut c, 4_001_000_000).unwrap();
    assert_eq!((c.rearm, c.armed_at), (None, 3_001_000_000));
    // A counter higher than the time since the pet allows is not proof.
    let (mut c, m) = fixture();
    m.borrow_mut().delay_reset = true;
    at(&m, 3_000_000_000);
    poll(&mut c, 3_000_000_000).unwrap();
    ticks(&m, 2_500_000_000);
    assert!(poll(&mut c, 4_001_000_000).is_err());
}
#[test]
fn touch_pets_stop_sixty_seconds_after_arming() {
    let (mut c, m) = fixture();
    let mut now = 3_000_000_000;
    while now < 70_000_000_000 {
        ticks(&m, now - c.armed_at);
        if poll(&mut c, now).is_err() {
            break;
        }
        now += 2_500_000_000;
    }
    assert!(c.armed_at < TOUCH_PET_SPAN_NS);
    assert!(now < TOUCH_PET_SPAN_NS + 16_000_000_000, "the window still ends");
}

#[test]
fn a_healthy_wlfw_completion_pets_once_for_one_wlan_start_window() {
    let (mut c, m) = fixture();
    let armed = resets(&m);
    assert_eq!(c.borrow_wlan_start(1_000_000_000), Err(Error::AccessDenied), "only after WLFW");
    at(&m, 6_000_000_000);
    let t = c.borrow_wlfw_discovery(6_000_000_000).unwrap();
    at(&m, 11_000_000_000);
    c.complete(t, 11_000_000_000).unwrap();
    assert_eq!(resets(&m), armed + 1);
    assert_eq!(c.armed_at, 11_000_000_000);
    ticks(&m, 1_000_000);
    let w = c.borrow_wlan_start(11_001_000_000).unwrap();
    assert_eq!((w.kind, w.expires), (Kind::WlanStart, 21_001_000_000));
    // The WLAN window itself never pets and is one-shot.
    ticks(&m, 5_000_000_000);
    c.complete(w, 16_000_000_000).unwrap();
    assert_eq!(resets(&m), armed + 1);
    assert_eq!(c.borrow_wlan_start(16_000_000_000), Err(Error::AccessDenied));
}
#[test]
fn wlan_start_waits_for_the_pet_to_be_seen_and_needs_three_seconds() {
    let (mut c, m) = fixture();
    m.borrow_mut().delay_reset = true;
    at(&m, 6_000_000_000);
    let t = c.borrow_wlfw_discovery(6_000_000_000).unwrap();
    at(&m, 11_000_000_000);
    c.complete(t, 11_000_000_000).unwrap();
    assert_eq!(c.borrow_wlan_start(11_000_000_000), Err(Error::ShouldWait));
    assert!(!c.wlan_start_used);
    ticks(&m, 2_000_000);
    assert!(c.borrow_wlan_start(11_002_000_000).is_ok());
    // An abandoned (failed) WLFW start-up never pets: little is left at 11 s.
    let (mut c, m) = fixture();
    let armed = resets(&m);
    at(&m, 6_000_000_000);
    let t = c.borrow_wlfw_discovery(6_000_000_000).unwrap();
    c.abandon(t);
    assert_eq!(resets(&m), armed);
    at(&m, 11_000_000_000);
    assert!(c.borrow_wlan_start(11_000_000_000).is_err());
}
fn serve(c: &mut Core<Rc<RefCell<Model>>>, now: u64) -> Result<(), Error> {
    let t = c.borrow_modem_service(now)?;
    c.complete(t, now + 1_000_000)
}
#[test]
fn a_modem_session_is_allowed_once_with_a_bounded_length_and_not_before() {
    let (mut c, m) = fixture();
    assert_eq!(c.borrow_modem_service(1_000_000_000), Err(Error::NotSupported));
    assert_eq!(c.allow_modem_service(0), Err(Error::InvalidArgs));
    assert_eq!(c.allow_modem_service(MODEM_SESSION_MAX_NS + 1), Err(Error::InvalidArgs));
    c.allow_modem_service(120_000_000_000).unwrap();
    assert_eq!(c.allow_modem_service(120_000_000_000), Err(Error::InvalidArgs));
    at(&m, 1_000_000_000);
    assert!(c.borrow_modem_service(1_000_000_000).is_ok());
}
#[test]
fn modem_serve_steps_pet_after_two_seconds_and_hold_the_window_as_touch_polls_do() {
    let (mut c, m) = fixture();
    c.allow_modem_service(120_000_000_000).unwrap();
    let armed = resets(&m);
    at(&m, 1_000_000_000);
    serve(&mut c, 1_000_000_000).unwrap();
    assert_eq!(resets(&m), armed, "no pet in the first two seconds");
    at(&m, 3_000_000_000);
    serve(&mut c, 3_000_000_000).unwrap();
    assert_eq!(resets(&m), armed + 1);
    assert_eq!(c.armed_at, 3_001_000_000);
    // The same proof of reset is required before a second pet: an unproven pet
    // leaves the old countdown standing, exactly as a touch poll does.
    let (mut c, m) = fixture();
    c.allow_modem_service(120_000_000_000).unwrap();
    m.borrow_mut().delay_reset = true;
    at(&m, 3_000_000_000);
    serve(&mut c, 3_000_000_000).unwrap();
    assert_eq!(c.rearm, Some(3_001_000_000));
    assert_eq!(c.armed_at, 0);
    at(&m, 5_000_000_000);
    serve(&mut c, 5_000_000_000).unwrap();
    assert_eq!(c.rearm, Some(3_001_000_000), "an unproven pet is not repeated");
}
#[test]
fn modem_pets_stop_at_the_session_cap_counted_from_the_first_step() {
    let (mut c, m) = fixture();
    let span = 20_000_000_000;
    c.allow_modem_service(span).unwrap();
    let mut now = 3_000_000_000;
    while now < 90_000_000_000 {
        ticks(&m, now - c.armed_at);
        if serve(&mut c, now).is_err() {
            break;
        }
        now += 2_500_000_000;
    }
    // The cap counts from the first step at 3 s, not from arming: a session
    // that starts late does not lose half of it, and does not run past it.
    assert!(c.armed_at >= span, "the session petted for its whole length");
    assert!(c.armed_at < span + 3_000_000_000, "pets stop at the cap");
    assert!(now < span + 3_000_000_000 + 16_000_000_000, "the boot still ends under the watchdog");
}

fn usb_step(c: &mut Core<Rc<RefCell<Model>>>, now: u64, live: bool) -> Result<(), Error> {
    let t = c.borrow_usb_session(now)?;
    if live { c.complete(t, now + 1_000_000) } else { c.complete_without_progress(t, now + 1_000_000) }
}
#[test]
fn a_usb_session_is_allowed_once_up_to_ten_minutes_and_not_before() {
    let (mut c, m) = fixture();
    assert_eq!(c.borrow_usb_session(1_000_000_000), Err(Error::NotSupported));
    assert_eq!(c.allow_usb_session(0), Err(Error::InvalidArgs));
    assert_eq!(USB_SESSION_MAX_NS, 600_000_000_000);
    assert_eq!(c.allow_usb_session(USB_SESSION_MAX_NS + 1), Err(Error::InvalidArgs));
    c.allow_usb_session(USB_SESSION_MAX_NS).unwrap();
    assert_eq!(c.allow_usb_session(60_000_000_000), Err(Error::InvalidArgs));
    at(&m, 1_000_000_000);
    assert!(c.borrow_usb_session(1_000_000_000).is_ok());
    // One kind at a time: a step in flight excludes any other borrow.
    assert_eq!(c.borrow(Kind::Pas, 1_000_000_000, PAS_BUDGET_NS), Err(Error::Busy));
}
#[test]
fn usb_steps_pet_only_when_the_host_frames_move() {
    let (mut c, m) = fixture();
    c.allow_usb_session(120_000_000_000).unwrap();
    let armed = resets(&m);
    at(&m, 1_000_000_000);
    usb_step(&mut c, 1_000_000_000, true).unwrap();
    assert_eq!(resets(&m), armed, "no pet in the first two seconds");
    at(&m, 3_000_000_000);
    usb_step(&mut c, 3_000_000_000, false).unwrap();
    assert_eq!(resets(&m), armed, "frames not moving: no pet");
    assert!(c.active.is_none() && c.state == State::Armed, "custody returned all the same");
    at(&m, 3_100_000_000);
    usb_step(&mut c, 3_100_000_000, true).unwrap();
    assert_eq!(resets(&m), armed + 1);
    assert_eq!(c.armed_at, 3_101_000_000);
}
#[test]
fn a_host_that_stops_ends_the_boot_under_the_watchdog() {
    let (mut c, m) = fixture();
    c.allow_usb_session(300_000_000_000).unwrap();
    let mut now = 3_000_000_000;
    // Frames for 20 s, then the cable is pulled: steps go on, nothing pets.
    while now < 60_000_000_000 {
        ticks(&m, now - c.armed_at);
        if usb_step(&mut c, now, now < 20_000_000_000).is_err() {
            break;
        }
        now += 500_000_000;
    }
    assert!(c.armed_at < 20_000_000_000, "the last pet came while frames moved");
    assert!(now <= c.armed_at + 15_000_000_000, "steps stop being admitted before the bark");
}
#[test]
fn usb_pets_stop_at_the_session_span_counted_from_the_first_step() {
    let (mut c, m) = fixture();
    let span = 20_000_000_000;
    c.allow_usb_session(span).unwrap();
    let mut now = 3_000_000_000;
    while now < 90_000_000_000 {
        ticks(&m, now - c.armed_at);
        if usb_step(&mut c, now, true).is_err() {
            break;
        }
        now += 2_500_000_000;
    }
    assert!(c.armed_at >= span, "the session petted for its whole length");
    assert!(c.armed_at < span + 3_000_000_000, "pets stop at the span");
    assert!(now < span + 3_000_000_000 + 16_000_000_000, "the boot still ends under the watchdog");
}
#[test]
fn usb_and_modem_sessions_keep_their_own_spans() {
    let (mut c, _m) = fixture();
    c.allow_modem_service(30_000_000_000).unwrap();
    c.allow_usb_session(60_000_000_000).unwrap();
    assert_eq!((c.modem_span, c.usb_span), (30_000_000_000, 60_000_000_000));
}

#[test]
fn in_normal_use_the_kernel_feeds_for_as_long_as_the_guard_is_healthy() {
    let (mut c, m) = fixture();
    c.kernel_feeds = true;
    // Arming writes RESET once itself.
    let pets = |m: &Rc<RefCell<Model>>| m.borrow().writes.iter().filter(|w| w.0 == wdt::RESET).count() - 1;
    // Not within two seconds of arming or of the last pet.
    at(&m, 1_000_000_000);
    c.feed(1_000_000_000).unwrap();
    assert_eq!(pets(&m), 0);
    // Ten minutes with no operation and no cable: a look a second, a pet every other look.
    let mut since = 0u64;
    for second in 2..600u64 {
        let now = second * 1_000_000_000;
        m.borrow_mut().words[3] = (((now - since) * 32765 / 1_000_000_000) as u32) << 1;
        let before = pets(&m);
        c.feed(now).unwrap();
        if pets(&m) != before {
            since = now;
        }
        // An operation's budget is always there: it never sees less than the bark less two seconds.
        assert!(c.health(now).unwrap() > 10_000_000_000, "second {second}");
    }
    assert!(pets(&m) >= 290);
    // A touch poll long after its own 60 s pet window is admitted and completes.
    let now = 600 * 1_000_000_000;
    m.borrow_mut().words[3] = (((now - since) * 32765 / 1_000_000_000) as u32) << 1;
    let t = c.borrow(Kind::TouchPoll, now, TOUCH_POLL_BUDGET_NS).unwrap();
    // The interrupt's feed lands between the caller reading the clock and completing: no fault.
    c.feed(now + 3_000_000).unwrap();
    c.complete(t, now + 1_000_000).unwrap();
    assert_eq!(c.state, State::Armed);
}

#[test]
fn a_faulted_guard_is_not_fed_and_a_probe_is_never_fed() {
    let (mut c, m) = fixture();
    c.kernel_feeds = true;
    at(&m, 3_000_000_000);
    c.state = State::Faulted;
    assert!(c.feed(3_000_000_000).is_err());
    assert_eq!(m.borrow().writes.iter().filter(|w| w.0 == wdt::RESET).count(), 1);
    // A changed register is a fault, as for an operation, and nothing is written after it.
    let (mut c, m) = fixture();
    c.kernel_feeds = true;
    at(&m, 3_000_000_000);
    m.borrow_mut().words[5] += 1;
    assert!(c.feed(3_000_000_000).is_err());
    assert_eq!(c.state, State::Faulted);
    assert_eq!(m.borrow().writes.iter().filter(|w| w.0 == wdt::RESET).count(), 1);
    // Without the image's request the interrupt hook does nothing: the probe rule stands.
    assert_eq!(kernel_feed_due(), u64::MAX);
}

#[test]
fn in_normal_use_only_the_wlan_start_is_once_per_boot() {
    let (mut c, m) = fixture();
    c.kernel_feeds = true;
    at(&m, 10_000_000);
    // The probe's once-per-boot rules are not the guard's in normal use: each is admitted again, and a second start
    // of the hardware is refused by its owner (qcom_mss_session, qcom_adsp_prepare, qcom_rmtfs, qcom_wlfw).
    for _ in 0..2 {
        for kind in [Kind::Mss, Kind::AdspLifecycle, Kind::RmtfsSnapshot, Kind::WlfwDiscovery] {
            let t = match kind {
                Kind::Mss => c.borrow_mss(10_000_000),
                Kind::AdspLifecycle => c.borrow_adsp_lifecycle(10_000_000),
                Kind::RmtfsSnapshot => c.borrow_rmtfs_snapshot(10_000_000),
                _ => c.borrow_wlfw_discovery(10_000_000),
            }
            .unwrap();
            assert_eq!(t.kind, kind);
            c.complete(t, 10_000_000).unwrap();
        }
    }
    // The WLAN start still follows a discovery and is refused before a second ticket is taken.
    let w = c.borrow_wlan_start(10_000_000).unwrap();
    c.complete(w, 10_000_000).unwrap();
    assert_eq!(c.borrow_wlan_start(10_000_000), Err(Error::AccessDenied));
    assert_eq!((c.state, c.active), (State::Armed, None));
    // A probe keeps every rule.
    let (mut c, m) = fixture();
    at(&m, 10_000_000);
    let t = c.borrow_mss(10_000_000).unwrap();
    c.complete(t, 10_000_000).unwrap();
    assert_eq!(c.borrow_mss(10_000_000), Err(Error::AccessDenied));
}
