// SPDX-License-Identifier: GPL-2.0-or-later
//! Explicit CPU fixture backend. Never linked by the production owner.
//! Synthetic records are not hardware execution, DMA pins or completion proof.
use crate::service::*;
use alloc::{sync::Arc, vec::Vec};
use apple_agx_service::{
    lifetime::{Id, Limits, MutationView},
    sync::Snapshot,
    wire::{self, Hello, Request},
};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::rights;
use dross_rt::owned::Memory;

pub struct Resource {
    realm: RealmId,
    pinned: Arc<AtomicBool>,
    memory: Option<Memory>,
}
pub struct Cpu {
    pub ready: bool,
    pub quiescent: bool,
    pub unknown_create: bool,
    pub native_memory: bool,
    pub pins: Vec<Arc<AtomicBool>>,
    pub contracts: usize,
    pub verifies: usize,
}
impl Cpu {
    pub fn new() -> Self {
        Self {
            ready: true,
            quiescent: false,
            unknown_create: false,
            native_memory: false,
            pins: Vec::new(),
            contracts: 0,
            verifies: 0,
        }
    }
    pub fn all_released(&self) -> bool {
        self.pins.iter().all(|pin| !pin.load(Ordering::Acquire))
    }
}
impl Backend for Cpu {
    type Resource = Resource;
    type Mutation = RealmId;
    type Submission = ();
    type CompletionProof = ();
    type BoMemory = Memory;
    fn contract(&mut self) -> Result<Contract, Errno> {
        self.contracts += 1;
        if !self.ready {
            return Err(-95);
        }
        Ok(Contract {
            hello: Hello {
                uapi_sha256: wire::MESA_UAPI_SHA256,
                features: wire::REQUIRED_MESA_FEATURES,
                major: 0,
                minor: 0,
                patch: 0,
                name: "asahi".into(),
                date: "CPU fixture".into(),
                description: "no GPU backend".into(),
                compatible: "test,cpu-only".into(),
            },
            limits: Limits {
                vm_start: 1 << 32,
                vm_end: 1 << 39,
                kernel_min_bytes: 32 << 30,
                allocation_budget: 1 << 30,
                max_commands: 64,
                max_attachments: 64,
            },
        })
    }
    fn parameters(&mut self, _: u32) -> Result<(u32, Vec<u8>), Errno> {
        Err(-95)
    }
    fn capability(&mut self, capability: u64) -> Result<u64, Errno> {
        if matches!(capability, 0x13 | 0x14) {
            Ok(1)
        } else {
            Err(-95)
        }
    }
    fn gpu_time(&mut self) -> Result<u64, Errno> {
        Err(-95)
    }
    fn prepare_create(
        &mut self,
        realm: RealmId,
        create: Create<'_, Resource>,
    ) -> Result<Resource, PrepareFailure<Resource>> {
        let memory = match create {
            Create::Bo { bytes, .. } if self.native_memory => {
                Some(Memory::create(bytes, 0).map_err(|_| PrepareFailure {
                    errno: -12,
                    retained: None,
                })?)
            }
            _ => None,
        };
        let pinned = Arc::new(AtomicBool::new(true));
        self.pins.push(pinned.clone());
        Ok(Resource {
            realm,
            pinned,
            memory,
        })
    }
    fn commit_create(
        &mut self,
        realm: RealmId,
        _: Id,
        _: ObjectKind,
        resource: &Resource,
    ) -> Decision {
        assert_eq!(realm, resource.realm);
        if self.unknown_create {
            self.unknown_create = false;
            Decision::Unknown(-5)
        } else {
            Decision::Committed
        }
    }
    fn release_unpublished_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        assert_eq!(realm, resource.realm);
        assert!(resource.pinned.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn release_quiescent_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        assert!(self.quiescent);
        assert_eq!(realm, resource.realm);
        assert!(resource.pinned.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn bo_memory(&mut self, realm: RealmId, resource: &Resource) -> Result<Memory, Errno> {
        assert_eq!(realm, resource.realm);
        resource
            .memory
            .as_ref()
            .ok_or(-95)?
            .try_duplicate(
                rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
            )
            .map_err(|_| -12)
    }
    fn prepare_mutation(
        &mut self,
        resources: Resources<'_, Resource>,
        _: MutationView<'_>,
    ) -> Result<RealmId, PrepareFailure<RealmId>> {
        Ok(resources.realm())
    }
    fn commit_mutation(&mut self, realm: RealmId, mutation: &mut RealmId) -> Decision {
        assert_eq!(realm, *mutation);
        Decision::Committed
    }
    fn finish_committed_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut RealmId,
    ) -> MutationProgress {
        assert_eq!(realm, *mutation);
        MutationProgress::Complete
    }
    fn release_unpublished_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut RealmId,
    ) -> Result<(), Errno> {
        assert_eq!(realm, *mutation);
        Ok(())
    }
    fn release_quiescent_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut RealmId,
    ) -> Result<(), Errno> {
        assert_eq!(realm, *mutation);
        assert!(self.quiescent);
        Ok(())
    }
    fn prepare_submission(
        &mut self,
        _: Resources<'_, Resource>,
        _: &Request,
        _: &[Snapshot],
    ) -> Result<(), PrepareFailure<()>> {
        Err(PrepareFailure {
            errno: -95,
            retained: None,
        })
    }
    fn publish_submission(&mut self, _: RealmId, _: &mut ()) -> Decision {
        panic!("no CPU fixture GPU submission")
    }
    fn release_unpublished_submission(&mut self, _: RealmId, _: &mut ()) -> Result<(), Errno> {
        panic!("no CPU fixture GPU submission")
    }
    fn poll_submission(&mut self, _: RealmId, _: &mut ()) -> Completion<()> {
        panic!("no CPU fixture GPU submission")
    }
    fn retire_completed_submission(&mut self, _: RealmId, _: &mut (), _: ()) -> Result<(), Errno> {
        panic!("no CPU fixture GPU completion")
    }
    fn release_quiescent_submission(&mut self, _: RealmId, _: &mut ()) -> Result<(), Errno> {
        panic!("no CPU fixture GPU submission")
    }
    fn verify_connection_quiescence(&mut self, _: RealmId) -> Result<(), Errno> {
        self.verifies += 1;
        if self.quiescent { Ok(()) } else { Err(-16) }
    }
}
