//! Actual production algorithms; synthetic CPU-memory/owner boundary only.
use super::*;
use crate::{
    board::{qcom_power::Lease, qcom_rmtfs as driver, qcom_watchdog_runtime as wdt},
    iommu::Domain,
    memory::Memory,
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use core::sync::atomic::{AtomicBool, Ordering::*};
use dross_abi::rights;
fn setup(limit: u64) -> (Arc<Process>, [u32; 3]) {
    let preloader = std::fs::read(std::env::var("RMTFS_PRELOADER_DTB").unwrap()).unwrap();
    assert_eq!(driver::fixture_register(&fdt::Fdt::new(&preloader).unwrap()), Err(Error::NotSupported));
    let data = std::fs::read(std::env::var("RMTFS_DTB").unwrap()).unwrap();
    driver::fixture_register(&fdt::Fdt::new(&data).unwrap()).unwrap();
    let p = Process::fixture(limit);
    let lease = Lease::fixture(&p, 1, true);
    let domain = Domain::fixture(false, false);
    let ids = {
        let mut t = p.handles.lock();
        [
            t.insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource { kind: Kind::RmtfsPublisher, base: 1, size: 1 })),
                rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
            ))
            .unwrap(),
            t.insert(Entry::with_rights(Object::PowerLease(lease), rights::WRITE | rights::DUPLICATE)).unwrap(),
            t.insert(Entry::with_rights(Object::Domain(domain), rights::WRITE | rights::DUPLICATE)).unwrap(),
        ]
    };
    (p, ids)
}
fn bound(p: &Arc<Process>, ids: [u32; 3]) -> Result<u64, Error> {
    let mut incoming = IncomingHandles::new(p.clone(), 1)?;
    let mut input = rmtfs::bind(p, [ids[0] as u64, ids[1] as u64, ids[2] as u64, 0, 0, 0])?;
    let mut pending = driver::bind(p, &input.authority, input.lease, input.domain)?;
    incoming.one_guarded_consuming(Entry::new(Object::RmtfsIssuer(pending.issuer())), &mut input.reserved, || {
        pending.complete_after_install()
    })
}
fn sources(p: &Arc<Process>, issuer: u32) -> ([u64; 6], [Arc<Memory>; 4]) {
    let memory = core::array::from_fn(|i| Memory::fixture(driver::IMAGE_BYTES[i], 0x11 * (i as u8 + 1), true));
    let mut args = [0; 6];
    args[0] = issuer as u64;
    let mut t = p.handles.lock();
    for i in 0..4 {
        args[i + 1] = t
            .insert(Entry::with_rights(Object::Memory(memory[i].clone()), rights::READ | rights::DUPLICATE))
            .unwrap() as u64;
    }
    (args, memory)
}
fn sealed(p: &Arc<Process>, args: [u64; 6]) -> Result<u64, Error> {
    let mut incoming = IncomingHandles::new(p.clone(), 1)?;
    let mut input = rmtfs::seal(p, args)?;
    let mut pending = driver::seal(p, input.issuer, input.images)?;
    incoming.one_guarded_consuming(Entry::new(Object::RmtfsBacking(pending.backing())), &mut input.reserved, || {
        pending.complete_after_install()
    })
}
fn entry_rights(p: &Arc<Process>, id: u32, rights: u32) {
    let mut t = p.handles.lock();
    let mut e = t.remove(id).unwrap();
    e.rights = rights;
    t.restore(id, e);
}
#[test]
fn model() {
    let case = std::env::var("RMTFS_CASE").unwrap();
    let (p, ids) = setup(if case == "allocation" { 1 << 20 } else if case.starts_with("claim-") && case!="claim-no-budget" {256<<20} else {64<<20});
    let data = Resource { kind: Kind::RmtfsPublisher, base: 1, size: 1 };
    assert!(matches!(data.sub(1, 1), Err(Error::AccessDenied)));
    if case == "guard-admission-fail" {
        wdt::BORROW_FAIL.store(true, Release);
        assert_eq!(bound(&p, ids), Err(Error::NotSupported));
        wdt::BORROW_FAIL.store(false, Release);
        assert_eq!(bound(&p, ids), Err(Error::AccessDenied));
        assert_eq!(wdt::BORROWS.load(Acquire), 1);
        assert_eq!(crate::memory::READS.load(Acquire), 0);
        return;
    }
    if case == "bind-boundary" {
        for args in [
            [ids[0] as u64, ids[1] as u64, ids[2] as u64, 1, 0, 0],
            [1u64 << 40, ids[1] as u64, ids[2] as u64, 0, 0, 0],
            [ids[0] as u64, ids[0] as u64, ids[2] as u64, 0, 0, 0],
        ] {
            assert!(rmtfs::bind(&p, args).is_err());
        }
        for (kind, base, size) in [(Kind::System, 1, 1), (Kind::RmtfsPublisher, 0, 1), (Kind::RmtfsPublisher, 1, 2)] {
            let h = p
                .handles
                .lock()
                .insert(Entry::with_rights(Object::Resource(Arc::new(Resource { kind, base, size })), rights::WRITE))
                .unwrap();
            assert!(bound(&p, [h, ids[1], ids[2]]).is_err());
        }
        assert_eq!(wdt::BORROWS.load(Acquire), 0);
        return;
    }
    if case == "domain-busy" {
        let h = p
            .handles
            .lock()
            .insert(Entry::with_rights(Object::Domain(Domain::fixture(false, true)), rights::WRITE))
            .unwrap();
        assert_eq!(bound(&p, [ids[0], ids[1], h]), Err(Error::Busy));
        assert!(wdt::FAULTS.load(Acquire) > 0);
        assert_eq!(bound(&p, ids), Err(Error::AccessDenied));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
        return;
    }
    if case == "rights" {
        entry_rights(&p, ids[0], rights::READ);
        assert_eq!(bound(&p, ids), Err(Error::AccessDenied));
        assert_eq!(wdt::BORROWS.load(Acquire), 0);
        entry_rights(&p, ids[0], rights::WRITE | rights::TRANSFER);
    }
    if case == "wrong-lease" {
        for lease in [
            Lease::fixture(&p, 2, true),
            Lease::fixture(&p, 1, false),
            Lease::fixture(&Process::fixture(1 << 20), 1, true),
        ] {
            let h = p.handles.lock().insert(Entry::with_rights(Object::PowerLease(lease), rights::WRITE)).unwrap();
            assert!(bound(&p, [ids[0], h, ids[2]]).is_err());
        }
        assert_eq!(wdt::BORROWS.load(Acquire), 0);
        return;
    }
    if case == "wrong-domain" {
        let h = p
            .handles
            .lock()
            .insert(Entry::with_rights(Object::Domain(Domain::fixture(true, false)), rights::WRITE))
            .unwrap();
        assert_eq!(bound(&p, [ids[0], ids[1], h]), Err(Error::WrongType));
        assert_eq!(wdt::BORROWS.load(Acquire), 0);
        return;
    }
    let issuer = bound(&p, ids).unwrap() as u32;
    assert!(p.handles.lock().get(ids[0]).is_err());
    assert_eq!(p.handles.lock().get(issuer).unwrap().rights & rights::TRANSFER, 0);
    let (args, images) = sources(&p, issuer);
    if case == "source-shape" {
        for n in [0, 4096, driver::IMAGE_BYTES[0] - 4096, driver::IMAGE_BYTES[0] + 4096] {
            let h = p
                .handles
                .lock()
                .insert(Entry::with_rights(Object::Memory(Memory::fixture(n, 0, false)), rights::READ))
                .unwrap();
            let mut bad = args;
            bad[1] = h as u64;
            assert_eq!(sealed(&p, bad), Err(Error::AccessDenied));
        }
        let h = p
            .handles
            .lock()
            .insert(Entry::with_rights(Object::Memory(Memory::fixture(driver::IMAGE_BYTES[0], 0, false)), rights::READ))
            .unwrap();
        let mut bad = args;
        bad[1] = h as u64;
        assert_eq!(sealed(&p, bad), Err(Error::AccessDenied));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
    }
    if case == "duplicates" {
        let mut bad = args;
        bad[2] = bad[1];
        assert!(matches!(rmtfs::seal(&p, bad), Err(Error::InvalidArgs)));
        let mut bad = args;
        bad[5] = 1;
        assert!(matches!(rmtfs::seal(&p, bad), Err(Error::InvalidArgs)));
        let duplicate =
            p.handles.lock().insert(Entry::with_rights(Object::Memory(images[0].clone()), rights::READ)).unwrap();
        let mut bad = args;
        bad[2] = duplicate as u64;
        assert!(matches!(rmtfs::seal(&p, bad), Err(Error::InvalidArgs)));
        let grant = p
            .handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource { kind: Kind::RmtfsPublisher, base: 1, size: 1 })),
                rights::WRITE,
            ))
            .unwrap();
        assert_eq!(bound(&p, [grant, ids[1], ids[2]]), Err(Error::AccessDenied));
        assert_eq!(wdt::BORROWS.load(Acquire), 1);
    }
    if case == "rights" {
        entry_rights(&p, args[1] as u32, rights::READ | rights::WRITE);
        assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
        entry_rights(&p, args[1] as u32, rights::READ);
    }
    if case == "cross-process" {
        let other = Process::fixture(64 << 20);
        let e = p.handles.lock().get(issuer).unwrap().clone();
        let h = other.handles.lock().insert(e).unwrap();
        let (other_args, _) = sources(&other, h);
        assert_eq!(sealed(&other, other_args), Err(Error::AccessDenied));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
    }
    if case == "too-late" {
        crate::time::NOW.store(3_750_000_001, Release);
        assert_eq!(sealed(&p, args), Err(Error::TimedOut));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
        assert!(wdt::FAULTS.load(Acquire) > 0);
        return;
    }
    if case == "copy-timeout" {
        crate::memory::STEP.store(3_000_000, Release);
        assert_eq!(sealed(&p, args), Err(Error::TimedOut));
        assert!(crate::memory::READS.load(Acquire) > 0);
        assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        assert_eq!(crate::memory::DIRTY_FREES.load(Acquire), 0);
        return;
    }
    if case == "allocation" {
        assert_eq!(sealed(&p, args), Err(Error::NoMemory));
        assert_eq!(crate::memory::READS.load(Acquire), 0);
        assert!(wdt::FAULTS.load(Acquire) > 0);
        return;
    }
    if case == "publish-timeout" {
        let mut incoming = IncomingHandles::new(p.clone(), 1).unwrap();
        let mut input = rmtfs::seal(&p, args).unwrap();
        let mut pending = driver::seal(&p, input.issuer, input.images).unwrap();
        crate::time::NOW.store(250_000_001, Release);
        assert_eq!(
            incoming.one_guarded_consuming(
                Entry::new(Object::RmtfsBacking(pending.backing())),
                &mut input.reserved,
                || pending.complete_after_install()
            ),
            Err(Error::TimedOut)
        );
        drop(pending);
        drop(input.reserved);
        for h in &args[..5] {
            assert!(p.handles.lock().get(*h as u32).is_ok());
        }
        assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        assert_eq!(crate::memory::DIRTY_FREES.load(Acquire), 0);
        return;
    }
    if case == "foreign-publication" {
        let other = Process::fixture(64 << 20);
        let mut incoming = IncomingHandles::new(other.clone(), 1).unwrap();
        let mut input = rmtfs::seal(&p, args).unwrap();
        let mut pending = driver::seal(&p, input.issuer, input.images).unwrap();
        assert_eq!(
            incoming.one_guarded_consuming(
                Entry::new(Object::RmtfsBacking(pending.backing())),
                &mut input.reserved,
                || pending.complete_after_install()
            ),
            Err(Error::PeerClosed)
        );
        drop(pending);
        return;
    }
    if case == "stale" {
        let mut incoming = IncomingHandles::new(p.clone(), 1).unwrap();
        let mut input = rmtfs::seal(&p, args).unwrap();
        let mut pending = driver::seal(&p, input.issuer, input.images).unwrap();
        let closed = p.handles.lock().clear();
        drop(closed);
        let marker = p
            .handles
            .lock()
            .insert(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::System, base: 99, size: 1 }))))
            .unwrap();
        assert_eq!(
            incoming.one_guarded_consuming(
                Entry::new(Object::RmtfsBacking(pending.backing())),
                &mut input.reserved,
                || pending.complete_after_install()
            ),
            Err(Error::PeerClosed)
        );
        drop(pending);
        drop(input.reserved);
        drop(incoming);
        let table = p.handles.lock();
        assert!(matches!(&table.get(marker).unwrap().object,Object::Resource(r)if r.kind==Kind::System&&r.base==99));
        return;
    }
    if ["observer", "observer-failure"].contains(&case.as_str()) {
        let mut incoming = IncomingHandles::new(p.clone(), 1).unwrap();
        let guessed = incoming.ids[0];
        let mut input = rmtfs::seal(&p, args).unwrap();
        let mut pending = driver::seal(&p, input.issuer, input.images).unwrap();
        if case == "observer-failure" {
            wdt::COMPLETE_FAIL.store(true, Release);
        }
        let start = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let thread = {
            let p = p.clone();
            let start = start.clone();
            let observed = observed.clone();
            std::thread::spawn(move || {
                while !start.load(Acquire) {
                    std::thread::yield_now();
                }
                let t = p.handles.lock();
                let exists = t.get(guessed).is_ok();
                observed.store(true, Release);
                exists
            })
        };
        let result = incoming.one_guarded_consuming(
            Entry::new(Object::RmtfsBacking(pending.backing())),
            &mut input.reserved,
            || {
                start.store(true, Release);
                std::thread::sleep(std::time::Duration::from_millis(30));
                assert!(!observed.load(Acquire));
                pending.complete_after_install()
            },
        );
        assert_eq!(thread.join().unwrap(), case == "observer");
        assert_eq!(result.is_ok(), case == "observer");
        if case == "observer-failure" {
            drop(pending);
            assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        }
        return;
    }
    if case == "guard-failure" {
        wdt::COMPLETE_FAIL.store(true, Release);
        assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        // A failed attempt keeps the domain for the boot.
        let t = p.handles.lock();
        let Object::Domain(d) = &t.get(ids[2]).unwrap().object else { panic!() };
        assert_eq!(Arc::strong_count(d), 2, "table and issuer");
        drop(t);
        for id in &args[..5] {
            assert!(p.handles.lock().get(*id as u32).is_ok());
        }
        assert_eq!(sealed(&p, args), Err(Error::AccessDenied));
        assert!(wdt::FAULTS.load(Acquire) > 0);
        return;
    }
    // The issuer holds the publisher's Apps/UFS domain only until the seal succeeds; then only its owner does, so the
    // owner's last close can release the bank to its next run (smmu.rs `release`).
    let domain = {
        let t = p.handles.lock();
        let Object::Domain(d) = &t.get(ids[2]).unwrap().object else { panic!() };
        d.clone()
    };
    assert_eq!(Arc::strong_count(&domain), 3, "table, issuer, and this test");
    let out = sealed(&p, args).unwrap() as u32;
    assert_eq!(Arc::strong_count(&domain), 2, "the issuer let the domain go at the seal");
    drop(domain);
    if case.starts_with("claim-")||case=="wlfw-boundary"{claim_case(&p,out,&case);return;}
    assert_eq!(crate::memory::READS.load(Acquire), 98);
    for h in &args[..5] {
        assert!(p.handles.lock().get(*h as u32).is_err());
    }
    {
        let t = p.handles.lock();
        let e = t.get(out).unwrap();
        // The publisher sends it to the modem owner.
        assert_ne!(e.rights & rights::TRANSFER, 0);
        let Object::RmtfsBacking(b) = &e.object else { panic!() };
        for i in 0..4 {
            assert_eq!(driver::fixture_byte(b, i), 0x11 * (i as u8 + 1));
            images[i].write(0, &[0x99]).unwrap();
            assert_eq!(driver::fixture_byte(b, i), 0x11 * (i as u8 + 1));
        }
    }
    let closed = p.handles.lock().remove(out);
    drop(closed);
    assert_eq!(crate::memory::DIRTY_FREES.load(Acquire), 0);
    assert_eq!(wdt::FAULTS.load(Acquire), 0);
}

fn discovery_arguments(p:&Arc<Process>,backing:u32)->[u64;6]{
 let mut t=p.handles.lock();let a=t.insert(Entry::with_rights(Object::Resource(Arc::new(Resource{kind:Kind::WlfwDiscovery,base:1,size:1})),rights::WRITE)).unwrap();let w=t.insert(Entry::with_rights(Object::Memory(Memory::fixture_module(3039232)),rights::READ)).unwrap();let b=t.insert(Entry::with_rights(Object::Memory(Memory::fixture_module(19152)),rights::READ)).unwrap();[a as u64,w as u64,backing as u64,b as u64,0,0]
}
fn claim_case(p:&Arc<Process>,out:u32,case:&str){
 use crate::board::{qcom_mss_session as mss,qcom_rmtfs::attachment::{self,Claim},qcom_wlfw::Acquisition};
 let backing={let t=p.handles.lock();let Object::RmtfsBacking(b)=&t.get(out).unwrap().object else{panic!()};b.clone()};
 let args=discovery_arguments(p,out);
 if case=="wlfw-boundary"{
  for i in 4..6{let mut bad=args;bad[i]=1;assert!(matches!(super::wlfw::inputs(p,bad),Err(Error::InvalidArgs)));}
  for i in 0..4{let mut bad=args;bad[i]=1u64<<40;assert!(matches!(super::wlfw::inputs(p,bad),Err(Error::BadHandle)));}
  let mut same=args;same[2]=same[1];assert!(matches!(super::wlfw::inputs(p,same),Err(Error::InvalidArgs)));
  entry_rights(p,args[0]as u32,rights::READ);assert!(super::wlfw::inputs(p,args).is_err());entry_rights(p,args[0]as u32,rights::WRITE);
  entry_rights(p,args[1]as u32,rights::READ|rights::WRITE);assert!(super::wlfw::inputs(p,args).is_err());entry_rights(p,args[1]as u32,rights::READ);
  entry_rights(p,out,rights::READ);assert!(super::wlfw::inputs(p,args).is_err());entry_rights(p,out,rights::READ|rights::WRITE|rights::DUPLICATE);
  let input=super::wlfw::inputs(p,args).unwrap();assert!(p.handles.lock().get(out).is_err());drop(input);assert!(p.handles.lock().get(out).is_ok());assert_eq!(crate::memory::BACK_READS.load(Acquire),0);return;
 }
 if case=="claim-unready"{driver::fixture_ready(&backing,false)}if case=="claim-unsealed"{driver::fixture_unsealed(&backing)}
 if ["claim-unready","claim-unsealed","claim-no-budget"].contains(&case){assert!(Claim::prepare(p,backing).is_err());assert_eq!(crate::memory::BACK_READS.load(Acquire),0);return;}
 // The publisher (ufsd, holding UFS) hands the sealed backing to the modem owner: it moves between processes, and
 // the other process attaches it. The issuer itself stays with its publisher.
 if case=="claim-other-process"{
  assert_ne!(Entry::new(Object::RmtfsBacking(backing.clone())).rights&rights::TRANSFER,0);
  let modem=Process::fixture(256<<20);let claim=Claim::prepare(&modem,backing.clone()).unwrap();
  assert_eq!(crate::memory::BACK_READS.load(Acquire),98);assert!(Claim::prepare(p,backing).is_err());claim.poison();return;
 }
 // Actual private copies remain valid after controller health changes. Bind/seal
 // already completed all original quiescence checks before this flag is set.
 crate::iommu::HEALTH_FAIL.store(true,Release);
 let claim=Claim::prepare(p,backing.clone()).unwrap();assert_eq!(crate::memory::BACK_READS.load(Acquire),98);assert!(Claim::prepare(p,backing.clone()).is_err());assert!(claim.take().is_err());
 if case=="claim-once"{claim.poison();assert!(attachment::fixture_poisoned(&claim));assert!(claim.take().is_err());return;}
 mss::fixture_mss(p);let mut guard=wdt::fixture_discovery();let buffer=mss::wlfw::fixture_buffer(p,&guard);claim.bind(p,buffer.clone(),&guard).unwrap();let _service=claim.take().unwrap();assert!(claim.take().is_err());assert!(claim.bind(p,buffer.clone(),&guard).is_err());
 let mut incoming=IncomingHandles::new(p.clone(),1).unwrap();let guessed=incoming.ids[0];let mut input=super::wlfw::inputs(p,args).unwrap();let acquisition=Acquisition::fixture(claim.clone());let session=acquisition.session();
 if case=="claim-cancel"{
  let entries=p.handles.lock().clear();drop(entries);let called=AtomicBool::new(false);
  assert_eq!(incoming.one_guarded_consuming(Entry::new(Object::WlfwSession(session.clone())),&mut input.reserved,||{called.store(true,Release);acquisition.finish(&buffer,p,&mut guard)}),Err(Error::PeerClosed));
  assert!(!called.load(Acquire));assert!(attachment::fixture_poisoned(&claim));assert!(session.fixture_quarantined());return;
 }
 if case=="claim-publish-fail"{wdt::COMPLETE_FAIL.store(true,Release)}
 let observed=Arc::new(AtomicBool::new(false));let start=Arc::new(AtomicBool::new(false));let thread=if case=="claim-observer"{Some({let p=p.clone();let start=start.clone();let observed=observed.clone();std::thread::spawn(move||{while !start.load(Acquire){std::thread::yield_now()}let t=p.handles.lock();observed.store(true,Release);t.get(guessed).is_ok()})})}else{None};
 let result=incoming.one_guarded_consuming(Entry::new(Object::WlfwSession(session.clone())),&mut input.reserved,||{start.store(true,Release);if case=="claim-observer"{std::thread::sleep(std::time::Duration::from_millis(30));assert!(!observed.load(Acquire))}acquisition.finish(&buffer,p,&mut guard)});
 if let Some(t)=thread{assert!(t.join().unwrap())}
 if case=="claim-publish-fail"{assert!(result.is_err());assert!(p.handles.lock().get(out).is_ok());assert!(attachment::fixture_poisoned(&claim));assert!(session.fixture_quarantined());}else{assert!(result.is_ok());assert!(p.handles.lock().get(out).is_err());assert!(!attachment::fixture_poisoned(&claim));assert!(!session.fixture_quarantined());}
 assert!(claim.take().is_err());assert!(Claim::prepare(p,backing).is_err());
}
