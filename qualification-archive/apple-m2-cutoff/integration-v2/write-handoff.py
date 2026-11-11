from pathlib import Path
import hashlib,json,datetime
R=Path(__file__).resolve().parents[4];W=Path(__file__).resolve().parent
P=Path('/Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/audio/cutoff-integration-2');B=P.with_name('cutoff-integration-1')
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def ref(p):return {'path':str(p),'sha256':sha(p)}
projection=json.loads((P/'projection/projection.json').read_text());sources=json.loads((P/'projection/patch-sources.json').read_text());models=json.loads((P/'models.json').read_text());cpu=json.loads((P/'native-cpu-1/acceptance.json').read_text())
assert cpu['passed']and not cpu['source_changes']and models['passed'];assert sources['sha256']==sha(W/'integration.patch')
owned=[]
for item in sources['paths']:
 src=W/'overlay'/item['path'];assert sha(src)==item['after_sha256'];prod=R/item['path'];assert (sha(prod)if prod.exists()else None)==item['before_sha256'];owned.append({**item,'qualified_source':str(src)})
assert all(sha(W/'projection'/rel)==wanted for rel,wanted in projection['source_hashes'].items())
contract={
 'scope':'Corrected complete UNAPPLIED integration proposal. Same native low-only boundary; no physical MMIO/high profile/codec/TX/PCM/DMA or physical mute/250ms proof.',
 'utc':datetime.datetime.now(datetime.timezone.utc).isoformat(),
 'base_contract':ref(B/'integration-contract.json'),
 'blocked_previous_review':ref(B/'independent-review.json'),
 'base_daif_teardown_audit':ref(B/'daif-teardown-audit.json'),
 'supersession':'This contract supersedes v1 run_live correlation/loss behavior and its counts/paths. All other fixed ABI/resource/bootstrap/FIQ/retention/raw-page TCB/native-evidence requirements in the base contract remain unchanged. V1 patches/overlay/logs/review remain frozen; its consumed full projection was retired.',
 'patch':{'path':str(W/'integration.patch'),'sha256':sha(W/'integration.patch'),'paths':28,'includes_exact_native_Cargo_lock':True},
 'minimal_delta':json.loads((P/'successor-delta.json').read_text())['changed_sources'],
 'run_live_protocol':[
  'Require the exact retained binding key. A mismatched key is Owner error without modifying another admission.',
  'Recognized closing tombstone or permanent Process.dying is real teardown: close_under_gate marks closure and repairs the kernel-published current epoch; the untrusted public epoch is never used for that repair.',
  'Otherwise require ACTIVE/current nonzero published epoch and an exact matching public operand. Zero, wrong, stale or guessed PENDING epoch returns Epoch/AccessDenied with no admission tombstone, actuator action or callback and no deadline change.',
  'After the synchronous operation, any raced loss closes via the same published-epoch helper. The real CPU1 high-close fixture still proves low repair and receipt discard. No reset/rebind or high-authority admission is added.',
  'A closure racing an early rejected correlation error still has its permanent tombstone and synchronous kernel loss callback waiting for Gate. No high is executed by that rejected operation, and successful close still waits for serialized completion.'
 ],
 'qualification':{
  'models':ref(P/'models.json'),
  'model_count':42,
  'negative_control':'Exact blocked-v1 Admission::run_live body substituted into the same candidate regression fixture: old6 admission tests pass and all3 new regressions fail. New body passes all42 models. This establishes regression sensitivity, not native timing.',
  'actual_cpu':ref(P/'native-cpu-1/acceptance.json'),
  'kernel_cases':12,
  'new_actual_cases':['Prepared/armed exact wrapper requests reject zero/wrong/stale epochs while preserving state/deadline/counters and later legitimate operation.','Actual Controller reentry while CLAIM has published binding but has not prepared/published epoch rejects guesses0/1/2/MAX; legitimate CLAIM then publishes and Begin/Revoke work.','Actual SVC117 low-only cap rejects zero/wrong/stale LOW_CHECK epochs; subsequent legitimate checks succeed.'],
  'unchanged_actual_cases':'Ten original actual claim/close/death/rights cases, real CPU1 HANDLE_CLOSE during RAM high, wrong CPU, typed resources and real generic-timer expiry still pass. Native no-fixture A64 branch type-checks; real fixture kernel/client/init link and4CPU HVF guest exit cleanly; source_changes[].',
  'limits':'Ordinary RAM only, not Apple MMIO/FIQ/retention/codec/SDZ/native timing proof. Finite16MiB/512-handle workloads finish before100ms deadlines and do not qualify worst-case overlap. Protected RAM synthetic timing budgets can end in terminal late Fault after low; no native profile is inferred.'
 },
 'unchanged_native_admission':'UNAVAILABLE for high/protected audio. Native factory only issues fixed already-low diagnostic authority; both AP GPIO/whole PMGR raw-page owners remain TCB; the full DAIF/teardown and actual codec-mode/readback/SDZ/capture/gain/DMA requirements in the base audit/contract remain necessary.',
 'production_source_changes':[]
}
(P/'integration-contract.json').write_text(json.dumps(contract,indent=2)+'\n')
record={
 'status':'PASS_UNAPPLIED_CORRECTED_SOURCE_MODEL_AND_ARM64_RAM_CPU; independent successor review pending',
 'utc':datetime.datetime.now(datetime.timezone.utc).isoformat(),
 'summary':'Minimal run_live public-epoch/real-teardown correction, with42 sensitive model regressions and actual12-case4CPU A64 integration. No native high or hardware work.',
 'patch':contract['patch'],
 'git_paths':[x['path']for x in owned],
 'qualified_sources':owned,
 'source_projection':{'path':str(W/'projection'),'files':len(projection['source_hashes']),'manifest':ref(P/'projection/projection.json')},
 'evidence':{name:ref(P/name)for name in ['integration-contract.json','models.json','successor-delta.json','projection/patch-sources.json','native-cpu-1/acceptance.json']},
 'prior_frozen_cohort':{'handoff':ref(B/'handoff.json'),'blocked_review':ref(B/'independent-review.json'),'contract':ref(B/'integration-contract.json'),'daif_audit':ref(B/'daif-teardown-audit.json')},
 'accepted_claims':{'host_model_tests':42,'negative_control_new_regressions_fail':3,'actual_kernel_wrapper_cases':12,'actual_svc117_wrong_epoch':True,'actual_cpu1_close_during_ram_high':True,'actual_generic_timer_expiry':True,'native_a64_branch_typecheck':True,'production_applied':False,'hardware_mmio':False,'native_high_profile':False,'physical_mute_or_250ms_proof':False},
 'remaining_native_requirements':'Unchanged base contract/audit: bounded masked kernel teardown/map/copy/locks and native deadline-overlap receipts, raw-page TCB/retention, actual no-output codec initialization and SDZ mode/readbacks/latency, trusted real capture/gain/model and ADMAC/DART owner integration. None is invented by this fix.',
 'next_owner':'Root/power independent successor review, then root alone applies/commits/builds any coherent native cohort. No native-high admission.',
 'cleanup':'Consumed generated outputs are retired after hash verification and no-open-file checks; all primary logs kept. One source projection, overlay, model/negative-control source and patch stay for active root/power source review; shared root worktree remains active.'
}
if(P/'cleanup.json').exists():record['cleanup_record']=ref(P/'cleanup.json')
(P/'handoff.json').write_text(json.dumps(record,indent=2)+'\n');print('contract',sha(P/'integration-contract.json'));print('handoff',sha(P/'handoff.json'))
