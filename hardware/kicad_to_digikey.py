#!/usr/bin/env python3
"""
kicad_to_digikey.py - turn a KiCad schematic/BOM into a DigiKey cart.

Reads a KiCad project (via kicad-cli) or an exported BOM CSV, groups parts by
part number, applies board count / spares, and writes:

  <name>_digikey.html      Open in a browser, tweak quantities, click
                           "Send to DigiKey cart" (DigiKey FastAdd POST).
  <name>_digikey.csv       Fallback: cart page -> "Upload a File".
  <name>_digikey_urls.txt  Fallback: FastAdd GET links (<1700 chars each).

With --resolve it also asks DigiKey's Product Information API which DigiKey
part number to buy for each line. A bare manufacturer part number usually maps
to the full-reel listing (10,000 minimum); --resolve picks the Cut Tape / bulk
variant that fits your quantity, checks stock, flags obsolete/EOL parts, lists
DigiKey's suggested substitutes, and bumps to the next price break when that
is cheaper overall.

Usage examples:
  python3 kicad_to_digikey.py myboard.kicad_sch --boards 5
  python3 kicad_to_digikey.py bom.csv --boards 5 --spare-pct 10 --resolve --open

--resolve setup (free, ~5 minutes, 1000 lookups/day):
  1. Sign in at https://developer.digikey.com, create an Organization, then a
     Production App. Tick the "ProductInformation V4" API product. Any
     callback URL works (e.g. https://localhost) - it's not used here.
  2. Put the app's credentials in the environment:
       export DIGIKEY_CLIENT_ID=...  DIGIKEY_CLIENT_SECRET=...
     or in ~/.config/kicad_to_digikey.json:
       {"client_id": "...", "client_secret": "..."}
  Responses are cached for 12h in ~/.cache/kicad_to_digikey (--no-cache to skip).

Schematic fields: DigiKey PN in a field like "Digikey"/"DK_PN" (auto-detected,
or --dk-field), MPN in "MPN"/"Manufacturer_Part_Number" (or --mpn-field),
optional "Manufacturer" (helps --resolve pick the right part), optional "Pack"
(units per DigiKey item, e.g. 10 for a 10-pack). Rows with DNP or "Exclude
from BOM" set are skipped.
"""

import argparse
import csv
import html
import json
import math
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser
from collections import OrderedDict

FASTADD_URL = "https://www.digikey.com/classic/ordering/fastadd.aspx"
GET_URL_LIMIT = 1700          # DigiKey says ~1700 chars is the safe max
CREF_MAX = 48                 # keep customer reference short for bag labels

DK_FIELD_CANDIDATES = [
    "Digikey", "DigiKey", "Digi-Key", "Digikey_PN", "DigiKey_PN", "Digi-Key_PN",
    "Digikey PN", "DigiKey PN", "Digi-Key PN", "Digikey Part Number",
    "DigiKey Part Number", "Digi-Key Part Number", "DK", "DK_PN", "DK PN",
    "Supplier Part Number", "SPN",
]
MPN_FIELD_CANDIDATES = [
    "MPN", "Manufacturer_Part_Number", "Manufacturer Part Number", "MFR_PN",
    "MFR PN", "Mfr PN", "Mfr_PN", "PartNumber", "Part Number", "MPN1",
]
MFR_FIELD_CANDIDATES = ["Manufacturer", "MANUFACTURER", "Mfr", "MFR", "Manufacturer_Name"]
REF_FIELDS = ["Reference", "Ref", "References", "Designator", "Refs"]
DNP_FIELDS = ["${DNP}", "DNP", "Do Not Populate"]
EXCL_FIELDS = ["${EXCLUDE_FROM_BOM}", "Exclude from BOM", "Excluded from BOM"]
PACK_FIELDS = ["Pack", "Pack Size", "PackSize", "Pack Qty"]
FALSY = ("", "NO", "FALSE", "0", "N")


# ----------------------------------------------------------------- BOM input

def find_kicad_cli(user_cmd):
    if user_cmd:
        return shlex.split(user_cmd)
    if os.environ.get("KICAD_CLI"):
        return shlex.split(os.environ["KICAD_CLI"])
    if shutil.which("kicad-cli"):
        return ["kicad-cli"]
    sys.exit(
        "kicad-cli not found. Either:\n"
        "  - pass --kicad-cli '<command>' (e.g. a path inside an extracted AppImage,\n"
        "    or \"flatpak run --command=kicad-cli org.kicad.KiCad\"), or\n"
        "  - export a CSV from the schematic editor (Tools > Generate Bill of\n"
        "    Materials) and pass that CSV instead.")


def check_cli_version(cli):
    """kicad-cli 'sch export bom' only exists in KiCad 8+, and an older
    kicad-cli can't read newer schematics anyway, so fail early and clearly."""
    try:
        res = subprocess.run(cli + ["version"], capture_output=True, text=True)
        ver = (res.stdout or res.stderr).strip()
        major = int(re.match(r"(\d+)", ver).group(1))
    except Exception:
        return  # can't tell; let the export try
    if major < 8:
        path = shutil.which(cli[0]) or cli[0]
        sys.exit(
            f"The kicad-cli being used ({path}) is KiCad {ver}, too old to export a BOM\n"
            "or read a KiCad 10 schematic. You probably have an old distro KiCad\n"
            "installed alongside your KiCad 10 AppImage. Fix by either:\n"
            "  - installing KiCad 10 from the PPA (replaces the old one), or\n"
            "  - pointing at a KiCad 10 kicad-cli with --kicad-cli '<command>', or\n"
            "  - exporting a BOM CSV from KiCad 10's schematic editor and passing that.")


def export_bom_with_cli(sch_path, cli, extra_fields):
    check_cli_version(cli)
    fields = ["Reference", "Value", "Footprint", "${DNP}"]
    for f in DK_FIELD_CANDIDATES + MPN_FIELD_CANDIDATES + MFR_FIELD_CANDIDATES \
            + PACK_FIELDS + extra_fields:
        if f not in fields:
            fields.append(f)
    out = tempfile.NamedTemporaryFile(suffix=".csv", delete=False).name
    cmd = cli + [
        "sch", "export", "bom",
        "--output", out,
        "--fields", ",".join(fields),
        "--labels", ",".join(fields),
        "--exclude-dnp",
        sch_path,
    ]
    print("Running:", " ".join(shlex.quote(c) for c in cmd), file=sys.stderr)
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        sys.exit("kicad-cli failed:\n" + res.stdout + res.stderr)
    return out


def read_csv(path):
    with open(path, newline="", encoding="utf-8-sig") as fh:
        sample = fh.read(4096)
        fh.seek(0)
        try:
            dialect = csv.Sniffer().sniff(sample, delimiters=",;\t")
        except csv.Error:
            dialect = csv.excel
        return list(csv.DictReader(fh, dialect=dialect))


def pick_field(headers, wanted, candidates):
    lower = {h.strip().lower(): h for h in headers if h}
    if wanted:
        h = lower.get(wanted.strip().lower())
        if not h:
            sys.exit(f"Field '{wanted}' not in BOM columns: {headers}")
        return h
    for c in candidates:
        if c.lower() in lower:
            return lower[c.lower()]
    return None


def expand_refs(text):
    """'R1-R3, R7' or 'R1,R2' or 'R1 R2' -> ['R1','R2','R3','R7']"""
    out = []
    for tok in re.split(r"[,\s;]+", text or ""):
        tok = tok.strip()
        if not tok:
            continue
        m = re.fullmatch(r"([A-Za-z_#]+)(\d+)-(?:[A-Za-z_#]+)?(\d+)", tok)
        if m:
            p, a, b = m.group(1), int(m.group(2)), int(m.group(3))
            out += [f"{p}{i}" for i in range(a, b + 1)]
        else:
            out.append(tok)
    return [r for r in out if not r.startswith("#")]   # drop power symbols


def ref_key(r):
    m = re.match(r"([A-Za-z_]+)(\d+)", r)
    return (m.group(1), int(m.group(2))) if m else (r, 0)


def compress_refs(refs):
    """['R1','R2','R3','R7'] -> 'R1-R3,R7'"""
    parts, run = [], []
    for r in sorted(set(refs), key=ref_key):
        p, n = ref_key(r)
        if run and run[-1][0] == p and run[-1][1] == n - 1:
            run.append((p, n))
            continue
        if run:
            parts.append(run)
        run = [(p, n)]
    if run:
        parts.append(run)
    s = []
    for run in parts:
        if len(run) >= 3:
            s.append(f"{run[0][0]}{run[0][1]}-{run[-1][0]}{run[-1][1]}")
        else:
            s += [f"{p}{n}" for p, n in run]
    return ",".join(s)


def build_lines(rows, args):
    headers = list(rows[0].keys()) if rows else []
    ref_f = pick_field(headers, None, REF_FIELDS)
    if not ref_f:
        sys.exit(f"No reference column found. Columns: {headers}")
    dk_f = pick_field(headers, args.dk_field, DK_FIELD_CANDIDATES)
    mpn_f = pick_field(headers, args.mpn_field, MPN_FIELD_CANDIDATES)
    mfr_f = pick_field(headers, None, MFR_FIELD_CANDIDATES)
    dnp_f = pick_field(headers, None, DNP_FIELDS)
    excl_f = pick_field(headers, None, EXCL_FIELDS)
    pack_f = pick_field(headers, None, PACK_FIELDS)
    val_f = pick_field(headers, None, ["Value", "Val"])
    fp_f = pick_field(headers, None, ["Footprint", "Package"])

    # Only keep a detected field if it actually has data in it.
    def has_data(f):
        return f and any((r.get(f) or "").strip() for r in rows)
    if not has_data(dk_f):
        dk_f = None
    if not has_data(mpn_f):
        mpn_f = None
    print(f"Using columns: ref={ref_f!r} digikey={dk_f!r} mpn={mpn_f!r}",
          file=sys.stderr)

    def get(r, f):
        return (r.get(f) or "").strip() if f else ""

    groups = OrderedDict()
    missing = []
    skip = [s.upper() for s in args.skip_prefix]
    for r in rows:
        if any(f and get(r, f).upper() not in FALSY for f in (dnp_f, excl_f)):
            continue
        refs = expand_refs(r.get(ref_f, ""))
        refs = [x for x in refs if not any(x.upper().startswith(s) for s in skip)]
        if not refs:
            continue
        dk, mpn, val, fp = get(r, dk_f), get(r, mpn_f), get(r, val_f), get(r, fp_f)
        if dk:
            key, kind = dk, "dk"
        elif mpn:
            key, kind = mpn, "mpn"
        else:
            missing.append((compress_refs(refs), val, fp))
            continue
        try:
            pack = max(1, int(float(get(r, pack_f) or 1)))
        except ValueError:
            pack = 1
        g = groups.setdefault(key, {"pn": key, "kind": kind, "refs": set(),
                                    "value": val, "footprint": fp, "pack": pack,
                                    "mpn": mpn, "mfr": get(r, mfr_f)})
        g["refs"].update(refs)

    lines = []
    for g in groups.values():
        lines.append({
            "pn": g["pn"], "kind": g["kind"], "per_board": len(g["refs"]),
            "passive": all(re.match(r"(R|C|L|FB)\d", x, re.I) for x in g["refs"]),
            "value": g["value"], "pack": g["pack"],
            "footprint": g["footprint"].split(":")[-1],
            "refs": compress_refs(g["refs"]),
            "mpn": g["mpn"], "mfr": g["mfr"],
        })
    lines.sort(key=lambda l: ref_key(l["refs"]))
    return lines, missing


def order_qty(line, boards, spare_pct, min_passive):
    need = line["per_board"] * boards
    q = math.ceil(need * (1 + spare_pct / 100.0))
    if line["passive"]:
        q = max(q, min_passive)
    return math.ceil(q / line.get("pack", 1))   # multi-packs order by the pack


def final_qty(line, args):
    res = line.get("res")
    if res and res.get("qty"):
        return res["qty"]
    return order_qty(line, args.boards, args.spare_pct, args.min_passive)


def cref_for(line, prefix):
    s = (prefix + " " if prefix else "") + line["refs"]
    return s if len(s) <= CREF_MAX else s[:CREF_MAX - 1] + "+"


# ----------------------------------------------------------------- DigiKey API

class DigiKeyError(Exception):
    pass


class DigiKey:
    BASE = "https://api.digikey.com"

    def __init__(self, client_id, client_secret, site="US", currency="USD",
                 account_id=None, use_cache=True):
        self.cid, self.secret = client_id, client_secret
        self.site, self.currency, self.account_id = site, currency, account_id
        self.use_cache = use_cache
        self.cache_dir = os.path.expanduser("~/.cache/kicad_to_digikey")
        self._token, self._exp = None, 0
        self.calls = 0

    @classmethod
    def from_env(cls, use_cache=True):
        cid = os.environ.get("DIGIKEY_CLIENT_ID")
        sec = os.environ.get("DIGIKEY_CLIENT_SECRET")
        acct = os.environ.get("DIGIKEY_ACCOUNT_ID")
        cfg = os.path.expanduser("~/.config/kicad_to_digikey.json")
        if (not cid or not sec) and os.path.exists(cfg):
            with open(cfg) as fh:
                c = json.load(fh)
            cid, sec = c.get("client_id"), c.get("client_secret")
            acct = acct or c.get("account_id")
        if not cid or not sec:
            sys.exit("--resolve needs DigiKey API credentials. See the setup notes at the\n"
                     "top of this script (python3 kicad_to_digikey.py --help).")
        return cls(cid, sec, account_id=acct, use_cache=use_cache)

    # -- plumbing
    def token(self):
        if self._token and time.time() < self._exp - 30:
            return self._token
        body = urllib.parse.urlencode({"client_id": self.cid, "client_secret": self.secret,
                                       "grant_type": "client_credentials"}).encode()
        req = urllib.request.Request(self.BASE + "/v1/oauth2/token", data=body,
                                     headers={"Content-Type": "application/x-www-form-urlencoded"})
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                d = json.load(r)
        except urllib.error.HTTPError as e:
            raise DigiKeyError(f"token request failed ({e.code}): {e.read()[:300]!r}\n"
                               "Check the client id/secret and that the app is a Production app.")
        self._token = d["access_token"]
        self._exp = time.time() + int(d.get("expires_in", 599))
        return self._token

    def _request(self, method, path, body=None, _retry=True):
        headers = {
            "Authorization": "Bearer " + self.token(),
            "X-DIGIKEY-Client-Id": self.cid,
            "X-DIGIKEY-Locale-Site": self.site,
            "X-DIGIKEY-Locale-Language": "en",
            "X-DIGIKEY-Locale-Currency": self.currency,
            "Accept": "application/json",
        }
        if self.account_id:
            headers["X-DIGIKEY-Account-Id"] = str(self.account_id)
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(self.BASE + path, data=data, headers=headers, method=method)
        self.calls += 1
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code == 401 and _retry:
                self._token = None
                return self._request(method, path, body, _retry=False)
            if e.code == 429 and _retry:
                wait = int(e.headers.get("Retry-After") or 10)
                if wait > 120:
                    raise DigiKeyError("DigiKey API daily limit reached; try again tomorrow.")
                time.sleep(wait)
                return self._request(method, path, body, _retry=False)
            if e.code in (401, 403):
                raise DigiKeyError(f"DigiKey API refused the request ({e.code}): "
                                   f"{e.read()[:300]!r}\nIs ProductInformation V4 enabled for the app?")
            return {"_error": e.code, "_body": e.read()[:500].decode("utf-8", "replace")}

    def _cached(self, key, fn):
        safe = re.sub(r"[^A-Za-z0-9._-]", "_", key)
        path = os.path.join(self.cache_dir, safe + ".json")
        if self.use_cache and os.path.exists(path) and time.time() - os.path.getmtime(path) < 12 * 3600:
            with open(path) as fh:
                return json.load(fh)
        val = fn()
        if not (isinstance(val, dict) and "_error" in val):
            os.makedirs(self.cache_dir, exist_ok=True)
            with open(path, "w") as fh:
                json.dump(val, fh)
        return val

    # -- endpoints
    def details(self, pn):
        q = urllib.parse.quote(pn, safe="")
        return self._cached("details_" + pn, lambda: self._request(
            "GET", f"/products/v4/search/{q}/productdetails"))

    def keyword(self, kw):
        return self._cached("kw_" + kw, lambda: self._request(
            "POST", "/products/v4/search/keyword",
            {"Keywords": kw, "Limit": 10, "Offset": 0}))

    def substitutes(self, pn):
        q = urllib.parse.quote(pn, safe="")
        return self._cached("subs_" + pn, lambda: self._request(
            "GET", f"/products/v4/search/{q}/substitutions"))

    def find_product(self, pn, mfr_hint=""):
        """Return (product dict, note) for a DigiKey PN or MPN, or (None, reason)."""
        d = self.details(pn)
        if isinstance(d, dict) and d.get("Product"):
            return d["Product"], ""
        # Ambiguous MPN (several manufacturers) or not found: try keyword search.
        k = self.keyword(pn)
        cands = []
        if isinstance(k, dict):
            cands = (k.get("ExactMatches") or []) + (k.get("Products") or [])
        norm = lambda s: re.sub(r"[^A-Z0-9]", "", (s or "").upper())
        exact = [p for p in cands if norm(p.get("ManufacturerProductNumber")) == norm(pn)
                 or any(norm(v.get("DigiKeyProductNumber")) == norm(pn)
                        for v in p.get("ProductVariations") or [])]
        if mfr_hint and len(exact) > 1:
            h = norm(mfr_hint)[:6]
            narrowed = [p for p in exact if h and h in norm((p.get("Manufacturer") or {}).get("Name"))]
            exact = narrowed or exact
        if exact:
            note = "" if len(exact) == 1 else f"{len(exact)} matches; picked {exact[0].get('Manufacturer', {}).get('Name', '?')}"
            return exact[0], note
        err = d.get("_body", "") if isinstance(d, dict) else ""
        return None, "not found at DigiKey" + (f" ({err[:80]})" if err and "not found" not in err.lower() else "")


def price_at(breaks, q):
    p = None
    for b in sorted(breaks, key=lambda b: b.get("BreakQuantity", 0)):
        if b.get("BreakQuantity", 0) <= q:
            p = b.get("UnitPrice")
    return p


def choose_variation(product, qty):
    """Pick the DigiKey listing (cut tape / bulk / tube / reel...) for qty units.
    Ranks: in stock, then not Marketplace, then lowest total cost, allowing a
    bump to a higher price break when that is cheaper overall."""
    best = None
    for v in product.get("ProductVariations") or []:
        breaks = v.get("StandardPricing") or []
        if not breaks:
            continue
        pkg = (v.get("PackageType") or {}).get("Name", "")
        moq = int(v.get("MinimumOrderQuantity") or breaks[0].get("BreakQuantity") or 1)
        if moq > max(2 * qty, qty + 25):      # e.g. full reels for a 10-piece need
            continue
        stock = v.get("QuantityAvailableforPackageType")
        market = bool(v.get("MarketPlace"))
        fee = float(v.get("DigiReelFee") or (7.0 if "digi-reel" in pkg.lower() else 0.0))
        base = max(qty, moq)
        options = {base} | {b["BreakQuantity"] for b in breaks
                            if b.get("BreakQuantity", 0) > base}
        for q in sorted(options):
            up = price_at(breaks, q)
            if up is None:
                continue
            total = up * q + fee
            in_stock = stock is None or stock >= q
            rank = (not in_stock, market, round(total, 4), q)
            if best is None or rank < best[0]:
                best = (rank, {
                    "dkpn": v.get("DigiKeyProductNumber"), "package": pkg,
                    "qty": q, "unit": up, "total": round(total, 2), "fee": fee,
                    "stock": stock, "marketplace": market,
                    "bumped_from": qty if q > qty else None,
                    "breaks": [{"q": b["BreakQuantity"], "p": b["UnitPrice"]} for b in breaks],
                })
    return best[1] if best else None


def resolve_lines(lines, args):
    dk = DigiKey.from_env(use_cache=not args.no_cache)
    print(f"\nResolving {len(lines)} lines with the DigiKey API...", file=sys.stderr)
    for l in lines:
        qty = order_qty(l, args.boards, args.spare_pct, args.min_passive)
        warn, problem = [], False
        try:
            product, note = dk.find_product(l["pn"], l.get("mfr", ""))
        except DigiKeyError as e:
            sys.exit(str(e))
        if note:
            warn.append(note)
        if not product:
            l["res"] = {"status": "Not found", "warnings": [note or "not found"], "problem": True}
            print(f"  {l['refs']:<16} {l['pn']:<24} NOT FOUND", file=sys.stderr)
            continue
        status = ((product.get("ProductStatus") or {}).get("Status") or "").strip() or "Unknown"
        if product.get("Discontinued"):
            warn.append("discontinued at DigiKey"); problem = True
        if product.get("EndOfLife"):
            warn.append("end of life (no longer manufactured)"); problem = True
        if status.lower() in ("obsolete", "discontinued at digi-key"):
            problem = True
        elif status.lower() not in ("active", "unknown"):
            warn.append(status)                      # NFND, last time buy, ...
        var = choose_variation(product, qty)
        if not var:
            warn.append("no listing sold in a quantity near %d" % qty); problem = True
        else:
            if var["stock"] is not None and var["stock"] < var["qty"]:
                warn.append(f"only {var['stock']} in stock"); problem = True
            if var["marketplace"]:
                warn.append("DigiKey Marketplace (third-party seller, ships separately)")
            if var["bumped_from"]:
                warn.append(f"qty {var['bumped_from']}→{var['qty']} is cheaper (price break)")
            if var["fee"]:
                warn.append(f"Digi-Reel fee ${var['fee']:.2f}")
        subs = []
        if problem:
            s = dk.substitutes(product.get("ManufacturerProductNumber") or l["pn"])
            for p in (s.get("ProductSubstitutes") or [])[:4] if isinstance(s, dict) else []:
                subs.append({
                    "mpn": p.get("ManufacturerProductNumber"),
                    "mfr": (p.get("Manufacturer") or {}).get("Name", ""),
                    "type": p.get("SubstituteType", ""),
                    "stock": p.get("QuantityAvailable"),
                    "dkpn": p.get("DigiKeyProductNumber", ""),
                })
        l["mpn"] = product.get("ManufacturerProductNumber") or l.get("mpn") or l["pn"]
        l["mfr"] = (product.get("Manufacturer") or {}).get("Name", l.get("mfr", ""))
        l["res"] = {"status": status, "warnings": warn, "problem": problem, "subs": subs,
                    "url": product.get("ProductUrl", "")}
        if var:
            l["res"].update(var)
            l["pn"], l["kind"] = var["dkpn"], "dk"
        flag = "PROBLEM" if problem else ("note" if warn else "ok")
        print(f"  {l['refs']:<16} {l['mpn']:<24} -> {(var or {}).get('dkpn') or '-':<22} "
              f"{(var or {}).get('package', ''):<16} {flag}", file=sys.stderr)
    print(f"({dk.calls} API calls; cached ones are free)", file=sys.stderr)


# ----------------------------------------------------------------- outputs

def write_csv(path, lines, args):
    with open(path, "w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(["Quantity", "Part Number", "Customer Reference"])
        for l in lines:
            w.writerow([final_qty(l, args), l["pn"], cref_for(l, args.cref_prefix)])


def write_urls(path, lines, args):
    dk = [l for l in lines if l["kind"] == "dk"]

    def build(chunk):
        q = []
        for i, l in enumerate(chunk, 1):
            q += [f"part{i}=" + urllib.parse.quote(l["pn"], safe=""),
                  f"qty{i}={final_qty(l, args)}",
                  f"cref{i}=" + urllib.parse.quote(cref_for(l, args.cref_prefix), safe="")]
        return FASTADD_URL + "?" + "&".join(q)

    urls, chunk = [], []
    for l in dk:
        if chunk and len(build(chunk + [l])) > GET_URL_LIMIT:
            urls.append(build(chunk))
            chunk = []
        chunk.append(l)
    if chunk:
        urls.append(build(chunk))
    with open(path, "w") as fh:
        fh.write("# Open these one at a time (same browser, wait for each to load).\n")
        fh.write("# They ADD to your current cart, so each link appends.\n\n")
        for u in urls:
            fh.write(u + "\n\n")
    return urls


HTML_TEMPLATE = """<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>DigiKey Cart Loader</title>
<style>
:root{--bg:#f7f7f5;--fg:#1d1d1b;--mut:#6b6b66;--line:#ddd9d2;--card:#fff;--acc:#cc0000;--warn:#a15c00;--bad:#b3261e;--ok:#2f7d32}
@media (prefers-color-scheme: dark){:root{--bg:#161615;--fg:#eceae6;--mut:#9a978f;--line:#33322f;--card:#1f1f1d;--acc:#ff4d4d;--warn:#e0a040;--bad:#ff6b5e;--ok:#6cc070}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.45 system-ui,-apple-system,"Segoe UI",sans-serif}
main{max-width:1240px;margin:0 auto;padding:24px 16px 64px}
h1{font-size:20px;margin:0 0 4px}.sub{color:var(--mut);margin:0 0 20px}
.bar{display:flex;flex-wrap:wrap;gap:16px;align-items:end;background:var(--card);border:1px solid var(--line);border-radius:10px;padding:14px 16px;margin-bottom:16px}
label{display:flex;flex-direction:column;font-size:12px;color:var(--mut);gap:4px}
input[type=number],input[type=text]{background:var(--bg);color:var(--fg);border:1px solid var(--line);border-radius:6px;padding:6px 8px;font:inherit;width:80px}
input.cref{width:100%;min-width:110px}
button{font:inherit;border:0;border-radius:8px;padding:9px 16px;cursor:pointer}
.primary{background:var(--acc);color:#fff;font-weight:600}.ghost{background:transparent;border:1px solid var(--line);color:var(--fg)}
.spacer{flex:1}
.total{font-size:13px;color:var(--mut)}.total b{color:var(--fg);font-size:16px}
.wrap{overflow-x:auto;background:var(--card);border:1px solid var(--line);border-radius:10px}
table{border-collapse:collapse;width:100%;min-width:980px}
th,td{padding:7px 10px;border-bottom:1px solid var(--line);text-align:left;vertical-align:top}
th{font-size:12px;color:var(--mut);font-weight:600;position:sticky;top:0;background:var(--card)}
td.num,th.num{text-align:right;font-variant-numeric:tabular-nums}
.pn{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:13px}
.pn a{color:inherit}
.small{font-size:12px;color:var(--mut)}
.tag{display:inline-block;font-size:11px;padding:0 6px;border-radius:4px;border:1px solid var(--warn);color:var(--warn);margin:2px 4px 0 0}
.tag.bad{border-color:var(--bad);color:var(--bad)}
.notes{font-size:12px;max-width:300px}.notes .w{color:var(--warn)}.notes .b{color:var(--bad);font-weight:600}
.subs{margin-top:4px;color:var(--mut)}
tr.off td{opacity:.4}tr.prob{box-shadow:inset 3px 0 var(--bad)}
.note{color:var(--mut);font-size:13px;margin-top:14px}
.banner{border:1px solid var(--line);border-radius:10px;padding:10px 14px;margin-bottom:16px;font-size:13px}
.missing{margin-top:20px;border:1px solid var(--warn);border-radius:10px;padding:12px 16px}
.missing h2{font-size:14px;margin:0 0 6px;color:var(--warn)}
#status{color:var(--ok);font-size:13px}
</style></head><body><main>
<h1>DigiKey Cart Loader</h1>
<p class="sub">__TITLE__ &middot; __NLINES__ line items</p>
__BANNER__
<div class="bar">
  <label>Boards<input type="number" id="boards" min="1" value="__BOARDS__"></label>
  <label>Spare %<input type="number" id="spare" min="0" value="__SPARE__"></label>
  <label>Min qty R/C/L<input type="number" id="minp" min="0" value="__MINP__"></label>
  <label><span><input type="checkbox" id="newcart"> Start a new cart</span></label>
  <div class="spacer"></div>
  <span class="total" id="total"></span>
  <span id="status"></span>
  <button class="ghost" id="copy">Copy as text</button>
  <button class="primary" id="send">Send to DigiKey cart</button>
</div>

<div class="wrap"><table>
<thead><tr><th></th><th>Part</th><th>Value</th><th class="num">Per board</th><th class="num">Order qty</th><th class="num">Unit</th><th class="num">Ext.</th><th>Notes</th><th>Customer ref</th></tr></thead>
<tbody id="rows"></tbody></table></div>

<p class="note">"Send" opens DigiKey in a new tab and POSTs every checked line to its FastAdd page. Lines tagged MPN weren't resolved to a DigiKey part number, so they're unchecked by default &mdash; DigiKey maps a bare MPN to its full-reel listing, which is what causes "quantity not available in tape and reel". Run the script with <code>--resolve</code> to fix that, or upload the companion CSV on the cart page. Prices are DigiKey list prices at the time the script ran.</p>
__MISSING__
</main>
<script>
const LINES = __DATA__;
const RESOLVED_BOARDS = __BOARDS__;
const FASTADD = "__FASTADD__";
const $ = id => document.getElementById(id);
const tbody = $("rows");
const esc = s => String(s ?? "").replace(/[&<>"]/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;"}[c]));
const money = v => v == null ? "" : "$" + (v < 1 ? v.toFixed(4).replace(/0{1,2}$/, "") : v.toFixed(2));
function baseQty(l){
  const b = +$("boards").value || 1, s = +$("spare").value || 0, m = +$("minp").value || 0;
  let q = Math.ceil(l.per_board * b * (1 + s/100));
  if (l.passive) q = Math.max(q, m);
  return Math.ceil(q / (l.pack || 1));
}
function qtyFor(l){
  const untouched = +$("boards").value === RESOLVED_BOARDS && +$("spare").value === __SPARE__ && +$("minp").value === __MINP__;
  if (untouched && l.res && l.res.qty) return l.res.qty;   // keep the resolver's price-break bump
  return baseQty(l);
}
function unitAt(l, q){
  if (!l.res || !l.res.breaks) return null;
  let p = null;
  for (const b of [...l.res.breaks].sort((a,b)=>a.q-b.q)) if (b.q <= q) p = b.p;
  return p;
}
function render(){
  tbody.innerHTML = "";
  LINES.forEach((l,i) => {
    const r = l.res || {};
    const tr = document.createElement("tr");
    if (r.problem) tr.classList.add("prob");
    const checked = l.kind === "dk" && !r.problem;
    const sub = [l.mpn && l.mpn !== l.pn ? esc(l.mpn) : "", esc(l.mfr), esc(r.package)].filter(Boolean).join(" · ");
    const pnHtml = r.url ? `<a href="${esc(r.url)}" target="_blank" rel="noopener">${esc(l.pn)}</a>` : esc(l.pn);
    let notes = "";
    if (r.status && r.status !== "Active") notes += `<span class="tag ${r.problem?'bad':''}">${esc(r.status)}</span>`;
    if (l.kind !== "dk") notes += `<span class="tag">MPN</span>`;
    if (l.pack > 1) notes += `<span class="tag">${l.pack}-pack</span>`;
    if (r.stock != null) notes += `<div class="small">${Number(r.stock).toLocaleString()} in stock</div>`;
    for (const w of (r.warnings||[])) notes += `<div class="${r.problem?'b':'w'}">${esc(w)}</div>`;
    if ((r.subs||[]).length) notes += `<div class="subs">Substitutes: ` + r.subs.map(s => `${esc(s.mpn)} <span class="small">(${esc(s.mfr)}${s.stock!=null?", "+Number(s.stock).toLocaleString()+" stk":""})</span>`).join("; ") + `</div>`;
    tr.innerHTML = `<td><input type="checkbox" data-i="${i}" class="chk" ${checked?"checked":""}></td>
      <td><div class="pn">${pnHtml}</div><div class="small">${sub}</div></td>
      <td>${esc(l.value)}<div class="small">${esc(l.footprint)}</div></td>
      <td class="num">${l.per_board}</td>
      <td class="num"><input type="number" min="0" class="qty" data-i="${i}"></td>
      <td class="num unit"></td><td class="num ext"></td>
      <td class="notes">${notes}</td>
      <td><input type="text" class="cref" data-i="${i}"></td>`;
    tr.querySelector(".qty").value = l.manual ?? qtyFor(l);
    tr.querySelector(".cref").value = l.cref;
    if (!checked) tr.classList.add("off");
    tbody.appendChild(tr);
  });
  updatePrices();
}
function updatePrices(){
  let total = 0, priced = 0, n = 0;
  document.querySelectorAll("#rows tr").forEach(tr => {
    const i = +tr.querySelector(".chk").dataset.i, l = LINES[i];
    const q = +tr.querySelector(".qty").value || 0, u = unitAt(l, q);
    tr.querySelector(".unit").textContent = money(u);
    const ext = u != null ? u*q + ((l.res||{}).fee||0) : null;
    tr.querySelector(".ext").textContent = money(ext);
    if (tr.querySelector(".chk").checked) { n++; if (ext != null) { total += ext; priced++; } }
  });
  $("total").innerHTML = priced ? `Est. <b>${money(total)}</b>${priced<n?` (+${n-priced} unpriced)`:""}` : "";
}
tbody.addEventListener("input", e => {
  const i = e.target.dataset.i; if (i===undefined) return;
  if (e.target.classList.contains("qty")) LINES[i].manual = +e.target.value;
  if (e.target.classList.contains("cref")) LINES[i].cref = e.target.value;
  if (e.target.classList.contains("chk")) e.target.closest("tr").classList.toggle("off", !e.target.checked);
  updatePrices();
});
["boards","spare","minp"].forEach(id => $(id).addEventListener("input", () => {
  LINES.forEach(l => delete l.manual); const keep=[...document.querySelectorAll(".chk")].map(c=>c.checked);
  render(); document.querySelectorAll(".chk").forEach((c,i)=>{c.checked=keep[i]; c.closest("tr").classList.toggle("off",!keep[i]);});
  updatePrices();
}));
function selected(){
  return [...document.querySelectorAll(".chk")].filter(c=>c.checked).map(c=>{
    const i=+c.dataset.i, tr=c.closest("tr");
    return {pn:LINES[i].pn, qty:+tr.querySelector(".qty").value, cref:tr.querySelector(".cref").value};
  }).filter(x=>x.qty>0);
}
$("send").onclick = () => {
  const sel = selected();
  if (!sel.length) { $("status").textContent = "Nothing selected."; return; }
  const f = document.createElement("form");
  f.method = "post"; f.target = "_blank";
  f.action = FASTADD + ($("newcart").checked ? "?newcart=true" : "");
  sel.forEach((p,k) => {
    for (const [n,v] of [["part",p.pn],["qty",p.qty],["cref",p.cref]]) {
      const inp = document.createElement("input"); inp.type="hidden"; inp.name=n+(k+1); inp.value=v; f.appendChild(inp);
    }
  });
  document.body.appendChild(f); f.submit(); f.remove();
  $("status").textContent = `Sent ${sel.length} lines.`;
};
$("copy").onclick = async () => {
  const txt = selected().map(p => `${p.qty},${p.pn},${p.cref}`).join("\\n");
  try { await navigator.clipboard.writeText(txt); $("status").textContent = "Copied (qty,part,ref)."; }
  catch { prompt("Copy this:", txt); }
};
render();
</script></body></html>
"""


def write_html(path, lines, missing, args, title, resolved):
    data = []
    for l in lines:
        d = dict(l)
        d["cref"] = cref_for(l, args.cref_prefix)
        data.append(d)
    if missing:
        items = "".join(
            f"<li><b>{html.escape(r)}</b> &mdash; {html.escape(v)} "
            f"<span style='color:var(--mut)'>{html.escape(fp.split(':')[-1])}</span></li>"
            for r, v, fp in missing)
        miss = (f"<div class='missing'><h2>{len(missing)} parts have no DigiKey or MPN field</h2>"
                f"<ul style='margin:0;padding-left:18px'>{items}</ul></div>")
    else:
        miss = ""
    if resolved:
        probs = sum(1 for l in lines if (l.get("res") or {}).get("problem"))
        banner = (f"<div class='banner'>Packaging, stock and prices resolved for <b>{args.boards} boards</b> "
                  f"with the DigiKey API. " +
                  (f"<b style='color:var(--bad)'>{probs} line(s) need attention</b> (red edge) &mdash; "
                   "obsolete, out of stock or not found; substitutes are listed where DigiKey has them. "
                   if probs else "No problems found. ") +
                  "If you change the board count a lot, re-run with <code>--resolve</code> so packaging is re-chosen.</div>")
    else:
        banner = ""
    page = (HTML_TEMPLATE
            .replace("__TITLE__", html.escape(title))
            .replace("__NLINES__", str(len(lines)))
            .replace("__BANNER__", banner)
            .replace("__BOARDS__", str(args.boards))
            .replace("__SPARE__", str(args.spare_pct))
            .replace("__MINP__", str(args.min_passive))
            .replace("__FASTADD__", FASTADD_URL)
            .replace("__MISSING__", miss)
            .replace("__DATA__", json.dumps(data).replace("</", "<\\/")))
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(page)


# ----------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("input", help=".kicad_sch / .kicad_pro, or a BOM .csv")
    ap.add_argument("--boards", type=int, default=1, help="number of boards (default 1)")
    ap.add_argument("--spare-pct", type=float, default=0, help="extra %% on every line (default 0)")
    ap.add_argument("--min-passive", type=int, default=10,
                    help="minimum qty for lines that are only R/C/L/FB refs (default 10)")
    ap.add_argument("--resolve", action="store_true",
                    help="look up the right DigiKey PN, stock, price and status via the DigiKey API")
    ap.add_argument("--no-cache", action="store_true", help="ignore cached DigiKey API responses")
    ap.add_argument("--dk-field", help="schematic field holding the DigiKey PN (auto-detected)")
    ap.add_argument("--mpn-field", help="schematic field holding the MPN (auto-detected)")
    ap.add_argument("--cref-prefix", default="", help="text prepended to customer reference, e.g. project name")
    ap.add_argument("--skip-prefix", nargs="*", default=["TP", "H", "MH", "FID", "LOGO", "JP"],
                    help="ref prefixes to ignore (default: TP H MH FID LOGO JP)")
    ap.add_argument("--kicad-cli", help="kicad-cli command (default: $KICAD_CLI or kicad-cli on PATH)")
    ap.add_argument("--out-dir", help="where to write outputs (default: next to input)")
    ap.add_argument("--open", action="store_true", help="open the HTML page when done")
    args = ap.parse_args()

    src = os.path.abspath(args.input)
    if not os.path.exists(src):
        sys.exit(f"Not found: {src}")
    ext = os.path.splitext(src)[1].lower()
    if ext == ".kicad_pro":
        src = os.path.splitext(src)[0] + ".kicad_sch"
        ext = ".kicad_sch"
    extra = [f for f in (args.dk_field, args.mpn_field) if f]
    if ext == ".kicad_sch":
        csv_path = export_bom_with_cli(src, find_kicad_cli(args.kicad_cli), extra)
        rows = read_csv(csv_path)
        os.unlink(csv_path)
    else:
        rows = read_csv(src)

    lines, missing = build_lines(rows, args)
    if not lines and not missing:
        sys.exit("BOM came back empty.")
    if args.resolve:
        resolve_lines(lines, args)

    base = os.path.splitext(os.path.basename(src))[0]
    out_dir = args.out_dir or os.path.dirname(src)
    os.makedirs(out_dir, exist_ok=True)
    html_p = os.path.join(out_dir, base + "_digikey.html")
    csv_p = os.path.join(out_dir, base + "_digikey.csv")
    url_p = os.path.join(out_dir, base + "_digikey_urls.txt")

    write_html(html_p, lines, missing, args, f"{base} x{args.boards}", args.resolve)
    write_csv(csv_p, lines, args)
    urls = write_urls(url_p, lines, args)

    n_dk = sum(1 for l in lines if l["kind"] == "dk")
    n_mpn = len(lines) - n_dk
    print(f"\n{len(lines)} line items: {n_dk} with DigiKey PN, {n_mpn} MPN-only, "
          f"{len(missing)} parts with no PN.")
    if args.resolve:
        total = sum((l.get("res") or {}).get("total") or 0 for l in lines)
        print(f"Estimated total for resolved lines: ${total:,.2f}")
    print(f"  {html_p}\n  {csv_p}\n  {url_p}  ({len(urls)} FastAdd link(s))")
    if args.resolve:
        probs = [l for l in lines if (l.get("res") or {}).get("problem")]
        if probs:
            print(f"\n{len(probs)} line(s) need attention:")
            for l in probs:
                r = l["res"]
                print(f"  {l['refs']:<16} {l.get('mpn') or l['pn']:<24} {r.get('status', '')}: "
                      + "; ".join(r.get("warnings") or []))
                for s in r.get("subs") or []:
                    print(f"      substitute: {s['mpn']} ({s['mfr']}, {s['type']}, stock {s['stock']})")
    elif n_mpn:
        print("\nMPN-only lines. FastAdd maps a bare MPN to the full-reel listing, so run with\n"
              "--resolve to get the cut-tape DigiKey PNs (or upload the CSV on the cart page):")
        for l in lines:
            if l["kind"] == "mpn":
                print(f"  {l['refs']:<20} {l['pn']}")
    if missing:
        print("\nNo DigiKey PN or MPN:")
        for r, v, fp in missing:
            print(f"  {r:<20} {v:<16} {fp.split(':')[-1]}")
    if args.open:
        webbrowser.open("file://" + html_p)


if __name__ == "__main__":
    main()
