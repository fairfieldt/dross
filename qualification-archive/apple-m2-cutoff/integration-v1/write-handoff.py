from pathlib import Path
import hashlib,json,datetime
R=Path(__file__).resolve().parents[4];W=Path(__file__).resolve().parent
P=Path('/Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/audio/cutoff-integration-1')
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
main=json.loads((P/'projection-3/patch-sources.json').read_text());lock=json.loads((P/'native-lock-source.json').read_text())
owned=[]
for item in main['paths']:
 src=W/'overlay'/item['path'];assert sha(src)==item['after_sha256'];prod=R/item['path'];assert (sha(prod)if prod.exists()else None)==item['before_sha256'];owned.append({**item,'qualified_source':str(src)})
owned.append({'path':lock['path'],'before_sha256':None,'after_sha256':lock['sha256'],'bytes':lock['bytes'],'qualified_source':lock['qualified_source_path']})
assert sha(W/'integration.patch')==main['sha256'];assert sha(Path(lock['qualified_source_path']))==lock['sha256']
proj=json.loads((P/'projection-3/projection.json').read_text());assert all(sha(W/'projection'/n)==s for n,s in proj['source_hashes'].items())
refs={n:{'path':str(P/n),'sha256':sha(P/n)}for n in ['integration-contract.json','daif-teardown-audit.json','host-model-3.json','projection-3/projection.json','projection-3/patch-sources.json','native-cpu-3/acceptance.json','native-lock-source.json','retired-builds-1.json','retired-builds-2.json']}
record={
 'status':'PASS_UNAPPLIED_INTEGRATED_SOURCE_AND_ARM64_RAM_CPU_QUALIFICATION; independent integration review pending',
 'utc':datetime.datetime.now(datetime.timezone.utc).isoformat(),
 'summary':'Concrete typed syscall117/resource/bootstrap/handle/process-loss/A64 timer integration is proposed in28 exact source paths.39 model tests plus a real4CPU QEMU kernel fixture pass, including actual remote close during high and static timer expiry over ordinary RAM. Native bootstrap can issue only fixed already-low timing-check authority; no native high/profile, codec/PCM/TX/DMA or physical protection is admitted.',
 'main_patch':{'path':str(W/'integration.patch'),'sha256':sha(W/'integration.patch'),'paths':27},
 'additional_lock_patch':{'path':str(W/'native-lock.patch'),'sha256':sha(W/'native-lock.patch'),'paths':1,'scope':'Exact lock was already a qualified compiler input; no source or test-result mutation.'},
 'git_paths':[o['path']for o in owned],
 'qualified_sources':owned,
 'source_projection':{'path':str(W/'projection'),'files':len(proj['source_hashes']),'manifest':refs['projection-3/projection.json']},
 'evidence':refs,
 'acceptance':{'host_model_tests':39,'actual_kernel_wrapper_cases':10,'actual_cpu1_close_during_ram_high':True,'actual_svc117':True,'actual_generic_timer_expiry':True,'native_a64_branch_typecheck':True,'production_kernel_applied':False,'hardware_or_mmio_access':False,'native_high_profile':False,'physical_speaker_mute_or_250ms_protection_proof':False},
 'material_limits':['DAIF-masked teardown/map/copy/global-lock work is not bounded yet; concrete audit identifies Memory::drop, AddressSpace::clear/finish and handle/return-path reclamation among required fixes/qualification.','The finite VM/handle workloads in this RAM CPU run finished before their deadlines, so the logged expiry receipts do not establish deadline-overlap or worst-case latency. Native low measurements must deliberately straddle maximum admitted masked work.','The AP166 and whole-PMGR-page owners remain trusted bypass-capable TCB. GPIO/CPU0 retention is current policy, not exclusive revocable raw-page enforcement.','Codec no-output initialization, actual SN012776 SDZ-mode/readbacks/latency, protected owner capture/gain/model/ADMAC/DART integration and audiod receipt bridge remain unavailable. Low latch/store/readback is not physical4-speaker mute or DMA quiescence.'],
 'review_and_next_action':'Root and power_events_review inspect exact patches/contracts/actual CPU logs before root applies source. No native high may be admitted. Later root-controlled physical low-only qualification must use a coherent no-fixture kernel/cohort and exact GPIO/PMGR retention sources.',
 'cleanup':{'all_primary_logs_preserved':True,'child_builds_or_guests_running':False,'consumed_cargo_images_binaries_removed':True,'remaining_generated_source':'One projection and overlay, model-harness input sources, source patches and generation/receipt scripts remain for active root/power independent source/adoption review. No inactive extra worktree exists; shared apple-m2-bringup worktree remains root-active. Root owns final retirement after source adoption/review consumers finish.','records':[refs['retired-builds-1.json'],refs['retired-builds-2.json']]},
 'previous_allocation_qualifier':{'source_path':'dross/user/apple-agxd/tools/check-uat-allocation.py','sha256':'8f1edc8a535dd5a2912f2e45f44aab5b2a8736f96b4e844068909124611a9dc5','evidence':'desktop-grouped-regression/index-allocation-tool-1/handoff.json','scope':'Previously preserved repo-owned7 exact-body serial allocation-fault tests against adopted production UAT; separate from cutoff proposal.'}
}
(P/'handoff.json').write_text(json.dumps(record,indent=2)+'\n');print('handoff',sha(P/'handoff.json'));print('main',record['main_patch']['sha256']);print('lock',record['additional_lock_patch']['sha256'])
