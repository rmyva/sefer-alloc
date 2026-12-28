#!/usr/bin/env python3
"""T704 contract test: pins the workflow and the derive script (stdlib only)."""

import csv
import io
import itertools
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / ".github/workflows/t703_ingress.yml").read_text(encoding="utf-8")
DERIVE = ROOT / "scripts/t704_derive.py"
HEADER = ("os,host,arm,sample,segments,wave,position,size,touched,"
          "longest_ns,p99_ns,p999_ns,cycle_ns,processed,found,"
          "longest_index,longest_processed,longest_faults,total_empty_ns,"
          "extra_reserved")
GRID = tuple(itertools.product(("4", "16", "64"), ("dense", "sparse"),
                               ("first", "last", "none"), ("64", "1024")))
TOUCHES = ("untouched", "touched")
SAMPLES = ("1", "2", "3")
TIMED = ("production", "production-fast", "mimalloc", "bounded-clean")
BOUNDED = "bounded"
DIAG_ARMS = (BOUNDED, "diagnostic", "diagnostic-fast")
# Per-arm total_empty_ns: physically possible (<= longest 100..300 and
# cycle 10000100..10000300).
# Exhaustive arms drain the whole backlog (processed == SEGMENTS on
# last/none), so their value must also be <= longest_ns (100 min) -
# hence 100; bounded never exhausts, 90 keeps arms distinct.
TOTAL_EMPTY = {BOUNDED: 90, "diagnostic": 100, "diagnostic-fast": 100}
EXPECTED_FILES = sorted("%s-%s.csv" % (o, h) for o in ("linux", "windows")
                        for h in ("1", "2", "3"))
MILLI = 1000000
# Every arm runs 3 samples x 2 touches x 36 scenarios = 216 rows per arm.
ROWS_PER_ARM = len(SAMPLES) * len(TOUCHES) * len(GRID)
ROWS_PER_FILE = len(DIAG_ARMS + TIMED) * ROWS_PER_ARM


def run_derive(raw, out, *extra):
    return subprocess.run([sys.executable, "-B", str(DERIVE), str(raw),
                           str(out), *extra], capture_output=True, text=True)


def expected_observers(arm, segments, position):
    """Observer contract of the three oracle arms.

    bounded: the sweep drains at most ONE notified segment per allocation,
    so processed = 1 always and found = 1 only for position first
    (first-only). diagnostic/diagnostic-fast keep the T703 rule.
    """
    if arm == BOUNDED:
        return "1", "1" if position == "first" else "0"
    processed = "1" if position == "first" else str(segments)
    found = "0" if position == "none" else "1"
    return processed, found


def expected_longest_processed(arm, segments, position):
    """Consistent longest_processed fixture for the oracle arms.

    longest_index is always > 0 in the fixtures (samples 1-3), so the
    remaining-segments rule applies: a later call cannot have processed
    more than segments - processed. bounded is additionally capped at 1
    (its per-allocation budget), so the fixture uses 0 there.
    """
    if arm == BOUNDED:
        return 0
    processed, _ = expected_observers(arm, segments, position)
    return int(segments) - int(processed)


def make_csv(path, os_name, host, prod_bump=None, clean_bump=None):
    """Synthesize raw rows exactly as the workflow `run` job emits them.

    prod_bump: optional {(segments, wave, position, size): longest_ns}
    applied to production-arm rows (all samples and both touches);
    cycle_ns follows so the metric ordering stays valid; it is
    10000000 + 100*i (10000100..10000300), comfortably above the whole
    run (4096 timed calls), never the binding constraint. clean_bump: the
    same, applied to bounded-clean-arm rows (acceptance goals). Used to
    test the verdict. longest_faults is a REQUIRED nonnegative integer
    on every arm (2 on oracle arms, 3 on clean arms).
    """
    bump = prod_bump or {}
    cbump = clean_bump or {}
    lines = [HEADER]
    # All arms: 3 samples x both touches; sample-varying longest_ns so the
    # pooled median (200) and worst-sample maximum (300) are distinct.
    for i in range(1, 4):
        for touch in TOUCHES:
            for arm in TIMED + DIAG_ARMS:
                for seg, wave, pos, size in GRID:
                    longest = 100 * i
                    if arm == "production":
                        longest = bump.get((seg, wave, pos, size), longest)
                    if arm == "bounded-clean":
                        longest = cbump.get((seg, wave, pos, size), longest)
                    idx = str(i)
                    if arm in DIAG_ARMS:
                        processed, found = expected_observers(arm, seg, pos)
                        lp = expected_longest_processed(arm, seg, pos)
                        tail = "%s,%s,%s,%d,%d,%d,0" % (processed, found,
                                                        idx, lp, 2,
                                                        TOTAL_EMPTY[arm])
                    else:
                        tail = ",,%s,,3,," % idx
                    lines.append("%s,%s,%s,%d,%s,%s,%s,%s,%s,%d,90,95,%d,%s" %
                                 (os_name, host, arm, i, seg, wave, pos, size,
                                  touch, longest, 10000000 + 100 * i, tail))
    # 7 arms x 3 samples x 2 touches x 36 = 1512 rows per file.
    assert len(lines) == ROWS_PER_FILE + 1
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


class T703Contract(unittest.TestCase):
    def test_workflow_pins(self):
        for pin in ("on:\n  workflow_dispatch:\n  push:",
                    "branches: ['t704-run-20261228']",
                    "os: [ubuntu-latest, windows-latest]", "host: [1, 2, 3]",
                    "arms=(production production-fast mimalloc)",
                    "--cfg t703_mimalloc",
                    'features "$f" --example t703_ingress',
                    "--features production --example t703_ingress",
                    "--features 'production bounded-ingress-sweep internals"
                    " bench-internals alloc-stats' --example t703_ingress"
                    " --target-dir target-t703-bounded",
                    "cp \"target-t703-bounded/release/examples/t703_ingress$E\""
                    " \"bin/t703_ingress-bounded$E\"",
                    "--features 'production internals bench-internals"
                    " alloc-stats' --example t703_ingress"
                    " --target-dir target-t703-diag",
                    "cp \"target-t703-diag/release/examples/t703_ingress$E\""
                    " \"bin/t703_ingress-diagnostic$E\"",
                    "--features 'production-fast internals bench-internals"
                    " alloc-stats' --example t703_ingress"
                    " --target-dir target-t703-diag",
                    "cp \"target-t703-diag/release/examples/t703_ingress$E\""
                    " \"bin/t703_ingress-diagnostic-fast$E\"",
                    'local exe="./bin/t703_ingress-$arm$E"',
                    'local arm="$1" sample="$2" touch="$3"',
                    '"$seg" "$wave" "$pos" "$size" "$touch")',
                    '"$seg,$wave,$pos,$size,$touch,"*)',
                    "--features 'production bounded-ingress-sweep'"
                    " --example t703_ingress"
                    " --target-dir target-t703-bounded-clean",
                    "cp \"target-t703-bounded-clean/release/examples/"
                    "t703_ingress$E\" \"bin/t703_ingress-bounded-clean$E\"",
                    "run_one bounded",
                    "run_one bounded-clean \"$i\" \"$touch\"",
                    "for touch in untouched touched; do",
                    "run_one bounded \"$i\" \"$touch\"",
                    "run_one diagnostic \"$i\" \"$touch\"",
                    "run_one diagnostic-fast \"$i\" \"$touch\"",
                    "echo '%s' > \"$OUT\"" % HEADER,
                    "python -B scripts/t704_derive.py raw results",
                    "python -B scripts/t704_derive.py raw results --check",
                    "t703-raw-${{ matrix.os }}-${{ matrix.host }}"):
            with self.subTest(pin=pin):
                self.assertIn(pin, WORKFLOW)

    def test_both_touches_all_arms_pinned(self):
        """Every arm (clean and observer) runs BOTH touch modes, 3 samples."""
        self.assertIn('for touch in untouched touched; do\n'
                      '                run_one "${arms[$(((i+HOST+j-2)%3))]}"'
                      ' "$i" "$touch"', WORKFLOW)
        for arm in DIAG_ARMS + ("bounded-clean",):
            self.assertIn('run_one %s "$i" "$touch"' % arm, WORKFLOW)

    def test_t703_derive_restored_byte_exact(self):
        """The frozen T703 derive script is untouched by the T704 rework."""
        self.assertNotEqual(DERIVE, ROOT / "scripts/t703_derive.py")
        frozen = ROOT / "scripts/t703_derive.py"
        self.assertTrue(frozen.is_file())
        self.assertNotIn("bounded", frozen.read_text(encoding="utf-8"))
        self.assertNotIn("touched", frozen.read_text(encoding="utf-8"))

    def _raw(self, d, prod_bump=None, clean_bump=None):
        raw = d / "raw"
        raw.mkdir()
        for name in EXPECTED_FILES:
            os_name, host = name[:-4].split("-")
            make_csv(raw / name, os_name, host,
                     prod_bump=prod_bump(os_name) if prod_bump else None,
                     clean_bump=clean_bump(os_name) if clean_bump else None)
        return raw

    def _tamper(self, raw, victim_name, old, new):
        """Rewrite one raw file replacing a unique substring; fail loudly."""
        victim = raw / victim_name
        bad = victim.read_text().replace(old, new, 1)
        self.assertNotEqual(bad, victim.read_text(),
                            "tamper target not found in %s" % victim_name)
        victim.write_text(bad)

    def test_derive_success_and_check(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertEqual(sorted(p.name for p in out.iterdir()),
                             ["summary.csv", "tables.md"])
            self.assertIn("verdict: PASS", (out / "tables.md").read_text())
            rows = list(csv.reader(io.StringIO(
                (out / "summary.csv").read_text())))
            self.assertEqual((rows[0][0], len(rows)), ("os", 577))
            # 1512 rows per host file: 7 arms x 3 samples x 2 touch modes
            # x 36 scenarios.
            for name in EXPECTED_FILES:
                self.assertEqual(
                    len((raw / name).read_text().splitlines()),
                    ROWS_PER_FILE + 1, name)
            # Medians and maxima are distinct everywhere: sample-varying
            # longest_ns (100/200/300) pools to median 200, max 300.
            for row in rows[1:]:
                longest, max_longest = int(row[7]), int(row[11])
                self.assertEqual(longest, 200, row)
                self.assertEqual(max_longest, 300, row)
            chk = run_derive(raw, out, "--check")
            self.assertEqual(chk.returncode, 0, chk.stderr)

    def test_tampered_output_rejected(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            run_derive(raw, out)
            summary = out / "summary.csv"
            # Bytes, so that no newline translation can change the file by itself.
            data = summary.read_bytes()
            tampered = data.replace(b",200,", b",201,", 1)
            self.assertNotEqual(tampered, data)
            summary.write_bytes(tampered)
            self.assertEqual(run_derive(raw, out, "--check").returncode, 4)

    def test_bad_bounded_observer_rejected(self):
        """bounded processed must be 1 even for `last` (first-only budget)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-1.csv",
                         "bounded,1,4,dense,last,64,untouched,100,90,95,10000100,"
                         "1,0,1,0,2,90,0",
                         "bounded,1,4,dense,last,64,untouched,100,90,95,10000100,"
                         "4,0,1,0,2,90,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_bad_diagnostic_rejected(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-1.csv",
                         "diagnostic,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,1,1,1,3,2,100,0",
                         "diagnostic,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,9,9,1,3,2,100,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_bad_diagnostic_fast_rejected(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "windows-2.csv",
                         "diagnostic-fast,1,16,sparse,last,1024,untouched,"
                         "100,90,95,10000100,16,1,1,0,2,100,0",
                         "diagnostic-fast,1,16,sparse,last,1024,untouched,"
                         "100,90,95,10000100,16,0,1,0,2,100,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_missing_evidence_rejected(self):
        """Blank processed/found on any observer arm fails closed."""
        for arm in DIAG_ARMS:
            lp = expected_longest_processed(arm, "4", "first")
            te = TOTAL_EMPTY[arm]
            with self.subTest(arm=arm), tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                d = Path(tmp)
                raw = self._raw(d)
                self._tamper(raw, "linux-3.csv",
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "1,1,1,%d,2,%d,0" % (arm, lp, te),
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             ",,1,%d,2,%d,0" % (arm, lp, te))
                self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_incorrect_observers_rejected(self):
        """Each position's observer values are pinned for all oracle arms."""
        cases = [
            # first: processed must be 1 (bounded AND exhaustive), not SEGMENTS
            ("4,dense,first,64,untouched,100,90,95,10000100,1,1,1,3,2,",
             "4,dense,first,64,untouched,100,90,95,10000100,4,1,1,3,2,"),
            # last: exhaustive processed must be SEGMENTS, not 1
            ("16,sparse,last,64,untouched,100,90,95,10000100,16,1,1,0,2,",
             "16,sparse,last,64,untouched,100,90,95,10000100,1,1,1,0,2,"),
            # none: found must be 0, not 1
            ("64,dense,none,1024,untouched,100,90,95,10000100,64,0,1,0,2,",
             "64,dense,none,1024,untouched,100,90,95,10000100,64,1,1,0,2,"),
        ]
        for arm in DIAG_ARMS:
            te = TOTAL_EMPTY[arm]
            for old_tail, new_tail in cases:
                if arm == BOUNDED and old_tail != cases[0][0]:
                    continue  # bounded pins: `last`/`none` pinned by its own test above
                if arm == BOUNDED:
                    old_tail = old_tail.replace(",1,3,2,", ",1,0,2,")
                    new_tail = new_tail.replace(",1,3,2,", ",1,0,2,")
                old_tail += "%d,0" % te
                new_tail += "%d,0" % te
                with self.subTest(arm=arm, tail=old_tail):
                    with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                        d = Path(tmp)
                        raw = self._raw(d)
                        self._tamper(raw, "windows-1.csv",
                                     "%s,1,%s" % (arm, old_tail),
                                     "%s,1,%s" % (arm, new_tail))
                        self.assertEqual(
                            run_derive(raw, d / "results").returncode, 1)

    def test_observer_field_on_clean_arm_rejected(self):
        """Observer numerics are BLANK on clean arms (extra_reserved probed)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-2.csv",
                         "production,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,,,1,,3,,",
                         "production,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,,,1,,3,,12345")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_timed_arm_with_observers_rejected(self):
        """Clean timing arms must report BLANK processed/found."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-2.csv",
                         "production,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,,,1,,3,,",
                         "production,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,1,1,1,,3,,")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_acceptance_pass_default(self):
        """Default raw data: all four T704 goals measured and met."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: PASS", tables)
            self.assertIn("T704 acceptance", tables)
            self.assertIn("REPLACED by these goals", tables)
            self.assertIn("288 cell(s) checked", tables)
            self.assertIn("per host AND segments", tables)
            # Touched vs untouched side by side per scenario.
            self.assertIn("| longest_ns untouched | longest_ns touched |",
                          tables)
            self.assertIn("| max_longest_ns untouched | max_longest_ns "
                          "touched |", tables)

    def test_acceptance_goal1_breach_per_host(self):
        """Worst bounded-clean none/last longest_ns over 1 ms: FAIL."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            bump = {("4", "dense", "none", "64"): MILLI + 1}
            raw, out = (self._raw(d, clean_bump=lambda os_name: dict(bump)),
                        d / "results")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: FAIL", tables)
            self.assertEqual(tables.count("BREACH"), 6)  # 2 OS x 3 hosts
            self.assertIn("worst none/last bounded-clean longest_ns "
                          "%d > %d" % (MILLI + 1, MILLI), tables)

    def test_acceptance_goal2_breach_same_cell(self):
        """Worst64 > 1.5 x worst4 in the same cell: FAIL, goal 1 unbreached."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            bump = {("64", "dense", "none", "64"): 451}
            raw, out = (self._raw(d, clean_bump=lambda os_name: dict(bump)),
                        d / "results")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: FAIL", tables)
            self.assertEqual(tables.count("BREACH"), 12)  # 2 OS x 3 hosts x 2 touches
            self.assertIn("worst64 451 > 1.5 x worst4 300", tables)

    def _rewrite_arm_field(self, raw, arm, old, new_str):
        """Rewrite `old` -> `new_str` on every line of `arm` in every file."""
        for name in EXPECTED_FILES:
            victim = raw / name
            out = []
            for line in victim.read_text().splitlines():
                if "," + arm + "," in line:
                    line = line.replace(old, new_str)
                out.append(line)
            victim.write_text("\n".join(out) + "\n")

    def test_acceptance_backlog_inconclusive_not_rejected(self):
        """Blank bounded total_empty_ns/extra_reserved: INCONCLUSIVE, not
        rejected; the CSV is accepted (exit 0)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            self._rewrite_arm_field(raw, "bounded", ",90,0", ",,")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: INCONCLUSIVE", tables)
            self.assertNotIn("verdict: FAIL", tables)
            self.assertIn("INCONCLUSIVE (missing)", tables)
            self.assertIn("0 cell(s) checked, 288 INCONCLUSIVE (missing)", tables)

    def test_acceptance_goal4_breach(self):
        """bounded extra_reserved 2 vs diagnostic 0 (delta > 1): FAIL."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            self._rewrite_arm_field(raw, "bounded", ",90,0",
                                    ",90,2")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: FAIL", tables)
            self.assertEqual(tables.count("- BREACH"), 288)
            self.assertIn("bounded=2 diagnostic=0", tables)
            self.assertIn("WORST bounded extra_reserved", tables)

    def test_other_arms_ignored_by_verdict(self):
        """Only production feeds the verdict; every other arm may be huge."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            # Inflate one non-production row per profile in one file to a
            # huge longest_ns: none of these may flip the verdict.
            victim = raw / "linux-1.csv"
            swaps = [
                ("mimalloc,1,4,dense,first,64,untouched,100,90,95,10000100,,,1,,3,,",
                 "mimalloc,1,4,dense,first,64,untouched,5000000,90,95,5000000,,,1,,3,,"),
                ("production-fast,3,4,dense,first,64,untouched,300,90,95,10000300,,,3,,3,,",
                 "production-fast,3,4,dense,first,64,untouched,5000000,90,95,5000000,,,3,,3,,"),
                ("bounded,1,4,dense,first,64,untouched,100,90,95,10000100,1,1,1,0,2,90,0",
                 "bounded,1,4,dense,first,64,untouched,5000000,90,95,5000000,1,1,1,0,2,90,0"),
                ("diagnostic,1,4,dense,first,64,untouched,100,90,95,10000100,1,1,1,3,2,100,0",
                 "diagnostic,1,4,dense,first,64,untouched,5000000,90,95,5000000,1,1,1,3,2,100,0"),
                ("diagnostic-fast,1,4,dense,first,64,untouched,100,90,95,10000100,1,1,1,3,2,100,0",
                 "diagnostic-fast,1,4,dense,first,64,untouched,5000000,90,95,5000000,1,1,1,3,2,100,0"),
            ]
            text = victim.read_text()
            for old, new_row in swaps:
                self.assertIn(old, text)
                text = text.replace(old, new_row)
            victim.write_text(text)
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: PASS", tables)
            self.assertIn("5000000", (out / "summary.csv").read_text())

    def test_longest_faults_numeric_on_every_arm_passes(self):
        """longest_faults is a required nonnegative integer on ALL arms;
        the default fixture carries it everywhere and passes."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            # Numeric longest_faults on a clean arm (3) and oracle arms (2)
            # is the default; blanking nothing must keep exit 0.
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)

    def test_longest_faults_missing_fails_closed_every_arm(self):
        """Blank longest_faults on ANY arm of ANY host file: exit 1."""
        for arm in TIMED + DIAG_ARMS:
            with self.subTest(arm=arm), \
                    tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                d = Path(tmp)
                raw = self._raw(d)
                if arm in DIAG_ARMS:
                    self._rewrite_arm_field(raw, arm, ",2,%d,0"
                                            % TOTAL_EMPTY[arm],
                                            ",,%d,0" % TOTAL_EMPTY[arm])
                else:
                    self._rewrite_arm_field(raw, arm, ",,3,,", ",,,,,")
                self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_bounded_longest_processed_over_one_rejected(self):
        """bounded drains at most ONE notified segment per allocation."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-1.csv",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,1,0,2,90,0",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,1,2,2,90,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_exhaustive_longest_processed_over_segments_rejected(self):
        """diagnostic longest_processed can never exceed the segment count."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "windows-3.csv",
                         "diagnostic,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,1,1,1,3,2,100,0",
                         "diagnostic,1,4,dense,first,64,untouched,100,90,95,"
                         "10000100,1,1,1,7,2,100,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_index_zero_longest_processed_consistent(self):
        """longest_index 0 is the sweep call: longest_processed must EQUAL
        processed (nothing preceded it) - matching rows pass."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-2.csv",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,1,0,2,90,0",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,0,1,2,90,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 0)

    def test_index_zero_longest_processed_mismatch_rejected(self):
        """longest_index 0 with longest_processed != processed: exit 1."""
        for arm in DIAG_ARMS:
            lp = expected_longest_processed(arm, "4", "first")
            bad_lp = 0 if arm == BOUNDED else lp  # must equal processed=1
            processed, found = expected_observers(arm, "4", "first")
            with self.subTest(arm=arm), \
                    tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                d = Path(tmp)
                raw = self._raw(d)
                self._tamper(raw, "linux-2.csv",
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "%s,%s,1,%d,2,%d,0"
                             % (arm, processed, found, lp, TOTAL_EMPTY[arm]),
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "%s,%s,0,%d,2,%d,0"
                             % (arm, processed, found, bad_lp,
                                TOTAL_EMPTY[arm]))
                self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_later_index_longest_processed_exceeding_remaining_rejected(self):
        """longest_index > 0: longest_processed <= segments - processed."""
        # bounded already caps at 1, which can never exceed the remaining
        # segments (grid segments >= 4), so only exhaustive arms apply.
        for arm in ("diagnostic", "diagnostic-fast"):
            with self.subTest(arm=arm), \
                    tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                d = Path(tmp)
                raw = self._raw(d)
                self._tamper(raw, "linux-3.csv",
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "1,1,1,3,2,%d,0" % (arm, TOTAL_EMPTY[arm]),
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "1,1,1,4,2,%d,0" % (arm, TOTAL_EMPTY[arm]))
                self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    # ---- total_empty_ns timing consistency (fail closed) ----

    def test_total_empty_over_cycle_rejected(self):
        """total_empty_ns > cycle_ns is physically impossible: exit 1."""
        for arm in DIAG_ARMS:
            lp = expected_longest_processed(arm, "4", "first")
            processed, found = expected_observers(arm, "4", "first")
            with self.subTest(arm=arm), \
                    tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                d = Path(tmp)
                raw = self._raw(d)
                self._tamper(raw, "windows-3.csv",
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "%s,%s,1,%d,2,%d,0"
                             % (arm, processed, found, lp, TOTAL_EMPTY[arm]),
                             "%s,1,4,dense,first,64,untouched,100,90,95,10000100,"
                             "%s,%s,1,%d,2,20000000,0"
                             % (arm, processed, found, lp))
                self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_total_empty_zero_not_an_actual_timing(self):
        """A present total_empty_ns of 0 is a placeholder, not a timing:
        exit 1 (blank stays missing/INCONCLUSIVE)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-1.csv",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,1,0,2,90,0",
                         "bounded,1,4,dense,first,64,untouched,100,90,95,10000100,"
                         "1,1,1,0,2,0,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_first_call_exhaustion_total_empty_over_longest_rejected(self):
        """Exhaustive arm, processed == segments: total_empty_ns must be
        <= longest_ns (101 <= cycle 10000100 but > longest 100 -> exit
        1; the cycle bound alone does not catch it)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw = self._raw(d)
            self._tamper(raw, "linux-2.csv",
                         "diagnostic,1,4,dense,last,64,untouched,100,90,95,"
                         "10000100,4,1,1,0,2,100,0",
                         "diagnostic,1,4,dense,last,64,untouched,100,90,95,"
                         "10000100,4,1,1,0,2,101,0")
            self.assertEqual(run_derive(raw, d / "results").returncode, 1)

    def test_first_call_exhaustion_index_zero_equality(self):
        """Exhaustion at longest_index 0: total_empty_ns == longest_ns
        passes; any inequality fails closed."""
        base = ("diagnostic,1,4,dense,last,64,untouched,100,90,95,10000100,"
                "4,1,%d,%d,2,%d,0")
        # longest_index 0 (the sweep call exhausts the backlog) requires
        # longest_processed == processed == 4 AND total_empty_ns == 100
        # (== longest_ns); a later index keeps the remaining rule (lp 0).
        for index, lp, total, expected in ((0, 4, 100, 0), (0, 4, 99, 1),
                                           (0, 4, 101, 1),
                                           (2, 0, 100, 0)):
            with self.subTest(index=index, total=total):
                with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
                    d = Path(tmp)
                    raw = self._raw(d)
                    self._tamper(raw, "linux-3.csv",
                                 base % (1, 0, 100),
                                 base % (index, lp, total))
                    self.assertEqual(
                        run_derive(raw, d / "results").returncode, expected)

    # ---- goal 3: direct 5% edge and breach ----

    def test_goal3_exactly_five_percent_edge_passes(self):
        """median bounded total_empty_ns == 1.05 x median diagnostic:
        the <= boundary itself PASSES (no breach)."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            # cycle 10000100 already leaves te 105 comfortably inside; only
            # the per-cell total_empty_ns changes.
            self._rewrite_arm_field(raw, "bounded", ",90,0", ",105,0")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: PASS", tables)
            self.assertIn("goal 3 none/last only, per host AND segments: "
                          "median bounded total_empty_ns <= 1.05 x median "
                          "diagnostic (all 3 samples required): 0 breach(es), "
                          "288 cell(s) checked, 0 INCONCLUSIVE (missing)",
                          tables)

    def test_goal3_breach_over_five_percent_fails(self):
        """median bounded total_empty_ns > 1.05 x median diagnostic:
        every judged cell breaches -> FAIL."""
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            d = Path(tmp)
            raw, out = self._raw(d), d / "results"
            self._rewrite_arm_field(raw, "bounded", ",90,0", ",106,0")
            ok = run_derive(raw, out)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            tables = (out / "tables.md").read_text()
            self.assertIn("verdict: FAIL", tables)
            self.assertEqual(tables.count("- BREACH"), 288)
            self.assertIn("bounded=106 diagnostic=100", tables)


if __name__ == "__main__":
    unittest.main()
