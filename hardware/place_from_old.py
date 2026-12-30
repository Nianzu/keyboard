"""
place_from_old.py - copy keyboard geometry from the old keybo board into the new one.

Copies, at exact coordinates (optionally mirrored and/or shifted):
  * Edge.Cuts outline (lines, arcs, circles, rectangles, polygons)
  * the 21 key switches, matched by their schematic Value (R0C0 ... R2C5, T0 ... T2)
  * one SK6812 LED under each key, in data-chain order along LED_PATH
  * mechanical parts that use the same footprint as before: USB-C (J1), magnetic link (J6),
    reset button, M2 mounting holes

Run it from the KiCad 10 PCB editor: Tools -> Scripting Console, then
    exec(open('/path/to/place_from_old.py').read())
Save a copy of your board first. Undo does not cover script changes.

Written with Claude (AI-assisted), per the keybo AI policy.
"""
import math

# ------------------------------------------------------------------ settings
OLD_BOARD = '/home/nico/software/xiao_corne/xiao_corne.kicad_pcb'   # reference layout

# Which copy of the "half" sheet to place, if both halves are in this project (e.g. 'Left' / 'Right').
# None = use every footprint in the board (single-half project, as it is today).
TARGET_SHEET = None

MIRROR = False          # True = build the opposite-hand half (mirror about MIRROR_AXIS_X)
MIRROR_AXIS_X = 0.0     # mm; mirror line x = this value
OFFSET = (0.0, 0.0)     # mm; shift applied after mirroring (to put the second half beside the first)

COPY_EDGE_CUTS = True
LED_OFFSET_FROM_OLD = True   # place LEDs where the old board had them (relative to their key)

# Order in which the LED data line visits the keys (first entry gets the first LED in the chain).
# Edit freely; key names are the switch Values from the schematic.
LED_PATH = ['T2', 'T1', 'T0',
            'R2C5', 'R1C5', 'R0C5',
            'R0C4', 'R1C4', 'R2C4',
            'R2C3', 'R1C3', 'R0C3',
            'R0C2', 'R1C2', 'R2C2',
            'R2C1', 'R1C1', 'R0C1',
            'R0C0', 'R1C0', 'R2C0']

# Mechanical parts whose footprint is unchanged: matched by footprint name (lib prefix ignored).
SAME_FOOTPRINT_PARTS = ['GCT_USB4110GFA', 'PinHeader_1x04_P2.54mm_Vertical', 'MJTP1117',
                        'MountingHole_2.2mm_M2_ISO14580_Pad_TopBottom']
# Old parts whose footprint changed: only their old position is printed, place these by hand.
REPORT_ONLY = ['SW_SLW-864574-5A-RA-N-D', 'PinHeader_1x02_P2.00mm_Vertical']


# ------------------------------------------------------------------ pure geometry (testable outside KiCad)
def fpname(fpid):
    return fpid.split(':')[-1]


def name_keys(switches):
    """switches: list of dicts with ref,x,y,angle. Returns {key_name: switch}.
    Grid = 3 rows x 6 columns, thumbs = the 3 lowest keys. C0 = column farthest from the thumbs
    (outer / pinky), C5 = innermost. T0 = outermost thumb, T2 = innermost."""
    if len(switches) != 21:
        raise ValueError('expected 21 key switches, found %d' % len(switches))
    s = sorted(switches, key=lambda k: k['y'])
    thumbs, grid = s[-3:], s[:-3]
    cols = []
    for k in sorted(grid, key=lambda k: k['x']):
        if cols and abs(cols[-1][0]['x'] - k['x']) < 3.0:
            cols[-1].append(k)
        else:
            cols.append([k])
    if len(cols) != 6 or any(len(c) != 3 for c in cols):
        raise ValueError('could not find a 6x3 grid: %s' % [len(c) for c in cols])
    gx = sum(k['x'] for k in grid) / len(grid)
    tx = sum(k['x'] for k in thumbs) / 3
    outward = 1 if gx > tx else -1                  # direction from thumbs toward the pinky side
    cols.sort(key=lambda c: -outward * c[0]['x'])   # outermost column first -> C0
    names = {}
    for ci, c in enumerate(cols):
        for ri, k in enumerate(sorted(c, key=lambda k: k['y'])):
            names['R%dC%d' % (ri, ci)] = k
    for ti, k in enumerate(sorted(thumbs, key=lambda k: -outward * k['x'])):
        names['T%d' % ti] = k
    return names


def pair_leds(keys, leds):
    """Return {key_name: (dx, dy, angle, side)}: each old LED relative to its nearest key, in key frame."""
    out = {}
    for name, k in keys.items():
        led = min(leds, key=lambda l: math.hypot(l['x'] - k['x'], l['y'] - k['y']))
        a = math.radians(k['angle'])
        dx, dy = led['x'] - k['x'], led['y'] - k['y']
        # rotate the offset back into the key's own frame (KiCad: +angle = CCW on screen, y down)
        lx = dx * math.cos(a) - dy * math.sin(a)
        ly = dx * math.sin(a) + dy * math.cos(a)
        out[name] = (lx, ly, led['angle'] - k['angle'], led['side'])
    return out


def led_chain(leds_new):
    """leds_new: list of dicts ref, din_net, dout_net. Returns refs in data order."""
    by_din = {l['din']: l for l in leds_new}
    douts = {l['dout'] for l in leds_new}
    starts = [l for l in leds_new if l['din'] not in douts]
    if len(starts) != 1:
        raise ValueError('LED chain start is ambiguous: %s' % [l['ref'] for l in starts])
    order, cur = [], starts[0]
    while cur is not None and cur['ref'] not in order:
        order.append(cur['ref'])
        cur = by_din.get(cur['dout'])
    if len(order) != len(leds_new):
        raise ValueError('LED chain is broken after %s' % order[-1])
    return order


def transform(x, y, angle):
    if MIRROR:
        x, angle = 2 * MIRROR_AXIS_X - x, -angle
    return x + OFFSET[0], y + OFFSET[1], angle


def key_frame(k, lx, ly):
    a = math.radians(k['angle'])
    return (k['x'] + lx * math.cos(a) + ly * math.sin(a),
            k['y'] - lx * math.sin(a) + ly * math.cos(a))


# ------------------------------------------------------------------ KiCad side
def run():
    import pcbnew
    mm = pcbnew.ToMM
    new = pcbnew.GetBoard()
    old = pcbnew.LoadBoard(OLD_BOARD)

    def info(fp):
        p = fp.GetPosition()
        return dict(ref=fp.GetReference(), value=fp.GetValue(), fpid=fp.GetFPIDAsString(),
                    x=mm(p.x), y=mm(p.y), angle=fp.GetOrientationDegrees(),
                    side='B' if fp.GetLayer() == pcbnew.B_Cu else 'F', fp=fp)

    def in_target(fp):
        if TARGET_SHEET is None:
            return True
        try:
            return fp.GetSheetname() == TARGET_SHEET
        except AttributeError:
            raise RuntimeError('this KiCad build has no FOOTPRINT.GetSheetname(); set TARGET_SHEET = None')

    def place(fp, x, y, angle, side):
        want_back = side == 'B'
        if (fp.GetLayer() == pcbnew.B_Cu) != want_back:
            pos = fp.GetPosition()
            try:
                fp.Flip(pos, pcbnew.FLIP_DIRECTION_LEFT_RIGHT)   # KiCad 9/10 API
            except (AttributeError, TypeError):
                fp.Flip(pos, True)                               # KiCad 8 API
        fp.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(y)))
        fp.SetOrientationDegrees(angle)

    olds = [info(f) for f in old.GetFootprints()]
    news = [info(f) for f in new.GetFootprints() if in_target(f)]

    # ---- keys
    old_sw = [o for o in olds if fpname(o['fpid']) == 'Hotswap_Choc_V1V2']
    keys = name_keys(old_sw)
    new_sw = {n['value']: n for n in news if fpname(n['fpid']) == 'Hotswap_Choc_V1V2'}
    log = []
    for name, k in sorted(keys.items()):
        n = new_sw.get(name)
        if n is None:
            log.append('!! no new switch with Value %s' % name); continue
        x, y, a = transform(k['x'], k['y'], k['angle'])
        place(n['fp'], x, y, a, k['side'])
        log.append('%-5s old %-5s -> %-6s (%.3f, %.3f) %+.1f deg' % (name, k['ref'], n['ref'], x, y, a))

    # ---- LEDs
    old_led = [o for o in olds if 'SK6812' in fpname(o['fpid'])]
    rel = pair_leds(keys, old_led)
    new_led = []
    for n in news:
        if 'SK6812' in fpname(n['fpid']):
            f = n['fp']
            new_led.append(dict(ref=n['ref'], din=f.FindPadByNumber('4').GetNetname(),
                                dout=f.FindPadByNumber('2').GetNetname(), n=n))
    chain = led_chain(new_led)
    by_ref = {l['ref']: l['n'] for l in new_led}
    for key_name, led_ref in zip(LED_PATH, chain):
        k = keys[key_name]
        lx, ly, da, side = rel[key_name]
        x, y = key_frame(k, lx, ly)
        x, y, a = transform(x, y, k['angle'] + da)
        place(by_ref[led_ref]['fp'], x, y, a, side)
        log.append('LED %-6s under %-5s (%.3f, %.3f)' % (led_ref, key_name, x, y))

    # ---- mechanical parts with unchanged footprints
    for name in SAME_FOOTPRINT_PARTS:
        o_list = sorted([o for o in olds if fpname(o['fpid']) == name], key=lambda o: o['ref'])
        n_list = sorted([n for n in news if fpname(n['fpid']) == name], key=lambda n: n['ref'])
        if len(o_list) != len(n_list):
            log.append('!! %s: %d old vs %d new - skipped' % (name, len(o_list), len(n_list))); continue
        for o, n in zip(o_list, n_list):
            x, y, a = transform(o['x'], o['y'], o['angle'])
            place(n['fp'], x, y, a, o['side'])
            log.append('%-6s <- old %-4s %s (%.3f, %.3f) %+.1f deg %s' % (n['ref'], o['ref'], name, x, y, a, o['side']))
    for name in REPORT_ONLY:
        for o in olds:
            if fpname(o['fpid']) == name:
                x, y, a = transform(o['x'], o['y'], o['angle'])
                log.append('place by hand: old %s %s was at (%.3f, %.3f) %+.1f deg %s' % (o['ref'], name, x, y, a, o['side']))

    # ---- board outline
    if COPY_EDGE_CUTS:
        def P(v):
            x, y, _ = transform(mm(v.x), mm(v.y), 0)
            return pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(y))
        count = 0
        for d in old.GetDrawings():
            if d.GetLayer() != pcbnew.Edge_Cuts or d.GetClass() != 'PCB_SHAPE':
                continue
            st = d.GetShape()
            s = pcbnew.PCB_SHAPE(new)
            s.SetShape(st)
            s.SetLayer(pcbnew.Edge_Cuts)
            s.SetWidth(d.GetWidth())
            if st == pcbnew.SHAPE_T_ARC:
                s.SetArcGeometry(P(d.GetStart()), P(d.GetArcMid()), P(d.GetEnd()))
            elif st in (pcbnew.SHAPE_T_SEGMENT, pcbnew.SHAPE_T_RECT, pcbnew.SHAPE_T_CIRCLE):
                s.SetStart(P(d.GetStart())); s.SetEnd(P(d.GetEnd()))
            elif st == pcbnew.SHAPE_T_POLY:
                s.SetPolyPoints([P(p) for p in d.GetPolyPoints()])
            else:
                log.append('!! Edge.Cuts shape type %s not copied' % st); continue
            new.Add(s); count += 1
        log.append('Edge.Cuts: copied %d shapes' % count)

    pcbnew.Refresh()
    print('\n'.join(log))


if __name__ != 'place_from_old_test':
    run()
