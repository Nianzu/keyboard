#!/usr/bin/env python3
"""
place_from_old_ipc.py - copy keyboard geometry from the old keybo board into the board that is
open in the KiCad 10 PCB editor, using KiCad's IPC API (kicad-python / kipy).

Copies, at exact coordinates (optionally mirrored and/or shifted):
  * Edge.Cuts outline (lines and arcs) from the old board file
  * the 21 key switches, matched by their schematic Value (R0C0 ... R2C5, T0 ... T2)
  * one SK6812 LED under each key, in data-chain order along LED_PATH
  * parts that kept the same footprint: USB-C, magnetic link J6, reset button, M2 holes

The old board is read straight from its .kicad_pcb file (it does not need to be open).

Setup (once):
    pip install kicad-python          # use a venv if your distro requires it
    KiCad: Preferences -> Plugins -> tick "Enable KiCad API", then restart KiCad
Run:
    1. Open the NEW board in the PCB editor (save first; the whole run is one undo step).
    2. python3 place_from_old_ipc.py /path/to/xiao_corne.kicad_pcb

KiCad 10.0.0-10.0.5 cannot flip parts over the API. If parts need to move to the other side
(LEDs and USB-C were on the bottom), the script selects them and stops: press F in the editor,
then run it again.

Written with Claude (AI-assisted), per the keybo AI policy.
"""
import math
import re
import sys

# ------------------------------------------------------------------ settings
MIRROR = False          # True = build the opposite-hand half (mirror about MIRROR_AXIS_X)
MIRROR_AXIS_X = 0.0     # mm
OFFSET = (0.0, 0.0)     # mm, applied after mirroring

# Only touch footprints whose reference number falls in this range, e.g. (100, 199) for the
# left half after annotating by sheet. None = every footprint in the board.
REF_RANGE = None

COPY_EDGE_CUTS = True
REPLACE_EDGE_CUTS = False   # True = delete the board's existing Edge.Cuts shapes first

# Order in which the LED data line visits the keys; the first LED in the chain goes under the
# first key listed. Key names are the switch Values from the schematic.
LED_PATH = ['T2', 'T1', 'T0',
            'R2C5', 'R1C5', 'R0C5',
            'R0C4', 'R1C4', 'R2C4',
            'R2C3', 'R1C3', 'R0C3',
            'R0C2', 'R1C2', 'R2C2',
            'R2C1', 'R1C1', 'R0C1',
            'R0C0', 'R1C0', 'R2C0']

SWITCH_FP = 'Hotswap_Choc_V1V2'
LED_FP_MATCH = 'SK6812'
SAME_FOOTPRINT_PARTS = ['GCT_USB4110GFA', 'PinHeader_1x04_P2.54mm_Vertical', 'MJTP1117',
                        'MountingHole_2.2mm_M2_ISO14580_Pad_TopBottom']
REPORT_ONLY = ['SW_SLW-864574-5A-RA-N-D', 'PinHeader_1x02_P2.00mm_Vertical']


# ------------------------------------------------------------------ old board file (pure Python)
def _sexp(text):
    tok = re.compile(r'\(|\)|"(?:[^"\\]|\\.)*"|[^\s()]+')
    stack = [[]]
    for m in tok.finditer(text):
        t = m.group(0)
        if t == '(':
            stack.append([])
        elif t == ')':
            x = stack.pop()
            stack[-1].append(x)
        else:
            stack[-1].append(t[1:-1].replace('\\"', '"') if t[0] == '"' else t)
    return stack[0][0]


def _kids(node, key):
    return [c for c in node if isinstance(c, list) and c and c[0] == key]


def _kid(node, key):
    k = _kids(node, key)
    return k[0] if k else None


def read_old_board(path):
    root = _sexp(open(path, encoding='utf-8').read())
    fps = []
    for fp in _kids(root, 'footprint'):
        at = _kid(fp, 'at')
        ref = next((p[2] for p in _kids(fp, 'property') if p[1] == 'Reference'), '?')
        fps.append(dict(ref=ref, fpid=fp[1], x=float(at[1]), y=float(at[2]),
                        angle=float(at[3]) if len(at) > 3 else 0.0,
                        side='B' if _kid(fp, 'layer')[1] == 'B.Cu' else 'F'))
    edges = []
    for kind in ('gr_line', 'gr_arc', 'gr_rect', 'gr_circle', 'gr_poly', 'gr_curve'):
        for g in _kids(root, kind):
            lay = _kid(g, 'layer')
            if not lay or lay[1] != 'Edge.Cuts':
                continue
            st = _kid(g, 'stroke')
            w = float(_kid(st, 'width')[1]) if st and _kid(st, 'width') else 0.05
            pt = lambda k: (float(_kid(g, k)[1]), float(_kid(g, k)[2]))
            if kind == 'gr_line':
                edges.append(('line', pt('start'), pt('end'), w))
            elif kind == 'gr_arc':
                edges.append(('arc', pt('start'), pt('mid'), pt('end'), w))
            else:
                edges.append(('unsupported', kind))
    return fps, edges


# ------------------------------------------------------------------ geometry (pure Python)
def fpname(fpid):
    return fpid.split(':')[-1]


def name_keys(switches):
    """Name the 21 old switches. Grid = 3 rows x 6 columns, thumbs = the 3 lowest keys.
    C0 = column farthest from the thumbs (pinky side), T0 = outermost thumb."""
    if len(switches) != 21:
        raise ValueError('expected 21 key switches in the old board, found %d' % len(switches))
    s = sorted(switches, key=lambda k: k['y'])
    thumbs, grid = s[-3:], s[:-3]
    cols = []
    for k in sorted(grid, key=lambda k: k['x']):
        if cols and abs(cols[-1][0]['x'] - k['x']) < 3.0:
            cols[-1].append(k)
        else:
            cols.append([k])
    if len(cols) != 6 or any(len(c) != 3 for c in cols):
        raise ValueError('could not find a 6x3 key grid: %s' % [len(c) for c in cols])
    outward = 1 if sum(k['x'] for k in grid) / 18 > sum(k['x'] for k in thumbs) / 3 else -1
    cols.sort(key=lambda c: -outward * c[0]['x'])
    names = {}
    for ci, c in enumerate(cols):
        for ri, k in enumerate(sorted(c, key=lambda k: k['y'])):
            names['R%dC%d' % (ri, ci)] = k
    for ti, k in enumerate(sorted(thumbs, key=lambda k: -outward * k['x'])):
        names['T%d' % ti] = k
    return names


def pair_leds(keys, leds):
    """Each old LED relative to its nearest key, in the key's own frame."""
    out = {}
    for name, k in keys.items():
        led = min(leds, key=lambda l: math.hypot(l['x'] - k['x'], l['y'] - k['y']))
        a = math.radians(k['angle'])
        dx, dy = led['x'] - k['x'], led['y'] - k['y']
        out[name] = (dx * math.cos(a) - dy * math.sin(a), dx * math.sin(a) + dy * math.cos(a),
                     led['angle'] - k['angle'], led['side'])
    return out


def key_frame(k, lx, ly):
    a = math.radians(k['angle'])
    return (k['x'] + lx * math.cos(a) + ly * math.sin(a),
            k['y'] - lx * math.sin(a) + ly * math.cos(a))


def led_chain(leds):
    """leds: dicts with ref, din, dout (net names). Returns refs in data order."""
    by_din = {l['din']: l for l in leds}
    douts = {l['dout'] for l in leds}
    starts = [l for l in leds if l['din'] not in douts]
    if len(starts) != 1:
        raise ValueError('LED chain start is ambiguous: %s' % [l['ref'] for l in starts])
    order, cur = [], starts[0]
    while cur is not None and cur['ref'] not in order:
        order.append(cur['ref'])
        cur = by_din.get(cur['dout'])
    if len(order) != len(leds):
        raise ValueError('LED chain is broken after %s' % order[-1])
    return order


def transform(x, y, angle=0.0):
    if MIRROR:
        x, angle = 2 * MIRROR_AXIS_X - x, -angle
    return x + OFFSET[0], y + OFFSET[1], angle


def plan(old_fps, new_fps):
    """Pure planning step. new_fps: dicts ref, value, fpname, side, pads{number: net}.
    Returns (moves, log). moves: list of (new_ref, x_mm, y_mm, angle_deg, side)."""
    moves, log = [], []
    keys = name_keys([o for o in old_fps if fpname(o['fpid']) == SWITCH_FP])
    new_sw = {}
    for n in new_fps:
        if n['fpname'] == SWITCH_FP:
            if n['value'] in new_sw:
                raise ValueError('two switches have Value %s; set REF_RANGE to pick one half' % n['value'])
            new_sw[n['value']] = n
    for name in sorted(keys):
        k, n = keys[name], new_sw.get(name)
        if n is None:
            log.append('!! no switch with Value %s in the open board' % name)
            continue
        x, y, a = transform(k['x'], k['y'], k['angle'])
        moves.append((n['ref'], x, y, a, k['side']))
        log.append('%-5s old %-5s -> %-6s (%8.3f, %8.3f) %+6.1f deg' % (name, k['ref'], n['ref'], x, y, a))

    rel = pair_leds(keys, [o for o in old_fps if LED_FP_MATCH in fpname(o['fpid'])])
    leds = [dict(ref=n['ref'], din=n['pads'].get('4', ''), dout=n['pads'].get('2', '') or 'NC-' + n['ref'])
            for n in new_fps if LED_FP_MATCH in n['fpname']]
    chain = led_chain(leds)
    if sorted(LED_PATH) != sorted(keys):
        raise ValueError('LED_PATH must list each of the 21 key names exactly once')
    for key_name, led_ref in zip(LED_PATH, chain):
        k = keys[key_name]
        lx, ly, da, side = rel[key_name]
        x, y = key_frame(k, lx, ly)
        x, y, a = transform(x, y, k['angle'] + da)
        moves.append((led_ref, x, y, a, side))
        log.append('LED %-6s under %-5s (%8.3f, %8.3f)' % (led_ref, key_name, x, y))

    for name in SAME_FOOTPRINT_PARTS:
        o_list = sorted([o for o in old_fps if fpname(o['fpid']) == name], key=lambda o: o['ref'])
        n_list = sorted([n for n in new_fps if n['fpname'] == name], key=lambda n: n['ref'])
        if len(o_list) != len(n_list):
            log.append('!! %s: %d in old board vs %d in open board - skipped' % (name, len(o_list), len(n_list)))
            continue
        for o, n in zip(o_list, n_list):
            x, y, a = transform(o['x'], o['y'], o['angle'])
            moves.append((n['ref'], x, y, a, o['side']))
            log.append('%-6s <- old %-4s %s (%8.3f, %8.3f) %+6.1f deg, %s side'
                       % (n['ref'], o['ref'], name, x, y, a, 'bottom' if o['side'] == 'B' else 'top'))
    for name in REPORT_ONLY:
        for o in old_fps:
            if fpname(o['fpid']) == name:
                x, y, a = transform(o['x'], o['y'], o['angle'])
                log.append('place by hand: old %s (%s) was at (%.3f, %.3f) %+.1f deg, %s side'
                           % (o['ref'], name, x, y, a, 'bottom' if o['side'] == 'B' else 'top'))
    return moves, log


# ------------------------------------------------------------------ KiCad IPC side
def main(old_path):
    from kipy import KiCad
    from kipy.board_types import BoardArc, BoardLayer, BoardSegment, FootprintInstance
    from kipy.errors import ApiError
    from kipy.geometry import Angle, Vector2
    from kipy.util.units import from_mm, to_mm

    old_fps, edges = read_old_board(old_path)
    kicad = KiCad()
    board = kicad.get_board()
    print('Connected to KiCad %s, board %s' % (kicad.get_version(), board.name))

    def refnum(ref):
        m = re.search(r'(\d+)$', ref)
        return int(m.group(1)) if m else -1

    fps = {}
    new = []
    for fp in board.get_footprints():
        ref = fp.reference_field.text.value
        if REF_RANGE and not (REF_RANGE[0] <= refnum(ref) <= REF_RANGE[1]):
            continue
        fps[ref] = fp
        new.append(dict(ref=ref, value=fp.value_field.text.value, fpname=fp.definition.id.name,
                        side='B' if fp.layer == BoardLayer.BL_B_Cu else 'F',
                        pads={p.number: p.net.name for p in fp.definition.pads}))

    moves, log = plan(old_fps, new)

    # parts that must change side
    to_flip = [fps[r] for r, x, y, a, side in moves
               if (fps[r].layer == BoardLayer.BL_B_Cu) != (side == 'B')]
    if to_flip:
        try:
            flipped = board.flip_items(to_flip)          # KiCad 10.0.6+ / kicad-python 0.8+
            if len(flipped) != len(to_flip):
                raise ApiError('only %d of %d parts flipped' % (len(flipped), len(to_flip)))
            print('Flipped %d parts to the other side.' % len(flipped))
        except (ApiError, AttributeError) as e:
            board.clear_selection()
            board.add_to_selection(to_flip)
            print('This KiCad cannot flip parts over the API (%s).' % e)
            print('%d parts are now selected in the PCB editor: %s' %
                  (len(to_flip), ', '.join(sorted(f.reference_field.text.value for f in to_flip))))
            print('Press F in the editor to flip them, then run this script again. Nothing else was changed.')
            return 1
        fps = {f.reference_field.text.value: f for f in board.get_footprints()
               if f.reference_field.text.value in fps}

    commit = board.begin_commit()
    try:
        changed = []
        for ref, x, y, a, side in moves:
            fp = fps[ref]
            fp.position = Vector2.from_xy_mm(x, y)
            fp.orientation = Angle.from_degrees(a)
            changed.append(fp)
        board.update_items(changed)

        if COPY_EDGE_CUTS:
            existing = [s for s in board.get_shapes() if s.layer == BoardLayer.BL_Edge_Cuts]
            if existing and not REPLACE_EDGE_CUTS:
                log.append('!! board already has %d Edge.Cuts shapes - outline NOT copied '
                           '(delete them or set REPLACE_EDGE_CUTS = True)' % len(existing))
            else:
                if existing:
                    board.remove_items(existing)
                shapes = []
                for e in edges:
                    if e[0] == 'line':
                        s = BoardSegment()
                        (x1, y1, _), (x2, y2, _) = transform(*e[1]), transform(*e[2])
                        s.start, s.end = Vector2.from_xy_mm(x1, y1), Vector2.from_xy_mm(x2, y2)
                    elif e[0] == 'arc':
                        s = BoardArc()
                        p = [transform(*q) for q in e[1:4]]
                        s.start, s.mid, s.end = [Vector2.from_xy_mm(q[0], q[1]) for q in p]
                    else:
                        log.append('!! Edge.Cuts %s not copied' % e[1])
                        continue
                    s.layer = BoardLayer.BL_Edge_Cuts
                    s.attributes.stroke.width = from_mm(e[-1])
                    shapes.append(s)
                board.create_items(shapes)
                log.append('Edge.Cuts: copied %d shapes%s' % (len(shapes), ' (replaced old outline)' if existing else ''))
        board.push_commit(commit, 'Place keys/LEDs/outline from old board')
    except Exception:
        board.drop_commit(commit)
        raise

    print('\n'.join(log))
    print('Done: one undo step (Ctrl+Z) reverts everything.')
    return 0


if __name__ == '__main__':
    if len(sys.argv) != 2:
        print(__doc__)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
