#!/usr/bin/env python3
"""Compare qcom-loc's LOC tables, encoders and decoders with hash-pinned Qualcomm and libqmi sources.

Downloads the files in SOURCE.json into a task-owned --target directory and verifies their SHA-256.
From Qualcomm's location_service_v02.h it takes message IDs, enum values and masks; from
location_service_v02.c (the IDL tables of the same commit) the TLV ID, type and order of every field.
From libqmi it takes message and TLV IDs (qmi-service-loc.json) and enum values (qmi-enums-loc.h).
It then:
  1. checks every value in src/source.rs against those sources;
  2. checks the plan 11.4 disagreements still exist and that we follow Qualcomm in each;
  3. encodes sample requests by interpreting the IDL tables and compares the bytes with our encoders;
  4. encodes sample indications from the IDL tables and compares our decoders' readings with the samples.
No device, modem data or position is involved; coordinates are synthetic.
"""
import argparse
import base64
import hashlib
import json
import os
import re
import struct
import subprocess
from pathlib import Path
from urllib.request import urlopen

PACKAGE = Path(__file__).resolve().parents[1]
p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument('--target', type=Path, required=True, help='Task-owned disposable output directory')
a = p.parse_args()
out = a.target.resolve()
cache = out / 'reference'
cache.mkdir(parents=True, exist_ok=True)
failures = []


def check(ok, what):
    if not ok:
        failures.append(what)


# ------------------------------------------------------------------ pinned sources
files = {}
for pin in json.loads((PACKAGE / 'SOURCE.json').read_text()):
    f = cache / pin['path']
    f.parent.mkdir(parents=True, exist_ok=True)
    if not f.exists() or hashlib.sha256(f.read_bytes()).hexdigest() != pin['sha256']:
        raw = urlopen(pin['url'], timeout=60).read()
        f.write_bytes(base64.b64decode(raw) if pin['url'].endswith('?format=TEXT') else raw)
    b = f.read_bytes()
    if len(b) != pin['bytes'] or hashlib.sha256(b).hexdigest() != pin['sha256']:
        raise SystemExit('reference hash mismatch: ' + pin['path'])
    files[pin['path']] = b.decode()
header = files['qualcomm/location_service_v02.h']
idl_c = files['qualcomm/location_service_v02.c']
libqmi_json = json.loads('\n'.join(l for l in files['libqmi/data/qmi-service-loc.json'].splitlines()
                                   if not l.strip().startswith('//')))
libqmi_enums_h = files['libqmi/src/libqmi-glib/qmi-enums-loc.h']

# ------------------------------------------------------------------ Qualcomm header values
q_values = {}
for name, value in re.findall(r'^#define (\w+)\s+(0x[0-9A-Fa-f]+|\d+)\s*$', header, re.M):
    q_values[name] = int(value, 0)
for name, value in re.findall(r'^#define (\w+) \(\(\w+\)(0x[0-9A-Fa-f]+)u?l?l?\)', header, re.M):
    q_values[name] = int(value, 0)
for name, value in re.findall(r'^\s*(eQMI_LOC_\w+_V02) = (-?(?:0x[0-9A-Fa-f]+|\d+))', header, re.M):
    q_values[name] = int(value, 0)
check(q_values.get('LOC_V02_IDL_MINOR_VERS') == 0x34, 'header is IDL 2.52')

# ------------------------------------------------------------------ Qualcomm IDL tables


def tokens(body):
    out, depth, cur = [], 0, ''
    for ch in re.sub(r'/\*.*?\*/', '', body, flags=re.S):
        if ch == '(':
            depth += 1
        elif ch == ')':
            depth -= 1
        if ch == ',' and depth == 0:
            out.append(cur.strip())
            cur = ''
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return out


def element(t, i):
    ty = t[i]
    field = re.search(r'QMI_IDL_OFFSET\w*\(\w+, (\w+)\)', t[i + 1]).group(1)
    i += 2
    base = re.search(r'QMI_IDL_(GENERIC_\d_BYTE|AGGREGATE|STRING)', ty).group(1)
    e = {'field': field, 'base': base, 'array': 'IS_ARRAY' in ty, 'var': 'IS_VARIABLE_LEN' in ty,
         'sz16': 'SZ_IS_16' in ty}
    if e['array']:
        i += 2 if e['sz16'] else 1
        if e['var'] and base != 'STRING':
            i += 1
    if base == 'AGGREGATE':
        e['type'] = int(re.search(r'QMI_IDL_TYPE88\(\d+, (\d+)\)', t[i]).group(1))
        i += 1
    return e, i


idl_messages, idl_structs = {}, {}
for m in re.finditer(r'(?m)^static const uint8_t (\w+)_data_v02\[\] = \{(.*?)\n\};', idl_c, re.S):
    name, t = m.group(1) + '_v02', tokens(m.group(2))
    if t and t[-1] == 'QMI_IDL_FLAG_END_VALUE':
        fields, i = [], 0
        while i < len(t) - 1:
            e, i = element(t, i)
            fields.append(e)
        idl_structs[name] = fields
    else:
        tlvs, i = [], 0
        while i < len(t):
            optional = 'QMI_IDL_TLV_FLAGS_OPTIONAL' in t[i]
            if optional:
                i += 1
            tlv = int(re.findall(r'0x[0-9A-Fa-f]+', t[i])[-1], 16)
            e, i = element(t, i + 1)
            e.update(tlv=tlv, optional=optional)
            tlvs.append(e)
        idl_messages[name] = tlvs
empty_messages = {m + '_v02' for m in re.findall(r'^ \* (\w+) is empty$', idl_c, re.M)}
table = re.search(r'loc_type_table_v02\[\] = \{(.*?)\n\};', idl_c, re.S).group(1)
type_names = re.findall(r'\{sizeof\((\w+)\), \w+_data_v02\}', table)
arrays = len(re.findall(r'(?m)^static const uint8_t \w+_data_v02\[\] = \{', idl_c))
check(len(idl_messages) + len(idl_structs) == arrays and len(type_names) == len(idl_structs),
      'every IDL table parsed (%d messages, %d structs, %d arrays)' % (len(idl_messages), len(idl_structs), arrays))

# ------------------------------------------------------------------ libqmi
l_enums = {}
for name, expr in re.findall(r'^\s*(QMI_LOC_\w+)\s*=\s*([^,\n/]+)', libqmi_enums_h, re.M):
    expr = expr.strip()
    s = re.fullmatch(r'(\d+)\s*<<\s*(\d+)', expr)
    if s:
        l_enums[name] = int(s.group(1)) << int(s.group(2))
    elif re.fullmatch(r'-?(0x[0-9A-Fa-f]+|\d+)', expr):
        l_enums[name] = int(expr, 0)


def libqmi_entry(kind, name):
    hits = [e for e in libqmi_json if e.get('type') == kind and e.get('name') == name]
    return hits[0] if len(hits) == 1 else None


# ------------------------------------------------------------------ our tables and vectors
SAMPLES_ORBIT = bytes((i * 7) % 256 for i in range(2500))[1024:2048]
REQUESTS = [  # name, IDL struct, message macro, transaction, fields: must match examples/source-tables.rs
    ('reg_events', 'qmiLocRegEventsReqMsgT_v02', 'QMI_LOC_REG_EVENTS_REQ_V02', 1, {'eventRegMask': 0x1F7}),
    ('start', 'qmiLocStartReqMsgT_v02', 'QMI_LOC_START_REQ_V02', 2,
     {'sessionId': 1, 'fixRecurrence': q_values['eQMI_LOC_RECURRENCE_PERIODIC_V02'],
      'horizontalAccuracyLevel': q_values['eQMI_LOC_ACCURACY_HIGH_V02'],
      'intermediateReportState': q_values['eQMI_LOC_INTERMEDIATE_REPORTS_ON_V02'], 'minInterval': 1000}),
    ('stop', 'qmiLocStopReqMsgT_v02', 'QMI_LOC_STOP_REQ_V02', 3, {'sessionId': 1}),
    ('set_lock', 'qmiLocSetEngineLockReqMsgT_v02', 'QMI_LOC_SET_ENGINE_LOCK_REQ_V02', 4,
     {'lockType': q_values['eQMI_LOC_LOCK_NONE_V02']}),
    ('set_nmea', 'qmiLocSetNmeaTypesReqMsgT_v02', 'QMI_LOC_SET_NMEA_TYPES_REQ_V02', 5, {'nmeaSentenceType': None}),
    ('utc', 'qmiLocInjectUtcTimeReqMsgT_v02', 'QMI_LOC_INJECT_UTC_TIME_REQ_V02', 6,
     {'timeUtc': 1_700_000_000_000, 'timeUnc': 180_000}),
    ('inject_position', 'qmiLocInjectPositionReqMsgT_v02', 'QMI_LOC_INJECT_POSITION_REQ_V02', 7,
     {'latitude': ('d', 47.6), 'longitude': ('d', 8.5), 'horUncCircular': ('f', 5000.0), 'horConfidence': 68,
      'timestampUtc': 1_700_000_000_000, 'positionSrc': q_values['eQMI_LOC_POSITION_SRC_OTHER_V02']}),
    ('orbit', 'qmiLocInjectPredictedOrbitsDataReqMsgT_v02', 'QMI_LOC_INJECT_PREDICTED_ORBITS_DATA_REQ_V02', 8,
     {'totalSize': 2500, 'totalParts': 3, 'partNum': 2, 'partData': list(SAMPLES_ORBIT),
      'formatType': q_values['eQMI_LOC_PREDICTED_ORBITS_XTRA_V02']}),
    ('xtra', 'qmiLocInjectXtraDataReqMsgT_v02', 'QMI_LOC_INJECT_XTRA_DATA_REQ_V02', 9,
     {'totalSize': 2500, 'totalParts': 3, 'partNum': 2, 'partData': list(SAMPLES_ORBIT)}),
    ('delete', 'qmiLocDeleteAssistDataReqMsgT_v02', 'QMI_LOC_DELETE_ASSIST_DATA_REQ_V02', 10, {'deleteAllFlag': 1}),
    ('opmode', 'qmiLocSetOperationModeReqMsgT_v02', 'QMI_LOC_SET_OPERATION_MODE_REQ_V02', 11,
     {'operationMode': q_values['eQMI_LOC_OPER_MODE_STANDALONE_V02']}),
    ('get_revision', 'qmiLocGetServiceRevisionReqMsgT_v02', 'QMI_LOC_GET_SERVICE_REVISION_REQ_V02', 12, {}),
    ('get_lock', 'qmiLocGetEngineLockReqMsgT_v02', 'QMI_LOC_GET_ENGINE_LOCK_REQ_V02', 13, {}),
    ('get_nmea', 'qmiLocGetNmeaTypesReqMsgT_v02', 'QMI_LOC_GET_NMEA_TYPES_REQ_V02', 14, {}),
    ('get_events', 'qmiLocGetRegisteredEventsReqMsgT_v02', 'QMI_LOC_GET_REGISTERED_EVENTS_REQ_V02', 15, {}),
    ('get_opmode', 'qmiLocGetOperationModeReqMsgT_v02', 'QMI_LOC_GET_OPERATION_MODE_REQ_V02', 16, {}),
    ('get_source', 'qmiLocGetPredictedOrbitsDataSourceReqMsgT_v02',
     'QMI_LOC_GET_PREDICTED_ORBITS_DATA_SOURCE_REQ_V02', 17, {}),
    ('get_validity', 'qmiLocGetPredictedOrbitsDataValidityReqMsgT_v02',
     'QMI_LOC_GET_PREDICTED_ORBITS_DATA_VALIDITY_REQ_V02', 18, {}),
]
nmea_session = 0
for sym in ['GGA', 'RMC', 'GSV', 'GSA', 'GLGSV', 'GNGSA', 'GAGSV', 'GAGSA', 'PQGSA', 'PQGSV']:
    nmea_session |= q_values['QMI_LOC_NMEA_MASK_%s_V02' % sym]
for sym in ['GNGGA', 'GNRMC', 'GBGSV']:
    nmea_session |= l_enums['QMI_LOC_NMEA_TYPE_' + sym]
REQUESTS[4][4]['nmeaSentenceType'] = nmea_session


def sat(valid, system, svid, health, status, info, el, az, snr):
    return {'validMask': valid, 'system': system, 'gnssSvId': svid, 'healthStatus': health, 'svStatus': status,
            'svInfoMask': info, 'elevation': ('f', el), 'azimuth': ('f', az), 'snr': ('f', snr)}


INDICATIONS = [  # name, IDL struct, message macro, fields
    ('position', 'qmiLocEventPositionReportIndMsgT_v02', 'QMI_LOC_EVENT_POSITION_REPORT_IND_V02',
     {'sessionStatus': q_values['eQMI_LOC_SESS_STATUS_SUCCESS_V02'], 'sessionId': 1, 'latitude': ('d', 47.6),
      'longitude': ('d', 8.5), 'horUncCircular': ('f', 12.5), 'horConfidence': 68, 'speedHorizontal': ('f', 0.25),
      'altitudeWrtEllipsoid': ('f', 450.0), 'altitudeWrtMeanSeaLevel': ('f', 400.0), 'vertUnc': ('f', 20.0),
      'heading': ('f', 90.0), 'technologyMask': 1,
      'DOP': {'PDOP': ('f', 1.5), 'HDOP': ('f', 0.875), 'VDOP': ('f', 1.25)}, 'timestampUtc': 1_700_000_000_000,
      'leapSeconds': 18, 'gpsTime': {'gpsWeek': 2290, 'gpsTimeOfWeekMs': 123456}, 'timeUnc': ('f', 1.0)}),
    ('position_locked', 'qmiLocEventPositionReportIndMsgT_v02', 'QMI_LOC_EVENT_POSITION_REPORT_IND_V02',
     {'sessionStatus': q_values['eQMI_LOC_SESS_STATUS_ENGINE_LOCKED_V02'], 'sessionId': 1}),
    ('satellites', 'qmiLocEventGnssSvInfoIndMsgT_v02', 'QMI_LOC_EVENT_GNSS_SV_INFO_IND_V02',
     {'altitudeAssumed': 1, 'svList': [
         sat(0xff, q_values['eQMI_LOC_SV_SYSTEM_BDS_V02'], 205, 1, q_values['eQMI_LOC_SV_STATUS_TRACK_V02'],
             q_values['QMI_LOC_SVINFO_MASK_HAS_EPHEMERIS_V02'], 30.5, 271.25, 38.0),
         sat(0x0b, q_values['eQMI_LOC_SV_SYSTEM_QZSS_V02'], 193, 0, q_values['eQMI_LOC_SV_STATUS_SEARCH_V02'],
             0, 0.0, 0.0, 0.0)]}),
    ('satellites_none', 'qmiLocEventGnssSvInfoIndMsgT_v02', 'QMI_LOC_EVENT_GNSS_SV_INFO_IND_V02',
     {'altitudeAssumed': 0, 'svList': []}),
    ('nmea', 'qmiLocEventNmeaIndMsgT_v02', 'QMI_LOC_EVENT_NMEA_IND_V02', {'nmea': '$PQWP1,0*3C'}),
    ('time_request', 'qmiLocEventInjectTimeReqIndMsgT_v02', 'QMI_LOC_EVENT_INJECT_TIME_REQ_IND_V02',
     {'timeServerInfo': {'delayThreshold': 500, 'timeServerList': [{'serverUrl': 't.example'}]}}),
    ('orbit_request', 'qmiLocEventInjectPredictedOrbitsReqIndMsgT_v02',
     'QMI_LOC_EVENT_INJECT_PREDICTED_ORBITS_REQ_IND_V02',
     {'allowedSizes': {'maxFileSizeInBytes': 100000, 'maxPartSize': 1000},
      'serverList': {'serverList': [{'serverUrl': 'a.example'}, {'serverUrl': 'b.example'}]}}),
    ('position_request', 'qmiLocEventInjectPositionReqIndMsgT_v02', 'QMI_LOC_EVENT_INJECT_POSITION_REQ_IND_V02',
     {'latitude': ('d', 47.6), 'longitude': ('d', 8.5), 'horUncCircular': ('f', 1500.0), 'timestampUtc': 1}),
    ('engine', 'qmiLocEventEngineStateIndMsgT_v02', 'QMI_LOC_EVENT_ENGINE_STATE_IND_V02',
     {'engineState': q_values['eQMI_LOC_ENGINE_STATE_ON_V02']}),
    ('fix_session', 'qmiLocEventFixSessionStateIndMsgT_v02', 'QMI_LOC_EVENT_FIX_SESSION_STATE_IND_V02',
     {'sessionState': q_values['eQMI_LOC_FIX_SESSION_STARTED_V02'], 'sessionId': 1}),
    ('revision', 'qmiLocGetServiceRevisionIndMsgT_v02', 'QMI_LOC_GET_SERVICE_REVISION_IND_V02',
     {'status': 0, 'revision': 52, 'gnssMeFWVerString': 'x'}),
    ('lock', 'qmiLocGetEngineLockIndMsgT_v02', 'QMI_LOC_GET_ENGINE_LOCK_IND_V02',
     {'status': 0, 'lockType': q_values['eQMI_LOC_LOCK_ALL_V02']}),
    ('set_lock_offline', 'qmiLocSetEngineLockIndMsgT_v02', 'QMI_LOC_SET_ENGINE_LOCK_IND_V02',
     {'status': q_values['eQMI_LOC_PHONE_OFFLINE_V02']}),
    ('nmea_types', 'qmiLocGetNmeaTypesIndMsgT_v02', 'QMI_LOC_GET_NMEA_TYPES_IND_V02',
     {'status': 0, 'nmeaSentenceType': 0x1F}),
    ('events', 'qmiLocGetRegisteredEventsIndMsgT_v02', 'QMI_LOC_GET_REGISTERED_EVENTS_IND_V02',
     {'status': 0, 'eventRegMask': 0x1F7}),
    ('opmode', 'qmiLocGetOperationModeIndMsgT_v02', 'QMI_LOC_GET_OPERATION_MODE_IND_V02',
     {'status': 0, 'operationMode': 1}),
    ('orbit_part', 'qmiLocInjectPredictedOrbitsDataIndMsgT_v02', 'QMI_LOC_INJECT_PREDICTED_ORBITS_DATA_IND_V02',
     {'status': q_values['eQMI_LOC_GENERAL_FAILURE_V02'], 'partNum': 2}),
    ('xtra_part', 'qmiLocInjectXtraDataIndMsgT_v02', 'QMI_LOC_INJECT_XTRA_DATA_IND_V02',
     {'status': 0, 'partNum': 3}),
    ('source', 'qmiLocGetPredictedOrbitsDataSourceIndMsgT_v02', 'QMI_LOC_GET_PREDICTED_ORBITS_DATA_SOURCE_IND_V02',
     {'status': 0, 'allowedSizes': {'maxFileSizeInBytes': 100000, 'maxPartSize': 1024},
      'serverList': {'serverList': [{'serverUrl': 'a.example'}]}}),
    ('validity', 'qmiLocGetPredictedOrbitsDataValidityIndMsgT_v02',
     'QMI_LOC_GET_PREDICTED_ORBITS_DATA_VALIDITY_IND_V02',
     {'status': 0, 'validityInfo': {'startTimeInUTC': 1_700_000_000_000, 'durationHours': 168}}),
    ('utc_answer', 'qmiLocInjectUtcTimeIndMsgT_v02', 'QMI_LOC_INJECT_UTC_TIME_IND_V02', {'status': 0}),
]


def scalar(base, v):
    n = int(base.split('_')[1])
    if isinstance(v, tuple):
        return struct.pack('<' + v[0], v[1])
    return (v & ((1 << (8 * n)) - 1)).to_bytes(n, 'little')


def encode_element(e, v, top):
    def one(x):
        if e['base'] == 'AGGREGATE':
            return encode_struct(type_names[e['type']], x)
        return scalar(e['base'], x)
    if e['base'] == 'STRING':
        b = v.encode()
        return b if top else len(b).to_bytes(2 if e['sz16'] else 1, 'little') + b
    if e['array']:
        if not e['var']:
            raise SystemExit('fixed array in sample: ' + e['field'])
        return len(v).to_bytes(2 if e['sz16'] else 1, 'little') + b''.join(one(x) for x in v)
    return one(v)


def encode_struct(name, values):
    fields = idl_structs[name]
    if set(values) != {f['field'] for f in fields}:
        raise SystemExit('sample for %s must give exactly %s' % (name, [f['field'] for f in fields]))
    return b''.join(encode_element(f, values[f['field']], False) for f in fields)


def encode_message(kind, txn, msg_id, name, values):
    tlvs = idl_messages.get(name, [])
    if not tlvs and name not in empty_messages:
        raise SystemExit('no IDL table for ' + name)
    unknown = set(values) - {t['field'] for t in tlvs}
    if unknown:
        raise SystemExit('%s has no fields %s' % (name, unknown))
    body = b''
    for t in tlvs:
        if t['field'] in values:
            v = encode_element(t, values[t['field']], True)
            body += bytes([t['tlv']]) + len(v).to_bytes(2, 'little') + v
        elif not t['optional']:
            raise SystemExit('%s: mandatory %s missing from sample' % (name, t['field']))
    return bytes([kind]) + txn.to_bytes(2, 'little') + msg_id.to_bytes(2, 'little') + \
        len(body).to_bytes(2, 'little') + body


def f32b(v):
    return '%08x' % struct.unpack('<I', struct.pack('<f', v))[0]


def f64b(v):
    return '%016x' % struct.unpack('<Q', struct.pack('<d', v))[0]


def g(values, key, fmt=str):
    return fmt(values[key][1] if isinstance(values[key], tuple) else values[key]) if key in values else '-'


def expected_reading(name, v):
    """What our decoder must report for an IDL-encoded indication, in the example's format."""
    s = {t['field'] for t in idl_messages[name]}
    if name == 'qmiLocEventPositionReportIndMsgT_v02':
        known = {'sessionStatus', 'sessionId', 'latitude', 'longitude', 'horUncCircular', 'speedHorizontal',
                 'altitudeWrtEllipsoid', 'altitudeWrtMeanSeaLevel', 'vertUnc', 'heading', 'technologyMask', 'DOP',
                 'timestampUtc', 'leapSeconds', 'gpsTime'}
        dop = ','.join(f32b(v['DOP'][k][1]) for k in ('PDOP', 'HDOP', 'VDOP')) if 'DOP' in v else '-'
        gps = '%d,%d' % (v['gpsTime']['gpsWeek'], v['gpsTime']['gpsTimeOfWeekMs']) if 'gpsTime' in v else '-'
        body = ('status=%s session=%s lat=%s lon=%s unc=%s speed=%s alt_e=%s alt_m=%s vunc=%s heading=%s tech=%s '
                'dop=%s utc=%s leap=%s gps=%s') % (
            g(v, 'sessionStatus'), g(v, 'sessionId'), g(v, 'latitude', f64b), g(v, 'longitude', f64b),
            g(v, 'horUncCircular', f32b), g(v, 'speedHorizontal', f32b), g(v, 'altitudeWrtEllipsoid', f32b),
            g(v, 'altitudeWrtMeanSeaLevel', f32b), g(v, 'vertUnc', f32b), g(v, 'heading', f32b),
            g(v, 'technologyMask'), dop, g(v, 'timestampUtc'), g(v, 'leapSeconds'), gps)
        return len(set(v) - known), body
    if name == 'qmiLocEventGnssSvInfoIndMsgT_v02':
        body = 'assumed=%d n=%d' % (v['altitudeAssumed'], len(v['svList']))
        for x in v['svList']:
            body += ' sv=%d,%d,%d,%d,%d,%d,%s,%s,%s' % (
                x['validMask'], x['system'], x['gnssSvId'], x['healthStatus'], x['svStatus'], x['svInfoMask'],
                f32b(x['elevation'][1]), f32b(x['azimuth'][1]), f32b(x['snr'][1]))
        return 0, body
    if name == 'qmiLocEventNmeaIndMsgT_v02':
        return 0, 'nmea=' + v['nmea']
    if name == 'qmiLocEventInjectTimeReqIndMsgT_v02':
        t = v['timeServerInfo']
        return 0, 'delay=%d servers=%s' % (t['delayThreshold'], ','.join(x['serverUrl'] for x in t['timeServerList']))
    if name == 'qmiLocEventInjectPredictedOrbitsReqIndMsgT_v02':
        return 0, 'file=%d part=%d servers=%s' % (
            v['allowedSizes']['maxFileSizeInBytes'], v['allowedSizes']['maxPartSize'],
            ','.join(x['serverUrl'] for x in v['serverList']['serverList']))
    if name == 'qmiLocEventInjectPositionReqIndMsgT_v02':
        return 0, 'lat=%s lon=%s unc=%s utc=%d' % (
            f64b(v['latitude'][1]), f64b(v['longitude'][1]), f32b(v['horUncCircular'][1]), v['timestampUtc'])
    if name == 'qmiLocEventEngineStateIndMsgT_v02':
        return 0, 'engine=%d' % v['engineState']
    if name == 'qmiLocEventFixSessionStateIndMsgT_v02':
        return 0, 'state=%d session=%s' % (v['sessionState'], g(v, 'sessionId'))
    # Two-stage answers: status plus the one value we read.
    value_field = {
        'qmiLocGetServiceRevisionIndMsgT_v02': ('revision', 'revision=%d'),
        'qmiLocGetEngineLockIndMsgT_v02': ('lockType', 'value=%d'),
        'qmiLocGetNmeaTypesIndMsgT_v02': ('nmeaSentenceType', 'value=%d'),
        'qmiLocGetRegisteredEventsIndMsgT_v02': ('eventRegMask', 'value=%d'),
        'qmiLocGetOperationModeIndMsgT_v02': ('operationMode', 'value=%d'),
        'qmiLocInjectPredictedOrbitsDataIndMsgT_v02': ('partNum', 'part=%d'),
        'qmiLocInjectXtraDataIndMsgT_v02': ('partNum', 'part=%d'),
    }
    read = {'status'}
    if name in value_field and value_field[name][0] in v:
        f, fmt = value_field[name]
        read.add(f)
        val = fmt % v[f]
    elif name == 'qmiLocGetPredictedOrbitsDataValidityIndMsgT_v02' and 'validityInfo' in v:
        read.add('validityInfo')
        val = 'start=%d hours=%d' % (v['validityInfo']['startTimeInUTC'], v['validityInfo']['durationHours'])
    elif name == 'qmiLocGetPredictedOrbitsDataSourceIndMsgT_v02' and 'allowedSizes' in v:
        read |= {'allowedSizes', 'serverList'}
        val = 'file=%d part=%d servers=%s' % (
            v['allowedSizes']['maxFileSizeInBytes'], v['allowedSizes']['maxPartSize'],
            ','.join(x['serverUrl'] for x in v.get('serverList', {'serverList': []})['serverList']))
    else:
        val = '-'
    check('status' in s, name + ' answer has a status TLV')
    return len(set(v) - read), 'status=%d %s' % (v['status'], val)


vectors = []
expected = {}
for name, idl, macro, values in INDICATIONS:
    q = encode_message(4, 0, q_values[macro], idl, values)
    vectors.append('%s %s' % (name, q.hex()))
    skipped, body = expected_reading(idl, values)
    expected[name] = 'id=%d skipped=%d %s' % (q_values[macro], skipped, body)
(out / 'indications.txt').write_text('\n'.join(vectors) + '\n')

env = dict(os.environ, LOC_VECTORS=str(out / 'indications.txt'))
rust = subprocess.check_output(
    ['cargo', 'run', '--quiet', '--locked', '--manifest-path', str(PACKAGE / 'Cargo.toml'), '--target-dir',
     str(out / 'cargo'), '--example', 'source-tables'], env=env, text=True)
(out / 'rust-tables.txt').write_text(rust)
rows = [line.split(' ', 1) for line in rust.splitlines()]


def kind(k):
    return [r[1] for r in rows if r[0] == k]


# 1. Qualcomm message IDs, TLVs and values.
for r in kind('QMSG'):
    n, v = r.split()
    check(q_values.get(n) == int(v), 'message %s: ours %s, header %s' % (n, v, q_values.get(n)))
for r in kind('QTLV'):
    s, f, v = r.split()
    hits = [t['tlv'] for t in idl_messages.get(s, []) if t['field'] == f]
    check(hits == [int(v)], 'TLV %s.%s: ours %s, IDL %s' % (s, f, v, hits))
for r in kind('QSENT'):
    s, tags = (r.split() + [''])[:2]
    ours = {int(t) for t in tags.split(',') if t}
    tlvs = idl_messages.get(s, [])
    if not ours:
        check(s in empty_messages, '%s should be an empty request' % s)
        continue
    check(ours <= {t['tlv'] for t in tlvs}, '%s: we send TLVs the IDL lacks' % s)
    check({t['tlv'] for t in tlvs if not t['optional']} <= ours, '%s: a mandatory TLV is not sent' % s)
for r in kind('QVAL'):
    n, v = r.split()
    check(q_values.get(n) == int(v), 'value %s: ours %s, header %s' % (n, v, q_values.get(n)))
offset = 0
idl_sv = [(f['field'], int(f['base'].split('_')[1])) for f in idl_structs['qmiLocSvInfoStructT_v02']]
for (field, width), r in zip(idl_sv, kind('SVREC')):
    f, o, w = r.split()
    check((f, int(o), int(w)) == (field, offset, width), 'satellite record %s: ours %s/%s' % (field, o, w))
    offset += width
check(len(kind('SVREC')) == len(idl_sv), 'satellite record field count')
check(q_values['QMI_LOC_SV_INFO_LIST_MAX_SIZE_V02'] == 80 and offset == 28, 'satellite record is 28 bytes')

# libqmi IDs and values.
for r in kind('LMSG'):
    k, n, v = r.split('|')
    e = libqmi_entry(k, n)
    check(e is not None and int(e['id'], 16) == int(v), 'libqmi %s %s: ours %s' % (k, n, v))
for r in kind('LTLV'):
    k, m, n, v = r.split('|')
    e = libqmi_entry(k, m)
    fields = (e or {}).get('output' if k == 'Indication' else 'input', [])
    hits = [int(f['id'], 16) for f in fields if f.get('name') == n and 'id' in f]
    check(hits == [int(v)], 'libqmi TLV %s/%s: ours %s, libqmi %s' % (m, n, v, hits))
sats_used = [f for f in libqmi_entry('Indication', 'Position Report')['output'] if f.get('name') == 'Satellites Used']
check(sats_used and sats_used[0].get('size-prefix-format') == 'guint8'
      and sats_used[0].get('array-element') == {'format': 'guint16'}, 'libqmi Satellites Used is u8 count + u16 IDs')
for r in kind('LVAL'):
    n, v = r.split()
    check(l_enums.get(n) == int(v), 'libqmi value %s: ours %s, libqmi %s' % (n, v, l_enums.get(n)))
    check(n.replace('QMI_LOC_NMEA_TYPE_', 'QMI_LOC_NMEA_MASK_') + '_V02' not in q_values, n + ' is also in the header')

# 2. Plan 11.4: the disagreements exist, and we follow Qualcomm.
ours_q = dict(r.split() for r in kind('QVAL'))
for r in kind('DIS'):
    qsym, lsym, lval = r.split()
    check(qsym in ours_q, '%s listed as a disagreement but not in our values' % qsym)
    check(l_enums.get(lsym) == int(lval), 'libqmi %s is %s, recorded %s' % (lsym, l_enums.get(lsym), lval))
    check(q_values.get(qsym) != int(lval), '%s: Qualcomm and libqmi now agree; drop the entry' % qsym)
for m in kind('MISS'):
    check(m not in l_enums, 'libqmi now has %s' % m)
fix = [e for e in libqmi_json if e.get('type') == 'Indication' and e.get('id') == '0x002C']
check(len(fix) == 1 and fix[0]['name'] != 'Fix Session State'
      and q_values['QMI_LOC_EVENT_FIX_SESSION_STATE_IND_V02'] == 0x2C, 'indication 0x002C naming differs as in 11.4')

# 3. Encoders against the IDL.
ours_vec = dict(r.split() for r in kind('VEC'))
check(set(ours_vec) == {r[0] for r in REQUESTS}, 'request vector sets differ')
for name, idl, macro, txn, values in REQUESTS:
    want = encode_message(0, txn, q_values[macro], idl, values).hex()
    got = ours_vec.get(name, '')
    at = next((i for i, (x, y) in enumerate(zip(got, want)) if x != y), min(len(got), len(want))) // 2
    check(got == want, 'request %s differs from byte %d: ours %s, IDL %s' % (
        name, at, got[2 * at:2 * at + 32], want[2 * at:2 * at + 32]))

# 4. Decoders against IDL-encoded indications.
ours_dec = dict(r.split(' ', 1) for r in kind('DEC'))
for name, want in expected.items():
    check(ours_dec.get(name) == want, 'indication %s:\n  ours %s\n  want %s' % (name, ours_dec.get(name), want))

if failures:
    raise SystemExit('FAIL\n' + '\n'.join(failures))
print('PASS: %d message IDs, %d TLV IDs, %d enum/mask/limit values, %d request TLV sets and the 28-byte satellite '
      'record match location_service_v02 (IDL 2.52)' % (len(kind('QMSG')), len(kind('QTLV')), len(kind('QVAL')),
                                                       len(kind('QSENT'))))
print('PASS: %d libqmi message IDs, %d TLVs, %d values; %d plan 11.4 disagreements still hold and follow Qualcomm'
      % (len(kind('LMSG')), len(kind('LTLV')), len(kind('LVAL')), len(kind('DIS')) + len(kind('MISS')) + 1))
print('PASS: %d request encodings equal bytes interpreted from the IDL tables; %d IDL-encoded indications '
      'decode to their sample values' % (len(REQUESTS), len(INDICATIONS)))
