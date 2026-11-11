//! RV compatibility adapter over the shared readonly RAM asset lifecycle.
use dross_rt::{Handle, bootstrap::Bootstrap, owned::OwnedHandle};

pub struct Assets {
    owner: rv_storage::assets::Assets,
}
impl Assets {
    pub fn start(b: &Bootstrap, admin: Handle) -> Self {
        // SAFETY: Services removed this dedicated broker admin. Shared start
        // checks the actual kernel type/rights before transferring it once.
        let admin = unsafe { OwnedHandle::from_raw(admin) };
        let owner = match rv_storage::assets::Assets::start(
            b.handle("module/quake-assets").expect("Quake asset image"),
            b.handle("module/fsd").expect("asset fsd"),
            admin,
            b.value("boot-epoch").unwrap_or("0"),
        ) {
            Ok(owner) => owner,
            Err(mut failure) => {
                if let Some(owner) = &mut failure.custody {
                    if let Err(error) = owner.stop() {
                        dross_rt::println!(
                            "rv-desktop: asset startup stop unproved {error:?}; custody retained"
                        );
                        loop {
                            core::hint::black_box(&failure);
                            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
                        }
                    }
                }
                panic!("asset fsd did not become ready: {:?}", failure.error);
            }
        };
        dross_rt::println!("rv-desktop: read-only RAM Quake assets ready");
        Self { owner }
    }
    pub fn stop(mut self) -> bool {
        match self.owner.stop() {
            Ok(()) => {
                dross_rt::println!("rv-desktop: asset fsd stopped Ok(0), block worker Ok(())");
                true
            }
            Err(error) => {
                dross_rt::println!("rv-desktop: asset stop unproved {error:?}; custody retained");
                false // shared Drop retains process, worker and mapping
            }
        }
    }
}
