#!/usr/bin/env python3
"""Summarize scripted typing logs, preserving per-operation tail latencies."""
import argparse
import csv
import json
import math
from pathlib import Path

KINDS=('field','notepad','scrawl','six')
def percentile(values,p):
    values=sorted(values)
    return values[max(0,math.ceil(len(values)*p/100)-1)]
def parse(text):
    rows=[];frames=[];header=None
    for line in text.splitlines():
        if 'case,paragraphs,sample,op,' in line:
            header=line[line.index('case,paragraphs,sample,op,'):].split(',')
        for kind in KINDS:
            token=kind+','
            at=line.find(token)
            if at>=0 and header and line[at+len(token):].split(',')[0].isdigit():
                values=next(csv.reader([line[at:]]))
                if len(values)!=len(header):raise ValueError('incomplete sample row: '+line)
                row=dict(zip(header,values))
                rows.append({k:(v if k in ('case','op') else int(v)) for k,v in row.items()})
                break
        token='compositor-cost: '
        if token in line:
            data=line.split(token,1)[1].split(',')
            if len(data)==5 and data[0].isdigit():
                start,composed,submitted,pixels,rects=map(int,data)
                frames.append(dict(start=start,composed=composed,submitted=submitted,pixels=pixels,rects=rects))
    return rows,frames

def summarize(text):
    rows,frames=parse(text)
    if frames: assert 'compositor-cost all rows flushed' in text, 'incomplete compositor trace'
    assert len(rows)==1200,f'expected 1200 samples; got {len(rows)}'
    assert 'typing-cost all checks passed' in text
    groups=[]
    for kind in KINDS:
        for paragraphs in (1,100,1000):
            selected=[r for r in rows if r['case']==kind and r['paragraphs']==paragraphs]
            assert len(selected)==100 and {r['sample'] for r in selected}==set(range(100))
            for op in ('insert','backspace','both'):
                rs=[r for r in selected if op=='both' or r['op']==op]
                metrics={key:{'p50':percentile([r[key] for r in rs],50),'p95':percentile([r[key] for r in rs],95),'p99':percentile([r[key] for r in rs],99),'max':max(r[key] for r in rs)} for key in rs[0] if key not in ('case','paragraphs','sample','op','started_ns')}
                groups.append(dict(case=kind,paragraphs=paragraphs,op=op,samples=len(rs),metrics=metrics))
    # FrameDone may precede composition. Absolute timestamps allow offline matching
    # without changing compositor scheduling. A frame is only a candidate: no
    # protocol correlation ID proves which scene contains a particular character.
    candidates=[]
    starts=sorted(r['started_ns'] for r in rows) if rows and 'started_ns' in rows[0] else []
    for row in rows:
        if not starts or not frames:break
        start=row['started_ns'];last=start+row['last_publish_ns']
        next_start=min((s for s in starts if s>start),default=start+5_000_000_000)
        matched=[f for f in frames if f['start']>=last and f['submitted']<next_start]
        if matched:candidates.append(dict(case=row['case'],paragraphs=row['paragraphs'],sample=row['sample'],candidate_framebuffer_ns=matched[-1]['submitted']-start))
    return dict(groups=groups,compositor_frames=frames,candidate_framebuffer_matches=candidates,
                note='FrameDone is not scanout. Timestamp-only compositor matches are candidates, not proven per-edit visibility.')

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('log',type=Path)
    p.add_argument('--json',type=Path)
    a=p.parse_args();result=summarize(a.log.read_text(errors='replace'))
    if a.json:a.json.write_text(json.dumps(result,indent=2)+'\n')
    print('case       paragraphs   settled p50/p95 ms   dispatch   handler   layout    paint   frames    damage px')
    for group in result['groups']:
        if group['op']!='both':continue
        m=group['metrics']
        print(f"{group['case']:10} {group['paragraphs']:10} {m['settled_ns']['p50']/1e6:9.3f}/{m['settled_ns']['p95']/1e6:<9.3f} "+' '.join(f"{m[k]['p50']/1e6:8.3f}" for k in ('dispatch_ns','handler_ns','layout_ns','paint_ns'))+f" {m['frames']['p50']:8} {m['damage_pixels']['p50']:12}")
    print(f"{len(result['compositor_frames'])} compositor frames; {len(result['candidate_framebuffer_matches'])} timestamp-only candidate matches")
