#!/usr/bin/env python3
"""Summarize complete physical desktop cohorts; do not infer a performance win."""
import argparse
import json
from pathlib import Path
import re
import statistics


def distribution(values):
    values = sorted(values)
    assert values
    return {'count': len(values), 'median_ns': statistics.median(values),
            'p95_ns': values[(95*len(values)+99)//100-1], 'max_ns': values[-1]}


def read(path, mode):
    text = path.read_text()
    assert 'composition session: PASS' in text, f'{path}: no supervised clean exit'
    assert 'composition workload: PASS 1440 acknowledged frames' in text, f'{path}: incomplete client'
    assert f'composition cohort: {mode} completed frames=' in text, f'{path}: incomplete compositor'
    rows = re.findall(r'composition-csv: '+mode+r',(\d+),(\d+),(\d+),(\d+),(\d+),(\d+),(\d+)', text)
    rows = [list(map(int,row)) for row in rows]
    assert rows and [r[0] for r in rows] == list(range(len(rows))), f'{path}: missing/duplicate compositor samples'
    assert all(a[1] <= b[1] for a,b in zip(rows, rows[1:])), f'{path}: clock regression'
    clients = re.findall(r'composition-client-csv: (\d+),(\d+),(cell|whole|recreate),(\d+),(\d+)', text)
    assert len(clients) == 1440 and [(int(c),int(f)) for c,f,_,_,_ in clients] == [(c,f) for c in range(3) for f in range(480)], f'{path}: missing/duplicate client samples'
    for c,f,phase,_,_ in clients:
        frame=int(f)
        assert phase == ('cell' if frame<120 else 'whole' if frame<360 else 'recreate')
    assert all(int(a[3]) <= int(b[3]) for a,b in zip(clients,clients[1:])), f'{path}: client clock regression'
    phases = {name: distribution([int(rtt) for _,_,phase,_,rtt in clients if phase==name]) for name in ('cell','whole','recreate')}
    sources = re.findall(r'composition (?:cohort: .*|workload: .*?)source=([^\s]+)', text)
    assert sources and len(set(sources)) == 1, f'{path}: inconsistent/missing source'
    assert re.fullmatch(r'[0-9a-f]{40}',sources[0]), f'{path}: clean recorded source required'
    max_submission = max(r[6] for r in rows)
    if mode != 'cpu':
        assert 0 < max_submission < 2_000_000_000, f'{path}: absent or over-budget completion timing'
    result = {'log': str(path), 'source': sources[0], 'mode': mode,
              'callback_total': distribution([r[5] for r in rows]),
              'record': distribution([r[2] for r in rows]),
              'render_readback': distribution([r[3] for r in rows]),
              'publication': distribution([r[4] for r in rows]),
              'max_submission_ns': max_submission, 'client_roundtrip': phases,
              'client_span_ns': int(clients[-1][3])-int(clients[0][3])}
    return result


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cpu',type=Path,nargs='+',required=True)
    parser.add_argument('--gpu',type=Path,nargs='+',required=True)
    parser.add_argument('--verify',type=Path,required=True)
    parser.add_argument('--pixels',type=Path,required=True)
    args=parser.parse_args()
    assert len(args.cpu)>=4 and len(args.gpu)>=4,'four complete runs per variant required (ABBA ABBA)'
    assert len(set(args.cpu+args.gpu)) == len(args.cpu+args.gpu),'run logs must be distinct'
    assert 'composition exact pixels: PASS (16 frames)' in args.pixels.read_text(),'pixel probe missing'
    verify=read(args.verify,'verify')
    runs=[read(p,'cpu') for p in args.cpu]+[read(p,'gpu') for p in args.gpu]
    assert len({r['source'] for r in runs+[verify]})==1,'cohort source mismatch'
    print(json.dumps({'runs':runs,'verification':verify,
        'limitations':['callback ends at inherited framebuffer publication, not panel visibility',
                      'FrameDone acknowledges a server snapshot, not a display fence',
                      'verification timings include CPU reference/comparison and are excluded from performance runs',
                      'no clocks inferred; append actual observer evidence separately',
                      'no adoption verdict: assess each workload and repeatability']},indent=2))


if __name__=='__main__':
    main()
